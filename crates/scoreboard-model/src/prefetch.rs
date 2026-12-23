//! Which crest the idle poller should fetch next, and the memory that keeps it
//! from asking forever for one it cannot have.
//!
//! The app owns the crest pool and the network; what belongs here is the
//! *order* — the same split [`crate::slate`] makes, for the same reason.
//!
//! A crest is keyed by `{league key}/{abbreviation}`, and the slate's rows
//! ([`SlateRow`](crate::slate::SlateRow)) say who is playing in every game that
//! has one. So warming costs one request per crest and nothing else, and once
//! every crest the rotation will want is in the pool, [`Warmer::next`] returns
//! [`None`] and the idle scoreboard makes no requests of any kind. A game
//! without a row is not warmed: its crests are fetched when the board reaches
//! it.
//!
//! What bounds the work is the pool. The app warms free slots only, so a slate
//! with more teams than the pool holds fills it once and then goes quiet.

use crate::slate::Slate;
use crate::snapshot::ABBR;
use crate::text::Text;

/// Failed attempts before a crest is left alone.
///
/// Failures here are not the poll loop's failures — a warm fetch never touches
/// the failure streak — so nothing else will ever notice a crest that cannot be
/// had. Without a ceiling, one team whose logo endpoint answers 404 would be
/// the first thing the selector proposed on every idle window for the rest of
/// the day, and nothing behind it in the rotation would ever be reached.
const ATTEMPTS: u8 = 3;

/// Crests whose failures are remembered at once.
///
/// More than eight teams without a crest in one day is not eight dead teams but
/// a crest endpoint that is down, so when this many have been given up on, the
/// warmer stops altogether ([`Warmer::next`]).
pub const MAX_FAILED: usize = 8;

/// A crest worth fetching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crest {
    /// The index into [`Slate::sources`] of the league it is a crest of.
    pub source: u8,
    pub abbreviation: Text<ABBR>,
}

/// A crest that has failed, and how often. Not a [`Crest`] and a count, which
/// would pad each record by two bytes.
#[derive(Debug)]
struct Failed {
    source: u8,
    attempts: u8,
    abbreviation: Text<ABBR>,
}

impl Failed {
    fn is(&self, source: u8, abbreviation: &str) -> bool {
        self.source == source && self.abbreviation == abbreviation
    }
}

/// The rule for what to fetch next, and the crests that have failed it.
#[derive(Debug, Default)]
pub struct Warmer {
    failed: heapless::Vec<Failed, MAX_FAILED, u8>,
}

impl Warmer {
    pub const fn new() -> Self {
        Self {
            failed: heapless::Vec::new(),
        }
    }

    /// An attempt at this crest failed. [`ATTEMPTS`] of these and the selector
    /// stops proposing it.
    pub fn missed(&mut self, crest: &Crest) {
        if let Some(failed) = self
            .failed
            .iter_mut()
            .find(|failed| failed.is(crest.source, &crest.abbreviation))
        {
            failed.attempts = failed.attempts.saturating_add(1);
            return;
        }
        if self.failed.is_full() {
            // A count that was still running when the board moved on gives way
            // to the one that is running now. There is one to be found: with
            // every record at its limit, nothing would have been proposed.
            self.failed.retain(|failed| failed.attempts >= ATTEMPTS);
        }
        let _ = self.failed.push(Failed {
            source: crest.source,
            attempts: 1,
            abbreviation: crest.abbreviation.clone(),
        });
    }

    /// Forget the failures of teams no row names any more, so that a team's
    /// next game starts with a fresh count. Call after a refresh of the lists.
    pub fn prune(&mut self, slate: &Slate) {
        self.failed
            .retain(|failed| slate.names_team(failed.source, &failed.abbreviation));
    }

    /// The next crest worth fetching, or `None` when everything reachable is
    /// warm.
    ///
    /// Rotation order starting at the game on screen, which puts the *current*
    /// game's crests first — a commit whose crest fetch failed is retried here
    /// before anything is warmed ahead of it — and then walks forward,
    /// wrapping, so the next game to be shown is the next game warmed.
    ///
    /// Only the games the rotation visits. A knob reaches every game of the
    /// day, and warming all of them would fill the pool with crests for a turn
    /// that may never come; a turn onto a cold game pays for its own two
    /// instead. A board pinned to a game outside the rotation is warmed from
    /// the top of it.
    ///
    /// `cached` answers whether a crest is already in the pool, given a league
    /// key and an abbreviation. The pool is the app's, and this is the whole of
    /// what this module needs to know about it.
    pub fn next<F>(&self, slate: &Slate, cached: F) -> Option<Crest>
    where
        F: Fn(&str, &str) -> bool,
    {
        if self.failed.is_full() && self.failed.iter().all(|failed| failed.attempts >= ATTEMPTS) {
            return None;
        }
        let len = slate.rotating();
        let start = match slate.position() as usize {
            position if position < len => position,
            _ => 0,
        };
        for offset in 0..len {
            let Some(entry) = slate.at(((start + offset) % len) as u8) else {
                continue;
            };
            let Some(row) = entry.row else {
                continue;
            };
            for abbreviation in [&row.away, &row.home] {
                // An empty abbreviation is not a crest that exists — the pool's
                // own fetch refuses it — so it must not be proposed.
                if !abbreviation.is_empty()
                    && !cached(entry.league.key.as_str(), abbreviation)
                    && !self.given_up(entry.source, abbreviation)
                {
                    return Some(Crest {
                        source: entry.source,
                        abbreviation: abbreviation.clone(),
                    });
                }
            }
        }
        None
    }

    fn given_up(&self, source: u8, abbreviation: &str) -> bool {
        self.failed
            .iter()
            .any(|failed| failed.is(source, abbreviation) && failed.attempts >= ATTEMPTS)
    }
}

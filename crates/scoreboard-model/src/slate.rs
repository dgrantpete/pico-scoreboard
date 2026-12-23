//! The merged game slate, the order its games are walked in, and the rotation
//! over it.
//!
//! One poller owns every configured league — the API client allows a single
//! in-flight request — so the slates merge into one rotation rather than one
//! per league. Everything here is pure: the app fetches and decodes, then hands
//! entries in, and asks what to show next.
//!
//! # One order, two ways through it
//!
//! Every listed game has a place in one order: games in play, then games still
//! to start, then finished games — leagues in configured order, feed order
//! within a league.
//!
//! * **The rotation** ([`Slate::advance`], which a button skip also uses)
//!   visits the front of that order: the games in play while there are any,
//!   and every game when there are none.
//! * **A knob** walks all of it, in play or not, on the on-screen list
//!   ([`crate::browse`]), and the board is pinned to the game it stops on
//!   ([`Slate::pin_to`]). A day's finished game or tonight's start is one turn
//!   away while another game is being played.
//!
//! So the board can be on a game the rotation does not visit. It stays there
//! for as long as it is pinned, and once it is not, until the rotation's next
//! step, which from such a game is the top of the rotation.
//!
//! # A pin can hold a game no list names
//!
//! A pinned game can drop out of its league's list without being over: the
//! backend leaves a baseball game out while rain has stopped it, and a list
//! that fails to decode names nothing at all. The pin holds through that
//! ([`Settled::Absent`]). The game keeps a place of its own at the end of the
//! order, outside the rotation, so the board is still *on* it: it is still the
//! game to poll, and still the game a knob turns away from. How long a pin
//! may hold a game nothing lists is a question of time, and the slate has no
//! clock: whoever does asks [`Slate::held`] and calls [`Slate::release`].
//!
//! # Rows
//!
//! A version-3 list says of each game what one line of an on-screen list shows
//! ([`SlateRow`]). The rows live in a pool smaller than the slate
//! ([`MAX_ROWS`]), so an entry names its row by slot, and on a day with more
//! games than that the finished ones go without first. A game without a row is
//! a game like any other everywhere else: it rotates, pins and polls.
//!
//! # An order that holds still
//!
//! While a list is on the panel its lines must not move under the hand that is
//! walking them, and its scores must go on changing. [`Slate::freeze`] is that:
//! refreshes still land, each game's news in the place the game already has,
//! and every arrival, departure and change of order waits for
//! [`Slate::thaw`]. It works because a refresh overwrites entries rather than
//! replacing them, and so needs no second copy of the order.
//!
//! # What can wait
//!
//! Most of a day nothing in it can change, and the slate can say so of a
//! league ([`Slate::quiet`]) and of the game on the board
//! ([`Slate::settled`]). It is told the time for that. What is asked for less
//! often because of it is [`Course`](crate::Course)'s to decide.

use scoreboard_wire::GameState;
use scoreboard_wire::games::{Game, InningArrow, MAX_STATUS_BYTES, Row};

use crate::color::Rgb888;
use crate::feed::{LeagueId, ListSink};
use crate::snapshot::ABBR;
use crate::text::{Text, set_plain};

/// Leagues that can be configured at once: exactly the registered leagues
/// ([`crate::feed::LEAGUES`] — MLB, NBA, NHL, two football, four soccer), so
/// every combination the settings page offers fits.
///
/// No headroom, on purpose. Each source costs a league descriptor here and an
/// ETag slot in the app's poller, and spare slots would hide the moment this
/// needs rethinking: `scoreboard-config`'s
/// `every_registered_league_fits_the_slate` fails the day an eleventh league
/// is registered, and that failure is the cue to bump this and re-measure the
/// poller arena (ten since NCAA men's basketball, NCAAB.md B8). A hand-written config can still name more (unregistered
/// slugs poll by design); `DeviceConfig::league_sources` counts those rather
/// than dropping them silently.
///
/// Also why the configuration's league mask (`DeviceConfig::enabled_leagues`,
/// one bit per registered league) is a `u16`.
pub const MAX_SOURCES: usize = 10;

const _: () = assert!(MAX_SOURCES <= u16::BITS as usize);

/// Games held across every league. A college-football Saturday is the worst
/// case the corpus suggests (~70 games) alongside a full MLB slate; entries
/// past this are dropped, oldest league first, rather than displacing the
/// leagues already listed.
pub const MAX_SLATE: usize = 160;

/// The longest game id the slate keeps, in bytes.
///
/// Ids are at most nine digits in every corpus
/// ([`crate::poll::MAX_GAME_ID_BYTES`]), and a byte here is [`MAX_SLATE`]
/// bytes of RAM. A longer id is refused and never cut to fit: a cut id asks
/// the backend for another game, or for none.
pub const LISTED_ID: usize = 10;

const _: () = assert!(crate::poll::MAX_GAME_ID_BYTES <= LISTED_ID);

/// A game id as the slate keeps it.
pub type ListedId = Text<LISTED_ID>;

/// `id` as the slate keeps it, or `None` if it is longer than any the slate
/// takes.
pub fn listed_id(id: &str) -> Option<ListedId> {
    ListedId::try_from(id).ok()
}

/// Rows held across every league, at 44 bytes each. The games in play and
/// still to start fit on any day the corpus suggests; the finished ones go
/// without first ([`SourceUpdate`]).
pub const MAX_ROWS: usize = 64;

/// The status's text bound: [`MAX_STATUS_BYTES`] rounded up to the even size
/// the text's `u16` length pads it to anyway.
pub const ROW_STATUS: usize = 6;

const _: () = assert!(MAX_STATUS_BYTES <= ROW_STATUS);

/// How long before its scheduled start a game is watched as one in play is,
/// in seconds. Room for a start brought forward a little, and for a list
/// asked for at the slow pace to be asked for once more before the hour.
pub const START_WATCH_S: u32 = 10 * 60;

const STOPPED: u8 = 0x01;
const ARROW_UP: u8 = 0x02;
const ARROW_DOWN: u8 = 0x04;
const CALLED_OFF: u8 = 0x08;

/// What one line of the on-screen list shows of a game.
///
/// The texts are as the wire sent them, not folded for the panel's fonts: the
/// abbreviations also name the crests to fetch ([`crate::prefetch`]). Whoever
/// draws them folds them, as every other view does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlateRow {
    pub away: Text<ABBR>,
    pub home: Text<ABBR>,
    /// The period or the result, ready to draw.
    pub status: Text<ROW_STATUS>,
    /// Unix epoch seconds, UTC; 0 is unknown.
    pub start: u32,
    /// Away, then home.
    pub scores: [u16; 2],
    /// Away, then home, as red, green and blue: three bytes each, where
    /// [`Rgb888`] takes four.
    colors: [[u8; 3]; 2],
    flags: u8,
}

impl SlateRow {
    /// Play is stopped: halftime, or the end of a period.
    pub fn stopped(&self) -> bool {
        self.flags & STOPPED != 0
    }

    /// Which half of a baseball inning is being played.
    pub fn arrow(&self) -> Option<InningArrow> {
        if self.flags & ARROW_UP != 0 {
            Some(InningArrow::Up)
        } else if self.flags & ARROW_DOWN != 0 {
            Some(InningArrow::Down)
        } else {
            None
        }
    }

    /// Postponed or cancelled.
    pub fn called_off(&self) -> bool {
        self.flags & CALLED_OFF != 0
    }

    /// The teams' display colours, away then home, already lifted to where
    /// the panel can show them.
    pub fn colors(&self) -> [Rgb888; 2] {
        self.colors
            .map(|[red, green, blue]| Rgb888::new(red, green, blue))
    }

    fn new(game: &Game<'_>, row: &Row<'_>) -> SlateRow {
        let mut flags = match game.arrow {
            None => 0,
            Some(InningArrow::Up) => ARROW_UP,
            Some(InningArrow::Down) => ARROW_DOWN,
        };
        if game.stopped {
            flags |= STOPPED;
        }
        if game.called_off {
            flags |= CALLED_OFF;
        }
        let mut kept = SlateRow {
            away: Text::new(),
            home: Text::new(),
            status: Text::new(),
            start: row.start,
            scores: [row.away.score, row.home.score],
            colors: [row.away.colors, row.home.colors].map(|colors| {
                let color = Rgb888::from(colors);
                [color.red(), color.green(), color.blue()]
            }),
            flags,
        };
        set_plain(&mut kept.away, row.away.abbreviation);
        set_plain(&mut kept.home, row.home.abbreviation);
        set_plain(&mut kept.status, row.status);
        kept
    }
}

/// [`SlateEntry::row`] of a game whose list gave it no row.
const NO_ROW: u8 = u8::MAX;

/// [`SlateEntry::row`] of a game whose list gave it a row the pool had no slot
/// for, or whose slot another game took. Told apart from [`NO_ROW`] because
/// this one can be had by asking again ([`Slate::short_of_rows`]).
const LEFT_OUT: u8 = NO_ROW - 1;

const _: () = assert!(MAX_ROWS <= LEFT_OUT as usize);

#[derive(Debug, Clone, PartialEq, Eq)]
struct SlateEntry {
    source: u8,
    state: GameState,
    /// The slot of this game's row in [`Slate::rows`], or [`NO_ROW`] or
    /// [`LEFT_OUT`]. No two entries name one slot.
    row: u8,
    /// Its league's newest list names it. False only during that league's
    /// update, for a game the update has not reached, and on a frozen slate,
    /// for a game that has left the day and keeps its place until the thaw.
    listed: bool,
    id: ListedId,
}

// A byte more here is `MAX_SLATE` bytes of RAM.
const _: () = assert!(core::mem::size_of::<SlateEntry>() == 16);

impl SlateEntry {
    /// What this entry's claim to a row is worth.
    fn claim(&self) -> u8 {
        if self.listed { claim(self.state) } else { 0 }
    }
}

/// What a listed game's claim to a row is worth: games in play, then games to
/// start, then finished ones.
fn claim(state: GameState) -> u8 {
    match state {
        GameState::Live => 3,
        GameState::Pregame => 2,
        GameState::Final => 1,
    }
}

/// One rotation entry, as [`Slate::at`] hands it out.
///
/// `source` is the index into [`Slate::sources`] rather than the league itself:
/// it is one byte, it is stable for as long as the configured sources are, and
/// it is what anything keying per-game state can afford to store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub source: u8,
    pub league: &'a LeagueId,
    pub id: &'a str,
    /// What the on-screen list shows of it. `None` when its league's list
    /// sent no row, when the pool had no slot for it, and for a game only a
    /// pin is holding.
    pub row: Option<&'a SlateRow>,
}

/// What [`Slate::rebuild`] did with the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// The board is on the game it was on.
    Stayed,
    /// The board is on the game it was on, by its pin alone: no list names
    /// that game any more.
    Absent,
    /// The game it was on has left the day, or it was on none, and the board
    /// is at the top of the rotation. That is already a move to another game:
    /// whoever meant to step the rotation next has had the step.
    AtTop,
    /// The same, and a pin went with the game: there was no room left to hold
    /// it by ([`MAX_SLATE`]), or its time ran out ([`Slate::release`]).
    Released,
}

/// The place in the order of a game that no list names and a pin is holding.
/// Not an index into the entries, which is how it is told from one.
const HELD: u8 = u8::MAX;

const _: () = assert!(MAX_SLATE < HELD as usize);

/// Every configured league's games, the order they are walked in, and the
/// position in it.
#[derive(Debug, Clone)]
pub struct Slate {
    sources: heapless::Vec<LeagueId, MAX_SOURCES, u8>,
    /// Every listed game, those of one source in its feed's order. The sources
    /// are mixed in no particular way; the order below is what imposes the
    /// configured one.
    entries: heapless::Vec<SlateEntry, MAX_SLATE, u8>,
    /// The rows, in no order and with no gaps: each one belongs to the entry
    /// that names its slot.
    rows: heapless::Vec<SlateRow, MAX_ROWS, u8>,
    /// Indices into `entries`: every listed game, in play first, then still to
    /// start, then finished — and after them [`HELD`], when a pin is holding a
    /// game that none of them is. Never left pointing at entries that have
    /// moved — see [`SourceUpdate`]'s `Drop`.
    order: heapless::Vec<u8, MAX_SLATE, u8>,
    /// How many games at the front of `order` the rotation visits: the games
    /// in play while there are any, otherwise all that are listed.
    rotating: u8,
    /// Position in `order`. Past `rotating` only on a board that is on a game
    /// the rotation does not visit.
    index: u8,
    locked: bool,
    /// The board is on a game no list names, by its pin. True exactly while
    /// `order` ends in [`HELD`] and `index` is on it: the board leaving the
    /// game, by whatever road, ends the hold.
    held: bool,
    /// A list is on the panel and the order must hold still:
    /// [`Slate::freeze`].
    frozen: bool,
    /// The `(source, game id)` on screen, cached so a slate rebuild can put
    /// the index back on it even though the entries themselves moved. All
    /// there is of a held game.
    current: Option<(u8, ListedId)>,
    /// The leagues a game in play has gone missing from since this was last
    /// taken, one bit for each source ([`Slate::take_vanished`]).
    vanished: u16,
}

impl Default for Slate {
    fn default() -> Self {
        Self::new()
    }
}

impl Slate {
    pub const fn new() -> Self {
        Self {
            sources: heapless::Vec::new(),
            entries: heapless::Vec::new(),
            rows: heapless::Vec::new(),
            order: heapless::Vec::new(),
            rotating: 0,
            index: 0,
            locked: false,
            held: false,
            frozen: false,
            current: None,
            vanished: 0,
        }
    }

    /// Install the configured leagues, in poll order: MLB, NBA, NHL, football
    /// leagues, soccer leagues. Drops every cached game: the sources change
    /// whenever the configuration does — a settings save, or the device's own
    /// league menu, which edits the same `sports` section — and every entry's
    /// source index is meaningless against the new list anyway.
    ///
    /// The lock survives. It is about the game on screen, not the league list,
    /// and the caller's next refresh decides what is on screen now.
    pub fn set_sources(&mut self, sources: &[LeagueId]) {
        self.sources.clear();
        for source in sources.iter().take(MAX_SOURCES) {
            let _ = self.sources.push(source.clone());
        }
        self.entries.clear();
        self.rows.clear();
        self.order.clear();
        self.rotating = 0;
        self.index = 0;
        self.held = false;
        self.frozen = false;
        self.current = None;
        self.vanished = 0;
    }

    pub fn sources(&self) -> &[LeagueId] {
        &self.sources
    }

    /// Bytes the merged slate occupies — a budget line in its own right, and
    /// the same on the host and on `thumbv8m` (see [`crate::text::Text`]).
    pub const SIZE: usize = core::mem::size_of::<Self>();

    /// Bring one source's games up to date with what
    /// [`crate::WireFeed::list`] decodes into the returned sink: a game the
    /// slate has is overwritten, a new one is added, and one the list does not
    /// name goes when the sink is dropped. What is on screen is only settled
    /// against the result at the next [`Slate::rebuild`].
    ///
    /// A source that fails to refresh simply never calls this, so it keeps its
    /// cached slate: a dead league feed must not blank the others. A payload
    /// that decodes partway and *then* errors leaves that source short until
    /// the next refresh — the transport failures that dominate in practice
    /// never get this far.
    pub fn update_source(&mut self, source: u8) -> SourceUpdate<'_> {
        for entry in self.entries.iter_mut() {
            if entry.source == source {
                entry.listed = false;
            }
        }
        SourceUpdate {
            slate: self,
            source,
            refused: 0,
        }
    }

    /// Whether this source has a game that was sent a row the slate did not
    /// keep, and there is a place for one now.
    ///
    /// The row will not come by itself. The backend answers a list that has
    /// not changed with a 304 and no body, and what it compares is what it
    /// sent, not what was kept. Whoever fetches the lists has to ask for this
    /// one unconditionally.
    pub fn short_of_rows(&self, source: u8) -> bool {
        self.entries.iter().any(|entry| {
            entry.source == source
                && entry.row == LEFT_OUT
                && (!self.rows.is_full() || self.weakest_row(entry.claim()).is_some())
        })
    }

    /// Hold the order still from here to [`Slate::thaw`], for a list that is
    /// going up on the panel. Every place keeps its game: a refresh changes
    /// what a game's row says and nothing about where it is, a game that
    /// leaves the day stays where it was, and a new one is not shown yet.
    ///
    /// A rowless game can gain a row meanwhile if a slot is free, but no game
    /// loses its row to another. The one way to lose it is a list that names
    /// the game and sends no row.
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    /// The list has left the panel: let everything that waited happen, and
    /// settle the board against it as [`Slate::rebuild`] does.
    pub fn thaw(&mut self) -> Settled {
        self.frozen = false;
        self.drop_unlisted();
        self.rebuild()
    }

    /// Settle the board against the lists as they now stand. Call once per
    /// refresh pass, after every source has had its turn.
    ///
    /// The game on screen keeps its position for as long as the day lists it,
    /// so an unrelated game flipping state cannot yank the view mid-dwell —
    /// not even one that starts and takes the rotation for the games in play.
    /// A pinned board stays on its game then; an unpinned one stays until the
    /// rotation's next step, and [`Slate::advance`] from a game the rotation
    /// does not visit is the top of it. The step is what moves the board, so
    /// that it lands on the top and not one past it.
    ///
    /// When the game has left every list, an unpinned board goes to the top
    /// of the rotation here and now. A pinned one stays, on a game that is now
    /// only its pin's ([`Settled::Absent`]): leaving a list is not the same as
    /// being over, and a pin that let go at the first list without its game
    /// would not come back when the game did. A pin with no game under it —
    /// set on an empty board, or carried across a change of leagues — has
    /// nothing to hold and stays as it is.
    ///
    /// A frozen slate has nothing to settle: the board's game has the place it
    /// had, whether or not a list still names it. The verdict on it is
    /// [`Slate::thaw`]'s.
    pub fn rebuild(&mut self) -> Settled {
        if self.frozen {
            return if self.held {
                Settled::Absent
            } else {
                Settled::Stayed
            };
        }
        let listed = self.reindex() && !self.held;
        let pinned_to_a_game = self.locked && self.current.is_some();
        let settled = if listed {
            Settled::Stayed
        } else if pinned_to_a_game && (self.held || self.hold()) {
            Settled::Absent
        } else {
            // Nothing holds the game: there is no pin, or the pin was
            // released by hand while it held, or there was no room for it.
            self.let_go();
            self.index = 0;
            if pinned_to_a_game {
                self.locked = false;
                Settled::Released
            } else {
                Settled::AtTop
            }
        };
        self.sync_current();
        settled
    }

    /// Whether the board is on a game no list names, by its pin.
    pub fn held(&self) -> bool {
        self.held
    }

    /// Release the pin on a game it has held for long enough, and put the
    /// board at the top of the rotation. The caller is the one with a clock.
    pub fn release(&mut self) {
        self.locked = false;
        self.let_go();
        self.index = 0;
        self.sync_current();
    }

    /// Give the game the board is on a place of its own at the end of the
    /// order, and put the board there. `false` when the order has no room.
    fn hold(&mut self) -> bool {
        if self.order.push(HELD).is_err() {
            return false;
        }
        self.held = true;
        self.index = (self.order.len() - 1) as u8;
        true
    }

    /// End a hold: the held game's place goes with it.
    fn let_go(&mut self) {
        if self.held {
            self.held = false;
            let _ = self.order.pop();
        }
    }

    /// Bring `order` back in step with `entries`, and the position back onto
    /// the game it was on if that game still has a place in it, or to the top
    /// if it has not. Returns which.
    ///
    /// Short of [`Slate::rebuild`] on purpose: it decides nothing. The pin and
    /// the remembered game are left as they were, so that a refresh pass of
    /// several sources reaches one verdict, at its end, from the game the pass
    /// began on.
    fn reindex(&mut self) -> bool {
        self.collect_order();
        let found = self
            .current
            .as_ref()
            .and_then(|(source, id)| self.position_of(*source, id));
        self.index = found.unwrap_or(0);
        found.is_some()
    }

    /// Note it if this entry is a game that was in play when its list stopped
    /// naming it.
    fn note_vanished(&mut self, position: usize) {
        let entry = &self.entries[position];
        if !entry.listed && entry.state == GameState::Live {
            self.vanished |= 1 << entry.source;
        }
    }

    /// Drop the games their lists no longer name, and their rows.
    fn drop_unlisted(&mut self) {
        for position in 0..self.entries.len() {
            if !self.entries[position].listed {
                self.set_rowless(position, NO_ROW);
            }
        }
        self.entries.retain(|entry| entry.listed);
    }

    /// Take the entry's row away, if it has one, and note why it has none:
    /// [`NO_ROW`] or [`LEFT_OUT`].
    fn set_rowless(&mut self, position: usize, why: u8) {
        let slot = core::mem::replace(&mut self.entries[position].row, why);
        if usize::from(slot) >= self.rows.len() {
            return;
        }
        // The last row moves into the gap, so its entry has to follow it.
        let last = (self.rows.len() - 1) as u8;
        self.rows.swap_remove(usize::from(slot));
        if let Some(moved) = self.entries.iter_mut().find(|entry| entry.row == last) {
            moved.row = slot;
        }
    }

    /// Give the entry this row: in the slot it has, else in a free one, else
    /// in that of the weakest game it outranks. Failing all three it is
    /// [`LEFT_OUT`].
    fn set_row(&mut self, position: usize, row: SlateRow) {
        if let Some(held) = self.rows.get_mut(usize::from(self.entries[position].row)) {
            *held = row;
            return;
        }
        if self.rows.is_full()
            && let Some(weakest) = self.weakest_row(self.entries[position].claim())
        {
            self.set_rowless(weakest, LEFT_OUT);
        }
        let slot = self.rows.len() as u8;
        self.entries[position].row = match self.rows.push(row) {
            Ok(()) => slot,
            Err(_) => LEFT_OUT,
        };
    }

    /// The game whose row would go first to a game with this claim, or `None`
    /// if the claim outranks no row there is. The lowest claim goes first, and
    /// among equals the one furthest down the order. On a frozen slate none
    /// goes: the rows are on the panel.
    fn weakest_row(&self, claim: u8) -> Option<usize> {
        if self.frozen {
            return None;
        }
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| usize::from(entry.row) < self.rows.len() && entry.claim() < claim)
            .min_by_key(|(position, entry)| {
                (entry.claim(), core::cmp::Reverse((entry.source, *position)))
            })
            .map(|(position, _)| position)
    }

    fn collect_order(&mut self) {
        self.order.clear();
        self.push_state(GameState::Live);
        let in_play = self.order.len();
        self.push_state(GameState::Pregame);
        self.push_state(GameState::Final);
        let rotating = if in_play > 0 {
            in_play
        } else {
            self.order.len()
        };
        self.rotating = rotating as u8;

        // A held game keeps its place for as long as no list names it. The
        // moment one does, the place it has there is its place.
        let listed = self
            .current
            .as_ref()
            .is_some_and(|(source, id)| self.lists_for_itself(*source, id));
        if listed || (self.held && self.order.push(HELD).is_err()) {
            self.held = false;
        }
    }

    fn push_state(&mut self, state: GameState) {
        for source in 0..self.sources.len() as u8 {
            for (position, entry) in self.entries.iter().enumerate() {
                if entry.source == source && entry.state == state {
                    let _ = self.order.push(position as u8);
                }
            }
        }
    }

    /// The game at a place in the order: its source and id.
    fn game_at(&self, place: u8) -> Option<(u8, &str)> {
        if place == HELD {
            let (source, id) = self.current.as_ref()?;
            return Some((*source, id.as_str()));
        }
        let entry = &self.entries[place as usize];
        Some((entry.source, entry.id.as_str()))
    }

    fn position_of(&self, source: u8, id: &str) -> Option<u8> {
        let position = self
            .order
            .iter()
            .position(|&place| self.game_at(place) == Some((source, id)))?;
        u8::try_from(position).ok()
    }

    /// Remember the game the board is on now. If that is not the game a pin
    /// was holding, the board has left it and the hold is over.
    fn sync_current(&mut self) {
        match self.order.get(self.index as usize).copied() {
            // The held game is remembered already, and nothing knows more.
            Some(HELD) => {}
            Some(place) => {
                let entry = &self.entries[place as usize];
                self.current = Some((entry.source, entry.id.clone()));
                self.let_go();
            }
            None => {
                self.current = None;
                self.held = false;
            }
        }
    }

    /// True when no league listed a single game — the only thing that shows
    /// the `no games` screen.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// How many games a knob walks: every one listed, and the one a pin is
    /// holding if no list names it.
    pub fn games(&self) -> usize {
        self.order.len()
    }

    /// How many games the rotation visits: positions `0..rotating()`.
    pub fn rotating(&self) -> usize {
        self.rotating as usize
    }

    /// Where the board is. Only meaningful next to [`Slate::at`], and not
    /// always below [`Slate::rotating`]: the board can be on a game the
    /// rotation does not visit.
    pub fn position(&self) -> u8 {
        self.index
    }

    /// The game at `position`, or `None` past the last one.
    pub fn at(&self, position: u8) -> Option<Entry<'_>> {
        let (source, id) = self.game_at(*self.order.get(position as usize)?)?;
        Some(Entry {
            source,
            league: &self.sources[source as usize],
            id,
            row: self.row_at(position),
        })
    }

    fn row_at(&self, position: u8) -> Option<&SlateRow> {
        // A held game has no entry, and so no row.
        let entry = self
            .entries
            .get(usize::from(*self.order.get(usize::from(position))?))?;
        self.rows.get(usize::from(entry.row))
    }

    /// The games that have a row, in order: the place each has in the order,
    /// where it stands, and its row.
    pub fn rows(&self) -> impl Iterator<Item = (u8, GameState, &SlateRow)> {
        self.order
            .iter()
            .zip(0u8..)
            .filter_map(|(&place, position)| {
                // A held game has no entry, and so no row.
                let entry = self.entries.get(usize::from(place))?;
                let row = self.rows.get(usize::from(entry.row))?;
                Some((position, entry.state, row))
            })
    }

    /// Whether the newest lists have a game in play. Read from the lists and
    /// not from the order, which a frozen slate has not brought up to date.
    pub fn in_play(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.listed && entry.state == GameState::Live)
    }

    /// Whether nothing in this league's newest list can change before
    /// [`START_WATCH_S`] from now: no game in play, and none to start sooner
    /// than that or at a time that is not known. A called-off game is not one
    /// to start. A league with no games is quiet.
    ///
    /// Read from the lists and not from the order, as [`Slate::in_play`] is.
    pub fn quiet(&self, source: u8, now_epoch_s: u32) -> bool {
        self.entries
            .iter()
            .filter(|entry| entry.source == source && entry.listed)
            .all(|entry| match entry.state {
                GameState::Live => false,
                GameState::Final => true,
                // Without a row there is no start to go by, and an unknown one
                // is 0: both are too soon.
                GameState::Pregame => self.row_of(entry).is_some_and(|row| {
                    row.called_off() || row.start >= now_epoch_s.saturating_add(START_WATCH_S)
                }),
            })
    }

    /// Whether the card of the game on the board has nothing new to say: its
    /// list says that it is over, or called off, or that it starts more than
    /// [`START_WATCH_S`] from now, for which the time has to be known. Never
    /// so for a game that its newest list does not name.
    pub fn settled(&self, now_epoch_s: Option<u32>) -> bool {
        let entry = self
            .order
            .get(usize::from(self.index))
            .and_then(|&place| self.entries.get(usize::from(place)))
            .filter(|entry| entry.listed);
        let Some(entry) = entry else {
            return false;
        };
        let row = self.row_of(entry);
        entry.state == GameState::Final
            || row.is_some_and(SlateRow::called_off)
            || (entry.state == GameState::Pregame
                && row.zip(now_epoch_s).is_some_and(|(row, now_epoch_s)| {
                    row.start > now_epoch_s.saturating_add(START_WATCH_S)
                }))
    }

    fn row_of(&self, entry: &SlateEntry) -> Option<&SlateRow> {
        self.rows.get(usize::from(entry.row))
    }

    /// The leagues a game in play has left without finishing since the last
    /// time this was asked, one bit for each source.
    ///
    /// Such a game may be back: a baseball game that rain has stopped is left
    /// out of its league's list until play resumes. On a frozen slate a game
    /// that has gone is reported again at each of its league's updates, for as
    /// long as it keeps its place.
    pub fn take_vanished(&mut self) -> u16 {
        core::mem::take(&mut self.vanished)
    }

    /// Whether the newest lists name no game at all. A frozen slate can be
    /// this and still have every place it had.
    pub fn deserted(&self) -> bool {
        !self.entries.iter().any(|entry| entry.listed)
    }

    /// The place [`Slate::advance`] would step to.
    pub fn next(&self) -> u8 {
        let next = self.index + 1;
        if next < self.rotating { next } else { 0 }
    }

    /// The game to poll now.
    pub fn current(&self) -> Option<Entry<'_>> {
        self.at(self.index)
    }

    /// Whether the board is on this game. What a fetch asks when it comes
    /// back: the answer to a request can arrive after a knob has moved the
    /// board off the game it was about.
    pub fn shows(&self, source: u8, id: &str) -> bool {
        self.current()
            .is_some_and(|entry| entry.source == source && entry.id == id)
    }

    /// Whether a row names this team as playing in this league today. Falls
    /// short of the truth by the games without one.
    pub fn names_team(&self, source: u8, abbreviation: &str) -> bool {
        self.entries
            .iter()
            .filter(|entry| entry.source == source)
            .filter_map(|entry| self.rows.get(usize::from(entry.row)))
            .any(|row| row.away == abbreviation || row.home == abbreviation)
    }

    /// Whether a league's list names this game, pin or no pin.
    fn lists_for_itself(&self, source: u8, id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.source == source && entry.id == id)
    }

    /// Step to the next game the rotation visits. From a game it does not
    /// visit — one another game's start pushed out of the rotation, a pin
    /// released by hand, a skip pressed on a pinned board, a game only a pin
    /// was holding — that is the top of the rotation.
    pub fn advance(&mut self) {
        if self.rotating == 0 {
            return;
        }
        self.index = self.next();
        self.sync_current();
    }

    /// Step to the first game of the next league, scanning forward cyclically
    /// through the games the rotation visits. A single-league rotation
    /// degrades to a plain [`Slate::advance`].
    pub fn advance_league(&mut self) {
        let rotating = self.rotating as usize;
        if rotating == 0 {
            return;
        }
        let Some(&(current_source, _)) = self.current.as_ref() else {
            self.advance();
            return;
        };
        for step in 1..=rotating {
            let candidate = (self.index as usize + step) % rotating;
            // Inside the rotation every place is an entry: a held game's is
            // after them all.
            let entry = &self.entries[self.order[candidate] as usize];
            if entry.source != current_source {
                self.index = candidate as u8;
                self.sync_current();
                return;
            }
        }
        self.advance();
    }

    /// Put the board on this game, if it has a place in the order. Returns
    /// whether it has. Neither pins nor releases.
    ///
    /// For a knob, whose turn counts from the game a person is looking at.
    /// That is the last one committed to the panel, and the board's place can
    /// be ahead of it: a rotation has stepped and its fetch is still out, or
    /// a fetch failed and the panel kept what it had.
    pub fn seat(&mut self, source: u8, id: &str) -> bool {
        let Some(position) = self.position_of(source, id) else {
            return false;
        };
        self.index = position;
        self.sync_current();
        true
    }

    /// Pin the board to this game whether or not a list names it. Returns
    /// whether it could; if not, nothing has changed.
    ///
    /// For the game a person chose, which the lists named when they chose it,
    /// and for a pin that has to go back to the game on the panel, because the
    /// chosen one could not be had. The panel's game can itself be one that no
    /// list names: it was being held when the board left it, and its place
    /// went with the board. It is held again, in a place of its own. Refused by a slate with no place to spare, and for an
    /// id no list could have put here ([`LISTED_ID`]).
    pub fn pin_to(&mut self, source: u8, id: &str) -> bool {
        if self.seat(source, id) {
            self.locked = true;
            return true;
        }
        let room = self.held || !self.order.is_full();
        if !room || usize::from(source) >= self.sources.len() {
            return false;
        }
        let Some(game) = listed_id(id) else {
            return false;
        };
        self.let_go();
        self.current = Some((source, game));
        self.locked = true;
        self.hold()
    }

    /// Whether the board is pinned to its game: the rotation lock. Polling of
    /// the current game continues either way.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Toggle the lock, returning the new state.
    pub fn toggle_lock(&mut self) -> bool {
        self.locked = !self.locked;
        self.locked
    }
}

/// One source's list refresh in progress. Entries land as they decode.
///
/// **In place.** A game the slate already has keeps its entry and its row's
/// slot. Unless the slate is frozen, it is also moved to where the list has it
/// among its league's games, so that the league's order is its newest list's.
/// A frozen slate adds new games at the end, and the first update after the
/// thaw puts them where they belong.
///
/// Dropping it puts the slate's order back in step with its entries, and lets
/// go of the games the list did not name. That is what lets the slate be read,
/// and turned, between one source's refresh and the next: a refresh pass waits
/// on the network between sources, a knob can move in that wait, and an order
/// still indexing the entries this update moved would send it to the wrong
/// game or off the end of the list. A frozen slate keeps both as they are, and
/// may, because its entries never move.
pub struct SourceUpdate<'a> {
    slate: &'a mut Slate,
    source: u8,
    refused: u8,
}

impl SourceUpdate<'_> {
    /// Games skipped so far because their id is longer than [`LISTED_ID`].
    /// Nothing here can log, so the caller says so.
    pub fn refused(&self) -> u8 {
        self.refused
    }

    /// Where the slate has this game, or where it has just been added.
    /// `None` if there is no room for it.
    fn place(&mut self, state: GameState, id: ListedId) -> Option<usize> {
        let source = self.source;
        let slate = &mut *self.slate;
        // The first of the league's games that this list has not named yet:
        // the place of the next one it does.
        let next = slate
            .entries
            .iter()
            .position(|entry| entry.source == source && !entry.listed);
        let known = slate
            .entries
            .iter()
            .position(|entry| entry.source == source && entry.id == id);
        let position = match known {
            Some(position) => position,
            None => {
                if slate.entries.is_full() && !slate.frozen {
                    // Room is made by the games this list has not named, of
                    // which there may be as many as it has new ones. One that
                    // it names further on is added again then.
                    let spare = slate
                        .entries
                        .iter()
                        .rposition(|entry| entry.source == source && !entry.listed)?;
                    slate.note_vanished(spare);
                    slate.set_rowless(spare, NO_ROW);
                    slate.entries.remove(spare);
                }
                let added = SlateEntry {
                    source,
                    state,
                    row: NO_ROW,
                    listed: false,
                    id,
                };
                slate.entries.push(added).ok()?;
                slate.entries.len() - 1
            }
        };
        match next {
            // Moving the games between the two up by one keeps every other
            // league's own order, which is all the order below reads.
            Some(next) if !slate.frozen && next < position && !slate.entries[position].listed => {
                slate.entries[next..=position].rotate_right(1);
                Some(next)
            }
            _ => Some(position),
        }
    }
}

impl Drop for SourceUpdate<'_> {
    fn drop(&mut self) {
        for position in 0..self.slate.entries.len() {
            self.slate.note_vanished(position);
        }
        if !self.slate.frozen {
            self.slate.drop_unlisted();
            let _ = self.slate.reindex();
        }
    }
}

impl ListSink for SourceUpdate<'_> {
    fn entry(&mut self, game: Game<'_>) -> bool {
        let Some(id) = listed_id(game.id) else {
            self.refused = self.refused.saturating_add(1);
            return true;
        };
        let Some(position) = self.place(game.state, id) else {
            // A frozen slate still wants the news of the games it has.
            return self.slate.frozen;
        };
        let entry = &mut self.slate.entries[position];
        entry.state = game.state;
        entry.listed = true;
        match &game.row {
            Some(row) => self.slate.set_row(position, SlateRow::new(&game, row)),
            None => self.slate.set_rowless(position, NO_ROW),
        }
        true
    }
}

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
//! * **A knob** ([`Slate::turn`]) walks all of it, in play or not, and pins the
//!   board where it stops. A day's finished game or tonight's start is one
//!   turn away while another game is being played.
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

use scoreboard_wire::GameState;

use crate::feed::{LeagueId, ListSink};
use crate::snapshot::GAME_ID;
use crate::text::{Text, set_folded};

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

#[derive(Debug, Clone, PartialEq, Eq)]
struct SlateEntry {
    source: u8,
    state: GameState,
    id: Text<GAME_ID>,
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
    /// Grouped by source only as an artifact of insertion; the order below is
    /// what imposes the configured one, so removals never have to shift.
    entries: heapless::Vec<SlateEntry, MAX_SLATE, u8>,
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
    /// The `(source, game id)` on screen, cached so a slate rebuild can put
    /// the index back on it even though the entries themselves moved. All
    /// there is of a held game.
    current: Option<(u8, Text<GAME_ID>)>,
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
            order: heapless::Vec::new(),
            rotating: 0,
            index: 0,
            locked: false,
            held: false,
            current: None,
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
        self.order.clear();
        self.rotating = 0;
        self.index = 0;
        self.held = false;
        self.current = None;
    }

    pub fn sources(&self) -> &[LeagueId] {
        &self.sources
    }

    /// Bytes the merged slate occupies — a budget line in its own right, and
    /// the same on the host and on `thumbv8m` (see [`crate::text::Text`]).
    pub const SIZE: usize = core::mem::size_of::<Self>();

    /// Replace one source's games: drop what it had, then take what
    /// [`crate::WireFeed::list`] decodes into the returned sink. What is on
    /// screen is only settled against the result at the next
    /// [`Slate::rebuild`].
    ///
    /// A source that fails to refresh simply never calls this, so it keeps its
    /// cached slate: a dead league feed must not blank the others. A payload
    /// that decodes partway and *then* errors leaves that source short until
    /// the next refresh — the transport failures that dominate in practice
    /// never get this far.
    pub fn update_source(&mut self, source: u8) -> SourceUpdate<'_> {
        self.entries.retain(|entry| entry.source != source);
        SourceUpdate {
            slate: self,
            source,
        }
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
    pub fn rebuild(&mut self) -> Settled {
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
        })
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

    /// Whether the merged slate still has this game — *anywhere*, not only in
    /// the rotation, and a game a pin is holding counts.
    ///
    /// The distinction matters because one game starting drops every other
    /// game out of the rotation without those games leaving the day. A
    /// consumer that keys state to a game (the crest warmer's index) wants the
    /// slate's answer, not the rotation's, or it discards and rebuilds that
    /// state every time a game starts. A held game is the same case over a
    /// longer wait: what is known about it is wanted again when it is back.
    pub fn lists(&self, source: u8, id: &str) -> bool {
        self.lists_for_itself(source, id)
            || (self.held
                && self
                    .current
                    .as_ref()
                    .is_some_and(|(held_source, held_id)| *held_source == source && held_id == id))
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
        let rotating = self.rotating as usize;
        if rotating == 0 {
            return;
        }
        let index = self.index as usize;
        self.index = if index < rotating {
            ((index + 1) % rotating) as u8
        } else {
            0
        };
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
    /// For a pin that has to go back to the game on the panel, because the
    /// game it was moved to turned out not to be there. The panel's game can
    /// itself be one that no list names: it was being held when the board
    /// left it, and its place went with the board. It is held again, in a
    /// place of its own, and only a slate with no place to spare refuses.
    pub fn pin_to(&mut self, source: u8, id: &str) -> bool {
        if self.seat(source, id) {
            self.locked = true;
            return true;
        }
        let room = self.held || !self.order.is_full();
        if !room || usize::from(source) >= self.sources.len() {
            return false;
        }
        self.let_go();
        let mut game = Text::new();
        set_folded(&mut game, id);
        self.current = Some((source, game));
        self.locked = true;
        self.hold()
    }

    /// Walk `clicks` games through everything listed, wrapping at either end,
    /// and pin the board where it stops: forward for a positive count, back
    /// for a negative one.
    ///
    /// Every turn ends pinned, including one that lands back on the game it
    /// left — a day with a single game, or a turn of exactly the day's length.
    /// Returns whether there was a game to land on; an empty board has nothing
    /// to walk and nothing to pin.
    ///
    /// A game a pin is holding is after the last listed game, so one click on
    /// from it is the top of the day and one back is the day's last game; and
    /// turning away from it is letting it go, because the pin goes with the
    /// turn.
    pub fn turn(&mut self, clicks: i32) -> bool {
        let games = self.order.len() as i32;
        if games == 0 {
            return false;
        }
        self.index = (self.index as i32 + clicks).rem_euclid(games) as u8;
        self.locked = true;
        self.sync_current();
        true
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
/// Dropping it puts the slate's order back in step with its entries. That is
/// what lets the slate be read, and turned, between one source's refresh and
/// the next: a refresh pass waits on the network between sources, a knob can
/// move in that wait, and an order still indexing the entries this update
/// replaced would send it to the wrong game or off the end of the list.
pub struct SourceUpdate<'a> {
    slate: &'a mut Slate,
    source: u8,
}

impl Drop for SourceUpdate<'_> {
    fn drop(&mut self) {
        let _ = self.slate.reindex();
    }
}

impl ListSink for SourceUpdate<'_> {
    fn entry(&mut self, state: GameState, id: &str) -> bool {
        let mut entry = SlateEntry {
            source: self.source,
            state,
            id: Text::new(),
        };
        set_folded(&mut entry.id, id);
        self.slate.entries.push(entry).is_ok()
    }
}

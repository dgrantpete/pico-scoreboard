//! The on-screen list of games: where its cursor is, what its frame is doing,
//! and which six rows are on the panel.
//!
//! The states are here and so is the arithmetic of rows and windows. What
//! moves the list from one state to the next is [`Course`](crate::Course),
//! because every one of those moves is also something done to the board: a pin,
//! a step of the rotation, a fetch that is owed.
//!
//! | State | What it is |
//! |---|---|
//! | [`Browse::Closed`] | A game's card, or whatever else the mode shows |
//! | [`Browse::Hand`] | A person is choosing. The frame rests on a row, and drains towards a jump unless the last jump failed |
//! | [`Browse::Loading`] | The framed game is being fetched |
//! | [`Browse::Idle`] | Nobody touched it: the rotation is passing through |
//!
//! **Places, not rows.** A cursor is a place in the slate's order, which is
//! frozen while the list is open, and becomes a row number only when it is
//! drawn. A game can gain or lose its row in a refresh, which renumbers the
//! rows after it and moves no place.

use scoreboard_wire::GameState;

use crate::slate::{Slate, SlateRow};
use crate::snapshot::{Millis, SLATE_FADE_MS, SLATE_ROWS, SlatePhase, SlateState};
use crate::sports::LocalClock;
use crate::store::{SlateInput, SlateRowInput, Store};

/// How long the list is up in each step of an idle rotation. It comes out of
/// the card's own time, so a lap of the day takes as long as it did.
pub const IDLE_LIST_MS: Millis = 6_000;

/// How long the idle list's frame rests on the game whose card was just up
/// before it moves to the next.
pub const IDLE_REST_MS: Millis = 1_500;

/// The shortest rotation period that passes through the list. Any shorter and
/// the list would be up for longer than the cards between.
pub const IDLE_MIN_ROTATION_MS: Millis = 2 * IDLE_LIST_MS;

/// How long the idle list waits for the next card, from when it opened.
///
/// Long enough for a slow pass over every league and a slow card after it. Past
/// that something is wrong, and the old card comes back until the backend
/// does. The limit is also on the slate, which is frozen under the list: games
/// that join the day are not taken in until it closes.
pub const IDLE_PATIENCE_MS: Millis = 60_000;

/// How long the list stays up untouched after a jump that failed. The menu's
/// own patience: the person has stopped, and the card is worth more.
pub const LIST_PATIENCE_MS: Millis = 10_000;

/// What the frame under a hand is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    /// Draining towards a jump, from the newest click.
    Dwelling { since: Millis },
    /// Whole, after a jump that failed: nothing is asked for again until a
    /// person asks. `since` is `None` until the first look at the clock after
    /// the failure, which is reported by a call that has none.
    Halted { since: Option<Millis> },
}

/// The idle list, between two cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Idle {
    /// The game whose card was up, and the one the rotation is stepping to.
    pub from: u8,
    pub to: u8,
    pub opened_ms: Millis,
    /// The rotation's step has been made: the board is on `to`.
    pub stepped: bool,
    /// The backend has answered for `to`, so there is nothing to wait for
    /// past the list's own time.
    pub answered: bool,
    /// The cut to `to`'s own window has been made, where it needs one.
    pub page_turned: bool,
}

impl Idle {
    const fn moves_ms(&self) -> Millis {
        self.opened_ms + IDLE_REST_MS
    }

    pub const fn page_turns_ms(&self) -> Millis {
        self.moves_ms() + SLATE_FADE_MS
    }

    /// When the list goes: at its time if the next card is there, and if it
    /// is not, when it has been waited for long enough.
    pub const fn closes_ms(&self) -> Millis {
        self.opened_ms
            + if self.answered {
                IDLE_LIST_MS
            } else {
                IDLE_PATIENCE_MS
            }
    }

    /// The row the frame is on, or is fading to.
    pub const fn framed(&self, now_ms: Millis) -> u8 {
        if now_ms >= self.moves_ms() {
            self.to
        } else {
            self.from
        }
    }

    /// Whether `to` is outside the window `from` is shown in: the wrap from
    /// the day's last game to its first.
    pub fn needs_page(&self, slate: &Slate) -> bool {
        let rows = Rows::of(slate);
        let (Some(from), Some(to)) = (rows.index_of(self.from), rows.index_of(self.to)) else {
            return false;
        };
        rows.visible(rows.window(from), to).is_none()
    }
}

/// The list, open or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Browse {
    #[default]
    Closed,
    Hand {
        cursor: u8,
        scroll: u8,
        rest: Rest,
    },
    Loading {
        cursor: u8,
        scroll: u8,
        since: Millis,
    },
    Idle(Idle),
}

impl Browse {
    /// Under a hand, or fetching what a hand chose: the rotation waits.
    pub const fn in_use(&self) -> bool {
        matches!(self, Browse::Hand { .. } | Browse::Loading { .. })
    }

    /// Rows above the window that is on the panel, with `place` brought into
    /// it.
    pub fn scroll_to(&self, slate: &Slate, place: u8) -> u8 {
        let rows = Rows::of(slate);
        let index = rows.index_or_next(place);
        let scroll = match *self {
            // Two rows above the game being left, so that it and its
            // neighbours are in view.
            Browse::Closed => rows.window(rows.index_or_next(slate.position())),
            Browse::Hand { scroll, .. } | Browse::Loading { scroll, .. } => scroll,
            Browse::Idle(idle) => idle_scroll(&idle, slate, &rows),
        };
        rows.follow(scroll, index)
    }

    /// Whether the game the frame belongs on still has a row to frame.
    pub fn framed_has_row(&self, slate: &Slate) -> bool {
        let place = match *self {
            Browse::Closed => return true,
            Browse::Hand { cursor, .. } | Browse::Loading { cursor, .. } => cursor,
            Browse::Idle(idle) => idle.to,
        };
        Rows::of(slate).index_of(place).is_some()
    }

    /// Put the list in the store as it now stands, or take it out.
    pub fn stage(&self, slate: &Slate, store: &mut Store, clock: LocalClock) {
        let rows = Rows::of(slate);
        let (scroll, cursor, phase) = match *self {
            Browse::Closed => return store.clear_slate(),
            Browse::Hand {
                cursor,
                scroll,
                rest,
            } => {
                let phase = match rest {
                    Rest::Dwelling { since } => SlatePhase::Dwelling { since },
                    Rest::Halted { .. } => SlatePhase::Resting,
                };
                (scroll, cursor, phase)
            }
            Browse::Loading {
                cursor,
                scroll,
                since,
            } => (scroll, cursor, SlatePhase::Loading { since }),
            Browse::Idle(idle) => {
                let scroll = idle_scroll(&idle, slate, &rows);
                let visible = |place| {
                    let index = rows.index_of(place)?;
                    rows.visible(scroll, index)
                };
                let phase = if idle.page_turned && idle.needs_page(slate) {
                    SlatePhase::Moving {
                        from: None,
                        at: idle.page_turns_ms(),
                    }
                } else {
                    SlatePhase::Moving {
                        from: visible(idle.from),
                        at: idle.moves_ms(),
                    }
                };
                return publish(&rows, scroll, visible(idle.to), phase, store, clock);
            }
        };
        let index = rows.index_or_next(cursor);
        let scroll = rows.follow(scroll, index);
        publish(
            &rows,
            scroll,
            rows.visible(scroll, index),
            phase,
            store,
            clock,
        );
    }
}

fn idle_scroll(idle: &Idle, slate: &Slate, rows: &Rows<'_>) -> u8 {
    let place = if idle.page_turned && idle.needs_page(slate) {
        idle.to
    } else {
        idle.from
    };
    rows.window(rows.index_or_next(place))
}

/// The place `clicks` rows on from `origin`, wrapping at either end, or `None`
/// when no game has a row.
///
/// Games without a row are not stopped on and not counted. One can still be
/// where the walk begins, being the game on the panel: the first click from it
/// is the nearest row in that direction. A game only a pin is holding is after
/// all of them, so from there that is the first row or the last.
pub(crate) fn walk(slate: &Slate, origin: u8, clicks: i32) -> Option<u8> {
    let rows = Rows::of(slate);
    let total = i32::from(rows.total);
    if total == 0 {
        return None;
    }
    let mut from = i32::from(rows.index_or_next(origin));
    if clicks > 0 && rows.index_of(origin).is_none() {
        from -= 1;
    }
    let index = (from + clicks % total).rem_euclid(total);
    slate.rows().nth(index as usize).map(|(place, ..)| place)
}

/// The slate's rows, by number: 0 is the top of the list.
struct Rows<'a> {
    slate: &'a Slate,
    total: u8,
}

impl<'a> Rows<'a> {
    fn of(slate: &'a Slate) -> Rows<'a> {
        Rows {
            slate,
            total: slate.rows().count() as u8,
        }
    }

    fn index_of(&self, place: u8) -> Option<u8> {
        let index = self.slate.rows().position(|(at, ..)| at == place)?;
        Some(index as u8)
    }

    /// The number of the row at `place`, or of the first one after it. That
    /// is one past the last row when there is none after it either.
    fn index_or_next(&self, place: u8) -> u8 {
        self.slate.rows().take_while(|&(at, ..)| at < place).count() as u8
    }

    fn last_scroll(&self) -> u8 {
        self.total.saturating_sub(SLATE_ROWS as u8)
    }

    /// The window that has row `index` third from its top, or as near as the
    /// ends of the list allow.
    fn window(&self, index: u8) -> u8 {
        index.saturating_sub(2).min(self.last_scroll())
    }

    /// `scroll`, moved no further than it takes to show row `index` with the
    /// row on either side of it. So the frame walks down to the fifth row and
    /// then the list moves under it, and going up to the second.
    fn follow(&self, scroll: u8, index: u8) -> u8 {
        let rows = SLATE_ROWS as u8;
        scroll
            .min(index.saturating_sub(1))
            .max((index + 2).saturating_sub(rows))
            .min(self.last_scroll())
    }

    /// Where row `index` is in the window, if it is in it.
    fn visible(&self, scroll: u8, index: u8) -> Option<u8> {
        index
            .checked_sub(scroll)
            .filter(|&row| usize::from(row) < SLATE_ROWS)
    }
}

fn publish(
    rows: &Rows<'_>,
    scroll: u8,
    cursor: Option<u8>,
    phase: SlatePhase,
    store: &mut Store,
    clock: LocalClock,
) {
    let window: heapless::Vec<SlateRowInput<'_>, SLATE_ROWS> = rows
        .slate
        .rows()
        .skip(usize::from(scroll))
        .take(SLATE_ROWS)
        .map(|(_, state, row)| row_input(state, row))
        .collect();
    store.set_slate(
        SlateInput {
            rows: &window,
            cursor,
            phase,
            scroll,
            total: rows.total,
        },
        clock,
    );
}

/// One game's row as the screen takes it. The texts go as the slate has them:
/// [`Store::set_slate`] is what folds them for the panel's fonts.
fn row_input(state: GameState, row: &SlateRow) -> SlateRowInput<'_> {
    // First, because a called-off game keeps whatever state the feed gave it.
    let state = if row.called_off() {
        SlateState::CalledOff
    } else {
        match state {
            GameState::Pregame => SlateState::Upcoming,
            GameState::Live if row.stopped() => SlateState::Stopped,
            GameState::Live => SlateState::Playing { arrow: row.arrow() },
            GameState::Final => SlateState::Final,
        }
    };
    SlateRowInput {
        abbreviations: [row.away.as_str(), row.home.as_str()],
        scores: row.scores,
        colors: row
            .colors()
            .map(|color| [color.red(), color.green(), color.blue()]),
        start: row.start,
        status: row.status.as_str(),
        state,
    }
}

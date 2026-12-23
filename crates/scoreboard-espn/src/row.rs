//! What a games list says about each game: the row a unit's on-screen list
//! draws, built from the same per-event scratch the details are.
//!
//! Each sport's table hands [`list_game`] its two teams, its start time and
//! what its status column says; everything the sports agree on is decided
//! here, once: the words, the called-off rule, and what a bad row costs.
//!
//! **A game never leaves the list because its row is bad.** The table's own
//! required fields decide whether an event is listed at all, exactly as
//! before rows existed. A listed game whose sides cannot be told apart, whose
//! team has no abbreviation, or whose score does not parse is listed without
//! a row; a missing or bad colour is black (0), which the device's colour
//! rule lifts or swaps for the other; a bad date is an unknown start (0).

use core::fmt::Write as _;

use scoreboard_wire::games::{Game, InningArrow, Row, MAX_STATUS_BYTES};
use scoreboard_wire::{GameState, TeamColors, TeamState};

use crate::common::{order_home_away, saturate_score, set_text, EText, HomeAway};

/// The status column's text: at most five glyphs.
pub type StatusWord = heapless::String<MAX_STATUS_BYTES>;

/// One listed game. Strings are bound at the wire's string cap like every
/// extract's; the list's own tighter abbreviation bound is applied by the
/// caller, which can name the team it cuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListGame {
    pub id: EText,
    pub state: GameState,
    /// Play is stopped: halftime, or the end of a period.
    pub stopped: bool,
    /// The half of the inning in play; baseball only, absent between halves.
    pub arrow: Option<InningArrow>,
    /// Postponed or cancelled.
    pub called_off: bool,
    pub row: Option<ListRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    pub away: RowTeam,
    pub home: RowTeam,
    /// Unix epoch seconds, UTC; 0 is unknown.
    pub start: u32,
    /// Empty before a game, and in a live one whose first period has not
    /// begun.
    pub status: StatusWord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTeam {
    pub abbreviation: EText,
    /// 0 before a game and in one that was called off, whatever ESPN sends.
    pub score: u16,
    pub colors: TeamColors,
}

impl ListGame {
    /// The borrowed wire-shaped view over this game's own storage.
    pub fn as_game(&self) -> Game<'_> {
        Game {
            state: self.state,
            id: &self.id,
            stopped: self.stopped,
            arrow: self.arrow,
            called_off: self.called_off,
            row: self.row.as_ref().map(|row| Row {
                away: row.away.view(),
                home: row.home.view(),
                start: row.start,
                status: &row.status,
            }),
        }
    }
}

impl RowTeam {
    fn view(&self) -> TeamState<'_> {
        TeamState {
            abbreviation: &self.abbreviation,
            score: self.score,
            colors: self.colors,
        }
    }
}

// ------------------------------------------------------------- the builder

/// What a sport's table knows about one event it lists.
pub(crate) struct Event<'a> {
    pub id: &'a str,
    pub state: GameState,
    /// `status.type.description`, the one field that names a called-off game.
    pub description: Option<&'a str>,
    pub start: Option<u32>,
    /// The competitors in arrival order.
    pub teams: [Team<'a>; 2],
    pub play: Play,
}

pub(crate) struct Team<'a> {
    pub home_away: Option<HomeAway>,
    pub abbreviation: &'a str,
    /// `None` when ESPN's score does not parse, which costs a started game
    /// its row and means nothing before the start.
    pub score: Option<u32>,
    pub colors: TeamColors,
}

/// What the status column and the icon beside it say. The default is a game
/// still to start, whose column shows the start time.
#[derive(Default)]
pub(crate) struct Play {
    pub status: StatusWord,
    pub stopped: bool,
    pub arrow: Option<InningArrow>,
}

impl Play {
    /// A word and nothing else: a result.
    pub fn result(status: StatusWord) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }
}

pub(crate) fn list_game(event: Event<'_>) -> ListGame {
    let mut id = EText::new();
    set_text(&mut id, event.id);
    // A called-off game is neither in play nor finished, whichever state
    // ESPN files it under, so its word replaces the play's.
    let called_off = event.description.and_then(called_off_word);
    let play = match called_off {
        Some(text) => Play::result(word(text)),
        None => event.play,
    };
    let scored = called_off.is_none() && event.state != GameState::Pregame;
    ListGame {
        id,
        state: event.state,
        stopped: play.stopped,
        arrow: play.arrow,
        called_off: called_off.is_some(),
        row: row(event.teams, event.start, play.status, scored),
    }
}

fn row(
    [first, second]: [Team<'_>; 2],
    start: Option<u32>,
    status: StatusWord,
    scored: bool,
) -> Option<ListRow> {
    let (home, away) = order_home_away((first.home_away?, first), (second.home_away?, second))?;
    Some(ListRow {
        away: row_team(away, scored)?,
        home: row_team(home, scored)?,
        start: start.unwrap_or(0),
        status,
    })
}

fn row_team(team: Team<'_>, scored: bool) -> Option<RowTeam> {
    if team.abbreviation.is_empty() {
        return None;
    }
    let mut abbreviation = EText::new();
    set_text(&mut abbreviation, team.abbreviation);
    Some(RowTeam {
        abbreviation,
        score: if scored {
            saturate_score(team.score?)
        } else {
            0
        },
        colors: team.colors,
    })
}

// --------------------------------------------------------------- the words
// The game screens' words (`scoreboard-model`'s `periods.rs` and
// `sports.rs`), in the short forms five glyphs leave room for.

/// The word for a game that will not be played as scheduled, from ESPN's
/// `status.type.description`; `None` for every other game.
///
/// The one place these words are written. ESPN spells the second "Canceled"
/// for some sports; both spellings are taken.
fn called_off_word(description: &str) -> Option<&'static str> {
    match description {
        "Postponed" => Some("PPD"),
        "Canceled" | "Cancelled" => Some("CANC"),
        _ => None,
    }
}

/// Regulation's periods by name; overtime is every period past them.
pub(crate) const QUARTERS: &[&str] = &["Q1", "Q2", "Q3", "Q4"];
pub(crate) const HALVES: &[&str] = &["1ST", "2ND"];
const THIRDS: &[&str] = &["1ST", "2ND", "3RD"];

/// The period in play: its name through regulation, then OT, 2OT. Period 0,
/// a live game that has not begun its first, has none.
pub(crate) fn period_word(regulation: &[&str], period: u8) -> StatusWord {
    let Some(index) = usize::from(period).checked_sub(1) else {
        return StatusWord::new();
    };
    match regulation.get(index) {
        Some(name) => word(name),
        None => match index - regulation.len() {
            0 => word("OT"),
            extra => formatted(format_args!("{}OT", extra + 1)),
        },
    }
}

/// The result after `periods`: FINAL, F/OT, F/2OT.
pub(crate) fn final_word(regulation: &[&str], periods: u8) -> StatusWord {
    match usize::from(periods).saturating_sub(regulation.len()) {
        0 => word("FINAL"),
        // Ten overtimes do not fit the column; the count goes, not the "OT".
        overtimes @ 2..=9 => formatted(format_args!("F/{overtimes}OT")),
        _ => word("F/OT"),
    }
}

/// Hockey's period 5 is the shootout in the regular season and the second
/// overtime in the playoffs.
pub(crate) fn hockey_period_word(period: u8, playoffs: bool) -> StatusWord {
    if is_shootout(period, playoffs) {
        word("SO")
    } else {
        period_word(THIRDS, period)
    }
}

pub(crate) fn hockey_final_word(periods: u8, playoffs: bool) -> StatusWord {
    if is_shootout(periods, playoffs) {
        word("F/SO")
    } else {
        final_word(THIRDS, periods)
    }
}

fn is_shootout(period: u8, playoffs: bool) -> bool {
    !playoffs && period >= 5
}

/// The inning alone; the arrow beside it is the half.
pub(crate) fn inning_word(inning: u8) -> StatusWord {
    formatted(format_args!("{inning}"))
}

/// Baseball counts innings only past nine.
pub(crate) fn innings_final_word(innings: u8) -> StatusWord {
    if innings >= 10 {
        formatted(format_args!("F/{innings}"))
    } else {
        word("FINAL")
    }
}

/// Soccer's phase, never the minute: 3 and 4 are extra time's halves, 5 the
/// shootout.
pub(crate) fn soccer_phase_word(half: u8) -> StatusWord {
    word(match half {
        0 => "",
        1 => "1ST",
        2 => "2ND",
        3 | 4 => "ET",
        _ => "PENS",
    })
}

/// A word that fits the column; the tests run every one through here.
pub(crate) fn word(text: &str) -> StatusWord {
    formatted(format_args!("{text}"))
}

fn formatted(args: core::fmt::Arguments<'_>) -> StatusWord {
    let mut out = StatusWord::new();
    // Every caller's text fits: periods are `u8`, so the longest are
    // "251OT", "F/9OT" and "F/255".
    let fits = out.write_fmt(args).is_ok();
    debug_assert!(fits, "a status word outgrew the column");
    out
}

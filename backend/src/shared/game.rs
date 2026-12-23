//! Cross-sport outbound game primitives: the games-list contract and the
//! season record, shared verbatim by every sport's handlers and transforms.

use serde::Serialize;
use utoipa::ToSchema;

use crate::shared::team::TeamState;

/// One entry in the games list: an ESPN event id, its current state, and what
/// one line of an on-screen list shows. The firmware needs the state to know
/// which detail payload to expect and to order its rotation (finals, then
/// pregames) when no game is live.
///
/// The packed list fielded units read carries the id and the state alone.
#[derive(Serialize, ToSchema, Clone, PartialEq, Eq, Debug)]
pub struct GameListEntry {
    pub id: String,
    pub state: GameState,
    /// Play is stopped: halftime, or the end of a period.
    pub stopped: bool,
    /// The half of the inning in play; baseball only, null between halves.
    pub arrow: Option<InningArrow>,
    /// Postponed or cancelled.
    pub called_off: bool,
    /// Null when ESPN's event has no usable pair of teams or scores: the game
    /// is still in the league's list, it only cannot be drawn there.
    pub row: Option<GameRow>,
}

/// Top or bottom of the inning.
#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum InningArrow {
    Up,
    Down,
}

/// What one line of the on-screen list shows.
#[derive(Serialize, ToSchema, Clone, PartialEq, Eq, Debug)]
pub struct GameRow {
    /// The score is 0 before the game and in one that was called off.
    pub away: TeamState,
    pub home: TeamState,
    /// Unix epoch seconds, UTC; 0 is unknown.
    pub start_time: u32,
    /// The period or result, at most five characters ("Q3", "F/OT"); empty
    /// before the game, whose line shows the start time.
    pub status: String,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum GameState {
    Pregame,
    Live,
    Final,
}

impl GameState {
    /// The single source of the numeric state code, shared by the ETag cache
    /// tokens (`"{id}:{code}"`) and the wire `state` byte. Pregame=0, Live=1,
    /// Final=2.
    pub fn code(self) -> u8 {
        match self {
            GameState::Pregame => 0,
            GameState::Live => 1,
            GameState::Final => 2,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct Record {
    pub wins: u16,
    pub losses: u16,
}

/// The live sub-state shared by the clock-stopping sports (NBA + football):
/// breaks render without a meaningful clock, so the phase — not the clock
/// string — decides the live view. Same three states, same wire codes across
/// both sports.
#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum LivePhase {
    InProgress,
    Halftime,
    EndOfPeriod,
}

impl LivePhase {
    /// The numeric wire `phase` byte: in-progress=0, halftime=1,
    /// end-of-period=2 (see the live layouts in `wire.rs`).
    pub fn code(self) -> u8 {
        match self {
            LivePhase::InProgress => 0,
            LivePhase::Halftime => 1,
            LivePhase::EndOfPeriod => 2,
        }
    }
}

/// Home or away side. Shared by football (which side has the ball) and soccer
/// (which side an event belongs to); the wire carries it as a single flag bit
/// per sport. Distinct from the inbound [`crate::espn::types::HomeAway`], which
/// is ESPN's deserialization contract.
#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Home,
    Away,
}

/// The most recent play: display text plus a change-detection `id` the firmware
/// compares between polls to trigger its flash. Shared by MLB, NBA, and football
/// (soccer's play-by-play `Commentary` is a distinct type).
#[derive(Serialize, ToSchema)]
pub struct LastPlay {
    pub id: String,
    pub text: String,
}

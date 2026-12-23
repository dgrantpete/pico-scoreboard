#![no_std]
//! The scoreboard's display state: what the five sports mean, what the panel
//! shows, and the rules for getting from one to the other.
//!
//! This is the port of `firmware/src/scoreboard/state.py` (plus the semantic
//! halves of the sport parsers, `textfold.py`, and `poller.py`'s slate
//! handling). It owns:
//!
//! - [`ScoreboardSnapshot`] — the core-0 → core-1 handoff, bounded and owned,
//!   with no borrow into any receive buffer.
//! - [`Store`] — the authoritative state and every rule for changing it,
//!   including the view-identity rule that decides when an animation restarts.
//! - [`Slate`] — the merged games list and the live-first rotation over it,
//!   and [`Warmer`] over the top of it: which crest an idle poller should
//!   fetch next, so a skip lands on a game whose logos are already in the pool.
//! - [`Course`] — every decision the poll loop makes between two requests, the
//!   on-screen list of games ([`browse`]) among them.
//! - [`WireFeed`] — decodes the backend's packed format, the one way upstream
//!   data arrives.
//!
//! No hardware, no embassy, no allocator: everything here is `core` plus
//! `heapless`, and every rule is exercised by host tests.

#[cfg(test)]
extern crate std;

pub mod basketball;
pub mod browse;
pub mod channel;
pub mod color;
pub mod feed;
pub mod led;
pub mod periods;
pub mod poll;
pub mod prefetch;
pub mod slate;
pub mod snapshot;
pub mod sports;
pub mod store;
pub mod text;

#[cfg(test)]
mod tests;

pub use channel::{Publisher, Reader, SnapshotChannel};
pub use color::{Rgb888, UiColors};
pub use feed::{GameDetail, LeagueId, ListSink, Sport, WireFeed};
pub use poll::{Course, FailureTracker, PollError, SkipKind, SkipMachine, SkipVerdict, Transport};
pub use prefetch::{Crest, Warmer};
pub use slate::{Settled, Slate, SlateRow};
pub use snapshot::{Millis, Mode, ScoreboardSnapshot, SetupReason, ToastKind};
pub use sports::{LocalClock, PregameInput, PregameSideInput};
pub use store::{Logos, MenuRowInput, SlateInput, SlateRowInput, StartupExit, Store};
pub use text::Text;

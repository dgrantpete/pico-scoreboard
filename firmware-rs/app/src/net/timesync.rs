//! The wall clock: one `GET /time`, and what depends on having had one.
//!
//! Port of `main.py:453-488`. MicroPython set `machine.RTC()` from the reply
//! and returned the UTC offset for the poller to hold; there is no RTC here and
//! SPEC §7.4 says so — the epoch and the offset are anchored against
//! `embassy_time::Instant`, which is the only monotonic clock the firmware has
//! and the one every other deadline already rides.
//!
//! # `None` is not `Some(0)`
//!
//! The distinction `main.py` was explicit about, and the reason this stores two
//! values instead of one: a device that does not know its offset omits a
//! pregame card's start time entirely rather than showing one computed in the
//! wrong timezone. UTC itself is a legitimate answer. [`local_clock`] carries
//! the difference into [`LocalClock`], which is where the model acts on it.
//!
//! Both values therefore need an *unset* state that is not a plausible reading,
//! and neither can use zero: [`UNSYNCED`] for the epoch, [`OFFSET_UNKNOWN`] for
//! the offset.
//!
//! # Why this is a phase of the poll loop and not a task of its own
//!
//! It wants the same things the poller has: an [`ApiClient`], a receive buffer,
//! and a TCP socket. Giving it its own would put a second request in flight
//! against a client whose entire design — one buffer, one connection, one
//! caller — exists to make that impossible, and would cost a second socket out
//! of `net`'s budget for one request an hour. `main.py` ran the sync inline in
//! the boot sequence for the same reason: it is a step, not a service.

use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use embassy_time::{Duration, Instant};
use scoreboard_model::poll::PollError;
use scoreboard_model::sports::LocalClock;

use crate::net::api_client::{ApiClient, url};

/// Between syncs once one has worked since power-up, whether or not the last
/// one did: a unit whose sync fails still has a clock and an offset to go on.
///
/// An hour is how late a change to or from daylight saving may reach the
/// panel: the offset is the backend's to work out, and the unit has only its
/// last answer. The clock is set again by the same reply, which moves it by a
/// second or so. Nothing measures time with it: it dates the pregame card,
/// the events and the log.
const PERIOD: Duration = Duration::from_secs(60 * 60);

/// Between syncs until the first one works. Shorter than [`PERIOD`] because
/// such a unit has no clock at all, and shows no start times until it does.
const FIRST_SYNC_RETRY: Duration = Duration::from_secs(60);

/// Unix seconds at the device's epoch (`Instant` zero), or [`UNSYNCED`].
static EPOCH_AT_BOOT: AtomicU32 = AtomicU32::new(UNSYNCED);

/// The backend's lookup of this unit's network address, in seconds east of
/// UTC, or [`OFFSET_UNKNOWN`] until there has been one. An offset set by hand
/// outranks it: see [`utc_offset_s`].
static UTC_OFFSET_S: AtomicI32 = AtomicI32::new(OFFSET_UNKNOWN);

/// `EPOCH_AT_BOOT` before a successful sync. Zero would be a real, if absurd,
/// answer — 1970 — and this has to be distinguishable from one.
const UNSYNCED: u32 = 0;

/// [`UTC_OFFSET_S`] before anything has written a real offset.
///
/// **Zero cannot mean this**, which is the whole reason a sentinel exists: UTC
/// is a legitimate offset that the backend genuinely serves, so a device
/// holding `0` has to be distinguishable from one that has been told nothing.
/// Initialising to `0` instead would let a device whose epoch is anchored but
/// whose offset has not been written claim to be in UTC, rendering pregame
/// times in the wrong timezone rather than omitting them. That is exactly what
/// the module docs' "`None` is not `Some(0)`" section exists to prevent.
///
/// `i32::MIN` is unreachable as a real value by a wide margin: offsets live
/// within ±14 h, which is ±50,400.
const OFFSET_UNKNOWN: i32 = i32::MIN;

/// The device's notion of local time, for the pregame start-time line.
///
/// The epoch gates everything: without a clock there is no local time to show,
/// so an unsynced device answers `None` even with an offset set by hand.
pub fn local_clock() -> LocalClock {
    let epoch = EPOCH_AT_BOOT.load(Ordering::Relaxed);
    if epoch == UNSYNCED {
        return LocalClock {
            now_epoch_s: 0,
            utc_offset_s: None,
        };
    }
    let now_epoch_s = epoch.saturating_add(Instant::now().as_secs() as u32);
    LocalClock {
        now_epoch_s,
        utc_offset_s: utc_offset_s(),
    }
}

/// The UTC offset in use, in seconds: the manual override, then the backend's
/// lookup, then `None`.
///
/// Apart from [`local_clock`] because the settings page shows it whether or
/// not the clock has synced.
pub fn utc_offset_s() -> Option<i32> {
    let network = UTC_OFFSET_S.load(Ordering::Relaxed);
    scoreboard_config::timezone::offset_in_use_s(
        crate::timezone::manual_minutes(),
        (network != OFFSET_UNKNOWN).then_some(network),
    )
}

/// Fetch the clock and the offset, and keep both. Returns how long until the
/// next attempt. After a failure the last answer stays in use.
///
/// A failure is logged and nothing else: it must not count against the poll's
/// failure streak, because `main.py` returned `None` from a failed sync and
/// carried on. The visible consequence, before the first success, is a pregame card with no start time,
/// which is the designed answer to not knowing the time.
pub async fn sync(client: &mut ApiClient, buffer: &mut [u8], base: &str) -> Duration {
    if let Err(error) = fetch(client, buffer, base).await {
        crate::error!("time: sync failed, {}", crate::poller::describe(&error));
    }
    if EPOCH_AT_BOOT.load(Ordering::Relaxed) == UNSYNCED {
        FIRST_SYNC_RETRY
    } else {
        PERIOD
    }
}

async fn fetch(client: &mut ApiClient, buffer: &mut [u8], base: &str) -> Result<(), PollError> {
    let endpoint = url(base, format_args!("/time"))?;
    let time = client.time(&endpoint, buffer).await?;
    anchor(time.unix_seconds);
    match time.utc_offset_s {
        Some(offset) => {
            UTC_OFFSET_S.store(offset, Ordering::Relaxed);
            crate::debug!(
                "time: synced, unix {}, utc offset {} s",
                time.unix_seconds,
                offset
            );
        }
        // The last answer stays: a lookup that finds nothing now is no
        // evidence that the unit has moved.
        None => crate::debug!(
            "time: synced, unix {}, the backend has no utc offset for this network",
            time.unix_seconds
        ),
    }
    Ok(())
}

/// Pin the Unix second to [`Instant`] zero.
///
/// The arithmetic below is the whole of SPEC §7.4's "there is no RTC here".
fn anchor(unix_seconds: u32) {
    let uptime = Instant::now().as_secs() as u32;
    EPOCH_AT_BOOT.store(
        unix_seconds.saturating_sub(uptime).max(1),
        Ordering::Relaxed,
    );
    // The ring log's stamps become real from here on. Entries already recorded
    // keep the boot-relative ones they were written with — rewriting them would
    // move a client's `?since=` cursor onto a different entry.
    crate::ringlog::set_wall_clock(unix_seconds);
}

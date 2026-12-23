//! The timezone offset a person set by hand, if anybody did.
//!
//! A unit has no timezone database. What it is told comes from one of two
//! places, in this order:
//!
//! 1. **The manual override**, which this module keeps: a fixed offset
//!    somebody chose on the settings page. It does not follow daylight saving.
//! 2. **The backend's lookup** of the network address the unit asks from
//!    (`backend/src/clock.rs`, `/time`'s `utc_offset`), which
//!    [`crate::net::timesync`] fetches and keeps. It is asked again hourly,
//!    so a change to or from daylight saving reaches the unit within the hour.
//!
//! With neither, the unit has no local time and leaves start times off the
//! panel. [`crate::net::timesync::utc_offset_s`] is where the two meet.
//!
//! # Why the browser is not asked
//!
//! Until 2026-12-21 the settings page posted its browser's timezone on every
//! visit, and that outranked the backend. A unit set up in one home and given
//! to another kept the giver's timezone until the recipient opened the page,
//! which nobody does to a scoreboard that works. The address a unit asks from
//! moves with the unit. So nothing here is written unless a person asked for
//! it.
//!
//! # Why this is not part of the configuration document
//!
//! It was given a key of its own when a page load wrote it, and units in the
//! field hold overrides under that key.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

pub use scoreboard_config::timezone::{Document, InvalidOffset};

/// The override in force, in minutes east of UTC. Read from flash once at
/// boot, so that the poll loop's reads never touch it. Only [`load`] and
/// [`apply`] write it, both from core 0.
static MANUAL_MINUTES: Mutex<CriticalSectionRawMutex, Cell<Option<i16>>> =
    Mutex::new(Cell::new(None));

/// Read the stored override and put it in force.
///
/// Call once from `main` **before core 1 starts**, for the reason
/// [`crate::storage::install`] gives: the flash read is free until the render
/// loop is up.
pub fn load() {
    let manual = crate::storage::load_timezone();
    match manual {
        Some(minutes) => crate::debug!("timezone: set by hand, offset {} min", minutes as i32),
        None => crate::debug!("timezone: not set by hand; the backend's lookup is used"),
    }
    MANUAL_MINUTES.lock(|slot| slot.set(manual));
}

/// The override in force, in minutes east of UTC, or `None` if there is none.
pub fn manual_minutes() -> Option<i16> {
    MANUAL_MINUTES.lock(|slot| slot.get())
}

/// Set the override, or clear it with `None`. `false` if it was not saved.
///
/// Flash is written only when the value changed, because a write costs the
/// panel a frame.
///
/// The flash write happens first and the RAM copy second, so a failed write
/// leaves the unit using what flash holds rather than a value it would lose
/// at the next boot.
pub fn apply(manual: Option<i16>) -> bool {
    if manual_minutes() == manual {
        return true;
    }
    if !crate::storage::save_timezone(manual) {
        return false;
    }
    MANUAL_MINUTES.lock(|slot| slot.set(manual));
    match manual {
        Some(minutes) => crate::debug!("timezone: set by hand, offset {} min", minutes as i32),
        None => crate::debug!("timezone: override cleared"),
    }
    true
}

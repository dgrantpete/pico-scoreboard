//! Hardware descriptions: what each unit is told is wired to its Pico.
//!
//! # Before deploying: this backend serves no firmware from an old sidecar
//!
//! A backend built from a tree whose `fw_dist/<channel>/manifest.json` has no
//! `"hardware"` key serves no firmware on that channel: `/fw/manifest` and
//! `/fw/image` answer 404 to every unit, and the log says why at startup.
//! That is deliberate ([`crate::fw_update::FwImage::load`]). A sidecar
//! without the key belongs to an image with its pins compiled in, and once
//! units exist that are wired differently, no unit may be handed one. So
//! deploy this backend together with an image published by a
//! `tools/build.py publish-fw` that writes the key, not ahead of it.
//!
//! Units are not all built alike, and the firmware no longer carries a pin
//! map of its own: a unit asks `GET /hw/<chip id>` what it is, and drives
//! nothing off the module until it holds an answer it can wire. The format,
//! and the checks that decide what can be wired, are
//! [`scoreboard_hardware`]'s; this module is the table of answers and the
//! route that serves one.
//!
//! # The table
//!
//! `devices.json`, beside this file: one row per unit, keyed by the chip ID
//! the unit sends as `X-Device-Id` (sixteen lowercase hex digits), holding
//! that unit's description as a person writes it. It is compiled into the
//! binary, so the table that is served is the table that was reviewed and
//! deployed, and changing a unit's wiring is a commit.
//!
//! Review is the only check on a row that is valid and wrong. A row that
//! says a panel is on pins where it is not passes everything here, and the
//! unit will drive those pins.
//!
//! # No key
//!
//! `/hw/*` is not behind an API key. What it serves is in the repository
//! for anyone to read, and the only thing a key could do is fail: a unit
//! whose key went wrong would be a unit with no description and a dark
//! panel.
//!
//! # Firmware follows the table
//!
//! The table also decides who is offered firmware: see
//! [`scoreboard_hardware::gate`], and the gate in [`crate::fw_update`].

pub mod handler;
mod table;

pub use handler::get_hardware;
pub use table::{Fault, Table};

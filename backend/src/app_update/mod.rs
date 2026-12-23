//! OTA app updates for the MicroPython firmware, which **no unit runs** (the
//! owner, 2026-12-23). The Rust firmware updates from [`crate::fw_update`].
//!
//! Serves the last MicroPython app — a ROMFS image produced by
//! `tools/build.py publish-app` and baked into the deploy at
//! `app_dist/pico.romfs` — plus a tiny manifest that firmware polled daily.
//! Its update decision is pure content identity: if the
//! manifest's sha256 differs from the sha of the image it is running
//! (`/app_version` on the device), it downloads and applies. Rollbacks are
//! therefore just publishing an older image.

pub mod handler;

pub use handler::{AppImage, AppManifest, get_app_image, get_app_manifest};

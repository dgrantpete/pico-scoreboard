//! The Rust firmware's OTA surface: `/fw/manifest` and `/fw/image`.
//!
//! Deliberately a **parallel** surface to [`crate::app_update`], not a
//! new version of it. `/app/*` serves a MicroPython ROMFS image, and while units
//! ran that firmware its request contract could not change. **No unit runs it
//! now** (the owner, 2026-12-23), so `/app/*` can be deleted with nothing here
//! to rename. `/fw/*` serves a signed whole-flash image for the Rust firmware's
//! active partition.
//!
//! The two also differ in what makes them trustworthy, which is why they do not
//! share an API key — see [`crate::auth::FwApiKey`].

pub mod handler;

pub use handler::{FwImage, FwImages, FwManifest, get_fw_image, get_fw_manifest};

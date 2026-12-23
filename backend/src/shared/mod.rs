//! Cross-sport outbound primitives: only what more than one sport genuinely
//! shares. Sport-specific models stay in their sport's module.

#[cfg(test)]
mod device_tests;
pub mod etag;
pub mod game;
pub mod handler;
#[cfg(test)]
mod list_tests;
pub mod team;
pub mod wire;

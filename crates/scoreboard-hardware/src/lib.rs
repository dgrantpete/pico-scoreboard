//! The hardware description: how a unit learns what is wired to its Pico.
//!
//! Units are not all built alike. One has two buttons and a light sensor,
//! another a rotary encoder and no sensor, and their panels are on different
//! GPIOs. A unit is told which it is by a small JSON document, kept by the
//! backend under the chip's ID and cached in the device's flash, and it
//! drives nothing off the Pico module until it holds one that passes
//! [`validate`].
//!
//! This crate is the two decisions in that with no hardware in them: what a
//! document says ([`Description`]) and whether what it says can be wired
//! ([`validate`], which returns the [`Hardware`] the firmware acts on). The
//! backend links it too, so the two ends cannot disagree about either.
//!
//! Two more follow from a unit having to *get* its description, and they are
//! here for the same reason. [`sync`] is what a unit does with the
//! descriptions in its flash and the one the backend offers it: which it is
//! bound to as it starts, when another may take its place, and when new
//! firmware has driven the unit from one for long enough to be kept.
//! [`gate`] is which units the backend offers firmware to.
//!
//! And [`report`] is the way back: what a unit says its pins are doing, read
//! from the chip, to be put beside what its description says they should be.
//!
//! ```
//! use scoreboard_hardware::{Controls, Description, MAX_JSON_LEN, validate};
//!
//! let fetched = br#"{
//!     "v": 1,
//!     "i2c": [],
//!     "display": { "data_base": 0, "clock_base": 6, "output_enable": 8, "address_base": 9 },
//!     "light_sensor": null,
//!     "controls": { "type": "encoder", "a": 18, "b": 19, "push": 20 },
//!     "panel_power": null
//! }"#;
//!
//! let description = Description::from_json(fetched).unwrap();
//! let hardware = validate(&description).unwrap();
//! assert_eq!(
//!     hardware.controls(),
//!     Some(Controls::Encoder { a: 18, b: 19, push: 20 })
//! );
//!
//! // What goes to flash is the stored form, not the bytes that arrived.
//! let mut stored = [0u8; MAX_JSON_LEN];
//! let len = description.to_json(&mut stored).unwrap();
//! assert_eq!(Description::from_json(&stored[..len]), Ok(description));
//! ```
//!
//! # What a description may say
//!
//! Things are named by what they are: a display, a light sensor, controls.
//! There is no name for a board, and no field that means "like that other
//! unit".
//!
//! Each item is `null` or carries its own wiring. Where there is more than
//! one kind of a thing, `"type"` says which, and the members beside it are
//! that type's and no other's.
//!
//! Where the PIO needs pins to be adjacent, one base pin is written and
//! stands for the run, so a run that is not adjacent cannot be written down.
//! Where the chip leaves two pins free of each other, both are written.
//!
//! # All or nothing
//!
//! A description is used whole or refused whole. Reading refuses any document
//! that is not exactly a version-1 description ([`ReadError`]); [`validate`]
//! refuses any description that cannot be wired ([`Invalid`]):
//!
//! * every GPIO is on the Pico 2 W's headers, GP0 to GP22 and GP26 to GP28,
//!   and that goes for every pin of a run and not just its base;
//! * no GPIO has two jobs;
//! * an I2C bus has its data line on an even GPIO and its clock on an odd
//!   one, both belonging to one controller, and no other bus on it;
//! * a sensor's bus is one the description declares.
//!
//! A bus that nothing uses is allowed. It says something true about the
//! board, its pins are kept from every other job, and the firmware leaves it
//! alone.
//!
//! No item reads an analog voltage yet. The first one that does brings the
//! rule that it sits on GP26 to GP28 with it, as a check in
//! [`validate`].

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

mod check;
mod format;
pub mod gate;
pub mod report;
pub mod sync;

pub use check::{Field, Hardware, I2cBus, I2cController, Invalid, ResolvedLightSensor, validate};
pub use format::{
    BufferTooSmall, Controls, Description, DisplayPins, I2cPins, LightSensor, MAX_I2C_BUSES,
    MAX_JSON_LEN, PanelPower, ReadError, V1, VERSION,
};

//! Everything the physical world tells the scoreboard.
//!
//! Four sources of input, four modules, and none of them touches hardware:
//!
//! * [`button`] — the PIO debounce program and the *whole* of its consumer
//!   side: decoding a FIFO word into an edge, reconstructing when that edge
//!   happened from the PIO counter, and folding an edge stream into short and
//!   long presses (`main.py`'s `_PressTracker`).
//! * [`encoder`] — the rotary encoder's PIO program, the count it publishes,
//!   and the fold from counts to whole clicks of the knob.
//! * [`menu`] — `menu.py`'s `MenuController`: the menu session a long press
//!   opens, and the one place every press and every turn of a knob is routed,
//!   whichever controls a unit has.
//! * [`brightness`] — `brightness.py`, the ambient-light curve, and the plain
//!   level a board with no light sensor uses in its place. Ambient light is an
//!   input too; the sensor is just slower than a finger.
//!
//! They are together because they are the *same* boundary — the point where
//! something outside the device changes what is on the panel — and because
//! grouping them is what lets the firmware's `inputs.rs` and `brightness.rs`
//! keep nothing but a PIO block, an I2C bus and two tasks. SPEC §2's
//! crate-boundary rule: the decisions live where a desktop can run them.
//!
//! # The PIO programs are here too, and that is the point
//!
//! [`button::program`] and [`encoder::program`] are assembled by the `pio`
//! crate at compile time and link as fifteen and ten instruction words. The
//! firmware hands those exact words to `embassy_rp::pio`; the test suite hands
//! them to a cycle-accurate model of a PIO state machine (`pio_model`) and
//! drives its pins. So the tests run the shipped programs, not transcriptions
//! of them — and the same goes for the instructions the driver executes to
//! start each machine, which are data here ([`button::start`],
//! [`encoder::start`]) rather than encodings the firmware works out again.
//!
//! `encoder_duel` runs the encoder beside the jump-table program it replaced,
//! on identical chattering signals. It is the evidence that the smaller
//! program lost nothing.

#![no_std]
#![forbid(unsafe_code)]

pub mod brightness;
pub mod button;
pub mod encoder;
pub mod menu;

#[cfg(test)]
mod encoder_duel;
#[cfg(test)]
mod pio_model;

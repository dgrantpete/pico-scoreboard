//! What the chip says each header GPIO is doing, as a unit reports it.
//!
//! A description says what a unit should drive. This is the other half: what
//! it is driving, read back out of the chip's own registers and served by the
//! unit, so that the two can be put side by side on a board nobody has a
//! debug probe on. It is how a bare Pico 2 W, with nothing wired to it, shows
//! that firmware given the fielded description sets up the fielded pins and
//! no others.
//!
//! The firmware reads the registers; this module is what a reading is called
//! and the JSON it is served as, so that both are held by host tests.
//!
//! ```
//! use scoreboard_hardware::report::{self, Pin};
//!
//! // A button on GP10, as the firmware leaves it: handed to PIO1, an input,
//! // pulled up, and reading high because nothing is pressing it.
//! let button = Pin {
//!     gpio: 10,
//!     funcsel: 7,
//!     output_enabled: false,
//!     output_high: false,
//!     input_high: true,
//!     pull_up: true,
//!     pull_down: false,
//!     isolated: false,
//! };
//! let mut out = [0u8; 256];
//! let len = report::to_json(&[button], &mut out).unwrap();
//! assert_eq!(
//!     core::str::from_utf8(&out[..len]).unwrap(),
//!     concat!(
//!         r#"{"pins":[{"gpio":10,"funcsel":7,"function":"pio1","#,
//!         r#""oe":false,"out":false,"in":true,"pull":"up","isolated":false}]}"#,
//!     )
//! );
//! ```
//!
//! # What each member is
//!
//! | Member | Read from | Meaning |
//! |---|---|---|
//! | `gpio` | | the GPIO's number |
//! | `funcsel` | `IO_BANK0.GPIOn_CTRL.FUNCSEL` | which peripheral the pin is handed to, as the chip numbers them |
//! | `function` | | a name for `funcsel` where it means one thing on every header pin, else `"other"` |
//! | `oe` | `IO_BANK0.GPIOn_STATUS.OETOPAD` | the pad's output driver is on: this is a pin the chip is driving |
//! | `out` | `IO_BANK0.GPIOn_STATUS.OUTTOPAD` | the level it drives when `oe` is true |
//! | `in` | `IO_BANK0.GPIOn_STATUS.INFROMPAD` | the level the pad reads |
//! | `pull` | `PADS_BANK0.GPIOn.PUE`, `PDE` | `"up"`, `"down"`, `"none"`, or `"keep"` with both on |
//! | `isolated` | `PADS_BANK0.GPIOn.ISO` | the pad is latched off from the chip, as every pad is from power-on until something claims it |
//!
//! `oe`, `out` and `in` are the status register's and not `SIO`'s on purpose.
//! `SIO` holds what the CPU asked of a pin it drives by hand; the panel's
//! pins and the controls belong to PIO blocks, and `SIO` says nothing about
//! them. The status bits are taken after the function select, so they say
//! what reaches the pad whoever is driving it.

use serde::Serialize;

use crate::format::BufferTooSmall;

/// Every GPIO that comes out to a pin on the Pico 2 W, ascending: GP0 to
/// GP22 and GP26 to GP28. A report has one entry for each, in this order.
pub const HEADER_GPIOS: [u8; 26] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 26, 27, 28,
];

/// The most bytes [`to_json`] writes for a report of the whole header.
///
/// With every member of every pin at its longest. A test holds it to the
/// longest report there can be, and the firmware holds its response buffer to
/// this.
pub const MAX_JSON_LEN: usize = 2_912;

/// One GPIO, as the chip's registers have it. See the module docs for where
/// each member is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    pub gpio: u8,
    /// `FUNCSEL`: five bits, so 0 to 31.
    pub funcsel: u8,
    pub output_enabled: bool,
    pub output_high: bool,
    pub input_high: bool,
    pub pull_up: bool,
    pub pull_down: bool,
    pub isolated: bool,
}

/// `FUNCSEL` for a pin nothing has claimed, and where a reset leaves every
/// pin.
pub const FUNCSEL_NONE: u8 = 31;

/// A name for a function select, where the RP2350 gives that number one
/// meaning on every header pin.
///
/// Functions 0 and 9 are different things on different pins (HSTX on some,
/// clocks and trace on others), and 12 to 30 are not assigned: all of them
/// are `"other"`, and `funcsel` beside it has the number.
pub const fn function_name(funcsel: u8) -> &'static str {
    match funcsel {
        1 => "spi",
        2 => "uart",
        3 => "i2c",
        4 => "pwm",
        5 => "sio",
        6 => "pio0",
        7 => "pio1",
        8 => "pio2",
        10 => "usb",
        11 => "uart_aux",
        FUNCSEL_NONE => "none",
        _ => "other",
    }
}

/// The report as a unit serves it: `{"pins":[...]}`, one object for each
/// entry of `pins`, in the order given.
///
/// [`MAX_JSON_LEN`] bytes always hold a report of [`HEADER_GPIOS`].
pub fn to_json(pins: &[Pin], out: &mut [u8]) -> Result<usize, BufferTooSmall> {
    serde_json_core::to_slice(&Report { pins }, out).map_err(|_| BufferTooSmall)
}

struct Report<'a> {
    pins: &'a [Pin],
}

impl Serialize for Report<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut report = serializer.serialize_struct("Report", 1)?;
        report.serialize_field("pins", &Pins(self.pins))?;
        report.end()
    }
}

struct Pins<'a>(&'a [Pin]);

impl Serialize for Pins<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Served::of))
    }
}

/// One pin as it is written: the members, in the order and under the names
/// the module docs give.
#[derive(Serialize)]
struct Served {
    gpio: u8,
    funcsel: u8,
    function: &'static str,
    oe: bool,
    out: bool,
    #[serde(rename = "in")]
    input: bool,
    pull: &'static str,
    isolated: bool,
}

impl Served {
    fn of(pin: &Pin) -> Served {
        Served {
            gpio: pin.gpio,
            funcsel: pin.funcsel,
            function: function_name(pin.funcsel),
            oe: pin.output_enabled,
            out: pin.output_high,
            input: pin.input_high,
            pull: match (pin.pull_up, pin.pull_down) {
                (true, false) => "up",
                (false, true) => "down",
                (false, false) => "none",
                (true, true) => "keep",
            },
            isolated: pin.isolated,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::string::String;
    use std::vec::Vec;

    use super::*;

    /// A pin at reset: nothing has claimed it.
    fn untouched(gpio: u8) -> Pin {
        Pin {
            gpio,
            funcsel: FUNCSEL_NONE,
            output_enabled: false,
            output_high: false,
            input_high: false,
            pull_up: false,
            pull_down: true,
            isolated: true,
        }
    }

    fn written(pins: &[Pin]) -> String {
        let mut out = [0u8; 4096];
        let len = to_json(pins, &mut out).unwrap();
        String::from_utf8(out[..len].to_vec()).unwrap()
    }

    #[test]
    fn the_header_is_the_gpios_a_description_may_name() {
        let on_header: Vec<u8> = (0..=u8::MAX)
            .filter(|&pin| crate::check::on_header(pin))
            .collect();
        assert_eq!(HEADER_GPIOS.as_slice(), on_header.as_slice());
    }

    #[test]
    fn a_pin_at_reset_reads_as_claimed_by_nothing() {
        assert_eq!(
            written(&[untouched(28)]),
            concat!(
                r#"{"pins":[{"gpio":28,"funcsel":31,"function":"none","#,
                r#""oe":false,"out":false,"in":false,"pull":"down","isolated":true}]}"#,
            )
        );
    }

    #[test]
    fn a_panel_pin_reads_as_driven_by_pio0() {
        let clock = Pin {
            gpio: 26,
            funcsel: 6,
            output_enabled: true,
            output_high: true,
            input_high: true,
            pull_up: false,
            pull_down: true,
            isolated: false,
        };
        assert_eq!(
            written(&[clock]),
            concat!(
                r#"{"pins":[{"gpio":26,"funcsel":6,"function":"pio0","#,
                r#""oe":true,"out":true,"in":true,"pull":"down","isolated":false}]}"#,
            )
        );
    }

    #[test]
    fn the_four_pulls_have_four_names() {
        for (pull_up, pull_down, name) in [
            (false, false, "none"),
            (true, false, "up"),
            (false, true, "down"),
            (true, true, "keep"),
        ] {
            let text = written(&[Pin {
                pull_up,
                pull_down,
                ..untouched(0)
            }]);
            assert!(text.contains(&std::format!(r#""pull":"{name}""#)), "{text}");
        }
    }

    #[test]
    fn every_function_select_has_a_name_and_only_the_fixed_ones_have_their_own() {
        let named: Vec<(u8, &str)> = (0..32)
            .map(|funcsel| (funcsel, function_name(funcsel)))
            .filter(|&(_, name)| name != "other")
            .collect();
        assert_eq!(
            named,
            [
                (1, "spi"),
                (2, "uart"),
                (3, "i2c"),
                (4, "pwm"),
                (5, "sio"),
                (6, "pio0"),
                (7, "pio1"),
                (8, "pio2"),
                (10, "usb"),
                (11, "uart_aux"),
                (31, "none"),
            ]
        );
    }

    #[test]
    fn pins_are_written_in_the_order_given_with_nothing_between_them() {
        let text = written(&[untouched(0), untouched(1)]);
        assert!(text.starts_with(r#"{"pins":[{"gpio":0,"#), "{text}");
        assert!(text.contains(r#"},{"gpio":1,"#), "{text}");
        assert!(text.ends_with("}]}"), "{text}");
        assert_eq!(written(&[]), r#"{"pins":[]}"#);
    }

    /// The longest report of the whole header: every number at its widest
    /// and every word at its longest.
    #[test]
    fn the_size_bound_is_the_longest_report_there_can_be() {
        let longest: Vec<Pin> = HEADER_GPIOS
            .iter()
            .map(|&gpio| Pin {
                gpio,
                // Two digits, and the longest name.
                funcsel: 11,
                output_enabled: false,
                output_high: false,
                input_high: false,
                pull_up: false,
                pull_down: true,
                isolated: false,
            })
            .collect();
        assert_eq!(function_name(11), "uart_aux");
        let text = written(&longest);
        assert_eq!(text.len(), MAX_JSON_LEN);

        // And no reading of any pin writes more than that one does.
        for funcsel in 0..32 {
            for bits in 0u8..64 {
                let pin = Pin {
                    gpio: 28,
                    funcsel,
                    output_enabled: bits & 1 != 0,
                    output_high: bits & 2 != 0,
                    input_high: bits & 4 != 0,
                    pull_up: bits & 8 != 0,
                    pull_down: bits & 16 != 0,
                    isolated: bits & 32 != 0,
                };
                let longest_one = Pin {
                    gpio: 28,
                    ..longest[0]
                };
                assert!(
                    written(&[pin]).len() <= written(&[longest_one]).len(),
                    "{pin:?}"
                );
            }
        }
    }

    #[test]
    fn a_buffer_too_small_is_an_error_and_one_exactly_its_size_is_not() {
        let pins = [untouched(0)];
        let len = written(&pins).len();
        let mut exact = std::vec![0u8; len];
        assert_eq!(to_json(&pins, &mut exact), Ok(len));
        let mut short = std::vec![0u8; len - 1];
        assert_eq!(to_json(&pins, &mut short), Err(BufferTooSmall));
    }
}

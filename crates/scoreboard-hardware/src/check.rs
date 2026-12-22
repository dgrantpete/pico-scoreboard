//! Whether a description can be wired at all, decided before a pin moves.
//!
//! [`validate`] is the only way to get a [`Hardware`], so the firmware cannot
//! act on a description that was not checked, and what it reads out of a
//! `Hardware` needs no second look.
//!
//! The description is walked in the order it is written (`i2c`, `display`,
//! `light_sensor`, `controls`) and the first thing wrong is the answer. One
//! error is enough to refuse the whole description, and the one reported is
//! always the same for the same document.

use core::fmt;

use crate::format::{Controls, Description, DisplayPins, I2cPins, LightSensor};

/// GP0 to GP28: every GPIO number that can pass [`on_header`].
const GPIOS: usize = 29;

/// Whether a GPIO comes out to a pin on the Pico 2 W.
///
/// GP23, GP24, GP25 and GP29 exist on the chip and go to the radio and the
/// supply monitor on the module; nothing off the module can be wired to them.
pub(crate) const fn on_header(pin: u8) -> bool {
    matches!(pin, 0..=22 | 26..=28)
}

/// Check a description and resolve it into what the firmware drives.
pub fn validate(description: &Description) -> Result<Hardware, Invalid> {
    let mut claims = Claims::new();

    for (bus, pins) in (0u8..).zip(&description.i2c) {
        claims.claim(Field::I2cSda { bus }, pins.sda, 1)?;
        claims.claim(Field::I2cScl { bus }, pins.scl, 1)?;
        claims.controller(bus, *pins)?;
    }

    if let Some(display) = description.display {
        claims.claim(
            Field::DisplayDataBase,
            display.data_base,
            DisplayPins::DATA_PINS,
        )?;
        claims.claim(
            Field::DisplayClockBase,
            display.clock_base,
            DisplayPins::CLOCK_PINS,
        )?;
        claims.claim(Field::DisplayOutputEnable, display.output_enable, 1)?;
        claims.claim(
            Field::DisplayAddressBase,
            display.address_base,
            DisplayPins::ADDRESS_PINS,
        )?;
    }

    let light_sensor = match description.light_sensor {
        None => None,
        Some(LightSensor::Veml7700 { i2c }) => {
            let pins = description
                .i2c
                .get(usize::from(i2c))
                .ok_or(Invalid::NoSuchBus {
                    index: i2c,
                    declared: description.i2c.len(),
                })?;
            Some(ResolvedLightSensor::Veml7700 {
                // Every declared bus passed `Claims::controller` above, so its
                // two pins are one controller's and either names it.
                bus: I2cBus {
                    controller: I2cController::of(pins.sda),
                    sda: pins.sda,
                    scl: pins.scl,
                },
            })
        }
    };

    match description.controls {
        None => {}
        Some(Controls::Encoder { a, b, push }) => {
            claims.claim(Field::ControlsA, a, 1)?;
            claims.claim(Field::ControlsB, b, 1)?;
            claims.claim(Field::ControlsPush, push, 1)?;
        }
        Some(Controls::Buttons { a, b }) => {
            claims.claim(Field::ControlsA, a, 1)?;
            claims.claim(Field::ControlsB, b, 1)?;
        }
    }

    // Nothing to check and nothing to resolve while the type has no value.
    // The match is here so that giving it one does not compile until this
    // function says what that value claims.
    match description.panel_power {
        None => {}
        Some(never) => match never {},
    }

    Ok(Hardware {
        display: description.display,
        light_sensor,
        controls: description.controls,
    })
}

/// A description that passed every check, as what the firmware drives.
///
/// There is no other way to make one than [`validate`]. Every GPIO read out
/// of it is on the Pico 2 W's headers and has one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hardware {
    display: Option<DisplayPins>,
    light_sensor: Option<ResolvedLightSensor>,
    controls: Option<Controls>,
}

impl Hardware {
    /// The panel's four base pins, if the unit has a panel.
    pub fn display(&self) -> Option<DisplayPins> {
        self.display
    }

    /// The light sensor and the bus to reach it on, if the unit has one.
    pub fn light_sensor(&self) -> Option<ResolvedLightSensor> {
        self.light_sensor
    }

    /// The controls and their pins, if the unit has any.
    pub fn controls(&self) -> Option<Controls> {
        self.controls
    }
}

/// A light sensor, with the bus its description named by number looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLightSensor {
    Veml7700 { bus: I2cBus },
}

/// An I2C bus the firmware can open: which controller, and its two GPIOs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I2cBus {
    pub controller: I2cController,
    pub sda: u8,
    pub scl: u8,
}

/// One of the RP2350's two I2C controllers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2cController {
    I2c0,
    I2c1,
}

impl I2cController {
    /// The controller a GPIO's I2C function belongs to.
    ///
    /// The chip hands the function out in pairs, alternating: GP0 and GP1 are
    /// I2C0's, GP2 and GP3 are I2C1's, GP4 and GP5 are I2C0's again, and so
    /// on up. Within a pair the even GPIO is the data line and the odd one
    /// the clock.
    const fn of(pin: u8) -> I2cController {
        if (pin / 2).is_multiple_of(2) {
            I2cController::I2c0
        } else {
            I2cController::I2c1
        }
    }
}

impl fmt::Display for I2cController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            I2cController::I2c0 => "I2C0",
            I2cController::I2c1 => "I2C1",
        })
    }
}

/// A place in a description that holds a GPIO, named as it is written there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `i2c[bus].sda`
    I2cSda { bus: u8 },
    /// `i2c[bus].scl`
    I2cScl { bus: u8 },
    /// `display.data_base`
    DisplayDataBase,
    /// `display.clock_base`
    DisplayClockBase,
    /// `display.output_enable`
    DisplayOutputEnable,
    /// `display.address_base`
    DisplayAddressBase,
    /// `controls.a`
    ControlsA,
    /// `controls.b`
    ControlsB,
    /// `controls.push`
    ControlsPush,
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Field::I2cSda { bus } => write!(f, "i2c[{bus}].sda"),
            Field::I2cScl { bus } => write!(f, "i2c[{bus}].scl"),
            Field::DisplayDataBase => f.write_str("display.data_base"),
            Field::DisplayClockBase => f.write_str("display.clock_base"),
            Field::DisplayOutputEnable => f.write_str("display.output_enable"),
            Field::DisplayAddressBase => f.write_str("display.address_base"),
            Field::ControlsA => f.write_str("controls.a"),
            Field::ControlsB => f.write_str("controls.b"),
            Field::ControlsPush => f.write_str("controls.push"),
        }
    }
}

/// Why a description cannot be wired.
///
/// `pin` is always the GPIO at fault. For a base field that can be a later
/// pin of its run and not the number written: `display.data_base` of 18
/// claims GP18 to GP23, and GP23 is the one that is not on the headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// `field` claims a GPIO that does not come out to a pin on the Pico 2 W.
    NotOnHeader { field: Field, pin: u8 },
    /// Two fields claim one GPIO. `first` is the one written earlier.
    ClaimedTwice {
        pin: u8,
        first: Field,
        second: Field,
    },
    /// `i2c[bus].sda` is an odd GPIO, and only even ones can be a data line.
    SdaOnClockPin { bus: u8, pin: u8 },
    /// `i2c[bus].scl` is an even GPIO, and only odd ones can be a clock line.
    SclOnDataPin { bus: u8, pin: u8 },
    /// The two pins of `i2c[bus]` belong to different controllers.
    SplitBus { bus: u8, sda: u8, scl: u8 },
    /// Two buses are on one controller, which can run one.
    ControllerClaimedTwice {
        controller: I2cController,
        first: u8,
        second: u8,
    },
    /// `light_sensor.i2c` is `index`, and the `i2c` list has only `declared`
    /// entries.
    NoSuchBus { index: u8, declared: usize },
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Invalid::NotOnHeader { field, pin } => write!(
                f,
                "{field} claims GP{pin}, which is not on the Pico 2 W's headers"
            ),
            Invalid::ClaimedTwice { pin, first, second } => {
                write!(f, "GP{pin} is claimed by {first} and by {second}")
            }
            Invalid::SdaOnClockPin { bus, pin } => write!(
                f,
                "i2c[{bus}].sda is GP{pin}, an odd GPIO: only even ones can be SDA"
            ),
            Invalid::SclOnDataPin { bus, pin } => write!(
                f,
                "i2c[{bus}].scl is GP{pin}, an even GPIO: only odd ones can be SCL"
            ),
            Invalid::SplitBus { bus, sda, scl } => write!(
                f,
                "i2c[{bus}] has SDA on GP{sda} ({}) and SCL on GP{scl} ({}): one bus, one controller",
                I2cController::of(sda),
                I2cController::of(scl)
            ),
            Invalid::ControllerClaimedTwice {
                controller,
                first,
                second,
            } => write!(f, "i2c[{first}] and i2c[{second}] are both on {controller}"),
            Invalid::NoSuchBus { index, declared } => write!(
                f,
                "light_sensor.i2c is {index}, past the end of an i2c list of {declared}"
            ),
        }
    }
}

impl core::error::Error for Invalid {}

/// Who has what, while a description is being walked.
struct Claims {
    /// The field that claimed each GPIO, by GPIO number.
    pins: [Option<Field>; GPIOS],
    /// The bus that claimed each controller: I2C0, then I2C1.
    controllers: [Option<u8>; 2],
}

impl Claims {
    fn new() -> Claims {
        Claims {
            pins: [None; GPIOS],
            controllers: [None; 2],
        }
    }

    /// Give `field` the `count` GPIOs from `base` up, if all of them are on
    /// the headers and none is taken.
    fn claim(&mut self, field: Field, base: u8, count: u8) -> Result<(), Invalid> {
        // Checked first and by itself: a base on the headers is at most GP28,
        // which is what lets the run below be computed without overflowing.
        if !on_header(base) {
            return Err(Invalid::NotOnHeader { field, pin: base });
        }
        let run = base..base + count;
        // The whole run is placed before any of it is compared with other
        // fields, so a run that does not fit is reported as that, whatever
        // else it overlaps.
        if let Some(pin) = run.clone().find(|&pin| !on_header(pin)) {
            return Err(Invalid::NotOnHeader { field, pin });
        }
        for pin in run {
            let owner = &mut self.pins[usize::from(pin)];
            if let Some(first) = *owner {
                return Err(Invalid::ClaimedTwice {
                    pin,
                    first,
                    second: field,
                });
            }
            *owner = Some(field);
        }
        Ok(())
    }

    /// Give bus `bus` the controller its pins belong to, if they agree on one
    /// and no earlier bus has it.
    fn controller(&mut self, bus: u8, pins: I2cPins) -> Result<(), Invalid> {
        if !pins.sda.is_multiple_of(2) {
            return Err(Invalid::SdaOnClockPin { bus, pin: pins.sda });
        }
        if pins.scl.is_multiple_of(2) {
            return Err(Invalid::SclOnDataPin { bus, pin: pins.scl });
        }
        let controller = I2cController::of(pins.sda);
        if I2cController::of(pins.scl) != controller {
            return Err(Invalid::SplitBus {
                bus,
                sda: pins.sda,
                scl: pins.scl,
            });
        }
        let owner = match controller {
            I2cController::I2c0 => &mut self.controllers[0],
            I2cController::I2c1 => &mut self.controllers[1],
        };
        if let Some(first) = *owner {
            return Err(Invalid::ControllerClaimedTwice {
                controller,
                first,
                second: bus,
            });
        }
        *owner = Some(bus);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// embassy-rp's pin table (`i2c.rs`, `impl_pin!`), for the GPIOs on the
    /// headers: the function the firmware's HAL will actually accept on each.
    /// `true` is SDA.
    const HAL_TABLE: [(u8, I2cController, bool); 26] = {
        use I2cController::{I2c0, I2c1};
        [
            (0, I2c0, true),
            (1, I2c0, false),
            (2, I2c1, true),
            (3, I2c1, false),
            (4, I2c0, true),
            (5, I2c0, false),
            (6, I2c1, true),
            (7, I2c1, false),
            (8, I2c0, true),
            (9, I2c0, false),
            (10, I2c1, true),
            (11, I2c1, false),
            (12, I2c0, true),
            (13, I2c0, false),
            (14, I2c1, true),
            (15, I2c1, false),
            (16, I2c0, true),
            (17, I2c0, false),
            (18, I2c1, true),
            (19, I2c1, false),
            (20, I2c0, true),
            (21, I2c0, false),
            (22, I2c1, true),
            (26, I2c1, true),
            (27, I2c1, false),
            (28, I2c0, true),
        ]
    };

    #[test]
    fn the_headers_are_gp0_to_gp22_and_gp26_to_gp28() {
        let on: std::vec::Vec<u8> = (0..=u8::MAX).filter(|&pin| on_header(pin)).collect();
        let table: std::vec::Vec<u8> = HAL_TABLE.iter().map(|&(pin, _, _)| pin).collect();
        assert_eq!(on, table);
        assert!(on.iter().all(|&pin| usize::from(pin) < GPIOS));
    }

    #[test]
    fn the_controller_and_role_arithmetic_is_the_hals_table() {
        for (pin, controller, is_sda) in HAL_TABLE {
            assert_eq!(I2cController::of(pin), controller, "GP{pin}");
            assert_eq!(pin.is_multiple_of(2), is_sda, "GP{pin}");
        }
    }
}

//! The Pico 2 W's header pins, handed out by number.
//!
//! Until units took their wiring from a description, a pin in this firmware
//! was a name: `main` moved `PIN_10` to the buttons and `PIN_0` to the light
//! sensor, and which GPIO did what was in the source. There is no such map
//! any more. What a unit's pins do is in its hardware description
//! ([`scoreboard_hardware`]), and that names them by number, at run time.
//!
//! `embassy-rp` wants the names back. Its PIO and I2C constructors take a
//! pin's own type (`PioPin`, `SdaPin<I2C0>`), because that is how it knows at
//! compile time that the function exists on that pin, and they are
//! implemented for the concrete pin types only. So this module is the
//! twenty-six `match` arms that turn a number into the pin of that name, and
//! [`Header`] is where the pins wait until a description asks for them.
//!
//! # Nothing here is a wiring
//!
//! [`Header`] holds every header pin and says nothing about what any of them
//! is for. A pin leaves it only through a method called with the pin's
//! number, and the one caller is [`crate::hardware`], which takes its numbers
//! from a description that passed `scoreboard_hardware::validate`. A unit
//! with no description never calls one, so its header stays whole and its
//! pads stay as reset left them: inputs, isolated, driven by nothing.
//!
//! # A pin is taken once
//!
//! Each pin is an `Option` that a taking method empties, so the same GPIO
//! cannot be given to two drivers, whatever a description said and whatever
//! the checks ahead of this let through. Every method that takes more than
//! one pin takes all of them or none.
//!
//! # A wrong table cannot hand out the wrong pin
//!
//! The pins are fields of their own types, filled from `Peripherals` by one
//! constructor whose parameters have those types, so a pin in the wrong
//! field does not compile. What the compiler cannot see is a *number* written
//! beside the wrong field in the tables below. [`checked`] closes that: every
//! pin is asked its own number as it leaves, and one that does not answer
//! with the number it was asked for under is not handed out. The request
//! fails, the unit's hardware does not start, and nothing was configured.
//!
//! # The panel's pins leave differently
//!
//! `hub75` drives its fourteen GPIOs through the other peripheral access
//! crate and takes them as numbers (`main`'s module docs have the two-PAC
//! story). There is no `embassy-rp` driver to hand those pins to, so
//! [`Header::surrender`] takes them out of the header and drops them: from
//! then on nothing in this firmware holds a handle that could configure them.
//!
//! # The report
//!
//! [`report`] is the way back: every header GPIO's function, direction, level
//! and pulls, read out of the chip and served at `GET /api/hardware/pins`.
//! It reads registers and owns nothing.

use embassy_rp::gpio::{Input, Pin as _, Pull};
use embassy_rp::i2c::{self, I2c};
use embassy_rp::interrupt::typelevel::Binding;
use embassy_rp::{Peri, gpio, peripherals, pio};
use embassy_time::{Duration, Timer};
use scoreboard_hardware::report;

/// The pin, if it is the GPIO it was asked for as. See the module docs.
fn checked<'a, P: gpio::Pin>(gpio: u8, pin: Option<Peri<'a, P>>) -> Option<Peri<'a, P>> {
    pin.filter(|pin| pin.pin() == gpio)
}

/// Declares [`Header`] from the one list of header pins: each GPIO's number,
/// the field that holds it, and its type.
macro_rules! header {
    ($( $gpio:literal => $field:ident: $PIN:ident, )+) => {
        /// The Pico 2 W's twenty-six header pins: GP0 to GP22 and GP26 to
        /// GP28. Each is here until something takes it.
        ///
        /// GP23, GP24, GP25 and GP29 are not here and cannot be asked for:
        /// they go to the radio on the module, and `main` gives them to
        /// [`crate::net`] by name, as it always has.
        pub struct Header {
            $( $field: Option<Peri<'static, peripherals::$PIN>>, )+
        }

        impl Header {
            /// The GPIO numbers of the pins held here, ascending.
            const GPIOS: [u8; 26] = [$( $gpio ),+];

            /// Every pin, in GPIO order. Each parameter has its pin's type,
            /// so an argument out of place does not compile.
            #[expect(
                clippy::too_many_arguments,
                reason = "one parameter for each header pin, each of its own type: a list or a struct of them would be this signature again"
            )]
            pub fn new($( $field: Peri<'static, peripherals::$PIN>, )+) -> Header {
                Header { $( $field: Some($field), )+ }
            }

            /// Whether `gpio` is a header pin that nothing has taken.
            ///
            /// Never inlined, and nor is [`Header::surrender`]: each is a
            /// table of twenty-six arms, and the checks ahead of a start ask
            /// one or the other of every pin a description names. Inlined at
            /// each of those, the two measured 6,296 B more `.text` on the
            /// boot-integrated image than called.
            #[inline(never)]
            pub fn holds(&self, gpio: u8) -> bool {
                match gpio {
                    $( $gpio => self.$field.as_ref().is_some_and(|pin| pin.pin() == $gpio), )+
                    _ => false,
                }
            }

            /// Take `gpio` out of the header for a driver that addresses its
            /// pins by number. Returns whether it was there to take.
            ///
            /// Nothing is configured by this. See the module docs.
            #[inline(never)]
            pub fn surrender(&mut self, gpio: u8) -> bool {
                match gpio {
                    $( $gpio => checked($gpio, self.$field.take()).is_some(), )+
                    _ => false,
                }
            }

            /// Hand `gpio` to a PIO block, as an input with no pull.
            pub fn pio_pin<PIO: pio::Instance>(
                &mut self,
                gpio: u8,
                common: &mut pio::Common<'static, PIO>,
            ) -> Option<pio::Pin<'static, PIO>> {
                match gpio {
                    $( $gpio => Some(common.make_pio_pin(checked($gpio, self.$field.take())?)), )+
                    _ => None,
                }
            }

            /// Every pin still here, lent for as long as the header is
            /// borrowed, in the order of [`Header::GPIOS`]. A pin that has
            /// been taken is `None`.
            ///
            /// Lent without their types: this is for reading a pin, which
            /// `embassy-rp` does through any pin, and not for handing one to
            /// a peripheral, which is what needs the type.
            fn lend(&mut self) -> [Option<Peri<'_, gpio::AnyPin>>; 26] {
                [$(
                    checked($gpio, self.$field.as_mut().map(|pin| pin.reborrow().into())),
                )+]
            }
        }
    };
}

impl Header {
    /// Pull every one of `gpios` up, wait `settle`, and read them: `true` is
    /// high. The pins stay in the header, and are left as they were found,
    /// with the pull off again. `None`, with nothing waited for, if one of
    /// them is not a header pin still here, or is named twice.
    ///
    /// All of them at once, because that is what the wait is for: a line that
    /// was floating is at no level until its pull-up has charged it, and the
    /// controls' driver starts each of its machines from the level read here
    /// (`crate::inputs`).
    pub async fn levels_pulled_up<const N: usize>(
        &mut self,
        gpios: [u8; N],
        settle: Duration,
    ) -> Option<[bool; N]> {
        let mut lent = self.lend();
        let mut inputs: [Option<Input<'_>>; N] = [const { None }; N];
        for (input, gpio) in inputs.iter_mut().zip(gpios) {
            let place = Self::GPIOS.iter().position(|&held| held == gpio)?;
            *input = Some(Input::new(lent[place].take()?, Pull::Up));
        }
        Timer::after(settle).await;
        Some(
            inputs
                .each_ref()
                .map(|input| input.as_ref().is_some_and(Input::is_high)),
        )
    }
}

header! {
    0 => gp0: PIN_0,
    1 => gp1: PIN_1,
    2 => gp2: PIN_2,
    3 => gp3: PIN_3,
    4 => gp4: PIN_4,
    5 => gp5: PIN_5,
    6 => gp6: PIN_6,
    7 => gp7: PIN_7,
    8 => gp8: PIN_8,
    9 => gp9: PIN_9,
    10 => gp10: PIN_10,
    11 => gp11: PIN_11,
    12 => gp12: PIN_12,
    13 => gp13: PIN_13,
    14 => gp14: PIN_14,
    15 => gp15: PIN_15,
    16 => gp16: PIN_16,
    17 => gp17: PIN_17,
    18 => gp18: PIN_18,
    19 => gp19: PIN_19,
    20 => gp20: PIN_20,
    21 => gp21: PIN_21,
    22 => gp22: PIN_22,
    26 => gp26: PIN_26,
    27 => gp27: PIN_27,
    28 => gp28: PIN_28,
}

/// Declares the method that opens one I2C controller on two header pins.
///
/// The two lists are the controller's data pins and its clock pins among the
/// header's, and the method is one arm for each pairing of them. A pin in the
/// wrong list does not compile: `embassy-rp` implements `SdaPin` and `SclPin`
/// for exactly the pins its table says the chip gives each controller, and
/// `scoreboard_hardware`'s tests hold `validate` to that same table.
macro_rules! i2c_bus {
    (
        $(#[$doc:meta])*
        $name:ident: $I2C:ident,
        sda [$( $sda:literal => $sda_field:ident ),+],
        scl $clocks:tt
    ) => {
        impl Header {
            $(#[$doc])*
            pub fn $name(
                &mut self,
                sda: u8,
                scl: u8,
                controller: Peri<'static, peripherals::$I2C>,
                interrupt: impl Binding<
                    <peripherals::$I2C as i2c::Instance>::Interrupt,
                    i2c::InterruptHandler<peripherals::$I2C>,
                >,
                config: i2c::Config,
            ) -> Option<I2c<'static, peripherals::$I2C, i2c::Async>> {
                // Both or neither: a bus is not opened on half its pins, and
                // a pin is not taken for a bus that will not open.
                if !(self.holds(sda) && self.holds(scl)) {
                    return None;
                }
                let header = self;
                match sda {
                    $(
                        $sda => i2c_bus!(
                            @clock $sda, $sda_field, header, scl, controller, interrupt, config;
                            $clocks
                        ),
                    )+
                    _ => None,
                }
            }
        }
    };
    (
        @clock $sda:literal, $sda_field:ident, $header:ident, $scl:ident,
        $controller:ident, $interrupt:ident, $config:ident;
        [$( $clock:literal => $clock_field:ident ),+]
    ) => {
        match $scl {
            $(
                $clock => {
                    let data = checked($sda, $header.$sda_field.take())?;
                    let clock = checked($clock, $header.$clock_field.take())?;
                    Some(I2c::new_async($controller, clock, data, $interrupt, $config))
                }
            )+
            _ => None,
        }
    };
}

i2c_bus! {
    /// Open I2C0 on `sda` and `scl`, taking both pins. `None`, with nothing
    /// taken and nothing configured, unless both are header pins still here
    /// and each is one the chip gives this controller in that role.
    i2c0: I2C0,
    sda [0 => gp0, 4 => gp4, 8 => gp8, 12 => gp12, 16 => gp16, 20 => gp20, 28 => gp28],
    scl [1 => gp1, 5 => gp5, 9 => gp9, 13 => gp13, 17 => gp17, 21 => gp21]
}

i2c_bus! {
    /// Open I2C1 on `sda` and `scl`. As [`Header::i2c0`].
    i2c1: I2C1,
    sda [2 => gp2, 6 => gp6, 10 => gp10, 14 => gp14, 18 => gp18, 22 => gp22, 26 => gp26],
    scl [3 => gp3, 7 => gp7, 11 => gp11, 15 => gp15, 19 => gp19, 27 => gp27]
}

/// Read every header GPIO's state out of the chip and write the report
/// `GET /api/hardware/pins` serves. Returns its length, or `None` if `out`
/// does not hold it; [`report::MAX_JSON_LEN`] bytes always do.
///
/// What each member is and which register it comes from is
/// [`scoreboard_hardware::report`]'s documentation.
pub fn report(out: &mut [u8]) -> Option<usize> {
    // SAFETY: these two blocks are only read here, and none of the registers
    // read (`GPIOn_STATUS`, `GPIOn_CTRL`, the pad controls) changes anything
    // by being read. That the handles are stolen takes nothing from whoever
    // configures a pin: no write is made through them, on any path.
    let (io, pads) = unsafe {
        (
            rp235x_pac::IO_BANK0::steal(),
            rp235x_pac::PADS_BANK0::steal(),
        )
    };
    let pins = report::HEADER_GPIOS.map(|gpio| {
        let bank = io.gpio(usize::from(gpio));
        let status = bank.gpio_status().read();
        let pad = pads.gpio(usize::from(gpio)).read();
        report::Pin {
            gpio,
            funcsel: bank.gpio_ctrl().read().funcsel().bits(),
            output_enabled: status.oetopad().bit(),
            output_high: status.outtopad().bit(),
            input_high: status.infrompad().bit(),
            pull_up: pad.pue().bit(),
            pull_down: pad.pde().bit(),
            isolated: pad.iso().bit(),
        }
    });
    report::to_json(&pins, out).ok()
}

// The report covers the pins this module hands out, no more and no fewer, in
// the same order: a header pin left out of it would be one a description
// could have driven and the report could not show.
const _: () = {
    let mut index = 0;
    while index < Header::GPIOS.len() {
        assert!(Header::GPIOS[index] == report::HEADER_GPIOS[index]);
        index += 1;
    }
};

//! Auto-brightness: the one owner of the panel's brightness.
//!
//! `main.py`'s `LightSensor` and `auto_brightness_loop`. The curve is
//! [`scoreboard_input::brightness`] — a deliberate post-parity divergence from
//! `brightness.py`, host-tested against its own spec (see PARITY.md and
//! BACKLOG 73); what is here is the I²C bus, the retry policy, and the 5 Hz
//! tick, all of which are unchanged by that redesign.
//!
//! # Sole ownership, and why it is worth naming
//!
//! `auto_brightness_loop` was the only caller of `driver.set_brightness()` in
//! the MicroPython firmware, and this is the only writer of
//! [`crate::display_core1::BRIGHTNESS`]. Anything else that adjusted brightness
//! — a settings save, a diagnostic — would be fighting a 5 Hz ramp it cannot
//! see, and the visible result is a panel that drifts back over a few seconds.
//! `PUT /api/config` therefore changes `display.brightness`, which this reads
//! **every tick** as the user preference, rather than setting a level directly.
//!
//! # Which bus, and whether there is one
//!
//! Neither is decided here. A unit's hardware description says whether it has
//! a light sensor and which I²C controller and pins it is on, and
//! [`crate::hardware`] starts this loop with the bus already open ([`open`])
//! or with none. The loop itself is the same on every unit.
//!
//! # A sensor that does not answer is a supported state
//!
//! A unit whose description says it has a VEML7700 may have none attached, or
//! one that has come loose. Two rules make that a non-event:
//!
//! * **No reading ever taken means a bright room**, not a dark one. Falling
//!   back to the bottom of the curve would leave a device with no sensor at
//!   5 % duty, which reads as broken. The rule lives in
//!   [`AutoBrightness`](scoreboard_input::brightness::AutoBrightness) and is
//!   host-tested there. The user's preference still biases that assumption, so
//!   the bench unit's slider works like any other.
//! * **Only transitions are logged.** This is a deliberate deviation:
//!   `LightSensor._try_init` logged an error on *every* attempt, and with a
//!   retry every 15 ticks that is a line every three seconds — twenty a minute,
//!   which evicts the 200-slot ring log in ten minutes and takes the history
//!   worth reading with it. Here the first failure is logged, the recovery is
//!   logged, and the thousands of attempts in between are silent.
//!
//! # A board built without a sensor is a different case
//!
//! Everything above is about a sensor that should be there. A board with none
//! wired has no room for the setting to be a bias on, so there the setting is
//! the level itself, through
//! [`SetBrightness`](scoreboard_input::brightness::SetBrightness): 100 is
//! full and 50 is half as bright to the eye. Under the bias, everything from
//! 50 up is full on such a board, and a brightness control whose top half does
//! nothing is what its one way of setting brightness — the menu's row — would
//! have been.

use embassy_rp::i2c::{self, Async, I2c};
use embassy_rp::peripherals::{I2C0, I2C1};
use embassy_rp::{Peri, bind_interrupts};
use embassy_time::{Duration, Ticker};
use scoreboard_hardware::{I2cBus, I2cController};
use scoreboard_input::brightness::{AutoBrightness, SetBrightness, TICK_MS};

use crate::display_core1::BRIGHTNESS;
use crate::pins::Header;
use crate::veml7700::Veml7700;

bind_interrupts!(struct Irqs {
    I2C0_IRQ => i2c::InterruptHandler<I2C0>;
    I2C1_IRQ => i2c::InterruptHandler<I2C1>;
});

/// `main.py:1235` opened the sensor's bus at `freq=100000`, and so does this.
const BUS_FREQUENCY_HZ: u32 = 100_000;

/// Ticks between re-initialisation attempts while the sensor is unavailable.
/// `LightSensor.RETRY_TICKS` — 15 ticks is 3 s at the 200 ms tick.
const RETRY_TICKS: u8 = 15;

/// The chip's two I²C controllers, both unclaimed, for [`open`] to take the
/// one a description names.
pub struct Controllers {
    pub i2c0: Peri<'static, I2C0>,
    pub i2c1: Peri<'static, I2C1>,
}

/// The sensor's bus, open, on whichever controller its pins belong to.
///
/// One type for either, so that the loop below is one loop: the controller is
/// a type parameter of `embassy-rp`'s driver, and a description chooses it at
/// run time.
pub enum Bus {
    I2c0(I2c<'static, I2C0, Async>),
    I2c1(I2c<'static, I2C1, Async>),
}

impl Bus {
    async fn init(&mut self) -> Result<Veml7700, i2c::Error> {
        match self {
            Bus::I2c0(bus) => Veml7700::init(bus).await,
            Bus::I2c1(bus) => Veml7700::init(bus).await,
        }
    }

    async fn read_lux(&mut self, sensor: &Veml7700) -> Result<f32, i2c::Error> {
        match self {
            Bus::I2c0(bus) => sensor.read_lux(bus).await,
            Bus::I2c1(bus) => sensor.read_lux(bus).await,
        }
    }
}

/// Open the bus a description puts the sensor on, taking its two pins out of
/// the header and its controller out of `controllers`.
///
/// `None`, with nothing taken and nothing configured, if the header no longer
/// holds both pins. The pins get the chip's own pull-ups, which is
/// `i2c::Config`'s default and what this bus has had since it was first
/// opened here.
pub fn open(bus: I2cBus, header: &mut Header, controllers: Controllers) -> Option<Bus> {
    let mut config = i2c::Config::default();
    config.frequency = BUS_FREQUENCY_HZ;
    match bus.controller {
        I2cController::I2c0 => header
            .i2c0(bus.sda, bus.scl, controllers.i2c0, Irqs, config)
            .map(Bus::I2c0),
        I2cController::I2c1 => header
            .i2c1(bus.sda, bus.scl, controllers.i2c1, Irqs, config)
            .map(Bus::I2c1),
    }
}

/// What turns the setting into a duty cycle on this board, chosen once.
enum Chain {
    /// A sensor is fitted, answering or not: the setting biases the room.
    Room(AutoBrightness),
    /// No sensor is fitted: the setting is the level.
    Setting(SetBrightness),
}

/// What was last said about the sensor, so only changes are said again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reported {
    /// Nothing said yet — the first outcome, whichever it is, is worth a line.
    Unknown,
    Working,
    Unavailable,
}

/// The sensor plus its retry state. `main.py`'s `LightSensor`.
struct LightSensor {
    bus: Bus,
    sensor: Option<Veml7700>,
    retry_ticks: u8,
    reported: Reported,
}

impl LightSensor {
    /// One tick's reading, or `None` while the sensor is unavailable.
    async fn read_lux(&mut self) -> Option<f32> {
        let Some(sensor) = self.sensor.as_ref() else {
            self.retry_ticks += 1;
            if self.retry_ticks >= RETRY_TICKS {
                self.retry_ticks = 0;
                match self.bus.init().await {
                    Ok(sensor) => self.sensor = Some(sensor),
                    Err(error) => self.report_unavailable("init failed", error),
                }
            }
            return None;
        };
        match self.bus.read_lux(sensor).await {
            Ok(lux) => {
                if self.reported != Reported::Working {
                    self.reported = Reported::Working;
                    crate::debug!("brightness: sensor ok, veml7700 reading {} lux", lux as u32);
                }
                Some(lux)
            }
            Err(error) => {
                // Drop the handle so the retry path re-runs `init`, which is
                // what recovers a part that browned out or was unplugged and
                // plugged back in. `main.py` kept the object and only retried
                // the read; re-initialising is strictly more recovery for the
                // same four register writes.
                self.sensor = None;
                self.retry_ticks = 0;
                self.report_unavailable("read failed", error);
                None
            }
        }
    }

    fn report_unavailable(&mut self, what: &str, error: i2c::Error) {
        if self.reported == Reported::Unavailable {
            return;
        }
        self.reported = Reported::Unavailable;
        crate::error!(
            "brightness: veml7700 {} ({}); assuming a bright room, retrying every {} ms",
            what,
            I2cComplaint(error),
            RETRY_TICKS as u32 * TICK_MS as u32
        );
    }
}

/// Read ambient light and drive the panel. Runs in both modes, from the
/// moment the unit's hardware is started from its description.
///
/// `fitted` is the sensor's bus, already open, or `None` on a unit whose
/// description has no light sensor. The loop still runs there, because it is
/// the only writer of [`BRIGHTNESS`]: without it the brightness setting would
/// move nothing. Nothing is reported as failed, since nothing has.
#[embassy_executor::task]
pub async fn auto_brightness(fitted: Option<Bus>) -> ! {
    let mut light = match fitted {
        Some(mut bus) => {
            // One attempt before the loop, so a working sensor is reported at
            // boot rather than three seconds into it.
            let sensor = bus.init().await.ok();
            Some(LightSensor {
                bus,
                sensor,
                // Start ready to retry: with no sensor at boot the first tick
                // tries again rather than waiting out a full retry window.
                retry_ticks: RETRY_TICKS,
                reported: Reported::Unknown,
            })
        }
        None => {
            crate::debug!("brightness: no light sensor on this board; the setting alone drives the panel");
            None
        }
    };

    let preference = crate::config::with(|config| config.display.brightness);
    let mut chain = if light.is_some() {
        Chain::Room(AutoBrightness::new(preference))
    } else {
        Chain::Setting(SetBrightness::new(preference))
    };
    crate::debug!("brightness: auto-brightness up, preference {}", preference);

    let mut ticker = Ticker::every(Duration::from_millis(TICK_MS));
    loop {
        let lux = match light.as_mut() {
            Some(light) => light.read_lux().await,
            None => None,
        };
        // Re-read every tick, so a `PUT /api/config` moves the panel without a
        // reboot — which is what `poller.py` and this loop both got for free
        // from holding the `Config` object the API route mutated.
        let preference = crate::config::with(|config| config.display.brightness);
        let duty = match &mut chain {
            Chain::Room(auto) => auto.tick(lux, preference),
            Chain::Setting(set) => set.tick(preference),
        };
        BRIGHTNESS.store(AutoBrightness::quantize(duty), core::sync::atomic::Ordering::Relaxed);
        ticker.next().await;
    }
}

/// An I²C error in words both log channels can carry.
struct I2cComplaint(i2c::Error);

impl I2cComplaint {
    fn name(&self) -> &'static str {
        match self.0 {
            // What an absent part looks like: nobody drives the ACK bit.
            i2c::Error::Abort(i2c::AbortReason::NoAcknowledge) => "no acknowledge",
            i2c::Error::Abort(i2c::AbortReason::ArbitrationLoss) => "arbitration lost",
            i2c::Error::Abort(i2c::AbortReason::TxNotEmpty(_)) => "transmit fifo not empty",
            i2c::Error::Abort(i2c::AbortReason::Other(_)) => "aborted",
            i2c::Error::InvalidReadBufferLength => "invalid read length",
            i2c::Error::InvalidWriteBufferLength => "invalid write length",
            // The address is a constant, so the two address variants are
            // unreachable; a wildcard also keeps this compiling across
            // embassy-rp releases that add or deprecate one.
            _ => "bad address",
        }
    }
}

impl defmt::Format for I2cComplaint {
    fn format(&self, formatter: defmt::Formatter<'_>) {
        defmt::write!(formatter, "{=str}", self.name());
    }
}

impl core::fmt::Display for I2cComplaint {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.name())
    }
}

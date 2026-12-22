//! What is wired to this unit: finding out, and starting it.
//!
//! This firmware has no pin map. A unit learns what is wired to its Pico from
//! a hardware description ([`scoreboard_hardware`]): which GPIOs its panel is
//! on, whether it has a light sensor and on which bus, whether it has two
//! buttons or a knob. Until it holds one that can be wired it drives nothing
//! off the Pico module. The panel stays dark and no pad is configured; the
//! radio, the settings page, the poller and updates run as on any other unit,
//! because none of them needs a pin that leaves the module.
//!
//! Every decision about descriptions is [`scoreboard_hardware::sync`]'s,
//! where a desktop runs it: which one a unit is bound to as it starts, what
//! the backend's answer changes, when a description has earned its place in
//! flash, and what all of that says about a firmware image on trial. What is
//! here is the flash, the pins, and the order.
//!
//! # Bound once, started once
//!
//! [`start`] hands a description's pins to their drivers. It takes the unit's
//! silicon ([`Parts`]) by value, so a boot gets one start and the compiler
//! says so. It runs on core 0 after core 1 is up, either as the executor
//! starts, for a description that was in flash ([`Sync::boot`]), or later,
//! when the first one arrives ([`Sync::answered`]). A different description
//! after that is a reset away, as `sync` has it.
//!
//! If a start fails, nothing is undone and nothing is tried again this boot.
//! Everything that can fail does so before anything is configured, the
//! panel's pins included, so a failed start is a unit driving nothing off the
//! module. It stays up, on its network; its status says `failed` and why; the
//! description is never proven; and a firmware image on trial is never
//! confirmed on the strength of it.
//!
//! # Who owns the state
//!
//! One [`Sync`], which holds the unit's standing and, until they are used,
//! its parts. It is a value with one owner at every instant, handed on as the
//! boot decides what the unit is doing, the way the display state is:
//!
//! * `main` makes it, and starts the hardware from flash if it can;
//! * [`crate::net::bringup`] carries it through the network phase;
//! * in station mode the poller takes it ([`crate::poller`]). The backend is
//!   asked through the poller's one client, as a phase of its loop;
//! * in setup mode there is no poller and no backend, and [`offline`] takes
//!   it instead, for the two things that still happen there: a description
//!   set through the unit's own API, and proving one that is on trial.
//!
//! Everything outside reads what it publishes: [`status`] for
//! `/api/status`, [`trial`] for the watchdog's feeder, [`described`] for the
//! header on firmware requests, [`driving`] for the LED.
//!
//! # The two ways in
//!
//! The backend's table, asked by chip ID (`GET /hw/<id>`), and the unit's own
//! API (`PUT /api/hardware`), which is there so that a unit can be described
//! with no backend at all. The backend's row wins wherever the backend has
//! spoken; `sync`'s module docs have the table. A description set on the unit
//! is held in memory ([`set_local`]) until `sync` takes it, and is lost at a
//! reset until then: [`Status::waiting_local`] is how the unit says so.
//!
//! # What is written, and when
//!
//! Flash is written at five moments, each a step `sync` names: the count of a
//! candidate's boot, before core 1 starts ([`load`]); a candidate, before its
//! pins move or before the reset that takes it up; the proven record, once a
//! description has driven the unit for thirty seconds under firmware the
//! bootloader will keep; a record that changes hands between the backend
//! and the unit; and the removal of a candidate that failed, once its
//! firmware has been replaced or the offer has gone back to the proven
//! record. **Nothing is written, and nothing resets the unit, on
//! account of a description while the firmware image is on trial**, apart
//! from that first count: a unit in the field crosses to this firmware inside
//! an update's trial, and the firmware a rollback lands on has to find flash
//! as it left it. That is `sync`'s rule, and this module keeps it by doing
//! only what `sync` returns and by asking [`crate::ota::on_trial`], afresh,
//! each time.
//!
//! **The proven record comes first.** Whenever the description is looked at,
//! [`Sync::settle`] runs before anything else does: before the backend is
//! asked and before an answer is weighed. A description that carried a
//! firmware image through its trial is only in memory until the image is
//! confirmed, and from that moment the old firmware is no longer one reset
//! away. So the confirmation nudges this module's owner, and the first thing
//! the owner does is store what it is running; a different description can
//! be staged over it only after that write has succeeded. What remains
//! between the bootloader being told and the record being written is the
//! time the owner takes to come round to it: nothing when the poll loop is
//! asleep, which is nearly always, and the rest of the request in flight
//! when it is not.
//!
//! # A trial is cleared by a display, not by a description
//!
//! [`trial`] is what the watchdog's feeder asks before it confirms an image,
//! and what it answers with is whether a *display* has been driven from the
//! unit's description for thirty seconds. Hardware that started with no
//! display in it clears nothing: the image is given up at five minutes and
//! the firmware that was there before comes back. A unit described with no
//! panel therefore takes no update over the air. That is deliberate
//! (`sync::image_trial`): the alternative is an update that can be confirmed
//! with the panel dark.
//!
//! Every one of those writes parks core 1 for its length, as any flash write
//! does ([`crate::storage`]), and none is made under a lock.

use core::cell::RefCell;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_rp::Peri;
use embassy_rp::peripherals::PIO1;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use hub75::driver::{Config, Hub75Driver, Pins};
use scoreboard_hardware::sync::{
    self, Answer, Bound, Candidate, Decision, Driving, Image, Keep, PROVING_SECONDS, Record,
    Source, State, Verdict,
};
use scoreboard_hardware::{Description, DisplayPins, Hardware, ResolvedLightSensor};
use scoreboard_model::poll::Wiring;
use static_cell::StaticCell;

use crate::brightness;
use crate::inputs::{self, InputPeripherals};
use crate::pins::Header;
use crate::ringlog::Words;
use crate::storage;

// A display's three runs are as long as the driver makes them. The
// description's checks claim a run by one count and the driver configures it
// by another, in two crates that do not see each other; this is where both
// are in scope.
const _: () = assert!(
    DisplayPins::DATA_PINS == Pins::DATA_PINS
        && DisplayPins::CLOCK_PINS == Pins::CLOCK_PINS
        && DisplayPins::ADDRESS_PINS == Pins::ADDRESS_PINS
);

/// The silicon a description's pins are handed to, and the pins themselves.
/// Taken out of `Peripherals` in `main`, so the resource map stays decided in
/// one place, and spent whole by the one [`start`] a boot gets.
pub struct Parts {
    /// Every header pin, each still unclaimed.
    pub header: Header,
    /// The two I2C controllers, for whichever a light sensor is on.
    pub controllers: brightness::Controllers,
    /// The controls' PIO block.
    pub pio1: Peri<'static, PIO1>,
    /// The panel's PIO block and the DMA block, as `hub75` takes them:
    /// through the other peripheral access crate (`main`'s module docs).
    pub pio0: rp235x_pac::PIO0,
    pub dma: rp235x_pac::DMA,
    /// As `embassy_rp::init` settled it: the panel's timing and the button
    /// program's clock divider are both derived from it.
    pub system_clock_hz: u32,
}

/// Why a description's hardware did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// The description names a GPIO the header does not hold. `validate`
    /// allows only header pins and the header starts whole, so this is a pin
    /// table in [`crate::pins`] that disagrees with it.
    NoSuchPin { gpio: u8 },
    /// The light sensor's bus did not open on the two pins the description
    /// gives it.
    Bus { sda: u8, scl: u8 },
    /// The unit's pins were already handed out this boot.
    Spent,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            StartError::NoSuchPin { gpio } => {
                write!(f, "GP{gpio} is not a pin this firmware can hand out")
            }
            StartError::Bus { sda, scl } => {
                write!(f, "no I2C bus opens on GP{sda} and GP{scl}")
            }
            StartError::Spent => f.write_str("the pins were already handed out this boot"),
        }
    }
}

/// The panel's driver, once there is one.
///
/// A static and not a value core 1 holds: the driver is built here, on core
/// 0, after core 1's one task has started, so it has to live somewhere that
/// task can be lent it. It is also a kilobyte (the pack's table), which is
/// that much less in the render loop's arena.
static DRIVER: StaticCell<Hub75Driver> = StaticCell::new();

/// Every GPIO a display's four base pins stand for.
fn display_gpios(display: DisplayPins) -> impl Iterator<Item = u8> {
    (display.data_base..display.data_base + DisplayPins::DATA_PINS)
        .chain(display.clock_base..display.clock_base + DisplayPins::CLOCK_PINS)
        .chain(core::iter::once(display.output_enable))
        .chain(display.address_base..display.address_base + DisplayPins::ADDRESS_PINS)
}

/// The first GPIO `hardware` uses that the header does not hold.
fn missing_pin(hardware: &Hardware, header: &Header) -> Option<u8> {
    let display = hardware.display().into_iter().flat_map(display_gpios);
    let sensor = hardware
        .light_sensor()
        .into_iter()
        .flat_map(|ResolvedLightSensor::Veml7700 { bus }| [bus.sda, bus.scl]);
    let (a, b, push) = match hardware.controls() {
        Some(scoreboard_hardware::Controls::Buttons { a, b }) => (Some(a), Some(b), None),
        Some(scoreboard_hardware::Controls::Encoder { a, b, push }) => {
            (Some(a), Some(b), Some(push))
        }
        None => (None, None, None),
    };
    display
        .chain(sensor)
        .chain([a, b, push].into_iter().flatten())
        .find(|&gpio| !header.holds(gpio))
}

/// Hand a description's pins to their drivers. Core 0, after core 1 is up.
///
/// `hardware` came out of `scoreboard_hardware::validate`, so every GPIO in
/// it is on the headers and has one job. Nothing off the module has been
/// configured before this runs, and nothing it does not name is configured by
/// it.
///
/// The order is by what can still refuse, and everything that can refuse
/// does so before anything is configured. First, that the header holds every
/// pin named. Then the panel's fourteen pins leave the header, each checked
/// as it goes: taking a pin out configures nothing, and one that will not
/// come out fails the start, since nothing else stands between the panel's
/// driver and a pin something else holds. Then the light sensor's bus, which
/// configures nothing if it does not open. Only then the panel's driver,
/// which cannot fail, and the brightness loop, which owns the panel's level
/// whether or not there is a sensor.
///
/// The controls are returned, not started: their driver sends presses to the
/// poller, and whether there is one is the caller's to know
/// ([`Sync::listen`]).
fn start(
    hardware: Hardware,
    parts: Parts,
    spawner: Spawner,
) -> Result<Option<InputPeripherals>, StartError> {
    let Parts {
        mut header,
        controllers,
        pio1,
        pio0,
        dma,
        system_clock_hz,
    } = parts;

    if let Some(gpio) = missing_pin(&hardware, &header) {
        return Err(StartError::NoSuchPin { gpio });
    }

    // `hub75` takes its pins as numbers and cannot know whether anything
    // else holds them. The header can, and this is where it is asked.
    if let Some(display) = hardware.display() {
        for gpio in display_gpios(display) {
            if !header.surrender(gpio) {
                return Err(StartError::NoSuchPin { gpio });
            }
        }
    }

    let bus = match hardware.light_sensor() {
        Some(ResolvedLightSensor::Veml7700 { bus }) => Some(
            brightness::open(bus, &mut header, controllers).ok_or(StartError::Bus {
                sda: bus.sda,
                scl: bus.scl,
            })?,
        ),
        None => None,
    };

    if let Some(display) = hardware.display() {
        let pins = Pins {
            data_base: display.data_base,
            clock_base: display.clock_base,
            output_enable: display.output_enable,
            address_base: display.address_base,
        };
        // Built here and not on core 1, between two awaits of core 0's one
        // executor: construction rewrites `RESETS` and the pad and function
        // registers of these fourteen pins, every other writer of those
        // registers is a task on this executor, and core 1 writes none of
        // them. The panel scans a dark frame from this line on.
        let driver = Hub75Driver::new(pio0, dma, Config::defaults(pins, system_clock_hz));
        crate::debug!(
            "hardware: panel on data GP{} clock GP{} oe GP{} address GP{}, refresh {} Hz",
            pins.data_base,
            pins.clock_base,
            pins.output_enable,
            pins.address_base,
            driver.refresh_rate() as u32
        );
        crate::display_core1::hand_over(DRIVER.init(driver));
    } else {
        crate::debug!("hardware: no panel on this unit");
    }

    // A pool of one, and this function runs once a boot: `unwrap` can only
    // fire on a second start, which `Parts` being spent already rules out.
    spawner.spawn(defmt::unwrap!(brightness::auto_brightness(bus)));

    Ok(hardware.controls().map(|controls| InputPeripherals {
        pio: pio1,
        header,
        controls,
    }))
}

// ---------------------------------------------------------------------------
// What the rest of the firmware reads
// ---------------------------------------------------------------------------

/// [`STARTED_AT_S`] while no description's hardware has started. Not zero:
/// zero is a real uptime.
const NEVER: u32 = u32::MAX;

/// Uptime, in seconds, at which the hardware started from the description the
/// unit is bound to; [`NEVER`] until it has, and for good if the start
/// failed.
static STARTED_AT_S: AtomicU32 = AtomicU32::new(NEVER);

/// Whether a display is among what started: the other half of
/// [`sync::Driving`]. Meaningful once [`STARTED_AT_S`] is set, and written
/// with it, by the one task that owns the [`Sync`]; its reader, the
/// watchdog's feeder, is another task on the same executor, so it never
/// sees one without the other.
static DISPLAY_DRIVEN: AtomicBool = AtomicBool::new(false);

/// Whether the pins are being driven from the proven record in flash.
static DESCRIBED: AtomicBool = AtomicBool::new(false);

/// Why the last thing that could have changed the description did not, or
/// what it did instead. For a person reading `/api/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// `sync` kept everything as it was.
    Kept(Keep),
    /// A different description is on offer and the firmware image is on
    /// trial, where nothing is written and nothing resets.
    Held,
    /// A record that had to be in flash first could not be written.
    NotStored,
    /// The description was taken up and its hardware did not start.
    NotStarted(StartError),
    /// A different description is in flash as the candidate, and the unit is
    /// about to reset to take it up.
    Restarting,
    /// The firmware image is on trial and the description the unit is bound
    /// to has no display: nothing will confirm the image.
    NoDisplay,
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Note::Kept(keep) => keep.fmt(f),
            Note::Held => f.write_str(
                "a different hardware description is on offer; it waits until this firmware image is confirmed",
            ),
            Note::NotStored => f.write_str(
                "the hardware description could not be written to flash, so nothing was changed",
            ),
            Note::NotStarted(error) => {
                write!(f, "the hardware did not start from its description: {error}")
            }
            Note::Restarting => {
                f.write_str("restarting to take up a different hardware description")
            }
            Note::NoDisplay => f.write_str(
                "this firmware image is on trial and the hardware description has no display, so the image will not be confirmed",
            ),
        }
    }
}

/// Where a unit stands with its description, as `/api/status` reports it.
#[derive(Debug, Clone, Copy)]
pub struct Status {
    /// `none`: no description, nothing off the module is driven.
    /// `unstored`: driven from a description held in memory, by a firmware
    /// image on trial. `candidate`: driven from one that is in flash and has
    /// not yet stayed up. `proven`: driven from the proven one. `failed`:
    /// bound to one whose hardware did not start.
    pub state: &'static str,
    /// Where the description the unit is bound to came from.
    pub source: Option<Source>,
    pub reason: Option<Note>,
    /// A description set through this unit's own API is held in memory and is
    /// not what the unit is running as its own: it is waiting, and a reset
    /// loses it.
    pub waiting_local: bool,
}

struct Published {
    status: Status,
    /// What `GET /api/hardware` serves: the description the unit is bound to.
    description: Option<Description>,
    /// A description set through the unit's API that [`Sync`] has not yet
    /// picked up.
    arrived: Option<Record>,
}

static PUBLISHED: Mutex<CriticalSectionRawMutex, RefCell<Published>> =
    Mutex::new(RefCell::new(Published {
        status: Status {
            state: "none",
            source: None,
            reason: None,
            waiting_local: false,
        },
        description: None,
        arrived: None,
    }));

/// Something happened that the owner of the [`Sync`] should look at now and
/// not at its next scheduled asking: a description was set on the unit, or
/// the firmware image was confirmed.
static NUDGE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn uptime_s() -> u32 {
    Instant::now().as_secs() as u32
}

/// Whether the bootloader will keep the running image. Asked each time it
/// matters, never remembered: the watchdog's feeder confirms the image from
/// its own task.
fn image() -> Image {
    if crate::ota::on_trial() {
        Image::OnTrial
    } else {
        Image::Confirmed
    }
}

/// What the hardware has been running from the unit's description, and since
/// when, as its owner last published it.
fn published_driving() -> Option<Driving> {
    let since_s = STARTED_AT_S.load(Ordering::Relaxed);
    (since_s != NEVER).then(|| Driving {
        since_s,
        display: DISPLAY_DRIVEN.load(Ordering::Relaxed),
    })
}

/// Whether the unit's hardware is running from a description, whatever that
/// description's standing and whatever it has in it. The LED's fact.
pub fn driving() -> bool {
    published_driving().is_some()
}

/// Whether the unit's hardware is running from the proven description in its
/// flash: what `X-Hardware: described` says on a firmware request
/// ([`scoreboard_hardware::gate`]).
pub fn described() -> bool {
    DESCRIBED.load(Ordering::Relaxed)
}

/// What the unit's description says about confirming the running image, for
/// the watchdog's feeder. [`sync::image_trial`], in the words
/// [`scoreboard_model::poll::confirm`] takes.
///
/// It is a display that clears a trial, and not hardware of any kind: see
/// that function for why a unit described with no panel never confirms an
/// image.
pub fn trial() -> Wiring {
    match sync::image_trial(image(), published_driving(), uptime_s()) {
        Verdict::Clear => Wiring::Clear,
        Verdict::Wait => Wiring::Wait,
        Verdict::Revert => Wiring::Revert,
    }
}

/// Where the unit stands, for `/api/status`.
pub fn status() -> Status {
    PUBLISHED.lock(|published| {
        let published = published.borrow();
        Status {
            // One that has arrived and not been looked at yet is waiting too.
            waiting_local: published.status.waiting_local || published.arrived.is_some(),
            ..published.status
        }
    })
}

/// Write the description the unit is bound to, in its stored form, into
/// `out`. `None` when the unit is bound to none, which is `GET
/// /api/hardware`'s `404`.
pub fn description_json(out: &mut [u8]) -> Option<usize> {
    PUBLISHED.lock(|published| {
        published
            .borrow()
            .description
            .as_ref()
            .and_then(|description| description.to_json(out).ok())
    })
}

/// A description was set through the unit's own API: hold it for `sync`.
///
/// Held in memory and nowhere else. It reaches flash by being taken, as a
/// candidate or as the proven record, and `sync`'s module docs say when it
/// is not. One set after another replaces it.
pub fn set_local(record: Record) {
    PUBLISHED.lock(|published| published.borrow_mut().arrived = Some(record));
    NUDGE.signal(());
}

/// The firmware image was just confirmed: what was bound from memory can be
/// stored, and what was held can be asked about again.
pub fn image_confirmed() {
    NUDGE.signal(());
}

/// Wait until [`set_local`] or [`image_confirmed`] is called. For the one
/// task that owns the [`Sync`]; it follows with [`Sync::nudged`].
pub async fn nudge() {
    NUDGE.wait().await
}

/// Make the unit forget its description: both records, out of flash.
///
/// The bench's way of replaying a first boot. What is running is not
/// touched, since a unit is bound once a boot; it takes effect at the next
/// one. A description that is still a candidate will be stored again when it
/// is proven, so let `hardware.state` read `proven` before asking.
#[cfg(feature = "diag")]
pub fn forget() -> bool {
    let proven = storage::clear_hardware();
    let candidate = storage::clear_hardware_candidate();
    proven && candidate
}

// ---------------------------------------------------------------------------
// Before core 1: what flash holds
// ---------------------------------------------------------------------------

/// Read the unit's two records and decide what it is bound to this boot.
/// Call once, from `main`, before core 1 starts.
///
/// `power_on` is whether the unit was powered up, as opposed to reset: it
/// gives a candidate that has used its boots another go, which is the one way
/// a person standing at the unit can ask for one.
///
/// A candidate that is going to run is written back here, with this boot
/// counted, before any pin moves. If that write fails the candidate does not
/// run: an uncounted boot is one that could crash and come back to try again
/// for ever. It is set aside for this boot, and the proven record runs, or
/// nothing does.
pub fn load(power_on: bool) -> State {
    let proven = storage::load_hardware();
    let candidate = storage::load_hardware_candidate();
    let state = sync::at_boot(proven.clone(), candidate, power_on);

    match &state.bound {
        None if state.set_aside.is_some() => crate::error!(
            "hardware: the stored description failed its trial here and is set aside; nothing off the module is driven"
        ),
        None => crate::error!(
            "hardware: no description stored; nothing off the module is driven until one arrives"
        ),
        Some(Bound::Proven(record)) => crate::debug!(
            "hardware: bound to the proven description ({})",
            record.source().as_str()
        ),
        Some(Bound::Candidate(candidate)) => crate::error!(
            "hardware: bound to a description on trial ({}), boot {} of {}",
            candidate.record.source().as_str(),
            candidate.boots,
            sync::TRIAL_BOOTS
        ),
        // `at_boot` reads flash, and this standing is the one that is not
        // in it.
        Some(Bound::Unstored(_)) => {}
    }

    let Some(Bound::Candidate(candidate)) = &state.bound else {
        return state;
    };
    if storage::save_hardware_candidate(candidate) {
        return state;
    }
    crate::error!(
        "hardware: this boot of the description on trial could not be counted; it is not run"
    );
    State {
        bound: proven.map(Bound::Proven),
        set_aside: Some(candidate.record.clone()),
    }
}

// ---------------------------------------------------------------------------
// The owner
// ---------------------------------------------------------------------------

/// How long to wait before trying again to store a description that has
/// earned it, when the write failed.
const STORE_RETRY: Duration = Duration::from_secs(60);

/// The unit's standing with its description, and the parts a description is
/// started on. See the module docs for who holds it when.
pub struct Sync {
    state: State,
    /// The unit's silicon, until the one start a boot gets.
    parts: Option<Parts>,
    /// The controls a start produced before there was a poller for their
    /// presses to go to.
    controls: Option<InputPeripherals>,
    /// Whether there is a poller: the unit is in station mode.
    listening: bool,
    spawner: Spawner,
    system_clock_hz: u32,
    /// What the hardware has been running from what the unit is bound to,
    /// and since when. `None` until it starts, and for good if it did not.
    driving: Option<Driving>,
    /// Why a start failed. Kept for the boot: nothing is tried again in it.
    start_error: Option<StartError>,
    /// The description set through the unit's own API since it last reset.
    local: Option<Record>,
    /// Whether the image was on trial when last looked at, so that the
    /// moment it is confirmed is seen once.
    was_on_trial: bool,
    /// When to ask the backend next.
    next_ask: Instant,
    /// When to look again at whether the description has earned its place.
    next_proof: Option<Instant>,
    /// A different description is staged and the unit is about to reset.
    resetting: bool,
    note: Option<Note>,
}

impl Sync {
    /// Take the state [`load`] read and the unit's parts, and start the
    /// hardware now if the unit is bound. From `main`, as core 0's executor
    /// starts: core 1 is up, and nothing else is running yet.
    pub fn boot(state: State, parts: Parts, spawner: Spawner) -> Sync {
        let mut sync = Sync {
            state,
            system_clock_hz: parts.system_clock_hz,
            parts: Some(parts),
            controls: None,
            listening: false,
            spawner,
            driving: None,
            start_error: None,
            local: None,
            was_on_trial: crate::ota::on_trial(),
            // Once as the unit starts, whatever it is bound to.
            next_ask: Instant::now(),
            next_proof: None,
            resetting: false,
            note: None,
        };
        if let Some(record) = sync.state.record() {
            sync.start(record.hardware());
        }
        sync.publish();
        sync
    }

    /// There is a poller now: the unit is in station mode. Controls that were
    /// waiting for one are started, and any started later start at once.
    ///
    /// Setup mode never calls this, and so never runs the controls, for the
    /// reason it never has: every press is the poller's to act on.
    pub fn listen(&mut self) {
        self.listening = true;
        if let Some(controls) = self.controls.take() {
            self.run_controls(controls);
        }
    }

    fn run_controls(&self, controls: InputPeripherals) {
        // A pool of one. Controls exist once a boot, out of the one start.
        self.spawner
            .spawn(defmt::unwrap!(inputs::run(controls, self.system_clock_hz)));
    }

    /// Start the hardware from what the unit has just been bound to, and note
    /// when, or why not.
    fn start(&mut self, hardware: Hardware) {
        let started = match self.parts.take() {
            Some(parts) => start(hardware, parts, self.spawner),
            None => Err(StartError::Spent),
        };
        match started {
            Ok(controls) => {
                let now_s = uptime_s();
                self.driving = self.state.record().map(|record| Driving::of(record, now_s));
                self.next_proof =
                    Some(Instant::now() + Duration::from_secs(PROVING_SECONDS as u64));
                crate::debug!("hardware: started from its description at {} s", now_s);
                match controls {
                    Some(controls) if self.listening => self.run_controls(controls),
                    waiting => self.controls = waiting,
                }
            }
            Err(error) => {
                self.start_error = Some(error);
                crate::error!(
                    "hardware: did not start from its description: {}",
                    Words(error)
                );
            }
        }
    }

    /// Replace the state with what `change` makes of it.
    fn change(&mut self, change: impl FnOnce(State) -> State) {
        let state = core::mem::replace(
            &mut self.state,
            State {
                bound: None,
                set_aside: None,
            },
        );
        self.state = change(state);
    }

    /// Say why nothing changed, once: the same answer every twenty seconds
    /// is one line in the log, not three a minute.
    fn remark(&mut self, note: Note) {
        if self.note != Some(note) {
            // An unbound unit is a dark panel, and a record that would not
            // store or a row that is refused is somebody's to fix: those
            // survive the log's filter. The rest is detail.
            let serious = self.state.bound.is_none()
                || matches!(note, Note::NotStored | Note::Kept(Keep::Unusable(_)));
            if serious {
                crate::error!("hardware: {}", Words(note));
            } else {
                crate::debug!("hardware: {}", Words(note));
            }
        }
        self.note = Some(note);
    }

    /// Whether to ask the backend now.
    pub fn asks(&self) -> bool {
        !self.resetting && Instant::now() >= self.next_ask
    }

    /// When this next wants looking at, if nothing nudges it first.
    pub fn wake_at(&self) -> Option<Instant> {
        if self.resetting {
            return None;
        }
        Some(match self.next_proof {
            Some(proof) => proof.min(self.next_ask),
            None => self.next_ask,
        })
    }

    /// [`nudge`] returned: ask again now.
    pub fn nudged(&mut self) {
        self.next_ask = Instant::now();
    }

    /// The backend answered, or did not: decide what that changes and do it.
    ///
    /// The decision is [`sync::reconcile`]'s, on the answer, on what the unit
    /// is bound to, and on whatever was set through its own API. Each arm
    /// below is one of the steps `sync`'s module docs give, with its writes
    /// in the order given there.
    pub fn answered(&mut self, answer: Answer<'_>) {
        if self.resetting {
            return;
        }
        let arrived = PUBLISHED.lock(|published| published.borrow_mut().arrived.take());
        if let Some(record) = arrived {
            self.local = Some(record);
        }

        // Before the answer is weighed: whatever the description the unit is
        // running has earned goes to flash first. An answer can stage a
        // different description and reset the unit, and the one that carried
        // a firmware trial must be the proven record before that happens,
        // not a thing that was only ever in memory. If it will not store,
        // nothing is weighed until it has: the answer is asked for again.
        if !self.settle() {
            self.next_ask = Instant::now() + STORE_RETRY;
            return;
        }

        match sync::reconcile(&self.state, image(), answer, self.local.as_ref()) {
            Decision::Keep(Keep::Unchanged) => self.note = None,
            Decision::Keep(keep) => self.remark(Note::Kept(keep)),
            Decision::Hold => self.remark(Note::Held),
            Decision::Bind(bound) => self.bind(bound),
            Decision::Stage(candidate) => self.stage(candidate),
            Decision::Adopt(bound) => self.adopt(bound),
            Decision::Withdraw => self.withdraw(),
        }

        self.next_ask = Instant::now()
            + Duration::from_secs(
                sync::ask_again_seconds(self.state.bound.is_some(), uptime_s()) as u64,
            );
        self.publish();
    }

    /// An unbound unit has its description: bind to it, with no reset.
    fn bind(&mut self, bound: Bound) {
        // The count goes to flash before a pin moves. A candidate that could
        // not be counted is not run; the next asking offers it again.
        if let Bound::Candidate(candidate) = &bound
            && !storage::save_hardware_candidate(candidate)
        {
            self.remark(Note::NotStored);
            return;
        }
        let record = bound.record();
        let hardware = record.hardware();
        crate::error!(
            "hardware: taking up a description from {}{}",
            record.source().as_str(),
            match &bound {
                Bound::Unstored(_) => ", in memory while this image is on trial",
                Bound::Candidate(_) | Bound::Proven(_) => ", on trial in flash",
            }
        );
        self.change(|state| state.bind(bound));
        self.note = None;
        self.start(hardware);
    }

    /// A different description is on offer: store it as the candidate and
    /// reset to take it up.
    fn stage(&mut self, candidate: Candidate) {
        if !storage::save_hardware_candidate(&candidate) {
            self.remark(Note::NotStored);
            return;
        }
        self.resetting = true;
        self.note = Some(Note::Restarting);
        // At the level that survives the log's filter, though the log itself
        // will not survive the reset: it is what a probe sees, and what a
        // browser tailing `/api/logs` sees in the second before.
        crate::error!(
            "hardware: a different description is on offer from {}; restarting to take it up",
            candidate.record.source().as_str()
        );
        // Through the route a reboot from the settings page takes, for its
        // second of grace: a response on its way to a browser gets there.
        crate::supervise::request_reboot();
    }

    /// The wiring the unit is bound to is now vouched for by the other
    /// source: say so in the record. The pins do not change.
    fn adopt(&mut self, bound: Bound) {
        let stored = match &bound {
            Bound::Proven(record) => storage::save_hardware(record),
            Bound::Candidate(candidate) => storage::save_hardware_candidate(candidate),
            // Not in flash yet, so there is nothing in flash to correct.
            Bound::Unstored(_) => true,
        };
        if !stored {
            self.remark(Note::NotStored);
            return;
        }
        crate::debug!(
            "hardware: the same wiring, now from {}",
            bound.record().source().as_str()
        );
        self.change(|state| state.bind(bound));
        self.note = None;
    }

    /// The unit is running its proven record, which is what is on offer, and
    /// a candidate that failed here is still in flash: remove it, so that the
    /// next power-on does not run it again.
    fn withdraw(&mut self) {
        if !storage::clear_hardware_candidate() {
            self.remark(Note::NotStored);
            return;
        }
        crate::error!(
            "hardware: the description on offer is the proven one again; the candidate that failed here is withdrawn"
        );
        self.change(State::withdrawn);
        self.note = None;
    }

    /// Store the description if it has earned its place, and publish where
    /// the unit stands. Returns whether everything it has earned is in flash:
    /// `false` is a write that failed, and will be tried again.
    ///
    /// This is the first thing done whenever the description is looked at at
    /// all: before the backend is asked, and before its answer is weighed.
    /// The moment that matters most is the one after a firmware image is
    /// confirmed. Until then the unit may be running a description that is
    /// only in memory, and from then on the bootloader will not put the old
    /// firmware back: the description has to be in flash before the request
    /// that follows has had its fifteen seconds to time out in, and before
    /// its answer can stage another over it.
    pub fn settle(&mut self) -> bool {
        if self.resetting {
            self.publish();
            return true;
        }
        let now = Instant::now();
        let image = image();
        if self.next_proof.is_some_and(|at| now >= at) {
            self.next_proof = None;
        }

        // **Prove.** What `earned` names is written as the proven record
        // first and the candidate record removed second. Power lost between
        // the two leaves both, and the next boot is one more trial of what
        // is already proven.
        let candidate_stored = self.state.candidate_stored();
        let stored = sync::earned(
            &self.state,
            image,
            self.driving.map(|driving| driving.since_s),
            uptime_s(),
        )
        .map(storage::save_hardware);
        let settled = match stored {
            Some(true) => {
                if candidate_stored {
                    storage::clear_hardware_candidate();
                }
                self.change(State::proved);
                crate::error!("hardware: the description is proven on this unit and stored");
                true
            }
            Some(false) => {
                self.next_proof = Some(now + STORE_RETRY);
                self.remark(Note::NotStored);
                false
            }
            None => true,
        };

        // **Forget**, once, when the image is seen to have been confirmed,
        // and after the proving above, which removes the same record when
        // there is something to prove. What took the old firmware down on a
        // description it set aside may be what this image fixed, so it may
        // be offered again. It comes before any answer is weighed, or the
        // answer that follows the confirmation would be turned away as the
        // very thing just forgiven.
        let confirmed_since_last_look =
            core::mem::replace(&mut self.was_on_trial, image == Image::OnTrial)
                && image == Image::Confirmed;
        if confirmed_since_last_look && self.state.set_aside.is_some() {
            storage::clear_hardware_candidate();
            self.change(State::withdrawn);
        }
        self.publish();
        settled
    }

    fn publish(&self) {
        let driving = self.driving;
        STARTED_AT_S.store(
            driving.map_or(NEVER, |driving| driving.since_s),
            Ordering::Relaxed,
        );
        DISPLAY_DRIVEN.store(
            driving.is_some_and(|driving| driving.display),
            Ordering::Relaxed,
        );
        DESCRIBED.store(
            driving.is_some() && self.state.proven().is_some(),
            Ordering::Relaxed,
        );

        let bound = self.state.record();
        // Said for as long as it is true, over whatever the last answer
        // left: the person watching a trial that cannot end well should not
        // have to wait five minutes to learn it.
        let no_display = (image() == Image::OnTrial
            && driving.is_some_and(|driving| !driving.display))
        .then_some(Note::NoDisplay);
        let status = Status {
            state: match (&self.state.bound, driving) {
                (None, _) => "none",
                (Some(_), None) => "failed",
                (Some(Bound::Proven(_)), Some(_)) => "proven",
                (Some(Bound::Candidate(_)), Some(_)) => "candidate",
                (Some(Bound::Unstored(_)), Some(_)) => "unstored",
            },
            source: bound.map(Record::source),
            reason: self
                .start_error
                .map(Note::NotStarted)
                .or(no_display)
                .or(self.note),
            waiting_local: self.local.as_ref().is_some_and(|local| {
                !bound.is_some_and(|bound| {
                    bound.source() == Source::Local && bound.description() == local.description()
                })
            }),
        };
        let description = bound.map(|record| record.description().clone());
        PUBLISHED.lock(|published| {
            let mut published = published.borrow_mut();
            published.status = status;
            published.description = description;
        });
    }
}

/// Own the [`Sync`] in setup mode, where there is no poller to.
///
/// There is no backend to ask from a unit that is its own access point, so
/// the backend's answer here is always silence, and two things remain. A
/// description set through the unit's API is taken up, by the same decision
/// and under the same guard as anywhere else. And one that is on trial is
/// proven when it has earned it: left to station mode alone, a candidate
/// whose first boots happened to land in setup mode would use them up
/// unproven and be set aside for nothing it did.
#[embassy_executor::task]
pub async fn offline(mut sync: Sync) -> ! {
    loop {
        let due = sync.next_proof;
        let proof = async move {
            match due {
                Some(at) => Timer::at(at).await,
                None => core::future::pending().await,
            }
        };
        match select(nudge(), proof).await {
            Either::First(()) => sync.answered(Answer::Unanswered),
            Either::Second(()) => {
                sync.settle();
            }
        }
    }
}

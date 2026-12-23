//! The controls: PIO1, two state machines, and a 50 ms poll.
//!
//! `main.py`'s `init_buttons` and `button_input_loop`. Everything that decides
//! what a FIFO word or a count *means* — the PIO programs themselves, the
//! timestamp reconstruction, the short/long fold, the fold from encoder counts
//! to clicks, the routing through the league menu — is [`scoreboard_input`],
//! where it is host-tested on a cycle-accurate model of a state machine. What
//! is here is the hardware: a PIO block, the GPIOs, and the loop that reads
//! them.
//!
//! A unit has one of two sets of controls, or none. Which, and on which
//! GPIOs, is in its hardware description
//! ([`scoreboard_hardware::Controls`]); there is no pin number in this file.
//!
//! | `"buttons"` | description | state machine | program | what it sends |
//! |---|---|---|---|---|
//! | button A | `a` | PIO1 SM0 | button | `Press(A, _)`: short next game, long next league |
//! | button B | `b` | PIO1 SM1 | button | `Press(B, _)`: short rotation lock, long the menu |
//!
//! | `"encoder"` | description | state machine | program | what it sends |
//! |---|---|---|---|---|
//! | knob, the two channels | `a`, `b` | PIO1 SM0 | encoder | its position, in clicks: a turn opens the list of games and moves its frame |
//! | knob, push switch | `push` | PIO1 SM1 | button | `KnobPress(_)`: short pins or releases, or goes to the framed game; long the menu |
//!
//! What each gesture does, with the menu closed and with it open, is
//! `scoreboard_input::menu`'s table.
//!
//! # Which way the knob turns
//!
//! The encoder machine counts the edges of `a` and takes the direction from
//! the level of `b`, so a description that names the two terminals the other
//! way round counts the other way, and nothing else about the knob changes
//! (`scoreboard_input::encoder`'s tests turn one shaft through both). That is
//! how one board whose knob runs backwards is put right: swap `a` and `b` in
//! its description. [`KNOB_REVERSE`] is the other half, the one sign this
//! firmware applies to every knob.
//!
//! PIO1 because PIO0 belongs to `hub75` and PIO2 to the radio — the resource
//! map is in [`crate::net`]'s module docs, and this is the last unclaimed block.
//!
//! # Two programs, one block
//!
//! The button program is 15 instructions and the encoder 10, so both load into
//! PIO1's 32 words together, wherever the loader puts them — neither has a
//! fixed origin. Two buttons differ only in which GPIO they watch, and that is
//! per-machine configuration, not per-program: the program is loaded once and
//! both machines run it.
//!
//! # A machine is started by hand
//!
//! Neither program has start-up code. The driver configures a machine, then
//! *executes* a few instructions on it through `SMx_INSTR` before enabling it:
//! they load its registers and jump to where it should begin.
//! [`scoreboard_input`] supplies those instructions as data
//! (`button::start`, `encoder::start`), so nothing here knows an encoding.
//! `exec_instr` is `unsafe` in `embassy-rp` because an arbitrary instruction
//! can wreck a running machine; these run on a machine that is configured and
//! not yet enabled, which is the case they were written for.
//!
//! A button's entry point is chosen from the pin as the CPU has just read it,
//! so the machine starts in the lockout of the level it is at and pushes
//! nothing. The tracker is seeded from the same read. The read waits out one
//! debounce window first, and that wait fixed a fielded bug: these pads float
//! from reset until this task starts — seconds into boot — so the harness
//! holds no charge, and a sample taken the instant the pull-up first switches
//! on loses the RC race and reads a phantom press.
//!
//! # The encoder is read, not drained
//!
//! The encoder machine runs at the system clock and publishes its count to an
//! RX status register on every edge (`FifoJoin::RxAsStatus`,
//! `get_rxf_entry`). The poll reads that register once: it is the current
//! count however long ago the last read was, which a FIFO read every 50 ms
//! could not promise. There is no interrupt and nothing to keep up with.
//!
//! # Where the presses and the turns go
//!
//! To [`crate::poller`] — unless an event clip is on screen, in which case a
//! press dismisses it and goes no further ([`crate::event::capture_press`]).
//! So do the clicks of the read that dismisses it, though not yet the rest of
//! that turn (BACKLOG 138). The poller owns the `Store`, the `Slate`
//! and the skip machine — the arm/reject decision for a press is about *its*
//! state and `poller.py` made it in the same place — so this task decodes and
//! forwards, and never touches display state.
//!
//! Presses go into its command queue. Turns do not: they are sent as the
//! knob's **position**, the running sum of every click this task has counted,
//! through a signal that keeps only the newest value
//! ([`poller::knob_at`]). A queue that is full drops what does not fit, and a
//! dropped turn is a click the hand made and the board did not; a position
//! that is written over loses nothing, because the next one read still says
//! where the knob is.
//!
//! The poller takes either the moment it arrives, asleep or waiting on a
//! request; its module docs have the one place it cannot.
//!
//! # Init cannot fail, and absent controls are not an error
//!
//! `Pio::new` takes the block by ownership rather than looking one up, and
//! that both programs fit is a fact `scoreboard_input`'s tests assert. The
//! *supported* state that remains is a unit with **nothing attached**: the
//! pins idle high on their pull-ups, the machines run, and no event is ever
//! pushed. Nothing logs, because nothing is wrong. A unit whose description
//! has no controls at all is a different case, and this task is never started
//! on one.

use core::cell::Cell;

use embassy_rp::gpio::Pull;
use embassy_rp::peripherals::PIO1;
use embassy_rp::pio::{
    Common, Config, Direction, FifoJoin, InterruptHandler, LoadedProgram, Pin, Pio, ShiftConfig,
    ShiftDirection, StateMachine,
};
use embassy_rp::{Peri, bind_interrupts};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Ticker};
use fixed::traits::ToFixed;
use scoreboard_hardware::Controls;
use scoreboard_input::button::{
    self, DEBOUNCE_MS, EventDecoder, POLL_PERIOD_MS, Press, PressTracker, TICK_PERIOD_MS,
};
use scoreboard_input::encoder::{self, Clicks};
use scoreboard_input::menu::{Button, Position};

use crate::pins::Header;
use crate::poller::{self, Command};

// Neither program raises an IRQ — the buttons communicate through the RX FIFO
// and the encoder through a status register — but `Pio::new` requires the
// binding regardless, because constructing the block is what installs the
// handler that would service one.
bind_interrupts!(struct Irqs {
    PIO1_IRQ_0 => InterruptHandler<PIO1>;
});

/// What the controls' driver is started with: the PIO block, the unit's
/// controls as its description has them, and the header their pins are still
/// in.
///
/// The whole header, and not the two or three pins: a pin's type is its
/// number, the numbers are only known at run time, and [`Header`] is where a
/// number becomes a pin. Whatever else the description named was taken out of
/// it before it got here ([`crate::hardware`]), and nothing takes from it
/// after.
pub struct InputPeripherals {
    pub pio: Peri<'static, PIO1>,
    pub header: Header,
    /// Every input is a switch to ground on the chip's own pull-up.
    pub controls: Controls,
}

/// Switches are wired to ground, so a pressed one reads LOW.
const ACTIVE_LOW: bool = true;

/// The sign this firmware gives every knob's count: the one place it is
/// decided. `false` leaves the count as the encoder machine keeps it, `true`
/// negates it.
///
/// Clockwise has to come out positive: a positive turn is the next game, the
/// row below in the menu and a brighter panel
/// (`scoreboard_input::menu::Knob::Turn`), and nothing after this line changes
/// a turn's sign.
///
/// **Which value is right for a knob wired `a` to its A terminal and `b` to
/// its B is not settled.** `false` since 2026-12-21: on the father's board,
/// `a` on GPIO 18 and `b` on GPIO 19, `true` made clockwise go to the previous
/// game. It had been `true` since that board's first run the day before,
/// noted then as three clicks clockwise reading as minus three. The two do
/// not agree and why has not been found; `false` is the one the owner saw
/// with the knob in his hand.
///
/// Change this only for a reason that holds for every knob: it turns all of
/// them round at once. One board that runs backwards is a fact about that
/// board's wiring, and its description is where to say so, by swapping `a`
/// and `b` (see the module docs).
const KNOB_REVERSE: bool = false;

// The encoder publishes to a status register, which needs the FIFOs joined
// the way `FifoJoin::RxAsStatus` joins them. Said here so that a change to
// what the program needs cannot pass unnoticed by the line that provides it.
const _: () = assert!(encoder::FJOIN_RX_PUT && !encoder::FJOIN_RX_GET);

/// Read the controls every [`POLL_PERIOD_MS`] and forward what they said.
#[embassy_executor::task]
pub async fn run(p: InputPeripherals, system_clock_hz: u32) -> ! {
    let Pio {
        common, sm0, sm1, ..
    } = Pio::new(p.pio, Irqs);
    let started = match p.controls {
        Controls::Buttons { a, b } => {
            buttons(common, sm0, sm1, p.header, a, b, system_clock_hz).await
        }
        Controls::Encoder { a, b, push } => {
            knob(common, sm0, sm1, p.header, a, b, push, system_clock_hz).await
        }
    };
    // Reached only if the header did not hold a pin the description named.
    // `hardware::start` checks that it holds every one before it hands the
    // header over, and nothing takes from it between there and here, so this
    // is a bug in one of the two and not a state a unit gets into. The unit
    // goes on without controls; it does not go down.
    let NoSuchPin = started;
    crate::error!("input: a control's pin was not there to take; this unit has no controls");
    core::future::pending::<()>().await;
    unreachable!()
}

/// A pin the controls were told to use was not in the header.
struct NoSuchPin;

async fn buttons(
    mut common: Common<'static, PIO1>,
    mut sm0: StateMachine<'static, PIO1, 0>,
    mut sm1: StateMachine<'static, PIO1, 1>,
    mut header: Header,
    a_gpio: u8,
    b_gpio: u8,
    system_clock_hz: u32,
) -> NoSuchPin {
    // Sampled through plain inputs before the pins become PIO pins, one
    // debounce window after the pull-ups come on. See the module docs.
    let Some([a_high, b_high]) = header
        .levels_pulled_up([a_gpio, b_gpio], Duration::from_millis(DEBOUNCE_MS as u64))
        .await
    else {
        return NoSuchPin;
    };

    let (Some(mut a_pin), Some(mut b_pin)) = (
        header.pio_pin(a_gpio, &mut common),
        header.pio_pin(b_gpio, &mut common),
    ) else {
        return NoSuchPin;
    };
    a_pin.set_pull(Pull::Up);
    b_pin.set_pull(Pull::Up);

    // One load, two machines. See the module docs.
    let program = common.load_program(&button::program());
    let mut a = ButtonState::start(&mut sm0, &program, &a_pin, a_high, system_clock_hz);
    let mut b = ButtonState::start(&mut sm1, &program, &b_pin, b_high, system_clock_hz);

    crate::debug!(
        "input: buttons up on PIO1 — A=skip(GPIO{}) B=lock(GPIO{}), {} ms debounce",
        a_gpio,
        b_gpio,
        DEBOUNCE_MS
    );

    let mut ticker = Ticker::every(Duration::from_millis(POLL_PERIOD_MS as u64));
    loop {
        ticker.next().await;
        let now = Instant::now().as_millis();
        a.drain(&mut sm0, now, |press| send_press(Button::A, "A", press));
        b.drain(&mut sm1, now, |press| send_press(Button::B, "B", press));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the block's three handles, the header, and the description's three pins: a struct of them would exist for the lint"
)]
async fn knob(
    mut common: Common<'static, PIO1>,
    mut sm0: StateMachine<'static, PIO1, 0>,
    mut sm1: StateMachine<'static, PIO1, 1>,
    mut header: Header,
    a_gpio: u8,
    b_gpio: u8,
    switch_gpio: u8,
    system_clock_hz: u32,
) -> NoSuchPin {
    // The same wait as the buttons, for the same reason. Channel B is not
    // sampled: nothing is seeded from it.
    let Some([a_high, switch_high]) = header
        .levels_pulled_up(
            [a_gpio, switch_gpio],
            Duration::from_millis(DEBOUNCE_MS as u64),
        )
        .await
    else {
        return NoSuchPin;
    };

    let (Some(mut a_pin), Some(mut b_pin), Some(mut switch_pin)) = (
        header.pio_pin(a_gpio, &mut common),
        header.pio_pin(b_gpio, &mut common),
        header.pio_pin(switch_gpio, &mut common),
    ) else {
        return NoSuchPin;
    };
    a_pin.set_pull(Pull::Up);
    b_pin.set_pull(Pull::Up);
    switch_pin.set_pull(Pull::Up);

    let encoder_program = common.load_program(&encoder::program());
    let button_program = common.load_program(&button::program());

    let mut config = Config::default();
    config.use_program(&encoder_program, &[]);
    // The divider stays at its default of one: this machine reads channel B
    // the cycle after it sees an edge on A, and at the system clock that
    // cycle is too short for a contact to move in.
    config.shift_in = ShiftConfig {
        auto_fill: false,
        threshold: 32,
        direction: ShiftDirection::Left,
    };
    config.fifo_join = FifoJoin::RxAsStatus;
    config.set_in_pins(&[&a_pin]);
    config.set_jmp_pin(&b_pin);
    sm0.set_config(&config);
    sm0.set_pin_dirs(Direction::In, &[&a_pin, &b_pin]);

    // The one thing about this machine the host tests cannot reach: that the
    // register the program writes is the register `get_rxf_entry` reads.
    // Asked once, here, so that a knob that does nothing says why.
    execute(&mut sm0, &encoder::STATUS_PROBE);
    let read_back = sm0.get_rxf_entry(encoder::STATUS_REGISTER);
    if read_back != encoder::STATUS_PROBE_WORD {
        crate::error!(
            "input: the knob's status register read back {} instead of the probe; the knob will not turn",
            read_back
        );
    }
    execute(&mut sm0, &encoder::start(encoder_program.origin, a_high));
    sm0.set_enable(true);

    let mut switch = ButtonState::start(
        &mut sm1,
        &button_program,
        &switch_pin,
        switch_high,
        system_clock_hz,
    );
    let mut clicks = Clicks::new(KNOB_REVERSE);

    crate::debug!(
        "input: knob up on PIO1 — A=GPIO{} B=GPIO{} switch=GPIO{}, {} ms debounce",
        a_gpio,
        b_gpio,
        switch_gpio,
        DEBOUNCE_MS
    );

    let mut ticker = Ticker::every(Duration::from_millis(POLL_PERIOD_MS as u64));
    loop {
        ticker.next().await;
        let now = Instant::now().as_millis();

        let count = encoder::count(sm0.get_rxf_entry(encoder::STATUS_REGISTER));
        let turned = clicks.turn(count);
        if turned != 0 {
            crate::debug!(
                "input: knob {}{} clicks, count {}",
                if turned > 0 { "+" } else { "" },
                turned,
                count
            );
            knob_turned(turned);
        }

        switch.drain(&mut sm1, now, knob_pressed);
    }
}

/// Execute instructions on a state machine that is configured and not yet
/// enabled.
fn execute<const SM: usize>(machine: &mut StateMachine<'static, PIO1, SM>, instructions: &[u16]) {
    for instruction in instructions {
        // SAFETY: `exec_instr`'s condition is that the machine is in a state
        // an arbitrary instruction cannot crash. Every caller passes a
        // start-up sequence `scoreboard_input` wrote for exactly this state —
        // configured, disabled — and tested against a model of it: the
        // instructions load registers and end in a jump into the program.
        unsafe { machine.exec_instr(*instruction) };
    }
}

/// One button's fold state.
struct ButtonState {
    decoder: EventDecoder,
    tracker: PressTracker,
}

impl ButtonState {
    /// Configure a state machine for the button program, start it in the
    /// lockout of the level the pin was read at, and seed the fold from the
    /// same reading.
    fn start<const SM: usize>(
        machine: &mut StateMachine<'static, PIO1, SM>,
        program: &LoadedProgram<'static, PIO1>,
        pin: &Pin<'static, PIO1>,
        pin_high: bool,
        system_clock_hz: u32,
    ) -> ButtonState {
        let mut config = Config::default();
        config.use_program(program, &[]);
        let divider = system_clock_hz as f64 / button::frequency_hz(TICK_PERIOD_MS) as f64;
        config.clock_divider = divider.to_fixed();
        // Left, because the program shifts 31 bits of its counter in under the
        // level bit. Autopush off: every push in the program is explicit.
        config.shift_in = ShiftConfig {
            auto_fill: false,
            threshold: 32,
            direction: ShiftDirection::Left,
        };
        config.set_jmp_pin(pin);
        machine.set_config(&config);
        machine.set_pin_dirs(Direction::In, &[pin]);

        let lockout = defmt::unwrap!(button::lockout_iterations(TICK_PERIOD_MS, DEBOUNCE_MS).ok());
        let start = button::start(program.origin, pin_high, lockout);
        // The first instruction of the sequence is the `pull` that takes this.
        machine.tx().push(start.tx_word);
        execute(machine, &start.instructions);

        // Read immediately before the machine starts counting: the decoder's
        // clock is the machine's from here on.
        let started_at = Instant::now().as_millis();
        machine.set_enable(true);
        ButtonState {
            decoder: EventDecoder::new(started_at, TICK_PERIOD_MS, ACTIVE_LOW),
            tracker: PressTracker::new(pin_high != ACTIVE_LOW),
        }
    }

    /// Empty one FIFO, fold what came out, and check the hold threshold.
    ///
    /// The threshold check is not optional and cannot move into the decoder:
    /// the PIO emits nothing at all while a button is steadily held, so a long
    /// press has no event to hang off and is found by asking the clock. The
    /// `drained` call is the other half of that bargain — it is how the
    /// decoder knows its clock and this one still agree.
    fn drain<const SM: usize>(
        &mut self,
        machine: &mut StateMachine<'static, PIO1, SM>,
        now_ms: u64,
        mut pressed: impl FnMut(Press),
    ) {
        while let Some(word) = machine.rx().try_pull() {
            let event = self.decoder.decode(word, now_ms);
            if let Some(press) = self.tracker.event(event) {
                pressed(press);
            }
        }
        self.decoder.drained(now_ms);
        if let Some(press) = self.tracker.poll(now_ms) {
            pressed(press);
        }
    }
}

/// Where the knob is, for [`poller::knob_at`]. One for the unit and not the
/// driver's own, because the bench route turns the same knob
/// (`POST /api/diag/knob`), and two counts of one position would each undo the
/// other's.
static KNOB: Mutex<CriticalSectionRawMutex, Cell<Position>> =
    Mutex::new(Cell::new(Position::new()));

/// Forward a turn of the knob, positive clockwise.
pub fn knob_turned(clicks: i32) {
    // An event on screen takes the turn as it takes a press: the clicks that
    // dismissed the clip are spent, and are not also a walk through the games
    // behind it.
    if crate::event::capture_press() {
        crate::debug!("input: the knob dismissed the event");
        return;
    }
    poller::knob_at(KNOB.lock(|knob| {
        let mut position = knob.get();
        let reported = position.turn(clicks);
        knob.set(position);
        reported
    }));
}

/// Forward the knob's push switch.
pub fn knob_pressed(press: Press) {
    // The same rule as a button's press, below.
    if crate::event::capture_press() {
        crate::debug!("input: the knob dismissed the event");
        return;
    }
    crate::debug!(
        "input: knob {} press",
        match press {
            Press::Short => "short",
            Press::Long => "long",
        }
    );
    poller::command(Command::KnobPress(press));
}

/// Forward one of the two buttons' presses.
fn send_press(button: Button, name: &'static str, press: Press) {
    // An event on screen takes the press: it is what the person is looking
    // at, so the press means "dismiss", never a skip or a menu opening
    // behind a clip they cannot see through.
    if crate::event::capture_press() {
        crate::debug!("input: button {} dismissed the event", name);
        return;
    }
    crate::debug!(
        "input: button {} {} press",
        name,
        match press {
            Press::Short => "short",
            Press::Long => "long",
        }
    );
    poller::command(Command::Press(button, press));
}

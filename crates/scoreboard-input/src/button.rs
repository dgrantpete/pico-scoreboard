//! The debounced button: a PIO program, a FIFO word, and two folds over it.
//!
//! The PIO half is [`program`] — fifteen instructions — and the CPU half is
//! [`EventDecoder`], which turns its FIFO words into edges with times, and
//! [`PressTracker`], which folds edges into short and long presses.
//!
//! # The contract: accept at once, then ignore the pin
//!
//! A state machine watches one GPIO and pushes a 32-bit word on every accepted
//! edge.
//!
//! * An edge is accepted on the sample that sees it — **zero added latency**.
//! * The pin is then ignored for the lockout, which is the debounce window,
//!   whatever it does. That is the whole of the debounce: bounce is over
//!   before the program looks again.
//! * After the lockout the pin is compared with the *reported* level. So a tap
//!   shorter than the window is still a press **and** a release, the release
//!   reported when the window ends, and events strictly alternate.
//!
//! What it does not do, and no accept-at-once debounce can: tell a one-sample
//! glitch from a press. A glitch is a press and, a window later, a release.
//!
//! # Why this program replaced the one ported from `button.py`
//!
//! The first program accepted an edge only after the *previous* state had been
//! stable for a window, and it was measured on a cycle-accurate model before
//! it was removed (2026-12-20). Three things were wrong with it. A tap with
//! under 20 ms of steady contact pushed the press and swallowed the release,
//! so the tracker fired a long press 800 ms later for a button nobody was
//! holding. Its decoder's clock fell 16 or 32 cycles behind real time on every
//! accepted edge (0.75 ms on average, 2 ms with three bounces an edge), which
//! shortened the long-press threshold as it went: in a 1,500-press run the
//! first wrong long press was press 474, and from press 527 every press still
//! down at a drain was long at once. And at the 24.8-day counter wrap the same
//! clock lost 2^31 ms in one step, with the same result immediately.
//!
//! # Time comes out of the PIO, not off the clock
//!
//! Every loop of the program is two instructions of eight cycles, and `x` is
//! decremented once per pass, so a counted iteration is always
//! [`CYCLES_PER_ITERATION`] cycles — lockout and watch alike, with no seam
//! between them. A word carries the low 31 bits of `x` at the push: the
//! complement of how many iterations the state that just ended lasted. The
//! path from the last counted iteration, through the push, to the first
//! iteration of the next state is a constant number of cycles for each
//! direction. [`EventDecoder`] adds both, in cycles, so its clock *is* the
//! state machine's; the tests hold it to zero cycles of error over thousands
//! of irregular events. That is what makes an 800 ms hold threshold mean
//! 800 ms of hold rather than 800 ms of "hold, plus however long the poll loop
//! was busy".
//!
//! The one place a clock is unavoidable is the long press, which fires
//! *mid-hold* — the PIO emits nothing while a button is steadily held, so
//! [`PressTracker::poll`] is given the time and compares. That comparison is
//! why the decoder's clock must not drift from the CPU's, and three things
//! could part them. Each is handled, and the decoder is given the time to do
//! it with:
//!
//! * **The counter aliases.** A state longer than 2^31 iterations (12.4 days at
//!   32 kHz) reports its length modulo 2^31. The program wraps silently; the
//!   decoder adds back whole wraps, exactly, because an event cannot be later
//!   than now.
//! * **A blocking push stalls.** With four undrained events in the FIFO the
//!   fifth push waits, and waiting is not counted. The decoder is told when
//!   the FIFO was last seen empty ([`EventDecoder::drained`]): a word read
//!   after that cannot open a state that began before it.
//! * **The seed.** The decoder starts from the CPU clock in milliseconds, so
//!   its whole timeline may sit up to a millisecond early. That is constant.
//!
//! # No start-up code: the driver seeds the registers
//!
//! The program has no `pull` and no entry sequence, which is two instructions
//! it does not spend. Before enabling a machine the driver writes one word to
//! its TX FIFO and executes five instructions through `SMx_INSTR`; [`start`]
//! is both, as data. The last instruction jumps into the lockout loop of the
//! level the CPU sampled, so nothing is pushed at start — and if the pin has
//! moved since the sample, the first event says so one window later.

use pio::{
    InstructionOperands, JmpCondition, MovDestination, MovOperation, MovSource, Program, pio_asm,
};

/// SM cycles per FIFO duration tick.
///
/// A tick is two counted iterations. The unit is kept from `button.py` because
/// [`TICK_PERIOD_MS`] is what the state-machine clock is derived from.
pub const PIO_CYCLES_PER_TICK: u32 = 32;

/// SM cycles per counted loop iteration: two instructions, each one cycle
/// plus `[7]`. The pin is sampled once per iteration. Change the padding and
/// this changes with it.
pub const CYCLES_PER_ITERATION: u32 = 16;

/// What one tick means in real time. `button.py`'s default.
///
/// The state-machine clock is 32 kHz divided by this, so the pin is sampled
/// every half of it. [`lockout_iterations`] accepts 1, 2, 4 and 8: a whole
/// number of cycles per millisecond, and a clock the RP2350's divider can
/// reach from 150 MHz.
pub const TICK_PERIOD_MS: u32 = 1;

/// The debounce window, and what every button uses.
pub const DEBOUNCE_MS: u32 = 20;

/// Hold this long for the league-level action. `main.py`'s `_LONG_PRESS_MS`.
pub const LONG_PRESS_MS: u64 = 800;

/// How often the input loop drains the FIFOs. `main.py`'s `button_input_loop`.
///
/// The RX FIFO holds four events, and an accepted edge is followed by a whole
/// lockout, so events cannot arrive faster than one per [`DEBOUNCE_MS`]: the
/// FIFO cannot fill unless a drain is more than 80 ms late. 50 ms is well
/// inside that and is also the frame period, so a press can never be more than
/// one frame stale. If the FIFO does fill, the push blocks rather than drops,
/// and [`EventDecoder::drained`] is what keeps the clock honest afterwards.
pub const POLL_PERIOD_MS: u32 = 50;

/// Where the driver starts a machine whose pin is high: the HIGH state's
/// lockout loop, as an offset into the program.
pub const HIGH_LOCK: u8 = 4;
/// The same for a pin that is low.
pub const LOW_LOCK: u8 = 11;

/// Cycles from the end of a HIGH state's last counted iteration to the first
/// lockout iteration of the LOW state it gives way to: `in`, `push`, `mov`.
const TRANSIT_TO_LOW: u64 = 3;
/// The same for LOW giving way to HIGH, which has one instruction more to
/// set the level bit.
const TRANSIT_TO_HIGH: u64 = 4;

/// Bit 31 of a FIFO word: the level the pin was accepted at, 1 = HIGH.
///
/// The PIO is polarity-agnostic — it reports the pin, and `active_low` is
/// applied on this side. That split is `button.py`'s and it is why one loaded
/// program serves a pull-up button and a pull-down one without a recompile.
const FIFO_STATE_BIT: u32 = 0x8000_0000;
/// Bits 30..0: the low 31 bits of the iteration counter.
const FIFO_COUNTER_MASK: u32 = 0x7FFF_FFFF;
/// How much time the word's counter field can express before it repeats.
const WRAP_CYCLES: u64 = (1 << 31) * CYCLES_PER_ITERATION as u64;
/// How far a reconstructed time may disagree with the CPU clock before the
/// disagreement is treated as evidence rather than rounding. The seed is
/// rounded down to a millisecond and a drain's clock reading is a little
/// older than the drain; both are well under this.
const SLACK_MS: u64 = 2;

macro_rules! source {
    () => {
        pio_asm!(
            // Entered from `low_watch` with the pin sampled high. The ISR is
            // made all-ones so that the 31 bits shifted in leave bit 31 set.
            "high_accept:",
            "    mov isr, ~null",
            "    in x, 31",
            "    push",
            "    mov x, ~null",
            // Ignore the pin until x has counted down to y.
            "public high_lock:",
            "    jmp x--, hl             [7]",
            "hl:",
            "    jmp x!=y, high_lock     [7]",
            // Count, and stay while the pin is still high.
            "high_watch:",
            "    jmp x--, hw             [7]",
            "hw:",
            "    jmp pin, high_watch     [7]",
            // Fell through: the pin was sampled low. The ISR is zero here —
            // the last push cleared it — so bit 31 of the word stays clear.
            "low_accept:",
            "    in x, 31",
            "    push",
            "    mov x, ~null",
            "public low_lock:",
            "    jmp x--, ll             [7]",
            "ll:",
            "    jmp x!=y, low_lock      [7]",
            // The same two instructions as `high_watch`, in the same order, so
            // the beat does not shift on the way in. Here it is the wrap that
            // closes the loop and the jump that leaves it.
            ".wrap_target",
            "low_watch:",
            "    jmp x--, lw             [7]",
            "lw:",
            "    jmp pin, high_accept    [7]",
            ".wrap",
        )
    };
}

/// The button program, assembled. 15 instructions, no fixed origin.
///
/// `in_shiftdir` must be LEFT and autopush off; `jmp_pin` is the button's
/// GPIO. `y` holds the lockout threshold for the life of the machine and `x`
/// counts down from all-ones in every state.
///
/// **Every `jmp x--` targets the instruction that would run next anyway**, so
/// each is a decrement and nothing else: `x` passing through zero changes
/// nothing, and the counter is free to wrap. The same shape is why both paths
/// through every loop cost the same sixteen cycles without a padding `nop`.
pub fn program() -> Program<32> {
    source!().program
}

/// The state-machine clock for a given tick period, derived from the
/// loop-cycles-per-tick contract.
///
/// 32 kHz at the 1 ms default. At 150 MHz the divider lands on 4687.5 —
/// exactly representable in the hardware's 16.8 fixed point, so a tick is a
/// tick and not a tick and a bit.
pub const fn frequency_hz(tick_period_ms: u32) -> u32 {
    1_000 * PIO_CYCLES_PER_TICK / tick_period_ms
}

/// The lockout, in loop iterations, for a debounce window.
///
/// Iterations, not ticks: there are two per tick, so the millisecond figure
/// doubles. The floor of one is load-bearing rather than defensive: with a
/// lockout of zero the loop's exit test could not be met for 2^32 iterations,
/// because `x` is decremented before it is first compared with `y`.
pub const fn lockout_iterations(tick_period_ms: u32, debounce_ms: u32) -> Result<u32, ConfigError> {
    if !matches!(tick_period_ms, 1 | 2 | 4 | 8) {
        return Err(ConfigError::TickPeriod);
    }
    let cycles = debounce_ms as u64 * PIO_CYCLES_PER_TICK as u64 / tick_period_ms as u64;
    let iterations = cycles / CYCLES_PER_ITERATION as u64;
    if iterations < 1 || iterations >= (1 << 30) {
        return Err(ConfigError::Debounce);
    }
    Ok(iterations as u32)
}

/// A button configuration that cannot be run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// `tick_period_ms` is not 1, 2, 4 or 8.
    TickPeriod,
    /// `debounce_ms` below one loop iteration, or absurdly long.
    Debounce,
}

/// Everything the driver does to a configured, not yet enabled state machine
/// before it enables it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    /// Written to the machine's TX FIFO first: the lockout threshold, which is
    /// the value `x` has after counting the lockout down from all-ones.
    pub tx_word: u32,
    /// Then executed through `SMx_INSTR`, in order: `pull`, `mov y, osr`
    /// (the threshold), `mov x, ~null` (as every accept leaves it),
    /// `mov isr, null` (the first LOW word is built on a zero ISR), and a jump
    /// into the lockout loop of the sampled level. None of them can stall once
    /// the TX FIFO holds the word.
    pub instructions: [u16; 5],
}

/// The start-up sequence for a machine whose program was loaded at `origin`
/// and whose pin the CPU has just read as `pin_high`.
pub const fn start(origin: u8, pin_high: bool, lockout_iterations: u32) -> Start {
    let entry = if pin_high { HIGH_LOCK } else { LOW_LOCK };
    Start {
        tx_word: !lockout_iterations,
        instructions: [
            InstructionOperands::PULL {
                if_empty: false,
                block: true,
            }
            .encode(),
            InstructionOperands::MOV {
                destination: MovDestination::Y,
                op: MovOperation::None,
                source: MovSource::OSR,
            }
            .encode(),
            InstructionOperands::MOV {
                destination: MovDestination::X,
                op: MovOperation::Invert,
                source: MovSource::NULL,
            }
            .encode(),
            InstructionOperands::MOV {
                destination: MovDestination::ISR,
                op: MovOperation::None,
                source: MovSource::NULL,
            }
            .encode(),
            InstructionOperands::JMP {
                condition: JmpCondition::Always,
                address: (origin + entry) % 32,
            }
            .encode(),
        ],
    }
}

/// One debounced edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonEvent {
    /// The debounced state *after* this edge, with `active_low` applied.
    pub pressed: bool,
    /// Milliseconds since boot at which that state began, reconstructed from
    /// the PIO counter. See the module docs.
    pub at_ms: u64,
}

/// The CPU half of the button: turns FIFO words into [`ButtonEvent`]s.
///
/// Holds the timestamp anchor and what it needs to keep that anchor honest,
/// and nothing else. The FIFO itself belongs to the firmware, because it is
/// hardware.
#[derive(Debug, Clone)]
pub struct EventDecoder {
    cycles_per_ms: u64,
    active_low: bool,
    /// When the state now being timed began its lockout, in state-machine
    /// cycles on the CPU clock's timeline.
    anchor: u64,
    /// The last time the RX FIFO was seen empty.
    floor_ms: u64,
    last_ms: u64,
}

impl EventDecoder {
    /// Seed the decoder. `now_ms` is the CPU clock read immediately before the
    /// state machine is enabled; `tick_period_ms` is one [`lockout_iterations`]
    /// accepted.
    pub const fn new(now_ms: u64, tick_period_ms: u32, active_low: bool) -> EventDecoder {
        let cycles_per_ms = (PIO_CYCLES_PER_TICK / tick_period_ms) as u64;
        EventDecoder {
            cycles_per_ms,
            active_low,
            anchor: now_ms * cycles_per_ms,
            floor_ms: now_ms,
            last_ms: now_ms,
        }
    }

    /// Decode one FIFO word, read at `now_ms`.
    ///
    /// The event's `at_ms` is when the state it opens began its lockout: at
    /// most twelve cycles after the sample that saw the edge. It is never
    /// later than `now_ms` and never earlier than the previous event.
    pub fn decode(&mut self, word: u32, now_ms: u64) -> ButtonEvent {
        let pin_high = word & FIFO_STATE_BIT != 0;
        let iterations = (!word & FIFO_COUNTER_MASK) as u64;
        let transit = if pin_high {
            TRANSIT_TO_HIGH
        } else {
            TRANSIT_TO_LOW
        };
        // The last cycle of the millisecond the caller's clock reading names.
        let limit = (now_ms + 1) * self.cycles_per_ms - 1;

        let mut start = self.anchor + iterations * CYCLES_PER_ITERATION as u64 + transit;
        // The counter field repeats every `WRAP_CYCLES`. The true start is the
        // latest candidate that is not in the future.
        if start <= limit {
            start += (limit - start) / WRAP_CYCLES * WRAP_CYCLES;
        }
        if start / self.cycles_per_ms + SLACK_MS < self.floor_ms {
            // The word was pushed after the FIFO was last seen empty, so the
            // state it opens cannot have begun before that. It claims to: the
            // machine was stalled in a push, and resumed as the FIFO drained.
            start = self.floor_ms * self.cycles_per_ms;
        } else if start / self.cycles_per_ms > now_ms + SLACK_MS {
            start = limit;
        }
        self.anchor = start;

        let at_ms = (start / self.cycles_per_ms).min(now_ms).max(self.last_ms);
        self.last_ms = at_ms;
        ButtonEvent {
            pressed: pin_high != self.active_low,
            at_ms,
        }
    }

    /// The RX FIFO was read until empty; `now_ms` is the clock reading the
    /// drain's `decode` calls were given. Call it after every drain, including
    /// the ones that found nothing.
    pub fn drained(&mut self, now_ms: u64) {
        if now_ms > self.floor_ms {
            self.floor_ms = now_ms;
        }
    }

    /// The decoder's clock: the cycle at which the current state began its
    /// lockout. For tests that compare it with a simulated machine.
    pub const fn anchor_cycles(&self) -> u64 {
        self.anchor
    }
}

/// What a fold over one button's edges produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Fired on the **release** edge, and only if the hold stayed under
    /// [`LONG_PRESS_MS`].
    Short,
    /// Fired **mid-hold**, the moment the threshold passes.
    Long,
}

/// `main.py`'s `_PressTracker`: one button's edge stream, folded.
///
/// The two halves fire at different moments on purpose. A long press fires
/// while the button is still down, because immediate feedback is what tells the
/// user the hold registered; the short press therefore has to move to the
/// release edge so that a long hold cannot fire both. Consuming the long press
/// clears the timestamp, which is the mechanism: with nothing recorded, the
/// release has no press to complete.
#[derive(Debug, Clone, Copy)]
pub struct PressTracker {
    /// The last debounced state, which is what an edge is measured against.
    pressed: bool,
    /// When the current press began; `None` means released *or already
    /// consumed by a long press*. The two are deliberately the same state.
    press_ms: Option<u64>,
}

impl PressTracker {
    pub const fn new(initial_pressed: bool) -> PressTracker {
        PressTracker {
            pressed: initial_pressed,
            press_ms: None,
        }
    }

    /// Fold one edge in. Returns [`Press::Short`] on a release that completes a
    /// short press.
    pub fn event(&mut self, event: ButtonEvent) -> Option<Press> {
        let press = match (event.pressed, self.pressed) {
            (true, false) => {
                self.press_ms = Some(event.at_ms);
                None
            }
            (false, true) => {
                // `None` here is a press whose long action already fired.
                let short = self.press_ms.map(|_| Press::Short);
                self.press_ms = None;
                short
            }
            // A pressed event while already tracking "pressed" means the
            // *tracked* state was wrong, never that the button repeated
            // itself: the PIO alternates states by construction, so the only
            // source is a seed that disagrees with the level the machine was
            // started on. The driver takes both from one pin read, so this
            // should not happen at all — but starting the press here is what
            // makes the seed non-load-bearing, and dropping it was once a
            // fielded bug (the first press after every reboot did nothing).
            (true, true) => {
                self.press_ms = Some(event.at_ms);
                None
            }
            // The same wrong-seed signature in the other direction: a release
            // for a press that predates tracking. Nothing to complete, and
            // nothing worth healing — the state corrects below either way.
            (false, false) => None,
        };
        self.pressed = event.pressed;
        press
    }

    /// Check the hold threshold. Call every poll — the PIO emits nothing while
    /// a button is steadily held, so this is the only thing that can notice.
    pub fn poll(&mut self, now_ms: u64) -> Option<Press> {
        let started = self.press_ms?;
        if !self.pressed || now_ms.saturating_sub(started) < LONG_PRESS_MS {
            return None;
        }
        // Consumed: the release will not also fire short.
        self.press_ms = None;
        Some(Press::Long)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::pio_model::{Block, Fetch, Machine, Pins, Pushed, Rng};

    /// Cycles per iteration, for writing waveforms.
    const IT: u64 = CYCLES_PER_ITERATION as u64;
    /// Cycles per millisecond at the shipping 32 kHz.
    const MS: u64 = (PIO_CYCLES_PER_TICK / TICK_PERIOD_MS) as u64;
    const POLL: u64 = POLL_PERIOD_MS as u64 * MS;
    /// The 20 ms window, in iterations.
    const WINDOW: u64 = 40;

    const PINS: Pins = Pins {
        in_base: 3,
        jmp_pin: 22,
    };

    fn window() -> u32 {
        let iterations =
            lockout_iterations(TICK_PERIOD_MS, DEBOUNCE_MS).expect("the shipping window");
        assert_eq!(iterations as u64, WINDOW);
        iterations
    }

    /// One decoded event, with what the simulation knows about it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Record {
        event: ButtonEvent,
        /// The cycle the state really began its lockout.
        start: u64,
        /// The decoder's idea of the same.
        anchor: u64,
    }

    /// A machine, the driver's start-up, and the app's drain loop.
    struct Rig {
        machine: Machine,
        origin: u8,
        decoder: EventDecoder,
        tracker: PressTracker,
        /// Whether the CPU is draining the FIFO. Off simulates a starved task.
        polling: bool,
        next_poll: u64,
        /// Real time is `machine.cycle() + skipped`: see [`Rig::skip`].
        skipped: u64,
        /// For every word still in the FIFO, the real cycle its state began.
        starts: heapless::Deque<u64, 8>,
        /// The pin level at the latest `jmp pin`.
        sampled: bool,
        /// Decoded events, oldest first. Cleared by the test as it goes.
        log: heapless::Vec<Record, 32>,
        events: u64,
        presses: heapless::Vec<(u64, Press), 8>,
        /// Worst disagreement between decoder and machine, in cycles.
        worst_error: u64,
    }

    impl Rig {
        /// Buttons are active low. `window` is the lockout in iterations.
        fn at_origin(origin: u8, pin_high: bool, window: u32) -> Rig {
            let mut block = Block::new();
            let loaded = block.load_at(&program(), origin).expect("an empty block");
            let mut machine = Machine::new(&block, &loaded, PINS);
            // Nothing may depend on what the registers held before start-up.
            machine.scramble(0x5EED_BEEF);
            machine.set_gpio(PINS.jmp_pin, pin_high);
            let start = start(origin, pin_high, window);
            machine.tx_push(start.tx_word);
            machine.force_all(&start.instructions);
            Rig {
                machine,
                origin,
                decoder: EventDecoder::new(0, TICK_PERIOD_MS, true),
                tracker: PressTracker::new(!pin_high),
                polling: true,
                next_poll: POLL,
                skipped: 0,
                starts: heapless::Deque::new(),
                sampled: pin_high,
                log: heapless::Vec::new(),
                events: 0,
                presses: heapless::Vec::new(),
                worst_error: 0,
            }
        }

        fn new(pin_high: bool) -> Rig {
            Rig::at_origin(0, pin_high, window())
        }

        fn now(&self) -> u64 {
            self.machine.cycle() + self.skipped
        }

        fn set(&mut self, high: bool) {
            self.machine.set_gpio(PINS.jmp_pin, high);
        }

        /// The app's drain: decode what arrived, fold it, say the FIFO is
        /// empty, then ask the tracker about the hold threshold.
        fn poll(&mut self) {
            let now_ms = self.now() / MS;
            while let Some(word) = self.machine.rx_pull() {
                let start = self.starts.pop_front().expect("a start per word");
                let event = self.decoder.decode(word, now_ms);
                let anchor = self.decoder.anchor_cycles();
                self.worst_error = self.worst_error.max(anchor.abs_diff(start));
                self.events += 1;
                let _ = self.log.push(Record {
                    event,
                    start,
                    anchor,
                });
                if let Some(press) = self.tracker.event(event) {
                    self.presses.push((now_ms, press)).expect("room");
                }
            }
            self.decoder.drained(now_ms);
            if let Some(press) = self.tracker.poll(now_ms) {
                self.presses.push((now_ms, press)).expect("room");
            }
        }

        /// Run to real time `until`, polling every 50 ms if polling is on.
        fn run_to(&mut self, until: u64) {
            while self.now() < until {
                assert!(
                    !self.polling || self.next_poll > self.now(),
                    "the poll schedule fell behind the clock"
                );
                let stop = if self.polling {
                    until.min(self.next_poll)
                } else {
                    until
                };
                let level = self.machine.gpio(PINS.jmp_pin);
                let skipped = self.skipped;
                let origin = self.origin;
                let starts = &mut self.starts;
                let sampled = &mut self.sampled;
                self.machine.run_until(stop - skipped, |tick| {
                    if let Some(Fetch::Memory(address)) = tick.fetch {
                        // `hw` and `lw`: the two instructions that look at
                        // the pin.
                        let offset = (address + 32 - origin) % 32;
                        if offset == 7 || offset == 14 {
                            *sampled = level;
                        }
                    }
                    if let Pushed::Accepted(word) = tick.pushed {
                        assert_eq!(
                            word & FIFO_STATE_BIT != 0,
                            *sampled,
                            "the word's level is the level the pin was sampled at"
                        );
                        // push, `mov x, ~null`, then the first lockout pass.
                        starts
                            .push_back(tick.cycle + skipped + 2)
                            .expect("the FIFO is four deep");
                    }
                });
                if self.polling && self.now() == self.next_poll {
                    self.poll();
                    self.next_poll += POLL;
                }
            }
        }

        fn run_for(&mut self, cycles: u64) {
            let until = self.now() + cycles;
            self.run_to(until);
        }

        /// Hold each level for the given number of cycles, in turn.
        fn drive(&mut self, segments: &[(bool, u64)]) {
            for (high, cycles) in segments {
                self.set(*high);
                self.run_for(*cycles);
            }
        }

        /// Fast-forward `iterations` passes of a watch loop: `x` is what it
        /// would be, and real time moves on by the same amount. Exact, because
        /// a watch pass with the pin steady changes nothing but `x`. The CPU
        /// kept polling an empty FIFO throughout.
        fn skip(&mut self, iterations: u64) {
            assert_eq!(self.machine.rx_level(), 0);
            let x = self.machine.x();
            self.machine.poke_x(x.wrapping_sub(iterations as u32));
            self.skipped += iterations * IT;
            let polls = self.now() / POLL;
            self.decoder.drained(polls * POLL / MS);
            self.next_poll = (polls + 1) * POLL;
        }
    }

    #[test]
    fn fifteen_instructions_and_the_entry_points_are_the_two_lockout_loops() {
        let assembled = source!();
        assert_eq!(
            assembled.program.code.len(),
            15,
            "the instruction count is a documented fact: the encoder's ten \
             share PIO1's 32-word memory with these"
        );
        assert_eq!(assembled.public_defines.high_lock, HIGH_LOCK as i32);
        assert_eq!(assembled.public_defines.low_lock, LOW_LOCK as i32);
        assert_eq!(assembled.program.origin, None, "loads anywhere");
        assert_eq!(
            (assembled.program.wrap.target, assembled.program.wrap.source),
            (13, 14)
        );
    }

    #[test]
    fn the_clock_matches_button_pys_derivation() {
        assert_eq!(frequency_hz(1), 32_000);
        assert_eq!(frequency_hz(2), 16_000);
    }

    #[test]
    fn the_lockout_is_iterations_not_ticks() {
        assert_eq!(lockout_iterations(1, 20), Ok(40));
        assert_eq!(lockout_iterations(2, 20), Ok(20));
        assert_eq!(start(0, true, 40).tx_word, 0xFFFF_FFFF - 40);
    }

    #[test]
    fn a_window_below_one_iteration_or_an_odd_tick_period_is_rejected() {
        assert_eq!(lockout_iterations(1, 0), Err(ConfigError::Debounce));
        assert_eq!(lockout_iterations(8, 3), Err(ConfigError::Debounce));
        assert_eq!(lockout_iterations(0, 20), Err(ConfigError::TickPeriod));
        // 3 ms is not a whole number of cycles per millisecond, and 16 ms is a
        // 2 kHz clock, below what the divider reaches from 150 MHz.
        assert_eq!(lockout_iterations(3, 20), Err(ConfigError::TickPeriod));
        assert_eq!(lockout_iterations(16, 20), Err(ConfigError::TickPeriod));
    }

    #[test]
    fn the_start_up_jumps_into_the_lockout_of_the_sampled_level() {
        for (origin, pin_high, address) in [(0, true, 4), (0, false, 11), (25, false, 4)] {
            let last = start(origin, pin_high, 40).instructions[4];
            assert!(matches!(
                InstructionOperands::decode(last),
                Some(InstructionOperands::JMP {
                    condition: JmpCondition::Always,
                    address: jumped,
                }) if jumped == address
            ));
        }
    }

    /// pio_sim.py scenario 1, on this program: a clean press and release, each
    /// with bounce shorter than the window at both edges, is one press and one
    /// release — and each is accepted on the first sample that sees it.
    #[test]
    fn bounce_at_both_edges_is_exactly_one_press_and_one_release() {
        let mut rig = Rig::new(true);
        rig.run_for(300 * IT + 5);
        let pressed_at = rig.now();
        rig.drive(&[
            (false, IT),
            (true, IT),
            (false, 2 * IT),
            (true, IT),
            (false, 200 * IT + 9),
        ]);
        let released_at = rig.now();
        rig.drive(&[(true, IT), (false, IT), (true, 2 * IT), (false, IT)]);
        rig.set(true);
        rig.run_for(400 * IT);

        assert_eq!(rig.log.len(), 2, "{:?}", rig.log);
        let (press, release) = (rig.log[0], rig.log[1]);
        assert!(press.event.pressed);
        assert!(!release.event.pressed);

        // Zero added latency: at most one iteration until the pin is sampled,
        // then the constant path from that sample into the lockout.
        let press_latency = press.start - pressed_at;
        let release_latency = release.start - released_at;
        assert!(
            (TRANSIT_TO_LOW + 8..TRANSIT_TO_LOW + 8 + IT).contains(&press_latency),
            "{press_latency}"
        );
        assert!(
            (TRANSIT_TO_HIGH + 8..TRANSIT_TO_HIGH + 8 + IT).contains(&release_latency),
            "{release_latency}"
        );
        assert_eq!(press.event.at_ms, press.start / MS);
        assert_eq!(release.event.at_ms, release.start / MS);
        assert_eq!(rig.presses.len(), 1);
        assert_eq!(rig.presses[0].1, Press::Short);
        assert_eq!(rig.worst_error, 0);
    }

    /// pio_sim.py scenario 5 was the old program's trade-off: a press shorter
    /// than the window lost its release. Here every tap, however short, is a
    /// press and a release, and never a long press.
    #[test]
    fn a_tap_of_any_length_is_a_press_and_then_a_release() {
        for tap in 1..=60u64 {
            let mut rig = Rig::new(true);
            rig.run_for(1000 * IT);
            rig.drive(&[(false, tap * IT)]);
            rig.set(true);
            rig.run_for((LONG_PRESS_MS + 400) * MS);

            assert_eq!(rig.log.len(), 2, "tap {tap}: {:?}", rig.log);
            let (press, release) = (rig.log[0], rig.log[1]);
            assert!(press.event.pressed && !release.event.pressed, "tap {tap}");
            let held = release.start - press.start;
            if tap <= WINDOW {
                // Released inside the lockout: reported by the first watch
                // pass after it.
                assert_eq!(held, (WINDOW + 1) * IT + TRANSIT_TO_HIGH, "tap {tap}");
            } else {
                assert!(
                    held >= tap * IT - IT && held <= tap * IT + IT,
                    "tap {tap}: held {held}"
                );
            }
            assert_eq!(rig.presses.len(), 1, "tap {tap}: {:?}", rig.presses);
            assert_eq!(rig.presses[0].1, Press::Short, "tap {tap}");
            assert_eq!(rig.worst_error, 0);
        }
    }

    /// Even a tap that a single sample catches — which is also what a glitch
    /// looks like, and the price of accepting at once.
    #[test]
    fn a_one_sample_glitch_is_a_press_and_a_release_one_window_later() {
        let mut rig = Rig::new(true);
        rig.run_for(500 * IT + 8);
        // `hw` samples on cycle 8 of each 16: this low is one cycle long.
        rig.drive(&[(false, 1)]);
        rig.set(true);
        rig.run_for(400 * IT);
        assert_eq!(rig.log.len(), 2, "{:?}", rig.log);
        assert_eq!(
            rig.log[1].start - rig.log[0].start,
            (WINDOW + 1) * IT + TRANSIT_TO_HIGH
        );
        // Pressed at 250 ms; the 300 ms drain finds both events.
        assert_eq!(rig.log[0].event.at_ms, 250);
        assert_eq!(rig.presses.as_slice(), &[(300, Press::Short)]);
    }

    /// pio_sim.py scenario 2, "THE MONEY TEST": `x` must be decremented on a
    /// perfectly even 16-cycle beat, in both states and in both the lockout
    /// and the watch loop of each, with no seam between them. The only gaps
    /// that are not 16 are the two accepts, and each is 16 plus the transit
    /// constant the decoder adds for it.
    #[test]
    fn x_is_decremented_every_sixteen_cycles_in_all_four_loops() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Loop {
            HighLock,
            HighWatch,
            LowLock,
            LowWatch,
        }
        let which = |address: u8| match address {
            4 => Loop::HighLock,
            6 => Loop::HighWatch,
            11 => Loop::LowLock,
            13 => Loop::LowWatch,
            other => panic!("x decremented at address {other}"),
        };

        let mut machine = Machine::alone(&program(), PINS);
        machine.set_gpio(PINS.jmp_pin, true);
        let start = start(0, true, window());
        machine.tx_push(start.tx_word);
        machine.force_all(&start.instructions);

        // Every (from, to, gap) seen between consecutive decrements.
        let mut seen: heapless::Vec<(Loop, Loop, u64), 16> = heapless::Vec::new();
        let mut previous: Option<(Loop, u64)> = None;
        let mut decrements = 0u32;
        let mut until = 0;
        for (high, cycles) in [
            (true, 100 * IT),
            (false, 100 * IT + 5),
            (true, 100 * IT + 3),
            // A release inside the lockout.
            (false, 7 * IT),
            (true, 100 * IT),
        ] {
            machine.set_gpio(PINS.jmp_pin, high);
            until += cycles;
            machine.run_until(until, |tick| {
                if !tick.x_decremented {
                    return;
                }
                let Some(Fetch::Memory(address)) = tick.fetch else {
                    panic!("x decremented from the latch");
                };
                let now = (which(address), tick.cycle);
                decrements += 1;
                if let Some((from, at)) = previous {
                    let entry = (from, now.0, now.1 - at);
                    if !seen.contains(&entry) {
                        seen.push(entry).expect("room");
                    }
                }
                previous = Some(now);
            });
            while machine.rx_pull().is_some() {}
        }
        seen.sort_unstable();
        assert!(decrements > 400);
        assert_eq!(
            seen.as_slice(),
            &[
                (Loop::HighLock, Loop::HighLock, 16),
                (Loop::HighLock, Loop::HighWatch, 16),
                (Loop::HighWatch, Loop::HighWatch, 16),
                (Loop::HighWatch, Loop::LowLock, 16 + TRANSIT_TO_LOW),
                (Loop::LowLock, Loop::LowLock, 16),
                (Loop::LowLock, Loop::LowWatch, 16),
                (Loop::LowWatch, Loop::HighLock, 16 + TRANSIT_TO_HIGH),
                (Loop::LowWatch, Loop::LowWatch, 16),
            ]
        );
    }

    /// pio_sim.py scenario 3: starting on the level the CPU sampled pushes
    /// nothing, which is what lets the CPU seed its fold from a plain pin read.
    #[test]
    fn starting_on_the_level_the_cpu_sampled_pushes_nothing() {
        for pin_high in [true, false] {
            let mut rig = Rig::new(pin_high);
            rig.run_for(2000 * IT);
            assert_eq!(rig.events, 0, "pin_high {pin_high}");
            assert_eq!(rig.machine.rx_level(), 0);
            assert!(rig.presses.is_empty());
        }
    }

    /// If the pin moved between the CPU's read and the machine's start, the
    /// first event reports the real level, one window in.
    #[test]
    fn starting_on_the_wrong_level_is_corrected_by_one_truthful_event() {
        for sampled_high in [true, false] {
            let mut rig = Rig::new(sampled_high);
            rig.set(!sampled_high);
            rig.run_for(2000 * IT);
            assert_eq!(rig.log.len(), 1, "sampled_high {sampled_high}");
            assert_eq!(rig.log[0].event.pressed, sampled_high);
            let transit = if sampled_high {
                TRANSIT_TO_LOW
            } else {
                TRANSIT_TO_HIGH
            };
            assert_eq!(rig.log[0].start, (WINDOW + 1) * IT + transit);
            assert_eq!(rig.worst_error, 0);
        }
    }

    /// pio_sim.py scenario 6, and the claim the old decoder could not make:
    /// an irregular pin — long holds, taps inside the window, chatter — for
    /// more than 2,500 events, drained on the app's 50 ms beat. After every
    /// single event the decoder's clock equals the cycle the machine really
    /// entered its lockout: zero cycles of error, not zero on average.
    #[test]
    fn the_decoder_clock_is_the_machines_exactly_over_2500_irregular_events() {
        let mut rng = Rng::new(0xB077_0FF5);
        let mut rig = Rig::new(true);
        let mut level = true;
        let mut pressed = false;
        let mut checked = 0u64;
        while checked < 2500 {
            level = !level;
            let cycles = match rng.range(0, 9) {
                // Chatter: under three iterations.
                0..=2 => rng.range(1, 3 * IT),
                // Inside the window.
                3..=4 => rng.range(3 * IT, WINDOW * IT),
                // A hold or a rest: 20 ms to 200 ms, any phase.
                _ => rng.range(WINDOW * IT, 400 * IT),
            };
            rig.drive(&[(level, cycles)]);
            for record in rig.log.iter() {
                assert_eq!(record.anchor, record.start, "event {checked}");
                assert_eq!(record.event.at_ms, record.start / MS, "event {checked}");
                assert_ne!(record.event.pressed, pressed, "events alternate");
                pressed = record.event.pressed;
                checked += 1;
            }
            rig.log.clear();
            rig.presses.clear();
        }
        assert_eq!(rig.worst_error, 0);
        assert!(!rig.machine.rx_stall, "the FIFO never filled");
    }

    /// pio_sim.py scenario 4 was the counter wrap, which the old program
    /// answered with a marker word. This one wraps silently: `x` reaching zero
    /// in a watch loop pushes nothing, the beat does not move, and the next
    /// edge is still accepted — by a word whose counter field has simply
    /// wrapped with it, and which the decoder still times exactly.
    #[test]
    fn x_wrapping_in_either_watch_loop_pushes_nothing_and_derails_nothing() {
        for pin_high in [true, false] {
            let mut rig = Rig::new(pin_high);
            rig.run_for(100 * IT);
            let before = rig.machine.x();
            assert_eq!(before, 0xFFFF_FFFF - 100);
            // 2^32 - 100 - 3 iterations pass; three more reach zero.
            rig.skip((before - 3) as u64);
            assert_eq!(rig.machine.x(), 3);
            rig.run_for(10 * IT);
            assert_eq!(
                rig.machine.x(),
                3u32.wrapping_sub(10),
                "ten passes, through zero"
            );
            assert_eq!(rig.events, 0);
            assert!(!rig.machine.rx_stall);

            rig.drive(&[(!pin_high, 100 * IT)]);
            assert_eq!(rig.log.len(), 1);
            let record = rig.log[0];
            assert_eq!(record.event.pressed, pin_high);
            // 2^32 + 7 iterations and more: the field aliased twice over, and
            // the decoder still has the cycle exactly.
            assert_eq!(record.anchor, record.start);
            assert!(record.start > (1 << 32) * IT);
            assert_eq!(rig.worst_error, 0);
        }
    }

    /// `x` cannot reach zero in a lockout loop in normal running — every entry
    /// follows `mov x, ~null` — so it is put there. The lockout wraps `x` to
    /// all-ones and then counts its full window: longer, never stuck, nothing
    /// pushed.
    #[test]
    fn x_wrapping_in_either_lockout_loop_pushes_nothing_and_derails_nothing() {
        for pin_high in [true, false] {
            let mut rig = Rig::new(pin_high);
            rig.run_for(10 * IT + 4);
            let lock = if pin_high { HIGH_LOCK } else { LOW_LOCK };
            assert_eq!(
                rig.machine.pc(),
                lock + 1,
                "between the lockout's two jumps"
            );
            rig.machine.poke_x(2);
            // 2, 1, 0, then all-ones and the whole window again.
            rig.run_for((3 + WINDOW) * IT);
            assert_eq!(rig.machine.x(), start(0, pin_high, window()).tx_word);
            assert_eq!(rig.events, 0);
            // And the machine is in its watch loop, taking edges.
            rig.drive(&[(!pin_high, 100 * IT)]);
            assert_eq!(rig.log.len(), 1);
            assert_eq!(rig.log[0].event.pressed, pin_high);
        }
    }

    /// A starved CPU: five edges and no drain. The fifth push blocks, the pin
    /// is not watched while it does, and nothing is lost or reordered. When
    /// the drain comes, the machine resumes on the next cycle and the decoder
    /// puts the state it resumed into at the drain — which is where it was.
    #[test]
    fn a_blocking_push_on_a_full_fifo_stalls_and_resumes() {
        let mut rig = Rig::new(true);
        rig.run_for(POLL);
        rig.polling = false;
        let hold = 60 * IT;
        // Four accepted edges fill the FIFO; the fifth stalls.
        rig.drive(&[
            (false, hold),
            (true, hold),
            (false, hold),
            (true, hold),
            (false, hold),
        ]);
        assert_eq!(rig.machine.rx_level(), 4);
        assert!(rig.machine.rx_stall);
        assert_eq!(rig.machine.pc(), 9, "stalled in low_accept's push");

        // Starved for a further 300 ms, during which the button is released
        // and pressed again. The machine sees none of it.
        rig.drive(&[(true, 150 * MS), (false, 150 * MS)]);
        assert_eq!(rig.machine.pc(), 9);
        assert_eq!(rig.starts.len(), 4);

        // The task runs again, on its 50 ms grid.
        let resumed = (rig.now() / POLL + 1) * POLL;
        rig.run_to(resumed);
        rig.poll();
        assert_eq!(rig.log.len(), 4);
        for (index, record) in rig.log.iter().enumerate() {
            assert_eq!(record.anchor, record.start, "event {index}");
            assert_eq!(record.event.pressed, index % 2 == 0);
        }
        rig.polling = true;
        rig.next_poll = resumed + POLL;
        rig.log.clear();

        // One cycle later the stalled push completes; the drain after that
        // reads it.
        rig.run_for(POLL);
        assert_eq!(rig.log.len(), 1);
        let fifth = rig.log[0];
        assert!(fifth.event.pressed);
        assert_eq!(fifth.start, resumed + 2);
        assert_eq!(fifth.anchor, resumed, "pinned to the drain: 2 cycles early");
        assert_eq!(fifth.event.at_ms, resumed / MS);

        // From there the clock is the machine's again, to those two cycles.
        rig.drive(&[(true, 100 * IT), (false, 100 * IT), (true, 100 * IT)]);
        rig.run_for(POLL);
        assert_eq!(rig.log.len(), 4);
        for record in rig.log.iter() {
            assert_eq!(record.start - record.anchor, 2);
        }
    }

    /// Without `drained`, the same starvation leaves the decoder behind by the
    /// length of the stall for good. This is the lag the floor removes.
    #[test]
    fn without_the_drained_call_a_stall_would_leave_the_clock_behind_for_good() {
        let mut machine = Machine::alone(&program(), PINS);
        machine.set_gpio(PINS.jmp_pin, true);
        let start = start(0, true, window());
        machine.tx_push(start.tx_word);
        machine.force_all(&start.instructions);
        let mut decoder = EventDecoder::new(0, TICK_PERIOD_MS, true);

        let mut level = true;
        let mut until = 0;
        // Five edges 30 ms apart, then starved for 300 ms more.
        for cycles in [30 * MS, 30 * MS, 30 * MS, 30 * MS, 30 * MS, 330 * MS] {
            until += cycles;
            machine.run_until(until, |_| {});
            level = !level;
            machine.set_gpio(PINS.jmp_pin, level);
        }
        let mut last_start = 0;
        let drain = |machine: &mut Machine, decoder: &mut EventDecoder| {
            let now_ms = machine.cycle() / MS;
            while let Some(word) = machine.rx_pull() {
                decoder.decode(word, now_ms);
            }
        };
        drain(&mut machine, &mut decoder);
        until += POLL;
        machine.run_until(until, |tick| {
            if let Pushed::Accepted(_) = tick.pushed {
                last_start = tick.cycle + 2;
            }
        });
        drain(&mut machine, &mut decoder);
        let behind = last_start - decoder.anchor_cycles();
        // The fifth edge came at 150 ms and the drain at 480 ms.
        assert_eq!(behind / MS, 329, "the stall, uncounted");
    }

    /// The idle that defeated the old decoder, and then some: one unbroken
    /// state for 2^31 iterations and for seven times that. The word's counter
    /// field has wrapped; the decoded time is still exact, and the tracker
    /// still sees an ordinary press.
    #[test]
    fn an_idle_longer_than_the_counter_is_still_timed_exactly() {
        for wraps in [1u64, 2, 7] {
            let mut rig = Rig::new(true);
            rig.run_for(100 * IT);
            rig.skip(wraps * (1 << 31) + 12_345);
            rig.drive(&[(false, 100 * MS)]);
            rig.set(true);
            rig.run_for(400 * MS);

            assert_eq!(rig.log.len(), 2, "wraps {wraps}");
            for record in rig.log.iter() {
                assert_eq!(record.anchor, record.start, "wraps {wraps}");
                assert_eq!(record.event.at_ms, record.start / MS);
            }
            assert!(rig.log[0].start > wraps * WRAP_CYCLES);
            assert_eq!(rig.presses.len(), 1);
            assert_eq!(rig.presses[0].1, Press::Short, "wraps {wraps}");
        }
    }

    /// Why the decoder is given the time. Bounding an event by "not later than
    /// now, not earlier than the previous event" does not survive that idle:
    /// adding the word's duration to the anchor leaves it one whole wrap
    /// behind, which is inside both bounds, and the tracker would call the
    /// next press long at once — the old decoder's third defect over again.
    #[test]
    fn a_now_and_previous_event_clamp_alone_would_not_survive_that_idle() {
        let mut rig = Rig::new(true);
        rig.run_for(100 * IT);
        let previous_event = 0u64;
        rig.skip((1 << 31) + 12_345);
        rig.polling = false;
        rig.drive(&[(false, 20 * MS)]);
        let word = rig.machine.rx_pull().expect("the press");
        let start = rig.starts.pop_front().expect("its start");
        let now = rig.now();

        let iterations = (!word & FIFO_COUNTER_MASK) as u64;
        let naive = (iterations * IT + TRANSIT_TO_LOW).clamp(previous_event, now);
        assert_eq!(start - naive, WRAP_CYCLES);
        let mut tracker = PressTracker::new(false);
        tracker.event(ButtonEvent {
            pressed: true,
            at_ms: naive / MS,
        });
        assert_eq!(tracker.poll(now / MS), Some(Press::Long));
    }

    /// The decoder's bounds on their own, without a machine.
    #[test]
    fn a_decoded_time_is_never_after_now_and_never_before_the_previous_event() {
        let low = |iterations: u32| !iterations & FIFO_COUNTER_MASK;
        let high = |iterations: u32| FIFO_STATE_BIT | (!iterations & FIFO_COUNTER_MASK);

        // A word claiming more time than has passed: held to now.
        let mut decoder = EventDecoder::new(1_000, TICK_PERIOD_MS, true);
        let event = decoder.decode(low(2_000), 1_300);
        assert_eq!(
            event,
            ButtonEvent {
                pressed: true,
                at_ms: 1_300
            }
        );
        // The next one is measured from there, not from the bad claim.
        let event = decoder.decode(high(200), 1_500);
        assert_eq!(
            event,
            ButtonEvent {
                pressed: false,
                at_ms: 1_401
            }
        );

        // A clock reading that goes backwards cannot reorder events.
        let event = decoder.decode(low(100), 1_200);
        assert_eq!(event.at_ms, 1_401);
    }

    /// pio_sim.py scenario 7, the decode half: a word is a level and the
    /// length of the state before it.
    #[test]
    fn words_decode_and_the_anchor_advances_by_measured_duration() {
        let low = |iterations: u32| !iterations & FIFO_COUNTER_MASK;
        let high = |iterations: u32| FIFO_STATE_BIT | (!iterations & FIFO_COUNTER_MASK);
        let mut decoder = EventDecoder::new(1_000, TICK_PERIOD_MS, false);
        // 500 ms, 200 ms and 100 ms, at two iterations a millisecond.
        let events = [
            decoder.decode(high(1_000), 5_000),
            decoder.decode(low(400), 5_000),
            decoder.decode(high(200), 5_000),
        ];
        assert_eq!(
            events,
            [
                ButtonEvent {
                    pressed: true,
                    at_ms: 1_500
                },
                ButtonEvent {
                    pressed: false,
                    at_ms: 1_700
                },
                ButtonEvent {
                    pressed: true,
                    at_ms: 1_800
                },
            ]
        );
    }

    #[test]
    fn active_low_inverts_the_pin_and_nothing_else() {
        let high = |iterations: u32| FIFO_STATE_BIT | (!iterations & FIFO_COUNTER_MASK);
        let mut low = EventDecoder::new(0, TICK_PERIOD_MS, true);
        assert_eq!(
            low.decode(high(20), 100),
            ButtonEvent {
                pressed: false,
                at_ms: 10
            },
            "pin high with a pull-up means released"
        );
        assert_eq!(
            low.decode(!20 & FIFO_COUNTER_MASK, 100),
            ButtonEvent {
                pressed: true,
                at_ms: 20
            }
        );
    }

    /// No fixed origin: the same run at every load address, including the
    /// ones that straddle the end of instruction memory.
    #[test]
    fn the_program_behaves_identically_at_every_origin() {
        let mut reference: Option<heapless::Vec<Record, 32>> = None;
        for origin in 0..32u8 {
            let mut rig = Rig::at_origin(origin, true, window());
            rig.drive(&[
                (true, 90 * IT),
                (false, 3 * IT),
                (true, 2 * IT),
                (false, 120 * IT + 7),
                (true, 11 * IT),
                (false, 70 * IT),
                (true, 200 * IT),
            ]);
            rig.run_for(POLL);
            assert_eq!(rig.log.len(), 4, "origin {origin}");
            for record in rig.log.iter() {
                assert_eq!(record.anchor, record.start, "origin {origin}");
            }
            match &reference {
                None => reference = Some(rig.log.clone()),
                Some(expected) => assert_eq!(&rig.log, expected, "origin {origin}"),
            }
        }
    }

    #[test]
    fn a_short_press_fires_on_release() {
        let mut tracker = PressTracker::new(false);
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: true,
                at_ms: 100
            }),
            None
        );
        assert_eq!(tracker.poll(500), None, "still inside the threshold");
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: false,
                at_ms: 600
            }),
            Some(Press::Short)
        );
        assert_eq!(tracker.poll(2_000), None, "nothing is held any more");
    }

    #[test]
    fn a_long_press_fires_mid_hold_and_the_release_does_not_double_fire() {
        let mut tracker = PressTracker::new(false);
        tracker.event(ButtonEvent {
            pressed: true,
            at_ms: 100,
        });
        assert_eq!(tracker.poll(100 + LONG_PRESS_MS - 1), None);
        assert_eq!(tracker.poll(100 + LONG_PRESS_MS), Some(Press::Long));
        assert_eq!(
            tracker.poll(100 + LONG_PRESS_MS + 50),
            None,
            "a held button fires its long action once, not once per poll"
        );
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: false,
                at_ms: 3_000
            }),
            None,
            "consuming the long press is what stops the release firing short"
        );
    }

    /// The fielded first-press-after-reboot bug, pinned: the boot seed read a
    /// phantom "pressed" (the sample lost the pull-up's RC race against a
    /// harness that had floated since reset), and the first real press then
    /// arrived as a same-state event and was dropped — along with its release.
    #[test]
    fn a_wrong_pressed_seed_does_not_eat_the_first_press() {
        let mut tracker = PressTracker::new(true);
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: true,
                at_ms: 100
            }),
            None,
            "the healed press still fires on release, not on the edge"
        );
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: false,
                at_ms: 300
            }),
            Some(Press::Short),
            "the press the wrong seed used to swallow"
        );
    }

    /// The heal covers the long path too: a first press under a wrong seed
    /// still crosses the hold threshold from the PIO's own timestamp.
    #[test]
    fn a_wrong_seed_still_yields_a_long_press() {
        let mut tracker = PressTracker::new(true);
        tracker.event(ButtonEvent {
            pressed: true,
            at_ms: 100,
        });
        assert_eq!(tracker.poll(100 + LONG_PRESS_MS), Some(Press::Long));
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: false,
                at_ms: 3_000
            }),
            None,
            "consumed by the long action, as on a correct seed"
        );
    }

    #[test]
    fn a_same_state_release_pair_does_not_fire_twice() {
        let mut tracker = PressTracker::new(true);
        tracker.event(ButtonEvent {
            pressed: false,
            at_ms: 10,
        });
        assert_eq!(
            tracker.event(ButtonEvent {
                pressed: false,
                at_ms: 20
            }),
            None,
            "a released button releasing again is not a press"
        );
    }

    #[test]
    fn the_long_threshold_is_measured_from_the_pios_timestamp_not_the_poll() {
        // A press whose edge the PIO stamped 900 ms ago is already long the
        // first time it is polled, even though the CPU has only just seen it.
        let mut tracker = PressTracker::new(false);
        tracker.event(ButtonEvent {
            pressed: true,
            at_ms: 1_000,
        });
        assert_eq!(tracker.poll(1_900), Some(Press::Long));
    }
}

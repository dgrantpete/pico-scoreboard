//! The rotary encoder: a quadrature counter in ten PIO instructions, on any
//! two pins, read from a status register.
//!
//! It replaces `firmware/src/lib/rotary_encoder.py`'s 27-instruction program,
//! which needs a 16-entry jump table at address 0 and two adjacent pins, and
//! therefore a PIO block to itself. This one has no table and no fixed origin,
//! so it and [`crate::button`] share one block. RP2350 only: the status
//! register is a PIO feature the RP2040 does not have.
//!
//! # What it counts
//!
//! Both edges of channel A, with the direction read from channel B's level at
//! the edge — two counts per quadrature cycle:
//!
//! | A edge | B | count |
//! |---|---|---|
//! | rising | high | +1 |
//! | rising | low | −1 |
//! | falling | high | −1 |
//! | falling | low | +1 |
//!
//! Counting *both* edges with opposite signs is what makes contact bounce
//! harmless: A chattering while B holds still adds and subtracts the same
//! amount, and the machine tracks A's level, so a bounce it is too slow to see
//! is simply a pair it never counted. The count is a function of the path the
//! two pins have traced, not of how fast they traced it — `encoder_duel` holds
//! it, through 100,000 chattering quarter steps, to exactly half the count the
//! old table program keeps on the same signals.
//!
//! # How it waits for "the other level" without two copies of itself
//!
//! `x` holds the count in a form that depends on A's level: `count + 1` while
//! A is low, `!count` while A is high. Each A edge changes the count by one, so
//! the count's parity follows A — and in this form `x` is odd exactly when A is
//! low. Its lowest bit is therefore the level to wait for next, and the three
//! `in`s assemble `wait <bit> pin 0` around it in the ISR (`y` supplies the
//! `0x20` that appears twice in that instruction's encoding). `mov exec, isr`
//! runs it.
//!
//! The first of the three shifts in 24 bits where 8 would hold the constant,
//! and that is deliberate: 24 + 1 + 7 is 32, so whatever the ISR held before is
//! shifted out entirely and the ISR *is* the instruction, upper half zero. The
//! program therefore does not care what the status write below leaves in the
//! ISR — the datasheet does not say — nor what the hardware does with the
//! upper sixteen bits of a word it is told to execute.
//!
//! The arithmetic after the wait is `x = !x` when B is high and `x = !(x - 2)`
//! when B is low; working that through both forms gives the table above. Both
//! `jmp x--` target the instruction that runs next anyway, so the arithmetic is
//! exact modulo 2^32, through zero included.
//!
//! # Reading it: a status register, not a FIFO
//!
//! Every pass ends by writing the count to RX status register 0
//! (`mov rxfifo[0], isr`), which the system "can read at any time" (RP2350
//! datasheet §11.4.8.2, which gives a quadrature decoder as its example). A
//! reader therefore always gets the current count, however rarely it looks.
//! A FIFO cannot promise that: a non-blocking push to a full FIFO keeps the
//! *oldest* words, so a reader on the buttons' 50 ms poll would end a fast turn
//! on a count several edges stale and learn the rest only at the next edge.
//!
//! The register needs `SHIFTCTRL_FJOIN_RX_PUT` set and `FJOIN_RX_GET` clear
//! ([`FJOIN_RX_PUT`], [`FJOIN_RX_GET`]; `FifoJoin::RxAsStatus` in
//! `embassy_rp`). The system cannot write it in that mode, so the driver's
//! start-up sequence publishes the starting count itself.
//!
//! # Speed, and the one thing it gets wrong
//!
//! One edge takes 9 or 11 state-machine cycles to process, and B is read once,
//! the cycle after the wait on A completes. If B moves in that one cycle — or,
//! when A has just bounced inside a pass, within the 12 cycles the tests
//! measure — the edge is counted the wrong way and the count is a whole cycle
//! out from then on. Run this machine at the system clock, where those windows
//! are 13 ns and 80 ns and no contact can land in them; at the buttons' 32 kHz
//! they would be most of a millisecond.

use pio::{
    InSource, InstructionOperands, JmpCondition, MovDestination, MovOperation, MovRxIndex,
    MovSource, Program, SetDestination, pio_asm,
};

/// What `y` holds for the life of the machine: the byte that is both the top
/// of `wait`'s encoding (opcode `001`, no delay) and, in seven bits, its bottom
/// (source `pin`, index 0).
pub const WAIT_TEMPLATE: u32 = 0x20;

/// Which RX status register the program writes, and the driver reads.
pub const STATUS_REGISTER: usize = 0;

/// `SHIFTCTRL_FJOIN_RX_PUT` for this machine: the state machine writes the RX
/// FIFO's storage as registers and the system reads them.
pub const FJOIN_RX_PUT: bool = true;
/// `SHIFTCTRL_FJOIN_RX_GET` for this machine. Setting it as well would hide
/// the registers from the system.
pub const FJOIN_RX_GET: bool = false;

/// What the status register must read back after the driver has executed
/// [`STATUS_PROBE`].
pub const STATUS_PROBE_WORD: u32 = 0xFFFF_FFFF;

/// Two instructions the driver may execute before [`start`] to prove the
/// register is reachable: they write [`STATUS_PROBE_WORD`] to it. A unit whose
/// knob does nothing is otherwise hard to tell from one whose register is not
/// where the driver is looking.
pub const STATUS_PROBE: [u16; 2] = [
    InstructionOperands::MOV {
        destination: MovDestination::ISR,
        op: MovOperation::Invert,
        source: MovSource::NULL,
    }
    .encode(),
    PUBLISH,
];

const PUBLISH: u16 = InstructionOperands::MOVTORX {
    fifo_index: MovRxIndex::RXFIFO0,
}
.encode();

/// The encoder program, assembled. 10 instructions, no fixed origin.
///
/// `in_shiftdir` must be LEFT, autopush off, and the FIFOs joined as
/// [`FJOIN_RX_PUT`] says. `in_base` is channel A and `jmp_pin` is channel B;
/// they need not be adjacent.
pub fn program() -> Program<32> {
    pio_asm!(
        ".wrap_target",
        // ISR = 0x2020 | bit << 7, which is `wait <bit> pin 0` — and nothing
        // else: these three shift 32 bits, so the old ISR is gone.
        "    in y, 24",
        "    in x, 1",
        "    in y, 7",
        // Stalls until channel A is at <bit>.
        "    mov exec, isr",
        // B high: negate only.
        "    jmp pin, negate",
        // B low: subtract two, then negate.
        "    jmp x--, d",
        "d:",
        "    jmp x--, negate",
        "negate:",
        "    mov x, ~x",
        "    mov isr, x",
        "    mov rxfifo[0], isr",
        ".wrap",
    )
    .program
}

/// The count a status-register word carries.
///
/// An odd word was written with A low and is `count + 1`; an even one was
/// written with A high and is `!count`. The count is modulo 2^32: take
/// differences with `wrapping_sub`.
pub const fn count(word: u32) -> i32 {
    if word & 1 != 0 {
        word.wrapping_sub(1) as i32
    } else {
        !word as i32
    }
}

/// What the driver executes through `SMx_INSTR`, in order, on the configured
/// and not yet enabled machine — configured meaning its FIFO join is already
/// set, because the seventh instruction writes the status register.
///
/// `a_high` is channel A's level as the CPU just read it; the count starts at
/// −1 if it is high and 0 if it is low, and that count is in the register
/// before the machine runs. If A has moved since the read, the machine counts
/// one edge at once and is then right — a wrong `a_high` costs one count, not
/// the encoder. Nothing here touches a FIFO or can stall.
pub const fn start(origin: u8, a_high: bool) -> [u16; 8] {
    [
        // y = 1 << 5 = WAIT_TEMPLATE, by way of the ISR.
        InstructionOperands::SET {
            destination: SetDestination::Y,
            data: 1,
        }
        .encode(),
        InstructionOperands::MOV {
            destination: MovDestination::ISR,
            op: MovOperation::None,
            source: MovSource::Y,
        }
        .encode(),
        InstructionOperands::IN {
            source: InSource::NULL,
            bit_count: 5,
        }
        .encode(),
        InstructionOperands::MOV {
            destination: MovDestination::Y,
            op: MovOperation::None,
            source: MovSource::ISR,
        }
        .encode(),
        // A high: x = !count = 0 for count −1. A low: x = count + 1 = 1.
        InstructionOperands::SET {
            destination: SetDestination::X,
            data: if a_high { 0 } else { 1 },
        }
        .encode(),
        // Publish it: nothing else will until A moves.
        InstructionOperands::MOV {
            destination: MovDestination::ISR,
            op: MovOperation::None,
            source: MovSource::X,
        }
        .encode(),
        PUBLISH,
        InstructionOperands::JMP {
            condition: JmpCondition::Always,
            address: origin % 32,
        }
        .encode(),
    ]
}

/// Folds raw counts into whole clicks of an EC11.
///
/// The knob's detents are one quadrature cycle apart, which is two counts, and
/// it rests with both channels high. A is high at rest, so a rest count is
/// odd; the fold takes the first odd count it is shown as its rest and, from
/// then on, reports a click each time the count gets two away from the rest
/// it last reported from. Dividing the distance by two *truncates toward
/// zero*, which is the point: a knob nudged off its detent and let go moves
/// the count by one and back, and that is never a click in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clicks {
    /// The count at the detent the last reported click landed on.
    rest: Option<i32>,
    reverse: bool,
}

impl Clicks {
    /// `reverse` swaps which way is positive, for a knob wired or mounted the
    /// other way round.
    pub const fn new(reverse: bool) -> Clicks {
        Clicks {
            rest: None,
            reverse,
        }
    }

    /// Fold the latest count in. Returns the whole clicks turned since the
    /// last call: positive while the count rises, unless reversed.
    pub fn turn(&mut self, count: i32) -> i32 {
        let Some(rest) = self.rest else {
            // Not at a detent yet: an even count means A is low.
            if count & 1 != 0 {
                self.rest = Some(count);
            }
            return 0;
        };
        let clicks = count.wrapping_sub(rest) / 2;
        self.rest = Some(rest.wrapping_add(clicks.wrapping_mul(2)));
        if self.reverse { -clicks } else { clicks }
    }
}

/// A quadrature source and a reference counter, for this module's tests and
/// for `encoder_duel`.
#[cfg(test)]
pub(crate) mod bench {
    use pio::pio_asm;

    use super::{STATUS_REGISTER, count, program, start};
    use crate::pio_model::{Block, Fetch, Machine, Pins, Rng};

    /// Channel A's GPIO and channel B's: deliberately far apart.
    pub const GPIO_A: u8 = 6;
    pub const GPIO_B: u8 = 17;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Channel {
        A,
        B,
    }

    /// The pin levels at a shaft position, in quarter steps. Forward is
    /// A rising, B rising, A falling, B falling; both are high at 2.
    pub fn levels(position: i64) -> (bool, bool) {
        match position.rem_euclid(4) {
            0 => (false, false),
            1 => (true, false),
            2 => (true, true),
            _ => (false, true),
        }
    }

    /// How a [`Bench`] is built.
    #[derive(Debug, Clone, Copy)]
    pub struct Setup {
        pub position: i64,
        /// The machine counts B's edges and takes its direction from A.
        pub swapped: bool,
        pub origin: u8,
        /// Tell the driver's start-up the opposite of the counted channel's
        /// real level.
        pub wrong_phase: bool,
        /// The one thing the datasheet leaves open: whether the write to the
        /// status register clears the ISR.
        pub status_write_clears_isr: bool,
    }

    impl Setup {
        pub fn at(position: i64) -> Setup {
            Setup {
                position,
                swapped: false,
                origin: 0,
                wrong_phase: false,
                status_write_clears_isr: false,
            }
        }
    }

    pub struct Bench {
        pub machine: Machine,
        swapped: bool,
        pub position: i64,
        /// Which way [`Bench::walk`] is currently turning.
        direction: i64,
        a: bool,
        b: bool,
        /// The signed count of the counted channel's edges, by the rule in
        /// the module docs, kept by the test as it moves the pins.
        pub reference: i32,
        /// `reference` minus what the position alone says it should be.
        base: i32,
        wait_low: u16,
        wait_high: u16,
    }

    impl Bench {
        pub fn new(position: i64) -> Bench {
            Bench::build(Setup::at(position))
        }

        pub fn build(setup: Setup) -> Bench {
            let (a, b) = levels(setup.position);
            let (counted, direction) = if setup.swapped {
                (GPIO_B, GPIO_A)
            } else {
                (GPIO_A, GPIO_B)
            };
            let mut block = Block::new();
            let loaded = block
                .load_at(&program(), setup.origin)
                .expect("an empty block");
            let mut machine = Machine::new(
                &block,
                &loaded,
                Pins {
                    in_base: counted,
                    jmp_pin: direction,
                },
            );
            // Nothing may depend on what the registers held before start-up.
            machine.scramble(0xC0FF_EE00 ^ setup.position as u32);
            machine.join_rx_put(setup.status_write_clears_isr);
            machine.set_gpio(GPIO_A, a);
            machine.set_gpio(GPIO_B, b);
            let counted_high = if setup.swapped { b } else { a };
            machine.force_all(&start(setup.origin, counted_high != setup.wrong_phase));
            let reference = count(machine.x());
            let mut bench = Bench {
                machine,
                swapped: setup.swapped,
                position: setup.position,
                direction: 1,
                a,
                b,
                reference,
                base: 0,
                wait_low: pio_asm!("wait 0 pin 0").program.code[0],
                wait_high: pio_asm!("wait 1 pin 0").program.code[0],
            };
            bench.base = reference.wrapping_sub(bench.expected_from_position());
            bench
        }

        /// What the count must be at this position if it is a function of
        /// position alone: one count per edge of the counted channel.
        fn expected_from_position(&self) -> i32 {
            let steps = if self.swapped {
                self.position.div_euclid(2)
            } else {
                -(self.position + 1).div_euclid(2)
            };
            steps as i32
        }

        /// Put `x` somewhere a walk could not reach, and take the count from
        /// there.
        pub fn poke_x(&mut self, x: u32) {
            self.machine.poke_x(x);
            // As if the machine had counted its way there and published it.
            self.machine.poke_status(STATUS_REGISTER, x);
            self.reference = count(x);
            self.base = self.reference.wrapping_sub(self.expected_from_position());
        }

        /// Where the machine comes to rest if the pins stay as they are: a
        /// copy of it run on for a few passes. A check made this way does not
        /// have to wait for the real machine to finish a pass, so the pins can
        /// keep moving at whatever pace a test is probing.
        pub fn settled(&self) -> Machine {
            let mut machine = self.machine.clone();
            for _ in 0..48 {
                machine.tick();
            }
            machine
        }

        /// The count the machine has, or is about to have, for the edges so
        /// far.
        pub fn count(&self) -> i32 {
            count(self.settled().x())
        }

        /// What a reader of the status register would then be given.
        pub fn read(&self) -> i32 {
            count(self.settled().status(STATUS_REGISTER))
        }

        pub fn run(&mut self, cycles: u64) {
            for _ in 0..cycles {
                let tick = self.machine.tick();
                if tick.fetch == Some(Fetch::Latch) {
                    assert!(
                        tick.word == self.wait_low || tick.word == self.wait_high,
                        "the latch ran {:#06x}, which is not a wait on pin 0",
                        tick.word
                    );
                    assert_eq!(
                        self.machine.isr() >> 16,
                        0,
                        "the upper half of the executed word is zero"
                    );
                }
            }
        }

        /// Move one pin, and count the edge if it is one the machine counts.
        pub fn set(&mut self, channel: Channel, high: bool) {
            let (level, other, gpio) = match channel {
                Channel::A => (&mut self.a, self.b, GPIO_A),
                Channel::B => (&mut self.b, self.a, GPIO_B),
            };
            if *level == high {
                return;
            }
            *level = high;
            self.machine.set_gpio(gpio, high);
            let counted = (channel == Channel::B) == self.swapped;
            if counted {
                let delta = match (high, other) {
                    (true, true) | (false, false) => 1,
                    (true, false) | (false, true) => -1,
                };
                self.reference = self.reference.wrapping_add(delta);
            }
        }

        /// One quarter step, with contact bounce on the channel that moves if
        /// `noisy`: up to three bounces, each side usually one to six cycles —
        /// shorter than the machine's own pass, so some go unseen.
        pub fn step(&mut self, direction: i64, rng: &mut Rng, noisy: bool) {
            self.position += direction;
            let (a, b) = levels(self.position);
            let (channel, level) = if a != self.a {
                (Channel::A, a)
            } else {
                (Channel::B, b)
            };
            self.set(channel, level);
            if noisy && rng.chance(1, 2) {
                // One burst in four is slow enough for every edge to be seen.
                let longest = if rng.chance(1, 4) { 40 } else { 6 };
                for _ in 0..rng.range(1, 3) {
                    self.run(rng.range(1, longest));
                    self.set(channel, !level);
                    self.run(rng.range(1, longest));
                    self.set(channel, level);
                }
            }
        }

        /// A pulse of one to five cycles on one channel while the other holds.
        pub fn glitch(&mut self, rng: &mut Rng) {
            let (channel, level) = if rng.chance(1, 2) {
                (Channel::A, self.a)
            } else {
                (Channel::B, self.b)
            };
            self.set(channel, !level);
            self.run(rng.range(1, 5));
            self.set(channel, level);
        }

        /// The machine's count, the status register and the position all tell
        /// the same story.
        pub fn agrees(&self) -> bool {
            let by_position = self.base.wrapping_add(self.expected_from_position());
            let machine = self.settled();
            self.reference == by_position
                && count(machine.x()) == self.reference
                && count(machine.status(STATUS_REGISTER)) == self.reference
        }

        /// A random walk: `steps` quarter steps, the direction reversing one
        /// time in four, each followed by `guard` cycles of stillness (plus,
        /// half the time, up to 30 more). False at the first disagreement.
        pub fn walk(&mut self, rng: &mut Rng, steps: u32, guard: u64, noisy: bool) -> bool {
            for _ in 0..steps {
                if rng.chance(1, 4) {
                    self.direction = -self.direction;
                }
                self.step(self.direction, rng, noisy);
                let extra = if rng.chance(1, 2) {
                    rng.range(0, 30)
                } else {
                    0
                };
                self.run(guard + extra);
                if !self.agrees() {
                    return false;
                }
                if noisy && rng.chance(1, 6) {
                    self.glitch(rng);
                    self.run(guard);
                    if !self.agrees() {
                        return false;
                    }
                }
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use pio::PioVersion;

    use super::bench::{Bench, Channel, GPIO_A, GPIO_B, Setup, levels};
    use super::*;
    use crate::button;
    use crate::pio_model::{Block, Fetch, Machine, Pins, Pushed, Rng};

    /// The stillness the walks give B after A's last edge. The sweep below
    /// measures the least that works at 12.
    const GUARD: u64 = 12;

    #[test]
    fn ten_instructions_with_no_fixed_origin_for_the_rp2350() {
        let program = program();
        assert_eq!(
            program.code.len(),
            10,
            "the instruction count is a documented fact: the button's fifteen \
             share PIO1's 32-word memory with these"
        );
        assert_eq!(program.origin, None);
        assert_eq!((program.wrap.target, program.wrap.source), (0, 9));
        assert_eq!(program.version, PioVersion::V1, "the status write");
    }

    #[test]
    fn the_start_up_sets_y_x_and_the_register_whatever_was_there() {
        for a_high in [true, false] {
            for clears in [false, true] {
                let mut machine = Machine::alone(
                    &program(),
                    Pins {
                        in_base: GPIO_A,
                        jmp_pin: GPIO_B,
                    },
                );
                machine.scramble(0x0BAD_F00D);
                machine.join_rx_put(clears);
                machine.force_all(&STATUS_PROBE);
                assert_eq!(machine.status(STATUS_REGISTER), STATUS_PROBE_WORD);
                machine.force_all(&start(0, a_high));
                assert_eq!(machine.y(), WAIT_TEMPLATE);
                assert_eq!(machine.x(), if a_high { 0 } else { 1 });
                let published = count(machine.status(STATUS_REGISTER));
                assert_eq!(published, if a_high { -1 } else { 0 });
                assert_eq!(machine.pc(), 0);
                assert_eq!(machine.rx_level(), 0, "no FIFO is touched");
            }
        }
    }

    #[test]
    fn a_word_decodes_by_its_parity() {
        assert_eq!(count(1), 0);
        assert_eq!(count(0), -1);
        assert_eq!(count(7), 6);
        assert_eq!(count(0xFFFF_FFFE), 1);
        assert_eq!(count(0xFFFF_FFFF), -2);
        assert_eq!(count(0x8000_0001), i32::MIN);
        assert_eq!(count(0x8000_0000), i32::MAX);
    }

    /// The instruction the program builds is `wait` on pin 0 as the assembler
    /// encodes it, whole — upper half zero — whatever the ISR held when the
    /// pass began. `Bench::run` checks both on every cycle of every test; this
    /// is the same thing with the ISR made as dirty as it can be.
    #[test]
    fn the_wait_is_built_clean_on_top_of_any_isr() {
        let wait_high = pio_asm!("wait 1 pin 0").program.code[0];
        let mut machine = Machine::alone(
            &program(),
            Pins {
                in_base: GPIO_A,
                jmp_pin: GPIO_B,
            },
        );
        machine.join_rx_put(false);
        machine.force_all(&start(0, false));
        machine.force_all(&STATUS_PROBE);
        assert_eq!(machine.isr(), 0xFFFF_FFFF, "left there by the probe");
        for _ in 0..4 {
            machine.tick();
        }
        assert_eq!(machine.isr(), wait_high as u32);
    }

    /// The table in the module docs, one edge at a time, from both forms of
    /// `x`.
    #[test]
    fn each_edge_of_a_counts_by_the_level_of_b() {
        // (position before, direction): the four ways A can move.
        for (position, direction, expected) in [
            (0, 1, -1), // A rises, B low
            (2, 1, -1), // A falls, B high
            (3, -1, 1), // A rises, B high
            (1, -1, 1), // A falls, B low
        ] {
            let mut rng = Rng::new(1);
            let mut bench = Bench::new(position);
            let before = bench.count();
            bench.step(direction, &mut rng, false);
            bench.run(GUARD);
            assert_eq!(
                bench.count().wrapping_sub(before),
                expected,
                "from position {position} by {direction}"
            );
            assert!(bench.agrees());
            // And a step that moves only B counts nothing.
            bench.step(direction, &mut rng, false);
            bench.run(GUARD);
            assert_eq!(bench.count().wrapping_sub(before), expected);
            assert!(bench.agrees());
        }
    }

    /// 20,000 quarter steps from each start phase, with chatter on whichever
    /// channel is moving and stray pulses on both — and all of it twice, once
    /// for each thing the status write might do to the ISR. After every step
    /// the machine's count, the status register and the reference count of A
    /// edges are equal, and all three equal what the shaft position alone
    /// says, so nothing has accumulated.
    #[test]
    fn a_long_noisy_walk_never_parts_the_count_from_the_shaft() {
        for status_write_clears_isr in [false, true] {
            for start in 0..4 {
                let mut rng = Rng::new(0xE1C0_DE00 + ((start as u64) << 8));
                let mut bench = Bench::build(Setup {
                    status_write_clears_isr,
                    ..Setup::at(start)
                });
                assert!(
                    bench.walk(&mut rng, 20_000, GUARD, true),
                    "start {start}: position {}, count {}, read {}, reference {}",
                    bench.position,
                    bench.count(),
                    bench.read(),
                    bench.reference
                );
                assert_eq!(bench.machine.rx_level(), 0, "the FIFO is not used");
                assert!(!bench.machine.rx_stall);
            }
        }
    }

    /// Every pattern of eight moves from every phase: 1,024 clean walks, which
    /// is every way of reversing at every phase.
    #[test]
    fn reversing_at_any_phase_in_any_pattern_keeps_the_count() {
        let mut rng = Rng::new(3);
        for start in 0..4 {
            for pattern in 0..256u32 {
                let mut bench = Bench::new(start);
                for bit in 0..8 {
                    let direction = if pattern >> bit & 1 == 1 { 1 } else { -1 };
                    bench.step(direction, &mut rng, false);
                    bench.run(GUARD);
                    assert!(bench.agrees(), "start {start}, pattern {pattern:#010b}");
                }
            }
        }
    }

    /// If the driver is wrong about A's level — it moved between the read and
    /// the start — the machine counts one edge at once and is then in step.
    #[test]
    fn starting_on_the_wrong_phase_costs_one_count_and_nothing_more() {
        for start in 0..4 {
            let mut rng = Rng::new(0x3A5E + ((start as u64) << 8));
            let mut bench = Bench::build(Setup {
                wrong_phase: true,
                ..Setup::at(start)
            });
            let seeded = bench.reference;
            bench.run(GUARD);
            let offset = bench.count().wrapping_sub(seeded);
            assert_eq!(offset.abs(), 1, "the machine saw an edge that was not one");
            assert_eq!(bench.read(), bench.count(), "and published it");
            // Rebase the reference on what the machine now holds; from here
            // the ordinary walk must agree.
            let x = bench.settled().x();
            bench.run(48);
            bench.poke_x(x);
            assert!(bench.walk(&mut rng, 4_000, GUARD, true), "start {start}");
        }
    }

    /// `x` through zero and all-ones, and the count through both ends of
    /// `i32`: the arithmetic is exact modulo 2^32.
    #[test]
    fn the_count_is_exact_through_zero_and_through_the_wrap() {
        for (around, name) in [
            (0u32, "x around zero"),
            (0x8000_0000, "count around i32::MAX and i32::MIN"),
        ] {
            for start in 0..4 {
                let (a_high, _) = levels(start);
                let mut rng = Rng::new(0x0DD0 + ((start as u64) << 8));
                let mut bench = Bench::new(start);
                // The count at the point: −1 for x = 0, and `i32::MAX` for
                // x = 0x8000_0000. Start a dozen counts above it, in the form
                // that matches A's level (the count is even while A is low).
                let edge = count(around);
                let above_it = edge.wrapping_add(if a_high { 14 } else { 13 }) as u32;
                bench.poke_x(if a_high {
                    !above_it
                } else {
                    above_it.wrapping_add(1)
                });
                assert_eq!(bench.count(), above_it as i32);
                let mut below = 0;
                let mut above = 0;
                let mut at_the_point = 0;
                let mut just_under_it = 0;
                // Fifty quarter steps one way, fifty back, eighty times: the
                // count starts just above the point and crosses it each leg.
                for leg in 0..80 {
                    let direction = if leg % 2 == 0 { 1 } else { -1 };
                    for _ in 0..50 {
                        bench.step(direction, &mut rng, true);
                        bench.run(GUARD + rng.range(0, 9));
                        assert!(bench.agrees(), "{name}, start {start}, leg {leg}");
                        let distance = bench.count().wrapping_sub(edge);
                        assert!(distance.abs() < 100, "the walk stayed near the point");
                        below += (distance <= 0) as u32;
                        above += (distance > 0) as u32;
                        let x = bench.settled().x();
                        at_the_point += (x == around) as u32;
                        just_under_it += (x == around.wrapping_sub(1)) as u32;
                    }
                }
                // The walk spent time on both sides, and rested on both of
                // the values either side of the wrap.
                assert!(below > 100 && above > 100, "{name}, start {start}");
                assert!(
                    at_the_point > 0 && just_under_it > 0,
                    "{name}, start {start}"
                );
            }
        }
    }

    /// Why the count is published to a register. A burst of edges with nobody
    /// reading, then one read: it is the current count, not the count four
    /// edges into the burst that a full FIFO would have kept.
    #[test]
    fn a_reader_that_looks_late_still_gets_the_current_count() {
        let mut rng = Rng::new(9);
        let mut bench = Bench::new(0);
        let seeded = bench.read();
        // 400 quarter steps forward: 200 A edges, each −1.
        for _ in 0..400 {
            bench.step(1, &mut rng, true);
            bench.run(GUARD);
        }
        bench.run(1_000);
        assert_eq!(
            count(bench.machine.status(STATUS_REGISTER)),
            seeded - 200,
            "read once, late"
        );
        assert_eq!(bench.machine.rx_level(), 0);
    }

    /// How still B must be after an A edge. The walk is repeated with every
    /// guard from 1 cycle up; the shortest that survives is the requirement.
    #[test]
    fn b_must_hold_for_twelve_cycles_after_the_last_edge_of_a() {
        let survives = |guard: u64| {
            (0..4).all(|start| {
                let mut rng = Rng::new(0x6A2D + ((start as u64) << 8));
                Bench::new(start).walk(&mut rng, 5_000, guard, true)
            })
        };
        let shortest = (1..=40)
            .find(|guard| survives(*guard))
            .expect("some guard works");
        assert_eq!(shortest, GUARD);
        assert!(
            (shortest..shortest + 8).all(survives),
            "and longer ones do too"
        );
    }

    /// One pass is 9 cycles when B is high and 11 when it is low, edge to
    /// armed-again. That bounds the edge rate the machine can follow.
    #[test]
    fn one_edge_takes_nine_or_eleven_cycles() {
        for (position, direction, expected) in [(3, -1, 9u64), (0, 1, 11)] {
            let mut rng = Rng::new(1);
            let mut bench = Bench::new(position);
            bench.run(20);
            bench.step(direction, &mut rng, false);
            let mut cycles = 0;
            let mut waits = 0;
            // The wait completes on the cycle of the edge; count from there to
            // the next wait's first (stalled) cycle.
            loop {
                let tick = bench.machine.tick();
                if tick.fetch == Some(Fetch::Latch) {
                    waits += 1;
                    if waits == 2 {
                        break;
                    }
                }
                cycles += 1;
            }
            assert_eq!(
                cycles,
                expected,
                "B {}",
                if expected == 9 { "high" } else { "low" }
            );
        }
    }

    #[test]
    fn the_program_behaves_identically_at_every_origin() {
        let mut reference = None;
        for origin in 0..32u8 {
            let mut rng = Rng::new(0x0816);
            let mut bench = Bench::build(Setup {
                origin,
                ..Setup::at(1)
            });
            assert!(bench.walk(&mut rng, 500, GUARD, true), "origin {origin}");
            let outcome = (bench.position, bench.read(), bench.machine.cycle());
            match reference {
                None => reference = Some(outcome),
                Some(expected) => assert_eq!(outcome, expected, "origin {origin}"),
            }
        }
    }

    /// The point of both programs: 15 + 10 words of one 32-word block, loaded
    /// in either order wherever first fit puts them, each running on its own
    /// state machine with its own pins — the knob and the switch under it.
    #[test]
    fn the_encoder_and_the_button_share_one_block() {
        const SWITCH: u8 = 20;
        for encoder_first in [false, true] {
            let mut block = Block::new();
            let (encoder_at, button_at) = if encoder_first {
                let encoder_at = block.load(&program());
                (encoder_at, block.load(&button::program()))
            } else {
                let button_at = block.load(&button::program());
                (block.load(&program()), button_at)
            };
            assert_eq!(block.words_used(), 25);
            assert_eq!(
                (encoder_at.origin, button_at.origin),
                if encoder_first { (0, 10) } else { (15, 0) }
            );

            let mut encoder = Machine::new(
                &block,
                &encoder_at,
                Pins {
                    in_base: GPIO_A,
                    jmp_pin: GPIO_B,
                },
            );
            encoder.join_rx_put(false);
            encoder.force_all(&start(encoder_at.origin, false));
            let mut switch = Machine::new(
                &block,
                &button_at,
                Pins {
                    in_base: SWITCH,
                    jmp_pin: SWITCH,
                },
            );
            switch.set_gpio(SWITCH, true);
            let switch_start = button::start(button_at.origin, true, 40);
            switch.tx_push(switch_start.tx_word);
            switch.force_all(&switch_start.instructions);

            // Turn the knob four quarter steps while pressing it.
            let mut counts: heapless::Vec<i32, 8> = heapless::Vec::new();
            let mut levels_seen: heapless::Vec<bool, 8> = heapless::Vec::new();
            for step in 1..=4i64 {
                let (a, b) = levels(step);
                for machine in [&mut encoder, &mut switch] {
                    machine.set_gpio(GPIO_A, a);
                    machine.set_gpio(GPIO_B, b);
                    machine.set_gpio(SWITCH, step % 2 == 0);
                }
                for _ in 0..60 * 16 {
                    encoder.tick();
                    if let Pushed::Accepted(word) = switch.tick().pushed {
                        levels_seen.push(word >> 31 == 1).expect("room");
                    }
                }
                counts
                    .push(count(encoder.status(STATUS_REGISTER)))
                    .expect("room");
                while switch.rx_pull().is_some() {}
            }
            assert_eq!(counts.as_slice(), &[-1, -1, -2, -2]);
            assert_eq!(levels_seen.as_slice(), &[false, true, false, true]);
        }
    }

    /// Full resolution from two machines running this one program: the second
    /// has the pins swapped, so it counts B's edges by A's level, and the
    /// difference of the two counts moves by one on every quarter step.
    #[test]
    fn two_machines_with_the_pins_swapped_give_four_counts_per_cycle() {
        for start in 0..4 {
            // The same seed twice: both machines see the same pins.
            let mut rng_a = Rng::new(0x4040 + ((start as u64) << 8));
            let mut rng_b = Rng::new(0x4040 + ((start as u64) << 8));
            let mut on_a = Bench::new(start);
            let mut on_b = Bench::build(Setup {
                swapped: true,
                origin: 10,
                ..Setup::at(start)
            });
            let offset = on_b.read().wrapping_sub(on_a.read()) as i64 - start;
            for _ in 0..2_000 {
                assert!(on_a.walk(&mut rng_a, 10, GUARD, true));
                assert!(on_b.walk(&mut rng_b, 10, GUARD, true));
                assert_eq!(on_a.position, on_b.position, "one shaft");
                let quadrature = on_b.read().wrapping_sub(on_a.read()) as i64 - offset;
                assert_eq!(quadrature, on_a.position, "start {start}");
            }
        }
    }

    /// The limit, pinned: the direction is one sample of B, taken the cycle
    /// after the wait on A completes. If B is somewhere else for that one
    /// cycle — a pulse, or B's own edge arriving within the hold measured
    /// above — the edge is counted the wrong way, and nothing later puts the
    /// two counts back. Real quadrature keeps the channels a quarter period
    /// apart; this is what happens when something does not.
    #[test]
    fn a_pulse_on_b_during_the_one_cycle_it_is_sampled_miscounts_by_two() {
        let mut rng = Rng::new(1);
        let mut bench = Bench::new(0);
        bench.run(20);
        let before = bench.count();
        // A rises with B low: −1. But B is high for the cycle after.
        bench.set(Channel::A, true);
        bench.position = 1;
        bench.run(1);
        bench.set(Channel::B, true);
        bench.run(1);
        bench.set(Channel::B, false);
        bench.run(GUARD);
        assert_eq!(bench.count().wrapping_sub(before), 1, "counted +1, not −1");
        assert_eq!(bench.reference.wrapping_sub(before), -1);
        // A full turn forward and the error is still exactly two.
        for _ in 0..80 {
            bench.step(1, &mut rng, false);
            bench.run(GUARD);
        }
        assert_eq!(bench.count().wrapping_sub(bench.reference), 2);
    }

    /// And the channel that is not being counted can chatter all it likes.
    #[test]
    fn chatter_on_b_alone_counts_nothing() {
        let mut bench = Bench::new(1);
        let before = bench.read();
        for cycle in 0..2_000u64 {
            bench.set(Channel::B, cycle % 3 == 0);
            bench.run(1);
        }
        assert_eq!(bench.read(), before);
    }

    // ------------------------------------------------------------ clicks

    #[test]
    fn a_click_is_two_counts_from_rest_and_a_half_wiggle_is_nothing() {
        let mut clicks = Clicks::new(false);
        // At rest: A high, so the count is odd.
        assert_eq!(clicks.turn(-1), 0);
        // Nudged off the detent and back, either way.
        assert_eq!(clicks.turn(0), 0);
        assert_eq!(clicks.turn(-1), 0);
        assert_eq!(clicks.turn(-2), 0);
        assert_eq!(clicks.turn(-1), 0);
        // One click up, seen halfway and then landed.
        assert_eq!(clicks.turn(0), 0);
        assert_eq!(clicks.turn(1), 1);
        // And a half-wiggle at the new detent is nothing again.
        assert_eq!(clicks.turn(2), 0);
        assert_eq!(clicks.turn(0), 0);
        assert_eq!(clicks.turn(1), 0);
        // One click down.
        assert_eq!(clicks.turn(-1), -1);
    }

    #[test]
    fn several_clicks_between_two_reads_are_all_reported_once() {
        let mut clicks = Clicks::new(false);
        assert_eq!(clicks.turn(5), 0);
        assert_eq!(clicks.turn(11), 3);
        assert_eq!(clicks.turn(11), 0);
        // Caught mid-click: three whole ones, and the half is kept.
        assert_eq!(clicks.turn(4), -3);
        assert_eq!(clicks.turn(3), -1);
        assert_eq!(clicks.turn(-36), -19);
        assert_eq!(clicks.turn(-35), 0);
    }

    #[test]
    fn reverse_changes_the_sign_and_nothing_else() {
        let mut clicks = Clicks::new(true);
        assert_eq!(clicks.turn(1), 0);
        assert_eq!(clicks.turn(2), 0);
        assert_eq!(clicks.turn(7), -3);
        assert_eq!(clicks.turn(3), 2);
    }

    /// A knob held between detents at power-on has A low and an even count.
    /// Nothing is reported until it reaches a detent, and that detent is where
    /// clicks are counted from.
    #[test]
    fn clicks_are_counted_from_the_first_rest_the_fold_sees() {
        let mut clicks = Clicks::new(false);
        assert_eq!(clicks.turn(0), 0);
        assert_eq!(clicks.turn(0), 0);
        assert_eq!(clicks.turn(1), 0, "arrived at a detent: no click yet");
        assert_eq!(clicks.turn(3), 1);
    }

    #[test]
    fn the_count_wrapping_does_not_disturb_the_clicks() {
        let mut clicks = Clicks::new(false);
        assert_eq!(clicks.turn(i32::MAX), 0);
        assert_eq!(
            clicks.turn(i32::MIN + 1),
            1,
            "two counts on, through the wrap"
        );
        assert_eq!(clicks.turn(i32::MAX - 2), -2);
    }

    /// A knob turned detent to detent through the model, with chatter and
    /// nudges, read on a slow poll: the clicks the fold reported in all, and
    /// the detents the shaft really moved, forward counted positive.
    /// `swapped` wires the machine the other way round: it counts channel B's
    /// edges and takes its direction from channel A.
    fn clicks_and_detents_turned(swapped: bool) -> (i64, i64) {
        let mut rng = Rng::new(0xC11C);
        // Both channels high: at rest.
        let mut bench = Bench::build(Setup {
            swapped,
            ..Setup::at(2)
        });
        let mut clicks = Clicks::new(false);
        assert_eq!(clicks.turn(bench.read()), 0);
        assert_eq!(bench.read() & 1, 1, "a rest count is odd");
        let mut detent = 0i64;
        let mut reported = 0i64;
        for _ in 0..2_000 {
            let direction = if rng.chance(1, 2) { 1 } else { -1 };
            // The poll: one read of the register, whenever it happens to fall
            // — at a detent, or part of the way to one.
            let mut poll = |bench: &Bench, rng: &mut Rng| {
                if rng.chance(1, 3) {
                    reported += clicks.turn(bench.read()) as i64;
                }
            };
            match rng.range(0, 3) {
                // A nudge: one or two quarter steps out, and back.
                0 => {
                    let out = rng.range(1, 2);
                    for way in [direction, -direction] {
                        for _ in 0..out {
                            bench.step(way, &mut rng, true);
                            bench.run(GUARD + rng.range(0, 20));
                            poll(&bench, &mut rng);
                        }
                    }
                }
                // One to three whole detents.
                _ => {
                    let detents = rng.range(1, 3) as i64;
                    for _ in 0..4 * detents {
                        bench.step(direction, &mut rng, true);
                        bench.run(GUARD + rng.range(0, 20));
                        poll(&bench, &mut rng);
                    }
                    detent += direction * detents;
                }
            }
        }
        reported += clicks.turn(bench.read()) as i64;
        assert_eq!(bench.position, 2 + 4 * detent, "back on a detent");
        assert_eq!(bench.read() & 1, 1, "a rest count is odd");
        (reported, detent)
    }

    /// The fold on the real program: the clicks reported add up to the
    /// detents moved, and a nudge that does not reach the next detent adds
    /// nothing.
    #[test]
    fn detents_turned_on_the_model_come_out_as_that_many_clicks() {
        let (reported, detent) = clicks_and_detents_turned(false);
        // Forward lowers the count, so forward is negative until reversed.
        assert_eq!(reported, -detent);
    }

    /// A unit's description names the encoder's two terminals, `a` and `b`,
    /// and the driver counts `a`'s edges by `b`'s level. Written the other
    /// way round, the same shaft making the same moves with the same chatter
    /// reports the same clicks with the opposite sign, and nothing else
    /// changes: a detent is still one click, a nudge is still none, and the
    /// knob still rests on an odd count, which is what the fold takes its
    /// bearings from. So a knob that runs backwards on one board is put right
    /// by swapping the two numbers in that board's description.
    #[test]
    fn swapping_the_two_channels_reverses_the_clicks_and_changes_nothing_else() {
        let (as_wired, detents) = clicks_and_detents_turned(false);
        let (swapped, the_same_detents) = clicks_and_detents_turned(true);
        assert_eq!(detents, the_same_detents, "one shaft, one walk");
        assert_ne!(detents, 0, "a walk that ends where it began shows nothing");
        assert_eq!(as_wired, -detents);
        assert_eq!(swapped, detents);
    }
}

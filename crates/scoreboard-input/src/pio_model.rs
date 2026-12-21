//! A cycle-accurate model of one PIO state machine, for every program in this
//! crate.
//!
//! Everything [`crate::button`] and [`crate::encoder`] claim about their
//! programs is tested on this: the RP2040 instruction set except pin outputs
//! and IRQs, an EXEC latch, a real four-word RX FIFO that can fill, the
//! RP2350's RX status registers, two independent input pins, programs loaded
//! at any origin, and instructions forced by the driver before the machine is
//! enabled. Pins are *driven* by the test (`set_gpio` between `tick`s) rather
//! than described ahead of time, so a run can be as long as a test likes
//! without storing a waveform.
//!
//! Decoding is not this module's: every word goes through
//! [`pio::Instruction::decode`], the assembler crate's own decoder, so an
//! instruction *built at run time* (the encoder assembles a `wait` in its ISR)
//! is checked by the same code that defines the encoding.
//!
//! # The semantics, and where the RP2040 datasheet states them
//!
//! Section and printed page numbers are the RP2040 datasheet's (build fetched
//! 2026-12-20, chapter 3 "PIO").
//!
//! * **`jmp`** (§3.4.2.2, p. 313): delay cycles "always take effect, whether
//!   Condition is true or false"; `x--`/`y--` "always decrement", the branch
//!   "is conditioned on the initial value"; `pin` reads `EXECCTRL_JMP_PIN`,
//!   "independently of the state machine's other input mapping".
//! * **`wait`** (§3.4.3.2, p. 314): "delay cycles begin after the instruction
//!   completes"; source `pin` "is selected by adding Index to the
//!   `PINCTRL_IN_BASE` configuration, modulo 32".
//! * **`in`** (§3.4.4.2, p. 315): "always uses the least significant Bit count
//!   bits of the source data"; the shift count saturates at 32.
//! * **`push`** (§3.4.6.2, p. 316): clears the ISR; without `Block` it "does not
//!   stall on a full RX FIFO ... The FIFO state and contents are unchanged ...
//!   The ISR is still cleared to all-zeroes, and the `FDEBUG_RXSTALL` flag is
//!   set".
//! * **`mov exec`** (§3.4.8.2, p. 318): "has the same behaviour as `OUT EXEC`
//!   ... The MOV itself executes in 1 cycle, and the instruction in Source on
//!   the next cycle. Delay cycles on `MOV EXEC` are ignored, but the executee
//!   may insert delay cycles as normal."
//! * **The program counter** (§3.5.2, p. 322): after an instruction *from
//!   program memory*, a taken `jmp` wins, else `WRAP_TOP` goes to
//!   `WRAP_BOTTOM`, else PC increments and 31 goes to 0. The EXEC'd cycle
//!   "knows to not advance PC" (§3.5.7, p. 331).
//! * **Forced instructions** (§3.5.7, p. 331): executed immediately, "The
//!   program counter does not advance", "Delay cycles are ignored", and one
//!   that stalls is latched "until it completes".
//! * **Which bits execute** (§3.5.7, p. 331): the `OUT EXEC` example "pulls 32
//!   bits of data from the TX FIFO, and executes the lower 16 bits as an
//!   instruction". Modelled as: the low 16 bits execute, the rest are ignored.
//!
//! # What the datasheet does not say outright
//!
//! * That a **`MOV EXEC`'d instruction which stalls is retried from the latch
//!   until it completes**. §3.5.7 says so for instructions written to `INSTR`,
//!   calls it "the same instruction latch used by `OUT EXEC` and `MOV EXEC`",
//!   speaks of "an in-progress instruction there", and §3.4.5.2 puts "no
//!   restrictions on the types of instructions which can be executed by this
//!   mechanism". The model retries. The encoder depends on it.
//! * That the upper 16 bits of an EXEC'd 32-bit value are *ignored* when they
//!   are not zero. Only the example sentence above. Nothing here depends on
//!   it: the encoder shifts a full 32 bits into the ISR before it executes
//!   it, so the upper half of the word is zero.
//!
//! # What is not modelled
//!
//! Side-set, pin outputs, IRQs, autopush and autopull, `mov x, status`, the
//! RP2350-only instructions other than `mov rxfifo[n], isr` (below), the clock
//! divider (one `tick` is one state-machine cycle), and the two-flipflop input
//! synchroniser (§3.5.6.3, p. 330: "two cycles of latency to input sampling", in
//! *system* clocks and equal on every pin). Anything unmodelled panics rather
//! than being skipped.
//!
//! # The RP2350 was read too
//!
//! The RP2350 datasheet (build DS-4, fetched 2026-12-20) carries every sentence
//! quoted above unchanged, in §11.4.2 (p. 803), §11.4.3 (p. 804), §11.4.4,
//! §11.4.6 (p. 807), §11.4.10 (p. 810) and §11.5.7 (p. 824–825). It adds one
//! thing this module models, because the encoder publishes through it: with
//! `SHIFTCTRL_FJOIN_RX_PUT` set, `mov rxfifo[n], isr` writes the ISR to one of
//! four registers the system "can read at any time" (§11.4.8.2, p. 809, which
//! offers "a quadrature decoder program could maintain the current step count
//! in a status register at all times" as its example). The section does not
//! say whether that write clears the ISR, so the model can do either.

use pio::{
    InSource, Instruction, InstructionOperands, JmpCondition, MovDestination, MovOperation,
    MovRxIndex, MovSource, OutDestination, Program, SetDestination, SideSet, WaitSource,
};

/// One PIO block's 32-word instruction memory, and which words are taken.
pub struct Block {
    memory: [u16; 32],
    used: u32,
}

/// Where a program landed. What `embassy_rp::pio::LoadedProgram` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loaded {
    pub origin: u8,
    pub wrap_top: u8,
    pub wrap_bottom: u8,
    /// One bit per instruction-memory address this program occupies.
    pub used: u32,
}

impl Block {
    pub fn new() -> Block {
        Block {
            memory: [0; 32],
            used: 0,
        }
    }

    /// `embassy_rp::pio::Common::try_load_program_at` and
    /// `embassy_rp::relocate`, transcribed: every `jmp` has the origin added to
    /// its address modulo 32, the wrap addresses move with it, and a program
    /// may straddle the end of memory. Nothing else is touched, which is the
    /// point the encoder's run-time-built `wait` rests on.
    pub fn load_at(&mut self, program: &Program<32>, origin: u8) -> Result<Loaded, u8> {
        let mut used = 0u32;
        for index in 0..program.code.len() {
            let address = ((index + origin as usize) % 32) as u8;
            let mask = 1u32 << address;
            if (self.used | used) & mask != 0 {
                return Err(address);
            }
            used |= mask;
        }
        for (index, word) in program.code.iter().enumerate() {
            let address = (index + origin as usize) % 32;
            self.memory[address] = if word & 0b1110_0000_0000_0000 == 0 {
                let target = ((word & 0b1_1111) as u8 + origin) % 32;
                (word & !0b1_1111) | target as u16
            } else {
                *word
            };
        }
        self.used |= used;
        Ok(Loaded {
            origin,
            wrap_top: (program.wrap.source + origin) % 32,
            wrap_bottom: (program.wrap.target + origin) % 32,
            used,
        })
    }

    /// First fit from address 0, as `try_load_program` searches.
    pub fn load(&mut self, program: &Program<32>) -> Loaded {
        let mut origin = 0u8;
        while origin < 32 {
            match self.load_at(program, origin) {
                Ok(loaded) => return loaded,
                Err(address) => origin = address + 1,
            }
        }
        panic!("the program does not fit the block's free instruction memory");
    }

    pub fn words_used(&self) -> u32 {
        self.used.count_ones()
    }
}

/// Where a cycle's instruction came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// Instruction memory, at this address.
    Memory(u8),
    /// The EXEC latch: `mov exec`, `out exec`, or a forced instruction that
    /// stalled.
    Latch,
}

/// What a `push` did this cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    Nothing,
    /// The word entered the RX FIFO.
    Accepted(u32),
    /// A non-blocking push met a full FIFO: the word is gone.
    Dropped(u32),
}

/// One state-machine clock cycle, as it happened.
#[derive(Debug, Clone, Copy)]
pub struct Tick {
    /// The cycle this tick occupied; the first tick is cycle 0.
    pub cycle: u64,
    /// `None` on a delay cycle.
    pub fetch: Option<Fetch>,
    /// The instruction word that ran, if one did.
    pub word: u16,
    /// The instruction did not complete and will be retried.
    pub stalled: bool,
    /// A `jmp x--` ran: `x` changed this cycle.
    pub x_decremented: bool,
    pub pushed: Pushed,
}

enum Outcome {
    Done,
    Jump(u8),
    Stall,
    Exec(u16),
}

/// The per-machine configuration a driver sets: which GPIOs the program sees.
#[derive(Debug, Clone, Copy)]
pub struct Pins {
    /// `PINCTRL_IN_BASE`: what `wait pin 0` and `in pins` start from.
    pub in_base: u8,
    /// `EXECCTRL_JMP_PIN`.
    pub jmp_pin: u8,
}

/// Words in the RX FIFO: the two FIFOs are never joined into one.
const RX_DEPTH: usize = 4;

/// One state machine. `in_shiftdir` is LEFT and autopush/autopull are off,
/// which is how every program in this crate is configured.
#[derive(Clone)]
pub struct Machine {
    memory: [u16; 32],
    loaded: u32,
    wrap_top: u8,
    wrap_bottom: u8,
    pins: Pins,

    pc: u8,
    x: u32,
    y: u32,
    isr: u32,
    osr: u32,
    isr_count: u8,
    osr_count: u8,
    delay: u8,
    latch: Option<u16>,
    gpio: u32,
    rx: heapless::Deque<u32, 8>,
    tx: heapless::Deque<u32, 8>,
    cycle: u64,
    /// `FDEBUG_RXSTALL`: sticky, set by any push that met a full FIFO.
    pub rx_stall: bool,
    /// `SHIFTCTRL_FJOIN_RX_PUT` (RP2350): the RX FIFO's storage is four status
    /// registers. `Some(true)` if writing one also clears the ISR.
    rx_put: Option<bool>,
    status: [u32; 4],
}

impl Machine {
    /// A machine configured for `loaded` with its PC at the program's origin —
    /// where `embassy_rp`'s `set_config` leaves it (`exec_jmp(origin)`) — and
    /// not yet clocked.
    pub fn new(block: &Block, loaded: &Loaded, pins: Pins) -> Machine {
        Machine {
            memory: block.memory,
            loaded: loaded.used,
            wrap_top: loaded.wrap_top,
            wrap_bottom: loaded.wrap_bottom,
            pins,
            pc: loaded.origin,
            x: 0,
            y: 0,
            isr: 0,
            osr: 0,
            isr_count: 0,
            osr_count: 32,
            delay: 0,
            latch: None,
            gpio: 0,
            rx: heapless::Deque::new(),
            tx: heapless::Deque::new(),
            cycle: 0,
            rx_stall: false,
            rx_put: None,
            status: [0; 4],
        }
    }

    /// The common case: a block holding nothing but `program`, at origin 0.
    pub fn alone(program: &Program<32>, pins: Pins) -> Machine {
        let mut block = Block::new();
        let loaded = block.load(program);
        Machine::new(&block, &loaded, pins)
    }

    /// status register and `push` becomes undefined. `clears_isr` chooses the
    /// one thing the datasheet leaves open.
    pub fn join_rx_put(&mut self, clears_isr: bool) {
        self.rx_put = Some(clears_isr);
    }

    /// Overwrite a status register, for a test that has just poked the
    /// register it mirrors.
    pub fn poke_status(&mut self, index: usize, word: u32) {
        self.status[index] = word;
    }

    /// The system reads `RXFx_PUTGETn`.
    pub fn status(&self, index: usize) -> u32 {
        assert!(self.rx_put.is_some(), "only readable with FJOIN_RX_PUT set");
        self.status[index]
    }

    pub fn set_gpio(&mut self, pin: u8, high: bool) {
        if high {
            self.gpio |= 1 << pin;
        } else {
            self.gpio &= !(1 << pin);
        }
    }

    pub fn gpio(&self, pin: u8) -> bool {
        self.gpio & (1 << pin) != 0
    }

    pub fn cycle(&self) -> u64 {
        self.cycle
    }

    pub fn pc(&self) -> u8 {
        self.pc
    }

    pub fn x(&self) -> u32 {
        self.x
    }

    pub fn y(&self) -> u32 {
        self.y
    }

    pub fn isr(&self) -> u32 {
        self.isr
    }

    /// Overwrite `x`, to reach a counter wrap a test could never run to.
    pub fn poke_x(&mut self, value: u32) {
        self.x = value;
    }

    /// Put garbage in every register a driver's init sequence is supposed to
    /// establish, so a test proves the sequence rather than the reset state.
    pub fn scramble(&mut self, seed: u32) {
        self.x = seed ^ 0xDEAD_BEEF;
        self.y = seed.rotate_left(7) ^ 0x1234_5678;
        self.isr = seed.rotate_left(13) ^ 0xFFFF_FFFF;
        self.osr = seed.rotate_left(19) ^ 0x0F0F_F0F0;
        self.isr_count = 32;
        self.osr_count = 0;
    }

    /// The system writes a word to the TX FIFO.
    pub fn tx_push(&mut self, word: u32) {
        self.tx
            .push_back(word)
            .expect("the model's TX FIFO has room");
    }

    /// The system reads the RX FIFO.
    pub fn rx_pull(&mut self) -> Option<u32> {
        self.rx.pop_front()
    }

    pub fn rx_level(&self) -> usize {
        self.rx.len()
    }

    /// The system writes `SMx_INSTR`. Returns `true` if the instruction
    /// stalled and now sits in the EXEC latch.
    pub fn force(&mut self, word: u16) -> bool {
        let instruction = decode(word);
        let mut scratch = Tick {
            cycle: self.cycle,
            fetch: None,
            word,
            stalled: false,
            x_decremented: false,
            pushed: Pushed::Nothing,
        };
        match self.execute(instruction.operands, &mut scratch) {
            Outcome::Done => false,
            Outcome::Jump(address) => {
                self.pc = address;
                false
            }
            Outcome::Exec(next) => {
                self.latch = Some(next);
                false
            }
            Outcome::Stall => {
                self.latch = Some(word);
                true
            }
        }
    }

    /// Force a driver's whole init sequence; none of it may stall.
    pub fn force_all(&mut self, words: &[u16]) {
        for word in words {
            assert!(!self.force(*word), "init instruction {word:#06x} stalled");
        }
    }

    fn level(&self, pin: u8) -> bool {
        self.gpio & (1 << (pin % 32)) != 0
    }

    fn advance_pc(&mut self) {
        self.pc = if self.pc == self.wrap_top {
            self.wrap_bottom
        } else {
            (self.pc + 1) % 32
        };
    }

    /// One state-machine clock cycle.
    pub fn tick(&mut self) -> Tick {
        let mut tick = Tick {
            cycle: self.cycle,
            fetch: None,
            word: 0,
            stalled: false,
            x_decremented: false,
            pushed: Pushed::Nothing,
        };
        self.cycle += 1;
        if self.delay > 0 {
            self.delay -= 1;
            return tick;
        }

        let (word, fetch) = match self.latch.take() {
            Some(word) => (word, Fetch::Latch),
            None => {
                assert!(
                    self.loaded & (1 << self.pc) != 0,
                    "derailed: PC {} is outside the loaded program (cycle {})",
                    self.pc,
                    tick.cycle
                );
                (self.memory[self.pc as usize], Fetch::Memory(self.pc))
            }
        };
        tick.fetch = Some(fetch);
        tick.word = word;
        let instruction = decode(word);
        let from_memory = fetch != Fetch::Latch;

        match self.execute(instruction.operands, &mut tick) {
            Outcome::Stall => {
                tick.stalled = true;
                // From memory the PC simply has not moved; from the latch the
                // instruction has to be put back to be retried.
                if !from_memory {
                    self.latch = Some(word);
                }
            }
            Outcome::Done => {
                if from_memory {
                    self.advance_pc();
                }
                self.delay = instruction.delay;
            }
            Outcome::Jump(address) => {
                self.pc = address;
                self.delay = instruction.delay;
            }
            Outcome::Exec(next) => {
                if from_memory {
                    self.advance_pc();
                }
                // "Delay cycles on MOV EXEC are ignored."
                self.latch = Some(next);
            }
        }
        tick
    }

    /// Run until `cycle`, handing every tick to `on`.
    pub fn run_until(&mut self, cycle: u64, mut on: impl FnMut(&Tick)) {
        while self.cycle < cycle {
            let tick = self.tick();
            on(&tick);
        }
    }

    fn execute(&mut self, operands: InstructionOperands, tick: &mut Tick) -> Outcome {
        match operands {
            InstructionOperands::JMP { condition, address } => {
                let taken = match condition {
                    JmpCondition::Always => true,
                    JmpCondition::XIsZero => self.x == 0,
                    JmpCondition::XDecNonZero => {
                        let taken = self.x != 0;
                        self.x = self.x.wrapping_sub(1);
                        tick.x_decremented = true;
                        taken
                    }
                    JmpCondition::YIsZero => self.y == 0,
                    JmpCondition::YDecNonZero => {
                        let taken = self.y != 0;
                        self.y = self.y.wrapping_sub(1);
                        taken
                    }
                    JmpCondition::XNotEqualY => self.x != self.y,
                    JmpCondition::PinHigh => self.level(self.pins.jmp_pin),
                    JmpCondition::OutputShiftRegisterNotEmpty => self.osr_count < 32,
                };
                if taken {
                    Outcome::Jump(address)
                } else {
                    Outcome::Done
                }
            }
            InstructionOperands::WAIT {
                polarity,
                source,
                index,
                ..
            } => {
                let level = match source {
                    WaitSource::GPIO => self.level(index),
                    WaitSource::PIN => self.level((self.pins.in_base + index) % 32),
                    WaitSource::IRQ | WaitSource::JMPPIN => {
                        panic!("wait source {source:?} is not modelled")
                    }
                };
                if level == (polarity != 0) {
                    Outcome::Done
                } else {
                    Outcome::Stall
                }
            }
            InstructionOperands::IN { source, bit_count } => {
                let value = match source {
                    InSource::PINS => self.gpio.rotate_right(self.pins.in_base as u32),
                    InSource::X => self.x,
                    InSource::Y => self.y,
                    InSource::NULL => 0,
                    InSource::ISR => self.isr,
                    InSource::OSR => self.osr,
                };
                self.isr = if bit_count >= 32 {
                    value
                } else {
                    (self.isr << bit_count) | (value & ((1u32 << bit_count) - 1))
                };
                self.isr_count = (self.isr_count + bit_count).min(32);
                Outcome::Done
            }
            InstructionOperands::OUT {
                destination,
                bit_count,
            } => {
                // `out_shiftdir` RIGHT, the reset default: the low bits leave.
                let value = if bit_count >= 32 {
                    self.osr
                } else {
                    self.osr & ((1u32 << bit_count) - 1)
                };
                self.osr = if bit_count >= 32 {
                    0
                } else {
                    self.osr >> bit_count
                };
                self.osr_count = (self.osr_count + bit_count).min(32);
                match destination {
                    OutDestination::X => self.x = value,
                    OutDestination::Y => self.y = value,
                    OutDestination::NULL => {}
                    OutDestination::ISR => {
                        self.isr = value;
                        self.isr_count = bit_count;
                    }
                    OutDestination::EXEC => return Outcome::Exec(value as u16),
                    OutDestination::PC => return Outcome::Jump((value & 31) as u8),
                    OutDestination::PINS | OutDestination::PINDIRS => {
                        panic!("pin outputs are not modelled")
                    }
                }
                Outcome::Done
            }
            InstructionOperands::PUSH { if_full, block } => {
                assert!(
                    self.rx_put.is_none(),
                    "push is undefined with FJOIN_RX_PUT set (RP2350 §11.4.6.2)"
                );
                if if_full && self.isr_count < 32 {
                    return Outcome::Done;
                }
                if self.rx.len() >= RX_DEPTH {
                    self.rx_stall = true;
                    if block {
                        return Outcome::Stall;
                    }
                    tick.pushed = Pushed::Dropped(self.isr);
                } else {
                    self.rx
                        .push_back(self.isr)
                        .expect("the depth check above leaves room");
                    tick.pushed = Pushed::Accepted(self.isr);
                }
                self.isr = 0;
                self.isr_count = 0;
                Outcome::Done
            }
            InstructionOperands::PULL { if_empty, block } => {
                if if_empty && self.osr_count < 32 {
                    return Outcome::Done;
                }
                match self.tx.pop_front() {
                    Some(word) => self.osr = word,
                    None if block => return Outcome::Stall,
                    // "A nonblocking PULL on an empty FIFO has the same effect
                    // as MOV OSR, X." (§3.4.7.2)
                    None => self.osr = self.x,
                }
                self.osr_count = 0;
                Outcome::Done
            }
            InstructionOperands::MOV {
                destination,
                op,
                source,
            } => {
                let value = match source {
                    MovSource::PINS => self.gpio.rotate_right(self.pins.in_base as u32),
                    MovSource::X => self.x,
                    MovSource::Y => self.y,
                    MovSource::NULL => 0,
                    MovSource::ISR => self.isr,
                    MovSource::OSR => self.osr,
                    MovSource::STATUS => panic!("mov from status is not modelled"),
                };
                let value = match op {
                    MovOperation::None => value,
                    MovOperation::Invert => !value,
                    MovOperation::BitReverse => value.reverse_bits(),
                };
                match destination {
                    MovDestination::X => self.x = value,
                    MovDestination::Y => self.y = value,
                    MovDestination::ISR => {
                        self.isr = value;
                        self.isr_count = 0;
                    }
                    MovDestination::OSR => {
                        self.osr = value;
                        self.osr_count = 0;
                    }
                    // The low 16 bits execute; see the module docs for how far
                    // the datasheet backs "and the rest are ignored".
                    MovDestination::EXEC => return Outcome::Exec(value as u16),
                    MovDestination::PC => return Outcome::Jump((value & 31) as u8),
                    MovDestination::PINS | MovDestination::PINDIRS => {
                        panic!("pin outputs are not modelled")
                    }
                }
                Outcome::Done
            }
            InstructionOperands::SET { destination, data } => {
                match destination {
                    SetDestination::X => self.x = data as u32,
                    SetDestination::Y => self.y = data as u32,
                    SetDestination::PINS | SetDestination::PINDIRS => {
                        panic!("pin outputs are not modelled")
                    }
                }
                Outcome::Done
            }
            InstructionOperands::MOVTORX { fifo_index } => {
                let clears_isr = self
                    .rx_put
                    .expect("mov rxfifo[n], isr is undefined without FJOIN_RX_PUT");
                let index = match fifo_index {
                    MovRxIndex::RXFIFOY => (self.y & 3) as usize,
                    MovRxIndex::RXFIFO0 => 0,
                    MovRxIndex::RXFIFO1 => 1,
                    MovRxIndex::RXFIFO2 => 2,
                    MovRxIndex::RXFIFO3 => 3,
                };
                self.status[index] = self.isr;
                if clears_isr {
                    self.isr = 0;
                    self.isr_count = 0;
                }
                Outcome::Done
            }
            InstructionOperands::IRQ { .. } | InstructionOperands::MOVFROMRX { .. } => {
                panic!("{operands:?} is not modelled")
            }
        }
    }
}

fn decode(word: u16) -> Instruction {
    Instruction::decode(word, SideSet::default())
        .unwrap_or_else(|| panic!("{word:#06x} is not a PIO instruction"))
}

/// A small deterministic generator for test stimulus (xorshift64*), so an
/// irregular run is reproducible without a seed to chase or a dependency.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    pub fn next(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `low..=high`.
    pub fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }

    /// True `numerator` times in `denominator`.
    pub fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.next() % denominator < numerator
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pio::pio_asm;

    const PINS: Pins = Pins {
        in_base: 5,
        jmp_pin: 9,
    };

    /// §3.5.7's own example: a word shifted out of the OSR executes on the
    /// next cycle, and the PC does not advance for it.
    #[test]
    fn out_exec_runs_the_shifted_word_next_cycle_without_advancing_the_pc() {
        let program = pio_asm!(
            "hang:",
            "    jmp hang",
            "execute:",
            "    pull",
            "    out exec, 32",
            "    jmp execute",
        )
        .program;
        let payload = pio_asm!("    mov x, ~null", "    in x, 32", "    push",).program;

        let mut machine = Machine::alone(&program, PINS);
        machine.tick();
        machine.tick();
        assert_eq!(machine.pc(), 0, "sitting in the hang loop");
        // "Force a jump to program location 1."
        assert!(
            !machine.force(
                InstructionOperands::JMP {
                    condition: JmpCondition::Always,
                    address: 1,
                }
                .encode()
            )
        );
        for word in payload.code.iter() {
            machine.tx_push(*word as u32);
        }
        let mut latched = 0;
        machine.run_until(40, |tick| {
            if tick.fetch == Some(Fetch::Latch) {
                latched += 1;
            }
        });
        assert_eq!(latched, 3, "each FIFO word ran once, from the latch");
        assert_eq!(machine.rx_pull(), Some(0xFFFF_FFFF));
        assert_eq!(machine.rx_pull(), None);
    }

    /// The property the encoder is built on: an instruction moved to EXEC that
    /// stalls is retried until it completes, the `mov`'s own delay is dropped,
    /// and execution then continues after the `mov`.
    #[test]
    fn a_stalled_mov_exec_is_retried_and_then_execution_continues_after_the_mov() {
        let program = pio_asm!(
            // "wait 0 pin 0" is 0x2020: 0x20, then the polarity bit, then 0x20
            // in seven bits. y is made 0x20 first.
            "    set y, 1",
            "    mov isr, y",
            "    in null, 5",
            "    mov y, isr",
            "    in y, 8",
            "    in null, 1",
            "    in y, 7",
            ".wrap_target",
            "again:",
            "    mov exec, isr [7]",
            "    jmp x--, again",
            ".wrap",
        )
        .program;
        let built = pio_asm!("    wait 0 pin 0").program.code[0];

        let mut machine = Machine::alone(&program, PINS);
        machine.set_gpio(PINS.in_base, true);
        machine.poke_x(100);
        let mut wait_cycles: heapless::Vec<(u64, bool), 64> = heapless::Vec::new();
        let mut decrement_cycle = None;
        machine.run_until(30, |tick| {
            if tick.fetch == Some(Fetch::Latch) {
                assert_eq!(tick.word, built, "the ISR held exactly `wait 0 pin 0`");
                wait_cycles.push((tick.cycle, tick.stalled)).expect("room");
            }
            if tick.x_decremented && decrement_cycle.is_none() {
                decrement_cycle = Some(tick.cycle);
            }
        });
        // Seven setup instructions, the mov on cycle 7, the wait from cycle 8.
        assert_eq!(wait_cycles[0], (8, true));
        assert!(wait_cycles.iter().all(|(_, stalled)| *stalled));
        assert_eq!(decrement_cycle, None, "nothing runs past a stalled wait");

        machine.set_gpio(PINS.in_base, false);
        let released = machine.cycle();
        machine.run_until(released + 3, |tick| {
            if tick.x_decremented && decrement_cycle.is_none() {
                decrement_cycle = Some(tick.cycle);
            }
        });
        assert_eq!(
            decrement_cycle,
            Some(released + 1),
            "the wait completes on the cycle it sees the level, and the \
             instruction after the mov runs on the next one — the [7] on the \
             mov is not paid"
        );
    }

    #[test]
    fn a_non_blocking_push_to_a_full_fifo_drops_the_word_and_still_clears_the_isr() {
        let program = pio_asm!(
            ".wrap_target",
            "    jmp x--, after",
            "after:",
            "    mov isr, x",
            "    push noblock",
            ".wrap",
        )
        .program;
        let mut machine = Machine::alone(&program, PINS);
        machine.poke_x(10);
        let mut dropped = 0;
        machine.run_until(18, |tick| {
            if let Pushed::Dropped(_) = tick.pushed {
                dropped += 1;
            }
        });
        assert_eq!(machine.rx_level(), 4);
        assert_eq!(dropped, 2);
        assert!(machine.rx_stall, "FDEBUG_RXSTALL");
        assert_eq!(machine.isr(), 0, "cleared by the dropped push too");
        // The FIFO kept the OLDEST four words.
        let mut kept: heapless::Vec<u32, 4> = heapless::Vec::new();
        while let Some(word) = machine.rx_pull() {
            kept.push(word).expect("room");
        }
        assert_eq!(kept.as_slice(), &[9, 8, 7, 6]);
    }

    #[test]
    fn a_blocking_push_stalls_on_a_full_fifo_and_delay_starts_after_it_completes() {
        let program = pio_asm!(".wrap_target", "    push [3]", ".wrap",).program;
        let mut machine = Machine::alone(&program, PINS);
        let mut accepted: heapless::Vec<u64, 8> = heapless::Vec::new();
        let mut record = |tick: &Tick| {
            if let Pushed::Accepted(_) = tick.pushed {
                accepted.push(tick.cycle).expect("room");
            }
        };
        machine.run_until(40, &mut record);
        machine.rx_pull();
        machine.run_until(50, &mut record);
        assert_eq!(
            accepted.as_slice(),
            &[0, 4, 8, 12, 40],
            "four pushes on the four-cycle beat, a stall, and the fifth on \
             the first cycle after the system made room"
        );
    }

    /// Relocation: every origin, including the ones that straddle the end of
    /// instruction memory, runs the same program.
    #[test]
    fn a_program_runs_identically_at_every_origin() {
        let program = pio_asm!(
            "    set x, 3",
            "loop:",
            "    jmp x--, loop",
            ".wrap_target",
            "    in y, 4",
            "    jmp pin, high",
            "    jmp done",
            "high:",
            "    in x, 4",
            "done:",
            "    push",
            ".wrap",
        )
        .program;
        let mut reference: Option<heapless::Vec<(u64, u32), 8>> = None;
        for origin in 0..32u8 {
            let mut block = Block::new();
            let loaded = block.load_at(&program, origin).expect("an empty block");
            let mut machine = Machine::new(&block, &loaded, PINS);
            machine.set_gpio(PINS.jmp_pin, true);
            machine.force(
                InstructionOperands::SET {
                    destination: SetDestination::Y,
                    data: 0b1010,
                }
                .encode(),
            );
            let mut pushes: heapless::Vec<(u64, u32), 8> = heapless::Vec::new();
            machine.run_until(24, |tick| {
                if let Pushed::Accepted(word) = tick.pushed {
                    pushes.push((tick.cycle, word)).expect("room");
                }
            });
            assert_eq!(pushes.len(), 4, "origin {origin}");
            match &reference {
                None => reference = Some(pushes),
                Some(expected) => assert_eq!(&pushes, expected, "origin {origin}"),
            }
        }
    }

    /// What a jump table needs: `in pins` puts the `in_base` pin in bit 0 and
    /// the next pin up in bit 1 (§3.5.6.2), and `mov pc` "causes an
    /// unconditional jump" (§3.4.8.2) to the address in the register.
    #[test]
    fn in_pins_starts_at_in_base_and_mov_pc_dispatches_on_it() {
        let program = pio_asm!(
            ".origin 0",
            "    jmp read",
            "    jmp base_only",
            "    jmp upper_only",
            "    jmp read",
            ".wrap_target",
            "read:",
            "    mov isr, null",
            "    in pins, 2",
            "    mov pc, isr",
            "base_only:",
            "    set x, 1",
            "    jmp read",
            "upper_only:",
            "    set x, 2",
            ".wrap",
        )
        .program;
        assert_eq!(program.origin, Some(0));
        let mut machine = Machine::alone(&program, PINS);
        machine.run_until(10, |_| {});
        assert_eq!(machine.x(), 0);
        machine.set_gpio(PINS.in_base, true);
        machine.run_until(20, |_| {});
        assert_eq!(machine.x(), 1);
        machine.set_gpio(PINS.in_base, false);
        machine.set_gpio(PINS.in_base + 1, true);
        machine.run_until(30, |_| {});
        assert_eq!(machine.x(), 2);
        // A pin below in_base is not in the two bits read.
        machine.set_gpio(PINS.in_base + 1, false);
        machine.set_gpio(PINS.in_base - 1, true);
        // Let a dispatch already in flight finish before marking x.
        machine.run_until(40, |_| {});
        machine.poke_x(7);
        machine.run_until(50, |_| {});
        assert_eq!(machine.x(), 7);
    }

    #[test]
    fn two_programs_cannot_overlap_and_a_full_block_is_refused() {
        let ten = pio_asm!(
            "nop", "nop", "nop", "nop", "nop", "nop", "nop", "nop", "nop", "nop",
        )
        .program;
        let mut block = Block::new();
        assert_eq!(block.load(&ten).origin, 0);
        assert_eq!(block.load(&ten).origin, 10);
        assert_eq!(block.load(&ten).origin, 20);
        assert_eq!(block.words_used(), 30);
        assert!(block.load_at(&ten, 25).is_err());
    }
}

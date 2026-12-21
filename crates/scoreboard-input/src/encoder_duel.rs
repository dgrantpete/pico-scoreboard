//! The original jump-table encoder against the ten-instruction one that
//! replaced it, on identical signals.
//!
//! `firmware/src/lib/rotary_encoder.py`'s program is re-assembled here, for
//! tests only, and run beside [`crate::encoder`]'s on the same two pins. The
//! question is whether the new one keeps the old program's resistance to
//! chatter.
//!
//! # What both programs are
//!
//! Each is a *path follower*. Every single-bit change of the pin pair is a
//! quarter step one way or the other round the Gray cycle, and the count is
//! where that path has got to. The table program counts all four quarter
//! steps; the encoder counts the two that are edges of A. So as long as each
//! sees the changes in the order they happened:
//!
//! ```text
//! new = floor(old / 2) + constant      (A on the table's base pin)
//! new = floor(-old / 2) + constant     (A on its base + 1 pin)
//! ```
//!
//! — the old count with its lowest bit dropped. The tests below hold both
//! programs to the path, and so to each other, through bounce, brief opens on
//! the steady channel, bursts on both channels at once and pulses on B that
//! span an edge of A, with every pair of edges at least 16 cycles apart.
//!
//! Following the path is not the same as following the shaft. Chatter on both
//! channels at once can walk the path a whole cycle round with the shaft
//! still, and a pulse on B that spans an edge of A turns one quarter step
//! forward into three back. Both programs then end a whole cycle from where
//! the shaft is — the same whole cycle.
//!
//! # Where they differ: two changes too close together
//!
//! * The **table** reads both pins once per loop: every 5 cycles when idle,
//!   and not for 8 or 11 cycles after it has counted. Two changes between two
//!   reads arrive as a two-bit jump, which the table ignores. It then stands
//!   half a cycle out and settles on the next change: correctly if that change
//!   undoes one of the two (a pulse ending, the shaft reversing), a whole cycle
//!   out if the shaft carries on.
//! * The **encoder** reads B once, the cycle after it sees A's edge. A
//!   change on B up to one cycle *after* A's edge is taken as having come
//!   first, and the edge is counted the wrong way at once and for good. A
//!   change on B *before* A's edge, however close, is always read correctly.
//!   When A's own edges come closer together than the encoder's pass, its
//!   read of B is late by up to the rest of that pass.
//!
//! So neither is a subset of the other, and the tests pin one waveform each
//! way: a pulse on B starting the cycle after an edge of A (table right,
//! encoder a cycle out), and two real quarter steps two to four cycles apart
//! with the shaft carrying on (encoder right, table a cycle out).
//!
//! Measured in state-machine cycles, the blind spots are: for the table, two
//! changes 0 to 4 cycles apart in either order from rest (in 5, 4, 3, 2, 1 of
//! its five loop phases), and up to 10 apart just after an increment; for the
//! encoder, B moving 0 or 1 cycles after A from rest (always), and up to 11
//! after when A has just bounced inside its pass. In whole noisy walks both
//! keep to the path with every edge 10 cycles from the next, and neither does
//! at 9.

extern crate std;

use pio::{InstructionOperands, JmpCondition, Program, pio_asm};

use crate::encoder;
use crate::encoder::bench::{Channel, levels};
use crate::pio_model::{Block, Machine, Pins, Rng};

/// `rotary_encoder.py`'s program, instruction for instruction, without the
/// five `nop`s that pad it to 32 words (they are after the wrap and never run;
/// they are there to force it to load at address 0, which `.origin` does here).
///
/// The table is indexed by the count's two lowest bits and the two pins, so
/// the count itself is the "previous state": its low bits always name the pin
/// state it believes in — 0 for both high, 1 for base high only, 2 for both
/// low, 3 for base + 1 high only.
fn table_program() -> Program<32> {
    pio_asm!(
        ".origin 0",
        "    jmp read",      // 00 00
        "    jmp increment", // 00 01
        "    jmp decrement", // 00 10
        "    jmp read",      // 00 11
        "    jmp increment", // 01 00
        "    jmp read",      // 01 01
        "    jmp read",      // 01 10
        "    jmp decrement", // 01 11
        "    jmp read",      // 10 00
        "    jmp decrement", // 10 01
        "    jmp increment", // 10 10
        "    jmp read",      // 10 11
        "    jmp decrement", // 11 00
        "    jmp read",      // 11 01
        "    jmp read",      // 11 10
        "    jmp increment", // 11 11
        ".wrap_target",
        "read:",
        "    mov isr, null",
        "    in x, 2",
        "    in pins, 2",
        "    mov pc, isr",
        "increment:",
        "    mov x, ~x",
        "    jmp x--, post_increment",
        "post_increment:",
        "    mov x, ~x",
        "    jmp update",
        "decrement:",
        "    jmp x--, update",
        "update:",
        "    mov isr, x",
        "    push noblock",
        ".wrap",
    )
    .program
}

/// The table program's base pin; its second pin is the next one up.
const BASE: u8 = 6;

/// How long the pins are left alone before a count is read: longer than either
/// program takes to finish with the last edge.
const QUIET: u64 = 40;

fn other(channel: Channel) -> Channel {
    match channel {
        Channel::A => Channel::B,
        Channel::B => Channel::A,
    }
}

/// Where a pin state sits on the Gray cycle.
fn phase_of(a: bool, b: bool) -> i64 {
    match (a, b) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    }
}

/// Both programs on one pair of signals.
struct Duel {
    old: Machine,
    new: Machine,
    /// A is wired to the table program's base + 1 pin instead of its base pin.
    swapped: bool,
    a: bool,
    b: bool,
    /// Where the path has got to: every single-bit change is one quarter step.
    path: i64,
    /// Where the shaft is: steps only, whatever the noise did.
    ideal: i64,
    last_edge: Option<u64>,
    shortest_gap: u64,
    edges: u64,
    /// The old count minus what the path says it should be, once the table
    /// has synchronised.
    old_offset: i64,
    /// The same for the new count.
    new_offset: i64,
}

impl Duel {
    /// Both machines started as their drivers start them — the encoder by
    /// its start-up sequence, the table program with `x` at zero as
    /// `rotary_encoder.py` leaves it — then one clean turn forward so the
    /// table has seen a state it recognises, and the offsets taken.
    fn new(position: i64, swapped: bool) -> Duel {
        let (a, b) = levels(position);
        let mut block = Block::new();
        let loaded = block.load_at(&table_program(), 0).expect("an empty block");
        let old = Machine::new(
            &block,
            &loaded,
            Pins {
                in_base: BASE,
                jmp_pin: BASE,
            },
        );
        let mut new = Machine::alone(
            &encoder::program(),
            Pins {
                in_base: BASE,
                jmp_pin: BASE + 1,
            },
        );
        new.join_rx_put(false);
        new.force_all(&encoder::start(0, a));

        let mut duel = Duel {
            old,
            new,
            swapped,
            a: !a,
            b: !b,
            path: position,
            ideal: position,
            last_edge: None,
            shortest_gap: u64::MAX,
            edges: 0,
            old_offset: 0,
            new_offset: 0,
        };
        // Drive the real levels onto both machines' pins.
        duel.a = a;
        duel.b = b;
        duel.drive();
        duel.run(QUIET);
        for _ in 0..4 {
            duel.ideal += 1;
            let (a, _) = levels(duel.ideal);
            let moving = if a != duel.a { Channel::A } else { Channel::B };
            duel.toggle(moving);
            duel.run(QUIET);
        }
        duel.old_offset = duel.old_count() - duel.old_sign() * duel.path;
        duel.new_offset = duel.new_count() + (duel.path + 1).div_euclid(2);
        duel.last_edge = None;
        duel.shortest_gap = u64::MAX;
        duel.edges = 0;
        duel
    }

    fn drive(&mut self) {
        let (old_a, old_b) = if self.swapped {
            (BASE + 1, BASE)
        } else {
            (BASE, BASE + 1)
        };
        self.old.set_gpio(old_a, self.a);
        self.old.set_gpio(old_b, self.b);
        self.new.set_gpio(BASE, self.a);
        self.new.set_gpio(BASE + 1, self.b);
    }

    /// Which way the table program counts as the path advances.
    fn old_sign(&self) -> i64 {
        if self.swapped { 1 } else { -1 }
    }

    fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.old.tick();
            self.new.tick();
            while self.old.rx_pull().is_some() {}
            while self.new.rx_pull().is_some() {}
        }
    }

    /// One single-bit change.
    fn toggle(&mut self, channel: Channel) {
        let before = phase_of(self.a, self.b);
        match channel {
            Channel::A => self.a = !self.a,
            Channel::B => self.b = !self.b,
        }
        self.path += match (phase_of(self.a, self.b) - before).rem_euclid(4) {
            1 => 1,
            3 => -1,
            other => unreachable!("a single-bit change moved the phase by {other}"),
        };
        let now = self.old.cycle();
        if let Some(last) = self.last_edge {
            self.shortest_gap = self.shortest_gap.min(now - last);
        }
        self.last_edge = Some(now);
        self.edges += 1;
        self.drive();
    }

    fn old_count(&self) -> i64 {
        self.old.x() as i32 as i64
    }

    fn new_count(&self) -> i64 {
        encoder::count(self.new.x()) as i64
    }

    /// How far the table program's count is from the path, in quarter steps.
    fn old_error(&self) -> i64 {
        self.old_sign() * (self.old_count() - self.old_offset) - self.path
    }

    /// The same for the encoder: it counts half as many, the other way.
    fn new_error(&self) -> i64 {
        let on_path = self.new_offset - (self.path + 1).div_euclid(2);
        -2 * (self.new_count() - on_path)
    }

    /// Whether `new == floor((sign * old + k) / 2)` right now.
    fn related_by(&self, k: i64) -> bool {
        self.new_count() == (-self.old_sign() * self.old_count() + k).div_euclid(2)
    }
}

/// What a walk did, for the report.
#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    steps: u32,
    edges: u64,
    clean: u32,
    bounced: u32,
    spanned: u32,
    overlapped: u32,
    slid: u32,
    stray_pulses: u32,
    /// Quiet points at which the path was whole cycles from the shaft.
    off_the_shaft: u32,
    furthest_off: i64,
    shortest_gap: u64,
}

/// How a walk went for each program.
struct Walked {
    tally: Tally,
    old_followed: bool,
    new_followed: bool,
    /// The values of `k` that satisfied the relation at every quiet point.
    k: heapless::Vec<i64, 2>,
}

/// Pairs of edges in a burst: usually one to three, one time in five up to
/// fifteen — so bursts run from 2 or 3 edges to 30 or 31.
fn pairs(rng: &mut Rng) -> u64 {
    if rng.chance(1, 5) {
        rng.range(4, 15)
    } else {
        rng.range(1, 3)
    }
}

/// A random walk of quarter steps in which no two edges, on either channel,
/// are closer than `spacing` cycles — and half of them are exactly that close.
///
/// Each step is one of: a clean edge; a bounce burst on the moving channel; a
/// pulse on the steady channel that spans the moving channel's edge; bursts on
/// both channels interleaved; a burst on the steady channel and then the edge.
/// One quiet point in eight is followed by a stray pulse on either channel.
/// The direction reverses one step in four, so at every phase.
///
/// With `strict`, the first quiet point at which either program has left the
/// path panics with the step's exact waveform.
fn walk(start: i64, swapped: bool, steps: u32, spacing: u64, seed: u64, strict: bool) -> Walked {
    let mut rng = Rng::new(seed);
    let mut duel = Duel::new(start, swapped);
    let mut tally = Tally::default();
    let mut old_followed = true;
    let mut new_followed = true;
    let mut k: Option<heapless::Vec<i64, 2>> = None;
    let mut direction = 1;
    // The edges of the current step: (channel, cycle).
    let mut waveform: heapless::Vec<(Channel, u64), 96> = heapless::Vec::new();

    for step in 0..steps {
        waveform.clear();
        let mut edge = |duel: &mut Duel, rng: &mut Rng, channel: Channel| {
            let gap = if rng.chance(1, 2) {
                spacing
            } else {
                spacing + rng.range(1, 40)
            };
            duel.run(gap);
            duel.toggle(channel);
            let _ = waveform.push((channel, duel.old.cycle()));
        };

        if rng.chance(1, 8) {
            let channel = if rng.chance(1, 2) {
                Channel::A
            } else {
                Channel::B
            };
            edge(&mut duel, &mut rng, channel);
            edge(&mut duel, &mut rng, channel);
            tally.stray_pulses += 1;
        }

        if rng.chance(1, 4) {
            direction = -direction;
        }
        duel.ideal += direction;
        let (a, _) = levels(duel.ideal);
        let moving = if a != duel.a { Channel::A } else { Channel::B };
        let steady = other(moving);
        match rng.range(0, 19) {
            0..=5 => {
                edge(&mut duel, &mut rng, moving);
                tally.clean += 1;
            }
            6..=10 => {
                for _ in 0..1 + 2 * pairs(&mut rng) {
                    edge(&mut duel, &mut rng, moving);
                }
                tally.bounced += 1;
            }
            11..=13 => {
                edge(&mut duel, &mut rng, steady);
                edge(&mut duel, &mut rng, moving);
                edge(&mut duel, &mut rng, steady);
                tally.spanned += 1;
            }
            14..=16 => {
                let mut on_moving = 1 + 2 * pairs(&mut rng);
                let mut on_steady = 2 * pairs(&mut rng);
                while on_moving + on_steady > 0 {
                    if rng.range(1, on_moving + on_steady) <= on_moving {
                        edge(&mut duel, &mut rng, moving);
                        on_moving -= 1;
                    } else {
                        edge(&mut duel, &mut rng, steady);
                        on_steady -= 1;
                    }
                }
                tally.overlapped += 1;
            }
            _ => {
                for _ in 0..2 * pairs(&mut rng) {
                    edge(&mut duel, &mut rng, steady);
                }
                edge(&mut duel, &mut rng, moving);
                tally.slid += 1;
            }
        }
        duel.run(QUIET + rng.range(0, 16));
        tally.steps += 1;

        // The pins are where the shaft is; the path may be whole cycles away.
        assert_eq!((duel.a, duel.b), levels(duel.ideal));
        let off = duel.path - duel.ideal;
        assert_eq!(off.rem_euclid(4), 0);
        if off != 0 {
            tally.off_the_shaft += 1;
            tally.furthest_off = tally.furthest_off.max(off.abs() / 4);
        }

        let (old_error, new_error) = (duel.old_error(), duel.new_error());
        if strict {
            assert!(
                old_error == 0 && new_error == 0,
                "step {step} from start {start}: table {old_error} and encoder {new_error} \
                 quarter steps off the path after (channel, cycle) {waveform:?}"
            );
        }
        old_followed &= old_error == 0;
        new_followed &= new_error == 0;
        if !old_followed && !new_followed {
            break;
        }
        if old_followed && new_followed {
            let candidates = k.get_or_insert_with(|| {
                let base = 2 * duel.new_count() + duel.old_sign() * duel.old_count();
                [base, base + 1].into_iter().collect()
            });
            candidates.retain(|k| duel.related_by(*k));
            if strict {
                assert!(!candidates.is_empty(), "step {step}: no k fits any more");
            }
        }
    }
    tally.edges = duel.edges;
    tally.shortest_gap = duel.shortest_gap;
    Walked {
        tally,
        old_followed,
        new_followed,
        k: k.unwrap_or_default(),
    }
}

#[test]
fn the_table_program_is_the_original_listing() {
    let program = table_program();
    assert_eq!(program.code.len(), 27);
    assert_eq!(program.origin, Some(0));
    assert_eq!((program.wrap.target, program.wrap.source), (16, 26));
    // read, increment and decrement are at 16, 20 and 24.
    let targets: heapless::Vec<u8, 16> = program.code[..16]
        .iter()
        .map(|word| match InstructionOperands::decode(*word) {
            Some(InstructionOperands::JMP {
                condition: JmpCondition::Always,
                address,
            }) => address,
            other => panic!("table entry {other:?}"),
        })
        .collect();
    assert_eq!(
        targets.as_slice(),
        &[
            16, 20, 24, 16, 20, 16, 16, 24, 16, 24, 20, 16, 24, 16, 16, 20
        ]
    );
}

/// The relation, over 25,000 noisy quarter steps from one start phase. Four
/// of these make the 100,000; they are separate tests so they run side by
/// side.
fn relation_from(start: i64) {
    let walked = walk(
        start,
        false,
        25_000,
        16,
        0xD0E1_0000 + ((start as u64) << 8),
        true,
    );
    let tally = walked.tally;
    assert!(walked.old_followed && walked.new_followed);
    assert!(tally.shortest_gap >= 16);
    assert_eq!(walked.k.len(), 1, "exactly one k fits: {:?}", walked.k);
    std::println!("duel: start {start}: k = {}, {tally:?}", walked.k[0]);
    // k is even: the relation is new = floor(old / 2) + k / 2.
    assert_eq!(walked.k[0].rem_euclid(4), 2);
    assert!(tally.overlapped > 3_000 && tally.spanned > 3_000 && tally.bounced > 5_000);
    assert!(tally.off_the_shaft > 1_000, "the path did leave the shaft");
}

#[test]
fn the_candidate_is_the_table_count_halved_through_25000_noisy_steps_from_phase_0() {
    relation_from(0);
}

#[test]
fn the_candidate_is_the_table_count_halved_through_25000_noisy_steps_from_phase_1() {
    relation_from(1);
}

#[test]
fn the_candidate_is_the_table_count_halved_through_25000_noisy_steps_from_phase_2() {
    relation_from(2);
}

#[test]
fn the_candidate_is_the_table_count_halved_through_25000_noisy_steps_from_phase_3() {
    relation_from(3);
}

/// The same with A on the table program's other pin: the sign of the relation
/// flips and nothing else changes.
#[test]
fn with_the_pins_the_other_way_round_the_relation_changes_sign() {
    for start in 0..4 {
        let walked = walk(
            start,
            true,
            5_000,
            16,
            0x5A9_0000 + ((start as u64) << 8),
            true,
        );
        assert!(walked.old_followed && walked.new_followed);
        assert_eq!(walked.k.len(), 1);
        assert_eq!(walked.k[0].rem_euclid(4), 2);
    }
}

/// What follows the pair of edges under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follow {
    Nothing,
    /// A third quarter step the same way: the shaft is turning.
    CarryOn,
    /// The second edge is taken back: it was a pulse.
    Undo,
}

/// Two quarter steps the same way, `gap` cycles apart: `first` moves, then the
/// other channel. From rest at `position`, with the table program's 5-cycle
/// idle loop at `phase`. Returns how far each program ends from the path, in
/// quarter steps, once whatever follows has happened and the pins are quiet.
fn pair(position: i64, phase: u64, first: Channel, gap: u64, follow: Follow) -> (i64, i64) {
    let mut duel = Duel::new(position, false);
    duel.run(phase);
    duel.toggle(first);
    duel.run(gap);
    duel.toggle(other(first));
    duel.run(QUIET);
    match follow {
        Follow::Nothing => {}
        Follow::CarryOn => duel.toggle(first),
        Follow::Undo => duel.toggle(other(first)),
    }
    duel.run(QUIET);
    (duel.old_error(), duel.new_error())
}

/// `first` moves, comes back `back` cycles later, and `gap` cycles after that
/// the other channel moves; then the shaft carries on that way.
fn bounce_then(position: i64, phase: u64, first: Channel, back: u64, gap: u64) -> (i64, i64) {
    let mut duel = Duel::new(position, false);
    duel.run(phase);
    duel.toggle(first);
    duel.run(back);
    duel.toggle(first);
    duel.run(gap);
    duel.toggle(other(first));
    duel.run(QUIET);
    duel.toggle(first);
    duel.run(QUIET);
    (duel.old_error(), duel.new_error())
}

/// Over every start position and every phase of the table's idle loop (20
/// cases): how many left each program off the path, and by how much.
fn spread(run: impl Fn(i64, u64) -> (i64, i64)) -> ((u32, i64), (u32, i64)) {
    let mut old = (0, 0);
    let mut new = (0, 0);
    for position in 0..4 {
        for phase in 0..5 {
            let (old_error, new_error) = run(position, phase);
            if old_error != 0 {
                old = (old.0 + 1, old_error.abs());
            }
            if new_error != 0 {
                new = (new.0 + 1, new_error.abs());
            }
        }
    }
    (old, new)
}

/// The lead's own case: a pulse on B that begins before an edge of A and ends
/// after it, with room on both sides. One quarter step of the shaft becomes
/// three the other way on the path. Both programs follow the path, so both
/// end one whole cycle from the shaft, the same way: 4 old counts, 2 new.
#[test]
fn a_pulse_on_b_spanning_an_edge_of_a_costs_both_the_same_whole_cycle() {
    for position in 0..4 {
        for gap in [16, 23, 40] {
            let mut clean = Duel::new(position, false);
            let mut noisy = Duel::new(position, false);
            clean.run(gap);
            clean.toggle(Channel::A);
            clean.run(gap + QUIET);

            noisy.toggle(Channel::B);
            noisy.run(gap);
            noisy.toggle(Channel::A);
            noisy.run(gap);
            noisy.toggle(Channel::B);
            noisy.run(QUIET);

            assert_eq!((noisy.a, noisy.b), (clean.a, clean.b), "the same pins");
            assert_eq!(
                (noisy.old_error(), noisy.new_error()),
                (0, 0),
                "on the path"
            );
            let lost = noisy.path - clean.path;
            assert_eq!(lost.abs(), 4, "position {position}");
            assert_eq!(noisy.old_count() - clean.old_count(), -lost);
            assert_eq!(noisy.new_count() - clean.new_count(), -lost / 2);
        }
    }
}

/// Chatter on both channels at once, each edge in the clear: A, B, A, B. The
/// pins end where they began and the shaft has not moved, but the path has
/// been once round, and both counts went with it.
#[test]
fn chatter_on_both_channels_at_once_walks_both_counts_a_whole_cycle() {
    for position in 0..4 {
        for first in [Channel::A, Channel::B] {
            let mut duel = Duel::new(position, false);
            let (old, new) = (duel.old_count(), duel.new_count());
            for channel in [first, other(first), first, other(first)] {
                duel.run(16);
                duel.toggle(channel);
            }
            duel.run(QUIET);
            assert_eq!((duel.a, duel.b), levels(position));
            assert_eq!((duel.old_error(), duel.new_error()), (0, 0));
            let round = duel.path - (position + 4);
            assert_eq!(round.abs(), 4);
            assert_eq!(duel.old_count() - old, -round);
            assert_eq!(duel.new_count() - new, -round / 2);
        }
    }
}

/// The ambiguity windows, measured. Two quarter steps the same way, the
/// second on the other channel `gap` cycles after the first, from rest, over
/// every start position and every phase of the table's idle loop (20 cases).
#[test]
fn two_changes_close_together_each_program_has_its_own_blind_spot() {
    for first in [Channel::A, Channel::B] {
        for gap in 0..=16u64 {
            let cases =
                |follow| spread(|position, phase| pair(position, phase, first, gap, follow));
            let (old_alone, new_alone) = cases(Follow::Nothing);
            let (old_on, new_on) = cases(Follow::CarryOn);
            let (old_undone, new_undone) = cases(Follow::Undo);

            // The table: blind when both changes fall between two reads,
            // which they do in 5 − gap of the 5 phases, in either order.
            let missed = 4 * 5u32.saturating_sub(gap as u32);
            if missed > 0 {
                // A two-bit jump: ignored, half a cycle out ...
                assert_eq!(old_alone, (missed, 2), "{first:?} first, gap {gap}");
                // ... then a whole cycle out if the shaft carries on ...
                assert_eq!(old_on, (missed, 4), "{first:?} first, gap {gap}");
            } else {
                assert_eq!(
                    (old_alone.0, old_on.0),
                    (0, 0),
                    "{first:?} first, gap {gap}"
                );
            }
            // ... and right if the second change is taken back.
            assert_eq!(old_undone.0, 0, "{first:?} first, gap {gap}");

            // The encoder: blind only to B moving 0 or 1 cycles after A,
            // in every case, by a whole cycle, at once and whatever follows.
            let expected = if first == Channel::A && gap <= 1 {
                (20, 4)
            } else {
                (0, 0)
            };
            assert_eq!(new_alone, expected, "{first:?} first, gap {gap}");
            assert_eq!(new_on, expected, "{first:?} first, gap {gap}");
            assert_eq!(new_undone, expected, "{first:?} first, gap {gap}");
        }
    }
}

/// The table right and the encoder wrong, as one waveform: A moves, and on
/// the next cycle a pulse begins on B that lasts 40 cycles. The table sees a
/// two-bit jump, waits, and counts A's step when the pulse ends. The encoder
/// read B during the pulse and counted A's step backwards.
#[test]
fn a_pulse_on_b_beginning_the_cycle_after_as_edge_fools_only_the_candidate() {
    for delay in [0, 1] {
        let (old, new) =
            spread(|position, phase| pair(position, phase, Channel::A, delay, Follow::Undo));
        assert_eq!(old.0, 0, "the table is right in all 20 cases");
        assert_eq!(new, (20, 4), "the encoder is a whole cycle out in all 20");
    }
    // Two cycles after, and the encoder has already read B.
    let (old, new) = spread(|position, phase| pair(position, phase, Channel::A, 2, Follow::Undo));
    assert_eq!((old.0, new.0), (0, 0));
}

/// The encoder right and the table wrong: two real quarter steps three
/// cycles apart, and the shaft carries on. In two phases of five the table
/// reads once before and once after the pair, ignores the jump, and then
/// takes the third step for one step back: a whole cycle lost. And B moving
/// just *before* A, which the encoder always reads correctly.
#[test]
fn two_real_steps_a_few_cycles_apart_fool_only_the_table() {
    for first in [Channel::A, Channel::B] {
        let (old, new) = spread(|position, phase| pair(position, phase, first, 3, Follow::CarryOn));
        assert_eq!(old, (8, 4), "{first:?} first");
        assert_eq!(new.0, 0, "{first:?} first");
    }
    for gap in [0, 1] {
        let (old, new) =
            spread(|position, phase| pair(position, phase, Channel::B, gap, Follow::CarryOn));
        assert_eq!(old, (4 * (5 - gap as u32), 4));
        assert_eq!(new.0, 0);
    }
}

/// With edges crowding, both blind spots grow, because both programs are busy
/// for a while after they count. `first` moves and comes back `back` cycles
/// later — one bounce — and the other channel moves `gap` after that.
///
/// The table does not read the pins for 11 cycles after an increment, so the
/// bounce's return and the other channel's change can be up to 10 apart and
/// still arrive together. The encoder's pass is 11 cycles, so when A's
/// return comes inside it, B is read up to 12 cycles after the first edge.
#[test]
fn right_after_a_count_the_blind_spots_are_ten_and_eleven_cycles() {
    for first in [Channel::A, Channel::B] {
        for back in 1..=16u64 {
            let mut old_gaps = 0u32;
            let mut new_gaps = 0u32;
            for gap in 0..=20 {
                let (old, new) =
                    spread(|position, phase| bounce_then(position, phase, first, back, gap));
                old_gaps |= ((old.0 > 0) as u32) << gap;
                new_gaps |= ((new.0 > 0) as u32) << gap;
            }
            // Every gap from 0 up to the widest, in either order.
            let old_widest = (15 - back.max(5) as i64).max(4);
            assert_eq!(
                old_gaps,
                (2 << old_widest) - 1,
                "{first:?} first, back {back}"
            );

            let expected = match (first, back) {
                // B bouncing before A moves: the encoder is never wrong.
                (Channel::B, _) => 0,
                // Back the very next cycle: with B moving on that same cycle
                // both of A's edges are read with the new B and cancel.
                (Channel::A, 1) => ((2 << 11) - 1) & !1,
                (Channel::A, _) => (2u32 << (12 - back as i64).max(1)) - 1,
            };
            assert_eq!(new_gaps, expected, "{first:?} first, back {back}");
        }
    }
}

/// How close together a whole noisy walk's edges can be. The same walks as
/// the relation tests, with every gap at least `spacing` and half of them
/// exactly that: both programs keep to the path at 10, 11 and 12 cycles, and
/// both have left it by the end at 9 and at 8.
#[test]
fn both_keep_to_the_path_down_to_ten_cycles_between_edges() {
    for spacing in 8..=12u64 {
        let mut old_followed = true;
        let mut new_followed = true;
        for start in 0..4 {
            let seed = 0x5BAC_0000 + ((start as u64) << 8);
            let walked = walk(start, false, 4_000, spacing, seed, false);
            old_followed &= walked.old_followed;
            new_followed &= walked.new_followed;
        }
        assert_eq!(
            (old_followed, new_followed),
            (spacing >= 10, spacing >= 10),
            "spacing {spacing}"
        );
    }
}

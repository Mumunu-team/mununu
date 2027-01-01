//! mununu#1448 — three-valued simulation of a BTOR2 model, bit by bit.
//!
//! A bit is 0, 1 or unknown. One pass over the model in declaration order gives every node the
//! bits that are the same whatever the unknown ones are ([`Sim::eval`]); the `next` lines give
//! the registers of the following cycle ([`Sim::step`]). Repeated from a start state until the
//! state stops changing ([`Sim::settle`]), it is the reset phase of a run: the declared reset
//! held at its active level, the pinned inputs at their values, every other input unknown.
//!
//! mununu#1466 — a memory (an array-sorted state) of at most [`MEMORY_ENTRIES`] words is a
//! register of the simulation too, its words side by side: a `read` at a known address is the
//! word, at an unknown one the join of the words it may name; a `write` at a known address
//! replaces the word, at an unknown one joins the data into each word it may name. A larger
//! memory is not simulated ([`Sim::memories_outside`]): its words, and what reads them, are
//! unknown.
//!
//! This is what the established formal tools do with a declared reset. Cadence's FMCAD'22
//! tutorial on JasperGold (slides 34 to 36) says it in these words: "ternary
//! simulation can be used to derive an over approximate set of initial states", "Initial state
//! values and inputs not specified in the sequence are taken as ternary X", "Any X in the
//! simulated end state is treated as free value (input) for the formal Model Checking
//! problem". The OpenTitan VC Formal script declares the reset and the constants and then runs
//! `sim_run -stable` and `sim_save_reset`. One difference, kept on purpose: a declaration
//! initializer is a start value here (yosys writes it as an `init` line), where the tutorial
//! starts every register at X.
//!
//! engine: none. A constant propagation over the BTOR2 operand DAG, one pass per simulated
//! cycle; role: construction of the start state and of the facts the held-in-reset guard
//! reads. It starts no search and decides no property.

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Op, Operand, Sort};
use crate::adapter::btor2::bit_blast::{eval_const_value, eval_op_on};
use crate::adapter::btor2::bv::Bv;
use num_bigint::BigUint;
use std::collections::HashMap;

/// A bit that is 0.
pub(crate) const B0: u8 = 0;
/// A bit that is 1.
pub(crate) const B1: u8 = 1;
/// A bit that may be either.
pub(crate) const BX: u8 = 2;
/// A bit no run has given a value yet: the start of [`Sim::closed_from_nothing`] only. Joined
/// with a value it is that value.
pub(crate) const BN: u8 = 3;

/// The bits of one node, least significant first.
pub(crate) type Word = Vec<u8>;

/// The reset cycles simulated exactly before the bits still changing are left unknown.
pub(crate) const SETTLE_CYCLES: usize = 64;

/// The passes of the widening that follows; past it every register is left unknown.
const WIDEN_PASSES: usize = 256;

/// The passes that follow the widening, each one step of the model from the widened state
/// ([`Sim::settle`]): a register behind one that got its value in the last exact cycles gets
/// its own.
const NARROW_PASSES: usize = SETTLE_CYCLES;

/// The most bits of registers that run on their own that [`Sim::settle_from_any`] simulates
/// value by value: a divider with a longer period does not tick within [`SETTLE_CYCLES`].
pub(crate) const SPLIT_BITS: u32 = 6;

/// The largest model, in lines, [`Sim::settle_from_any`] simulates value by value.
const SPLIT_LINES: usize = 4_000;

/// The most words of a memory the simulation follows (mununu#1466); a larger one is outside
/// it ([`Sim::memories_outside`]).
pub(crate) const MEMORY_ENTRIES: usize = 256;

/// The most bits of a simulated memory, all its words together.
const MEMORY_BITS: usize = 1 << 16;

pub(crate) fn word_of(bv: &Bv) -> Word {
    (0..u64::from(bv.width()))
        .map(|i| u8::from(bv.bit(i)))
        .collect()
}

/// The value of a word whose bits are all known.
pub(crate) fn known(word: &[u8]) -> Option<Bv> {
    if word.iter().any(|b| *b > B1) {
        return None;
    }
    let mut mag = BigUint::from(0u8);
    for (i, b) in word.iter().enumerate() {
        if *b == B1 {
            mag.set_bit(i as u64, true);
        }
    }
    Some(Bv::from_biguint(mag, word.len() as u32))
}

fn unknown(width: u32) -> Word {
    vec![BX; width as usize]
}

fn not_bit(b: u8) -> u8 {
    match b {
        B0 => B1,
        B1 => B0,
        other => other,
    }
}

fn and_bit(a: u8, b: u8) -> u8 {
    match (a, b) {
        (BN, _) | (_, BN) => BN,
        (B0, _) | (_, B0) => B0,
        (B1, B1) => B1,
        _ => BX,
    }
}

fn or_bit(a: u8, b: u8) -> u8 {
    not_bit(and_bit(not_bit(a), not_bit(b)))
}

fn xor_bit(a: u8, b: u8) -> u8 {
    match (a, b) {
        (BN, _) | (_, BN) => BN,
        (BX, _) | (_, BX) => BX,
        _ => a ^ b,
    }
}

/// The least bit that covers both: a value joined with "no value yet" is the value.
pub(crate) fn join_bit(a: u8, b: u8) -> u8 {
    match (a, b) {
        (BN, x) | (x, BN) => x,
        _ if a == b => a,
        _ => BX,
    }
}

pub(crate) fn join(a: &[u8], b: &[u8]) -> Word {
    a.iter().zip(b).map(|(x, y)| join_bit(*x, *y)).collect()
}

/// `a + b + carry`, rippled: a sum bit is known while the carry into it is.
fn add_words(a: &[u8], b: &[u8], mut carry: u8) -> Word {
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let sum = xor_bit(xor_bit(*x, *y), carry);
            carry = or_bit(and_bit(*x, *y), and_bit(carry, or_bit(*x, *y)));
            sum
        })
        .collect()
}

/// `a < b` unsigned, read from the top bit down: decided at the first bit where the two are
/// known and differ, unknown at the first bit where one is not known.
fn ult_words(a: &[u8], b: &[u8]) -> u8 {
    for (x, y) in a.iter().zip(b).rev() {
        match (*x, *y) {
            (B0, B1) => return B1,
            (B1, B0) => return B0,
            (B0, B0) | (B1, B1) => {}
            _ => return BX,
        }
    }
    B0
}

fn eq_words(a: &[u8], b: &[u8]) -> u8 {
    let mut all_known = true;
    for (x, y) in a.iter().zip(b) {
        match (*x, *y) {
            (B0, B1) | (B1, B0) => return B0,
            (B0, B0) | (B1, B1) => {}
            _ => all_known = false,
        }
    }
    if all_known { B1 } else { BX }
}

/// The shape of a simulated memory: its words are side by side in one [`Word`], word `i` at
/// bits `i * element .. (i + 1) * element`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemoryShape {
    /// The width of an address; the memory has `2^index` words.
    pub index: u32,
    /// The width of a word.
    pub element: u32,
    /// The sorts of an address and of a word, by node id.
    pub index_sort: Nid,
    pub element_sort: Nid,
}

impl MemoryShape {
    pub fn entries(&self) -> usize {
        1usize << self.index
    }

    fn bits(&self) -> usize {
        self.entries() * self.element as usize
    }

    /// Word `i` of the memory `flat`.
    pub fn entry<'w>(&self, flat: &'w [u8], i: usize) -> &'w [u8] {
        let e = self.element as usize;
        flat.get(i * e..(i + 1) * e).unwrap_or(&[])
    }
}

/// A state cell: a register of bit-vector sort, or a memory the simulation follows.
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    pub nid: Nid,
    pub sort: Nid,
    /// The bits of the cell: a register's width, or all the words of a memory.
    pub width: u32,
    /// `Some` for a memory.
    pub memory: Option<MemoryShape>,
    /// `None`: free at every cycle (a `--cutpoint`, a black-boxed output).
    pub next: Option<Operand>,
    /// The `init` line's node id and its value.
    pub init: Option<(Nid, Operand)>,
}

/// The registers of a model at one cycle: the bits of each bit-vector state cell.
pub(crate) type State = HashMap<Nid, Word>;

/// What [`Sim::settle`] found.
#[derive(Debug, Clone)]
pub(crate) struct Settled {
    /// The registers once the state stopped changing. Every state the design is in from
    /// cycle `cycles` on agrees with it on each known bit.
    pub state: State,
    /// The cycles simulated exactly.
    pub cycles: usize,
    /// Whether the exact simulation reached a state that repeats. When it did not, the bits
    /// still changing were left unknown.
    pub stable: bool,
}

/// A model prepared for simulation.
pub(crate) struct Sim<'a> {
    file: &'a Btor2File,
    /// The bit width of each line's node (a simulated memory's: all its words), `None` for a
    /// line with no simulated value.
    widths: Vec<Option<u32>>,
    /// The shape of each array sort the simulation follows, by the sort's node id.
    shapes: HashMap<Nid, MemoryShape>,
    pub cells: Vec<Cell>,
    /// mununu#1466 — the memories (array-sorted states) too large to simulate, by node id, in
    /// file order: their words are unknown at every cycle of the simulation.
    pub memories_outside: Vec<Nid>,
}

impl<'a> Sim<'a> {
    pub fn new(file: &'a Btor2File) -> Self {
        let width_of_sort: HashMap<Nid, u32> = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Sort {
                    sort: Sort::BitVec { width },
                } => Some((l.nid, *width)),
                _ => None,
            })
            .collect();
        let shapes: HashMap<Nid, MemoryShape> = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Sort {
                    sort: Sort::Array { index, element },
                } => {
                    let shape = MemoryShape {
                        index: *width_of_sort.get(index)?,
                        element: *width_of_sort.get(element)?,
                        index_sort: *index,
                        element_sort: *element,
                    };
                    (shape.index < usize::BITS
                        && shape.entries() <= MEMORY_ENTRIES
                        && shape.bits() <= MEMORY_BITS)
                        .then_some((l.nid, shape))
                }
                _ => None,
            })
            .collect();
        let width_of = |sort: &Nid| -> Option<u32> {
            width_of_sort
                .get(sort)
                .copied()
                .or_else(|| shapes.get(sort).map(|m| m.bits() as u32))
        };
        let widths = file
            .lines
            .iter()
            .map(|l| match &l.node {
                Node::Input { sort, .. }
                | Node::State { sort, .. }
                | Node::Const { sort, .. }
                | Node::Op { sort, .. } => width_of(sort),
                _ => None,
            })
            .collect();
        let mut next: HashMap<Nid, Operand> = HashMap::new();
        let mut init: HashMap<Nid, (Nid, Operand)> = HashMap::new();
        for l in &file.lines {
            match &l.node {
                Node::Next { state, value, .. } => {
                    next.insert(*state, *value);
                }
                Node::Init { state, value, .. } => {
                    init.insert(*state, (l.nid, *value));
                }
                _ => {}
            }
        }
        let cells = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::State { sort, .. } => Some(Cell {
                    nid: l.nid,
                    sort: *sort,
                    width: width_of(sort)?,
                    memory: shapes.get(sort).copied(),
                    next: next.get(&l.nid).copied(),
                    init: init.get(&l.nid).copied(),
                }),
                _ => None,
            })
            .collect();
        let memories_outside = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::State { sort, .. }
                    if !width_of_sort.contains_key(sort) && !shapes.contains_key(sort) =>
                {
                    Some(l.nid)
                }
                _ => None,
            })
            .collect();
        Self {
            file,
            widths,
            shapes,
            cells,
            memories_outside,
        }
    }

    /// The shape of the memory a line's node is, when the simulation follows it.
    fn memory_of(&self, line: &crate::adapter::btor2::ast::Line) -> Option<MemoryShape> {
        match &line.node {
            Node::Input { sort, .. } | Node::State { sort, .. } | Node::Op { sort, .. } => {
                self.shapes.get(sort).copied()
            }
            _ => None,
        }
    }

    /// The bits of every node in one cycle: `state` gives the registers, `held` the inputs
    /// that are tied (by node id); every other input, a register `state` does not list, a
    /// memory the simulation does not follow and what reads one are unknown. `held` may also name a constant (an input a
    /// pin has already rewritten, read at its other level), a register (one kept at a
    /// value) or an operator (a condition read at one value, mununu#1464): the node has the
    /// given bits, and what reads it is evaluated from them.
    // SOUNDNESS: a bit is given a value only when it has that value whatever the unknown bits
    // are, operator by operator (the rules below; an operator with no rule is unknown unless
    // every operand bit is known, and is then evaluated by the explicit evaluator's
    // `eval_op`). So the concrete value of a node in any cycle that agrees with `state` and
    // `held` on their known bits agrees with the result on its known bits. Pinned against
    // the concrete evaluator on every assignment of the unknown bits by
    // `x1448_every_operator_agrees_with_the_concrete_evaluator_on_its_known_bits`. A memory
    // is its words side by side, so the bitwise rules (`ite`, the join) are word by word; a
    // `read` and a `write` are [`read_word`] and [`write_word`], pinned against a concrete
    // memory on every assignment of the unknown bits by
    // `x1466_a_read_and_a_write_agree_with_the_concrete_memory_on_their_known_bits`.
    pub fn eval(&self, state: &State, held: &HashMap<Nid, Word>) -> HashMap<Nid, Word> {
        let mut values: HashMap<Nid, Word> = HashMap::with_capacity(self.file.lines.len());
        for (line, width) in self.file.lines.iter().zip(&self.widths) {
            let Some(width) = *width else {
                continue;
            };
            let word = match &line.node {
                // Any node: an operator held at a value is a condition asked "what if it
                // were this" (mununu#1464, `held_in_reset::load_condition_sites`).
                _ if held
                    .get(&line.nid)
                    .is_some_and(|w| w.len() == width as usize) =>
                {
                    held[&line.nid].clone()
                }
                Node::Const { value, .. } => match eval_const_value(value, width) {
                    Ok(v) => word_of(&v),
                    Err(_) => unknown(width),
                },
                Node::Input { .. } => unknown(width),
                Node::State { .. } => state
                    .get(&line.nid)
                    .filter(|w| w.len() == width as usize)
                    .cloned()
                    .unwrap_or_else(|| unknown(width)),
                Node::Op { op, args, .. } => {
                    let operands: Option<Vec<Word>> = args
                        .iter()
                        .map(|a| {
                            let w = values.get(&a.nid())?;
                            Some(if a.is_negated() {
                                w.iter().map(|b| not_bit(*b)).collect()
                            } else {
                                w.clone()
                            })
                        })
                        .collect();
                    // The memory a `read` or a `write` works on: its first operand.
                    let memory = args
                        .first()
                        .and_then(|a| self.file.lookup(a.nid()))
                        .and_then(|l| self.memory_of(l));
                    match operands {
                        Some(operands) => {
                            let mut out = match (op, memory, operands.as_slice()) {
                                (Op::Read, Some(shape), [flat, index]) => {
                                    read_word(&shape, flat, index)
                                }
                                (Op::Write, Some(shape), [flat, index, data]) => {
                                    write_word(&shape, flat, index, data)
                                }
                                // A memory operator on something that is no simulated memory.
                                (Op::Read | Op::Write, _, _) => unknown(width),
                                _ => apply(*op, &line.immediates, &operands, width),
                            };
                            // A malformed line (a width the operands do not give) is unknown.
                            if out.len() != width as usize {
                                out = unknown(width);
                            }
                            out
                        }
                        // An operand with no simulated value: a memory too large to follow.
                        None => unknown(width),
                    }
                }
                _ => continue,
            };
            values.insert(line.nid, word);
        }
        values
    }

    /// The registers of the cycle after `state`. A cell with no `next` is unknown.
    pub fn step(&self, state: &State, held: &HashMap<Nid, Word>) -> State {
        let values = self.eval(state, held);
        self.cells
            .iter()
            .map(|cell| {
                if let Some(kept) = held
                    .get(&cell.nid)
                    .filter(|w| w.len() == cell.width as usize)
                {
                    return (cell.nid, kept.clone());
                }
                let word = cell
                    .next
                    .and_then(|next| {
                        let w = values.get(&next.nid())?;
                        Some(if next.is_negated() {
                            w.iter().map(|b| not_bit(*b)).collect()
                        } else {
                            w.clone()
                        })
                    })
                    .filter(|w: &Word| w.len() == cell.width as usize)
                    .unwrap_or_else(|| unknown(cell.width));
                (cell.nid, word)
            })
            .collect()
    }

    /// Every register unknown: the state of a design of which nothing is known.
    pub fn any_state(&self) -> State {
        self.cells
            .iter()
            .map(|c| (c.nid, unknown(c.width)))
            .collect()
    }

    /// The registers at power-up: the value of each `init` line where the model's constants
    /// give it one, unknown otherwise.
    pub fn initial_state(&self) -> State {
        let constants = self.eval(&State::new(), &HashMap::new());
        self.cells
            .iter()
            .map(|cell| {
                let word = cell
                    .init
                    .and_then(|(_, value)| {
                        let w = constants.get(&value.nid())?;
                        let w: Word = if value.is_negated() {
                            w.iter().map(|b| not_bit(*b)).collect()
                        } else {
                            w.clone()
                        };
                        // `init <array sort> <memory> <word>`: every word of the memory.
                        Some(match cell.memory {
                            Some(shape) if w.len() == shape.element as usize => {
                                w.repeat(shape.entries())
                            }
                            _ => w,
                        })
                    })
                    .filter(|w: &Word| w.len() == cell.width as usize)
                    .unwrap_or_else(|| unknown(cell.width));
                (cell.nid, word)
            })
            .collect()
    }

    /// A set of states, bit by bit, that every run from `start` stays in with `held` tied: the
    /// smallest one the simulation can give, grown from `start` by joining each step into it.
    /// A bit known in it has that value at every cycle of every run.
    // SOUNDNESS: over-approximate. The result T covers `start` and step(T) (the loop ends when
    // the join adds nothing), so by the soundness of [`Sim::eval`] and induction it covers every
    // state of every run from `start`. Each round loses at least one bit, so it ends; the bound
    // is a safeguard and answers with every register unknown. Test:
    // `x1510_the_reached_states_are_covered`.
    pub fn reached_from(&self, start: State, held: &HashMap<Nid, Word>) -> State {
        let bits: usize = self.cells.iter().map(|c| c.width as usize).sum();
        let mut state: State = self
            .cells
            .iter()
            .map(|c| {
                let word = held
                    .get(&c.nid)
                    .or_else(|| start.get(&c.nid))
                    .filter(|w| w.len() == c.width as usize)
                    .cloned()
                    .unwrap_or_else(|| unknown(c.width));
                (c.nid, word)
            })
            .collect();
        for _ in 0..=bits {
            let after = self.step(&state, held);
            let joined: State = state
                .iter()
                .map(|(nid, word)| {
                    let w = after
                        .get(nid)
                        .map_or_else(|| unknown(word.len() as u32), |a| join(word, a));
                    (*nid, w)
                })
                .collect();
            if joined == state {
                return state;
            }
            state = joined;
        }
        self.any_state()
    }

    /// Simulate from `start` with `held` tied until the state repeats, at most
    /// [`SETTLE_CYCLES`] cycles; then leave unknown every bit that still changes, until
    /// nothing does; then step the model from that state, at most [`NARROW_PASSES`] times,
    /// which gives a value back to each bit the widening left unknown and that has one
    /// whatever the bits still changing are (mununu#1478).
    // SOUNDNESS: over-approximate. Let s0, s1, … be any run of the model that starts in a
    // state `start` covers, with the inputs of `held` at their values. By the soundness of
    // [`Sim::eval`], after k exact steps the result covers s_k. If the exact simulation
    // repeats at cycle k (`stable`), it covers s_j for every j >= k. Otherwise the widening
    // ends at a state T with step(T) covered by T that covers s_N (N the cycles simulated),
    // hence every s_j with j >= N. Either way the result covers every state the design is in
    // once the tie has been applied for `cycles` cycles or longer: a register that needs
    // several cycles of reset has its value, a counter that runs during reset and a register
    // that loads an input during reset are unknown, and unknown is every value. Starting
    // from every register unknown the exact steps only ever learn bits, so the result is the
    // bits the tie fixes from any state. The steps after the widening keep the argument:
    // the widened state T covers s_j for every j >= N, so by the soundness of [`Sim::eval`]
    // step(T) covers s_j for every j >= N + 1, and k steps cover every j >= N + k; each is
    // still "the design once the tie has been applied long enough". Before them a register
    // that got its value in exact cycle 64 left the registers behind it unknown for good,
    // because the widening only ever loses bits: a reset sampled when a 6-bit divider ticks
    // was seen one cycle too late for the register it resets (mununu#1478). Cases and the
    // tests that pin them: `x1448_the_reset_is_applied_until_the_design_settles`
    // (reset_init.rs), `x1478_a_value_learnt_in_the_last_exact_cycle_reaches_what_reads_it`
    // (here).
    pub fn settle(&self, start: State, held: &HashMap<Nid, Word>) -> Settled {
        let mut state = start;
        for cycle in 0..SETTLE_CYCLES {
            let after = self.step(&state, held);
            if after == state {
                return Settled {
                    state,
                    cycles: cycle,
                    stable: true,
                };
            }
            state = after;
        }
        for _ in 0..WIDEN_PASSES {
            let after = self.step(&state, held);
            let widened: State = state
                .iter()
                .map(|(nid, word)| {
                    let w = after
                        .get(nid)
                        .map_or_else(|| word.clone(), |a| join(word, a));
                    (*nid, w)
                })
                .collect();
            if widened == state {
                for _ in 0..NARROW_PASSES {
                    let after = self.step(&state, held);
                    if after == state {
                        break;
                    }
                    state = after;
                }
                return Settled {
                    state,
                    cycles: SETTLE_CYCLES,
                    stable: false,
                };
            }
            state = widened;
        }
        Settled {
            state: self.any_state(),
            cycles: SETTLE_CYCLES,
            stable: false,
        }
    }

    /// The registers that run on their own: a bit-vector register whose `next` reads no input,
    /// no node of `outside` and no register outside the set (a free-running divider, a
    /// toggle). In file order.
    fn autonomous(&self, outside: &std::collections::HashSet<Nid>) -> Vec<&Cell> {
        // The registers and inputs each cell's `next` reads, through operators only.
        let leaves_of = |start: Nid| -> Vec<Nid> {
            let mut seen = std::collections::HashSet::new();
            let mut leaves = Vec::new();
            let mut stack = vec![start];
            while let Some(nid) = stack.pop() {
                if !seen.insert(nid) {
                    continue;
                }
                if outside.contains(&nid) {
                    leaves.push(nid);
                    continue;
                }
                match self.file.lookup(nid).map(|l| &l.node) {
                    Some(Node::Op { args, .. }) => stack.extend(args.iter().map(|a| a.nid())),
                    Some(Node::State { .. } | Node::Input { .. }) => leaves.push(nid),
                    _ => {}
                }
            }
            leaves
        };
        let mut reads: HashMap<Nid, Vec<Nid>> = HashMap::new();
        let mut set: std::collections::HashSet<Nid> = std::collections::HashSet::new();
        for cell in &self.cells {
            if let (None, Some(next)) = (cell.memory, cell.next) {
                reads.insert(cell.nid, leaves_of(next.nid()));
                set.insert(cell.nid);
            }
        }
        loop {
            let out: Vec<Nid> = set
                .iter()
                .copied()
                .filter(|c| {
                    reads
                        .get(c)
                        .is_some_and(|r| r.iter().any(|l| !set.contains(l)))
                })
                .collect();
            if out.is_empty() {
                break;
            }
            for c in out {
                set.remove(&c);
            }
        }
        self.cells.iter().filter(|c| set.contains(&c.nid)).collect()
    }

    /// The registers that run on their own and that `plain`, the settled state from every
    /// register unknown, leaves unknown: what [`Sim::settle_from_any`] splits on.
    fn open_autonomous(
        &self,
        plain: &State,
        held: &HashMap<Nid, Word>,
        ties: &[Nid],
    ) -> Vec<&Cell> {
        let outside: std::collections::HashSet<Nid> =
            ties.iter().copied().chain(held.keys().copied()).collect();
        self.autonomous(&outside)
            .into_iter()
            .filter(|c| !held.contains_key(&c.nid))
            .filter(|c| plain.get(&c.nid).is_none_or(|w| known(w).is_none()))
            .collect()
    }

    /// Whether [`Sim::settle_from_any`] leaves a split of `bits` bits on a model of `lines`
    /// lines undone.
    fn past_the_split(bits: u32, lines: usize) -> bool {
        bits > SPLIT_BITS || lines > SPLIT_LINES
    }

    /// mununu#1478 — the registers that run on their own and that [`Sim::settle_from_any`]
    /// does NOT follow value by value under `held` and `ties`: more than [`SPLIT_BITS`] bits
    /// of them together, or a model past [`SPLIT_LINES`] lines. Empty when it follows them
    /// all, and when there is none. A register written under an enable one of these drives
    /// is unknown in [`Sim::settle_from_any`] whatever the tie's level, so a reader that
    /// compares the two levels must not read "unknown at both" as "the tie does nothing to
    /// it" (the held-in-reset guard reads them through [`Sim::closed_from_nothing`] then).
    pub fn not_followed(&self, held: &HashMap<Nid, Word>, ties: &[Nid]) -> Vec<Nid> {
        let plain = self.settle(self.any_state(), held).state;
        let open = self.open_autonomous(&plain, held, ties);
        let bits: u32 = open.iter().map(|c| c.width).sum();
        if bits == 0 || !Self::past_the_split(bits, self.file.lines.len()) {
            return Vec::new();
        }
        open.iter().map(|c| c.nid).collect()
    }

    /// The registers once the design has run long enough with `held` tied, from any state:
    /// [`Sim::settle`] from every register unknown, and, when that leaves unknown a few
    /// registers that run on their own (at most [`SPLIT_BITS`] bits of them), the join of the
    /// same simulation from each of their values (mununu#1468). A register written under an
    /// enable that such a divider drives has its value there, where the simulation from
    /// every register unknown never sees the enable rise. A register that reads a node of
    /// `ties` (the inputs a run ties, by node: constants in the model) or of `held` does not
    /// run on its own and is not split: a counter the reset clears is read as it was.
    // SOUNDNESS: over-approximate, as [`Sim::settle`] is. Every run starts with the
    // registers that are split at one of the values simulated, and the simulation from that
    // value covers the run from `SETTLE_CYCLES` cycles on (the argument at `Sim::settle`);
    // the join covers each of them. Cases and the test:
    // `x1468_a_tie_is_followed_through_a_register_written_when_a_divider_ticks`
    // (held_in_reset.rs).
    pub fn settle_from_any(&self, held: &HashMap<Nid, Word>, ties: &[Nid]) -> State {
        let plain = self.settle(self.any_state(), held).state;
        let open = self.open_autonomous(&plain, held, ties);
        let bits: u32 = open.iter().map(|c| c.width).sum();
        if bits == 0 || Self::past_the_split(bits, self.file.lines.len()) {
            return plain;
        }
        let mut joined: Option<State> = None;
        for choice in 0..1u64 << bits {
            let mut start = self.any_state();
            let mut at = 0u32;
            for cell in &open {
                let word: Word = (0..cell.width)
                    .map(|i| u8::from(choice >> (at + i) & 1 == 1))
                    .collect();
                at += cell.width;
                start.insert(cell.nid, word);
            }
            let end = self.settle(start, held).state;
            joined = Some(match joined {
                None => end,
                Some(so_far) => so_far
                    .iter()
                    .map(|(nid, word)| {
                        let w = end
                            .get(nid)
                            .map_or_else(|| unknown(word.len() as u32), |e| join(word, e));
                        (*nid, w)
                    })
                    .collect(),
            });
        }
        joined.unwrap_or(plain)
    }

    /// The smallest set of register values, bit by bit, that the model stays in once it is in
    /// it, grown from nothing: a register takes the values its `next` can give it from the
    /// values the others have so far, and a register that only ever holds its own value takes
    /// none and ends unknown. A register that copies a tied input under an enable ends at
    /// the tie's value, where [`Sim::settle`] from any state leaves it unknown (it may still
    /// hold its power-up value).
    ///
    /// Not an over-approximation of the reachable states: a description of a set the design
    /// does not leave. Its one reader is the held-in-reset guard, which only withholds.
    pub fn closed_from_nothing(&self, held: &HashMap<Nid, Word>) -> State {
        let mut state: State = self
            .cells
            .iter()
            .map(|c| (c.nid, vec![BN; c.width as usize]))
            .collect();
        let grow = |mut state: State| -> Option<State> {
            for _ in 0..WIDEN_PASSES {
                let after = self.step(&state, held);
                let joined: State = state
                    .iter()
                    .map(|(nid, word)| {
                        let w = after
                            .get(nid)
                            .map_or_else(|| word.clone(), |a| join(word, a));
                        (*nid, w)
                    })
                    .collect();
                if joined == state {
                    return Some(state);
                }
                state = joined;
            }
            None
        };
        let Some(grown) = grow(std::mem::take(&mut state)) else {
            return self.any_state();
        };
        let completed: State = grown
            .into_iter()
            .map(|(nid, word)| {
                (
                    nid,
                    word.into_iter()
                        .map(|b| if b == BN { BX } else { b })
                        .collect(),
                )
            })
            .collect();
        grow(completed).unwrap_or_else(|| self.any_state())
    }
}

/// The addresses `index` may be: every one that agrees with its known bits. `None` when a bit
/// has no value yet ([`BN`]).
fn addresses(shape: &MemoryShape, index: &[u8]) -> Option<Vec<usize>> {
    if index.contains(&BN) || index.len() != shape.index as usize {
        return None;
    }
    Some(
        (0..shape.entries())
            .filter(|i| {
                index
                    .iter()
                    .enumerate()
                    .all(|(bit, b)| *b == BX || usize::from(*b) == (i >> bit) & 1)
            })
            .collect(),
    )
}

/// `read memory index`: the word at a known address, the join of the words an unknown one
/// may name.
// SOUNDNESS: the concrete address is one of [`addresses`], so the concrete word agrees with
// the join of those words on its known bits. Test:
// `x1466_a_read_and_a_write_agree_with_the_concrete_memory_on_their_known_bits`.
fn read_word(shape: &MemoryShape, flat: &[u8], index: &[u8]) -> Word {
    let width = shape.element as usize;
    let Some(named) = addresses(shape, index) else {
        return vec![BN; width];
    };
    let mut out: Option<Word> = None;
    for i in named {
        let word = shape.entry(flat, i);
        if word.len() != width {
            return unknown(shape.element);
        }
        out = Some(match out {
            None => word.to_vec(),
            Some(so_far) => join(&so_far, word),
        });
    }
    out.unwrap_or_else(|| unknown(shape.element))
}

/// `write memory index data`: the word at a known address is the data; each word an unknown
/// address may name is the join of what it was and the data.
// SOUNDNESS: the concrete write changes one word of [`addresses`] to the data and leaves
// every other as it was; a word that may or may not be the one written covers both. Test:
// `x1466_a_read_and_a_write_agree_with_the_concrete_memory_on_their_known_bits`.
fn write_word(shape: &MemoryShape, flat: &[u8], index: &[u8], data: &[u8]) -> Word {
    let width = shape.element as usize;
    if flat.len() != shape.bits() || data.len() != width {
        return vec![BX; shape.bits()];
    }
    let Some(named) = addresses(shape, index) else {
        return vec![BN; shape.bits()];
    };
    let mut out = flat.to_vec();
    let certain = named.len() == 1;
    for i in named {
        let slot = &mut out[i * width..(i + 1) * width];
        let word: Word = if certain {
            data.to_vec()
        } else {
            join(slot, data)
        };
        slot.copy_from_slice(&word);
    }
    out
}

/// One operator on words whose negations are already applied.
fn apply(op: Op, immediates: &[u32], args: &[Word], width: u32) -> Word {
    let w = width as usize;
    let bit = |b: u8| -> Word {
        let mut out = vec![B0; w];
        if let Some(first) = out.first_mut() {
            *first = b;
        }
        out
    };
    let arg = |i: usize| -> &[u8] { args.get(i).map_or(&[], Vec::as_slice) };
    let (a, b) = (arg(0), arg(1));
    let has_none = |words: &[&[u8]]| words.iter().any(|x| x.contains(&BN));
    // The operators that pass "no value yet" bit by bit; every other one has no value while
    // an operand bit has none.
    match op {
        Op::Not => return a.iter().map(|x| not_bit(*x)).collect(),
        Op::And => return a.iter().zip(b).map(|(x, y)| and_bit(*x, *y)).collect(),
        Op::Or => return a.iter().zip(b).map(|(x, y)| or_bit(*x, *y)).collect(),
        Op::Xor => return a.iter().zip(b).map(|(x, y)| xor_bit(*x, *y)).collect(),
        Op::Nand => {
            return a
                .iter()
                .zip(b)
                .map(|(x, y)| not_bit(and_bit(*x, *y)))
                .collect();
        }
        Op::Nor => {
            return a
                .iter()
                .zip(b)
                .map(|(x, y)| not_bit(or_bit(*x, *y)))
                .collect();
        }
        Op::Xnor | Op::Iff if a.len() == w => {
            return a
                .iter()
                .zip(b)
                .map(|(x, y)| not_bit(xor_bit(*x, *y)))
                .collect();
        }
        Op::Implies => {
            return a
                .iter()
                .zip(b)
                .map(|(x, y)| or_bit(not_bit(*x), *y))
                .collect();
        }
        // `concat hi lo`.
        Op::Concat => return b.iter().chain(a).copied().collect(),
        Op::Slice => {
            let (Some(hi), Some(lo)) = (immediates.first(), immediates.get(1)) else {
                return unknown(width);
            };
            return a
                .get(*lo as usize..=*hi as usize)
                .map_or_else(|| unknown(width), <[u8]>::to_vec);
        }
        Op::Uext | Op::Sext => {
            let fill = match op {
                Op::Sext => a.last().copied().unwrap_or(B0),
                _ => B0,
            };
            let mut out = a.to_vec();
            out.resize(w.max(a.len()), fill);
            return out;
        }
        Op::Ite => {
            let (t, e) = (arg(1), arg(2));
            return match a.first().copied() {
                Some(B1) => t.to_vec(),
                Some(B0) => e.to_vec(),
                Some(BX) => join(t, e),
                _ => vec![BN; w],
            };
        }
        _ => {}
    }
    let operands: Vec<&[u8]> = args.iter().map(Vec::as_slice).collect();
    if has_none(&operands) {
        return vec![BN; w];
    }
    let zero = |n: usize| vec![B0; n];
    let inverted = |x: &[u8]| -> Word { x.iter().map(|v| not_bit(*v)).collect() };
    // A shift or a rotation by a known amount moves bits; by an unknown one it is unknown.
    let amount = || known(b).map(|v| v.low128().min(u128::from(u32::MAX)) as usize);
    match op {
        Op::Add => add_words(a, b, B0),
        Op::Sub => add_words(a, &inverted(b), B1),
        Op::Inc => add_words(a, &zero(a.len()), B1),
        Op::Dec => add_words(a, &vec![B1; a.len()], B0),
        Op::Neg => add_words(&inverted(a), &zero(a.len()), B1),
        Op::Eq | Op::Iff | Op::Xnor => bit(eq_words(a, b)),
        Op::Neq => bit(not_bit(eq_words(a, b))),
        Op::Redor => bit(if a.contains(&B1) {
            B1
        } else if a.contains(&BX) {
            BX
        } else {
            B0
        }),
        Op::Redand => bit(if a.contains(&B0) {
            B0
        } else if a.contains(&BX) {
            BX
        } else {
            B1
        }),
        Op::Redxor => bit(a.iter().fold(B0, |acc, x| xor_bit(acc, *x))),
        Op::Ult => bit(ult_words(a, b)),
        Op::Ugt => bit(ult_words(b, a)),
        Op::Ulte => bit(not_bit(ult_words(b, a))),
        Op::Ugte => bit(not_bit(ult_words(a, b))),
        Op::Slt | Op::Sgt | Op::Slte | Op::Sgte if !a.is_empty() && a.len() == b.len() => {
            // Signed order is unsigned order with the sign bits inverted.
            let flip = |x: &[u8]| -> Word {
                let mut out = x.to_vec();
                if let Some(top) = out.last_mut() {
                    *top = not_bit(*top);
                }
                out
            };
            let (fa, fb) = (flip(a), flip(b));
            bit(match op {
                Op::Slt => ult_words(&fa, &fb),
                Op::Sgt => ult_words(&fb, &fa),
                Op::Slte => not_bit(ult_words(&fb, &fa)),
                _ => not_bit(ult_words(&fa, &fb)),
            })
        }
        Op::Sll | Op::Srl | Op::Sra => match amount() {
            Some(n) => {
                let fill = match op {
                    Op::Sra => a.last().copied().unwrap_or(B0),
                    _ => B0,
                };
                (0..a.len())
                    .map(|i| match op {
                        Op::Sll => i.checked_sub(n).map_or(B0, |j| a[j]),
                        _ => i
                            .checked_add(n)
                            .and_then(|j| a.get(j))
                            .copied()
                            .unwrap_or(fill),
                    })
                    .collect()
            }
            None if known(a).is_some_and(|v| v.is_zero()) => zero(w),
            None => unknown(width),
        },
        Op::Rol | Op::Ror if !a.is_empty() => match amount() {
            Some(n) => {
                let len = a.len();
                let n = n % len;
                (0..len)
                    .map(|i| match op {
                        Op::Rol => a[(i + len - n) % len],
                        _ => a[(i + n) % len],
                    })
                    .collect()
            }
            None => unknown(width),
        },
        Op::Mul if [a, b].iter().any(|x| known(x).is_some_and(|v| v.is_zero())) => zero(w),
        Op::Mul if [a, b].iter().any(|x| known(x) == Some(Bv::one(width))) => {
            // `x * 1`.
            let other = if known(a) == Some(Bv::one(width)) {
                b
            } else {
                a
            };
            other.to_vec()
        }
        // Every other operator: its value when every operand bit is known.
        _ => {
            let concrete: Option<Vec<Bv>> = args.iter().map(|x| known(x)).collect();
            match concrete.and_then(|c| eval_op_on(op, immediates, width, &c).ok()) {
                Some(v) => word_of(&v),
                None => unknown(width),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::parser;

    /// Every assignment of the unknown bits of `words`, as concrete values.
    fn concretisations(words: &[Word]) -> Vec<Vec<Bv>> {
        let unknowns: Vec<(usize, usize)> = words
            .iter()
            .enumerate()
            .flat_map(|(i, w)| {
                w.iter()
                    .enumerate()
                    .filter(|(_, b)| **b == BX)
                    .map(move |(j, _)| (i, j))
            })
            .collect();
        (0..1u32 << unknowns.len())
            .map(|choice| {
                let mut filled: Vec<Word> = words.to_vec();
                for (k, (i, j)) in unknowns.iter().enumerate() {
                    filled[*i][*j] = u8::from(choice >> k & 1 == 1);
                }
                filled
                    .iter()
                    .map(|w| known(w).expect("every bit chosen"))
                    .collect()
            })
            .collect()
    }

    /// mununu#1448 — the class: the operators of BTOR2. For each, on 3-bit operands with every
    /// mix of known and unknown bits, a bit the simulation gives a value has that value under
    /// every assignment of the unknown bits (the concrete evaluator's answer).
    #[test]
    fn x1448_every_operator_agrees_with_the_concrete_evaluator_on_its_known_bits() {
        const W: u32 = 3;
        let all_words: Vec<Word> = (0..27u32)
            .map(|n| vec![(n % 3) as u8, (n / 3 % 3) as u8, (n / 9 % 3) as u8])
            .collect();
        let one_bit: Vec<Word> = vec![vec![B0], vec![B1], vec![BX]];
        // (operator, immediates, operand widths, result width)
        let unary = [Op::Not, Op::Inc, Op::Dec, Op::Neg];
        let reductions = [Op::Redand, Op::Redor, Op::Redxor];
        let same_width = [
            Op::And,
            Op::Or,
            Op::Xor,
            Op::Nand,
            Op::Nor,
            Op::Xnor,
            Op::Add,
            Op::Sub,
            Op::Mul,
            Op::Sll,
            Op::Srl,
            Op::Sra,
            Op::Rol,
            Op::Ror,
            Op::Udiv,
            Op::Urem,
            Op::Sdiv,
            Op::Srem,
            Op::Smod,
        ];
        let to_bit = [
            Op::Eq,
            Op::Neq,
            Op::Ult,
            Op::Ulte,
            Op::Ugt,
            Op::Ugte,
            Op::Slt,
            Op::Slte,
            Op::Sgt,
            Op::Sgte,
            Op::Uaddo,
            Op::Usubo,
            Op::Saddo,
            Op::Ssubo,
            Op::Umulo,
            Op::Smulo,
            Op::Sdivo,
        ];
        let mut checked = 0usize;
        let mut check = |op: Op, imm: &[u32], operands: &[Word], width: u32| {
            let got = apply(op, imm, operands, width);
            assert_eq!(got.len(), width as usize, "{op:?} {operands:?}");
            for concrete in concretisations(operands) {
                let want = eval_op_on(op, imm, width, &concrete)
                    .unwrap_or_else(|e| panic!("{op:?} {concrete:?}: {e}"));
                for (i, b) in got.iter().enumerate() {
                    assert!(
                        *b == BX || *b == u8::from(want.bit(i as u64)),
                        "{op:?} on {operands:?}: bit {i} is {b}, and {concrete:?} gives {want:?}"
                    );
                }
            }
            checked += 1;
        };
        for a in &all_words {
            for op in unary {
                check(op, &[], std::slice::from_ref(a), W);
            }
            for op in reductions {
                check(op, &[], std::slice::from_ref(a), 1);
            }
            check(Op::Slice, &[2, 1], std::slice::from_ref(a), 2);
            check(Op::Uext, &[2], std::slice::from_ref(a), 5);
            check(Op::Sext, &[2], std::slice::from_ref(a), 5);
            for b in &all_words {
                for op in same_width {
                    check(op, &[], &[a.clone(), b.clone()], W);
                }
                for op in to_bit {
                    check(op, &[], &[a.clone(), b.clone()], 1);
                }
                check(Op::Concat, &[], &[a.clone(), b.clone()], 6);
                for c in &one_bit {
                    check(Op::Ite, &[], &[c.clone(), a.clone(), b.clone()], W);
                }
            }
        }
        for a in &one_bit {
            for b in &one_bit {
                check(Op::Iff, &[], &[a.clone(), b.clone()], 1);
                check(Op::Implies, &[], &[a.clone(), b.clone()], 1);
            }
        }
        assert!(checked > 20_000, "{checked} operator applications checked");
    }

    /// What the rules are for: a bit is known where one operand decides it.
    #[test]
    fn x1448_a_bit_one_operand_decides_is_known() {
        let x = vec![BX, BX, BX];
        let k = |n: u128| word_of(&Bv::from_u128_width(n, 3));
        assert_eq!(
            apply(Op::And, &[], &[x.clone(), k(0b010)], 3),
            vec![B0, BX, B0]
        );
        assert_eq!(
            apply(Op::Or, &[], &[x.clone(), k(0b010)], 3),
            vec![BX, B1, BX]
        );
        // The low bits of a sum are known up to the first unknown bit.
        assert_eq!(
            apply(Op::Add, &[], &[vec![B1, B0, BX], k(0b001)], 3),
            vec![B0, B1, BX]
        );
        // A comparison is decided at the first known difference from the top.
        assert_eq!(
            apply(Op::Ult, &[], &[vec![BX, BX, B0], k(0b100)], 1),
            vec![B1]
        );
        assert_eq!(
            apply(Op::Eq, &[], &[vec![BX, B1, BX], k(0b101)], 1),
            vec![B0]
        );
        // An `ite` on an unknown condition keeps the bits its arms agree on.
        assert_eq!(
            apply(Op::Ite, &[], &[vec![BX], k(0b011), k(0b001)], 3),
            vec![B1, BX, B0]
        );
        assert_eq!(apply(Op::Redor, &[], &[vec![BX, B1, BX]], 1), vec![B1]);
    }

    /// [`Sim::reached_from`]: a 2-bit counter that stops at 2 while `go` is free, beside a flag
    /// it never sets. What varies is the start: every state of the run is covered, and a bit no
    /// run changes keeps its value.
    #[test]
    fn x1510_the_reached_states_are_covered() {
        let text = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 go\n4 state 2 n\n5 zero 2\n\
                    6 init 2 4 5\n7 one 2\n8 constd 2 2\n9 eq 1 4 8\n10 add 2 4 7\n\
                    11 ite 2 9 4 10\n12 ite 2 3 11 4\n13 next 2 4 12\n14 state 1 f\n\
                    15 zero 1\n16 init 1 14 15\n17 ones 2\n18 eq 1 4 17\n19 or 1 14 18\n\
                    20 next 1 14 19\n";
        let file = crate::adapter::btor2::parser::parse(text).expect("parses");
        let sim = Sim::new(&file);
        let none = HashMap::new();
        let from_start = sim.reached_from(sim.initial_state(), &none);
        // The join of 0, 1 and 2 is every value of two bits, so the flag may be set.
        assert_eq!(from_start[&4], vec![BX, BX]);
        assert_eq!(from_start[&14], vec![BX]);
        // Held: the counter does not move, and neither does the flag.
        let held: HashMap<Nid, Word> = HashMap::from([(3, vec![B0])]);
        let stopped = sim.reached_from(sim.initial_state(), &held);
        assert_eq!(stopped[&4], vec![B0, B0]);
        assert_eq!(stopped[&14], vec![B0]);
        assert_eq!(sim.reached_from(sim.any_state(), &none)[&4], vec![BX, BX]);
    }

    /// The shift-vector synchroniser `s <= {s[0], rst_n}` and a register behind it: from any
    /// state, with `rst_n` held at 0, bit 0 is known after one cycle, bit 1 after two, the
    /// register after three; and the state then repeats.
    #[test]
    fn x1448_a_shift_vector_settles_one_bit_a_cycle() {
        let model = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 state 2 s\n\
                     5 slice 1 4 0 0\n6 concat 2 5 3\n7 next 2 4 6\n8 state 2 q\n9 zero 2\n\
                     10 input 2 d\n11 slice 1 4 1 1\n12 ite 2 11 10 9\n13 next 2 8 12\n";
        let file = parser::parse(model).expect("parses");
        let sim = Sim::new(&file);
        let held = HashMap::from([(3, vec![B0])]);
        let mut state = sim.any_state();
        let mut seen = Vec::new();
        for _ in 0..4 {
            state = sim.step(&state, &held);
            seen.push((state[&4].clone(), state[&8].clone()));
        }
        assert_eq!(
            seen,
            vec![
                (vec![B0, BX], vec![BX, BX]),
                (vec![B0, B0], vec![BX, BX]),
                (vec![B0, B0], vec![B0, B0]),
                (vec![B0, B0], vec![B0, B0]),
            ]
        );
        let settled = sim.settle(sim.any_state(), &held);
        assert!(settled.stable);
        assert_eq!(settled.cycles, 3);
        assert_eq!(settled.state[&8], vec![B0, B0]);
        // At the other level the register loads an input: unknown.
        let other = sim.settle(sim.any_state(), &HashMap::from([(3, vec![B1])]));
        assert_eq!(other.state[&4], vec![B1, B1]);
        assert_eq!(other.state[&8], vec![BX, BX]);
    }

    /// A counter that runs from its initializer never repeats within the bound: its bits are
    /// left unknown, and a register beside it that holds its initializer keeps it.
    #[test]
    fn x1448_a_register_that_keeps_changing_is_left_unknown() {
        let model = "1 sort bitvec 8\n2 state 1 cnt\n3 zero 1\n4 init 1 2 3\n5 inc 1 2\n\
                     6 next 1 2 5\n7 state 1 cfg\n8 constd 1 5\n9 init 1 7 8\n10 next 1 7 7\n";
        let file = parser::parse(model).expect("parses");
        let sim = Sim::new(&file);
        let settled = sim.settle(sim.initial_state(), &HashMap::new());
        assert!(!settled.stable);
        assert_eq!(settled.cycles, SETTLE_CYCLES);
        assert_eq!(settled.state[&2], vec![BX; 8]);
        assert_eq!(known(&settled.state[&7]), Some(Bv::from_u128_width(5, 8)));
    }

    /// A copy of a tied input under an enable (`if (go) r <= rst;`): from any state it stays
    /// unknown (it may hold its power-up value); the set grown from nothing has it at the
    /// tie's value, at each level.
    #[test]
    fn x1448_an_enabled_copy_is_unknown_from_any_state_and_the_tie_from_nothing() {
        let model = "1 sort bitvec 1\n2 input 1 go\n3 input 1 rst\n4 state 1 r\n\
                     5 ite 1 2 3 4\n6 next 1 4 5\n7 state 1 hold\n8 next 1 7 7\n";
        let file = parser::parse(model).expect("parses");
        let sim = Sim::new(&file);
        for level in [B0, B1] {
            let held = HashMap::from([(3, vec![level])]);
            assert_eq!(sim.settle(sim.any_state(), &held).state[&4], vec![BX]);
            let closed = sim.closed_from_nothing(&held);
            assert_eq!(closed[&4], vec![level]);
            // A register that only holds its value takes none and ends unknown.
            assert_eq!(closed[&7], vec![BX]);
        }
    }

    /// mununu#1466 — the class: a read and a write of a memory, at an address and with data
    /// whose bits are each 0, 1 or unknown, on a memory whose bits are each 0, 1 or unknown
    /// (four one-bit words: every one of the 3^7 mixes). Under every assignment of the unknown
    /// bits, a bit the simulation gives a value has the value the concrete memory has.
    #[test]
    fn x1466_a_read_and_a_write_agree_with_the_concrete_memory_on_their_known_bits() {
        let shape = MemoryShape {
            index: 2,
            element: 1,
            index_sort: 1,
            element_sort: 2,
        };
        let trits = |mut n: usize, len: usize| -> Word {
            (0..len)
                .map(|_| {
                    let t = [B0, B1, BX][n % 3];
                    n /= 3;
                    t
                })
                .collect()
        };
        let agrees = |abstract_: &[u8], concrete: &[u8]| {
            abstract_
                .iter()
                .zip(concrete)
                .all(|(a, c)| *a == BX || a == c)
        };
        let mut known_reads = 0usize;
        let mut known_written = 0usize;
        for m in 0..81 {
            for i in 0..9 {
                for d in 0..3 {
                    let (memory, index, data) = (trits(m, 4), trits(i, 2), trits(d, 1));
                    let read = read_word(&shape, &memory, &index);
                    let written = write_word(&shape, &memory, &index, &data);
                    assert_eq!(written.len(), 4);
                    known_reads += usize::from(read != vec![BX]);
                    known_written += written.iter().filter(|b| **b != BX).count();
                    for choice in concretisations(&[memory.clone(), index.clone(), data.clone()]) {
                        let address = choice[1].low128() as usize;
                        let concrete: Vec<u8> = word_of(&choice[0]);
                        assert!(
                            agrees(&read, &concrete[address..=address]),
                            "read {memory:?}[{index:?}] gave {read:?}, concretely {concrete:?}"
                        );
                        let mut after = concrete.clone();
                        after[address] = word_of(&choice[2])[0];
                        assert!(
                            agrees(&written, &after),
                            "write {memory:?}[{index:?}] <= {data:?} gave {written:?}, \
                             concretely {after:?}"
                        );
                    }
                }
            }
        }
        // The control: the simulation is not unknown everywhere.
        assert!(known_reads > 500, "{known_reads}");
        assert!(known_written > 3000, "{known_written}");
        // A bit with no value yet stays without one.
        assert_eq!(read_word(&shape, &[B0; 4], &[BN, B0]), vec![BN]);
        assert_eq!(write_word(&shape, &[B0; 4], &[BN, B0], &[B1]), vec![BN; 4]);
    }

    /// mununu#1466 — a memory in the reset phase, on the shape the lift emits (a `write`
    /// under an `ite` on the reset): the word the reset writes is known after one cycle, the
    /// words it leaves keep their start value, and a memory with more words than
    /// [`MEMORY_ENTRIES`] is listed as not simulated.
    #[test]
    fn x1466_a_memory_is_stepped_word_by_word_and_a_large_one_is_left_out() {
        let model = "1 sort bitvec 1\n2 input 1 rst_n\n3 sort bitvec 2\n4 sort array 3 3\n\
                     5 const 3 00\n6 state 4 mem\n7 init 4 6 5\n8 const 3 01\n9 const 3 11\n\
                     10 write 4 6 8 9\n11 ite 4 2 6 10\n12 next 4 6 11\n\
                     13 sort bitvec 9\n14 sort array 13 3\n15 state 14 big\n\
                     16 input 13 a\n17 write 14 15 16 9\n18 next 14 15 17\n";
        let file = parser::parse(model).expect("parses");
        let sim = Sim::new(&file);
        assert_eq!(sim.memories_outside, vec![15]);
        let start = sim.initial_state();
        assert_eq!(start[&6], vec![B0; 8]);
        let held = HashMap::from([(2, vec![B0])]);
        let settled = sim.settle(start, &held);
        assert!(settled.stable);
        // Word 1 is 3; words 0, 2 and 3 are still 0.
        assert_eq!(settled.state[&6], vec![B0, B0, B1, B1, B0, B0, B0, B0]);
        // From any contents, the written word alone is known.
        let from_any = sim.settle(sim.any_state(), &held).state;
        assert_eq!(from_any[&6], vec![BX, BX, B1, B1, BX, BX, BX, BX]);
    }

    /// mununu#1478 — what varies: the exact cycle at which a register gets its value, against
    /// the [`SETTLE_CYCLES`] simulated exactly. `r` is written when a 6-bit counter that runs
    /// on its own is 0, `q` copies `r`, `p` copies `q`. From the counter at 1 the write is in
    /// exact cycle 64, the last one, so `q` and `p` have their values one and two cycles
    /// after the exact cycles end.
    ///
    /// | the counter starts at | `r` known in exact cycle | `q`, `p` before | now |
    /// |---|---|---|---|
    /// | 0 | 1 | known | known |
    /// | 2 | 63 | `q` known, `p` unknown | known |
    /// | 1 | 64 | unknown | known |
    ///
    /// Before the fix the widening that follows the exact cycles kept `q` and `p` unknown for
    /// good: a join never gives a bit back.
    #[test]
    fn x1478_a_value_learnt_in_the_last_exact_cycle_reaches_what_reads_it() {
        let model = "1 sort bitvec 1\n2 sort bitvec 6\n3 state 2 div\n4 one 2\n\
                     5 add 2 3 4\n6 next 2 3 5\n7 zero 2\n8 eq 1 3 7\n9 state 1 r\n\
                     10 one 1\n11 ite 1 8 10 9\n12 next 1 9 11\n13 state 1 q\n\
                     14 next 1 13 9\n15 state 1 p\n16 next 1 15 13\n";
        let file = parser::parse(model).expect("parses");
        let sim = Sim::new(&file);
        for start in [0u64, 2, 1] {
            let mut state = sim.any_state();
            state.insert(3, (0..6).map(|i| u8::from(start >> i & 1 == 1)).collect());
            let settled = sim.settle(state, &HashMap::new());
            assert!(
                !settled.stable,
                "the counter never repeats within the bound"
            );
            for (cell, name) in [(9, "r"), (13, "q"), (15, "p")] {
                assert_eq!(
                    settled.state[&cell],
                    vec![B1],
                    "`{name}`, the counter from {start}"
                );
            }
            assert_eq!(settled.state[&3], vec![BX; 6], "the counter keeps running");
        }
    }
}

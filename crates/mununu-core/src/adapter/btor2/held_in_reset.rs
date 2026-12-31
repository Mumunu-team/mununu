//! mununu#1410 (the maintainer's ruling of 2026-12-30, part 2) — a run that holds the design in
//! reset says nothing about the design out of reset, and its `holds` is reported `unknown`.
//!
//! The fact is decided on the model the verdict is computed on, after the declared resets are
//! held and the pins tied, by [`held_in_reset`]. Its readers: the recoverability verbs
//! ([`crate::adapter::recoverability::verify_recoverability_explained`]) and `sv verify-auto`
//! (the `held-in-reset` finding of its vacuity table). A `violated` is never withheld.
//!
//! mununu#1448 — what a tie does to the registers is read from the three-valued simulation
//! that also builds the start state ([`crate::adapter::btor2::ternary`]): the registers the
//! tie leaves at one value from some cycle on, from any state, at each level of the tie. The
//! tie is so followed through whatever carries it: a synchroniser of flops or a shift vector,
//! a glitch filter, an arithmetic test of the stages, a register that counts or loads an
//! input beside the ones it freezes. Until then (mununu#1432) only a chain of separate
//! one-bit registers was followed.
//!
//! mununu#1431 — the reverse fact, for a tie that is no declared reset ([`tied_not_declared`]):
//! an input pinned at the level at which the design runs, whose other level loads registers
//! with values that are not their start values. The run never passes through that reset, so
//! its `holds` is not a result about the design after it: the strict reading
//! ([`crate::run_verdict`]) reports `unknown`.
//!
//! mununu#1450 — a tie is an input held at one level for the whole run, however it was
//! written: a declared reset at its inactive level, a `--pin`, or an `assume` of the source
//! that fixes the input ([`FrozenByTies::assumed`]).
//!
//! mununu#1464 — which inputs the applied assumptions fix is decided on the model, from what
//! the assumptions, the pins and the declared resets imply together ([`implied_tie`]), not
//! from the way one assumption is written ([`assumed_ties`], kept as the reading of the bare
//! forms, which needs no engine).

use crate::adapter::btor2::ast::{Btor2File, Nid, Node};
use crate::adapter::btor2::parser;
use crate::adapter::btor2::ternary::{B0, B1, BX, Sim, State, Word, known};
use std::collections::{HashMap, HashSet};

/// mununu#1410 (the ruling of 2026-12-30, part 2) — a tie that holds the design in reset: an
/// input tied for the whole run (a declared reset at its inactive level, a pin, or an
/// assumption that fixes it) under which registers the property depends on keep one constant
/// value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldInReset {
    /// The tied input and its value, `NAME=VALUE`.
    pub tie: String,
    /// The registers the tie freezes, among the ones the property depends on, by name, sorted.
    pub registers: Vec<String>,
    /// Empty when the tie freezes them from any state. Otherwise the registers that copy the
    /// tie under an enable, by name: they are frozen once each has sampled it, which the run
    /// does not force.
    pub through: Vec<String>,
    /// The `assume` of the source that ties the input, when that is where the tie comes from
    /// (mununu#1450).
    pub assumed_by: Option<String>,
    /// How sure the tie is, when the assumptions wrote it (mununu#1464); [`TieStrength::Always`]
    /// for a declaration and a pin.
    pub strength: TieStrength,
    /// mununu#1478 — empty unless the registers of `through` are written under an enable
    /// that registers running on their own drive (a free-running divider) and that are, all
    /// together, wider than the simulation follows value by value: those registers, by name.
    /// The reading is then "once each register of `through` has been written", which the run
    /// is not shown to reach.
    pub unfollowed: Vec<String>,
}

/// mununu#1464 — what was shown of an input the applied assumptions hold at one level.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TieStrength {
    /// At every cycle of every run that keeps the assumptions.
    #[default]
    Always,
    /// From some cycle on, on every run that keeps the assumptions (`started |-> !rst_n`).
    FromSomeCycleOn,
    /// Not decided: the question could not be answered (the reason), and with the input at
    /// that level the reading applies. The verdict is withheld on the possibility.
    Undecided(String),
}

/// mununu#1464 — one input the applied assumptions hold at one level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpliedTie {
    pub signal: String,
    pub value: u64,
    /// The assumptions, as a note names them.
    pub by: String,
    pub strength: TieStrength,
}

/// mununu#1431 — a tie that is no declared reset and that keeps the run from ever passing
/// through a reset of the design: at the tie's other level the registers listed are loaded
/// with a value that is not the one the run starts them at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiedNotDeclared {
    /// The tied input and its value, `NAME=VALUE`.
    pub tie: String,
    /// The registers, by name, sorted, each with the value the run starts it at and the value
    /// the other level of the tie loads: `(name, start, loaded)`, in decimal, or bit by bit
    /// (`0b1x`, an `x` for a bit that level does not fix) when only part is loaded.
    pub registers: Vec<(String, String, String)>,
    /// The `assume` of the source that ties the input, when that is where the tie comes from
    /// (mununu#1450).
    pub assumed_by: Option<String>,
    /// [`TieStrength::Always`], or [`TieStrength::Undecided`] when the assumptions may hold
    /// the input there and the question was not answered (mununu#1464). A tie that starts
    /// late is not reported: the run can pass through the reset before it.
    pub strength: TieStrength,
}

/// What one tie does to the registers of the model.
#[derive(Debug, Clone)]
struct TieFacts {
    /// `NAME=VALUE`.
    label: String,
    /// The registers from some cycle on, from any state, with the input at the other level.
    at_other: State,
    /// The registers that copy the tie under an enable (from any state they may keep their
    /// power-up value; once loaded they have one value at each level, and the two differ),
    /// with the registers from some cycle on when each copy has the tie's value, at the tie
    /// and at the other level.
    copies: Option<(Vec<Nid>, State, State)>,
    /// mununu#1478 — `Some` when registers that run on their own are not followed value by
    /// value ([`Sim::not_followed`]): the set the design does not leave once it is in it
    /// ([`Sim::closed_from_nothing`]) with those registers at any value, at the tie and at
    /// the other level.
    closed: Option<(State, State)>,
}

/// What the ties of a model do to its registers, found once per model ([`frozen_by_ties`]);
/// [`FrozenByTies::read_by`] and [`FrozenByTies::tied_not_declared`] then say whether a
/// property reads one.
#[derive(Debug, Clone)]
pub struct FrozenByTies {
    file: Btor2File,
    /// The registers from some cycle on, from any state, with every tie as the model has it.
    at_tie: State,
    /// The value the run starts each register at, where it has one.
    start: State,
    ties: Vec<TieFacts>,
    /// The memories among the cells of `at_tie` (mununu#1466): all the words of one are one
    /// cell, which the start-value comparison of [`FrozenByTies::tied_not_declared`] leaves
    /// out (its message shows one value per register).
    memories: HashSet<Nid>,
    /// The ties an `assume` of the source wrote, by signal, with the assumption's name.
    assumed: HashMap<String, String>,
    /// The strength of each such tie, by signal; a signal not listed is [`TieStrength::Always`].
    strengths: HashMap<String, TieStrength>,
    /// mununu#1478 — the registers that run on their own and are not followed value by value.
    not_followed: Vec<Nid>,
}

/// Whether a tie of `tied_btor2` holds the design in reset, as far as the property over `atoms`
/// (the signals it reads, by name) can tell. `tied_btor2` is the model a verdict is computed on: what
/// [`crate::adapter::btor2::reset_init::hold_declared_resets`] and
/// [`crate::adapter::btor2::pin::pin_inputs_to_constants`] left, in which a tied 1-bit input is
/// a `one` / `zero` line that kept its name.
///
/// A register **settles** under the ties when all its bits have one value from some cycle on,
/// whatever the start state and the free inputs ([`Sim::settle`] from every register
/// unknown). For one tied input `r` at value `v`, among the registers in the cone of influence
/// of `atoms`, let *frozen* be the ones that settle with `r = v` and do not with `r` at the
/// other level, and *released* the ones that settle at the other level and do not at `v`.
///
/// `Some` when some register is frozen, and either none is released, or every register the
/// atoms read directly settles with `r = v` and one of them is frozen. The second arm is for
/// a design with a register that runs only while in reset (a counter of the cycles spent
/// there) in the property's cone: both levels freeze something, and the registers the
/// property reads say which one is the reset.
///
/// When no register of the cone is frozen, but one has a value at each level and the two
/// differ (a stage of a synchroniser, a reset-done flag), the same question is asked of all
/// the registers of the model: `Some` when one is frozen and none is released. The property
/// then reads the tie through registers that do not say which level is the reset, and the
/// rest of the design does.
///
/// When that fails, the registers that copy `r` under an enable (`if (tick) r_q <= rst;`) are
/// given the tie's value and the question is asked again: a `Some` then names them in
/// [`HeldInReset::through`], and says the design is held in reset once each has sampled the
/// tie, not from any state.
///
/// engine: none. The three-valued simulation of [`crate::adapter::btor2::ternary`] over the
/// BTOR2 operand DAG of the tied model, from every register unknown until the state repeats,
/// at both levels of each tie that a register reads; role: a guard on a `holds`, never a
/// decider. Starts no search.
// SOUNDNESS: the readers only ever turn a `holds` into `unknown` (none withholds a
// `violated`), so a wrong `Some` loses a verdict and cannot make one. A `None` leaves the
// verdict as it was, so a miss is the behaviour before this guard. A register is said to
// settle only when the simulation shows it for every start state and every free input (the
// argument at `Sim::settle`), so "frozen" is never claimed of a register that can change;
// the simulation reads less than the design allows, so a design held in reset through logic
// it cannot fold is missed (reported as before). The enabled-copy arm is not shown from any
// state and says so. Cases and the tests that pin them: `x1410_held_in_reset_cases` (the
// reset read directly: an active-low reset declared `high`, and pinned to 0: `Some`; the
// same reset declared `low`, and pinned to 1: not held; a right declaration on a design
// whose reset writes no register, the falsifier: `None`; a reset-done flag, constant at
// both levels: `None`; a tie that freezes a block the property does not read: `None`; a
// register that loads an input while in reset and nothing else: `None`, open; another input
// tied: `None`; no tie: `None`) and
// `x1448_the_tied_reset_is_followed_through_whatever_carries_it` (in front of the design: a
// two-flop synchroniser, an inverted stage, asynchronous assert / synchronous deassert, a
// reset-done flag, a reset stretcher, a shift vector, a glitch filter, an arithmetic test of
// the stages, a copy under an enable; beside it: a register that counts in reset, one that
// loads an input in reset; each declared and pinned, at both levels: wrong `Some`, right
// `None`; a property that reads only the stages of the synchroniser: wrong `Some`, right
// `None`).
pub fn held_in_reset(tied_btor2: &str, atoms: &[String]) -> Option<HeldInReset> {
    frozen_by_ties(tied_btor2)?.read_by(atoms)
}

/// mununu#1431 — [`FrozenByTies::tied_not_declared`] of a model, for the property over `atoms`
/// and the declared resets `declared` (by name).
pub fn tied_not_declared(
    tied_btor2: &str,
    atoms: &[String],
    declared: &[String],
) -> Option<TiedNotDeclared> {
    frozen_by_ties(tied_btor2)?.tied_not_declared(atoms, declared)
}

/// `0` or `1` as a formula writes it (`0`, `1'b0`, `1'd1`).
fn tie_literal(text: &str) -> Option<u64> {
    let digits = match text.rsplit_once('\'') {
        Some((_, based)) => based.trim_start_matches(['b', 'B', 'd', 'D', 'h', 'H', 's']),
        None => text,
    };
    match digits {
        "0" => Some(0),
        "1" => Some(1),
        _ => None,
    }
}

fn tie_name(text: &str) -> Option<&str> {
    let ok = !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'));
    ok.then_some(text)
}

/// `signal` true, or `signal OP literal`, as the value it fixes.
fn tie_atom(text: &str) -> Option<(String, u64)> {
    let mut text = text.trim();
    while let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        text = inner.trim();
    }
    for (op, equal) in [("==", true), ("!=", false)] {
        if let Some((l, r)) = text.split_once(op) {
            let (l, r) = (l.trim(), r.trim());
            let (signal, value) = match (tie_name(l), tie_literal(r), tie_literal(l), tie_name(r)) {
                (Some(n), Some(v), _, _) => (n, v),
                (_, _, Some(v), Some(n)) => (n, v),
                _ => return None,
            };
            return Some((signal.to_string(), if equal { value } else { 1 - value }));
        }
    }
    tie_name(text).map(|n| (n.to_string(), 1))
}

/// mununu#1468 — the ties of an invariant assumption whose body says NOTHING ELSE: every part
/// of `body` is a signal held at 0 or at 1 (the rows of [`assumed_ties`] that give a value,
/// and their conjunctions). `None` when some part is anything else (a disjunction, which is
/// also what a kept `disable iff` makes of the body; a comparison with another signal or
/// with another value; a constant), when the body fixes nothing, and when it holds one
/// signal at both values.
///
/// For a body this reads, tying each signal (when it is a one-bit primary input, which the
/// caller checks) gives exactly the runs the assumption keeps: the reading of the
/// recoverability verbs, which have no other way to apply an assumption.
// SOUNDNESS: exact. `Some` only when the body is equivalent to the conjunction of the pairs
// returned, so the model with those inputs tied has the runs on which the assumption holds
// at every cycle, and no other. Cases: `x1468_an_assumption_that_only_ties_inputs_is_read_whole`.
pub fn exact_ties(
    formula: &crate::mu_calculus::Formula,
    body: crate::mu_calculus::NodeId,
) -> Option<Vec<(String, u64)>> {
    use crate::mu_calculus::Node as F;
    fn walk(
        f: &crate::mu_calculus::Formula,
        id: crate::mu_calculus::NodeId,
        positive: bool,
        out: &mut Vec<(String, u64)>,
    ) -> bool {
        match f.node(id) {
            F::Predicate(text) => match tie_atom(text) {
                Some((signal, value)) => {
                    out.push((signal, if positive { value } else { 1 - value }));
                    true
                }
                None => false,
            },
            F::Not(inner) => walk(f, *inner, !positive, out),
            F::And(l, r) if positive => walk(f, *l, positive, out) && walk(f, *r, positive, out),
            F::Or(l, r) if !positive => walk(f, *l, positive, out) && walk(f, *r, positive, out),
            _ => false,
        }
    }
    let mut out = Vec::new();
    if !walk(formula, body, true, &mut out) || out.is_empty() {
        return None;
    }
    out.sort();
    out.dedup();
    let contradicts = out.iter().any(|(n, v)| out.contains(&(n.clone(), 1 - v)));
    (!contradicts).then_some(out)
}

/// mununu#1450 — the inputs the body of an invariant assumption (`assume property (B)`, the
/// `B` of [`crate::adapter::btor2::assume_monitor::AssumeShape::Invariant`]) holds at one
/// value at every cycle, as `(signal, value)`: the same tie a `--pin` writes.
///
/// | the assumption | read as |
/// |---|---|
/// | `rst`, `!rst`, with or without a clocking event | `rst=1`, `rst=0` |
/// | `rst == 1'b0`, `rst == 0`, `rst != 1`, `1'b0 == rst` and the same with 1 | the value |
/// | `!(rst == 0)`, `!!rst` | the value |
/// | `a && b` | the ties of both |
/// | `a \|\| b`, which is also what a kept `disable iff (d)` makes of the body | none: neither side is fixed |
/// | a comparison with another signal, or with a value other than 0 or 1 | none |
///
/// A name that is no one-bit primary input of the model is dropped by [`frozen_under`].
// SOUNDNESS: a pair is returned only when the body implies it at every cycle, so tying the
// input in a copy of the model removes no run the assumption keeps. The readers only turn a
// `holds` into `unknown`. Cases: `x1450_the_ties_an_assumption_writes`.
pub fn assumed_ties(
    formula: &crate::mu_calculus::Formula,
    body: crate::mu_calculus::NodeId,
) -> Vec<(String, u64)> {
    use crate::mu_calculus::Node as F;
    fn walk(
        f: &crate::mu_calculus::Formula,
        id: crate::mu_calculus::NodeId,
        positive: bool,
        out: &mut Vec<(String, u64)>,
    ) {
        match f.node(id) {
            F::Predicate(text) => {
                if let Some((signal, value)) = tie_atom(text) {
                    out.push((signal, if positive { value } else { 1 - value }));
                }
            }
            F::Not(inner) => walk(f, *inner, !positive, out),
            // `a && b` fixes what each side fixes; `!(a || b)` is `!a && !b`.
            F::And(l, r) if positive => {
                walk(f, *l, positive, out);
                walk(f, *r, positive, out);
            }
            F::Or(l, r) if !positive => {
                walk(f, *l, positive, out);
                walk(f, *r, positive, out);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(formula, body, true, &mut out);
    out.sort();
    out.dedup();
    // The same signal at both values is a contradiction, not a tie (mununu#1449 reports it).
    let both: HashSet<String> = out
        .iter()
        .filter(|(n, v)| out.contains(&(n.clone(), 1 - v)))
        .map(|(n, _)| n.clone())
        .collect();
    out.retain(|(n, _)| !both.contains(n));
    out
}

/// mununu#1450 — [`frozen_by_ties`] of the model with the inputs the applied assumptions hold
/// tied as well: `assumed` is `(signal, value, the assumption's name)`. An entry that names no
/// one-bit primary input of `tied_btor2` (an internal net, a wider signal, an input a
/// declaration already tied) is not a tie and is left out.
pub fn frozen_under(tied_btor2: &str, assumed: &[(String, u64, String)]) -> Option<FrozenByTies> {
    let ties: Vec<ImpliedTie> = assumed
        .iter()
        .map(|(signal, value, by)| ImpliedTie {
            signal: signal.clone(),
            value: *value,
            by: by.clone(),
            strength: TieStrength::Always,
        })
        .collect();
    frozen_under_ties(tied_btor2, &ties)
}

/// The named one-bit primary inputs of a model that are still free (a tied one is a constant).
fn free_one_bit_inputs(tied_btor2: &str) -> HashSet<String> {
    let one_bit_sorts: HashSet<&str> = tied_btor2
        .lines()
        .filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            (t.len() >= 4 && t[1] == "sort" && t[2] == "bitvec" && t[3] == "1").then(|| t[0])
        })
        .collect();
    tied_btor2
        .lines()
        .filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            (t.len() >= 4 && t[1] == "input" && one_bit_sorts.contains(t[2]) && t[3] != ";")
                .then(|| t[3].to_string())
        })
        .collect()
}

/// mununu#1464 — [`frozen_under`] for ties of any [`TieStrength`].
pub fn frozen_under_ties(tied_btor2: &str, assumed: &[ImpliedTie]) -> Option<FrozenByTies> {
    if assumed.is_empty() {
        return frozen_by_ties(tied_btor2);
    }
    let inputs = free_one_bit_inputs(tied_btor2);
    let applies: Vec<&ImpliedTie> = assumed
        .iter()
        .filter(|t| inputs.contains(t.signal.as_str()) && t.value <= 1)
        .collect();
    let pins: Vec<(String, u64)> = applies
        .iter()
        .map(|t| (t.signal.clone(), t.value))
        .collect();
    let (pinned, _) = crate::adapter::btor2::pin::pin_inputs_to_constants(tied_btor2, &pins);
    let named: Vec<(String, String)> = applies
        .iter()
        .map(|t| (t.signal.clone(), t.by.clone()))
        .collect();
    let mut frozen = frozen_by_ties(&pinned)?.assumed(&named);
    frozen.strengths = applies
        .iter()
        .map(|t| (t.signal.clone(), t.strength.clone()))
        .collect();
    Some(frozen)
}

/// mununu#1464 — the free one-bit inputs of `model_btor2` the applied assumptions read: the
/// named one-bit primary inputs in the cone of influence of the assumption monitor
/// ([`crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL`]), through registers too.
/// Sorted. Empty for a model with no monitor. Only these can be fixed by the assumptions.
pub fn inputs_the_assumptions_read(model_btor2: &str) -> Vec<String> {
    use crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL;
    let Ok(file) = parser::parse(model_btor2) else {
        return Vec::new();
    };
    let monitored = file
        .lines
        .iter()
        .any(|l| matches!(&l.node, Node::Op { symbol: Some(s), .. } if s == ASSUME_OK_SYMBOL));
    if !monitored {
        return Vec::new();
    }
    let cone =
        crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &[ASSUME_OK_SYMBOL.to_string()]);
    let free = free_one_bit_inputs(model_btor2);
    let mut out: Vec<String> = file
        .lines
        .iter()
        .filter(|l| cone.contains(&l.nid))
        .filter_map(|l| match &l.node {
            Node::Input {
                symbol: Some(name), ..
            } if free.contains(name) => Some(name.clone()),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What [`implied_tie`] found for one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Implied {
    /// The assumptions hold it at this value, at every cycle or from some cycle on.
    Tied(u64, TieStrength),
    /// Some run that keeps the assumptions has it at 0 infinitely often, and some run at 1.
    Free,
    /// No run keeps the assumptions for ever, so they fix nothing: the contradiction is
    /// reported where the consistency of the assumptions is (mununu#1449).
    NoRun,
    /// A question was not answered; the reason.
    Undecided(String),
}

/// mununu#1464 — the questions [`implied_tie`] asks about the input `signal`, in the syntax
/// of [`crate::mu_calculus::parser`], with `ok` the assumption monitor's signal:
/// `[some run that keeps the assumptions for ever has signal == 0 at some cycle, the same
/// with 1, some such run has signal == 0 infinitely often, the same with 1]`.
pub fn implied_tie_questions(signal: &str) -> [String; 4] {
    let ok = crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL;
    // `EF (ok ∧ signal = v ∧ EG ok)`.
    let once =
        |v: u8| format!("mu Y. (({ok} && (({signal} == {v}) && (nu Z. ({ok} && <> Z)))) || <> Y)");
    // `E (G ok ∧ GF signal = v)`.
    let again = |v: u8| format!("nu Z. (mu Y. ({ok} && ((({signal} == {v}) && <> Z) || <> Y)))");
    [once(0), once(1), again(0), again(1)]
}

/// mununu#1464 — what the applied assumptions, the pins and the declared resets of a run
/// imply together for the one-bit input `signal`: whether every run that keeps the
/// assumptions for ever has it at one value, at every cycle or from some cycle on.
///
/// `holds` decides one formula of [`implied_tie_questions`] on the model the verdicts are
/// computed on (the monitor in, the pins and the declared resets tied): `Ok(true)` when the
/// formula holds at the start states, `Ok(false)` when it does not, `Err` with the reason when
/// it gives no answer. The questions are asked in order and only as far as needed.
///
/// | some run has `signal == 0` | some run has `signal == 1` | read as |
/// |---|---|---|
/// | no | no | no run keeps the assumptions: [`Implied::NoRun`] |
/// | no | yes | tied to 1 at every cycle |
/// | yes | no | tied to 0 at every cycle |
/// | yes | yes | asked again with "infinitely often": one "no" is a tie from some cycle on, two "yes" is [`Implied::Free`] |
/// | not answered | | [`Implied::Undecided`] |
///
/// It covers every way of writing the tie, because the way is not read: `rst_n |-> 1'b0`,
/// `!(rst_n && 1'b1)`, a wire or an `always_comb` of the input, two assumptions that fix it
/// between them (`rst_n == en` and `!en`), an assumption and a pin (`rst_n || go` with
/// `--pin go=0`), a register copy (`r1 <= rst_n` and `!r1`), and `started |-> !rst_n`, which
/// leaves the input free at the first cycle only.
///
/// engine: `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint, the inputs the
/// questions read sampled into the state), on the cone of the assumption monitor and the
/// input; role: decider of the tie, which guards a `holds` and never makes one. The caller
/// asks only about an input whose tie would change what a row reports.
// SOUNDNESS: a tie is reported only when the engine shows that no run keeping the
// assumptions for ever has the input at the other value (at any cycle, or infinitely often),
// so tying it in a copy of the model removes no such run from some cycle on; the readers
// ([`FrozenByTies::read_by`], [`FrozenByTies::tied_not_declared`]) only turn a `holds` into
// `unknown`, and the second is not asked of a tie that starts late. An undecided input is
// read at both levels and withholds on the possibility, never keeps a `holds`. Cases: the
// ways of writing a tie of the issue, the controls that must not be read as one, and an
// engine that gives no answer, in `x1464_a_reset_the_assumptions_tie_is_read_whatever_the_way_it_is_written`.
pub fn implied_tie(signal: &str, holds: &mut dyn FnMut(&str) -> Result<bool, String>) -> Implied {
    let [once0, once1, again0, again1] = implied_tie_questions(signal);
    let (some0, some1) = match (holds(&once0), holds(&once1)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Implied::Undecided(why),
    };
    match (some0, some1) {
        (false, false) => Implied::NoRun,
        (false, true) => Implied::Tied(1, TieStrength::Always),
        (true, false) => Implied::Tied(0, TieStrength::Always),
        (true, true) => match (holds(&again0), holds(&again1)) {
            (Ok(true), Ok(true)) => Implied::Free,
            (Ok(false), Ok(true)) => Implied::Tied(1, TieStrength::FromSomeCycleOn),
            (Ok(true), Ok(false)) => Implied::Tied(0, TieStrength::FromSomeCycleOn),
            // Each value recurs on no run, and each occurs on some run that keeps the
            // assumptions for ever: the two answers disagree.
            (Ok(false), Ok(false)) => Implied::Undecided(
                "the answers of the engine to the four questions contradict each other".to_string(),
            ),
            (Err(why), _) | (_, Err(why)) => Implied::Undecided(why),
        },
    }
}

/// The atoms of a property that read the design: the assumption monitor
/// ([`crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL`]) a guarded row also reads is
/// not part of it, and its register reads every input an assumption names.
pub fn design_atoms(atoms: Vec<String>) -> Vec<String> {
    atoms
        .into_iter()
        .filter(|a| a != crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL)
        .collect()
}

fn settles(state: &State, cell: Nid) -> bool {
    state.get(&cell).is_some_and(|w| known(w).is_some())
}

/// A register's bits for a message: in decimal when all are known, bit by bit otherwise.
fn shown(word: &[u8]) -> String {
    match known(word) {
        Some(v) => v.to_biguint().to_string(),
        None => format!(
            "0b{}",
            word.iter()
                .rev()
                .map(|b| match *b {
                    B0 => '0',
                    B1 => '1',
                    _ => 'x',
                })
                .collect::<String>()
        ),
    }
}

/// What each tie of the model does to its registers. `None` when the model has no tie that a
/// register reads (the usual case with nothing declared and nothing pinned).
pub fn frozen_by_ties(tied_btor2: &str) -> Option<FrozenByTies> {
    // The ties, as `pin` writes them: `<nid> one|zero <sort> <name>`.
    let written: Vec<(Nid, String, bool)> = tied_btor2
        .lines()
        .filter_map(|line| {
            let mut tokens = line.split_whitespace();
            let nid: Nid = tokens.next()?.parse().ok()?;
            let value = match tokens.next()? {
                "one" => true,
                "zero" => false,
                _ => return None,
            };
            tokens.next()?;
            let name = tokens.next()?;
            (!name.starts_with(';')).then(|| (nid, name.to_string(), value))
        })
        .collect();
    // mununu#1466 — on a design clocked on both edges a tie holds the input and its copy for
    // the falling edge (`pin::pin_inputs_to_constants`): one tie, by the input's name, with
    // both nodes.
    let fall = crate::adapter::btor2::both_edges::FALL_SUFFIX;
    let mut ties: Vec<(Vec<Nid>, String, bool)> = Vec::new();
    for (nid, name, value) in &written {
        let base = name.strip_suffix(fall).unwrap_or(name);
        let paired = base != name
            && written
                .iter()
                .any(|(_, other, v)| other == base && v == value);
        if paired {
            continue;
        }
        let mut nodes = vec![*nid];
        nodes.extend(
            written
                .iter()
                .filter(|(_, other, v)| {
                    v == value && other.strip_suffix(fall) == Some(name.as_str())
                })
                .map(|(n, _, _)| *n),
        );
        ties.push((nodes, name.clone(), *value));
    }
    if ties.is_empty() {
        return None;
    }
    let file = parser::parse(tied_btor2).ok()?;
    let facts = {
        let sim = Sim::new(&file);
        // The nodes that read `seed` through operators only. One pass: a BTOR2 operand is
        // defined before its use.
        let reading = |seed: Nid| -> HashSet<Nid> {
            let mut reads: HashSet<Nid> = HashSet::from([seed]);
            for line in &file.lines {
                if let Node::Op { args, .. } = &line.node
                    && args.iter().any(|a| reads.contains(&a.nid()))
                {
                    reads.insert(line.nid);
                }
            }
            reads
        };
        // Cheap first: a tie no register reads does nothing.
        let read: Vec<(Vec<Nid>, String, bool)> = ties
            .into_iter()
            .filter(|(nodes, _, _)| {
                nodes.iter().any(|tie| {
                    let direct = reading(*tie);
                    sim.cells
                        .iter()
                        .any(|c| c.next.is_some_and(|n| direct.contains(&n.nid())))
                })
            })
            .collect();
        if read.is_empty() {
            return None;
        }
        let none = HashMap::new();
        // Every tie of the model, read or not: a register that reads one does not run on
        // its own.
        let tie_nodes: Vec<Nid> = written.iter().map(|(nid, _, _)| *nid).collect();
        // mununu#1468 — from any state, a free-running divider followed value by value
        // (`Sim::settle_from_any`): a register written when it ticks has its value.
        let at_tie = sim.settle_from_any(&none, &tie_nodes);
        // mununu#1478 — a divider wider than that is not followed, and a register written
        // when it ticks is then unknown at both levels of the tie. The closed reading below
        // takes such a divider at any value, as it takes an enable that is a free input.
        // SOUNDNESS: withholding only (the closed reading's one reader). Cases and the test:
        // `x1478_a_tie_behind_a_divider_past_the_bound_is_withheld_not_passed`.
        let any_value = |cells: &[Nid]| -> HashMap<Nid, Word> {
            sim.cells
                .iter()
                .filter(|c| cells.contains(&c.nid))
                .map(|c| (c.nid, vec![BX; c.width as usize]))
                .collect()
        };
        let not_followed_at_tie = sim.not_followed(&none, &tie_nodes);
        let closed_at_tie = sim.closed_from_nothing(&any_value(&not_followed_at_tie));
        let mut not_followed = not_followed_at_tie.clone();
        let start = sim.initial_state();
        let ties: Vec<TieFacts> = read
            .into_iter()
            .map(|(nodes, name, value)| {
                let other: HashMap<Nid, Word> = nodes
                    .iter()
                    .map(|tie| (*tie, vec![u8::from(!value)]))
                    .collect();
                let at_other = sim.settle_from_any(&other, &tie_nodes);
                let not_followed_at_other = sim.not_followed(&other, &tie_nodes);
                let mut other_closed = other.clone();
                other_closed.extend(any_value(&not_followed_at_other));
                let closed_at_other = sim.closed_from_nothing(&other_closed);
                for cell in &not_followed_at_other {
                    if !not_followed.contains(cell) {
                        not_followed.push(*cell);
                    }
                }
                let closed = (!not_followed_at_tie.is_empty() || !not_followed_at_other.is_empty())
                    .then(|| (closed_at_tie.clone(), closed_at_other.clone()));
                // The copies of the tie under an enable.
                let copies: Vec<Nid> = sim
                    .cells
                    .iter()
                    .map(|c| c.nid)
                    .filter(|c| {
                        !settles(&at_tie, *c)
                            && !settles(&at_other, *c)
                            && settles(&closed_at_tie, *c)
                            && settles(&closed_at_other, *c)
                            && closed_at_tie.get(c) != closed_at_other.get(c)
                    })
                    .collect();
                let copies = (!copies.is_empty()).then(|| {
                    let kept = |closed: &State, mut held: HashMap<Nid, Word>| {
                        for c in &copies {
                            if let Some(w) = closed.get(c) {
                                held.insert(*c, w.clone());
                            }
                        }
                        sim.settle_from_any(&held, &tie_nodes)
                    };
                    let with_tie = kept(&closed_at_tie, HashMap::new());
                    let with_other = kept(&closed_at_other, other.clone());
                    (copies, with_tie, with_other)
                });
                TieFacts {
                    label: format!("{name}={}", u8::from(value)),
                    at_other,
                    copies,
                    closed,
                }
            })
            .collect();
        let memories: HashSet<Nid> = sim
            .cells
            .iter()
            .filter(|c| c.memory.is_some())
            .map(|c| c.nid)
            .collect();
        (at_tie, start, ties, memories, not_followed)
    };
    let (at_tie, start, ties, memories, not_followed) = facts;
    Some(FrozenByTies {
        file,
        at_tie,
        start,
        ties,
        memories,
        assumed: HashMap::new(),
        strengths: HashMap::new(),
        not_followed,
    })
}

impl FrozenByTies {
    /// mununu#1450 — say which ties an `assume` of the source wrote: `(signal, assumption)`.
    /// The notes of such a tie name the assumption where they would name `--pin`.
    pub fn assumed(mut self, ties: &[(String, String)]) -> Self {
        self.assumed = ties.iter().cloned().collect();
        self
    }

    fn assumed_by(&self, label: &str) -> Option<String> {
        self.assumed
            .get(label.split('=').next().unwrap_or(label))
            .cloned()
    }

    fn strength(&self, label: &str) -> TieStrength {
        self.strengths
            .get(label.split('=').next().unwrap_or(label))
            .cloned()
            .unwrap_or_default()
    }

    /// The signals of the ties this model has, `NAME` of each `NAME=VALUE`.
    pub fn tied_signals(&self) -> Vec<&str> {
        self.ties
            .iter()
            .map(|t| t.label.split('=').next().unwrap_or(&t.label))
            .collect()
    }

    /// The name a note gives a register: the design's, or the signals that read it.
    fn names(&self, cells: &[Nid]) -> Vec<String> {
        let names = parser::canonical_register_names(&self.file);
        let unnamed = crate::adapter::btor2::reset_init::storage_read_by(
            &self.file,
            cells.iter().copied().filter(|c| !names.contains_key(c)),
        );
        let mut out: Vec<String> = cells
            .iter()
            .filter_map(|c| names.get(c).or_else(|| unnamed.get(c)).cloned())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The registers of `cone` a tie freezes, when the rule of [`held_in_reset`] says the tie
    /// holds the design in reset: `at_tie` and `at_other` are the settled registers at the two
    /// levels.
    fn frozen(
        cone: &HashSet<Nid>,
        frontier: &HashSet<Nid>,
        at_tie: &State,
        at_other: &State,
    ) -> Option<Vec<Nid>> {
        let frozen: Vec<Nid> = cone
            .iter()
            .copied()
            .filter(|c| settles(at_tie, *c) && !settles(at_other, *c))
            .collect();
        if frozen.is_empty() {
            return None;
        }
        let released = cone
            .iter()
            .any(|c| settles(at_other, *c) && !settles(at_tie, *c));
        let read_directly = !frontier.is_empty()
            && frontier.iter().all(|c| settles(at_tie, *c))
            && frontier.iter().any(|c| frozen.contains(c));
        (!released || read_directly).then_some(frozen)
    }

    /// The first tie that holds the design in reset for the property over `atoms`
    /// ([`held_in_reset`]).
    pub fn read_by(&self, atoms: &[String]) -> Option<HeldInReset> {
        let cone = self.registers_in_cone(atoms);
        let frontier = crate::adapter::btor2::dep_graph::frontier_state_nids(&self.file, atoms);
        let held = |tie: &TieFacts, frozen: Vec<Nid>, through: &[Nid]| HeldInReset {
            tie: tie.label.clone(),
            registers: self.names(&frozen),
            through: self.names(through),
            assumed_by: self.assumed_by(&tie.label),
            strength: self.strength(&tie.label),
            unfollowed: if through.is_empty() {
                Vec::new()
            } else {
                self.names(&self.not_followed)
            },
        };
        self.ties
            .iter()
            .find_map(|tie| {
                Self::frozen(&cone, &frontier, &self.at_tie, &tie.at_other)
                    .map(|frozen| held(tie, frozen, &[]))
            })
            .or_else(|| {
                // The property reads only registers that have one value at each level (the
                // stages of a synchroniser, a reset-done flag): they do not say which level
                // is the reset. The other registers of the model do.
                self.ties.iter().find_map(|tie| {
                    let carriers: Vec<Nid> = cone
                        .iter()
                        .copied()
                        .filter(|c| {
                            settles(&self.at_tie, *c)
                                && settles(&tie.at_other, *c)
                                && self.at_tie.get(c) != tie.at_other.get(c)
                        })
                        .collect();
                    if carriers.is_empty() {
                        return None;
                    }
                    let frozen_somewhere = self
                        .at_tie
                        .keys()
                        .any(|c| settles(&self.at_tie, *c) && !settles(&tie.at_other, *c));
                    let released_somewhere = self
                        .at_tie
                        .keys()
                        .any(|c| settles(&tie.at_other, *c) && !settles(&self.at_tie, *c));
                    (frozen_somewhere && !released_somewhere).then(|| held(tie, carriers, &[]))
                })
            })
            .or_else(|| {
                self.ties.iter().find_map(|tie| {
                    let (copies, with_tie, with_other) = tie.copies.as_ref()?;
                    // The copies are tied here, so they are no evidence themselves.
                    let frozen: Vec<Nid> = Self::frozen(&cone, &frontier, with_tie, with_other)?
                        .into_iter()
                        .filter(|c| !copies.contains(c))
                        .collect();
                    (!frozen.is_empty()).then(|| held(tie, frozen, copies))
                })
            })
            .or_else(|| {
                // mununu#1478 — registers written under an enable a divider drives, the
                // divider past what the simulation follows value by value: unknown at both
                // levels above, and frozen at the tie's level in the set the design does
                // not leave once it is in it. Each is its own `through`: frozen once it
                // has been written, which the run is not shown to reach.
                self.ties.iter().find_map(|tie| {
                    let (closed_at_tie, closed_at_other) = tie.closed.as_ref()?;
                    let frozen = Self::frozen(&cone, &frontier, closed_at_tie, closed_at_other)?;
                    Some(held(tie, frozen.clone(), &frozen))
                })
            })
    }

    fn registers_in_cone(&self, atoms: &[String]) -> HashSet<Nid> {
        crate::adapter::btor2::dep_graph::cone_leaf_nids(&self.file, atoms)
            .into_iter()
            .filter(|n| self.at_tie.contains_key(n))
            .collect()
    }

    /// mununu#1431 — the first tie that is no declared reset (`declared`, by name) and that
    /// leaves a register in the cone of influence of `atoms` at a start value its other level
    /// would have replaced: a bit the run starts at one value, that the other level of the
    /// tie fixes at the other value from any state, and that the tie's own level does not
    /// fix there. Bit by bit, so a reset that loads part of a register is seen
    /// (mununu#1448).
    ///
    /// A declared reset is not asked: the run starts from the state it leaves
    /// ([`crate::adapter::btor2::reset_init::inject_reset_init`]). A register that starts at
    /// the value the other level loads, or at any value, is not reported either: the start
    /// states include the one that reset leaves.
    // SOUNDNESS: a `Some` only ever turns a strict `holds` into `unknown`
    // (`run_verdict::strict_reading`); the verdict itself is not touched: it is correct for the
    // design with the input tied, which is what the tie asked for. A `None` is the behaviour
    // before. Cases and the test: `x1431_a_reset_tied_inactive_and_not_declared_is_named`
    // (a pin at the running level on a register with an initializer the reset replaces: `Some`;
    // the same register with no initializer, or with the initializer equal to the reset value:
    // `None`; the same tie declared as the reset: `None`; a property that reads another
    // register: `None`; the pin at the reset level: `None` here, held in reset there; a reset
    // that loads one bit of a register, and a register behind a synchroniser: `Some`).
    pub fn tied_not_declared(
        &self,
        atoms: &[String],
        declared: &[String],
    ) -> Option<TiedNotDeclared> {
        let cone = self.registers_in_cone(atoms);
        self.ties
            .iter()
            .filter(|tie| {
                let signal = tie.label.split('=').next().unwrap_or(&tie.label);
                !declared.iter().any(|d| d == signal)
            })
            // mununu#1464 — a tie that starts late leaves the first cycles to the reset.
            .filter(|tie| self.strength(&tie.label) != TieStrength::FromSomeCycleOn)
            .find_map(|tie| {
                let mut stale: Vec<(Nid, String, String)> = cone
                    .iter()
                    .filter(|c| !self.memories.contains(c))
                    .filter_map(|c| {
                        let (start, loaded) = (self.start.get(c)?, tie.at_other.get(c)?);
                        let here = self.at_tie.get(c)?;
                        let replaced = start
                            .iter()
                            .zip(loaded)
                            .zip(here)
                            .any(|((s, l), h)| *s != BX && *l != BX && s != l && h != l);
                        replaced.then(|| (*c, shown(start), shown(loaded)))
                    })
                    .collect();
                if stale.is_empty() {
                    return None;
                }
                let mut registers: Vec<(String, String, String)> = stale
                    .drain(..)
                    .map(|(c, start, loaded)| {
                        let name = self
                            .names(&[c])
                            .pop()
                            .unwrap_or_else(|| "an unnamed register".to_string());
                        (name, start, loaded)
                    })
                    .collect();
                registers.sort();
                registers.dedup();
                Some(TiedNotDeclared {
                    tie: tie.label.clone(),
                    registers,
                    assumed_by: self.assumed_by(&tie.label),
                    strength: self.strength(&tie.label),
                })
            })
    }
}

/// The note of a tie that keeps the run out of a reset of the design ([`tied_not_declared`]):
/// what was shown, and what to change, in the names of the flags that wrote the tie.
pub fn tied_not_declared_note(
    tied: &TiedNotDeclared,
) -> crate::adapter::slang::verify_auto::VerificationNote {
    let signal = tied.tie.split('=').next().unwrap_or(&tied.tie);
    let shown = tied
        .registers
        .iter()
        .take(4)
        .map(|(name, start, loaded)| {
            format!("{name} starts at {start} and is loaded with {loaded}")
        })
        .collect::<Vec<_>>()
        .join("; ");
    let listed = match tied.registers.len().saturating_sub(4) {
        0 => shown,
        more => format!("{shown}; and {more} more"),
    };
    let (by, remedy, detail) = match &tied.assumed_by {
        None => (
            String::new(),
            format!(
                "declare it with `--reset {signal}=low|high` (API `resets`) in place of the \
                 `--pin` (API `pins`)"
            ),
            "A `--pin` ties an input and nothing more: it writes no start state.".to_string(),
        ),
        Some(assumption) => (
            format!(" by the assumption `{assumption}`"),
            format!("declare it with `--reset {signal}=low|high` (API `resets`)"),
            format!(
                "The assumption `{assumption}` of the source holds `{signal}` at one level at \
                 every cycle, which ties it as a `--pin` would, and writes no start state."
            ),
        ),
    };
    // mununu#1464 — the tie was not decided: the note says so, and the strict reading is
    // withheld on the possibility.
    let (is_tied, detail) = match &tied.strength {
        TieStrength::Undecided(why) => (
            format!("may be tied ({}; not decided)", tied.tie),
            format!(
                "mununu could not decide whether the applied assumptions, with the pins and \
                 the declared resets of this run, hold `{signal}` at that level at every \
                 cycle ({why}): a mununu limitation, nothing to change in the design. If they \
                 do: {detail}"
            ),
        ),
        _ => (format!("is tied ({})", tied.tie), detail),
    };
    crate::adapter::slang::verify_auto::VerificationNote {
        kind: RESET_TIED_NOT_DECLARED.to_string(),
        level: crate::adapter::slang::verify_auto::NoteLevel::ScopeCaveat,
        summary: format!(
            "`{signal}` {is_tied}{by} and is not declared as a reset, and at its other level \
             it loads registers with values that are not the ones this run starts them at \
             ({listed}): the run never passes through that reset, so a HOLDS is about the \
             design from its initial values with `{signal}` tied, not about the design after \
             reset. If `{signal}` is the design's reset, {remedy}: the run then starts from the \
             state the reset leaves"
        ),
        detail: format!(
            "{detail} A declared reset is applied before the run starts, until the design \
             settles, so a register it assigns starts at its reset value, whatever its \
             declaration initializer. The verdict of this run is unchanged; under `--strict` a \
             HOLDS of it is `unknown`. If `{signal}` is not a reset and the tie is what you \
             intend, the default reading is the one to use."
        ),
        items: tied
            .registers
            .iter()
            .take(8)
            .map(|(name, _, _)| name.clone())
            .collect(),
        property: None,
    }
}

/// The kind of [`tied_not_declared_note`]; the strict reading of a run reads it.
pub const RESET_TIED_NOT_DECLARED: &str = "reset-tied-not-declared";

/// The note of a run a tie holds in reset ([`held_in_reset`]): what was shown, and what to
/// change, in the names of the flags that wrote the tie.
pub fn held_in_reset_note(
    held: &HeldInReset,
) -> crate::adapter::slang::verify_auto::VerificationNote {
    let list = |names: &[String]| {
        let shown = names.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
        match names.len().saturating_sub(8) {
            0 => shown,
            more => format!("{shown} and {more} more"),
        }
    };
    let listed = list(&held.registers);
    let signal = held.tie.split('=').next().unwrap_or(&held.tie);
    let (shown_how, other_level) = if held.through.is_empty() {
        (
            format!(
                "at that level registers the property depends on keep one constant value \
                 ({listed})"
            ),
            "With".to_string(),
        )
    } else if held.unfollowed.is_empty() {
        (
            format!(
                "once {} has sampled it (a copy of `{signal}` under an enable), registers the \
                 property depends on keep one constant value ({listed}); mununu cannot tell \
                 whether the run gets there, so the HOLDS is not kept",
                list(&held.through)
            ),
            "Once the copy has sampled it, with".to_string(),
        )
    } else {
        // mununu#1478 — the enable is driven by registers that run on their own, past the
        // width followed value by value.
        (
            format!(
                "once {} has been written from it (under an enable driven by {}: register(s) \
                 that run on their own, and that are together wider than the {} bits mununu \
                 follows value by value or sit in a model too large for that), registers the \
                 property depends on keep one constant value ({listed}); mununu does not show \
                 that the run gets there, so the HOLDS is not kept",
                list(&held.through),
                list(&held.unfollowed),
                crate::adapter::btor2::ternary::SPLIT_BITS
            ),
            "Once that has happened, with".to_string(),
        )
    };
    let (by, remedy, pin_too) = match &held.assumed_by {
        None => (
            String::new(),
            format!(
                "If `{signal}` is the design's reset, declare it with `--reset \
                 {signal}=low|high` (API `resets`) at the level at which the reset branch of \
                 the RTL is taken, and drop any `--pin` (API `pins`) on it"
            ),
            "A pin of the reset at its active level does the same.",
        ),
        Some(assumption) => (
            format!(" by the assumption `{assumption}` of the source"),
            format!(
                "If `{signal}` is the design's reset, remove or correct the assumption \
                 `{assumption}` and declare the reset with `--reset {signal}=low|high` (API \
                 `resets`), the level at which the reset branch of the RTL is taken"
            ),
            "An assumption that fixes an input at every cycle ties it as a `--pin` (API \
             `pins`) would.",
        ),
    };
    // mununu#1464 — how the assumptions tie it, when it is not at every cycle.
    let (holds_it, is_tied, how_sure) = match &held.strength {
        TieStrength::Always => (
            "the run holds the design in reset",
            format!("is tied ({})", held.tie),
            String::new(),
        ),
        TieStrength::FromSomeCycleOn => (
            "the run holds the design in reset from some cycle on",
            format!("is tied ({}) from some cycle of the run on", held.tie),
            " The applied assumptions leave the input free for a bounded number of cycles at \
             the start of the run and hold it at that level ever after."
                .to_string(),
        ),
        TieStrength::Undecided(why) => (
            "the run may hold the design in reset",
            format!("may be tied ({}; not decided)", held.tie),
            format!(
                " mununu could not decide whether the applied assumptions, with the pins and \
                 the declared resets of this run, hold `{signal}` at that level ({why}): a \
                 mununu limitation, nothing to change in the design. The HOLDS is withheld on \
                 the possibility."
            ),
        ),
    };
    crate::adapter::slang::verify_auto::VerificationNote {
        kind: HELD_IN_RESET.to_string(),
        level: crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat,
        summary: format!(
            "{holds_it}: `{signal}` {is_tied}{by} and {shown_how}, so \
             a HOLDS says nothing about the design out of reset and is reported `unknown`. \
             {remedy}"
        ),
        detail: format!(
            "{other_level} `{signal}` at the other level at least one of these registers \
             changes, so it is the tie that freezes them. A declared reset is held at the \
             level opposite to the one declared: `--reset {signal}=high` on a reset that is \
             active low holds it at 0, which is in reset. Read the active level from the \
             design's reset branch (`if (!{signal})` is active low, `if ({signal})` active \
             high), not from the signal's name. {pin_too} A VIOLATED is never withheld. If \
             holding `{signal}` there is what you intend, no flag keeps the verdict: a mununu \
             limitation.{how_sure}"
        ),
        items: held.registers.iter().take(8).cloned().collect(),
        property: None,
    }
}

/// The kind of [`held_in_reset_note`]; the run verdict reads it as the reason of the `unknown`.
pub const HELD_IN_RESET: &str = "held-in-reset";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::recoverability::apply_pins;

    /// A 2-bit counter with an active-low synchronous reset and an enable:
    /// `if (!rst_n) cnt <= 0; else if (en) cnt <= cnt + 1;`, and `seen`, which no reset writes.
    const COUNTER: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 input 1 rst_n
4 input 1 en
5 state 2 cnt
6 zero 2
7 one 2
8 add 2 5 7
9 ite 2 4 8 5
10 ite 2 3 9 6
11 next 2 5 10
12 state 1 seen
13 or 1 12 4
14 next 1 12 13
";

    /// The falsifier: `rst_n` is an input and no register's next value reads it.
    const RESET_WRITES_NOTHING: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 input 1 rst_n
4 input 1 en
5 state 2 cnt
7 one 2
8 add 2 5 7
9 ite 2 4 8 5
11 next 2 5 9
";

    /// The only register the reset writes is a flag that is constant at both levels:
    /// `if (!rst_n) done <= 0; else done <= 1;` is not a design the tie freezes at one level
    /// and frees at the other.
    const RESET_DONE_FLAG: &str = "\
1 sort bitvec 1
3 input 1 rst_n
5 state 1 done
6 zero 1
7 one 1
10 ite 1 3 7 6
11 next 1 5 10
";

    /// In reset the register loads an input: `if (!rst_n) cap <= d; else cap <= cap;`.
    const LOADS_IN_RESET: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 d
5 state 1 cap
10 ite 1 3 5 4
11 next 1 5 10
";

    fn tied(model: &str, resets: &[(&str, u64)], pins: &[(&str, u64)]) -> String {
        let own = |v: &[(&str, u64)]| -> Vec<(String, u64)> {
            v.iter().map(|(n, x)| (n.to_string(), *x)).collect()
        };
        apply_pins(model, &own(resets), &own(pins), &[])
            .expect("the declaration names an input")
            .btor2
    }

    /// The signals a property reads, by name, as
    /// [`crate::adapter::btor2::symbolic_bitblast::formula_seed_atoms`] gives them.
    fn atoms(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// The case table of the guard. A declared reset is `(signal, the inactive value held)`:
    /// `rst_n=low` holds it at 1, `rst_n=high` at 0.
    #[test]
    fn x1410_held_in_reset_cases() {
        // (the case, the model, resets, pins, the registers the property reads, held?)
        type Case<'a> = (
            &'a str,
            &'a str,
            &'a [(&'a str, u64)],
            &'a [(&'a str, u64)],
            &'a [&'a str],
            Option<&'a str>,
        );
        let cases: &[Case] = &[
            ("no tie", COUNTER, &[], &[], &["cnt"], None),
            (
                "the reset declared at its active level (`rst_n=low`)",
                COUNTER,
                &[("rst_n", 1)],
                &[],
                &["cnt"],
                None,
            ),
            (
                "an active-low reset declared `high`",
                COUNTER,
                &[("rst_n", 0)],
                &[],
                &["cnt"],
                Some("rst_n=0"),
            ),
            (
                "the reset pinned active (`--pin rst_n=0`)",
                COUNTER,
                &[],
                &[("rst_n", 0)],
                &["cnt"],
                Some("rst_n=0"),
            ),
            (
                "the reset pinned inactive (`--pin rst_n=1`)",
                COUNTER,
                &[],
                &[("rst_n", 1)],
                &["cnt"],
                None,
            ),
            (
                "held in reset, and the property reads only a register the reset does not write",
                COUNTER,
                &[("rst_n", 0)],
                &[],
                &["seen"],
                None,
            ),
            (
                "another input tied (`--pin en=0`): the counter is frozen, not by a constant",
                COUNTER,
                &[],
                &[("en", 0)],
                &["cnt"],
                None,
            ),
            (
                "the falsifier: a right declaration on a design whose reset writes no register",
                RESET_WRITES_NOTHING,
                &[("rst_n", 1)],
                &[],
                &["cnt"],
                None,
            ),
            (
                "the same design, the other level",
                RESET_WRITES_NOTHING,
                &[("rst_n", 0)],
                &[],
                &["cnt"],
                None,
            ),
            (
                "a reset-done flag, constant at both levels, the right declaration",
                RESET_DONE_FLAG,
                &[("rst_n", 1)],
                &[],
                &["done"],
                None,
            ),
            (
                "a reset-done flag, the wrong declaration: open, not detected",
                RESET_DONE_FLAG,
                &[("rst_n", 0)],
                &[],
                &["done"],
                None,
            ),
            (
                "a register that loads an input while in reset: open, not detected",
                LOADS_IN_RESET,
                &[("rst_n", 0)],
                &[],
                &["cap"],
                None,
            ),
        ];
        for (case, model, resets, pins, reads, want) in cases {
            let model = tied(model, resets, pins);
            let held = held_in_reset(&model, &atoms(reads));
            assert_eq!(
                held.as_ref().map(|h| h.tie.as_str()),
                *want,
                "{case}\n{model}"
            );
            if let Some(held) = held {
                assert_eq!(held.registers, vec!["cnt".to_string()], "{case}");
                let note = held_in_reset_note(&held);
                assert_eq!(note.kind, HELD_IN_RESET);
                assert_eq!(
                    note.level,
                    crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat
                );
                // The remedy is in the user's names: the flag, the API member, the signal.
                for part in ["--reset rst_n=low|high", "`resets`", "`--pin`", "cnt"] {
                    assert!(
                        note.summary.contains(part),
                        "{case}: `{part}` in {}",
                        note.summary
                    );
                }
            }
        }
    }

    /// The 2-bit counter of [`COUNTER`], reset through `rst_s` (a register): the reset reaches
    /// it through `front`, the registers in front of it. `counter_next` is node 35, the mux
    /// that clears the counter (node 31) or lets it run (node 34).
    fn behind(front: &str, counter_next: &str) -> String {
        format!(
            "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 en\n{front}\
             30 state 2 cnt\n31 zero 2\n32 one 2\n33 add 2 30 32\n34 ite 2 4 33 30\n\
             {counter_next}\n36 next 2 30 35\n"
        )
    }

    /// mununu#1432 — the tied reset is followed through the registers that only carry it. The
    /// class: what stands between the reset input and the registers it resets. Each front is
    /// run at both levels: the wrong one holds the design in reset (`Some`, naming the frozen
    /// registers), the right one does not (`None`: a correct declaration keeps its verdict).
    #[test]
    fn x1432_the_tied_reset_is_followed_through_the_registers_that_carry_it() {
        // `always_ff @(posedge clk) begin s1 <= rst_n; rst_s <= s1; end`, then
        // `if (!rst_s) cnt <= 0; else …` (the issue's design).
        let two_flop = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 3\n8 next 1 6 5\n",
            "35 ite 2 6 34 31",
        );
        // `s1 <= !rst_n; rst_s <= s1;`, and the counter is cleared when `rst_s` is 1.
        let inverted = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 -3\n8 next 1 6 5\n",
            "35 ite 2 6 31 34",
        );
        // Asynchronous assert, synchronous deassert: `always_ff @(posedge clk or negedge
        // rst_n) if (!rst_n) {s1, rst_s} <= 0; else {s1, rst_s} <= {1'b1, s1};`, as
        // `async2sync` writes it (each register read under a mux of the reset).
        let async_assert = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 zero 1\n8 one 1\n9 ite 1 3 5 7\n10 ite 1 3 6 7\n\
             11 ite 1 3 8 7\n12 next 1 5 11\n13 ite 1 3 9 7\n14 next 1 6 13\n",
            "35 ite 2 10 34 31",
        );
        // A "reset done" flag in front of the design: `if (!rst_n) done <= 0; else done <= 1;`
        // and `if (!done) cnt <= 0; else …`.
        let done_flag = behind(
            "5 state 1 done\n7 zero 1\n8 one 1\n9 ite 1 3 8 7\n10 next 1 5 9\n",
            "35 ite 2 5 34 31",
        );
        // A reset stretcher: `if (!rst_n) rc <= 0; else if (rc != 3) rc <= rc + 1;` and the
        // design is in reset until `rc == 3`. `rc` counts out of reset; it is itself frozen,
        // and so is the counter that reads it.
        let stretcher = behind(
            "5 state 2 rc\n6 ones 2\n7 eq 1 5 6\n8 one 2\n9 add 2 5 8\n10 ite 2 7 5 9\n\
             11 zero 2\n12 ite 2 3 10 11\n13 next 2 5 12\n",
            "35 ite 2 7 34 31",
        );
        // Behind the synchroniser, a register that counts while in reset
        // (`if (!rst_s) wd <= wd + 1;`): it is not in the cone of the property.
        let counts_in_reset = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 3\n8 next 1 6 5\n9 state 2 wd\n\
             10 one 2\n11 add 2 9 10\n12 ite 2 6 9 11\n13 next 2 9 12\n",
            "35 ite 2 6 34 31",
        );
        // (the front, the model, the wrong level of `rst_n`, the frozen registers named there)
        let fronts: &[(&str, &str, u64, Option<&[&str]>)] = &[
            ("a two-flop synchroniser", &two_flop, 0, Some(&["cnt"])),
            ("an inverted first stage", &inverted, 0, Some(&["cnt"])),
            (
                "asynchronous assert, synchronous deassert",
                &async_assert,
                0,
                Some(&["cnt"]),
            ),
            ("a reset-done flag in front", &done_flag, 0, Some(&["cnt"])),
            ("a reset stretcher", &stretcher, 0, Some(&["cnt", "rc"])),
            (
                "a register behind the synchroniser that counts while in reset (mununu#1448; \
                 not detected while every reader of the tie had to settle)",
                &counts_in_reset,
                0,
                Some(&["cnt"]),
            ),
        ];
        for (front, model, wrong, frozen) in fronts {
            for by_pin in [false, true] {
                let tie = |level: u64| -> String {
                    if by_pin {
                        tied(model, &[], &[("rst_n", level)])
                    } else {
                        tied(model, &[("rst_n", level)], &[])
                    }
                };
                let held = held_in_reset(&tie(*wrong), &atoms(&["cnt"]));
                assert_eq!(
                    held.as_ref().map(|h| h.tie.clone()),
                    frozen.map(|_| format!("rst_n={wrong}")),
                    "{front}, the wrong level, by pin: {by_pin}"
                );
                if let (Some(held), Some(frozen)) = (held, frozen) {
                    assert_eq!(&held.registers, frozen, "{front}");
                    assert!(held.through.is_empty(), "{front}: shown from any state");
                    assert_eq!(held.assumed_by, None);
                }
                assert_eq!(
                    held_in_reset(&tie(1 - *wrong), &atoms(&["cnt"])),
                    None,
                    "{front}, the right level, by pin: {by_pin}: a correct run keeps its verdict"
                );
            }
        }
    }

    /// mununu#1431 — a reset tied with a pin at the level the design runs under, and not
    /// declared: named when a register the property reads starts at a value that reset would
    /// replace, and only then.
    #[test]
    fn x1431_a_reset_tied_inactive_and_not_declared_is_named() {
        // `COUNTER` with `logic [1:0] cnt = 1;`: the reset loads 0.
        let initialised = format!("{COUNTER}15 init 2 5 7\n");
        // The initializer equal to the reset value.
        let same_value = format!("{COUNTER}15 init 2 5 6\n");
        let none: &[String] = &[];
        let declared = &["rst_n".to_string()];
        // (the case, the model, the pin, the property's register, the declared resets, named?)
        type Case<'a> = (&'a str, &'a str, u64, &'a str, &'a [String], bool);
        let cases: &[Case] = &[
            (
                "pinned at the running level, the initializer is not the reset value",
                &initialised,
                1,
                "cnt",
                none,
                true,
            ),
            (
                "no initializer: the register starts at any value, the reset's among them",
                COUNTER,
                1,
                "cnt",
                none,
                false,
            ),
            (
                "the initializer is the reset value",
                &same_value,
                1,
                "cnt",
                none,
                false,
            ),
            (
                "the tied input is a declared reset",
                &initialised,
                1,
                "cnt",
                declared,
                false,
            ),
            (
                "the property reads a register the reset does not write",
                &initialised,
                1,
                "seen",
                none,
                false,
            ),
            (
                "pinned at the reset level: held in reset, which is the other guard's",
                &initialised,
                0,
                "cnt",
                none,
                false,
            ),
        ];
        for (case, model, level, register, declared, named) in cases {
            let model = tied(model, &[], &[("rst_n", *level)]);
            let found = tied_not_declared(&model, &atoms(&[register]), declared);
            assert_eq!(found.is_some(), *named, "{case}\n{model}");
            if let Some(found) = found {
                assert_eq!(found.tie, "rst_n=1", "{case}");
                assert_eq!(
                    found.registers,
                    vec![("cnt".to_string(), "1".to_string(), "0".to_string())],
                    "{case}"
                );
                let note = tied_not_declared_note(&found);
                assert_eq!(note.kind, RESET_TIED_NOT_DECLARED);
                assert_eq!(
                    note.level,
                    crate::adapter::slang::verify_auto::NoteLevel::ScopeCaveat
                );
                for part in [
                    "--reset rst_n=low|high",
                    "`resets`",
                    "`--pin`",
                    "cnt starts at 1 and is loaded with 0",
                ] {
                    assert!(
                        note.summary.contains(part),
                        "{case}: `{part}` in {}",
                        note.summary
                    );
                }
            }
        }
        // The same register under the DECLARED reset starts at the reset value
        // (`inject_reset_init`), so nothing is left to name.
        let declared_model = tied(&initialised, &[("rst_n", 1)], &[]);
        assert!(declared_model.contains("init 2 5 "), "{declared_model}");
        assert_eq!(
            tied_not_declared(&declared_model, &atoms(&["cnt"]), none),
            None,
            "{declared_model}"
        );
        // And held in reset when pinned at the reset level.
        assert!(
            held_in_reset(&tied(&initialised, &[], &[("rst_n", 0)]), &atoms(&["cnt"])).is_some()
        );
    }
    /// mununu#1448 — the class: what stands between the tied reset and the registers it
    /// resets, and what sits beside them. Each front at both levels, declared and pinned: the
    /// wrong level holds the design in reset (`Some`, naming the frozen registers), the right
    /// one does not (`None`: a correct declaration keeps its verdict). The fronts of
    /// `x1432_the_tied_reset_is_followed_through_the_registers_that_carry_it` are the first
    /// rows of the same class.
    #[test]
    fn x1448_the_tied_reset_is_followed_through_whatever_carries_it() {
        // `logic [1:0] s; s <= {s[0], rst_n};` and the design is in reset while `!s[1]`.
        let shift_vector = behind(
            "5 state 2 s\n6 slice 1 5 0 0\n7 concat 2 6 3\n8 next 2 5 7\n9 slice 1 5 1 1\n",
            "35 ite 2 9 34 31",
        );
        // A glitch filter: `s <= {s[1:0], rst_n}; if (s == 0) f <= 1; else if (s == 7) f <= 0;`
        // and the design is in reset while `f`.
        let filter = behind(
            "5 sort bitvec 3\n6 state 5 s\n7 slice 2 6 1 0\n8 concat 5 7 3\n9 next 5 6 8\n\
             10 state 1 f\n11 zero 5\n12 ones 5\n13 eq 1 6 11\n14 eq 1 6 12\n15 zero 1\n\
             16 one 1\n17 ite 1 14 15 10\n18 ite 1 13 16 17\n19 next 1 10 18\n",
            "35 ite 2 10 31 34",
        );
        // An arithmetic test of the stages: `wire in_reset = (sy + 1) != 0;` (`sy != 3`).
        let arithmetic = behind(
            "5 state 2 sy\n6 slice 1 5 0 0\n7 concat 2 6 3\n8 next 2 5 7\n9 one 2\n\
             10 add 2 5 9\n11 zero 2\n12 neq 1 10 11\n",
            "35 ite 2 12 31 34",
        );
        // Two flops, and beside the counter a register that loads an input while in reset
        // (`if (!rst_s) shadow <= en;`).
        let loads_beside = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 3\n8 next 1 6 5\n9 state 1 shadow\n\
             10 ite 1 6 9 4\n11 next 1 9 10\n",
            "35 ite 2 6 34 31",
        );
        // Two flops, and a register that runs only while in reset and is cleared out of it
        // (`if (!rst_s) por <= por + 1; else por <= 0;`), which the counter reads: each level
        // freezes something in the cone, and the register the property reads says which.
        let por_in_cone = behind(
            "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 3\n8 next 1 6 5\n9 state 2 por\n\
             10 one 2\n11 add 2 9 10\n12 zero 2\n13 ite 2 6 12 11\n14 next 2 9 13\n\
             15 redor 1 9\n16 not 1 15\n17 and 1 6 16\n",
            "35 ite 2 17 34 31",
        );
        // A copy of the reset under an enable: `if (en) r <= rst_n;`, in reset while `!r`.
        let enabled_copy = behind(
            "5 state 1 r\n6 ite 1 4 3 5\n7 next 1 5 6\n",
            "35 ite 2 5 34 31",
        );
        // (the front, the model, the registers named at the wrong level, the copies named)
        let fronts: &[(&str, &str, &[&str], &[&str])] = &[
            ("a shift-vector synchroniser", &shift_vector, &["cnt"], &[]),
            ("a glitch filter", &filter, &["cnt"], &[]),
            (
                "an arithmetic test of the stages",
                &arithmetic,
                &["cnt"],
                &[],
            ),
            (
                "a register that loads an input in reset, beside",
                &loads_beside,
                &["cnt"],
                &[],
            ),
            (
                "a counter of the cycles in reset, in the cone",
                &por_in_cone,
                &["cnt"],
                &[],
            ),
            (
                "a copy of the reset under an enable",
                &enabled_copy,
                &["cnt"],
                &["r"],
            ),
        ];
        for (front, model, frozen, through) in fronts {
            for by_pin in [false, true] {
                let tie = |level: u64| -> String {
                    if by_pin {
                        tied(model, &[], &[("rst_n", level)])
                    } else {
                        tied(model, &[("rst_n", level)], &[])
                    }
                };
                let held = held_in_reset(&tie(0), &atoms(&["cnt"]))
                    .unwrap_or_else(|| panic!("{front}, the wrong level, by pin: {by_pin}"));
                assert_eq!(held.tie, "rst_n=0", "{front}");
                assert_eq!(&held.registers, frozen, "{front}");
                assert_eq!(&held.through, through, "{front}");
                let note = held_in_reset_note(&held);
                assert_eq!(note.kind, HELD_IN_RESET);
                assert_eq!(
                    note.summary.contains("mununu cannot tell"),
                    !through.is_empty(),
                    "{front}: {}",
                    note.summary
                );
                assert_eq!(
                    held_in_reset(&tie(1), &atoms(&["cnt"])),
                    None,
                    "{front}, the right level, by pin: {by_pin}: a correct run keeps its verdict"
                );
            }
        }
        // A property that reads only the stages of the synchroniser: they have one value at
        // each level, and the counter behind them says which level is the reset.
        let held = held_in_reset(&tied(&shift_vector, &[("rst_n", 0)], &[]), &atoms(&["s"]))
            .expect("the stages, at the wrong level");
        assert_eq!(held.registers, ["s"]);
        assert_eq!(
            held_in_reset(&tied(&shift_vector, &[("rst_n", 1)], &[]), &atoms(&["s"])),
            None,
            "the stages, at the right level"
        );
        // A property that reads the reset counter itself (`por == 0` out of reset) with the
        // right declaration: the one known shape the guard withholds on a correct run.
        assert!(
            held_in_reset(&tied(&por_in_cone, &[("rst_n", 1)], &[]), &atoms(&["por"])).is_some(),
            "a register that runs only in reset, read alone: withheld, as documented"
        );
    }

    /// mununu#1448 — the pin-only variant sees a reset that loads part of a register, and one
    /// behind a synchroniser. mununu#1450 — and a tie an `assume` wrote is named as that.
    #[test]
    fn x1448_a_tied_reset_that_loads_one_bit_or_sits_behind_a_synchroniser_is_named() {
        // `logic [1:0] st_q = 0; if (!rst_n) st_q[1] <= 1; …` — two cells, 6 and 9.
        const ONE_BIT: &str = "\
1 sort bitvec 1
3 input 1 go
4 input 1 rst_n
5 const 1 0
6 state 1
7 init 1 6 5
8 const 1 1
9 state 1
10 init 1 9 5
11 ite 1 4 9 8
12 sort bitvec 2
13 concat 12 11 6
15 const 12 11
16 const 12 00
17 const 12 01
18 eq 1 13 17
19 ite 12 18 16 15
20 ite 12 3 17 16
21 redor 1 13
22 not 1 21
23 ite 12 22 20 19
25 uext 12 13 0 st_q
26 slice 1 23 0 0
27 next 1 6 26
28 slice 1 23 1 1
29 ite 1 4 28 8
30 next 1 9 29
";
        let found = tied_not_declared(&tied(ONE_BIT, &[], &[("rst_n", 1)]), &atoms(&["st_q"]), &[])
            .expect("the reset loads bit 1 with 1, and the run starts it at 0");
        assert_eq!(found.tie, "rst_n=1");
        assert_eq!(found.registers.len(), 1, "{:?}", found.registers);
        assert_eq!(
            (found.registers[0].1.as_str(), found.registers[0].2.as_str()),
            ("0", "1")
        );
        assert!(!found.registers[0].0.contains("n9"), "never a node id");
        // One cell of which the other level fixes one bit: shown bit by bit.
        const PART: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 d
6 sort bitvec 2
7 state 6 q
8 const 6 00
9 init 6 7 8
10 slice 1 7 0 0
11 xor 1 10 4
12 const 1 1
13 concat 6 12 11
14 concat 6 4 11
15 ite 6 3 14 13
16 next 6 7 15
";
        let found = tied_not_declared(&tied(PART, &[], &[("rst_n", 1)]), &atoms(&["q"]), &[])
            .expect("the reset sets the top bit");
        assert_eq!(
            found.registers,
            vec![("q".to_string(), "0".to_string(), "0b1x".to_string())]
        );
        // Behind a two-flop synchroniser, with `logic [1:0] cnt = 1;`.
        let synchronised = format!(
            "{}37 init 2 30 32\n",
            behind(
                "5 state 1 s1\n6 state 1 rst_s\n7 next 1 5 3\n8 next 1 6 5\n",
                "35 ite 2 6 34 31",
            )
        );
        let model = tied(&synchronised, &[], &[("rst_n", 1)]);
        let frozen = frozen_by_ties(&model).expect("the tie is read");
        let found = frozen
            .tied_not_declared(&atoms(&["cnt"]), &[])
            .expect("the synchronised reset loads 0, and the run starts at 1");
        assert_eq!(
            found.registers,
            vec![("cnt".to_string(), "1".to_string(), "0".to_string())]
        );
        assert_eq!(found.assumed_by, None);
        // The same tie written by an assumption of the source.
        let assumed = frozen
            .clone()
            .assumed(&[("rst_n".to_string(), "a_rst".to_string())]);
        let found = assumed
            .tied_not_declared(&atoms(&["cnt"]), &[])
            .expect("the same fact");
        assert_eq!(found.assumed_by.as_deref(), Some("a_rst"));
        let note = tied_not_declared_note(&found);
        assert!(
            note.summary.contains("by the assumption `a_rst`"),
            "{}",
            note.summary
        );
        assert!(!note.summary.contains("--pin"), "{}", note.summary);
        assert!(
            note.summary.contains("--reset rst_n=low|high"),
            "{}",
            note.summary
        );
        // Held active by an assumption: the note names the assumption, and no pin.
        let held = frozen_by_ties(&tied(&synchronised, &[], &[("rst_n", 0)]))
            .expect("the tie is read")
            .assumed(&[("rst_n".to_string(), "a_rst".to_string())])
            .read_by(&atoms(&["cnt"]))
            .expect("held in reset");
        assert_eq!(held.assumed_by.as_deref(), Some("a_rst"));
        let note = held_in_reset_note(&held);
        assert!(
            note.summary
                .contains("remove or correct the assumption `a_rst`"),
            "{}",
            note.summary
        );
        assert!(
            !note.summary.contains("drop any `--pin`"),
            "{}",
            note.summary
        );
    }

    /// mununu#1450 — the class: the ways a source assumption can hold one input at one value.
    /// What varies is the body of `assume property (B)` as the translator hands it over
    /// (`nu X. (B && [] X)`).
    #[test]
    fn x1450_the_ties_an_assumption_writes() {
        use crate::adapter::btor2::assume_monitor::{AssumeShape, assume_shape};
        type Ties = Option<Vec<(String, u64)>>;
        let ties = |body: &str| -> Ties {
            let f = crate::mu_calculus::parser::parse(&format!("nu X. (({body}) && [] X)"))
                .expect("a formula");
            match assume_shape(&f)? {
                AssumeShape::Invariant { body } => Some(assumed_ties(&f, body)),
                // Not an invariant: no input is held at every cycle.
                _ => Some(Vec::new()),
            }
        };
        let one = |n: &str, v: u64| Some(vec![(n.to_string(), v)]);
        let rows: &[(&str, Ties)] = &[
            // Covered: the input alone, either polarity, as a truth value or a comparison.
            ("!(rst_n)", one("rst_n", 0)),
            ("rst_n", one("rst_n", 1)),
            ("rst_n == 0", one("rst_n", 0)),
            ("rst_n == 1", one("rst_n", 1)),
            ("rst_n != 1", one("rst_n", 0)),
            ("rst_n != 0", one("rst_n", 1)),
            ("!(rst_n == 0)", one("rst_n", 1)),
            ("!(!(rst_n))", one("rst_n", 1)),
            ("u_core.rst_ni == 0", one("u_core.rst_ni", 0)),
            // Covered: a conjunction ties each side.
            (
                "(!(rst_n)) && scan_mode",
                Some(vec![("rst_n".to_string(), 0), ("scan_mode".to_string(), 1)]),
            ),
            (
                "!(rst_n || por_n)",
                Some(vec![("por_n".to_string(), 0), ("rst_n".to_string(), 0)]),
            ),
            // Not a tie: either side may hold, which is also what a kept `disable iff (d)`
            // makes of the body (`d || B`).
            ("(!(rst_n)) || en", Some(vec![])),
            ("d || (!(rst_n))", Some(vec![])),
            // Not a tie: a relation between signals, a wider value, both values at once.
            ("rst_n == en", Some(vec![])),
            ("mode == 2", Some(vec![])),
            ("cnt < 3", Some(vec![])),
            ("rst_n && (!(rst_n))", Some(vec![])),
            ("true", Some(vec![])),
            // Not a tie: an assumption about the next cycle only.
            ("(!(en)) || [] (!(rst_n))", Some(vec![])),
        ];
        for (body, want) in rows {
            assert_eq!(&ties(body), want, "`{body}`");
        }
    }

    /// mununu#1450 — an assumption that ties the reset is the tie a `--pin` writes: held
    /// active, the design is held in reset; held inactive and not declared, the reset is tied
    /// and not declared. An assumption about a wider signal, an internal net or an input a
    /// declaration already holds is not a tie.
    #[test]
    fn x1450_an_assumed_tie_reads_as_the_same_pin() {
        let by = |signal: &str, value: u64| vec![(signal.to_string(), value, "a_rst".to_string())];
        // Held active: the same fact as `--pin rst_n=0`, named by the assumption.
        let held = frozen_under(COUNTER, &by("rst_n", 0))
            .expect("the tie is read")
            .read_by(&atoms(&["cnt"]))
            .expect("held in reset");
        let pinned = held_in_reset(&tied(COUNTER, &[], &[("rst_n", 0)]), &atoms(&["cnt"]))
            .expect("the pin holds it in reset");
        assert_eq!(
            (&held.tie, &held.registers),
            (&pinned.tie, &pinned.registers)
        );
        assert_eq!(held.assumed_by.as_deref(), Some("a_rst"));
        assert_eq!(pinned.assumed_by, None);
        // Held inactive on a design the reset writes from its start value.
        let started = format!("{COUNTER}20 one 2\n21 init 2 5 20\n");
        let tied_off = frozen_under(&started, &by("rst_n", 1)).expect("the tie is read");
        assert!(tied_off.read_by(&atoms(&["cnt"])).is_none());
        let found = tied_off
            .tied_not_declared(&atoms(&["cnt"]), &[])
            .expect("the reset would load 0 over the start value 1");
        assert_eq!(found.assumed_by.as_deref(), Some("a_rst"));
        // No assumption, nothing pinned: nothing is tied.
        assert!(frozen_under(COUNTER, &[]).is_none());
        // An enable held: a tie, and no reset.
        assert!(
            frozen_under(COUNTER, &by("en", 1))
                .and_then(|f| f.read_by(&atoms(&["cnt"])))
                .is_none()
        );
        // Not an input of the model, or wider than one bit: left out.
        assert!(frozen_under(COUNTER, &by("cnt", 0)).is_none());
        assert!(frozen_under(COUNTER, &by("no_such", 0)).is_none());
        // Already tied by a declaration: the declaration's tie stands, under its own name.
        let declared = tied(COUNTER, &[("rst_n", 1)], &[]);
        let both = frozen_under(&declared, &by("rst_n", 0)).expect("the declared tie is read");
        assert!(both.read_by(&atoms(&["cnt"])).is_none());
    }

    /// mununu#1468 — the class: a register between the tied reset and the registers it
    /// resets that is written only when a register that runs on its own allows it. What
    /// varies is that register: a divider, a toggle used as a clock enable, a divider wider
    /// than the simulation splits. Each at both levels, declared and pinned: the wrong level
    /// holds the design in reset, the right one keeps its verdict.
    ///
    /// Before the fix the first two were not seen: from every register unknown the enable
    /// is never known to rise, so the register it gates stayed unknown at both levels.
    #[test]
    fn x1468_a_tie_is_followed_through_a_register_written_when_a_divider_ticks() {
        // `div <= div + 1; if (div == 0) rst_s <= rst_n;`, in reset while `!rst_s`.
        let divider = behind(
            "5 state 2 div\n6 one 2\n7 add 2 5 6\n8 next 2 5 7\n9 zero 2\n10 eq 1 5 9\n\
             11 state 1 rst_s\n12 ite 1 10 3 11\n13 next 1 11 12\n",
            "35 ite 2 11 34 31",
        );
        // `ce <= !ce; if (ce) rst_s <= rst_n;`
        let toggle = behind(
            "5 state 1 ce\n6 not 1 5\n7 next 1 5 6\n\
             11 state 1 rst_s\n12 ite 1 5 3 11\n13 next 1 11 12\n",
            "35 ite 2 11 34 31",
        );
        // The same divider, 8 bits wide: more values than the simulation follows one by one.
        let wide = behind(
            "5 sort bitvec 8\n6 state 5 div\n7 one 5\n8 add 5 6 7\n9 next 5 6 8\n10 zero 5\n\
             14 eq 1 6 10\n11 state 1 rst_s\n12 ite 1 14 3 11\n13 next 1 11 12\n",
            "35 ite 2 11 34 31",
        );
        // (the front, the model, seen at the wrong level)
        let fronts: &[(&str, &str, bool)] = &[
            ("a divider", &divider, true),
            ("a toggle as a clock enable", &toggle, true),
            // mununu#1478 — past the bound: seen through the closed reading, as a copy
            // under an enable (`x1478_a_tie_behind_a_divider_is_seen_at_every_width`).
            ("a divider of 8 bits", &wide, true),
        ];
        for (front, model, seen) in fronts {
            for by_pin in [false, true] {
                let tie = |level: u64| -> String {
                    if by_pin {
                        tied(model, &[], &[("rst_n", level)])
                    } else {
                        tied(model, &[("rst_n", level)], &[])
                    }
                };
                let held = held_in_reset(&tie(0), &atoms(&["cnt"]));
                assert_eq!(held.is_some(), *seen, "{front}, by pin: {by_pin}");
                if let Some(held) = held {
                    assert_eq!(held.tie, "rst_n=0", "{front}");
                    assert_eq!(held.registers, ["cnt"], "{front}");
                }
                assert_eq!(
                    held_in_reset(&tie(1), &atoms(&["cnt"])),
                    None,
                    "{front}, the right level, by pin: {by_pin}: a correct run keeps its verdict"
                );
            }
        }
    }

    /// The fronts of mununu#1478: a divider `width` bits wide that runs on its own, counting
    /// up or down, with `tick` (node 14) true when it is 0.
    ///
    /// `copy`: `if (tick) rst_s <= rst_n;`, and the counter is in reset while `!rst_s`.
    /// Otherwise the divider is a clock enable of the design:
    /// `if (tick) begin if (!rst_n) cnt <= 0; else if (en) cnt <= cnt + 1; end`.
    fn behind_a_divider(width: u32, down: bool, copy: bool) -> String {
        let count = if down { "sub" } else { "add" };
        let divider = format!(
            "5 sort bitvec {width}\n6 state 5 div\n7 one 5\n8 {count} 5 6 7\n9 next 5 6 8\n\
             10 zero 5\n14 eq 1 6 10\n"
        );
        if copy {
            behind(
                &format!("{divider}11 state 1 rst_s\n12 ite 1 14 3 11\n13 next 1 11 12\n"),
                "35 ite 2 11 34 31",
            )
        } else {
            behind(&divider, "37 ite 2 3 34 31\n35 ite 2 14 37 30")
        }
    }

    /// mununu#1478 (the maintainer's ruling of 2026-12-31: following a reset through a
    /// divider has a bound, and past it the tool withholds; a `holds` must not stand).
    ///
    /// The class: a tie that reaches the registers it resets only when a register that runs
    /// on its own allows it. What varies: the divider's width (against the 6 bits followed
    /// value by value), its direction, and what it gates (a copy of the reset in front of the
    /// design; the design's own registers, as a clock enable). Each at both levels of the
    /// tie, declared and pinned.
    ///
    /// | width | the wrong level, before | now | the right level |
    /// |---|---|---|---|
    /// | 1 to 5 bits | held in reset | held in reset | not held |
    /// | 6 bits, a copy of the reset | NOT seen: the copy got its value in the last exact cycle, and the counter behind it never did | held in reset | not held |
    /// | 6 bits, a clock enable | held in reset | held in reset | not held |
    /// | 7, 8, 16 bits | NOT seen: a `holds` stood | held once the gated register has been written (`through`): the `holds` is withheld | not held |
    #[test]
    fn x1478_a_tie_behind_a_divider_is_seen_at_every_width() {
        for width in [1u32, 3, 4, 5, 6, 7, 8, 16] {
            for down in [false, true] {
                for copy in [true, false] {
                    let model = behind_a_divider(width, down, copy);
                    for by_pin in [false, true] {
                        let case = format!(
                            "{width} bits, {}, {}, by pin: {by_pin}",
                            if down { "down" } else { "up" },
                            if copy { "a copy" } else { "a clock enable" }
                        );
                        let tie = |level: u64| -> String {
                            if by_pin {
                                tied(&model, &[], &[("rst_n", level)])
                            } else {
                                tied(&model, &[("rst_n", level)], &[])
                            }
                        };
                        let held = held_in_reset(&tie(0), &atoms(&["cnt"]))
                            .unwrap_or_else(|| panic!("{case}: the wrong level is not seen"));
                        assert_eq!(held.tie, "rst_n=0", "{case}");
                        assert_eq!(held.registers, ["cnt"], "{case}");
                        assert_eq!(
                            held_in_reset(&tie(1), &atoms(&["cnt"])),
                            None,
                            "{case}: the right level keeps its verdict"
                        );
                    }
                }
            }
        }
    }

    /// mununu#1478 — past the bound the result says what was and was not shown: the gated
    /// registers in `through`, the divider in `unfollowed`, and the note names both and the
    /// bound. Within the bound the reading is from any state and names neither.
    #[test]
    fn x1478_past_the_bound_the_reading_names_the_divider_it_does_not_follow() {
        // (width, a copy, through, unfollowed)
        let cases: &[(u32, bool, &[&str], &[&str])] = &[
            (5, true, &[], &[]),
            (6, true, &[], &[]),
            (6, false, &[], &[]),
            (7, true, &["rst_s"], &["div"]),
            (7, false, &["cnt"], &["div"]),
            (16, true, &["rst_s"], &["div"]),
        ];
        for (width, copy, through, unfollowed) in cases {
            let model = tied(
                &behind_a_divider(*width, false, *copy),
                &[("rst_n", 0)],
                &[],
            );
            let held = held_in_reset(&model, &atoms(&["cnt"])).expect("held");
            assert_eq!(held.through, *through, "{width} bits, a copy: {copy}");
            assert_eq!(held.unfollowed, *unfollowed, "{width} bits, a copy: {copy}");
            let note = held_in_reset_note(&held);
            assert_eq!(note.kind, HELD_IN_RESET);
            assert_eq!(
                note.summary.contains("run on their own"),
                !unfollowed.is_empty(),
                "{}",
                note.summary
            );
            if !unfollowed.is_empty() {
                for part in ["`rst_n`", "div", "6 bits", "--reset rst_n=low|high"] {
                    assert!(note.summary.contains(part), "`{part}` in {}", note.summary);
                }
            }
        }
    }

    /// mununu#1466 — a tie on a design clocked on both edges holds the input at both edges.
    /// The model is the lift's for `always @(negedge clk) r <= rst_n ? d : 0;` and the same
    /// on the rising edge for `q`, composed into one step per clock period: the falling
    /// half reads `rst_n$fall` and `d$fall`.
    ///
    /// | what reads the tie | before | now |
    /// |---|---|---|
    /// | the reset phase, on the falling-edge register | `r` starts at any value | `r` starts at 0 |
    /// | the run, with the reset declared | the reset may fire when the clock falls | both copies tied inactive |
    /// | a pin | the input free when the clock falls | both copies tied, reported once |
    /// | the held-in-reset reading, the reset declared at the wrong level | not seen for `r` | `r` named |
    #[test]
    fn x1466_a_tie_holds_at_both_edges_of_the_clock() {
        use crate::adapter::btor2::both_edges::compose_clock_cycle;
        const PER_EDGE: &str = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
            14 input 1 rst_n\n5 state 1 r\n7 state 1 q\n15 ite 1 14 2 4\n9 ite 1 3 15 5\n\
            10 next 1 5 9\n12 ite 1 -3 15 7\n13 next 1 7 12\n";
        let cycle = compose_clock_cycle(PER_EDGE, "phase").expect("composes");
        assert_eq!(cycle.fall_inputs, ["d", "rst_n"]);
        let model = cycle.btor2;
        let one_line = |text: &str, name: &str| -> String {
            text.lines()
                .find(|l| l.split_whitespace().nth(3) == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is in the model:\n{text}"))
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string()
        };
        let start_of = |text: &str, name: &str| -> Option<u128> {
            let file = parser::parse(text).expect("parses");
            let sim = Sim::new(&file);
            let nid = file
                .lines
                .iter()
                .find_map(|l| match &l.node {
                    Node::State { symbol, .. } if symbol.as_deref() == Some(name) => Some(l.nid),
                    _ => None,
                })
                .expect("the register is in the model");
            known(&sim.initial_state()[&nid]).and_then(|v| v.to_u128())
        };

        // The reset declared: both registers start at what it loads, both copies are tied.
        let declared = tied(&model, &[("rst_n", 1)], &[]);
        assert_eq!(start_of(&declared, "r"), Some(0), "{declared}");
        assert_eq!(start_of(&declared, "q"), Some(0), "{declared}");
        assert_eq!(one_line(&declared, "rst_n"), "one");
        assert_eq!(one_line(&declared, "rst_n$fall"), "one");
        assert_eq!(one_line(&declared, "d$fall"), "input");
        // Nothing declared: the model is the one that came in.
        assert_eq!(start_of(&model, "r"), None);

        // A pin ties both copies and is reported once, by the name the user wrote.
        let (pinned, names) =
            crate::adapter::btor2::pin::pin_inputs_to_constants(&model, &[("d".to_string(), 1)]);
        assert_eq!(one_line(&pinned, "d"), "one");
        assert_eq!(one_line(&pinned, "d$fall"), "one");
        assert_eq!(names, ["d=1"]);

        // The wrong level: each register is held in reset, under the one name of the tie.
        for register in ["r", "q"] {
            for by_pin in [false, true] {
                let wrong = if by_pin {
                    tied(&model, &[], &[("rst_n", 0)])
                } else {
                    tied(&model, &[("rst_n", 0)], &[])
                };
                let held = held_in_reset(&wrong, &atoms(&[register]))
                    .unwrap_or_else(|| panic!("`{register}`, by pin: {by_pin}"));
                assert_eq!(held.tie, "rst_n=0");
                assert_eq!(held.registers, [register]);
                assert_eq!(held_in_reset(&declared, &atoms(&[register])), None);
            }
        }
    }

    /// mununu#1468 — the class: the bodies of `assume property (B)` that say no more than
    /// "these inputs have these values at every cycle", which a verb with no assumption
    /// monitor applies whole by tying them. What varies is the body; the rows where
    /// [`assumed_ties`] finds a tie and this does not are the bodies that say more.
    #[test]
    fn x1468_an_assumption_that_only_ties_inputs_is_read_whole() {
        use crate::adapter::btor2::assume_monitor::{AssumeShape, assume_shape};
        type Ties = Option<Vec<(String, u64)>>;
        let exact = |body: &str| -> Ties {
            let f = crate::mu_calculus::parser::parse(&format!("nu X. (({body}) && [] X)"))
                .expect("a formula");
            match assume_shape(&f)? {
                AssumeShape::Invariant { body } => exact_ties(&f, body),
                _ => None,
            }
        };
        let one = |n: &str, v: u64| Some(vec![(n.to_string(), v)]);
        let rows: &[(&str, Ties)] = &[
            ("!(rst_n)", one("rst_n", 0)),
            ("rst_n", one("rst_n", 1)),
            ("rst_n == 0", one("rst_n", 0)),
            ("rst_n != 0", one("rst_n", 1)),
            ("!(!(rst_n))", one("rst_n", 1)),
            (
                "(!(rst_n)) && scan_mode",
                Some(vec![("rst_n".to_string(), 0), ("scan_mode".to_string(), 1)]),
            ),
            (
                "!(rst_n || por_n)",
                Some(vec![("por_n".to_string(), 0), ("rst_n".to_string(), 0)]),
            ),
            // A tie and something more: tying the input would keep runs the assumption
            // removes.
            ("rst_n && (cnt < 3)", None),
            ("(!(rst_n)) && (mode == 2)", None),
            // No tie at all.
            ("(!(rst_n)) || en", None),
            ("rst_n == en", None),
            ("mode == 2", None),
            ("true", None),
            // No run: both values of one input.
            ("rst_n && (!(rst_n))", None),
            // About the next cycle.
            ("(!(en)) || [] (!(rst_n))", None),
        ];
        for (body, want) in rows {
            assert_eq!(&exact(body), want, "`{body}`");
        }
    }
}

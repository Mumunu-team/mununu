//! mununu#1410 (the maintainer's ruling of 2026-12-30, part 2) — a run that holds the design in
//! reset says nothing about the design out of reset, and its `holds` is reported `unknown`.
//!
//! The fact is decided on the model the verdict is computed on, after the declared resets are
//! held and the pins tied, by [`held_in_reset`]. Its readers: the recoverability verbs
//! ([`crate::adapter::recoverability::verify_recoverability_explained`]) and `sv verify-auto`
//! (the `held-in-reset` finding of its vacuity table). A `violated` is never withheld.
//!
//! mununu#1432 — the tied input is followed through the registers that only carry it: a reset
//! synchroniser (plain, inverted, or the asynchronous-assert / synchronous-deassert shape), a
//! "reset done" flag. Such a register has one constant value at each level of the tie, and
//! the two differ; what reads it reads the tie.
//!
//! mununu#1431 — the reverse fact, for a tie that is no declared reset ([`tied_not_declared`]):
//! an input pinned at the level at which the design runs, whose other level loads registers
//! with values that are not their start values. The run never passes through that reset, so
//! its `holds` is not a result about the design after it: the strict reading
//! ([`crate::run_verdict`]) reports `unknown`.

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Operand};
use crate::adapter::btor2::bit_blast::known_values;
use crate::adapter::btor2::bv::Bv;
use crate::adapter::btor2::parser;
use std::collections::{HashMap, HashSet};

/// mununu#1410 (the ruling of 2026-12-30, part 2) — a tie that holds the design in reset: an
/// input tied for the whole run (a declared reset at its inactive level, or a pin) under which
/// every register that reads it keeps one constant value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldInReset {
    /// The tied input and its value, `NAME=VALUE`.
    pub tie: String,
    /// The registers that read the tied input, by name, sorted: each has a constant next value
    /// under the tie.
    pub registers: Vec<String>,
}

/// mununu#1431 — a tie that is no declared reset and that keeps the run from ever passing
/// through a reset of the design: at the tie's other level every register that reads it is
/// loaded with one constant value, and for the registers listed that value is not the one
/// the run starts them at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiedNotDeclared {
    /// The tied input and its value, `NAME=VALUE`.
    pub tie: String,
    /// The registers, by name, sorted, each with the value the run starts it at and the value
    /// the other level of the tie loads: `(name, start, loaded)`, in decimal.
    pub registers: Vec<(String, String, String)>,
}

/// A register a tie acts on: its state cell and its name.
type Register = (Nid, String);

/// A register left at a start value the other level of a tie would replace: the register,
/// its start value and the loaded one, in decimal.
type StaleStart = (Register, String, String);

/// What the ties of a model do to its registers, found once per model ([`frozen_by_ties`]);
/// [`FrozenByTies::read_by`] and [`FrozenByTies::tied_not_declared`] then say whether a
/// property reads one.
#[derive(Debug, Clone)]
pub struct FrozenByTies {
    file: Btor2File,
    /// Each tie (`NAME=VALUE`) that holds the design in reset, with the registers it freezes.
    ties: Vec<(String, Vec<Register>)>,
    /// Each tie (`NAME=VALUE`) whose OTHER level holds the design in reset and loads a
    /// register with a value that is not its start value: the register, its start value and
    /// the loaded one.
    released: Vec<(String, Vec<StaleStart>)>,
}

/// Whether a tie of `tied_btor2` holds the design in reset, as far as the property over `atoms`
/// (the signals it reads, by name) can tell. `tied_btor2` is the model a verdict is computed on: what
/// [`crate::adapter::btor2::reset_init::hold_declared_resets`] and
/// [`crate::adapter::btor2::pin::pin_inputs_to_constants`] left, in which a tied 1-bit input is
/// a `one` / `zero` line that kept its name.
///
/// A register **settles** at a value under the ties when it has that value from some cycle on,
/// whatever the start state and the free inputs ([`settled`]). A **carrier** of a tie is a
/// register that reads it (through operators, or through another carrier) and settles at each
/// level of the tie, at two different values: a stage of a reset synchroniser, an inverted
/// copy, a "reset done" flag (mununu#1432).
///
/// `Some` when, for one tied input `r` at value `v`, all four hold:
///
/// 1. some register that is no carrier reads `r`, through operators and carriers (not through
///    any other register);
/// 2. with `r = v` EVERY such register settles at one constant value: from some cycle on they
///    never change;
/// 3. with `r` at the other level at least one of them does not settle: it is the tie that
///    freezes them, and the other level is the one the design runs under;
/// 4. one of them is in the cone of influence of `atoms`: the verdict reads a frozen register.
///
/// engine: none. A syntactic constant propagation over the BTOR2 operand DAG of the tied model
/// ([`known_values`], the reader `inject_reset_init` uses), repeated until no further register
/// settles (at most [`SETTLE_PASSES`] times), at both levels of each tie that has readers;
/// role: a guard on a `holds`, never a decider. Starts no search.
// SOUNDNESS: the readers only ever turn a `holds` into `unknown` (none withholds a
// `violated`), so a wrong `Some` loses a verdict and cannot make one. A `None` leaves the
// verdict as it was, so a miss is the behaviour before this guard. `known_values` gives a
// value only when it holds whatever the unknowns are, and a settled value is fed back only
// for a register whose next value is such a constant, so (2) is never claimed of a register
// that can change; it reads less than the design allows, so a design held in reset through
// logic it cannot fold is missed (reported as before). Cases and the test that pins them,
// `x1410_held_in_reset_cases`: an active-low reset declared `high`, and pinned to 0 (held:
// `Some`); the same reset declared `low`, and pinned to 1 (not held); a right declaration on a
// design whose reset writes no register (the falsifier: `None`, by 1); a design whose only
// reset register is a "reset done" flag, constant at both levels (`None`, by 1: a carrier
// with nothing behind it); a tie that freezes a block the property does not read (`None`, by
// 4); a register that loads an input while in reset (`None`, by 2: open, reported as before);
// another input tied (`None`, by 2); no tie (`None`). Behind a carrier,
// `x1432_the_tied_reset_is_followed_through_the_registers_that_carry_it`: a two-flop
// synchroniser, an inverted stage, the asynchronous-assert / synchronous-deassert shape and a
// "reset done" flag in front of the design, each at both levels (wrong: `Some`; right:
// `None`); a reset stretcher, which is no carrier and is itself frozen (`Some`, naming it); a
// register behind the synchroniser that counts while in reset (`None`, by 2: open).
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

/// The most passes of [`settled`]: one per register a constant has to travel through. A reset
/// synchroniser has two or three stages; a chain longer than this is read as far as it got,
/// which is the sound side (fewer registers are said to settle).
const SETTLE_PASSES: usize = 16;

/// The `next` of each register: `(state, value)`.
fn nexts(file: &Btor2File) -> Vec<(Nid, Operand)> {
    file.lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, value, .. } => Some((*state, *value)),
            _ => None,
        })
        .collect()
}

/// The registers of `file` that keep one constant value from some cycle on, whatever the start
/// state and the free inputs, with that value.
///
/// Pass 1 finds the registers whose next value is a constant under the ties alone
/// ([`known_values`], every state cell unknown): they hold it from the second cycle on. Each
/// later pass gives those registers their value and finds the ones whose next value is then a
/// constant: one cycle later. A register found in a pass keeps its value in every later one
/// (the propagation only ever learns more), so the set grows until it stops.
fn settled(file: &Btor2File, nexts: &[(Nid, Operand)]) -> HashMap<Nid, Bv> {
    let mut states: HashMap<Nid, Bv> = HashMap::new();
    for _ in 0..SETTLE_PASSES {
        let known = known_values(file, &states, false);
        let found: HashMap<Nid, Bv> = nexts
            .iter()
            .filter_map(|(state, next)| {
                let v = known.get(&next.nid())?;
                Some((
                    *state,
                    if next.is_negated() {
                        v.not()
                    } else {
                        v.clone()
                    },
                ))
            })
            .collect();
        if found.len() == states.len() {
            break;
        }
        states = found;
    }
    states
}

/// Conditions 1 to 3 of [`held_in_reset`], for every tie of the model, and the reverse fact of
/// [`TiedNotDeclared`]. `None` when no tie does either (the usual case: no tie at all, or a
/// declared reset held at its inactive level).
pub fn frozen_by_ties(tied_btor2: &str) -> Option<FrozenByTies> {
    // The ties, as `pin` writes them: `<nid> one|zero <sort> <name>`.
    let ties: Vec<(Nid, String, bool)> = tied_btor2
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
    if ties.is_empty() {
        return None;
    }
    let file = parser::parse(tied_btor2).ok()?;
    let nexts = nexts(&file);
    // The nodes that read one of `seeds` through operators only. One pass: a BTOR2 operand is
    // defined before its use.
    let reading = |seeds: &HashSet<Nid>| -> HashSet<Nid> {
        let mut reads: HashSet<Nid> = seeds.clone();
        for line in &file.lines {
            if let Node::Op { args, .. } = &line.node
                && args.iter().any(|a| reads.contains(&a.nid()))
            {
                reads.insert(line.nid);
            }
        }
        reads
    };
    let mut at_tie: Option<HashMap<Nid, Bv>> = None;
    let names = parser::canonical_register_names(&file);
    let name_of = |state: Nid| -> String {
        names
            .get(&state)
            .cloned()
            .unwrap_or_else(|| "an unnamed register".to_string())
    };
    // The start value of each register that has a constant one.
    let constants = known_values(&file, &HashMap::new(), false);
    let start_of: HashMap<Nid, Bv> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Init { state, value, .. } => {
                let v = constants.get(&value.nid())?;
                Some((
                    *state,
                    if value.is_negated() {
                        v.not()
                    } else {
                        v.clone()
                    },
                ))
            }
            _ => None,
        })
        .collect();
    let mut frozen: Vec<(String, Vec<Register>)> = Vec::new();
    let mut released: Vec<(String, Vec<StaleStart>)> = Vec::new();
    for (tie, name, value) in ties {
        // Cheap first: a tie no register reads, even directly, does nothing.
        let direct = reading(&HashSet::from([tie]));
        if !nexts.iter().any(|(_, next)| direct.contains(&next.nid())) {
            continue;
        }
        let at_tie = at_tie.get_or_insert_with(|| settled(&file, &nexts));
        // The other level of the same input.
        let (from, to) = if value {
            ("one", "zero")
        } else {
            ("zero", "one")
        };
        let prefix = format!("{tie} {from} ");
        let flipped: String = tied_btor2
            .lines()
            .map(|line| match line.trim_start().strip_prefix(&prefix) {
                Some(rest) => format!("{tie} {to} {rest}\n"),
                None => format!("{line}\n"),
            })
            .collect();
        let Ok(other) = parser::parse(&flipped) else {
            continue;
        };
        let at_other = settled(&other, &nexts);
        // The carriers of the tie, and with them everything that reads it.
        let mut seeds: HashSet<Nid> = HashSet::from([tie]);
        let reads = loop {
            let reads = reading(&seeds);
            let more: Vec<Nid> = nexts
                .iter()
                .filter(|(state, next)| {
                    reads.contains(&next.nid())
                        && !seeds.contains(state)
                        && matches!(
                            (at_tie.get(state), at_other.get(state)),
                            (Some(a), Some(b)) if a != b
                        )
                })
                .map(|(state, _)| *state)
                .collect();
            if more.is_empty() {
                break reads;
            }
            seeds.extend(more);
        };
        let readers: Vec<Nid> = nexts
            .iter()
            .filter(|(state, next)| reads.contains(&next.nid()) && !seeds.contains(state))
            .map(|(state, _)| *state)
            .collect();
        if readers.is_empty() {
            continue;
        }
        let all_at_tie = readers.iter().all(|s| at_tie.contains_key(s));
        let all_at_other = readers.iter().all(|s| at_other.contains_key(s));
        let label = format!("{name}={}", u8::from(value));
        if all_at_tie && !all_at_other {
            let mut registers: Vec<Register> = readers.iter().map(|s| (*s, name_of(*s))).collect();
            registers.sort_by(|a, b| a.1.cmp(&b.1));
            frozen.push((label, registers));
        } else if all_at_other && !all_at_tie {
            // mununu#1431 — the tie keeps the design out of a reset. The registers that reset
            // loads with a value that is not the one the run starts them at.
            let mut stale: Vec<StaleStart> = readers
                .iter()
                .filter_map(|s| {
                    let (start, loaded) = (start_of.get(s)?, at_other.get(s)?);
                    (start != loaded).then(|| {
                        (
                            (*s, name_of(*s)),
                            start.to_biguint().to_string(),
                            loaded.to_biguint().to_string(),
                        )
                    })
                })
                .collect();
            if !stale.is_empty() {
                stale.sort_by(|a, b| a.0.1.cmp(&b.0.1));
                released.push((label, stale));
            }
        }
    }
    (!frozen.is_empty() || !released.is_empty()).then_some(FrozenByTies {
        file,
        ties: frozen,
        released,
    })
}

impl FrozenByTies {
    /// Condition 4 of [`held_in_reset`]: the first tie one of whose frozen registers is in the
    /// cone of influence of `atoms`.
    pub fn read_by(&self, atoms: &[String]) -> Option<HeldInReset> {
        let cone = crate::adapter::btor2::dep_graph::cone_leaf_nids(&self.file, atoms);
        self.ties
            .iter()
            .find(|(_, registers)| registers.iter().any(|(state, _)| cone.contains(state)))
            .map(|(tie, registers)| {
                let mut registers: Vec<String> =
                    registers.iter().map(|(_, name)| name.clone()).collect();
                registers.dedup();
                HeldInReset {
                    tie: tie.clone(),
                    registers,
                }
            })
    }

    /// mununu#1431 — the first tie that is no declared reset (`declared`, by name), whose
    /// other level holds the design in reset, and that leaves a register in the cone of
    /// influence of `atoms` at a start value its reset would have replaced.
    ///
    /// A declared reset is not asked: the run starts from the state it leaves
    /// ([`crate::adapter::btor2::reset_init::inject_reset_init`]). A tie whose registers all
    /// start at the value its other level loads, or at any value, is not reported either: the
    /// start states include the one that reset leaves.
    // SOUNDNESS: a `Some` only ever turns a strict `holds` into `unknown`
    // (`run_verdict::strict_reading`); the verdict itself is not touched: it is correct for the
    // design with the input tied, which is what the pin asked for. A `None` is the behaviour
    // before. Cases and the test: `x1431_a_reset_tied_inactive_and_not_declared_is_named`
    // (a pin at the running level on a register with an initializer the reset replaces: `Some`;
    // the same register with no initializer, or with the initializer equal to the reset value:
    // `None`; the same tie declared as the reset: `None`; a property that reads another
    // register: `None`; the pin at the reset level: `None` here, held in reset there).
    pub fn tied_not_declared(
        &self,
        atoms: &[String],
        declared: &[String],
    ) -> Option<TiedNotDeclared> {
        let cone = crate::adapter::btor2::dep_graph::cone_leaf_nids(&self.file, atoms);
        self.released
            .iter()
            .filter(|(tie, _)| {
                let signal = tie.split('=').next().unwrap_or(tie);
                !declared.iter().any(|d| d == signal)
            })
            .find(|(_, registers)| {
                registers
                    .iter()
                    .any(|((state, _), _, _)| cone.contains(state))
            })
            .map(|(tie, registers)| TiedNotDeclared {
                tie: tie.clone(),
                registers: registers
                    .iter()
                    .map(|((_, name), start, loaded)| (name.clone(), start.clone(), loaded.clone()))
                    .collect(),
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
    crate::adapter::slang::verify_auto::VerificationNote {
        kind: RESET_TIED_NOT_DECLARED.to_string(),
        level: crate::adapter::slang::verify_auto::NoteLevel::ScopeCaveat,
        summary: format!(
            "`{signal}` is tied ({}) and is not declared as a reset, and at its other level it \
             loads registers with values that are not the ones this run starts them at \
             ({listed}): the run never passes through that reset, so a HOLDS is about the \
             design from its initial values with `{signal}` tied, not about the design after \
             reset. If `{signal}` is the design's reset, declare it with `--reset \
             {signal}=low|high` (API `resets`) in place of the `--pin` (API `pins`): the run \
             then starts from the state the reset leaves",
            tied.tie
        ),
        detail: format!(
            "A `--pin` ties an input and nothing more: it writes no start state. A declared \
             reset is applied before the run starts, so a register it assigns starts at its \
             reset value, whatever its declaration initializer. The verdict of this run is \
             unchanged; under `--strict` a HOLDS of it is `unknown`. If `{signal}` is not a \
             reset and the tie is what you intend, the default reading is the one to use."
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
    let listed = {
        let shown = held
            .registers
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        match held.registers.len().saturating_sub(8) {
            0 => shown,
            more => format!("{shown} and {more} more"),
        }
    };
    let signal = held.tie.split('=').next().unwrap_or(&held.tie);
    crate::adapter::slang::verify_auto::VerificationNote {
        kind: HELD_IN_RESET.to_string(),
        level: crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat,
        summary: format!(
            "the run holds the design in reset: `{signal}` is tied ({}) and at that level every \
             register that reads it keeps one constant value ({listed}), so a HOLDS says nothing \
             about the design out of reset and is reported `unknown`. If `{signal}` is the \
             design's reset, declare it with `--reset {signal}=low|high` (API `resets`) at the \
             level at which the reset branch of the RTL is taken, and drop any `--pin` (API \
             `pins`) on it",
            held.tie
        ),
        detail: format!(
            "With `{signal}` at the other level at least one of these registers changes, so it \
             is the tie that freezes them. A declared reset is held at the level opposite to \
             the one declared: `--reset {signal}=high` on a reset that is active low holds it \
             at 0, which is in reset. Read the active level from the design's reset branch \
             (`if (!{signal})` is active low, `if ({signal})` active high), not from the \
             signal's name. A pin of the reset at its active level does the same. A VIOLATED is \
             never withheld. If holding `{signal}` there is what you intend, no flag keeps the \
             verdict: a mununu limitation."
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
            .0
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
        // design is in reset until `rc == 3`. `rc` is no carrier (it counts out of reset); it
        // is itself frozen, and the counter reads it.
        let stretcher = behind(
            "5 state 2 rc\n6 ones 2\n7 eq 1 5 6\n8 one 2\n9 add 2 5 8\n10 ite 2 7 5 9\n\
             11 zero 2\n12 ite 2 3 10 11\n13 next 2 5 12\n",
            "35 ite 2 7 34 31",
        );
        // Behind the synchroniser, a register that counts while in reset
        // (`if (!rst_s) wd <= wd + 1;`): not every reader settles. Open, reported as before.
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
            ("a reset stretcher", &stretcher, 0, Some(&["rc"])),
            (
                "a register behind the synchroniser that counts while in reset: open",
                &counts_in_reset,
                0,
                None,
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
}

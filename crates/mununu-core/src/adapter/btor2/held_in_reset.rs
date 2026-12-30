//! mununu#1410 (the maintainer's ruling of 2026-12-30, part 2) — a run that holds the design in
//! reset says nothing about the design out of reset, and its `holds` is reported `unknown`.
//!
//! The fact is decided on the model the verdict is computed on, after the declared resets are
//! held and the pins tied, by [`held_in_reset`]. Its readers: the recoverability verbs
//! ([`crate::adapter::recoverability::verify_recoverability_explained`]) and `sv verify-auto`
//! (the `held-in-reset` finding of its vacuity table). A `violated` is never withheld.

use crate::adapter::btor2::ast::{Nid, Node};
use crate::adapter::btor2::bit_blast::known_values;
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

/// The ties of a model under which the design never leaves reset, found once per model
/// ([`frozen_by_ties`]); [`FrozenByTies::read_by`] then says whether a property reads one.
#[derive(Debug, Clone)]
pub struct FrozenByTies {
    file: crate::adapter::btor2::ast::Btor2File,
    /// Each tie (`NAME=VALUE`) with the registers it freezes (state nid, name).
    ties: Vec<(String, Vec<(Nid, String)>)>,
}

/// Whether a tie of `tied_btor2` holds the design in reset, as far as the property over `atoms`
/// (the signals it reads, by name) can tell. `tied_btor2` is the model a verdict is computed on: what
/// [`crate::adapter::btor2::reset_init::hold_declared_resets`] and
/// [`crate::adapter::btor2::pin::pin_inputs_to_constants`] left, in which a tied 1-bit input is
/// a `one` / `zero` line that kept its name.
///
/// `Some` when, for one tied input `r` at value `v`, all four hold:
///
/// 1. some register's next value reads `r` (through operators, not through another register);
/// 2. with `r = v` the next value of EVERY such register is one constant, whatever the state
///    and the other inputs ([`known_values`]): from the second cycle on they never change;
/// 3. with `r` at the other level the next value of at least one of them is not a constant: it
///    is the tie that freezes them, and the other level is the one the design runs under;
/// 4. one of them is in the cone of influence of `atoms`: the verdict reads a frozen register.
///
/// engine: none. A syntactic constant propagation over the BTOR2 operand DAG of the tied model
/// ([`known_values`], the reader `inject_reset_init` uses), run twice per tie that has readers;
/// role: a guard on a `holds`, never a decider. Linear in the model; starts no search.
// SOUNDNESS: the readers only ever turn a `holds` into `unknown` (none withholds a
// `violated`), so a wrong `Some` loses a verdict and cannot make one. A `None` leaves the
// verdict as it was, so a miss is the behaviour before this guard. `known_values` gives a
// value only when it holds whatever the unknowns are, so (2) is never claimed of a register
// that can change; it reads less than the design allows, so a design held in reset through
// logic it cannot fold is missed (reported as before). Cases and the test that pins them,
// `x1410_held_in_reset_cases`: an active-low reset declared `high`, and pinned to 0 (held:
// `Some`); the same reset declared `low`, and pinned to 1 (not held); a right declaration on a
// design whose reset writes no register (the falsifier: `None`, by 1); a design whose only
// reset register is a "reset done" flag, constant at both levels (`None`, by 3); a tie that
// freezes a block the property does not read (`None`, by 4); a register that loads an input
// while in reset (`None`, by 2: open, reported as before); another input tied (`None`, by 2);
// no tie (`None`).
pub fn held_in_reset(tied_btor2: &str, atoms: &[String]) -> Option<HeldInReset> {
    frozen_by_ties(tied_btor2)?.read_by(atoms)
}

/// Conditions 1 to 3 of [`held_in_reset`], for every tie of the model. `None` when no tie
/// freezes a register (the usual case: no tie at all, or a reset held at its inactive level).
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
    let nexts: Vec<(Nid, Nid)> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, value, .. } => Some((*state, value.nid())),
            _ => None,
        })
        .collect();
    // The nodes that read `tie` through operators only. One pass: a BTOR2 operand is defined
    // before its use.
    let reading = |tie: Nid| -> HashSet<Nid> {
        let mut reads: HashSet<Nid> = HashSet::from([tie]);
        for line in &file.lines {
            if let Node::Op { args, .. } = &line.node
                && args.iter().any(|a| reads.contains(&a.nid()))
            {
                reads.insert(line.nid);
            }
        }
        reads
    };
    let mut constant: Option<HashMap<Nid, crate::adapter::btor2::bv::Bv>> = None;
    let names = parser::canonical_register_names(&file);
    let mut frozen: Vec<(String, Vec<(Nid, String)>)> = Vec::new();
    for (tie, name, value) in ties {
        let reads = reading(tie);
        let readers: Vec<(Nid, Nid)> = nexts
            .iter()
            .copied()
            .filter(|(_, next)| reads.contains(next))
            .collect();
        if readers.is_empty() {
            continue;
        }
        let constant = constant.get_or_insert_with(|| known_values(&file, &HashMap::new(), false));
        if !readers.iter().all(|(_, next)| constant.contains_key(next)) {
            continue;
        }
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
        let other_constant = known_values(&other, &HashMap::new(), false);
        if readers
            .iter()
            .all(|(_, next)| other_constant.contains_key(next))
        {
            continue;
        }
        let mut registers: Vec<(Nid, String)> = readers
            .iter()
            .map(|(state, _)| {
                (
                    *state,
                    names
                        .get(state)
                        .cloned()
                        .unwrap_or_else(|| "an unnamed register".to_string()),
                )
            })
            .collect();
        registers.sort_by(|a, b| a.1.cmp(&b.1));
        frozen.push((format!("{name}={}", u8::from(value)), registers));
    }
    (!frozen.is_empty()).then_some(FrozenByTies { file, ties: frozen })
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
}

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
}

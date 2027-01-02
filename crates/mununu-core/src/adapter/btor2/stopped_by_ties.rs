//! The ruling of 2026-12-31 (mununu#1510) — a register that the user's own ties stop.
//!
//! A `--pin`, or an `assume` that holds an input, removes behaviour. When a register the
//! property depends on **stops moving because of it and moves without it**, a `holds` is a
//! result about a design with that register switched off: the row keeps its `holds`, the
//! report carries a [`STOPPED_BY_TIES`] note, and the strict reading of the run is `unknown`
//! ([`crate::run_verdict`]) unless the user accepts the register (`--accept-stopped`, API
//! `accept_stopped`).
//!
//! The fact is judged by its EFFECT on the registers, not by the shape of the logic: a boot
//! counter whose enable is tied low, a sticky ready flag whose set input is tied low, a mode
//! register that settles at the value that holds the design in reset, a reset sampled when a
//! divider ticks. The shape rules of [`crate::adapter::btor2::held_in_reset`] still decide
//! which runs are `unknown` whatever the reading (a run held in reset).
//!
//! A tie is an INPUT held at one value, by a pin or by the applied assumptions (the ruling of
//! 2026-12-31, R81). An assumption that relates signals over time (`a |=> b`) can also keep a
//! register still, an error flag for one, by making its load condition impossible with every
//! input free to move: that is what the assumption is for. It is said, with
//! [`STOPPED_BY_ASSUMPTION`], and withholds nothing.

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Op};
use crate::adapter::btor2::held_in_reset::{
    ImpliedTie, TieStrength, added_for_the_properties, condition_in_words, named_constant_lines,
    with_assumed_ties,
};
use crate::adapter::btor2::parser;
use crate::adapter::btor2::ternary::{BX, Sim, State, Word, known};
use crate::adapter::btor2::tick_model::{TickClock, every_clock_ticking};
use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The kind of [`stopped_by_ties_note`]; the strict reading of a run reads it.
pub const STOPPED_BY_TIES: &str = "stopped-by-ties";

/// One register the ties stop.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StoppedRegister {
    /// The design's name, or the signal that reads it.
    pub name: String,
    /// The value it stays at, in decimal.
    pub value: String,
    /// Whether it has that value from the first cycle on; otherwise from some cycle on.
    pub from_the_start: bool,
    /// Whether a tie it stops under holds only from some cycle on. The value and the stop are
    /// read with that tie held from the start, so for this register they are a possibility.
    pub late: bool,
    /// The ties without which it moves, as a note names them: `en=0`, or a load condition in
    /// words. Every tie its next value depends on, when no single one is enough.
    pub by: Vec<String>,
    /// The `assume` statements among them, by name.
    pub assumed_by: Vec<String>,
}

/// What the ties of a model stop, simulated once per model; [`StoppedByTies::read_by`] then
/// says what of it a property depends on.
#[derive(Debug)]
pub struct StoppedByTies {
    file: Btor2File,
    /// Every node's value with every register and every free input unknown: what the ties fix
    /// by themselves. The property's cone stops at a node that is constant there.
    fixed: HashMap<Nid, Word>,
    /// The registers that stop with the ties and are not shown to stop without them.
    stopped: BTreeMap<Nid, StoppedRegister>,
}

/// The registers over every run from the start state: the bits that never change, and the bits
/// that have one value from some cycle on.
struct Constant {
    always: State,
    in_the_end: State,
}

fn constant(sim: &Sim, held: &HashMap<Nid, Word>) -> Constant {
    let always = sim.reached_from(sim.initial_state(), held);
    let in_the_end = sim.settle(always.clone(), held).state;
    Constant { always, in_the_end }
}

fn value(state: &State, cell: Nid) -> Option<String> {
    Some(known(state.get(&cell)?)?.to_biguint().to_string())
}

impl StoppedByTies {
    /// The registers of `tied_btor2` that the ties stop: its named constants (the pins) but
    /// for the resets in `declared`, and `assumed`, the ties the applied assumptions write.
    /// `None` when there is no tie, or when none stops a register.
    ///
    /// For a register `r`, with the declared resets held inactive at both sides:
    ///
    /// | with the ties | without them | `r` |
    /// |---|---|---|
    /// | one value on every reachable state | not shown to have one | stopped, from the first cycle on |
    /// | one value from some cycle on | not shown to have one | stopped, from some cycle on |
    /// | the same at both sides (a reset-done flag, a counter that saturates) | | not stopped |
    /// | not shown constant | | not stopped |
    ///
    /// Not counted: a register that only SAMPLES a tie (`cfg_q <= cfg`, also under an enable
    /// or through other such registers): it is the tied value itself; a memory; a register
    /// mununu added for the properties.
    ///
    /// engine: none. The three-valued simulation of [`crate::adapter::btor2::ternary`] from
    /// the start state, twice, and once per tie when something stops; role: a guard on the
    /// strict reading of a `holds`, never a decider. Starts no search, so it has no budget to
    /// run out of and gives the same answer on every host.
    // SOUNDNESS: the readers only withhold a STRICT `holds`. "Stops with the ties" is never
    // claimed wrongly: the simulation covers every run (`Sim::reached_from`, `Sim::settle`).
    // Missed: a register that stops for a reason the simulation cannot fold (a relation
    // between two registers, a counter that stops at a value it is compared with after
    // moving). "Moves without them" is what the simulation does not refute, so a register that is
    // constant anyway for such a reason is reported, which withholds. Cases:
    // `x1510_a_register_the_ties_stop_is_found_by_its_effect`.
    pub fn of(tied_btor2: &str, declared: &[String], assumed: &[ImpliedTie]) -> Option<Self> {
        let (model, applied) = with_assumed_ties(tied_btor2, assumed);
        let ties = Self::ties(&model, declared);
        if ties.is_empty() {
            return None;
        }
        let file = parser::parse(&model).ok()?;
        let unknown = |nodes: &[(Nid, u32)]| -> HashMap<Nid, Word> {
            nodes
                .iter()
                .map(|(nid, width)| (*nid, vec![BX; *width as usize]))
                .collect()
        };
        let (fixed, stopped) = {
            let sim = Sim::new(&file);
            let with = constant(&sim, &HashMap::new());
            let settles = |c: &Constant, r: Nid| {
                (
                    value(&c.always, r).is_some(),
                    value(&c.in_the_end, r).is_some(),
                )
            };
            // Whether `r`, stopped with the ties, moves when `without` is not tied.
            let moves = |r: Nid, without: &Constant| {
                let (always, end) = settles(&with, r);
                let (always_free, end_free) = settles(without, r);
                (always && !always_free) || (end && !end_free)
            };
            let every: Vec<(Nid, u32)> = ties.values().flatten().copied().collect();
            let without = constant(&sim, &unknown(&every));
            let names = parser::canonical_register_names(&file);
            let sampled = samples_of(&file, &sim, every.iter().map(|(n, _)| *n).collect());
            let cells: Vec<Nid> = sim
                .cells
                .iter()
                .filter(|c| c.memory.is_none() && !sampled.contains(&c.nid))
                .map(|c| c.nid)
                .filter(|c| !names.get(c).is_some_and(|n| added_for_the_properties(n)))
                .filter(|c| moves(*c, &without))
                .collect();
            if cells.is_empty() {
                return None;
            }
            let one_at_a_time: Vec<(&String, Constant)> = ties
                .iter()
                .map(|(name, nodes)| (name, constant(&sim, &unknown(nodes))))
                .collect();
            let unnamed = crate::adapter::btor2::reset_init::storage_read_by(
                &file,
                cells.iter().copied().filter(|c| !names.contains_key(c)),
            );
            let in_words = |name: &String| -> (String, Option<String>) {
                let tie = applied.iter().find(|t| t.signal == *name);
                let by = tie.map(|t| t.by.clone());
                let late = tie.is_some_and(|t| t.strength == TieStrength::FromSomeCycleOn);
                match tie.and_then(|t| t.condition.as_ref()) {
                    Some((_, what)) => (condition_in_words(what), by),
                    None => {
                        let at = ties
                            .get(name)
                            .and_then(|nodes| nodes.first())
                            .and_then(|(nid, _)| {
                                sim.eval(&State::new(), &HashMap::new()).remove(nid)
                            })
                            .and_then(|w| known(&w))
                            .map_or_else(String::new, |v| format!("={}", v.to_biguint()));
                        if late {
                            (format!("`{name}{at}` from some cycle on"), by)
                        } else {
                            (format!("{name}{at}"), by)
                        }
                    }
                }
            };
            let stopped = cells
                .iter()
                .map(|c| {
                    let mut by: Vec<&String> = one_at_a_time
                        .iter()
                        .filter(|(_, alone)| moves(*c, alone))
                        .map(|(name, _)| *name)
                        .collect();
                    if by.is_empty() {
                        by = ties.keys().collect();
                    }
                    let late = by.iter().any(|name| {
                        applied.iter().any(|t| {
                            t.signal == **name && t.strength == TieStrength::FromSomeCycleOn
                        })
                    });
                    let (by, assumed_by): (Vec<String>, Vec<Option<String>>) =
                        by.into_iter().map(in_words).unzip();
                    let mut assumed_by: Vec<String> = assumed_by.into_iter().flatten().collect();
                    assumed_by.sort();
                    assumed_by.dedup();
                    let from_the_start = value(&with.always, *c);
                    let register = StoppedRegister {
                        name: names
                            .get(c)
                            .or_else(|| unnamed.get(c))
                            .cloned()
                            .unwrap_or_else(|| "an unnamed register".to_string()),
                        from_the_start: from_the_start.is_some() && !late,
                        late,
                        value: from_the_start
                            .or_else(|| value(&with.in_the_end, *c))
                            .unwrap_or_default(),
                        by,
                        assumed_by,
                    };
                    (*c, register)
                })
                .collect();
            (sim.eval(&sim.any_state(), &HashMap::new()), stopped)
        };
        Some(Self {
            file,
            fixed,
            stopped,
        })
    }

    /// [`Self::of`] on a model with one free tick per clock of `clocks` (mununu#1487; with none
    /// it is [`Self::of`]). A register that never moves does not with the ticks free; one that
    /// stops *from some cycle on* does so once its clock has ticked, which a free tick never
    /// has to, so those are read with every clock ticking.
    // SOUNDNESS: as [`Self::of`], the readers only withhold a strict `holds`. With every clock
    // ticking the simulation covers the runs in which the clocks tick together: a register
    // stopped there and moving under another order of the ticks is reported, which withholds.
    // Test: `x1487_a_tie_is_read_on_a_model_with_a_tick_per_clock`.
    pub fn of_ticked(
        tied_btor2: &str,
        declared: &[String],
        assumed: &[ImpliedTie],
        clocks: &[TickClock],
    ) -> Option<Self> {
        let free = Self::of(tied_btor2, declared, assumed);
        if clocks.is_empty() {
            return free;
        }
        let mut late = Self::of(&every_clock_ticking(tied_btor2, clocks), declared, assumed);
        if let Some(late) = &mut late {
            late.stopped.retain(|_, r| !r.from_the_start);
        }
        match (free, late) {
            (Some(mut free), Some(late)) => {
                for (nid, register) in late.stopped {
                    free.stopped.entry(nid).or_insert(register);
                }
                Some(free)
            }
            (free, late) => free.or(late),
        }
    }

    /// The ties of `model`, by name, each with its nodes and their widths: every constant that
    /// kept a name, but for the declared resets. An input and its copy for the falling edge
    /// (mununu#1466) are one tie; an input read at one edge only has no copy and is one too.
    /// The clock level of a design clocked on both edges is a named constant and no tie
    /// ([`crate::adapter::btor2::both_edges::clock_of`]).
    fn ties(model: &str, declared: &[String]) -> BTreeMap<String, Vec<(Nid, u32)>> {
        let fall = crate::adapter::btor2::both_edges::FALL_SUFFIX;
        let constants = named_constant_lines(model);
        let clock = crate::adapter::btor2::both_edges::clock_of(model);
        let mut ties: BTreeMap<String, Vec<(Nid, u32)>> = BTreeMap::new();
        for (nid, (name, width)) in constants {
            let base = name.strip_suffix(fall).unwrap_or(&name).to_string();
            if declared.contains(&base) || clock == Some(name.as_str()) {
                continue;
            }
            ties.entry(base).or_default().push((nid, width));
        }
        ties.values_mut().for_each(|nodes| nodes.sort_unstable());
        ties
    }

    /// The registers the ties stop, among the ones the property over `atoms` depends on, by
    /// name.
    ///
    /// The property depends on what its cone of influence reads once the ties are put in: a
    /// branch the ties never take (the scan register behind `test_mode ? scan_q : d` with
    /// `test_mode=0`) and a node they fix are not followed.
    pub fn read_by(&self, atoms: &[String]) -> Vec<StoppedRegister> {
        let next: HashMap<Nid, Nid> = self
            .file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Next { state, value, .. } => Some((*state, value.nid())),
                _ => None,
            })
            .collect();
        let mut work = crate::adapter::btor2::dep_graph::binding_nids(&self.file, atoms);
        let mut seen: HashSet<Nid> = HashSet::new();
        let mut out: Vec<StoppedRegister> = Vec::new();
        while let Some(nid) = work.pop() {
            if !seen.insert(nid) {
                continue;
            }
            match self.file.lookup(nid).map(|l| &l.node) {
                Some(Node::State { .. }) => {
                    out.extend(self.stopped.get(&nid).cloned());
                    work.extend(next.get(&nid));
                }
                Some(Node::Op { op, args, .. }) => {
                    if self.fixed.get(&nid).is_some_and(|w| known(w).is_some()) {
                        continue;
                    }
                    let select = (*op == Op::Ite && args.len() == 3)
                        .then(|| {
                            let bit = known(self.fixed.get(&args[0].nid())?)?;
                            Some((bit.to_biguint() != 0u32.into()) != args[0].is_negated())
                        })
                        .flatten();
                    match select {
                        Some(taken) => work.push(args[if taken { 1 } else { 2 }].nid()),
                        None => work.extend(args.iter().map(|a| a.nid())),
                    }
                }
                _ => {}
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// The registers that only sample the nodes `ties`: every value their next value can load (the
/// data of its multiplexers, whatever selects it) is the register itself or a function of the
/// ties, of constants and of other such registers, and one of them reads a tie.
fn samples_of(file: &Btor2File, sim: &Sim, ties: HashSet<Nid>) -> HashSet<Nid> {
    let mut known_samples = ties.clone();
    // Whether `node` reads registers and inputs of `known_samples` only, and at least one.
    let leaves = |node: Nid, samples: &HashSet<Nid>| -> (bool, bool) {
        let (mut only, mut some) = (true, false);
        let mut seen = HashSet::new();
        let mut work = vec![node];
        while let Some(nid) = work.pop() {
            if !seen.insert(nid) {
                continue;
            }
            if samples.contains(&nid) {
                some = true;
                continue;
            }
            match file.lookup(nid).map(|l| &l.node) {
                Some(Node::Op { args, .. }) => work.extend(args.iter().map(|a| a.nid())),
                Some(Node::State { .. } | Node::Input { .. }) => only = false,
                _ => {}
            }
        }
        (only, some)
    };
    loop {
        let mut found: Vec<Nid> = Vec::new();
        for cell in &sim.cells {
            let Some(next) = cell.next else { continue };
            if known_samples.contains(&cell.nid) {
                continue;
            }
            let mut data: HashSet<Nid> = HashSet::new();
            let mut seen = HashSet::new();
            let mut work = vec![next.nid()];
            while let Some(nid) = work.pop() {
                if !seen.insert(nid) || nid == cell.nid {
                    continue;
                }
                let Some(line) = file.lookup(nid) else {
                    continue;
                };
                match &line.node {
                    Node::Op {
                        op: Op::Ite, args, ..
                    } if args.len() == 3 => work.extend([args[1].nid(), args[2].nid()]),
                    Node::Op {
                        op: Op::Uext, args, ..
                    } if args.len() == 1 && line.immediates.first() == Some(&0) => {
                        work.push(args[0].nid());
                    }
                    _ => {
                        data.insert(nid);
                    }
                }
            }
            let reads: Vec<(bool, bool)> =
                data.iter().map(|d| leaves(*d, &known_samples)).collect();
            if reads.iter().all(|(only, _)| *only) && reads.iter().any(|(_, some)| *some) {
                found.push(cell.nid);
            }
        }
        if found.is_empty() {
            break;
        }
        known_samples.extend(found);
    }
    known_samples.difference(&ties).copied().collect()
}

/// At most `most` of `shown`, and how many more there are.
fn shortened(mut shown: Vec<String>, most: usize, by: &str) -> String {
    let more = shown.len().saturating_sub(most);
    shown.truncate(most);
    let text = shown.join(by);
    if more == 0 {
        text
    } else {
        format!("{text}{by}and {more} more")
    }
}

/// The properties of `rows` that depend on a register, as a note names them.
fn names_of(rows: &[(String, Vec<StoppedRegister>)]) -> Vec<String> {
    rows.iter()
        .filter(|(_, r)| !r.is_empty())
        .map(|(name, _)| format!("`{name}`"))
        .collect()
}

/// A stopped register, its value and what stops it, in the words of a note.
fn in_a_note(r: &StoppedRegister) -> String {
    let what = if r.late {
        "may stop moving from some cycle on".to_string()
    } else if r.from_the_start {
        format!("stays at {}", r.value)
    } else {
        format!("stays at {} from some cycle on", r.value)
    };
    let by: Vec<String> =
        r.by.iter()
            .map(|b| {
                // A load condition is said in words, which name signals themselves.
                if b.contains('`') {
                    b.clone()
                } else {
                    format!("`{b}`")
                }
            })
            .collect();
    let assumed_by = if r.assumed_by.is_empty() {
        String::new()
    } else {
        format!(" (assumed by `{}`)", r.assumed_by.join("`, `"))
    };
    format!(
        "`{}` {what} because of {}{assumed_by}",
        r.name,
        by.join(" and ")
    )
}

/// The kind of [`stopped_by_assumption_note`]; no reading of a run goes by it.
pub const STOPPED_BY_ASSUMPTION: &str = "stopped-by-assumption";

/// The note of the registers that stop only because the applied assumptions make a load
/// condition impossible, no input being held at one value (the ruling of 2026-12-31, R81):
/// `rows` as in [`stopped_by_ties_note`], and `open`, the conditions for which the question
/// was not answered, with the reason.
pub fn stopped_by_assumption_note(
    rows: &[(String, Vec<StoppedRegister>)],
    open: &[(String, String)],
) -> Option<VerificationNote> {
    let mut registers: Vec<&StoppedRegister> = rows.iter().flat_map(|(_, r)| r).collect();
    registers.sort();
    registers.dedup();
    if registers.is_empty() && open.is_empty() {
        return None;
    }
    let mut said: Vec<String> = Vec::new();
    if !registers.is_empty() {
        said.push(format!(
            "registers that {} depends on stay at one value under the applied assumptions, with \
             no input held at one value: {}",
            shortened(names_of(rows), 5, ", "),
            shortened(registers.iter().map(|r| in_a_note(r)).collect(), 6, "; "),
        ));
    }
    if !open.is_empty() {
        let names: Vec<String> = open.iter().map(|(what, _)| what.clone()).collect();
        said.push(format!(
            "not decided: whether the applied assumptions hold {} at one value, which would keep \
             a register still",
            shortened(names, 6, "; ")
        ));
    }
    let why = open
        .first()
        .map(|(_, why)| {
            format!(
                " The question was not decided because: {why}. A mununu limitation, nothing to \
                 change in the design."
            )
        })
        .unwrap_or_default();
    let mut items: Vec<String> = registers.iter().map(|r| r.name.clone()).collect();
    items.dedup();
    Some(VerificationNote {
        kind: STOPPED_BY_ASSUMPTION.to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "{}. The strict outcome is not withheld for it",
            said.join(". ")
        ),
        detail: format!(
            "An assumption that relates signals over time removes the runs in which such a \
             register moves, and every input still takes both values. That is what an \
             assumption on the environment is for, so a HOLDS stands in both readings, for the \
             runs that keep the assumptions. Check that the environment does keep them. A \
             register that stops because an input is held at one value is a different note, \
             `{STOPPED_BY_TIES}`.{why}"
        ),
        items,
        property: None,
    })
}

/// The note of the registers the ties stop, `rows` being the properties that hold, by name,
/// with the registers each depends on. `None` when there is none. One note per run: `items`
/// are the registers, which is what the strict reading compares with the ones the user accepts.
pub fn stopped_by_ties_note(rows: &[(String, Vec<StoppedRegister>)]) -> Option<VerificationNote> {
    let mut registers: Vec<&StoppedRegister> = rows.iter().flat_map(|(_, r)| r).collect();
    registers.sort();
    registers.dedup();
    if registers.is_empty() {
        return None;
    }
    let mut items: Vec<String> = registers.iter().map(|r| r.name.clone()).collect();
    items.dedup();
    let flags = items
        .iter()
        .map(|name| format!("--accept-stopped {name}"))
        .collect::<Vec<_>>()
        .join(" ");
    Some(VerificationNote {
        kind: STOPPED_BY_TIES.to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "registers the property depends on stop moving under what this run ties, and may \
             move without it: {}. A HOLDS of {} is about the design with them stopped",
            shortened(registers.iter().map(|r| in_a_note(r)).collect(), 6, "; "),
            shortened(names_of(rows), 5, ", ")
        ),
        detail: format!(
            "A `--pin` (API `pins`), or an `assume` that holds an input, removes runs of the \
             design. On the runs that are left these registers have one value, so a failure \
             that needs them to move is not found. If that is not what you want, drop or change \
             the tie; if the input is the design's reset, declare it with `--reset` (API \
             `resets`) instead. If the run is meant to be about the design with these registers \
             stopped, say so: `{flags}` (`--accept-stopped` on `sv verify-auto`, \
             `sv verify-recoverability` and `btor2 verify-recoverability`, API \
             `accept_stopped`). The strict reading then keeps the HOLDS. A register is found by simulating the design with unknown \
             inputs, with the ties and without them; one that stops only through a relation \
             between registers is not found."
        ),
        items,
        property: None,
    })
}

/// The kind of [`stopped_not_decided_note`].
pub const STOPPED_NOT_DECIDED: &str = "stopped-by-ties-not-decided";

/// The note of the assumptions that may hold an input at one level, which would stop a register,
/// when the question was not answered: `(the input, the reason)`. The strict
/// reading of a HOLDS is `unknown` beside it, as it is beside [`stopped_by_ties_note`].
pub fn stopped_not_decided_note(open: &[(String, String)]) -> Option<VerificationNote> {
    let (_, why) = open.first()?;
    let names: Vec<&str> = open.iter().map(|(what, _)| what.as_str()).collect();
    Some(VerificationNote {
        kind: STOPPED_NOT_DECIDED.to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "not decided: whether the applied assumptions hold {} at one value. If they do, a \
             register a property depends on stops moving because of it, and a HOLDS is about \
             the design with that register stopped",
            names.join("; ")
        ),
        detail: format!("The reason: {why}. A mununu limitation, nothing to change in the design."),
        items: Vec::new(),
        property: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::held_in_reset::TieStrength;

    /// `st` counts to 3 on `go` and stays there; while the node `run` is 0 it is held at 0.
    /// `extra` (lines 20 to 89) defines `run` and what drives it.
    fn held_while(extra: &str, run: u32) -> String {
        format!(
            "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 go\n4 zero 2\n5 one 2\n6 ones 2\n\
             7 state 2 st\n8 init 2 7 4\n9 zero 1\n10 one 1\n11 add 2 7 5\n12 eq 1 7 6\n\
             13 ite 2 12 7 11\n14 ite 2 3 13 7\n{extra}\n90 ite 2 {run} 14 4\n91 next 2 7 90\n"
        )
    }

    fn pinned(model: &str, ties: &[(&str, u64)]) -> String {
        let ties: Vec<(String, u64)> = ties.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        crate::adapter::btor2::pin::pin_inputs_to_constants(model, &ties).0
    }

    /// mununu#1510 — the class: a register that stops because of what the user ties. What
    /// varies: what carries the tie to the register, when the register stops, and, on the
    /// other side, every reason a register is constant that is not the tie.
    #[test]
    fn x1510_a_register_the_ties_stop_is_found_by_its_effect() {
        const STICKY: &str = "20 input 1 por\n21 state 1 q\n22 init 1 21 9\n23 or 1 21 20\n\
                              24 next 1 21 23";
        const STICKY_CLEARED: &str = "20 input 1 por\n21 state 1 q\n22 init 1 21 9\n\
                                      23 or 1 21 20\n25 input 1 rst_n\n26 ite 1 25 23 9\n\
                                      27 next 1 21 26";
        const BOOT: &str = "20 input 1 boot_en\n21 state 2 boot\n22 init 2 21 4\n23 eq 1 21 6\n\
                            24 add 2 21 5\n25 ite 2 23 21 24\n26 ite 2 20 25 21\n27 next 2 21 26";
        const SAMPLED_MODE: &str = "20 input 1 run\n21 state 1 m\n22 init 1 21 10\n23 next 1 21 20";
        const DIVIDER: &str = "20 input 1 rst_n\n21 state 2 dv\n22 init 2 21 4\n23 add 2 21 5\n\
                               24 next 2 21 23\n25 eq 1 21 6\n26 state 1 rq\n27 init 1 26 9\n\
                               28 ite 1 25 20 26\n29 next 1 26 28";
        const FEATURE: &str = "20 input 1 en\n21 input 1 arm\n22 and 1 20 21\n23 state 1 lk\n\
                               24 init 1 23 9\n25 next 1 23 22\n26 not 1 23";
        const ENABLED_SAMPLE: &str = "20 input 1 cfg\n21 state 1 cfg_q\n22 init 1 21 10\n\
                                      23 input 1 load\n24 ite 1 23 20 21\n25 next 1 21 24";
        const SCAN: &str = "20 input 1 test_mode\n21 input 1 se\n22 state 1 sc\n23 init 1 22 9\n\
                            24 ite 1 20 21 22\n25 next 1 22 24\n26 ite 1 20 22 10";
        const DONE: &str = "20 input 1 x\n21 state 1 done\n22 init 1 21 9\n23 next 1 21 10\n\
                            24 state 1 other\n25 init 1 24 9\n26 or 1 24 20\n27 next 1 24 26";
        const VECTOR: &str = "19 zero 2\n20 input 2 mode\n21 neq 1 20 19";
        // (the case, the model, the declared reset, the pins, the atom, the registers stopped
        // as `name=value`, `+` in front when it moves first, and the ties named)
        type Case<'a> = (
            &'a str,
            String,
            &'a [&'a str],
            &'a [(&'a str, u64)],
            &'a str,
            &'a [&'a str],
            &'a [&'a str],
        );
        let cases: Vec<Case> = vec![
            (
                "a ready flag set by a tied input",
                held_while(STICKY, 21),
                &[],
                &[("por", 0)],
                "st",
                &["q=0", "st=0"],
                &["por=0"],
            ),
            (
                "the same flag, cleared by the declared reset",
                held_while(STICKY_CLEARED, 21),
                &["rst_n"],
                &[("por", 0), ("rst_n", 1)],
                "st",
                &["q=0", "st=0"],
                &["por=0"],
            ),
            (
                "the same, the reset pinned and not declared",
                held_while(STICKY_CLEARED, 21),
                &[],
                &[("por", 0), ("rst_n", 1)],
                "st",
                &["q=0", "st=0"],
                &["por=0"],
            ),
            (
                "a boot counter with its enable tied",
                held_while(BOOT, 23),
                &[],
                &[("boot_en", 0)],
                "st",
                &["boot=0", "st=0"],
                &["boot_en=0"],
            ),
            (
                "a mode that settles after a free cycle",
                held_while(SAMPLED_MODE, 21),
                &[],
                &[("run", 0)],
                "st",
                &["+st=0"],
                &["run=0"],
            ),
            (
                "a reset sampled when a divider ticks",
                held_while(DIVIDER, 26),
                &[],
                &[("rst_n", 0)],
                "st",
                &["st=0"],
                &["rst_n=0"],
            ),
            (
                "a feature switched off",
                held_while(FEATURE, 26),
                &[],
                &[("en", 0)],
                "st",
                &["lk=0"],
                &["en=0"],
            ),
            (
                "a field of a vector",
                held_while(VECTOR, 21),
                &[],
                &[("mode", 0)],
                "st",
                &["st=0"],
                &["mode=0"],
            ),
            (
                "a register behind a branch the tie never takes, read directly",
                held_while(SCAN, 26),
                &[],
                &[("test_mode", 0)],
                "sc",
                &["sc=0"],
                &["test_mode=0"],
            ),
            // Not stopped, or not because of a tie.
            (
                "the same register, and a property that does not depend on it",
                held_while(SCAN, 26),
                &[],
                &[("test_mode", 0)],
                "st",
                &[],
                &[],
            ),
            (
                "the level at which the design runs",
                held_while(SAMPLED_MODE, 21),
                &[],
                &[("run", 1)],
                "st",
                &[],
                &[],
            ),
            (
                "the same behind the divider",
                held_while(DIVIDER, 26),
                &[],
                &[("rst_n", 1)],
                "st",
                &[],
                &[],
            ),
            (
                "a register that samples a tie",
                held_while(SAMPLED_MODE, 21),
                &[],
                &[("run", 1)],
                "m",
                &[],
                &[],
            ),
            (
                "a register that samples a tie under a free enable",
                held_while(ENABLED_SAMPLE, 21),
                &[],
                &[("cfg", 1)],
                "st",
                &[],
                &[],
            ),
            (
                "a flag that stops by itself, beside a tie of another block",
                held_while(DONE, 21),
                &[],
                &[("x", 0)],
                "st",
                &[],
                &[],
            ),
            (
                "a tie that is the declared reset",
                held_while(SAMPLED_MODE, 21),
                &["run"],
                &[("run", 0)],
                "st",
                &[],
                &[],
            ),
            (
                "nothing tied",
                held_while(BOOT, 23),
                &[],
                &[],
                "st",
                &[],
                &[],
            ),
        ];
        for (case, model, declared, pins, atom, want, by) in cases {
            let model = pinned(&model, pins);
            let declared: Vec<String> = declared.iter().map(|d| d.to_string()).collect();
            let found = StoppedByTies::of(&model, &declared, &[])
                .map(|s| s.read_by(&[atom.to_string()]))
                .unwrap_or_default();
            let shown: Vec<String> = found
                .iter()
                .map(|r| {
                    let late = if r.from_the_start { "" } else { "+" };
                    format!("{late}{}={}", r.name, r.value)
                })
                .collect();
            assert_eq!(shown, want, "{case}\n{model}");
            for r in &found {
                assert_eq!(r.by, by, "{case}: {}", r.name);
                assert!(r.assumed_by.is_empty(), "{case}");
            }
        }

        // An `assume` that holds the input is the same tie, by its own name.
        let model = held_while(STICKY, 21);
        let by = ImpliedTie {
            signal: "por".to_string(),
            value: 0,
            by: "m_por".to_string(),
            strength: TieStrength::Always,
            condition: None,
        };
        let found = StoppedByTies::of(&model, &[], &[by])
            .expect("a tie")
            .read_by(&["st".to_string()]);
        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .all(|r| r.by == ["por=0"] && r.assumed_by == ["m_por"])
        );
        let note = stopped_by_ties_note(&[("p_a".to_string(), found)]).expect("a note");
        for part in ["`q` stays at 0", "`por=0`", "`m_por`", "`p_a`"] {
            assert!(note.summary.contains(part), "`{part}` in {}", note.summary);
        }
        assert!(
            note.detail
                .contains("--accept-stopped q --accept-stopped st"),
            "{}",
            note.detail
        );
        assert_eq!(note.items, ["q", "st"]);
        assert!(stopped_by_ties_note(&[("p_a".to_string(), Vec::new())]).is_none());
    }

    /// mununu#1510 with mununu#1256 — on a design clocked on both edges, a tie is read whichever
    /// edge reads the input. What varies: the edges that read it; the other inputs of the model
    /// that have a copy for the falling edge; and the clock, whose level is a named constant and
    /// no tie, a register that samples it included.
    #[test]
    fn x1510_a_tie_is_read_at_either_edge_of_the_clock() {
        use crate::adapter::btor2::both_edges::compose_clock_cycle;
        // `r` is set by `a` at the rising edge, `f` by `b` at the falling one, `t` by `c` at
        // either, and `s` samples the clock at the rising edge. All start at 0.
        const PER_EDGE: &str = "1 sort bitvec 1\n2 zero 1\n3 input 1 clk\n4 input 1 a\n\
            5 input 1 b\n6 input 1 c\n10 state 1 r\n11 init 1 10 2\n12 or 1 10 4\n\
            13 ite 1 3 10 12\n14 next 1 10 13\n20 state 1 f\n21 init 1 20 2\n22 or 1 20 5\n\
            23 ite 1 3 22 20\n24 next 1 20 23\n30 state 1 t\n31 init 1 30 2\n32 or 1 30 6\n\
            33 next 1 30 32\n40 state 1 s\n41 init 1 40 2\n42 or 1 40 3\n43 ite 1 3 40 42\n\
            44 next 1 40 43\n";
        let model = compose_clock_cycle(PER_EDGE, "clk")
            .expect("composes")
            .btor2;
        assert_eq!(
            crate::adapter::btor2::both_edges::clock_of(&model),
            Some("clk")
        );
        assert_eq!(crate::adapter::btor2::both_edges::clock_of(PER_EDGE), None);
        for (register, pins, by) in [
            ("r", vec![("a", 0)], Some("a=0")),
            ("f", vec![("b", 0)], Some("b=0")),
            ("t", vec![("c", 0)], Some("c=0")),
            ("r", vec![("c", 0)], None),
            ("t", vec![("a", 0), ("b", 0)], None),
            // It never moves, and no tie of the user is why.
            ("s", vec![("a", 0)], None),
        ] {
            let found: Vec<(String, Vec<String>)> =
                StoppedByTies::of(&pinned(&model, &pins), &[], &[])
                    .map(|s| s.read_by(&[register.to_string()]))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| (r.name, r.by))
                    .collect();
            let want: Vec<(String, Vec<String>)> = by
                .map(|by| (register.to_string(), vec![by.to_string()]))
                .into_iter()
                .collect();
            assert_eq!(found, want, "`{register}` under {pins:?}\n{model}");
        }
    }
}

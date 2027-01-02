//! mununu#1369 — the signals a property reads, along a counterexample.
//!
//! A path lists the model's state cells and inputs by name. A name the property reads may be
//! neither: a function of them — the common case is a register behind an asynchronous reset
//! the run did not declare, which the lift writes as `b = clr_n ? b_q : 0` with the cell `b_q`
//! unnamed (mununu#1346). The path then had no entry for `b`, the signal the property is
//! about.
//!
//! The rule (maintainer, 2026-12-30): a counterexample shows, besides the registers and the
//! inputs, every named signal the row's property reads that is a function of them, with its
//! value at each step. Signals the property does not read stay out.
//!
//! [`signals_along`] evaluates each such signal on the model at every step of the path, from
//! the values the path gives. A state cell the path does not name is followed from the start:
//! its `init` value at cycle 0, then what its `next` function gives. Where a signal's value
//! depends on a cell or an input with no value at that step (an unnamed register that starts
//! free, before the path fixes it), the signal has no entry at that step and a
//! [`SignalGap`] says so.
//!
//! Display only: no verdict is read or changed.
//!
//! engine: none of its own. The evaluator is the concrete one of the bit-blaster with unknowns
//! ([`known_values_given`]): a node has a value only when the given cells and inputs fix it.

use std::collections::{HashMap, HashSet};

use super::ast::{Btor2File, Nid, Node, Operand};
use super::bit_blast::{known_values_given, operand_among};
use super::bv::Bv;
use super::cex_value::CexValue;
use super::parser;

/// One cycle's named values, as a path lists them.
pub type Frame = Vec<(String, CexValue)>;

/// A signal with no value over a run of consecutive steps, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalGap {
    pub signal: String,
    /// The first step without a value.
    pub from: usize,
    /// The last one, inclusive.
    pub through: usize,
    pub reason: String,
}

/// What [`signals_along`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignalsAlong {
    /// Per step of the path, the signals that have a value there, in the order of `read`.
    pub steps: Vec<Frame>,
    /// The steps a signal has no value at.
    pub gaps: Vec<SignalGap>,
}

/// Why a signal has no value at a step: something it depends on has none.
pub const NO_VALUE: &str = "its value at this cycle depends on a register, an input or a memory \
     the path gives no value; a mununu limitation, nothing to change in the design";

/// The model's step from one cycle does not give the path's next cycle.
fn step_mismatch(cell: &str, at: usize) -> String {
    crate::adapter::owner::mununu_defect(&format!(
        "the model's step from cycle {at} does not give the path's value of `{cell}` at cycle \
         {}, so no signal is evaluated on this path",
        at + 1
    ))
}

fn bv_of(v: &CexValue, width: u32) -> Bv {
    Bv::from_biguint(v.to_biguint(), width)
}

/// The signals of `read` (names a property's atoms mention) that are no state cell and no
/// input of `file` but a function of them, evaluated at every step of the path
/// `states[i]` / `inputs[i]` (a lasso's prefix then its cycle, in order).
///
/// A name that is a cell's — or stands for one through a rename or the mux of a pinned
/// reset, which the path already lists under that name — is left out, and so is a name the
/// model does not have.
///
/// SOUNDNESS: a value is shown only where the path's own values fix it
/// ([`known_values_given`]); and when the model's step from a cycle disagrees with the path's
/// next cycle on a register both know, nothing is shown and the gap says why. Cases and the
/// test that pins them: `x1369_a_signal_has_a_value_only_where_the_path_fixes_it`.
pub fn signals_along(
    file: &Btor2File,
    read: &[String],
    states: &[Frame],
    inputs: &[Frame],
) -> SignalsAlong {
    let symbols = parser::collect_symbols(file);
    // Every state cell and input: its node, its width, and the names a path may list it under.
    let mut cell_of: HashMap<String, (Nid, u32)> = HashMap::new();
    let mut state_nids: HashSet<Nid> = HashSet::new();
    for line in &file.lines {
        let (symbol, kind, sort) = match &line.node {
            Node::State { symbol, sort } => (symbol, "state", *sort),
            Node::Input { symbol, sort } => (symbol, "input", *sort),
            _ => continue,
        };
        if kind == "state" {
            state_nids.insert(line.nid);
        }
        let Some(width) = parser::bv_width(file, sort) else {
            continue;
        };
        if let Some(name) = symbols.get(&line.nid) {
            cell_of.insert(name.clone(), (line.nid, width));
        }
        cell_of
            .entry(parser::resolve_leaf_symbol(
                &symbols, line.nid, symbol, kind,
            ))
            .or_insert((line.nid, width));
    }
    let mut targets: Vec<(&String, Operand, u32)> = Vec::new();
    for name in read {
        if cell_of.contains_key(name) || targets.iter().any(|(n, _, _)| *n == name) {
            continue;
        }
        let Some(op) = parser::named_signal(file, name) else {
            continue;
        };
        // A rename of a cell is the cell, which the path lists. An inverse is not one: the
        // parser gives a named inverted output its own node and the alias walk stops at a
        // negated edge (mununu#1458).
        if parser::resolve_state_alias(file, name, true).is_some() {
            continue;
        }
        let width = file.lookup(op.nid()).and_then(|l| match &l.node {
            Node::Op { sort, .. }
            | Node::State { sort, .. }
            | Node::Input { sort, .. }
            | Node::Const { sort, .. } => parser::bv_width(file, *sort),
            _ => None,
        });
        if let Some(width) = width {
            targets.push((name, op, width));
        }
    }
    let mut out = SignalsAlong {
        steps: vec![Vec::new(); states.len()],
        gaps: Vec::new(),
    };
    if targets.is_empty() {
        return out;
    }
    let nexts: Vec<(Nid, Operand)> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, value, .. } => Some((*state, *value)),
            _ => None,
        })
        .collect();
    let given = |frame: Option<&Frame>, into: &mut HashMap<Nid, Bv>, only_states: Option<bool>| {
        for (name, value) in frame.into_iter().flatten() {
            if let Some((nid, width)) = cell_of.get(name)
                && only_states.is_none_or(|s| s == state_nids.contains(nid))
            {
                into.insert(*nid, bv_of(value, *width));
            }
        }
    };
    // The cells the path does not name, as the model's own steps give them.
    let mut carried: HashMap<Nid, Bv> = HashMap::new();
    let mut gap_at: Vec<Vec<usize>> = vec![Vec::new(); targets.len()];
    for i in 0..states.len() {
        // A path lists a cell under `states` or under `inputs` (a free cell with no `next`
        // reads as an input): either list gives either kind.
        let mut state_values = std::mem::take(&mut carried);
        let mut input_values: HashMap<Nid, Bv> = HashMap::new();
        for frame in [states.get(i), inputs.get(i)] {
            given(frame, &mut state_values, Some(true));
            given(frame, &mut input_values, Some(false));
        }
        let values = known_values_given(file, &state_values, &input_values, i == 0);
        for (t, (name, op, width)) in targets.iter().enumerate() {
            match operand_among(&values, *op) {
                Some(v) => out.steps[i].push((
                    (*name).clone(),
                    CexValue::from_biguint(&v.to_biguint(), *width),
                )),
                None => gap_at[t].push(i),
            }
        }
        if i + 1 == states.len() {
            break;
        }
        let mut named_next: HashMap<Nid, Bv> = HashMap::new();
        given(states.get(i + 1), &mut named_next, Some(true));
        for (state, value) in &nexts {
            let Some(v) = operand_among(&values, *value) else {
                continue;
            };
            match named_next.get(state) {
                Some(shown) if *shown != v => {
                    let cell = symbols
                        .get(state)
                        .cloned()
                        .unwrap_or_else(|| format!("state {state}"));
                    return SignalsAlong {
                        steps: vec![Vec::new(); states.len()],
                        gaps: targets
                            .iter()
                            .map(|(name, _, _)| SignalGap {
                                signal: (*name).clone(),
                                from: 0,
                                through: states.len() - 1,
                                reason: step_mismatch(&cell, i),
                            })
                            .collect(),
                    };
                }
                Some(_) => {}
                None => {
                    carried.insert(*state, v);
                }
            }
        }
    }
    for (t, (name, _, _)) in targets.iter().enumerate() {
        let mut run: Option<(usize, usize)> = None;
        for &i in &gap_at[t] {
            run = match run {
                Some((from, through)) if through + 1 == i => Some((from, i)),
                Some((from, through)) => {
                    out.gaps.push(SignalGap {
                        signal: (*name).clone(),
                        from,
                        through,
                        reason: NO_VALUE.to_string(),
                    });
                    Some((i, i))
                }
                None => Some((i, i)),
            };
        }
        if let Some((from, through)) = run {
            out.gaps.push(SignalGap {
                signal: (*name).clone(),
                from,
                through,
                reason: NO_VALUE.to_string(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lift of mununu#1346's design under `--reset rst_n=low` (`rst_n` pinned, `clr_n` a
    /// free input), trimmed: `armed` is state 6 through the mux of the pinned reset (a value
    /// alias, so a path lists it); `b` is state 11 through the mux of the free `clr_n` (state
    /// 11 has no name and no `init`). Added: `armed_n`, an output written negated; an unnamed
    /// counter that starts at 3 and adds 3; and `sum`, the counter plus `b`.
    const MODEL: &str = "\
1 sort bitvec 1
2 input 1 clk
3 input 1 clr_n
4 one 1 rst_n
5 const 1 0
6 state 1
7 ite 1 4 6 5
8 output 7 armed
9 sort bitvec 4
10 const 9 0000
11 state 9
12 ite 9 3 11 10
13 output 12 b
14 const 1 1
15 ite 1 4 14 5
16 next 1 6 15
17 const 9 0011
18 ite 9 3 17 10
19 next 9 11 18
20 constd 1 0
21 init 1 6 20
30 output -7 armed_n
31 state 9
32 init 9 31 17
33 add 9 31 17
34 next 9 31 33
35 add 9 31 12 sum
";

    fn frame(cells: &[(&str, u64, u32)]) -> Frame {
        cells
            .iter()
            .map(|(n, v, w)| (n.to_string(), CexValue::from_u64(*v, *w)))
            .collect()
    }

    fn shown(found: &SignalsAlong) -> Vec<Vec<(String, u64)>> {
        super::super::cex_value::u64_frames(&found.steps)
    }

    fn read() -> Vec<String> {
        ["armed", "clr_n", "b", "armed_n", "sum", "no_such_net"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    /// What varies is the named node a property reads. A state cell (`armed`, through the
    /// pinned reset's mux) and an input (`clr_n`) are the path's own entries and are not
    /// repeated; a name the model does not have is skipped; a function of cells and inputs is
    /// evaluated at each step — an output written negated (`armed_n`), a register behind the
    /// mux of a free input (`b`), an operator over an unnamed register (`sum`). `b` reads the
    /// unnamed state 11, which starts at any value: while `clr_n` is high at cycle 0 the path
    /// does not fix it, and `b` and `sum` have no entry there and a gap that says so; where
    /// `clr_n` is low the mux fixes `b` at 0 whatever the register holds; from cycle 1 on the
    /// register is what the model's step gives it.
    #[test]
    fn x1369_a_signal_has_a_value_only_where_the_path_fixes_it() {
        let file = parser::parse(MODEL).expect("parses");
        // The path of the issue: `clr_n` high, then low.
        let states = vec![frame(&[("armed", 0, 1)]), frame(&[("armed", 1, 1)])];
        let inputs = vec![frame(&[("clr_n", 1, 1)]), frame(&[("clr_n", 0, 1)])];
        let found = signals_along(&file, &read(), &states, &inputs);
        assert_eq!(
            shown(&found),
            vec![
                vec![("armed_n".to_string(), 1)],
                vec![
                    ("b".to_string(), 0),
                    ("armed_n".to_string(), 0),
                    ("sum".to_string(), 6)
                ],
            ]
        );
        let gaps: Vec<(&str, usize, usize)> = found
            .gaps
            .iter()
            .map(|g| (g.signal.as_str(), g.from, g.through))
            .collect();
        assert_eq!(gaps, vec![("b", 0, 0), ("sum", 0, 0)]);
        assert!(found.gaps.iter().all(|g| g.reason == NO_VALUE));

        // `clr_n` low at the start fixes `b` there; the register then follows the model:
        // cleared by the low `clr_n`, loaded with 3 a step after it is high.
        let states = vec![
            frame(&[("armed", 0, 1)]),
            frame(&[("armed", 1, 1)]),
            frame(&[("armed", 1, 1)]),
        ];
        let inputs = vec![
            frame(&[("clr_n", 0, 1)]),
            frame(&[("clr_n", 1, 1)]),
            frame(&[("clr_n", 1, 1)]),
        ];
        let found = signals_along(&file, &read(), &states, &inputs);
        assert!(found.gaps.is_empty(), "{:?}", found.gaps);
        let b: Vec<u64> = shown(&found)
            .iter()
            .map(|s| s.iter().find(|(n, _)| n == "b").expect("b").1)
            .collect();
        assert_eq!(b, vec![0, 0, 3]);
        let sum: Vec<u64> = shown(&found)
            .iter()
            .map(|s| s.iter().find(|(n, _)| n == "sum").expect("sum").1)
            .collect();
        // The counter is 3, 6, 9; `sum` is 4 bits wide.
        assert_eq!(sum, vec![3, 6, 12]);

        // A step with no value for the input: `b` has none there, and the register it would
        // have loaded has none at the step after, while `clr_n` is high.
        let inputs = vec![
            frame(&[("clr_n", 0, 1)]),
            Vec::new(),
            frame(&[("clr_n", 1, 1)]),
        ];
        let found = signals_along(&file, &read(), &states, &inputs);
        let b_gaps: Vec<(usize, usize)> = found
            .gaps
            .iter()
            .filter(|g| g.signal == "b")
            .map(|g| (g.from, g.through))
            .collect();
        assert_eq!(b_gaps, vec![(1, 2)]);
    }

    /// The model's step from a cycle is checked against the path's next cycle on every
    /// register both know. A path the model does not step along (it is over another model)
    /// gets no signal at all, and every signal a gap that says so — a value computed on it
    /// would be a value of some other run.
    #[test]
    fn x1369_a_path_the_model_does_not_step_along_shows_no_signal() {
        let file = parser::parse(MODEL).expect("parses");
        // `armed` is 1 from cycle 1 on in this model; the path says 0.
        let states = vec![frame(&[("armed", 0, 1)]), frame(&[("armed", 0, 1)])];
        let inputs = vec![frame(&[("clr_n", 0, 1)]), frame(&[("clr_n", 0, 1)])];
        let found = signals_along(&file, &read(), &states, &inputs);
        assert!(found.steps.iter().all(Vec::is_empty), "{:?}", found.steps);
        assert_eq!(found.gaps.len(), 3, "{:?}", found.gaps);
        for g in &found.gaps {
            assert_eq!((g.from, g.through), (0, 1));
            assert!(
                g.reason.contains("`armed` at cycle 1") && g.reason.contains("mununu defect"),
                "{}",
                g.reason
            );
        }
    }

    /// A property that reads registers and inputs only adds nothing, and claims no gap.
    #[test]
    fn x1369_a_property_over_registers_and_inputs_adds_nothing() {
        let file = parser::parse(MODEL).expect("parses");
        let states = vec![frame(&[("armed", 0, 1)])];
        let inputs = vec![frame(&[("clr_n", 1, 1)])];
        let read = vec!["armed".to_string(), "clr_n".to_string()];
        let found = signals_along(&file, &read, &states, &inputs);
        assert_eq!(found.steps, vec![Vec::new()]);
        assert!(found.gaps.is_empty());
    }

    /// mununu#1459 — what varies is the producer of a safety path. Each lists a register with
    /// no name of its own under the one generated name, so a violation that depends on its
    /// start value shows it: `b == 5` at cycle 0 needs the register behind `b` to start at 5,
    /// and the path says so; `b` and `sum`, which read unnamed registers, have a value there
    /// and no gap. The exact engine's lasso and trap path already list such a cell
    /// (`StallLasso`, keyed by the same name).
    #[test]
    fn x1459_every_path_producer_lists_a_register_with_no_name() {
        use crate::adapter::btor2::native_bmc::{BmcOutcome, BmcTrace, bmc_bad_reachable_witness};
        use crate::adapter::btor2::witness::{Btor2Witness, trace_from_witness};
        let src = format!("{MODEL}40 const 9 0101\n41 eq 1 12 40\n42 bad 41\n");
        let file = parser::parse(&src).expect("parses");
        let mut paths: Vec<(&str, BmcTrace)> = Vec::new();
        let (outcome, trace) = bmc_bad_reachable_witness(&file, 3).expect("native BMC runs");
        assert_eq!(outcome, BmcOutcome::Violated { depth: 0 });
        paths.push(("native BMC", trace.expect("a path")));
        // A bit-level member's witness: state #1 (node 11) starts at 5, input #1 is `clr_n`.
        let witness = Btor2Witness {
            bad: 0,
            init: vec![(1, "0101".to_string())],
            frames: vec![vec![(0, "0".to_string()), (1, "1".to_string())]],
            states: Vec::new(),
        };
        paths.push((
            "witness replay",
            trace_from_witness(&file, &witness).expect("the witness replays"),
        ));
        #[cfg(feature = "boolector")]
        {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let (outcome, trace) =
                crate::adapter::btor2::native_boolector::bmc_bad_reachable_boolector(
                    &file, 3, deadline, &cancel,
                )
                .expect("Boolector runs");
            assert_eq!(outcome, BmcOutcome::Violated { depth: 0 });
            paths.push(("Boolector", trace.expect("a path")));
        }
        for (producer, path) in paths {
            let start = super::super::cex_value::u64_frames(&path.states[..1]).remove(0);
            for cell in [("armed", 0), ("state_11", 5), ("state_31", 3)] {
                assert!(
                    start.contains(&(cell.0.to_string(), cell.1)),
                    "{producer}: {cell:?} in {start:?}"
                );
            }
            let found = signals_along(&file, &read(), &path.states, &path.inputs);
            assert!(found.gaps.is_empty(), "{producer}: {:?}", found.gaps);
            let at0 = shown(&found).remove(0);
            for signal in [("b", 5), ("sum", 8), ("armed_n", 1)] {
                assert!(
                    at0.contains(&(signal.0.to_string(), signal.1)),
                    "{producer}: {signal:?} in {at0:?}"
                );
            }
        }
    }
}

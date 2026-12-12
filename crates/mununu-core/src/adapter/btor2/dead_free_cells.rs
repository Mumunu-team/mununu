//! mununu#1315 — the free cells of a lift that nothing can observe.
//!
//! The lift reads every `x` constant of the design as a free value, a fresh one at every step
//! (`yosys::READ_X_AS_FREE`), and names the cell `mununu_x_<n>` so the report can count it. Some
//! of those cells are dead by construction: yosys-slang materialises the value-at-that-point of a
//! variable assigned inside a `case` arm as `ite(arm_cond, value, x)` feeding the select of a
//! nested `if` inside the same arm, so the `x` is picked only outside the arm and consumed only
//! inside it; a second range check on an array read whose `x` branch no index reaches is another.
//! No yosys pass reasons over a mux's select cone, so those cells survive the lift, widen every
//! cone and make every report say the design assigns `x`.
//!
//! This pass asks the question the netlist passes cannot: **can anything the model keeps take a
//! different value for two values of this cell, with every state and input free and equal?** The
//! kept functions are every next-state value, `bad`, `constraint`, `fair`, `output`, `init` value
//! and every NAMED node — a symbol on an operator or an output — because everything a later stage
//! binds, it binds by BTOR2 symbol: a property atom, the inputs-in-the-state sample, a 3-valued
//! predicate, a cut or black-box interface, a sidecar predicate, the trace and the slice. The
//! question is one combinational QF_BV miter per cell over the design's one encoding: the cell
//! substituted by a fresh constant in the kept expressions its fan-out reaches, the two copies
//! asserted different. `unsat` means the cell is dead for every state, reachable or not, and the
//! pass replaces it by a constant; `sat`, a stop on the deterministic resource limit, or a cell
//! past the cap leaves it exactly as today. A cell whose fan-out reaches no kept node is dead with
//! no query; a cell that is itself an output, or that drives a named net, is observable with none.
//!
//! engine: z3 in-process (the crate the core links), QF_BV — QF_AUFBV when the design has a
//! memory, as the native BMC chooses — one miter per cell by substitution in
//! [`crate::adapter::sidecar::predicate_image::btor2_encode`]'s view of the design, under
//! [`RLIMIT_ENV`] resource units (never a wall clock: a clock would make the model
//! host-dependent); role: decider of deadness only, no verdict path.
//!
//! SOUNDNESS: exact. A removal needs a proof over ALL states, so no direction is taken and no
//! written `x` some state can observe is touched; a kept cell is the model as before. The pass
//! only ever touches cells the lift's own script made ([`is_x_constant_name`]): a user's BTOR2
//! given to the `btor2` verbs never reaches it, and a user's own nextless state is never a
//! candidate.

#![deny(clippy::unwrap_used)] // docs/policies/failure-paths.md Rule 2: abstain, never panic

use std::collections::{HashMap, HashSet};

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Operand};
use crate::adapter::lift_decisions::is_x_constant_name;

/// The deterministic z3 resource limit per cell, in z3 resource units; `0` = unbounded.
pub const RLIMIT_ENV: &str = "MUNUNU_DEAD_CELL_RLIMIT";
/// How many cells the pass may ask the solver about; the rest stay free and are counted as
/// stopped. `0` turns the solver half off (the cells with no kept reader are still removed).
pub const CAP_ENV: &str = "MUNUNU_DEAD_CELL_CAP";
/// Default resource limit per cell. Measured on z3 4.15 (2026-12-11): every other OpenTitan
/// csrng / edn cell settles under 5 000 000 units, but csrng's widest cell (a 418-bit FIFO read)
/// is stopped at 5 000 000 and at 20 000 000 and settles under 50 000 000; the first draft's
/// 5 000 000 left that cell undecided, which is how this number was found. The limit is a stop
/// against a cone the measured designs never met, not a tuning knob.
pub const DEFAULT_RLIMIT: u32 = 50_000_000;
/// Default cap on cells queried per lift. OpenTitan csrng has 45 candidates, edn 6.
pub const DEFAULT_CAP: usize = 1024;

/// What the pass did to one lift's free cells. `checked` counts every candidate the pass looked
/// at (a query or not); `removed + kept + stopped == checked`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeadFreeCells {
    /// Candidates examined: the lift's `mununu_x_*` cells with no `next` and no `init`.
    pub checked: usize,
    /// Cells no kept node can observe, replaced by a constant.
    pub removed: usize,
    /// Their widths, summed.
    pub removed_bits: u64,
    /// Cells some kept node observes for some state (`sat`, or an observer with no query).
    pub kept: usize,
    /// Cells left free undecided: `stopped_by_limit + stopped_by_cap + not_encodable`.
    pub stopped: usize,
    /// Undecided because z3 ran out of the resource limit on the cell's query.
    pub stopped_by_limit: usize,
    /// Undecided because the cell came after the cap: no query ran.
    pub stopped_by_cap: usize,
    /// Undecided because this check cannot encode the question — the encoder refused the design
    /// (`abstained` says why), did not declare the cell, or has no term for a kept node in its
    /// fan-out (an array-valued `next`). A limit of the check, nothing to set.
    pub not_encodable: usize,
    /// Why no query ran, when the solver half abstained as a whole (the encoder refused the
    /// design); every queued cell is then `stopped`.
    pub abstained: Option<String>,
    /// The resource limit the queries ran under (`None` = unbounded) and the cap, for the note.
    pub rlimit: Option<u32>,
    pub cap: usize,
}

/// The pass over one lifted model: the model with every unobservable cell replaced by a
/// constant, and the tally. `None` when the model has no candidate (nothing changed) or does not
/// parse (left as it is; the lift's own checks report that).
pub(crate) fn remove_unobservable(btor2: &str) -> (String, Option<DeadFreeCells>) {
    let Ok(file) = crate::adapter::btor2::parser::parse(btor2) else {
        return (btor2.to_string(), None);
    };
    let candidates = candidates(&file);
    if candidates.is_empty() {
        return (btor2.to_string(), None);
    }
    let (rlimit, cap) = limits();
    let kept_nids = kept_nodes(&file);
    let readers = op_readers(&file);
    let mut tally = DeadFreeCells {
        checked: candidates.len(),
        rlimit,
        cap,
        ..DeadFreeCells::default()
    };
    let mut removed: Vec<(Nid, Nid, String, u64)> = Vec::new();
    let mut queue: Vec<(Nid, Nid, String, u64, Vec<Nid>)> = Vec::new();
    for (nid, sort, name, width) in candidates {
        if kept_nids.contains(&nid) {
            // The cell itself is an output or carries a name: observable, no question to ask.
            tally.kept += 1;
            continue;
        }
        let mut observers: Vec<Nid> = fan_out(&readers, nid)
            .into_iter()
            .filter(|n| kept_nids.contains(n))
            .collect();
        observers.sort_unstable();
        if observers.is_empty() {
            removed.push((nid, sort, name, width));
        } else {
            queue.push((nid, sort, name, width, observers));
        }
    }
    if !queue.is_empty() {
        let (dead, verdicts) = query(&file, &queue, rlimit, cap);
        match dead {
            Ok(()) => {}
            Err(why) => tally.abstained = Some(why),
        }
        for ((nid, sort, name, width, _), verdict) in queue.into_iter().zip(verdicts) {
            match verdict {
                Verdict::Dead => removed.push((nid, sort, name, width)),
                Verdict::Observable => tally.kept += 1,
                Verdict::StoppedByLimit => {
                    tally.stopped += 1;
                    tally.stopped_by_limit += 1;
                }
                Verdict::StoppedByCap => {
                    tally.stopped += 1;
                    tally.stopped_by_cap += 1;
                }
                Verdict::NotEncodable => {
                    tally.stopped += 1;
                    tally.not_encodable += 1;
                }
            }
        }
    }
    if removed.is_empty() {
        return (btor2.to_string(), Some(tally));
    }
    tally.removed = removed.len();
    tally.removed_bits = removed.iter().map(|(_, _, _, w)| *w).sum();
    (rewrite(btor2, &removed), Some(tally))
}

/// The lift's free cells: a `state` named by the lift's script with no `next` and no `init`,
/// as `(nid, sort, name, width)`.
fn candidates(file: &Btor2File) -> Vec<(Nid, Nid, String, u64)> {
    let driven: HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, .. } | Node::Init { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    file.lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::State {
                sort,
                symbol: Some(name),
            } if is_x_constant_name(name) && !driven.contains(&l.nid) => {
                let width = crate::adapter::btor2::parser::bv_width(file, *sort)?;
                Some((l.nid, *sort, name.clone(), u64::from(width)))
            }
            _ => None,
        })
        .collect()
}

/// Every node a later stage can read: the value of a `next` or `init`, the signal of a `bad`,
/// `constraint`, `fair`, `output` or `justice`, and every named operator (a net a stage binds by
/// its symbol). A named register is its own `next`'s business; a free cell's own name is the
/// lift's, not a binder's.
fn kept_nodes(file: &Btor2File) -> HashSet<Nid> {
    let mut kept = HashSet::new();
    for l in &file.lines {
        match &l.node {
            Node::Next { value, .. } | Node::Init { value, .. } => {
                kept.insert(value.nid());
            }
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => {
                kept.insert(signal.nid());
            }
            Node::Justice { signals } => kept.extend(signals.iter().map(Operand::nid)),
            Node::Op {
                symbol: Some(name), ..
            } if !is_x_constant_name(name) => {
                kept.insert(l.nid);
            }
            _ => {}
        }
    }
    kept
}

/// Who reads a node as an operand of an operator. A `next` is not a reader here: a register's
/// current value is never a function of a free cell; its next value is, and that node is kept.
fn op_readers(file: &Btor2File) -> HashMap<Nid, Vec<Nid>> {
    let mut readers: HashMap<Nid, Vec<Nid>> = HashMap::new();
    for l in &file.lines {
        if let Node::Op { args, .. } = &l.node {
            for a in args {
                readers.entry(a.nid()).or_default().push(l.nid);
            }
        }
    }
    readers
}

/// Every operator whose value is a function of `cell`, through operators only.
fn fan_out(readers: &HashMap<Nid, Vec<Nid>>, cell: Nid) -> HashSet<Nid> {
    let mut seen = HashSet::new();
    let mut stack = vec![cell];
    while let Some(n) = stack.pop() {
        for r in readers.get(&n).map(Vec::as_slice).unwrap_or_default() {
            if seen.insert(*r) {
                stack.push(*r);
            }
        }
    }
    seen
}

/// The two limits, from the environment or the defaults.
fn limits() -> (Option<u32>, usize) {
    let rlimit = match crate::adapter::env_var::read(RLIMIT_ENV)
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        Some(0) => None,
        Some(units) => Some(units),
        None => Some(DEFAULT_RLIMIT),
    };
    let cap = crate::adapter::env_var::read(CAP_ENV)
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_CAP);
    (rlimit, cap)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Dead,
    Observable,
    /// z3 ran out of the resource limit.
    StoppedByLimit,
    /// Past the cap: no query ran.
    StoppedByCap,
    /// The encoder has no term for the question.
    NotEncodable,
}

/// One miter per queued cell, in one z3 scope over one encoding of the design. The verdicts
/// align with `queue`; cells past `cap` are `StoppedByCap`. `Err(why)` when the encoder refused
/// the design: every verdict is then `NotEncodable`.
fn query(
    file: &Btor2File,
    queue: &[(Nid, Nid, String, u64, Vec<Nid>)],
    rlimit: Option<u32>,
    cap: usize,
) -> (Result<(), String>, Vec<Verdict>) {
    use crate::adapter::sidecar::predicate_image::btor2_encode::encode_design_with_theory;
    use crate::adapter::sidecar::predicate_image::theory::Theory;
    use z3::ast::{Ast, BV, Bool};

    let has_memory = file.lines.iter().any(|l| match &l.node {
        Node::State { sort, .. } => {
            crate::adapter::btor2::parser::array_widths(file, *sort).is_some()
        }
        _ => false,
    });
    let theory = if has_memory {
        Theory::BvUfArray
    } else {
        Theory::BvOnly
    };
    let cfg = z3::Config::new();
    z3::with_z3_config(&cfg, || {
        let view = match encode_design_with_theory(file, theory) {
            Ok(v) => v,
            Err(e) => {
                return (
                    Err(format!(
                        "the design's BTOR2 is outside what the encoder takes: {e}"
                    )),
                    vec![Verdict::NotEncodable; queue.len()],
                );
            }
        };
        let mut params = z3::Params::new();
        if let Some(units) = rlimit {
            params.set_u32("rlimit", units);
        }
        let mut verdicts = Vec::with_capacity(queue.len());
        for (i, (cell, _, _, width, observers)) in queue.iter().enumerate() {
            if i >= cap {
                verdicts.push(Verdict::StoppedByCap);
                continue;
            }
            let Some(xa) = view.curr_signal(*cell).cloned() else {
                // The encoder did not declare the cell: not a question the pass can settle.
                verdicts.push(Verdict::NotEncodable);
                continue;
            };
            let w = u32::try_from(*width).unwrap_or(u32::MAX);
            let xb = BV::fresh_const("mununu_dead_cell", w);
            let subs: [(&BV, &BV); 1] = [(&xa, &xb)];
            let diffs: Vec<Bool> = observers
                .iter()
                .filter_map(|f| view.curr_signal(*f))
                .map(|fa| fa.eq(fa.substitute(&subs)).not())
                .collect();
            if diffs.len() != observers.len() {
                // A kept node the encoder has no term for: the walk says it depends on the cell,
                // the encoding cannot ask; the cell stays.
                verdicts.push(Verdict::NotEncodable);
                continue;
            }
            let solver = z3::Solver::new();
            if rlimit.is_some() {
                solver.set_params(&params);
            }
            solver.assert(xa.eq(&xb).not());
            solver.assert(Bool::or(&diffs.iter().collect::<Vec<_>>()));
            verdicts.push(match solver.check() {
                z3::SatResult::Unsat => Verdict::Dead,
                z3::SatResult::Sat => Verdict::Observable,
                z3::SatResult::Unknown => Verdict::StoppedByLimit,
            });
        }
        (Ok(()), verdicts)
    })
}

/// The model with each removed cell's `state` line replaced by a `zero` of the same sort at the
/// same id, preceded by a comment line naming the cell (a `;` line of its own, the form yosys
/// opens every lift with, so every reader of the lift — the parser, btormc, pono, rIC3's
/// converter, the Verilator replay — already takes it); every other line verbatim.
fn rewrite(btor2: &str, removed: &[(Nid, Nid, String, u64)]) -> String {
    let by_nid: HashMap<Nid, (&Nid, &String)> = removed
        .iter()
        .map(|(n, s, name, _)| (*n, (s, name)))
        .collect();
    let mut out = String::with_capacity(btor2.len());
    for line in btor2.lines() {
        let nid = line
            .split_whitespace()
            .next()
            .and_then(|t| t.parse::<Nid>().ok());
        match nid.and_then(|n| by_nid.get(&n)) {
            Some((sort, name)) => {
                out.push_str(&format!(
                    "; {name}: an `x` constant of the design no named net, register, output or \
                     constraint can observe, for any of its values, in any state (mununu#1315)\n\
                     {} zero {sort}\n",
                    nid.unwrap_or_default()
                ));
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// The `x-not-observable` note (Info): what the pass removed, and what stayed undecided with the
/// one thing the user can set. `None` when nothing was removed and nothing stopped.
pub(crate) fn note(
    d: &DeadFreeCells,
) -> Option<crate::adapter::slang::verify_auto::VerificationNote> {
    use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
    if d.removed == 0 && d.stopped == 0 {
        return None;
    }
    let mut summary = String::new();
    if d.removed > 0 {
        summary.push_str(&format!(
            "{} `x` constant(s) of the design ({} bit(s)) cannot be observed and are left out \
             of the free values.",
            d.removed, d.removed_bits
        ));
    }
    if d.stopped > 0 {
        if !summary.is_empty() {
            summary.push(' ');
        }
        summary.push_str(&format!(
            "{} more could not be settled and stay free (read as any value).",
            d.stopped
        ));
    }
    let mut detail = String::new();
    if d.removed > 0 {
        detail.push_str(
            "No named net, register, output or constraint takes a different value for any value \
             of them, in any state, reachable or not — one satisfiability check per constant \
             proved it — so no verdict, trace or slice can depend on them. The design still \
             assigns `x` there; the model simply has nothing that reads it. ",
        );
    }
    if d.stopped_by_cap > 0 {
        detail.push_str(&format!(
            "{} stopped on `{CAP_ENV}` (constants the check may query, now {}): raise it to \
             query them; a constant left free is read as it was before this check existed. ",
            d.stopped_by_cap, d.cap
        ));
    }
    if d.stopped_by_limit > 0 {
        match d.rlimit {
            Some(units) => detail.push_str(&format!(
                "{} stopped on `{RLIMIT_ENV}` (z3 resource units per constant, now {units}; `0` \
                 = no limit): raise it to settle them; a constant left free is read as it was \
                 before this check existed. ",
                d.stopped_by_limit
            )),
            None => detail.push_str(&format!(
                "{} could not be settled by z3 with no resource limit: there is nothing more to \
                 set; they stay free, which is the reading every `x` constant had before this \
                 check existed. ",
                d.stopped_by_limit
            )),
        }
    }
    if d.not_encodable > 0 {
        match &d.abstained {
            Some(why) => detail.push_str(&format!(
                "The check could not run on this model ({why}); those {} constants stay free, as \
                 every `x` constant did before this check existed. A limit of this check, nothing \
                 to set. ",
                d.not_encodable
            )),
            None => detail.push_str(&format!(
                "{} are read by a node this check cannot encode (an array-valued value): they \
                 stay free, as every `x` constant did before this check existed. A limit of this \
                 check, nothing to set. ",
                d.not_encodable
            )),
        }
    }
    detail.push_str(&format!(
        "Checked {}, removed {}, kept {}, undecided {}.",
        d.checked, d.removed, d.kept, d.stopped
    ));
    Some(VerificationNote {
        kind: X_NOT_OBSERVABLE.to_string(),
        level: NoteLevel::Info,
        summary,
        detail,
        items: Vec::new(),
        property: None,
    })
}

/// The note's kind.
pub const X_NOT_OBSERVABLE: &str = "x-not-observable";

#[cfg(test)]
mod tests {
    use super::*;

    fn tally(btor2: &str) -> (String, DeadFreeCells) {
        let (out, d) = remove_unobservable(btor2);
        (out, d.expect("the model has candidates"))
    }

    fn counts(d: &DeadFreeCells) -> (usize, usize, usize, usize) {
        (d.checked, d.removed, d.kept, d.stopped)
    }

    /// A written `x` an output reads: observable, kept, and the line stays a `state`.
    #[test]
    fn x1315_a_free_cell_an_output_reads_is_kept() {
        let m = "1 sort bitvec 4\n2 state 1 mununu_x_0\n3 input 1 a\n4 and 1 2 3\n5 output 4 y\n";
        let (out, d) = tally(m);
        assert_eq!(counts(&d), (1, 0, 1, 0), "{d:?}");
        assert_eq!(out, m);
    }

    /// A free cell under a select no state can turn its way (the select is a tautology): dead
    /// for every state, replaced by a constant at the same id; the model still parses.
    #[test]
    fn x1315_a_free_cell_behind_a_tautological_select_is_removed() {
        let m = "1 sort bitvec 4\n2 state 1 mununu_x_0\n3 input 1 a\n4 sort bitvec 1\n\
                 5 input 4 s\n6 not 4 5\n7 or 4 5 6\n8 ite 1 7 3 2\n9 output 8 y\n";
        let (out, d) = tally(m);
        assert_eq!(counts(&d), (1, 1, 0, 0), "{d:?}");
        assert_eq!(d.removed_bits, 4);
        // The comment names the cell on a line of its own; the node line is a plain `zero`.
        assert!(
            out.lines()
                .nth(1)
                .is_some_and(|l| l.starts_with("; mununu_x_0: "))
                && out.lines().nth(2) == Some("2 zero 1"),
            "{out}"
        );
        assert!(!out.contains("state 1 mununu_x_0"));
        let file = crate::adapter::btor2::parser::parse(&out).expect("the rewritten model parses");
        assert_eq!(file.lines.len(), 9);
        // Every other line is verbatim (the comment line is the one insertion).
        let kept: Vec<&str> = out.lines().filter(|l| !l.starts_with(';')).collect();
        for (a, b) in m.lines().zip(kept) {
            if !a.starts_with("2 ") {
                assert_eq!(a, b);
            }
        }
    }

    /// A free cell read by logic nothing kept reads: dead with no query.
    #[test]
    fn x1315_a_free_cell_with_no_kept_reader_is_removed_without_a_query() {
        let _cap = crate::adapter::env_var::override_for_test(CAP_ENV, "0");
        let m = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 input 1 a\n4 and 1 2 3\n5 output 3 y\n";
        let (out, d) = tally(m);
        assert_eq!(counts(&d), (1, 1, 0, 0), "{d:?}");
        assert!(out.starts_with("1 sort bitvec 1\n; mununu_x_0: "), "{out}");
        assert!(out.contains("\n2 zero 1\n"), "{out}");
    }

    /// The same cell with a NAME on the net it drives is observable: a property may bind that
    /// name. Kept, and kept without a query (the named net is the cell's own value).
    #[test]
    fn x1315_a_free_cell_driving_a_named_net_is_kept() {
        let _cap = crate::adapter::env_var::override_for_test(CAP_ENV, "0");
        let m = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 uext 1 2 0 u_fifo.unused_assert_connected\n\
                 4 input 1 a\n5 output 4 y\n";
        let (out, d) = tally(m);
        // The named `uext` is a kept node in the fan-out, so the cell is queued; with the cap
        // at 0 it is undecided, not removed — and with the solver on, `sat`.
        assert_eq!(counts(&d), (1, 0, 0, 1), "{d:?}");
        assert_eq!(out, m);
        drop(_cap);
        let (out, d) = tally(m);
        assert_eq!(counts(&d), (1, 0, 1, 0), "{d:?}");
        assert_eq!(out, m);
    }

    /// A cell that IS an output is observable with no query.
    #[test]
    fn x1315_a_free_cell_that_is_an_output_is_kept_without_a_query() {
        let _cap = crate::adapter::env_var::override_for_test(CAP_ENV, "0");
        let m = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 output 2 y\n";
        let (_, d) = tally(m);
        assert_eq!(counts(&d), (1, 0, 1, 0), "{d:?}");
    }

    /// Only the lift's own cells are candidates: a user's nextless state, a state with a
    /// `next` or an `init` under the lift's prefix, and a name that is not the prefix plus a
    /// number are never touched, and a model with none of the lift's cells reports nothing.
    #[test]
    fn x1315_only_the_lifts_own_nextless_cells_are_candidates() {
        let user = "1 sort bitvec 1\n2 state 1 q\n3 state 1 cut\n4 state 1 mununu_x_ray\n\
                    5 input 1 a\n6 output 5 y\n";
        let (out, d) = remove_unobservable(user);
        assert_eq!(out, user);
        assert!(d.is_none(), "{d:?}");
        let driven = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 input 1 a\n4 next 1 2 3\n\
                      5 state 1 mununu_x_1\n6 zero 1\n7 init 1 5 6\n8 output 3 y\n";
        let (out, d) = remove_unobservable(driven);
        assert_eq!(out, driven);
        assert!(d.is_none(), "{d:?}");
        let (out, d) = remove_unobservable("not btor2 at all");
        assert_eq!(out, "not btor2 at all");
        assert!(d.is_none());
    }

    /// A cell whose fan-out reaches a `next` value, a `constraint` or a `bad` is queued, and a
    /// live one is kept through each of them.
    #[test]
    fn x1315_every_kept_node_kind_keeps_a_live_cell() {
        for (label, tail) in [
            ("next", "5 state 1 r\n6 next 1 5 4\n"),
            ("bad", "5 bad 4\n"),
            ("constraint", "5 constraint 4\n"),
            ("fair", "5 fair 4\n"),
            ("init", "5 state 1 r\n6 init 1 5 4\n"),
            ("named op", "5 uext 1 4 0 named_net\n"),
            ("justice", "5 justice 1 4\n"),
        ] {
            let m =
                format!("1 sort bitvec 1\n2 state 1 mununu_x_0\n3 input 1 a\n4 and 1 2 3\n{tail}");
            let (out, d) = tally(&m);
            assert_eq!(counts(&d), (1, 0, 1, 0), "{label}: {d:?}");
            assert_eq!(out, m, "{label}");
        }
    }

    /// The cap: cells past it are undecided, not removed, and the note names the cap — the
    /// variable that stopped them — and not the resource limit, which did not.
    #[test]
    fn x1315_a_cell_past_the_cap_stays_free_and_the_note_says_what_to_set() {
        let _cap = crate::adapter::env_var::override_for_test(CAP_ENV, "1");
        let m = "1 sort bitvec 4\n2 state 1 mununu_x_0\n3 state 1 mununu_x_1\n4 input 1 a\n\
                 5 sort bitvec 1\n6 input 5 s\n7 not 5 6\n8 or 5 6 7\n9 ite 1 8 4 2\n\
                 10 ite 1 8 4 3\n11 add 1 9 10\n12 output 11 y\n";
        let (_, d) = tally(m);
        assert_eq!(counts(&d), (2, 1, 0, 1), "{d:?}");
        assert_eq!(
            (d.stopped_by_cap, d.stopped_by_limit, d.not_encodable),
            (1, 0, 0)
        );
        let n = note(&d).expect("a note");
        assert_eq!(n.kind, X_NOT_OBSERVABLE);
        assert!(n.summary.contains("1 `x` constant(s)") && n.summary.contains("1 more"));
        assert!(
            n.detail.contains(CAP_ENV) && !n.detail.contains(RLIMIT_ENV),
            "{}",
            n.detail
        );
        assert!(n.detail.contains("now 1)"), "{}", n.detail);
        // The other cause, alone: a stop on the resource limit names the limit, not the cap.
        let limited = DeadFreeCells {
            checked: 1,
            stopped: 1,
            stopped_by_limit: 1,
            rlimit: Some(7),
            cap: DEFAULT_CAP,
            ..DeadFreeCells::default()
        };
        let n = note(&limited).expect("a note");
        assert!(
            n.detail.contains(RLIMIT_ENV)
                && n.detail.contains("now 7")
                && !n.detail.contains(CAP_ENV),
            "{}",
            n.detail
        );
    }

    /// With no limit and the cap above the count, an undecided cell says there is nothing to
    /// set; a tally with nothing removed and nothing stopped has no note.
    #[test]
    fn x1315_the_note_at_the_limits_says_there_is_nothing_more_to_set() {
        let d = DeadFreeCells {
            checked: 3,
            kept: 2,
            stopped: 1,
            stopped_by_limit: 1,
            rlimit: None,
            cap: 1024,
            ..DeadFreeCells::default()
        };
        let n = note(&d).expect("a note");
        assert!(n.detail.contains("nothing more to set"), "{}", n.detail);
        assert!(!n.detail.contains(RLIMIT_ENV) && !n.detail.contains(CAP_ENV));
        let quiet = DeadFreeCells {
            checked: 2,
            kept: 2,
            ..DeadFreeCells::default()
        };
        assert!(note(&quiet).is_none());
        let abstained = DeadFreeCells {
            checked: 1,
            stopped: 1,
            not_encodable: 1,
            abstained: Some("an operator the encoder does not take".into()),
            ..DeadFreeCells::default()
        };
        let n = note(&abstained).expect("a note");
        assert!(
            n.detail.contains("nothing to set") && n.detail.contains("encoder"),
            "{}",
            n.detail
        );
        // A kept node the encoder has no term for, with the design otherwise encoded: the same
        // "limit of the check", no variable named.
        let unencodable = DeadFreeCells {
            checked: 1,
            stopped: 1,
            not_encodable: 1,
            rlimit: Some(DEFAULT_RLIMIT),
            cap: DEFAULT_CAP,
            ..DeadFreeCells::default()
        };
        let n = note(&unencodable).expect("a note");
        assert!(
            n.detail.contains("nothing to set")
                && !n.detail.contains(RLIMIT_ENV)
                && !n.detail.contains(CAP_ENV),
            "{}",
            n.detail
        );
    }

    /// The removed-cells sentence speaks of observation, never of the constant's value.
    #[test]
    fn x1315_the_note_never_names_the_constants_value() {
        let d = DeadFreeCells {
            checked: 2,
            removed: 2,
            removed_bits: 5,
            rlimit: Some(DEFAULT_RLIMIT),
            cap: DEFAULT_CAP,
            ..DeadFreeCells::default()
        };
        let n = note(&d).expect("a note");
        for banned in ["zero", "0", "constant value", "replaced by"] {
            assert!(!n.summary.contains(banned), "{banned}: {}", n.summary);
        }
        assert!(n.summary.contains("cannot be observed"));
        assert!(!n.detail.contains("zero"), "{}", n.detail);
    }

    /// `MUNUNU_DEBUG_DUMP=<dumped model> cargo test -p mununu-core --lib dead_free_cells -- \
    /// --ignored --nocapture`: the pass on a `MUNUNU_SHADOW_BTOR2_DUMP` file, cell by cell —
    /// the in-process falsifier against the hand run (mununu#1315: csrng 32 removed / 13 kept).
    #[test]
    #[ignore = "manual: a hand-run probe on a `MUNUNU_SHADOW_BTOR2_DUMP` file"]
    fn debug_dead_free_cells_on_dump() {
        let Ok(path) = std::env::var("MUNUNU_DEBUG_DUMP") else {
            return;
        };
        let model = std::fs::read_to_string(&path).expect("the dump reads");
        let started = std::time::Instant::now();
        let (out, d) = remove_unobservable(&model);
        eprintln!("{d:?} in {:?}", started.elapsed());
        let before: Vec<&str> = model.lines().filter(|l| l.contains("mununu_x_")).collect();
        let after: std::collections::HashSet<&str> = out
            .lines()
            .filter(|l| l.contains("mununu_x_") && !l.contains(" zero "))
            .collect();
        for l in before {
            let state = after.contains(l);
            eprintln!("{} {}", if state { "kept   " } else { "removed" }, l);
        }
    }

    /// The lift's free cells: the `state` lines named `mununu_x_*`.
    fn free_cells(btor2: &str) -> usize {
        btor2
            .lines()
            .filter(|l| {
                l.split_whitespace().nth(1) == Some("state")
                    && l.split_whitespace().last().is_some_and(is_x_constant_name)
            })
            .count()
    }

    /// mununu#1315 — the unobservable-cell pass on the real lift, one shape per class the hand
    /// run measured: a written `'x` an output reads is kept (observable); a `case` arm's dead
    /// `default` (every encoding covered) is removed; a nested `if` on a block-local variable
    /// inside an arm — csrng's `cmd_err_ack` shape, the gate's 15 cells — is removed; and an
    /// UNDRIVEN NAMED NET that nothing else reads is kept, because a property binds it by name:
    /// its free cell is still a `state`, so a verdict over it is over a free value, never a
    /// constant (the reviewer's case). The pass only ever touches the lift's `mununu_x_*` cells.
    /// yosys + read_slang gated → the tool-required tier (`MUNUNU_REQUIRE_TOOLS=1` in the image).
    #[test]
    fn x1315_the_unobservable_cell_pass_keeps_what_a_name_or_an_output_reads() {
        if !crate::adapter::yosys::yosys_can_read_slang() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let yopts = crate::adapter::yosys::YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        // (what, source, free cells after the lift, (removed, kept) after the pass)
        let shapes: [(&str, &str, usize, (usize, usize)); 4] = [
            (
                "a written x an output reads",
                "module t(input logic clk, input logic a, output logic [3:0] y);\n\
                 always_comb begin if (a) y = 4'd3; else y = 'x; end\nendmodule\n",
                1,
                (0, 1),
            ),
            (
                "a full case with a default no encoding reaches",
                "module t(input logic clk, input logic [1:0] s, output logic [1:0] y);\n\
                 always_comb begin case (s) 2'd0: y = 2'd1; 2'd1: y = 2'd2; 2'd2: y = 2'd3; \
                 2'd3: y = 2'd0; default: y = 2'd0; endcase end\nendmodule\n",
                1,
                (1, 0),
            ),
            (
                "a nested if on a block-local variable inside an arm (csrng's cmd_err_ack)",
                "module t(input logic clk, input logic rst_n, input logic a, input logic b, \
                 output logic pop, output logic [1:0] st_o);\n\
                 typedef enum logic [1:0] {IDLE, RUN, DONE} st_e; st_e st_q, st_d;\n\
                 logic err;\n\
                 always_comb begin\n  st_d = st_q; pop = 1'b0; err = 1'b0;\n\
                   unique case (st_q)\n    IDLE: if (a) st_d = RUN;\n\
                     RUN: begin\n      if (b) err = 1'b1;\n      if (err) begin pop = 1'b1; \
                 st_d = DONE; end\n    end\n    DONE: st_d = IDLE;\n    default: st_d = IDLE;\n\
                   endcase\nend\n\
                 always_ff @(posedge clk or negedge rst_n) if (!rst_n) st_q <= IDLE; \
                 else st_q <= st_d;\n\
                 assign st_o = st_q;\nendmodule\n",
                1,
                (1, 0),
            ),
            (
                "an undriven named net nothing else reads",
                "module t(input logic clk, output logic o);\n\
                 logic unused_assert_connected;\nassign o = 1'b0;\nendmodule\n",
                1,
                (0, 1),
            ),
        ];
        let mut wrong = Vec::new();
        for (what, source, cells, (removed, kept)) in shapes {
            // The lift runs the pass itself (mununu#1328): the cells it made are the states
            // that stayed plus the ones its tally says it removed.
            let lifted =
                crate::adapter::yosys::sv_to_btor2_with_blackboxes(source, &yopts).expect(what);
            let after = lifted.btor2;
            let tally = lifted.dead_free_cells.unwrap_or_default();
            let found = free_cells(&after) + tally.removed;
            if found != cells {
                wrong.push(format!(
                    "{what}: {found} free cell(s) after the lift, {cells} expected\n{after}"
                ));
                continue;
            }
            let btor2 = &after;
            if (tally.removed, tally.kept, tally.stopped) != (removed, kept, 0) {
                wrong.push(format!(
                    "{what}: removed {} kept {} stopped {}, ({removed}, {kept}, 0) expected\n{btor2}",
                    tally.removed, tally.kept, tally.stopped
                ));
            }
            assert_eq!(
                free_cells(&after),
                kept,
                "{what}: the kept cells stay states"
            );
            // Every line the pass did not rewrite is verbatim, and the model parses.
            assert!(
                crate::adapter::btor2::parser::parse(&after).is_ok(),
                "{what}: the rewritten model parses\n{after}"
            );
            // One comment line of its own per removed cell, naming it; a `zero` of its sort
            // in the cell's place (the nid stays).
            assert_eq!(
                after
                    .lines()
                    .filter(|l| l.starts_with("; mununu_x_"))
                    .count(),
                removed,
                "{what}"
            );
            assert!(
                after
                    .lines()
                    .filter(|l| l.split_whitespace().nth(1) == Some("zero"))
                    .count()
                    >= removed,
                "{what}: a `zero` per removed cell"
            );
            if what.starts_with("an undriven named net") {
                // The reviewer's case: the net keeps its name on a free value, and the pass
                // changed nothing — a property on `unused_assert_connected` reads a free cell.
                assert_eq!(tally.removed, 0, "{what}: nothing to rewrite");
                let named = after.lines().any(|l| {
                    l.contains("unused_assert_connected")
                        && l.split_whitespace().nth(1) == Some("uext")
                });
                assert!(
                    named,
                    "{what}: the net is a named node of the model\n{after}"
                );
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n---\n"));
    }
}

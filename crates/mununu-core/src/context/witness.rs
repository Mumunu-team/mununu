//! The witness of a violated invariant: one reachable state where the property fails, with a
//! shortest path to it (mununu#1414).
//!
//! > Source of truth: [`violation_witness`] — surface: (CLI+API), `context eval` and
//! > `POST /api/v1/context/eval` (`results[].witness`).
//!
//! `context eval` used to answer a violated "from every reachable state the target stays
//! reachable" with a count of satisfying states and nothing else: the user found the trap state
//! by evaluating two more formulas and subtracting. The verdict is unchanged here; this module
//! only explains it.
//!
//! **Which formulas get a witness.** Exactly the invariant shape
//!
//! ```text
//! nu Y. (psi_1 && … && psi_n && [] Y)
//! ```
//!
//! where the box is unguarded (every transition, `ctrl = all`, no label or variable filter) and
//! no `psi_i` mentions `Y`. For that shape a state violates the formula **iff** it reaches a
//! state where some `psi_i` is false, so "a shortest path from a violating initial state to the
//! nearest state where a `psi_i` fails" is a complete explanation, and it is checkable: the last
//! state of the path falsifies `psi_i` when `psi_i` is evaluated on its own.
//!
//! When the failing `psi_i` is itself `mu X. (target || <> X)` (unguarded diamond, `target`
//! free of `X`) the witness is of kind `target-unreachable`: from that state no path reaches the
//! target. Any other `psi_i` gives kind `invariant-violated`.
//!
//! **Every other shape gets no witness** (a guarded box, a controllable box, a least fixpoint
//! at the root, a response property, an `ltl` body whose translation is not this shape): the
//! field is absent and the verdict reads as before. A witness that does not witness is worse
//! than none.
//!
//! engine: the explicit μ-calculus fixpoint evaluator over the realised CLTS (bitset state
//! sets) evaluates each `psi_i`; the path is a breadth-first search over the transition graph.
//! role: explanation of a verdict the decider already returned.

use std::collections::{HashMap, VecDeque};

use serde::Serialize;

use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, StateId};
use crate::mu_calculus::{
    Control, EvaluationOptions, Formula, FormulaVarId, Guard, ModalKind, Node, NodeId,
    evaluate_with_options,
};
use crate::mu_calculus::{Environment, EvalResult};
use crate::trace::Trace;

use super::sanity::{labels_of, name};

type S = DefaultStateIdx;
type L = DefaultLabelIdx;

/// What the witness state shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum WitnessKind {
    /// From the witness state no path reaches the target of the formula's `mu X. (target || <> X)`.
    TargetUnreachable,
    /// The witness state falsifies a conjunct of the invariant that is not a reachability.
    InvariantViolated,
}

/// One reachable state where a violated invariant fails, and how to get there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct ViolationWitness {
    pub kind: WitnessKind,
    /// The state where the invariant's conjunct is false, by the name the model gives it.
    pub state: String,
    /// The state has no outgoing transition.
    pub deadlock: bool,
    /// A shortest path from a violating initial state to `state` (a finite trace; its last step
    /// is `state`).
    pub path: Trace,
    /// How many reachable states falsify the same conjunct (the witness is the nearest one).
    pub reachable_states_like_it: usize,
    /// One sentence a person can read.
    pub summary: String,
}

/// The conjuncts of `nu Y. (psi_1 && … && [] Y)`, or `None` when the formula is another shape.
struct InvariantShape {
    conjuncts: Vec<NodeId>,
}

fn flatten_and(f: &Formula, id: NodeId, out: &mut Vec<NodeId>) {
    match f.node(id) {
        Node::And(a, b) => {
            flatten_and(f, *a, out);
            flatten_and(f, *b, out);
        }
        _ => out.push(id),
    }
}

fn flatten_or(f: &Formula, id: NodeId, out: &mut Vec<NodeId>) {
    match f.node(id) {
        Node::Or(a, b) => {
            flatten_or(f, *a, out);
            flatten_or(f, *b, out);
        }
        _ => out.push(id),
    }
}

fn mentions(f: &Formula, id: NodeId, var: FormulaVarId) -> bool {
    match f.node(id) {
        Node::True | Node::False | Node::Predicate(_) => false,
        Node::Variable(v) => *v == var,
        Node::Not(a) => mentions(f, *a, var),
        Node::And(a, b) | Node::Or(a, b) => mentions(f, *a, var) || mentions(f, *b, var),
        Node::Modal { target, .. } => mentions(f, *target, var),
        Node::Mu { body, .. } | Node::Nu { body, .. } => mentions(f, *body, var),
    }
}

/// `[] Y` / `<> X` with nothing filtered: every transition, no label, variable or step bound.
fn is_plain_step(f: &Formula, id: NodeId, kind: ModalKind, var: FormulaVarId) -> bool {
    match f.node(id) {
        Node::Modal {
            kind: k,
            guard,
            target,
        } => {
            *k == kind
                && *guard == Guard::default()
                && guard.control == Control::All
                && matches!(f.node(*target), Node::Variable(v) if *v == var)
        }
        _ => false,
    }
}

fn invariant_shape(f: &Formula) -> Option<InvariantShape> {
    let Node::Nu { var, body } = f.node(f.root()) else {
        return None;
    };
    let mut parts = Vec::new();
    flatten_and(f, *body, &mut parts);
    let (steps, conjuncts): (Vec<NodeId>, Vec<NodeId>) = parts
        .into_iter()
        .partition(|id| is_plain_step(f, *id, ModalKind::Box, *var));
    if steps.is_empty() || conjuncts.is_empty() {
        return None;
    }
    if conjuncts.iter().any(|id| mentions(f, *id, *var)) {
        return None;
    }
    Some(InvariantShape { conjuncts })
}

/// `mu X. (t_1 || … || <> X)` with the `t_i` free of `X`.
fn is_plain_reachability(f: &Formula, id: NodeId) -> bool {
    let Node::Mu { var, body } = f.node(id) else {
        return false;
    };
    let mut parts = Vec::new();
    flatten_or(f, *body, &mut parts);
    let (steps, targets): (Vec<NodeId>, Vec<NodeId>) = parts
        .into_iter()
        .partition(|p| is_plain_step(f, *p, ModalKind::Diamond, *var));
    !steps.is_empty() && !targets.is_empty() && !targets.iter().any(|t| mentions(f, *t, *var))
}

fn holds_at(set: &EvalResult, s: StateId<S>) -> bool {
    set.get(s.index()).map(|b| *b).unwrap_or(false)
}

/// The witness of `formula` being violated on `clts`, when the formula is the invariant shape
/// this module covers and `satisfying` (the formula's own satisfying set, as the caller already
/// computed it) leaves an initial state out. `None` for a formula that holds, for another
/// shape, and when a conjunct cannot be evaluated on its own.
///
/// The caller's verdict is never changed: this reads `satisfying`, it does not recompute it.
pub fn violation_witness(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
    options: &EvaluationOptions,
    satisfying: &EvalResult,
) -> Option<ViolationWitness> {
    let mut starts: Vec<StateId<S>> = clts
        .initial_states()
        .iter()
        .copied()
        .filter(|s| !holds_at(satisfying, *s))
        .collect();
    if starts.is_empty() {
        return None;
    }
    starts.sort_by_key(|s| s.index());
    let shape = invariant_shape(formula)?;

    // Each conjunct on its own, over the same arena: a conjunct does not mention the outer
    // variable, so it is a closed formula with the conjunct as its root.
    let mut conjunct_sets: Vec<(NodeId, EvalResult)> = Vec::new();
    for id in &shape.conjuncts {
        let sub = Formula::new(*id, formula.nodes().to_vec(), formula.vars().to_vec());
        // An evaluation error here is not a verdict path (the verdict is already in
        // `satisfying`): without the conjunct's set there is no witness to offer, and the
        // caller's report is what it was before this module existed.
        let set = evaluate_with_options(&sub, clts, env, options).ok()?;
        conjunct_sets.push((*id, set));
    }
    let failing_at = |s: StateId<S>| -> Option<NodeId> {
        conjunct_sets
            .iter()
            .find(|(_, set)| !holds_at(set, s))
            .map(|(id, _)| *id)
    };

    // Breadth-first from the violating initial states: the first state where a conjunct is
    // false is a nearest one.
    let mut seen = vec![false; clts.state_count()];
    let mut parent: HashMap<StateId<S>, (StateId<S>, String)> = HashMap::new();
    let mut queue: VecDeque<StateId<S>> = VecDeque::new();
    for s in &starts {
        seen[s.index()] = true;
        queue.push_back(*s);
    }
    let mut found: Option<(StateId<S>, NodeId)> = None;
    let mut order: Vec<StateId<S>> = Vec::new();
    while let Some(s) = queue.pop_front() {
        order.push(s);
        if found.is_none()
            && let Some(c) = failing_at(s)
        {
            found = Some((s, c));
        }
        for t in clts.outgoing(s) {
            let to = t.target();
            if !seen[to.index()] {
                seen[to.index()] = true;
                parent.insert(to, (s, labels_of(clts, t)));
                queue.push_back(to);
            }
        }
    }
    let (state, conjunct) = found?;
    let like_it = order
        .iter()
        .filter(|s| failing_at(**s) == Some(conjunct))
        .count();

    let mut states = vec![name(clts, state)];
    let mut labels = Vec::new();
    let mut cur = state;
    while let Some((p, l)) = parent.get(&cur) {
        labels.push(l.clone());
        states.push(name(clts, *p));
        cur = *p;
    }
    states.reverse();
    labels.reverse();

    let deadlock = clts.outgoing(state).is_empty();
    let kind = if is_plain_reachability(formula, conjunct) {
        WitnessKind::TargetUnreachable
    } else {
        WitnessKind::InvariantViolated
    };
    let state_name = name(clts, state);
    let summary = match (kind, deadlock) {
        (WitnessKind::TargetUnreachable, true) => format!(
            "`{state_name}` is reachable and has no outgoing transition (a deadlock), so the \
             target of the formula's `mu` cannot be reached from it"
        ),
        (WitnessKind::TargetUnreachable, false) => format!(
            "`{state_name}` is reachable, and no path from it reaches the target of the \
             formula's `mu`"
        ),
        (WitnessKind::InvariantViolated, _) => {
            format!("`{state_name}` is reachable and falsifies a conjunct of the invariant")
        }
    };
    Some(ViolationWitness {
        kind,
        state: state_name,
        deadlock,
        path: Trace::from_states(&states, &labels, None),
        reachable_states_like_it: like_it,
        summary,
    })
}

impl ViolationWitness {
    /// The kind as the JSON spells it.
    pub fn kind_text(&self) -> &'static str {
        match self.kind {
            WitnessKind::TargetUnreachable => "target-unreachable",
            WitnessKind::InvariantViolated => "invariant-violated",
        }
    }

    /// The path as `A -x-> B -y-> C`, for the human output.
    pub fn path_text(&self) -> String {
        let mut out = String::new();
        for (i, step) in self.path.steps.iter().enumerate() {
            if i > 0 {
                let label = self.path.steps[i - 1]
                    .labels
                    .first()
                    .map(String::as_str)
                    .unwrap_or("epsilon");
                out.push_str(&format!(" -{label}-> "));
            }
            out.push_str(step.state_name.as_deref().unwrap_or("state"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn realize(src: &str) -> crate::context_dsl::realize::RealizedContext {
        let doc = crate::context_dsl::parse(src).expect("parses");
        crate::context_dsl::realize::realize(&doc, &[]).expect("realizes")
    }

    /// Two members whose product has one trap that is a deadlock (`Retry|Twice`), one trap that
    /// is a cycle (`Spin`, in the single automaton `Loop`), and the formulas this module must
    /// and must not explain.
    const MODEL: &str = r#"
context w {
    alphabet { label begin; label pay; label timeout; label ack; label spin; label fire; }
    automata {
        automaton Orch {
            controllable { }
            states { state Idle initial; state Retry; state Wait; state Done; }
            transitions {
                transition Idle -> Retry on label begin;
                transition Retry -> Wait on label pay;
                transition Wait -> Retry on label timeout;
                transition Wait -> Done on label ack;
            }
        }
        automaton Pay {
            controllable { }
            states { state Clean initial; state Once; state Twice; }
            transitions {
                transition Clean -> Once on label pay;
                transition Once -> Twice on label pay;
            }
        }
        automaton Loop {
            controllable { label fire; }
            states { state Start initial; state Spin; state Goal; state Bad; }
            transitions {
                transition Start -> Goal on label ack;
                transition Start -> Spin on label begin;
                transition Spin -> Spin on label spin;
                transition Spin -> Bad on label fire;
                transition Bad -> Spin on label spin;
            }
        }
        automaton Fine {
            controllable { }
            states { state A initial; state B; }
            transitions {
                transition A -> B on label begin;
                transition B -> A on label ack;
            }
        }
    }
    composition {
        asynchronous sys { members [Orch, Pay]; }
    }
    mu_formulas {
        formula always_can_finish { over sys; body = nu Y. ((mu X. (Done || <> X)) && [] Y); }
        formula can_finish { over sys; body = mu X. (Done || <> X); }
        formula always_can_goal { over Loop; body = nu Y. ((mu X. (Goal || <> X)) && [] Y); }
        formula can_goal { over Loop; body = mu X. (Goal || <> X); }
        formula never_bad { over Loop; body = nu Y. ((! Bad) && [] Y); }
        formula two_conjuncts { over Loop; body = nu Y. ((! Bad) && (mu X. (Goal || <> X)) && [] Y); }
        formula goal_now { over Loop; body = mu X. (Goal || [] X); }
        formula ctrl_box { over Loop; body = nu Y. ((! Bad) && [ (ctrl = controllable) ] Y); }
        formula label_box { over Loop; body = nu Y. ((! Bad) && [fire] Y); }
        formula fine_can_b { over Fine; body = nu Y. ((mu X. (B || <> X)) && [] Y); }
    }
}
"#;

    fn witness_of(
        r: &crate::context_dsl::realize::RealizedContext,
        formula: &str,
        automaton: &str,
    ) -> (bool, Option<ViolationWitness>) {
        let f = &r.formulas[formula].formula;
        let clts = r.context.clts(automaton).expect("automaton");
        let env = r.environment_for(automaton);
        let opts = EvaluationOptions::default();
        let sat = evaluate_with_options(f, clts, &env, &opts).expect("evaluates");
        let holds = clts.initial_states().iter().all(|s| holds_at(&sat, *s));
        (holds, violation_witness(f, clts, &env, &opts, &sat))
    }

    /// The path is a path of the model: it starts at an initial state, every step is a
    /// transition carrying the step's label, and it ends at the witness state.
    fn assert_real_path(
        r: &crate::context_dsl::realize::RealizedContext,
        automaton: &str,
        w: &ViolationWitness,
    ) {
        let clts = r.context.clts(automaton).expect("automaton");
        let by_name = |n: &str| {
            clts.states()
                .find(|s| clts.state_name(*s) == Some(n))
                .unwrap_or_else(|| panic!("state {n} exists"))
        };
        let steps = &w.path.steps;
        let first = by_name(steps[0].state_name.as_deref().expect("named"));
        assert!(
            clts.initial_states().contains(&first),
            "starts at an initial state"
        );
        for pair in steps.windows(2) {
            let from = by_name(pair[0].state_name.as_deref().expect("named"));
            let to = by_name(pair[1].state_name.as_deref().expect("named"));
            let label = pair[0].labels.first().expect("a step out carries a label");
            assert!(
                clts.outgoing(from)
                    .iter()
                    .any(|t| t.target() == to && &labels_of(clts, t) == label),
                "{:?} -{label}-> {:?} is a transition",
                pair[0].state_name,
                pair[1].state_name
            );
        }
        assert_eq!(
            steps.last().and_then(|s| s.state_name.clone()),
            Some(w.state.clone())
        );
    }

    /// The witness witnesses: the reachability the invariant asks for, evaluated on its own,
    /// is false at the reported state and true at every state of the path before it.
    fn assert_falsifies(
        r: &crate::context_dsl::realize::RealizedContext,
        inner: &str,
        automaton: &str,
        w: &ViolationWitness,
    ) {
        let clts = r.context.clts(automaton).expect("automaton");
        let env = r.environment_for(automaton);
        let sat = evaluate_with_options(
            &r.formulas[inner].formula,
            clts,
            &env,
            &EvaluationOptions::default(),
        )
        .expect("evaluates");
        let holds = |n: &str| {
            let s = clts
                .states()
                .find(|s| clts.state_name(*s) == Some(n))
                .expect("state");
            holds_at(&sat, s)
        };
        assert!(!holds(&w.state), "`{inner}` is false at the witness state");
        let n = w.path.steps.len();
        for step in &w.path.steps[..n - 1] {
            let name = step.state_name.as_deref().expect("named");
            assert!(
                holds(name),
                "`{inner}` still holds at {name}: the witness is a nearest one"
            );
        }
    }

    #[test]
    fn x1414_a_deadlock_of_the_composition_is_the_witness_with_its_shortest_path() {
        let r = realize(MODEL);
        let (holds, w) = witness_of(&r, "always_can_finish", "sys");
        assert!(!holds);
        let w = w.expect("a violated invariant of this shape has a witness");
        assert_eq!(w.kind, WitnessKind::TargetUnreachable);
        assert_eq!(w.state, "Retry|Twice");
        assert!(w.deadlock);
        assert_eq!(
            w.path_text(),
            "Idle|Clean -begin-> Retry|Clean -pay-> Wait|Once -timeout-> Retry|Once -pay-> \
             Wait|Twice -timeout-> Retry|Twice"
        );
        assert_eq!(w.reachable_states_like_it, 1);
        assert_real_path(&r, "sys", &w);
        assert_falsifies(&r, "can_finish", "sys", &w);
    }

    #[test]
    fn x1414_a_trap_that_is_a_cycle_is_a_witness_and_not_a_deadlock() {
        let r = realize(MODEL);
        let (holds, w) = witness_of(&r, "always_can_goal", "Loop");
        assert!(!holds);
        let w = w.expect("witness");
        assert_eq!(w.kind, WitnessKind::TargetUnreachable);
        assert_eq!(w.state, "Spin");
        assert!(!w.deadlock);
        assert_eq!(w.reachable_states_like_it, 2, "Spin and Bad");
        assert_real_path(&r, "Loop", &w);
        assert_falsifies(&r, "can_goal", "Loop", &w);
    }

    #[test]
    fn x1414_a_falsified_state_condition_is_an_invariant_violated_witness() {
        let r = realize(MODEL);
        let (holds, w) = witness_of(&r, "never_bad", "Loop");
        assert!(!holds);
        let w = w.expect("witness");
        assert_eq!(w.kind, WitnessKind::InvariantViolated);
        assert_eq!(w.state, "Bad");
        assert_eq!(w.path_text(), "Start -begin-> Spin -fire-> Bad");
        assert_real_path(&r, "Loop", &w);
    }

    /// With two conjuncts the nearest failing state wins, whichever conjunct it falsifies:
    /// `Spin` (no path to `Goal`) is one step nearer than `Bad`.
    #[test]
    fn x1414_with_several_conjuncts_the_nearest_failing_state_is_reported() {
        let r = realize(MODEL);
        let (_, w) = witness_of(&r, "two_conjuncts", "Loop");
        let w = w.expect("witness");
        assert_eq!(
            (w.kind, w.state.as_str()),
            (WitnessKind::TargetUnreachable, "Spin")
        );
        assert_real_path(&r, "Loop", &w);
    }

    /// Negative controls: a formula that holds has no witness, and a violated formula of
    /// another shape has none either (a least fixpoint at the root, a controllable box, a
    /// label-guarded box). Their verdicts are what the evaluator says, untouched.
    #[test]
    fn x1414_no_witness_when_the_formula_holds_or_is_another_shape() {
        let r = realize(MODEL);
        let (holds, w) = witness_of(&r, "fine_can_b", "Fine");
        assert!(holds);
        assert_eq!(w, None);
        for other in ["goal_now", "ctrl_box", "label_box"] {
            let (_, w) = witness_of(&r, other, "Loop");
            assert_eq!(w, None, "`{other}` is not the invariant shape");
        }
        let (holds, _) = witness_of(&r, "goal_now", "Loop");
        assert!(
            !holds,
            "the fallback case is a violated formula with no witness"
        );
    }
}

//! mununu#1433 — is the controller synthesis hands out a controller for its objective?
//!
//! > Source of truth: [`check_closed_loop`] — surface: (CLI+API), `context synth` and
//! > `POST /api/v1/context/synth` (the report member `diagnostics.controller_check` and the
//! > typed notes `controller-does-not-enforce` / `controller-not-checked`).
//!
//! The winning region answers "does a controller exist". The controller a mode builds from
//! it is a second claim: `projection` keeps every move between winning states, and for an
//! objective with a least fixpoint that set includes moves that never make progress. So the
//! controller is checked after it is built, by the engine that solved the game: the objective
//! is read over every run the controller leaves ([`every_run_reading`]) and evaluated on the
//! controller itself, which is the closed loop (a controller copies the plant's states, or
//! pairs of a plant state and a memory value, and the plant's moves between them).
//!
//! engine: the explicit μ-calculus fixpoint evaluator (bitset state sets), on the controller's
//! own transition system; role: cross-check of the strategy extraction. One more fixpoint
//! evaluation per synthesis, on a system no larger than the controller.

use super::{Context, ContextError};
use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, StateId};
use crate::mu_calculus::{
    Control, Environment, EvaluationOptions, Formula, ModalKind, Node, NodeId, VariableGuard,
    evaluate_with_options_and_automaton,
};
use bitvec::prelude::{BitVec, Lsb0};
use std::collections::{BTreeSet, HashSet};

/// What the closed-loop check of a controller found (mununu#1433).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerCheck {
    /// Every run the controller leaves satisfies the objective.
    Enforces,
    /// Some run the controller leaves violates the objective.
    Violates,
    /// The check does not read this objective or this controller; the reason, in the user's
    /// words.
    NotChecked(String),
}

impl ControllerCheck {
    /// The value of `diagnostics.controller_check` in a report.
    pub fn name(&self) -> &'static str {
        match self {
            ControllerCheck::Enforces => "enforces",
            ControllerCheck::Violates => "violates",
            ControllerCheck::NotChecked(_) => "not-checked",
        }
    }
}

/// The atom the check binds the idling controller states to. It is not an identifier of the
/// formula syntax, so no atom of a model can spell it.
const IDLE_ATOM: &str = "#controller-idles";

/// The objective read over every run a controller leaves: each controllable box
/// `[(ctrl = controllable)] φ` ("every environment move leads into φ and the controller has a
/// move into φ") becomes the plain box `[] φ` ("every move that is left leads into φ").
///
/// With `idle_atom` (the `may_disable_all` reading): a state in which the controller withholds
/// every controllable move also takes the idle step, which stays in the state, so there the
/// unrestricted box additionally asks that the state itself is in φ. That is the idle step of
/// [`EvaluationOptions::controller_may_idle`], taken only where the controller takes it.
///
/// `Err` names, in the user's words, a shape this reading is not defined for.
///
/// SOUNDNESS: for a formula in which every controllable step is a box under no negation, the
/// controllable box is monotone in the set of moves the controller keeps, so a controller
/// whose closed loop satisfies this reading at its initial states wins the game from them, and
/// every run it leaves satisfies the objective. Cases and the test that pins them: safety,
/// reachability, until, weak until, next, recurrence, response, two recurrences, the
/// two-conjunct response of mununu#1427, each in every mode with and without
/// `may_disable_all`, against the composition of plant and controller —
/// `x1433_every_mode_enforces_the_objective_or_says_it_does_not` (`tests/ctxdsl`).
pub(crate) fn every_run_reading(
    formula: &Formula,
    idle_atom: Option<&str>,
) -> Result<Formula, String> {
    // Polarity first: under a negation "the controller has a move" turns into "it has none",
    // which no set of kept moves enforces.
    let mut seen: HashSet<(usize, bool)> = HashSet::new();
    let mut stack = vec![(formula.root(), false)];
    while let Some((id, negated)) = stack.pop() {
        if !seen.insert((id.index(), negated)) {
            continue;
        }
        match formula.node(id) {
            Node::True | Node::False | Node::Predicate(_) | Node::Variable(_) => {}
            Node::Not(inner) => stack.push((*inner, !negated)),
            Node::And(l, r) | Node::Or(l, r) => {
                stack.push((*l, negated));
                stack.push((*r, negated));
            }
            Node::Modal {
                kind,
                guard,
                target,
            } => {
                match (guard.control, kind) {
                    (Control::All, _) => {}
                    (Control::Controllable, ModalKind::Box) if !negated => {}
                    (Control::Controllable, ModalKind::Box) => {
                        return Err(
                            "the objective negates a controllable box `[(ctrl = controllable)]`"
                                .to_owned(),
                        );
                    }
                    (Control::Controllable, ModalKind::Diamond) => {
                        return Err(
                            "the objective has a controllable diamond `<(ctrl = controllable)>`"
                                .to_owned(),
                        );
                    }
                    (Control::Environment, _) => {
                        return Err(
                            "the objective has an environment step `(ctrl = environment)`"
                                .to_owned(),
                        );
                    }
                }
                stack.push((*target, negated));
            }
            Node::Mu { body, .. } | Node::Nu { body, .. } => stack.push((*body, negated)),
        }
    }

    // The nodes keep their ids; a box that takes the idle step is rewritten in place as a
    // conjunction whose parts are appended.
    let mut nodes: Vec<Node> = formula.nodes().to_vec();
    for index in 0..formula.nodes().len() {
        let Node::Modal {
            kind: ModalKind::Box,
            guard,
            target,
        } = formula.node(NodeId(index))
        else {
            continue;
        };
        if guard.control != Control::Controllable {
            continue;
        }
        let mut plain = guard.clone();
        plain.control = Control::All;
        let every_move = Node::Modal {
            kind: ModalKind::Box,
            guard: plain,
            target: *target,
        };
        // The idle step exists for the unrestricted box only (see the evaluator).
        let idles = idle_atom.filter(|_| guard.labels.is_empty() && guard.max_steps.is_none());
        nodes[index] = match idles {
            None => every_move,
            Some(atom) => {
                if guard.current != VariableGuard::default()
                    || guard.next != VariableGuard::default()
                {
                    return Err(
                        "under `may_disable_all` the objective has a controllable box with a \
                         state condition (`req_cur`, `req_next`, `forb_cur` or `forb_next`)"
                            .to_owned(),
                    );
                }
                let mut push = |node: Node| {
                    nodes.push(node);
                    NodeId(nodes.len() - 1)
                };
                let every_move = push(every_move);
                let idle = push(Node::Predicate(atom.to_owned()));
                let not_idle = push(Node::Not(idle));
                let stays = push(Node::Or(not_idle, *target));
                Node::And(every_move, stays)
            }
        };
    }
    Ok(Formula::new(formula.root(), nodes, formula.vars().to_vec()))
}

/// The atoms `formula` reads.
fn atoms(formula: &Formula) -> BTreeSet<&str> {
    formula
        .nodes()
        .iter()
        .filter_map(|node| match node {
            Node::Predicate(name) => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

impl Context {
    /// Checks a controller built for `formula` over the plant `source` against the objective,
    /// in closed loop (mununu#1433).
    ///
    /// `origin[c]` is the plant state the controller state `c` stands on. The atoms are
    /// evaluated on the plant, by the evaluator and the environment that solved the game, and
    /// carried to the controller's states through `origin`; the steps are the controller's own.
    ///
    /// Never an error: a controller the check cannot read is [`ControllerCheck::NotChecked`]
    /// with the reason.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_closed_loop(
        &self,
        source: &str,
        plant: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        formula: &Formula,
        env: &Environment,
        evaluation: Option<&EvaluationOptions>,
        controller: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        origin: &[StateId<DefaultStateIdx>],
        may_disable_all: bool,
    ) -> ControllerCheck {
        if origin.len() != controller.state_count() {
            return ControllerCheck::NotChecked(
                "the controller's states are not states of the plant".to_owned(),
            );
        }
        let reading = match every_run_reading(formula, may_disable_all.then_some(IDLE_ATOM)) {
            Ok(reading) => reading,
            Err(why) => return ControllerCheck::NotChecked(why),
        };
        // The same evaluation settings, without the idle step (the reading has no
        // controllable box left) and without the caller's fixpoint seeds and callbacks, which
        // belong to the plant's evaluation.
        let options = EvaluationOptions {
            use_memoisation: evaluation.is_none_or(|e| e.use_memoisation),
            use_partitions: evaluation.is_none_or(|e| e.use_partitions),
            ..EvaluationOptions::default()
        };
        let count = controller.state_count();
        let mut closed_env = Environment::new(count);
        for atom in atoms(formula) {
            let one = Formula::new(
                NodeId(0),
                vec![Node::Predicate(atom.to_owned())],
                Vec::new(),
            );
            let on_plant = match self.evaluate_mu(source, &one, env, Some(&options)) {
                Ok(bits) => bits,
                Err(ContextError::MuEvaluation(e)) => {
                    return ControllerCheck::NotChecked(format!(
                        "the atom `{atom}` could not be evaluated ({e})"
                    ));
                }
                Err(e) => return ControllerCheck::NotChecked(e.to_string()),
            };
            let mut bits: BitVec<usize, Lsb0> = BitVec::repeat(false, count);
            for (state, plant_state) in origin.iter().enumerate() {
                if on_plant.get(plant_state.index()).is_some_and(|bit| *bit) {
                    bits.set(state, true);
                }
            }
            closed_env = closed_env.with_predicate(atom, bits);
        }
        if may_disable_all {
            let mut idles: BitVec<usize, Lsb0> = BitVec::repeat(false, count);
            for state in controller.states() {
                let Some(plant_state) = origin.get(state.index()) else {
                    continue;
                };
                let plant_has = plant
                    .outgoing(*plant_state)
                    .iter()
                    .any(|t| t.is_controllable(plant));
                let keeps = controller
                    .outgoing(state)
                    .iter()
                    .any(|t| t.is_controllable(controller));
                if plant_has && !keeps {
                    idles.set(state.index(), true);
                }
            }
            closed_env = closed_env.with_predicate(IDLE_ATOM, idles);
        }
        let holds = match evaluate_with_options_and_automaton(
            &reading,
            controller,
            &closed_env,
            &options,
        ) {
            Ok(bits) => bits,
            Err(e) => {
                return ControllerCheck::NotChecked(format!(
                    "the objective could not be evaluated on the controller ({e})"
                ));
            }
        };
        let every_initial_wins = controller
            .initial_states()
            .iter()
            .all(|state| holds.get(state.index()).is_some_and(|bit| *bit));
        if every_initial_wins {
            ControllerCheck::Enforces
        } else {
            ControllerCheck::Violates
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mu_calculus::parser::parse;

    fn controllable_boxes(formula: &Formula) -> usize {
        formula
            .nodes()
            .iter()
            .filter(|node| {
                matches!(node, Node::Modal { guard, .. } if guard.control == Control::Controllable)
            })
            .count()
    }

    /// mununu#1433 — what the check evaluates: every controllable box of the objective becomes
    /// the plain box, nothing else moves, and under the idle reading each unrestricted box
    /// also asks the idling state itself to be in the target.
    #[test]
    fn x1433_the_every_run_reading_turns_each_controllable_box_into_the_plain_box() {
        let response = parse(
            "nu Y. ((!a || mu X. ((b && [(ctrl = controllable)] Y) \
             || ([(ctrl = controllable)] X && <> true))) && [(ctrl = controllable)] Y)",
        )
        .expect("parses");
        assert_eq!(controllable_boxes(&response), 3);

        let read = every_run_reading(&response, None).expect("a game of boxes is read");
        assert_eq!(controllable_boxes(&read), 0);
        assert_eq!(read.nodes().len(), response.nodes().len());
        assert_eq!(read.root(), response.root());
        assert!(!atoms(&read).contains(IDLE_ATOM));

        let idle = every_run_reading(&response, Some(IDLE_ATOM)).expect("read with the idle step");
        assert_eq!(controllable_boxes(&idle), 0);
        // Per box: the plain box, the idle atom, its negation, the disjunction.
        assert_eq!(idle.nodes().len(), response.nodes().len() + 3 * 4);
        assert!(atoms(&idle).contains(IDLE_ATOM));

        // A box that names labels has no idle step in the evaluator, so none here.
        let labelled =
            parse("nu X. (p && [(labels = {go}, ctrl = controllable)] X)").expect("parses");
        let read = every_run_reading(&labelled, Some(IDLE_ATOM)).expect("read");
        assert_eq!(read.nodes().len(), labelled.nodes().len());

        // A formula with no controllable step is its own every-run reading.
        let plain = parse("nu X. (p && [] X)").expect("parses");
        let read = every_run_reading(&plain, Some(IDLE_ATOM)).expect("read");
        assert_eq!(read.nodes(), plain.nodes());
    }

    /// mununu#1433 — the shapes for which "every run the controller leaves" is not what the
    /// formula asks are not read, each with its reason; the controller is then reported as not
    /// checked, never as enforcing.
    #[test]
    fn x1433_the_every_run_reading_refuses_what_no_set_of_kept_moves_enforces() {
        for (body, names) in [
            ("!([(ctrl = controllable)] p)", "negates a controllable box"),
            (
                "mu X. (p || <(ctrl = controllable)> X)",
                "controllable diamond",
            ),
            ("nu X. (p && [(ctrl = environment)] X)", "environment step"),
        ] {
            let formula = parse(body).unwrap_or_else(|e| panic!("{body}: {e:?}"));
            let why = every_run_reading(&formula, None).expect_err(body);
            assert!(why.contains(names), "{body}: {why}");
        }
    }
}

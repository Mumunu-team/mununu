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
use crate::clts::{Clts, CltsBuilder, DefaultLabelIdx, DefaultStateIdx, StateId, Transition};
use crate::mu_calculus::{
    Control, Environment, EvaluationOptions, Formula, Guard, GuardNames, ModalKind, Node, NodeId,
    VariableGuard,
    ctrl_step::{Choice, not_asked_here},
    evaluate_with_options_and_automaton,
    evaluator::resolve_guard_names,
    nnf::with_steps_written_out,
};
use bitvec::prelude::{BitVec, Lsb0};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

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

/// The atom the check binds the states to in which the closed loop takes a step: it has a move,
/// and where the plant has controllable moves the controller keeps one of them. Spelled so that
/// no atom of a model can be it.
const STEP_ATOM: &str = "#controller-takes-a-step";

/// A controllable box whose guard has other filters, in the reading of [`every_run_reading`]: the
/// two atoms that say at which states of the closed loop the step asks nothing, and at which the
/// controller answers it.
#[derive(Debug)]
pub(crate) struct FilteredStep {
    guard: Guard,
    asks_nothing: String,
    answered: String,
}

impl FilteredStep {
    /// Both atoms at one state of the closed loop: the plant is in `state` and the controller
    /// keeps the plant moves `kept` (indices of `plant.outgoing(state)`) there.
    fn at(
        &self,
        plant: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        names: &GuardNames,
        state: StateId<DefaultStateIdx>,
        kept: &[usize],
    ) -> (bool, bool) {
        let choice = Choice::at(state, &self.guard, plant, names);
        let environment = !choice.environment.is_empty();
        let asks_nothing = not_asked_here(ModalKind::Box, &self.guard, state, names).is_some()
            || (!choice.chooses && !environment);
        let keeps_a_choice = choice
            .labels
            .iter()
            .any(|(_, moves)| moves.iter().any(|i| kept.contains(i)));
        (
            asks_nothing,
            keeps_a_choice || environment || !choice.chooses,
        )
    }
}

/// An objective as [`every_run_reading`] reads it.
#[derive(Debug)]
pub(crate) struct EveryRunReading {
    pub formula: Formula,
    /// The steps whose atoms the caller binds.
    pub filtered: Vec<FilteredStep>,
}

/// Whether a guard limits which move the step is about (`labels`, `req_*`, `forb_*`).
fn has_filters(guard: &Guard) -> bool {
    !guard.labels.is_empty()
        || guard.current != VariableGuard::default()
        || guard.next != VariableGuard::default()
}

/// The objective read over every run a controller leaves: each controllable box
/// `[(ctrl = controllable)] φ` ("every environment move leads into φ and the controller has a
/// move into φ") becomes the plain box `[] φ` ("every move that is left leads into φ").
///
/// With `idle_atom` (the `may_disable_all` reading): a state in which the closed loop has no
/// move at all, where the plant has one, is a full stop; the plant stays there for ever, so
/// there the unrestricted box additionally asks that the state itself is in φ. That is the
/// idle step of [`EvaluationOptions::controller_may_idle`], taken only where the controller
/// takes it. A state where the controller withholds every controllable move and a move of the
/// environment remains is not one: every run takes a move there.
///
/// A controllable diamond `<(ctrl = controllable)> φ` becomes the plain box and [`STEP_ATOM`]:
/// every move that is left leads into φ, and the step is taken, by a label of the controller
/// where the plant has one and by the environment where it has none (mununu#1521). Waiting for
/// the environment does not answer a diamond, and stopping the plant does not either.
///
/// The other filters of a controllable box limit the controller's choice only (mununu#1538), so
/// the plain box is over every move that is left, whether or not it passes them, with two atoms
/// beside it ([`FilteredStep`]): the step asks nothing where `req_cur` / `forb_cur` fail, and
/// where there is neither a move to choose nor one of the environment; elsewhere the controller
/// keeps a label the filters let it choose, unless it has none or waits for the environment.
///
/// `states` is how many states the closed loop can have, which bounds the steps written out for
/// a filtered box with a step bound. `Err` names, in the user's words, a shape this reading is
/// not defined for.
///
/// SOUNDNESS: for a formula in which no controllable step is under a negation, a state of the
/// closed loop where this reading of a step holds is one where the step holds on the plant: the
/// moves left are all the environment's and the labels kept, all into φ. So a controller whose
/// closed loop satisfies the reading at its initial states wins the game from them, and every
/// run it leaves satisfies the objective. The diamond is pinned on every one-step model and mode
/// by `x1521_a_controller_for_a_diamond_takes_the_step`, the box with filters by
/// `x1538_a_controller_for_a_filtered_box_answers_the_environment_too` (`tests/ctxdsl`). Cases and the test that pins them: safety,
/// reachability, until, weak until, next, recurrence, response, two recurrences, the
/// two-conjunct response of mununu#1427, each in every mode with and without
/// `may_disable_all`, against the composition of plant and controller —
/// `x1433_every_mode_enforces_the_objective_or_says_it_does_not` (`tests/ctxdsl`).
pub(crate) fn every_run_reading(
    formula: &Formula,
    idle_atom: Option<&str>,
    states: usize,
) -> Result<EveryRunReading, String> {
    // The atoms of a filtered step are about one step, so its bound is written out first.
    let formula = &with_steps_written_out(formula, states, |guard| {
        guard.control == Control::Controllable && has_filters(guard)
    });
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
                    (Control::Controllable, ModalKind::Box) if negated => {
                        return Err(
                            "the objective negates a controllable box `[(ctrl = controllable)]`"
                                .to_owned(),
                        );
                    }
                    (Control::Controllable, ModalKind::Diamond) if negated => {
                        return Err("the objective negates a controllable diamond \
                             `<(ctrl = controllable)>`"
                            .to_owned());
                    }
                    (Control::Controllable, ModalKind::Diamond)
                        if has_filters(guard) || guard.max_steps.is_some() =>
                    {
                        return Err("the objective has a controllable diamond \
                             `<(ctrl = controllable)>` that also names labels, a state \
                             condition or a step bound"
                            .to_owned());
                    }
                    (Control::Controllable, _) => {}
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
    let mut filtered: Vec<FilteredStep> = Vec::new();
    for index in 0..formula.nodes().len() {
        let Node::Modal {
            kind,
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
        if *kind == ModalKind::Diamond {
            nodes.push(every_move);
            nodes.push(Node::Predicate(STEP_ATOM.to_owned()));
            nodes[index] = Node::And(NodeId(nodes.len() - 2), NodeId(nodes.len() - 1));
            continue;
        }
        // The idle step exists for the unrestricted box only (see the evaluator).
        let idles = idle_atom.filter(|_| guard.labels.is_empty() && guard.max_steps.is_none());
        if idles.is_some() && has_filters(guard) {
            return Err(
                "under `may_disable_all` the objective has a controllable box with a \
                 state condition (`req_cur`, `req_next`, `forb_cur` or `forb_next`)"
                    .to_owned(),
            );
        }
        // `steps <= 0` takes no step: it is its target, under the filters, whoever would move.
        if has_filters(guard) && guard.max_steps != Some(0) {
            let known = filtered.iter().position(|step| step.guard == *guard);
            let known = known.unwrap_or_else(|| {
                filtered.push(FilteredStep {
                    guard: guard.clone(),
                    asks_nothing: format!("#step-{index}-asks-nothing"),
                    answered: format!("#step-{index}-is-answered"),
                });
                filtered.len() - 1
            });
            let step = &filtered[known];
            nodes.push(Node::Modal {
                kind: ModalKind::Box,
                guard: Guard::default(),
                target: *target,
            });
            nodes.push(Node::Predicate(step.answered.clone()));
            nodes.push(Node::And(NodeId(nodes.len() - 2), NodeId(nodes.len() - 1)));
            nodes.push(Node::Predicate(step.asks_nothing.clone()));
            nodes[index] = Node::Or(NodeId(nodes.len() - 1), NodeId(nodes.len() - 2));
            continue;
        }
        nodes[index] = match idles {
            None => every_move,
            Some(atom) => {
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
    Ok(EveryRunReading {
        formula: Formula::new(formula.root(), nodes, formula.vars().to_vec()),
        filtered,
    })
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

/// What the closed-loop check found, with what a report says about it.
#[derive(Debug)]
pub(crate) struct ClosedLoop {
    pub check: ControllerCheck,
    /// Why the check failed, in the user's words. Set exactly for [`ControllerCheck::Violates`].
    pub why: Option<String>,
    /// The plant states in which the plant has a controllable move and the closed loop leaves
    /// none.
    pub all_controllable_disabled: Vec<String>,
    /// The plant states in which the plant has a move and the closed loop none: it stops
    /// there. Reported under `may_disable_all`; without it such a controller fails the check.
    pub closed_loop_deadlocks: Vec<String>,
}

impl ClosedLoop {
    fn not_checked(why: impl Into<String>) -> Self {
        ClosedLoop {
            check: ControllerCheck::NotChecked(why.into()),
            why: None,
            all_controllable_disabled: Vec::new(),
            closed_loop_deadlocks: Vec::new(),
        }
    }
}

/// The symbols a transition carries, sorted: the action a composition synchronises on.
fn symbols(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    transition: &Transition<DefaultStateIdx, DefaultLabelIdx>,
) -> Vec<String> {
    let mut out: Vec<String> = transition
        .labels()
        .iter()
        .filter_map(|label| clts.label_payload(*label))
        .flat_map(|payload| payload.iter().cloned())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// One state of the plant composed with the controller.
type Pair = (StateId<DefaultStateIdx>, StateId<DefaultStateIdx>);

impl Context {
    /// Checks a controller built for `formula` over the plant `source` against the objective,
    /// on the plant composed with the controller (mununu#1433; the maintainer's ruling of
    /// 2026-12-30 on mununu#1469 / mununu#1470: the check runs on what a user composes).
    ///
    /// The composition is the one `asynchronous sys { members [P, C]; }` builds: a move on
    /// symbols both alphabets hold is taken jointly, by every pair of transitions that carry
    /// the same shared symbols; a plant move on symbols the controller does not hold is the
    /// plant's alone. On every reachable state of it the check asks, in this order:
    ///
    /// 1. **No uncontrollable move of the plant is blocked.** The controller has a move for
    ///    every uncontrollable move the plant can make there. A controller that omits one,
    ///    or has no state for where the plant can go, fails here.
    /// 2. **The plant is not stopped** (not under `may_disable_all`): where the plant has a
    ///    move, the composition has one. Only a state with no move at all is a stop (the
    ///    maintainer's ruling of 2026-12-31, the nonblocking reading of supervisory control):
    ///    a controller may withhold every controllable move where a move of the environment
    ///    remains.
    /// 3. **Every run satisfies the objective**: the objective read over every run
    ///    ([`every_run_reading`]) holds at every initial state of the composition. The atoms
    ///    keep the values they have on the plant.
    ///
    /// Never an error: a controller the check cannot read is [`ControllerCheck::NotChecked`]
    /// with the reason.
    ///
    /// SOUNDNESS: with 1 and 2 the composition is the plant with some controllable labels
    /// withheld per state and nothing else, so a composition that satisfies the every-run
    /// reading is a closed loop every run of which satisfies the objective. A run is a maximal
    /// path of the composition: where only moves of the environment remain, one of them is
    /// taken (no step is added in which nothing happens), and a full stop under
    /// `may_disable_all` is a run that stays in its last state for ever. A controller whose
    /// state does not follow the plant's (a label with two targets, mununu#1469) is read as
    /// composed, pair by pair. Cases and the tests that pin them: objective shape × mode ×
    /// `may_disable_all` against the composition `context eval` builds —
    /// `x1433_every_mode_enforces_the_objective_or_says_it_does_not`; a controller that omits
    /// an uncontrollable move, has no state for where the plant goes, or stops the plant —
    /// `x1470_a_controller_that_omits_a_move_of_the_plant_fails_the_check`; a label with two
    /// targets — `x1469_a_controllable_label_with_two_targets_is_the_plants_choice` (all in
    /// `tests/ctxdsl`).
    pub(crate) fn check_closed_loop(
        &self,
        source: &str,
        formula: &Formula,
        env: &Environment,
        evaluation: Option<&EvaluationOptions>,
        controller: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        may_disable_all: bool,
    ) -> ClosedLoop {
        let Some(plant) = self.clts(source) else {
            return ClosedLoop::not_checked(format!("no automaton `{source}` to compose with"));
        };
        let pairs = plant.state_count().saturating_mul(controller.state_count());
        let idles = may_disable_all.then_some(IDLE_ATOM);
        let reading = match every_run_reading(formula, idles, pairs) {
            Ok(reading) => reading,
            Err(why) => return ClosedLoop::not_checked(why),
        };
        // The names of the guards, read on the plant as the verdict read them (mununu#1507).
        let guard_names = match resolve_guard_names(formula, plant, env) {
            Ok(names) => names,
            Err(e) => return ClosedLoop::not_checked(e.to_string()),
        };
        let plant_alphabet: BTreeSet<String> = plant.alphabet().into_iter().collect();
        let shared: BTreeSet<String> = controller
            .alphabet()
            .into_iter()
            .filter(|symbol| plant_alphabet.contains(symbol))
            .collect();
        let shared_of = |all: &[String]| -> Vec<String> {
            all.iter()
                .filter(|symbol| shared.contains(*symbol))
                .cloned()
                .collect()
        };
        // Per controller state: its moves by the shared symbols they carry.
        let mut controller_moves: Vec<HashMap<Vec<String>, Vec<StateId<DefaultStateIdx>>>> =
            vec![HashMap::new(); controller.state_count()];
        for state in controller.states() {
            for transition in controller.outgoing(state) {
                let all = symbols(controller, transition);
                let on_shared = shared_of(&all);
                if on_shared.len() != all.len() || on_shared.is_empty() {
                    return ClosedLoop::not_checked(format!(
                        "the controller has a move on `{}`, which is not a label of the plant",
                        all.join(", ")
                    ));
                }
                if let Some(moves) = controller_moves.get_mut(state.index()) {
                    moves
                        .entry(on_shared)
                        .or_default()
                        .push(transition.target());
                }
            }
        }

        let label_store = match plant.label_store_builder() {
            Ok(store) => store,
            Err(e) => return ClosedLoop::not_checked(e.to_string()),
        };
        let mut builder = CltsBuilder::with_label_store(label_store);
        let mut ids: HashMap<Pair, StateId<DefaultStateIdx>> = HashMap::new();
        let mut pairs: Vec<Pair> = Vec::new();
        let mut queue: VecDeque<Pair> = VecDeque::new();
        let mut enter = |pair: Pair,
                         builder: &mut CltsBuilder<DefaultStateIdx, DefaultLabelIdx>,
                         pairs: &mut Vec<Pair>,
                         queue: &mut VecDeque<Pair>|
         -> Option<StateId<DefaultStateIdx>> {
            if let Some(id) = ids.get(&pair) {
                return Some(*id);
            }
            let id = builder.state_with_name(format!("{}", pairs.len()))?;
            let variables = plant.state_variables(pair.0);
            builder.with_variables_for_state(id, variables.iter().map(String::as_str));
            if let Some(valuation) = plant.state_valuation(pair.0) {
                builder.with_valuation_for_state(id, valuation.clone());
            }
            ids.insert(pair, id);
            pairs.push(pair);
            queue.push_back(pair);
            Some(id)
        };
        const TOO_LARGE: &str = "the plant composed with the controller has too many states";
        for plant_initial in plant.initial_states() {
            for controller_initial in controller.initial_states() {
                let Some(id) = enter(
                    (*plant_initial, *controller_initial),
                    &mut builder,
                    &mut pairs,
                    &mut queue,
                ) else {
                    return ClosedLoop::not_checked(TOO_LARGE);
                };
                builder.initial_state_id(id);
            }
        }
        if pairs.is_empty() {
            return ClosedLoop {
                check: ControllerCheck::Violates,
                why: Some("the controller has no initial state".to_owned()),
                all_controllable_disabled: Vec::new(),
                closed_loop_deadlocks: Vec::new(),
            };
        }

        let name = |state: StateId<DefaultStateIdx>| plant.state_name(state).unwrap_or("state");
        let mut blocked: Option<String> = None;
        // Plant states where the loop keeps no controllable move of the plant's, and those
        // among them where it keeps no move at all (a full stop).
        let mut waiting: Vec<StateId<DefaultStateIdx>> = Vec::new();
        let mut stopped: Vec<StateId<DefaultStateIdx>> = Vec::new();
        let mut stopped_pairs: Vec<StateId<DefaultStateIdx>> = Vec::new();
        let mut stepping_pairs: Vec<StateId<DefaultStateIdx>> = Vec::new();
        // Per filtered step of the objective, the pairs at which each of its two atoms holds.
        let mut filtered_pairs: Vec<[Vec<StateId<DefaultStateIdx>>; 2]> =
            vec![Default::default(); reading.filtered.len()];
        while let Some((plant_state, controller_state)) = queue.pop_front() {
            let Some(from) = enter(
                (plant_state, controller_state),
                &mut builder,
                &mut pairs,
                &mut queue,
            ) else {
                continue;
            };
            let mut plant_has_controllable = false;
            let mut loop_has_controllable = false;
            let mut loop_has_move = false;
            let mut kept: Vec<usize> = Vec::new();
            for (index, transition) in plant.outgoing(plant_state).iter().enumerate() {
                let controllable = transition.is_controllable(plant);
                plant_has_controllable |= controllable;
                let all = symbols(plant, transition);
                let on_shared = shared_of(&all);
                let partners: Vec<StateId<DefaultStateIdx>> = if on_shared.is_empty() {
                    // The plant's own move: the controller stays where it is.
                    vec![controller_state]
                } else {
                    controller_moves
                        .get(controller_state.index())
                        .and_then(|moves| moves.get(&on_shared))
                        .cloned()
                        .unwrap_or_default()
                };
                if partners.is_empty() && !controllable && blocked.is_none() {
                    blocked = Some(format!(
                        "in plant state `{}` the controller (in its state `{}`) has no move for \
                         the plant's uncontrollable move on `{}` to `{}`, so composed with the \
                         plant it would block a move it cannot withhold",
                        name(plant_state),
                        controller.state_name(controller_state).unwrap_or("state"),
                        all.join(", "),
                        name(transition.target()),
                    ));
                }
                for partner in partners {
                    let Some(to) = enter(
                        (transition.target(), partner),
                        &mut builder,
                        &mut pairs,
                        &mut queue,
                    ) else {
                        return ClosedLoop::not_checked(TOO_LARGE);
                    };
                    builder.transition_ids(from, transition.labels(), to);
                    loop_has_controllable |= controllable;
                    loop_has_move = true;
                    kept.push(index);
                }
            }
            for (step, [asks_nothing, answered]) in reading.filtered.iter().zip(&mut filtered_pairs)
            {
                let (nothing, answers) = step.at(plant, &guard_names, plant_state, &kept);
                if nothing {
                    asks_nothing.push(from);
                }
                if answers {
                    answered.push(from);
                }
            }
            if loop_has_move && (loop_has_controllable || !plant_has_controllable) {
                stepping_pairs.push(from);
            }
            if plant_has_controllable && !loop_has_controllable && !waiting.contains(&plant_state) {
                waiting.push(plant_state);
            }
            if !plant.outgoing(plant_state).is_empty() && !loop_has_move {
                stopped_pairs.push(from);
                if !stopped.contains(&plant_state) {
                    stopped.push(plant_state);
                }
            }
        }
        waiting.sort_by_key(|state| state.index());
        stopped.sort_by_key(|state| state.index());
        let names = |states: &[StateId<DefaultStateIdx>]| -> Vec<String> {
            states.iter().map(|s| name(*s).to_owned()).collect()
        };
        let report = |check: ControllerCheck, why: Option<String>| ClosedLoop {
            check,
            why,
            all_controllable_disabled: names(&waiting),
            closed_loop_deadlocks: if may_disable_all {
                names(&stopped)
            } else {
                Vec::new()
            },
        };
        if let Some(why) = blocked {
            return report(ControllerCheck::Violates, Some(why));
        }
        if !may_disable_all && !stopped.is_empty() {
            return report(
                ControllerCheck::Violates,
                Some(format!(
                    "the controller leaves no move at all in {}, where the plant has one: \
                     composed with the plant it stops it there, which only `may_disable_all` \
                     allows",
                    names(&stopped)
                        .iter()
                        .map(|n| format!("`{n}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            );
        }

        builder.declare_alphabet_of(plant);
        let closed = match builder.build() {
            Ok(closed) => closed,
            Err(e) => return ClosedLoop::not_checked(e.to_string()),
        };
        // The same evaluation settings, without the idle step (the reading has no
        // controllable box left) and without the caller's fixpoint seeds and callbacks, which
        // belong to the plant's evaluation.
        let options = EvaluationOptions {
            use_memoisation: evaluation.is_none_or(|e| e.use_memoisation),
            use_partitions: evaluation.is_none_or(|e| e.use_partitions),
            ..EvaluationOptions::default()
        };
        let count = closed.state_count();
        let mut closed_env = Environment::new(count);
        let on_the_loop = |on_plant: &BitVec<usize, Lsb0>| {
            let mut bits: BitVec<usize, Lsb0> = BitVec::repeat(false, count);
            for (state, (plant_state, _)) in pairs.iter().enumerate() {
                if on_plant.get(plant_state.index()).is_some_and(|bit| *bit) {
                    bits.set(state, true);
                }
            }
            bits
        };
        // A guard without `ctrl` keeps its filters in the reading, and its names have on the loop
        // the values they have on the plant.
        for (name, on_plant) in guard_names.bound() {
            closed_env = closed_env.with_predicate(name, on_the_loop(on_plant));
        }
        for atom in atoms(formula) {
            let one = Formula::new(
                NodeId(0),
                vec![Node::Predicate(atom.to_owned())],
                Vec::new(),
            );
            let on_plant = match self.evaluate_mu(source, &one, env, Some(&options)) {
                Ok(bits) => bits,
                Err(ContextError::MuEvaluation(e)) => {
                    return ClosedLoop::not_checked(format!(
                        "the atom `{atom}` could not be evaluated ({e})"
                    ));
                }
                Err(e) => return ClosedLoop::not_checked(e.to_string()),
            };
            closed_env = closed_env.with_predicate(atom, on_the_loop(&on_plant));
        }
        let at = |states: &[StateId<DefaultStateIdx>]| {
            let mut bits: BitVec<usize, Lsb0> = BitVec::repeat(false, count);
            for state in states {
                bits.set(state.index(), true);
            }
            bits
        };
        closed_env = closed_env.with_predicate(STEP_ATOM, at(&stepping_pairs));
        for (step, [asks_nothing, answered]) in reading.filtered.iter().zip(&filtered_pairs) {
            closed_env = closed_env
                .with_predicate(step.asks_nothing.as_str(), at(asks_nothing))
                .with_predicate(step.answered.as_str(), at(answered));
        }
        if may_disable_all {
            // The full stops: the composition has no move where the plant has one.
            closed_env = closed_env.with_predicate(IDLE_ATOM, at(&stopped_pairs));
        }
        let holds = match evaluate_with_options_and_automaton(
            &reading.formula,
            &closed,
            &closed_env,
            &options,
        ) {
            Ok(bits) => bits,
            Err(e) => {
                return ClosedLoop::not_checked(format!(
                    "the objective could not be evaluated on the plant composed with the \
                         controller ({e})"
                ));
            }
        };
        let losing = closed
            .initial_states()
            .iter()
            .find(|state| !holds.get(state.index()).is_some_and(|bit| *bit));
        match losing {
            None => report(ControllerCheck::Enforces, None),
            Some(state) => {
                let start = pairs
                    .get(state.index())
                    .map_or("state", |(plant_state, _)| name(*plant_state));
                report(
                    ControllerCheck::Violates,
                    Some(format!(
                        "the plant composed with the controller has a run from `{start}` that \
                         violates the objective"
                    )),
                )
            }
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

        let read = every_run_reading(&response, None, 4)
            .expect("a game of boxes is read")
            .formula;
        assert_eq!(controllable_boxes(&read), 0);
        assert_eq!(read.nodes().len(), response.nodes().len());
        assert_eq!(read.root(), response.root());
        assert!(!atoms(&read).contains(IDLE_ATOM));

        let idle = every_run_reading(&response, Some(IDLE_ATOM), 4)
            .expect("read with the idle step")
            .formula;
        assert_eq!(controllable_boxes(&idle), 0);
        // Per box: the plain box, the idle atom, its negation, the disjunction.
        assert_eq!(idle.nodes().len(), response.nodes().len() + 3 * 4);
        assert!(atoms(&idle).contains(IDLE_ATOM));

        // A box that names labels has no idle step in the evaluator, so none here. The labels
        // limit the controller's choice, not the moves the box is over.
        let labelled =
            parse("nu X. (p && [(labels = {go}, ctrl = controllable)] X)").expect("parses");
        let read = every_run_reading(&labelled, Some(IDLE_ATOM), 4).expect("read");
        assert_eq!(controllable_boxes(&read.formula), 0);
        assert!(!atoms(&read.formula).contains(IDLE_ATOM));
        assert_eq!(read.filtered.len(), 1);
        assert!(read.formula.nodes().iter().all(|node| {
            !matches!(node, Node::Modal { guard, .. } if *guard != Guard::default())
        }));

        // Its bound is written out, and the steps share the two atoms of their guard.
        let bounded =
            parse("[(labels = {go}, ctrl = controllable, steps <= 3)] p").expect("parses");
        let read = every_run_reading(&bounded, None, 4).expect("read");
        assert_eq!(controllable_boxes(&read.formula), 0);
        assert_eq!(read.filtered.len(), 1);

        // A formula with no controllable step is its own every-run reading.
        let plain = parse("nu X. (p && [] X)").expect("parses");
        let read = every_run_reading(&plain, Some(IDLE_ATOM), 4)
            .expect("read")
            .formula;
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
                "!(<(ctrl = controllable)> p)",
                "negates a controllable diamond",
            ),
            (
                "<(labels = {go}, ctrl = controllable)> p",
                "also names labels",
            ),
            ("nu X. (p && [(ctrl = environment)] X)", "environment step"),
        ] {
            let formula = parse(body).unwrap_or_else(|e| panic!("{body}: {e:?}"));
            let why = every_run_reading(&formula, None, 4).expect_err(body);
            assert!(why.contains(names), "{body}: {why}");
        }
    }
    /// The plant of the review of mununu#1440 (`go` and `ok` are the controller's, `u` the
    /// environment's; only `ok` leads to `G2`), a controller automaton `K` written the way
    /// `--emit-dsl` writes one, and an objective over the plant: what the check says of `K`.
    fn check_of(controller: &str, objective: &str, may_disable_all: bool) -> ClosedLoop {
        let src = format!(
            "context c1470 {{
                alphabet {{ label go; label ok; label u; }}
                automata {{
                    automaton P {{
                        controllable {{ label go; label ok; }}
                        states {{ state S0 initial; state S; state X1; state T; state G1; state G2; }}
                        transitions {{
                            transition S0 -> S on label go;
                            transition S0 -> X1 on label ok;
                            transition S -> T on label u;
                            transition T -> G1 on label u;
                            transition G1 -> T on label u;
                            transition X1 -> G2 on label u;
                            transition G2 -> G2 on label u;
                        }}
                    }}
                    automaton K {{ {controller} }}
                }}
                mu_formulas {{ formula objective {{ over P; body = {objective}; }} }}
            }}"
        );
        let doc = crate::context_dsl::parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let r = crate::context_dsl::realize::realize(&doc, &[])
            .unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let formula = r.formulas["objective"]
            .objective_for_synthesis()
            .formula()
            .expect("an objective synthesis reads")
            .clone();
        let env = r.environment_for("P");
        let controller = r.context.clts("K").expect("the controller");
        r.context
            .check_closed_loop("P", &formula, &env, None, controller, may_disable_all)
    }

    /// mununu#1470 — the check runs on the plant composed with the controller, and fails a
    /// controller that omits an uncontrollable move of the plant, has no state for where the
    /// plant can go, or stops the plant where the plant has a controllable move (unless
    /// `may_disable_all`). The controller of one state and no move, which the check used to
    /// pass for `X b` and `X (X b)` (it read the objective on the controller alone, where a
    /// state with no move satisfies every box), fails; so does a controller that does not hold
    /// in its alphabet the label it withholds. The faithful controller passes.
    #[test]
    fn x1470_a_controller_that_omits_a_move_of_the_plant_fails_the_check() {
        const WITHHELD: &str = "state Never; ";
        let never = |labels: &[&str]| -> String {
            labels
                .iter()
                .map(|l| format!("transition Never -> Never on label {l}; "))
                .collect()
        };
        let controller = |states: &str, moves: &str, withheld: &[&str]| {
            format!(
                "states {{ {states} {} }} transitions {{ {moves} {} }}",
                if withheld.is_empty() { "" } else { WITHHELD },
                never(withheld)
            )
        };
        let faithful = controller(
            "state K0 initial; state K1; state K2;",
            "transition K0 -> K1 on label ok; transition K1 -> K2 on label u; \
             transition K2 -> K2 on label u;",
            &["go"],
        );
        let one_state_no_move = controller("state K0 initial;", "", &["go", "ok", "u"]);
        let omits_the_environments_move = controller(
            "state K0 initial; state K1;",
            "transition K0 -> K1 on label ok;",
            &["go", "u"],
        );
        let no_state_for_where_the_plant_goes = controller(
            "state K0 initial; state K1; state K2;",
            "transition K0 -> K1 on label ok; transition K1 -> K2 on label u;",
            &["go"],
        );
        // `go` is not in the alphabet: the plant takes it alone.
        let does_not_hold_what_it_withholds = controller(
            "state K0 initial; state K1; state K2;",
            "transition K0 -> K1 on label ok; transition K1 -> K2 on label u; \
             transition K2 -> K2 on label u;",
            &[],
        );
        const NEXT_NEXT: &str = "ltl X (X G2)";
        const NEXT: &str = "ltl X X1";
        const SAFE: &str = "ltl G (!T)";
        // (controller, objective, may_disable_all, the verdict, what the reason names)
        let cases: [(&str, &String, &str, bool, bool, &str); 12] = [
            ("faithful", &faithful, NEXT_NEXT, false, true, ""),
            ("faithful", &faithful, NEXT, false, true, ""),
            ("faithful", &faithful, SAFE, false, true, ""),
            ("faithful", &faithful, SAFE, true, true, ""),
            (
                "one state",
                &one_state_no_move,
                NEXT,
                false,
                false,
                "leaves no move at all",
            ),
            (
                "one state",
                &one_state_no_move,
                NEXT_NEXT,
                false,
                false,
                "leaves no move at all",
            ),
            (
                "one state",
                &one_state_no_move,
                NEXT,
                true,
                false,
                "violates the objective",
            ),
            (
                "one state",
                &one_state_no_move,
                NEXT_NEXT,
                true,
                false,
                "violates the objective",
            ),
            // Stopping the plant is what `may_disable_all` allows, and all a safety asks.
            ("one state", &one_state_no_move, SAFE, true, true, ""),
            (
                "omits",
                &omits_the_environments_move,
                NEXT_NEXT,
                false,
                false,
                "uncontrollable move on `u`",
            ),
            (
                "no state",
                &no_state_for_where_the_plant_goes,
                NEXT_NEXT,
                false,
                false,
                "uncontrollable move on `u`",
            ),
            (
                "not held",
                &does_not_hold_what_it_withholds,
                NEXT_NEXT,
                false,
                false,
                "uncontrollable move on `u`",
            ),
        ];
        for (name, controller, objective, may_disable_all, enforces, reason) in cases {
            let at = format!("{name} / {objective} / may_disable_all={may_disable_all}");
            let result = check_of(controller, objective, may_disable_all);
            if enforces {
                assert_eq!(
                    result.check,
                    ControllerCheck::Enforces,
                    "{at}: {:?}",
                    result.why
                );
                continue;
            }
            assert_eq!(result.check, ControllerCheck::Violates, "{at}");
            let why = result.why.expect("a failed check says why");
            assert!(why.contains(reason), "{at}: {why}");
        }
    }
}

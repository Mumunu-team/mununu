//! The controller a synthesis hands out, as an automaton a user composes with the plant.
//!
//! > Source of truth: [`assemble`] — surface: (CLI+API), `context synth` and
//! > `POST /api/v1/context/synth` (the controller of every mode but `parity-game`).
//!
//! The contract (the maintainer's ruling of 2026-12-30, mununu#1469 / mununu#1470): **a
//! controller enables or disables labels; which transition of an enabled label fires is the
//! plant's choice**, and the controller is used composed with the plant. Three things follow
//! for the automaton:
//!
//! 1. A controllable label is kept or dropped whole: every transition of the plant under a
//!    kept label set is in the controller ([`choices`]).
//! 2. Every uncontrollable move of the plant is in the controller, also one that leaves the
//!    states the objective is won from. Where the objective asks nothing more of the run (after
//!    the goal of `F b`, off the `b` side of `a || F b`) the controller follows the plant and
//!    withholds nothing: the states named `<plant state>__free`.
//! 3. The objective is followed from its first step: a leading state condition and a leading
//!    `X` (`X b`, `X (X b)`, `b && G F c`, `X (b U c)`) are steps of the controller before the
//!    part a mode builds ([`peel`]), in the states named `<plant state>__step_<n>`.
//!
//! What this module builds is a proposal. [`super::Context::check_closed_loop`] decides, on
//! the plant composed with it, whether it is a controller for the objective; one that is not
//! is withheld.

use super::{ContextError, ControllerMode};
use crate::clts::{Clts, CltsBuilder, CltsError, DefaultLabelIdx, DefaultStateIdx, StateId};
use crate::mu_calculus::parity_game::{ParityGame, ParitySolution, Player, Position, WAIT};
use crate::mu_calculus::{
    Control, Formula, FormulaVarId, Guard, ModalKind, Node, NodeId, WitnessMap, ctrl_step::Choice,
    guard_matches_labels_and_vars, move_passes_the_filters,
};
use bitvec::prelude::{BitVec, Lsb0};
use std::collections::{HashMap, HashSet, VecDeque};

type Plant = Clts<DefaultStateIdx, DefaultLabelIdx>;
type PlantState = StateId<DefaultStateIdx>;

fn bit(bits: &BitVec<usize, Lsb0>, state: PlantState) -> bool {
    bits.get(state.index()).is_some_and(|b| *b)
}

/// One leading step of an objective, taken before the part a mode builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Lead {
    /// `[(ctrl = controllable)] ψ` or `<(ctrl = controllable)> ψ` (`controllable`), or `[] ψ`:
    /// one move, into `ψ`. The two controllable ones ask for the same choice, because a label
    /// whose outcomes are all in `ψ` is enabled wherever there is one.
    Step { target: NodeId, controllable: bool },
    /// `b || ψ` with `b` a state condition: where `ψ` does not hold, `b` does, and nothing
    /// more is asked.
    OrElse { rest: NodeId },
}

/// Whether the sub-formula at `id` is a state condition: atoms and boolean connectives only.
pub(super) fn is_state_condition(formula: &Formula, id: NodeId) -> bool {
    match formula.node(id) {
        Node::True | Node::False | Node::Predicate(_) => true,
        Node::Not(inner) => is_state_condition(formula, *inner),
        Node::And(l, r) | Node::Or(l, r) => {
            is_state_condition(formula, *l) && is_state_condition(formula, *r)
        }
        Node::Variable(_) | Node::Modal { .. } | Node::Mu { .. } | Node::Nu { .. } => false,
    }
}

/// A step every run of the closed loop takes into its target, with no label, bound or state
/// condition in its guard: whether the controller has a part in it. A plain or an environment
/// diamond is none.
fn is_plain_step(kind: ModalKind, guard: &Guard) -> Option<bool> {
    let unrestricted = guard.labels.is_empty()
        && guard.max_steps.is_none()
        && guard.current == Default::default()
        && guard.next == Default::default();
    match guard.control {
        Control::Controllable if unrestricted => Some(true),
        Control::All if unrestricted && kind == ModalKind::Box => Some(false),
        _ => None,
    }
}

/// Whether `formula` has a `<(ctrl = controllable)>` step ([`Solved::must_enable`]).
pub(super) fn asks_to_enable(formula: &Formula) -> bool {
    formula.nodes().iter().any(|node| {
        matches!(node, Node::Modal { kind: ModalKind::Diamond, guard, .. }
            if guard.control == Control::Controllable)
    })
}

/// Splits an objective into its leading steps and the node the rest starts at (the core).
///
/// A leading conjunct that is a state condition is dropped (the initial state satisfies the
/// whole objective, so it satisfies the conjunct); a leading disjunct that is one becomes
/// [`Lead::OrElse`]; an unrestricted box or controllable diamond becomes [`Lead::Step`]. The first node that is none
/// of these is the core: a fixpoint, a conjunction of two temporal parts, a state condition.
/// Every node on the way is outside any fixpoint, so the core is a closed formula.
pub(super) fn peel(formula: &Formula) -> (Vec<Lead>, NodeId) {
    let mut leads = Vec::new();
    let mut at = formula.root();
    loop {
        match formula.node(at) {
            Node::And(l, r) if is_state_condition(formula, *l) => at = *r,
            Node::And(l, r) if is_state_condition(formula, *r) => at = *l,
            Node::Or(l, r) if is_state_condition(formula, *l) => {
                leads.push(Lead::OrElse { rest: *r });
                at = *r;
            }
            Node::Or(l, r) if is_state_condition(formula, *r) => {
                leads.push(Lead::OrElse { rest: *l });
                at = *l;
            }
            Node::Modal {
                kind,
                guard,
                target,
            } => match is_plain_step(*kind, guard) {
                Some(controllable) => {
                    leads.push(Lead::Step {
                        target: *target,
                        controllable,
                    });
                    at = *target;
                }
                None => break,
            },
            _ => break,
        }
    }
    (leads, at)
}

/// The sub-formula of `formula` rooted at `at`, for a node outside every fixpoint.
pub(super) fn sub_formula(formula: &Formula, at: NodeId) -> Formula {
    Formula::new(at, formula.nodes().to_vec(), formula.vars().to_vec())
}

/// The controllable moves of `state` as the controller chooses among them: one entry per
/// label set, in the order the plant lists them, with the indices (into `plant.outgoing`) of
/// every transition under it.
pub(super) fn choices(plant: &Plant, state: PlantState) -> Vec<Vec<usize>> {
    let mut order: Vec<Vec<usize>> = Vec::new();
    let mut by_key: HashMap<Vec<usize>, usize> = HashMap::new();
    for (index, transition) in plant.outgoing(state).iter().enumerate() {
        if !transition.is_controllable(plant) {
            continue;
        }
        let slot = *by_key.entry(transition.label_key()).or_insert_with(|| {
            order.push(Vec::new());
            order.len() - 1
        });
        if let Some(group) = order.get_mut(slot) {
            group.push(index);
        }
    }
    order
}

/// The part of a controller a mode builds, over the states the core objective is won from.
pub(super) struct Core {
    /// Per core state: the plant state it stands on and its name.
    states: Vec<(PlantState, String)>,
    /// The core state a plant state is entered at.
    entry: HashMap<PlantState, usize>,
    /// Per core state: the plant moves it keeps (index into `plant.outgoing`) and the core
    /// state each leads to; `None` when the move leaves the states the core is won from.
    moves: Vec<Vec<(usize, Option<usize>)>>,
}

/// What a mode needs to choose: the evaluation of the core objective.
pub(super) struct Solved<'a> {
    /// The states the core objective holds in.
    pub winning: &'a BitVec<usize, Lsb0>,
    /// The states of `winning` the controller can be in.
    pub reached: &'a BitVec<usize, Lsb0>,
    pub witnesses: Option<&'a WitnessMap>,
    pub nesting: &'a [(FormulaVarId, bool)],
    pub obligations: &'a [FormulaVarId],
    /// The core has a `<(ctrl = controllable)>` step: a label that serves it has to be enabled
    /// where there is one, also where the environment has a move to wait for.
    pub must_enable: bool,
}

/// Builds the core of a controller in `mode` (every mode but `parity-game` and `gr1`, which
/// do not pass here).
///
/// Uncontrollable moves are all kept. Among the controllable label sets, only one whose
/// transitions ALL stay in the winning states can be chosen (mununu#1469); which of those a
/// mode keeps is its own rule, read on the worst transition of the set:
///
/// - `projection`: all of them.
/// - `permissive`: those whose every target has a signature at most the state's own.
/// - `functional`, `signature-memory`: the one whose worst target has the smallest signature.
///   Under `may_disable_all` none when that is worse than the state's own (it idles).
/// - `product-game`: as `functional`, by the rank of the obligation being served first.
///
/// **Where the environment has a move** (the maintainer's ruling of 2026-12-31: a controller
/// may withhold every controllable move as long as a move it cannot withhold remains) the
/// state's rank is the rank waiting gives it, so a label is kept only when it does no worse
/// than waiting: `functional`, `signature-memory` and `product-game` keep their label when its
/// worst target is no worse than the worst target of the environment's moves, and none
/// otherwise. A state where the mode keeps no label then keeps none.
///
/// Where the objective has a controllable diamond (`must_enable`) waiting is not an answer to it,
/// so a state whose mode keeps no label keeps the one that stays with the least rank.
///
/// A state with no move of the environment where the mode keeps no label keeps them all,
/// unless `may_disable_all`: there the objective asks nothing of the next move (the goal of
/// `F b` is reached), and a controller must not stop the plant.
pub(super) fn build_core(
    plant: &Plant,
    mode: ControllerMode,
    solved: &Solved<'_>,
    may_disable_all: bool,
) -> Core {
    let memory = match mode {
        ControllerMode::ProductGame => solved.obligations.len().max(1),
        _ => 1,
    };
    let signature = |state: PlantState| -> Vec<usize> {
        solved
            .witnesses
            .map(|w| w.signature(state.index(), solved.nesting))
            .unwrap_or_default()
    };
    let rank = |state: PlantState, obligation: usize| -> usize {
        match (solved.witnesses, solved.obligations.get(obligation)) {
            (Some(w), Some(var)) => w.iteration_ranks.get_rank(*var, state.index()),
            _ => 0,
        }
    };

    let mut states = Vec::new();
    let mut index: HashMap<(PlantState, usize), usize> = HashMap::new();
    let mut entry = HashMap::new();
    for state in plant.states() {
        if !bit(solved.reached, state) {
            continue;
        }
        let base = plant.state_name(state).unwrap_or("state");
        for slot in 0..memory {
            let name = match mode {
                ControllerMode::ProductGame => format!("{base}__pg_{slot}"),
                ControllerMode::SignatureMemory if solved.witnesses.is_some() => {
                    format!("{base}__sig_{}", super::format_signature(&signature(state)))
                }
                _ => base.to_owned(),
            };
            index.insert((state, slot), states.len());
            if slot == 0 {
                entry.insert(state, states.len());
            }
            states.push((state, name));
        }
    }

    let mut moves = Vec::with_capacity(states.len());
    for (at, (state, _)) in states.iter().enumerate() {
        let slot = at % memory;
        // The obligation served after this state: the next one when this state has reached
        // the current one (its rank is 1, the first iteration; mununu#1433).
        let next_slot = if mode == ControllerMode::ProductGame && rank(*state, slot) <= 1 {
            (slot + 1) % memory
        } else {
            slot
        };
        let outgoing = plant.outgoing(*state);
        let lands = |transition_index: usize| -> Option<usize> {
            let target = outgoing.get(transition_index)?.target();
            index.get(&(target, next_slot)).copied()
        };
        let mut kept: Vec<usize> = outgoing
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_controllable(plant))
            .map(|(i, _)| i)
            .collect();

        let all = choices(plant, *state);
        let stays = |group: &Vec<usize>| {
            group.iter().all(|i| {
                outgoing
                    .get(*i)
                    .is_some_and(|t| bit(solved.winning, t.target()))
            })
        };
        let worst = |group: &Vec<usize>| -> Vec<usize> {
            group
                .iter()
                .filter_map(|i| outgoing.get(*i))
                .map(|t| signature(t.target()))
                .max()
                .unwrap_or_default()
        };
        let own = signature(*state);
        // The moves the controller cannot withhold. Where there is one, withholding every
        // controllable move does not stop the plant, and the state's rank counts on that.
        let waits = outgoing.iter().any(|t| !t.is_controllable(plant));
        let waiting: Vec<usize> = outgoing
            .iter()
            .filter(|t| !t.is_controllable(plant))
            .map(|t| signature(t.target()))
            .max()
            .unwrap_or_default();
        let waiting_served = outgoing
            .iter()
            .filter(|t| !t.is_controllable(plant))
            .map(|t| rank(t.target(), next_slot))
            .max()
            .unwrap_or(0);
        let mut chosen: Vec<&Vec<usize>> = match mode {
            ControllerMode::Projection => all.iter().filter(|g| stays(g)).collect(),
            ControllerMode::Permissive => {
                all.iter().filter(|g| stays(g) && worst(g) <= own).collect()
            }
            ControllerMode::ProductGame => {
                let key = |g: &Vec<usize>| {
                    let served = g
                        .iter()
                        .filter_map(|i| outgoing.get(*i))
                        .map(|t| rank(t.target(), next_slot))
                        .max()
                        .unwrap_or(0);
                    (served, worst(g))
                };
                all.iter()
                    .filter(|g| stays(g))
                    .min_by_key(|g| key(g))
                    .filter(|g| !waits || key(g) <= (waiting_served, waiting.clone()))
                    .into_iter()
                    .collect()
            }
            _ => all
                .iter()
                .filter(|g| stays(g))
                .min_by_key(|g| worst(g))
                // mununu#1412 — under the opt-in reading the controller idles rather than
                // take a move that worsens its rank.
                // SOUNDNESS: pinned by `x1412_functional_idles_rather_than_leave`
                // (tests/ctxdsl/synth_may_disable_all_1412.rs).
                .filter(|g| !may_disable_all || worst(g) <= own)
                // The ruling of 2026-12-31 — where the environment has a move, the label is
                // kept only when it does no worse than waiting for that move.
                // SOUNDNESS: a proposal; the check on the composition decides. Pinned by
                // `x1485_a_controller_may_wait_where_the_environment_has_a_move`
                // (`tests/ctxdsl`).
                .filter(|g| !waits || worst(g) <= waiting)
                .into_iter()
                .collect(),
        };
        if chosen.is_empty() && solved.must_enable {
            chosen.extend(all.iter().filter(|g| stays(g)).min_by_key(|g| worst(g)));
        }
        if chosen.is_empty() && !waits && !may_disable_all {
            chosen = all.iter().collect();
        }
        kept.extend(chosen.into_iter().flatten().copied());
        kept.sort_unstable();
        moves.push(kept.into_iter().map(|i| (i, lands(i))).collect());
    }
    Core {
        states,
        entry,
        moves,
    }
}

/// The core of a `parity-game` controller (mununu#1420): the strategy the solver found in its
/// own game, as the plant moves a controller keeps.
///
/// A position of the game is a plant state and a sub-formula; an `∧` hands the environment the
/// choice of the conjunct, so at one plant state the controller answers for a SET of positions.
/// A core state is a plant state with the set of step positions (boxes and diamonds) the
/// strategy has open there. Per core state:
///
/// - every uncontrollable move of the plant is kept;
/// - a controllable label an open controllable step (`[(ctrl = controllable)]` or
///   `<(ctrl = controllable)>`) ranges over is kept when the strategy chose it at one of them;
///   where every such step chose to wait, which only a box can, none of them is. A step ranges
///   over every controllable label, except one outside its other filters whose outcomes are all
///   won: the controller may not choose that one to answer the step, and keeping it is harmless.
///   A controllable label no open controllable step ranges over is kept. A plain diamond takes a
///   move that is kept already and leads into its target; only when there is none does it
///   add the label of the move its own strategy takes;
/// - a kept move leads to the core state of the positions it opens: the target of each open
///   step whose guard the move matches, followed through the formula by the strategy (its
///   choice at `∨`, both sides of `∧`). Where it opens none, nothing more is asked and the
///   controller follows the plant.
///
/// SOUNDNESS: a proposal, like every other mode's core. Two open boxes that chose different
/// labels are both enabled, which neither strategy answered for; the automaton [`assemble`]
/// builds from this is checked on the plant composed with it
/// ([`super::Context::check_closed_loop`]) and withheld when it fails. Cases and the test:
/// the `parity-game` column of `x1433_every_mode_enforces_the_objective_or_says_it_does_not`
/// and of `x1485_a_controller_may_wait_where_the_environment_has_a_move` (`tests/ctxdsl`).
pub(super) fn parity_core(
    plant: &Plant,
    game: &ParityGame,
    solution: &ParitySolution,
    initial: &[PlantState],
) -> Core {
    let formula = &game.formula;
    let names = &game.guard_names;
    let wins = |p: usize| solution.winner.get(p) == Some(&Player::Eve);
    // The step positions the strategy has open once the positions `seeds` are entered.
    let open = |seeds: Vec<usize>| -> Vec<usize> {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut steps: Vec<usize> = Vec::new();
        let mut stack = seeds;
        while let Some(p) = stack.pop() {
            // A position the controller does not win has no strategy to follow: the
            // obligation is dropped here, and the check on the composition decides.
            if !wins(p) || !seen.insert(p) || game.terminals.contains(&p) {
                continue;
            }
            let Some(position) = game.positions.get(p) else {
                continue;
            };
            if matches!(formula.node(position.node), Node::Modal { .. }) {
                steps.push(p);
                continue;
            }
            let edges = game.edges.get(p).map(Vec::as_slice).unwrap_or_default();
            match (
                game.owners.get(p),
                solution.eve_strategy.get(p).copied().flatten(),
            ) {
                (Some(Player::Eve), Some(chosen)) => stack.push(chosen),
                // A position with one move (a fixpoint, a variable) has nothing to choose.
                (Some(Player::Eve), None) => stack.extend(edges.first().copied()),
                _ => stack.extend(edges.iter().copied()),
            }
        }
        steps.sort_unstable();
        steps
    };
    let position_of = |state: PlantState, node: NodeId| {
        game.position_idx
            .get(&Position {
                state: state.index(),
                node,
                choice: 0,
            })
            .copied()
    };

    let mut ids: HashMap<(PlantState, Vec<usize>), usize> = HashMap::new();
    let mut per_plant_state: HashMap<PlantState, usize> = HashMap::new();
    let mut states: Vec<(PlantState, String)> = Vec::new();
    let mut open_at: Vec<Vec<usize>> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut state_of = |on: PlantState,
                        steps: Vec<usize>,
                        states: &mut Vec<(PlantState, String)>,
                        open_at: &mut Vec<Vec<usize>>,
                        queue: &mut VecDeque<usize>|
     -> Option<usize> {
        // Nothing open: nothing more is asked of the run.
        if steps.is_empty() {
            return None;
        }
        if let Some(id) = ids.get(&(on, steps.clone())) {
            return Some(*id);
        }
        let id = states.len();
        let base = plant.state_name(on).unwrap_or("state");
        let nth = per_plant_state.entry(on).or_insert(0);
        *nth += 1;
        let name = if *nth == 1 {
            base.to_owned()
        } else {
            format!("{base}__game_{nth}")
        };
        states.push((on, name));
        open_at.push(steps.clone());
        ids.insert((on, steps), id);
        queue.push_back(id);
        Some(id)
    };

    let mut entry: HashMap<PlantState, usize> = HashMap::new();
    for state in initial {
        let Some(root) = position_of(*state, formula.root()) else {
            continue;
        };
        if let Some(id) = state_of(
            *state,
            open(vec![root]),
            &mut states,
            &mut open_at,
            &mut queue,
        ) {
            entry.insert(*state, id);
        }
    }

    let mut moves: Vec<Vec<(usize, Option<usize>)>> = Vec::new();
    while let Some(id) = queue.pop_front() {
        let (Some((on, _)), Some(steps)) = (states.get(id).cloned(), open_at.get(id).cloned())
        else {
            continue;
        };
        let outgoing = plant.outgoing(on);
        // `ranged`: the controllable labels some open controllable box chose among. `wanted`:
        // those a strategy asked for. `follows`: per open step, the moves of the plant (by
        // index) that take it to its target sub-formula.
        let mut ranged: HashSet<Vec<usize>> = HashSet::new();
        let mut wanted: HashSet<Vec<usize>> = HashSet::new();
        let mut follows: Vec<(usize, NodeId)> = Vec::new();
        // Several controllable boxes can be open at once (`G (a -> F b)` has the one of `G`
        // and the one of `F`), and each has its own move in the strategy. The controller
        // enables one label for all of them where one serves them all: the label of the box
        // whose target is furthest from being won by repetition (a least fixpoint before a
        // greatest one, an inner one before an outer one), provided every other box still
        // wins after it. Keeping one label per box would let the plant take the move that
        // serves the invariant and abandons the goal.
        // What an open step of the controller leaves it to choose, and the labels the controller
        // must not keep for nothing: those the step lets it choose, and those outside the
        // filters of the step with an outcome that is not won.
        let choice_of = |guard: &Guard, target: NodeId| -> (Choice, HashSet<Vec<usize>>) {
            let choice = Choice::at(on, guard, plant, names);
            let offered = |key: &Vec<usize>| choice.labels.iter().any(|(k, _)| k == key);
            let ranges = outgoing
                .iter()
                .filter(|t| t.is_controllable(plant))
                .map(|t| (t, t.label_key()))
                .filter(|(t, key)| {
                    offered(key)
                        || move_passes_the_filters(t, guard, plant, names).1
                        || !position_of(t.target(), target).is_some_and(&wins)
                })
                .map(|(_, key)| key)
                .collect();
            (choice, ranges)
        };
        // Per open controllable box with a label to choose: its rank, and the label of its
        // strategy (`None` where it waits for the environment).
        let boxes: Vec<(usize, Option<Vec<usize>>)> = steps
            .iter()
            .filter_map(|p| {
                let position = game.positions.get(*p)?;
                let Node::Modal { guard, target, .. } = formula.node(position.node) else {
                    return None;
                };
                if guard.control != Control::Controllable {
                    return None;
                }
                let (
                    Choice {
                        labels, chooses, ..
                    },
                    _,
                ) = choice_of(guard, *target);
                let lands: Vec<usize> = outgoing
                    .iter()
                    .filter(|t| {
                        t.is_controllable(plant)
                            && move_passes_the_filters(t, guard, plant, names).1
                    })
                    .filter_map(|t| position_of(t.target(), *target))
                    .collect();
                let chosen = solution
                    .eve_strategy
                    .get(*p)
                    .copied()
                    .flatten()
                    .and_then(|q| game.positions.get(q))?;
                if !chooses {
                    return None;
                }
                let label = usize::try_from(chosen.choice)
                    .ok()
                    .filter(|_| chosen.choice != 0 && chosen.choice != WAIT)
                    .and_then(|k| labels.get(k.checked_sub(1)?).map(|(key, _)| key.clone()));
                // Odd (a least fixpoint) before even, then the smaller priority first.
                let priority = lands
                    .iter()
                    .filter_map(|q| game.priorities.get(*q).copied())
                    .max()
                    .unwrap_or(0);
                let rank = if priority % 2 == 1 {
                    priority
                } else {
                    usize::MAX / 2 + priority
                };
                Some((rank, label))
            })
            .collect();
        // `None` is waiting for the environment: every box that wins has the environment's moves
        // inside its target, and a diamond with a label to enable asks for one to be enabled.
        let serves_every_step = |label: Option<&Vec<usize>>| {
            steps.iter().all(|p| {
                let Some(position) = game.positions.get(*p) else {
                    return true;
                };
                let Node::Modal {
                    kind,
                    guard,
                    target,
                } = formula.node(position.node)
                else {
                    return true;
                };
                if guard.control != Control::Controllable {
                    return true;
                }
                let (choice, _) = choice_of(guard, *target);
                let Some(label) = label else {
                    return *kind == ModalKind::Box || !choice.chooses;
                };
                let answered = choice.labels.iter().any(|(key, _)| key == label)
                    || !choice.chooses
                    || (*kind == ModalKind::Box && !choice.environment.is_empty());
                answered
                    && outgoing
                        .iter()
                        .filter(|t| t.is_controllable(plant) && t.label_key() == *label)
                        .all(|t| position_of(t.target(), *target).is_some_and(&wins))
            })
        };
        let distinct: HashSet<&Option<Vec<usize>>> = boxes.iter().map(|(_, label)| label).collect();
        // `Some(None)`: every step waits.
        let common: Option<Option<Vec<usize>>> = if distinct.len() > 1 {
            let mut by_rank: Vec<&(usize, Option<Vec<usize>>)> = boxes.iter().collect();
            by_rank.sort_by_key(|(rank, _)| *rank);
            by_rank
                .into_iter()
                .map(|(_, label)| label)
                .find(|label| serves_every_step(label.as_ref()))
                .cloned()
        } else {
            None
        };
        // The controllable boxes first: a plain diamond then takes a move they already keep.
        for (pass, p) in [0, 1]
            .into_iter()
            .flat_map(|pass| steps.iter().map(move |p| (pass, p)))
        {
            let Some(position) = game.positions.get(*p) else {
                continue;
            };
            let Node::Modal {
                kind,
                guard,
                target,
            } = formula.node(position.node)
            else {
                continue;
            };
            if (guard.control == Control::Controllable) != (pass == 0) {
                continue;
            }
            let in_guard: Vec<usize> = outgoing
                .iter()
                .enumerate()
                .filter(|(_, t)| guard_matches_labels_and_vars(on, t, guard, plant, names))
                .map(|(i, _)| i)
                .collect();
            let is_controllable =
                |i: usize| outgoing.get(i).is_some_and(|t| t.is_controllable(plant));
            let key = |i: usize| outgoing.get(i).map(|t| t.label_key());
            let chosen = solution
                .eve_strategy
                .get(*p)
                .copied()
                .flatten()
                .and_then(|q| game.positions.get(q));
            match guard.control {
                Control::Controllable => {
                    // The labels the step lets the controller choose, in the order the game
                    // numbered them, and those it ranges over.
                    let (Choice { labels, .. }, ranges) = choice_of(guard, *target);
                    // The strategy's label; none where it waits or the box has none.
                    let label = chosen
                        .filter(|c| c.choice != 0 && c.choice != WAIT)
                        .and_then(|c| usize::try_from(c.choice).ok())
                        .and_then(|k| labels.get(k.checked_sub(1)?).map(|(key, _)| key.clone()));
                    let label = match &common {
                        Some(None) => None,
                        Some(Some(one)) if labels.iter().any(|(key, _)| key == one) => {
                            Some(one.clone())
                        }
                        _ => label,
                    };
                    if let Some(label) = &label {
                        wanted.insert(label.clone());
                    }
                    for i in 0..outgoing.len() {
                        let serves = key(i)
                            .is_some_and(|k| label.as_ref() == Some(&k) || !ranges.contains(&k));
                        if !is_controllable(i) || serves {
                            follows.push((i, *target));
                        }
                    }
                    ranged.extend(ranges);
                }
                // A plain diamond asks for one move into its target: one the controller
                // already keeps, else the move the strategy takes, whose label is then kept.
                Control::All if matches!(kind, ModalKind::Diamond) => {
                    let pick = {
                        let leads = |i: usize| {
                            outgoing
                                .get(i)
                                .and_then(|t| position_of(t.target(), *target))
                                .is_some_and(&wins)
                        };
                        let kept_already = |i: usize| {
                            !is_controllable(i)
                                || key(i)
                                    .is_some_and(|k| !ranged.contains(&k) || wanted.contains(&k))
                        };
                        let to = chosen.map(|c| c.state);
                        let candidates: Vec<usize> =
                            in_guard.iter().copied().filter(|i| leads(*i)).collect();
                        // The move of the strategy, one the controller already keeps first.
                        let strategys = || {
                            let takes =
                                |i: &usize| outgoing.get(*i).map(|t| t.target().index()) == to;
                            candidates
                                .iter()
                                .copied()
                                .find(|i| takes(i) && kept_already(*i))
                                .or_else(|| candidates.iter().copied().find(takes))
                        };
                        let kept = || candidates.iter().copied().find(|i| kept_already(*i));
                        // Another winning move than the strategy's is as good only where the
                        // target is a closed formula (`<> true`): the play does not come back
                        // to this step. Under an open one (`<> Y` inside `mu Y`) a move that
                        // stays in the winning region can be taken for ever and never arrive.
                        let first = if is_closed(formula, *target, &mut Vec::new()) {
                            kept().or_else(strategys)
                        } else {
                            strategys().or_else(kept)
                        };
                        first.or_else(|| candidates.first().copied())
                    };
                    if let Some(i) = pick {
                        if is_controllable(i)
                            && let Some(k) = key(i)
                        {
                            wanted.insert(k);
                        }
                        follows.push((i, *target));
                    }
                }
                // A plain box: every move it ranges over. A step of the environment asks nothing of
                // the labels the controller keeps; where a move of it lands in its won target,
                // what the target asks is followed. The closed-loop check does not read such an
                // objective and says so.
                Control::All | Control::Environment => {
                    follows.extend(in_guard.into_iter().map(|i| (i, *target)));
                }
            }
        }
        let mut kept: Vec<(usize, Option<usize>)> = Vec::new();
        for (i, t) in outgoing.iter().enumerate() {
            let label = t.label_key();
            if t.is_controllable(plant) && ranged.contains(&label) && !wanted.contains(&label) {
                continue;
            }
            let seeds: Vec<usize> = follows
                .iter()
                .filter(|(j, _)| *j == i)
                .filter_map(|(_, node)| position_of(t.target(), *node))
                .collect();
            let next = state_of(
                t.target(),
                open(seeds),
                &mut states,
                &mut open_at,
                &mut queue,
            );
            kept.push((i, next));
        }
        if moves.len() <= id {
            moves.resize(id + 1, Vec::new());
        }
        if let Some(slot) = moves.get_mut(id) {
            *slot = kept;
        }
    }
    moves.resize(states.len(), Vec::new());
    Core {
        states,
        entry,
        moves,
    }
}

/// Whether the sub-formula at `node` has no free fixpoint variable.
fn is_closed(formula: &Formula, node: NodeId, bound: &mut Vec<FormulaVarId>) -> bool {
    match formula.node(node) {
        Node::True | Node::False | Node::Predicate(_) => true,
        Node::Variable(var) => bound.contains(var),
        Node::Not(inner) | Node::Modal { target: inner, .. } => is_closed(formula, *inner, bound),
        Node::And(left, right) | Node::Or(left, right) => {
            is_closed(formula, *left, bound) && is_closed(formula, *right, bound)
        }
        Node::Mu { var, body } | Node::Nu { var, body } => {
            bound.push(*var);
            let closed = is_closed(formula, *body, bound);
            bound.pop();
            closed
        }
    }
}

/// A state of the assembled controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum At {
    /// Before the lead of this index, on this plant state.
    Lead(usize, PlantState),
    /// A state of the core.
    Core(usize),
    /// Nothing more is asked: the controller follows the plant.
    Free(PlantState),
}

/// A controller state that follows one plant state: the plant state it is on, its name, and
/// the moves it keeps (the index of the plant's transition, the tracked state it leads to).
struct Tracked {
    on: PlantState,
    name: String,
    moves: Vec<(usize, usize)>,
}

/// The most states a controller automaton may have. A plant whose labels have several
/// targets can need a set of tracked states per controller state; past this the mode refuses.
const MAX_CONTROLLER_STATES: usize = 50_000;

/// What [`assemble`] needs of the objective's leading steps: each with the states its rest
/// holds in.
pub(super) struct Leading<'a> {
    pub leads: &'a [Lead],
    /// Per lead: the states in which the formula after it holds.
    pub after: &'a [BitVec<usize, Lsb0>],
}

/// The controller automaton: the leading steps, the core, and the states in which nothing more
/// is asked. `initial` are the plant's initial states the objective holds in.
///
/// SOUNDNESS: nothing here is trusted. The automaton is checked on the plant composed with
/// it ([`super::Context::check_closed_loop`]) and withheld when it fails. Cases and the test
/// that pins them: objective shape × mode × `may_disable_all` in
/// `x1433_every_mode_enforces_the_objective_or_says_it_does_not` (`tests/ctxdsl`).
pub(super) fn assemble(
    plant: &Plant,
    mode: ControllerMode,
    leading: &Leading<'_>,
    core: Option<&Core>,
    initial: &[PlantState],
    may_disable_all: bool,
) -> Result<Plant, ContextError> {
    // mununu#1353 — the controller copies the plant's steps by label id, so it is built over
    // the plant's own labels.
    let mut builder = CltsBuilder::with_label_store(
        plant
            .label_store_builder()
            .map_err(ContextError::Controller)?,
    );
    let overflow = || {
        ContextError::Controller(CltsError::IdOverflow {
            kind: "state",
            value: usize::MAX,
        })
    };
    // First the controller as it follows one plant state at a time (`tracked`): per state,
    // the plant state it is on and the moves it keeps. Then, below, the automaton over labels.
    let mut ids: HashMap<At, usize> = HashMap::new();
    let mut tracked: Vec<Tracked> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<At> = VecDeque::new();

    // Where a plant state is, `from` leads in: the first step still to take, or the core.
    let enter = |from: usize, state: PlantState| -> At {
        for (offset, lead) in leading.leads.iter().enumerate().skip(from) {
            match lead {
                Lead::Step { .. } => return At::Lead(offset, state),
                Lead::OrElse { .. } => {
                    if !leading.after.get(offset).is_some_and(|sat| bit(sat, state)) {
                        return At::Free(state);
                    }
                }
            }
        }
        match core.and_then(|core| core.entry.get(&state)) {
            Some(core_state) => At::Core(*core_state),
            None => At::Free(state),
        }
    };

    let mut state_of = |at: At,
                        tracked: &mut Vec<Tracked>,
                        queue: &mut VecDeque<At>|
     -> Result<usize, ContextError> {
        if let Some(id) = ids.get(&at) {
            return Ok(*id);
        }
        let plant_name = |s: PlantState| plant.state_name(s).unwrap_or("state");
        let (on, wanted) = match at {
            At::Lead(lead, s) => {
                let steps_taken = leading
                    .leads
                    .iter()
                    .take(lead)
                    .filter(|l| matches!(l, Lead::Step { .. }))
                    .count();
                (s, format!("{}__step_{steps_taken}", plant_name(s)))
            }
            At::Core(c) => match core.and_then(|core| core.states.get(c)) {
                Some((s, name)) => (*s, name.clone()),
                None => return Err(overflow()),
            },
            // An objective with no step at all (a state condition): the controller is the plant,
            // under the plant's names.
            At::Free(s) if leading.leads.is_empty() && core.is_none() => {
                (s, plant_name(s).to_owned())
            }
            At::Free(s) => (s, format!("{}__free", plant_name(s))),
        };
        let mut name = wanted.clone();
        let mut n = 2;
        while !names.insert(name.clone()) {
            name = format!("{wanted}_{n}");
            n += 1;
        }
        let id = tracked.len();
        tracked.push(Tracked {
            on,
            name,
            moves: Vec::new(),
        });
        ids.insert(at, id);
        queue.push_back(at);
        Ok(id)
    };

    // The core first, in the plant's order, so a controller with no leading step and no
    // state outside the core is the automaton it always was.
    if let Some(core) = core {
        for c in 0..core.states.len() {
            state_of(At::Core(c), &mut tracked, &mut queue)?;
        }
    }
    let mut starts: Vec<usize> = Vec::new();
    for state in initial {
        let id = state_of(enter(0, *state), &mut tracked, &mut queue)?;
        starts.push(id);
    }
    starts.sort_unstable();
    starts.dedup();

    while let Some(at) = queue.pop_front() {
        let from = state_of(at, &mut tracked, &mut queue)?;
        let (on, kept): (PlantState, Vec<(usize, At)>) = match at {
            At::Free(s) => (
                s,
                plant
                    .outgoing(s)
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (i, At::Free(t.target())))
                    .collect(),
            ),
            At::Core(c) => {
                let Some(core) = core else { continue };
                let Some((s, _)) = core.states.get(c) else {
                    continue;
                };
                let outgoing = plant.outgoing(*s);
                (
                    *s,
                    core.moves
                        .get(c)
                        .into_iter()
                        .flatten()
                        .filter_map(|(i, lands)| {
                            let target = outgoing.get(*i)?.target();
                            Some((*i, lands.map_or(At::Free(target), At::Core)))
                        })
                        .collect(),
                )
            }
            At::Lead(lead, s) => {
                let outgoing = plant.outgoing(s);
                let after = leading.after.get(lead);
                let good = |i: usize| {
                    outgoing
                        .get(i)
                        .is_some_and(|t| after.is_some_and(|sat| bit(sat, t.target())))
                };
                let controllable = matches!(
                    leading.leads.get(lead),
                    Some(Lead::Step {
                        controllable: true,
                        ..
                    })
                );
                let mut kept: Vec<usize> = if controllable {
                    let mut kept: Vec<usize> = outgoing
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| !t.is_controllable(plant))
                        .map(|(i, _)| i)
                        .collect();
                    let all = choices(plant, s);
                    let fine: Vec<&Vec<usize>> = all
                        .iter()
                        .filter(|group| group.iter().all(|i| good(*i)))
                        .collect();
                    let chosen: Vec<&Vec<usize>> = match mode {
                        ControllerMode::Projection | ControllerMode::Permissive => fine,
                        _ => fine.into_iter().take(1).collect(),
                    };
                    // No label is good: where the environment has a move the controller
                    // withholds them all and waits (the ruling of 2026-12-31); with none it
                    // must not stop the plant, unless `may_disable_all`.
                    let waits = outgoing.iter().any(|t| !t.is_controllable(plant));
                    let chosen = if chosen.is_empty() && !waits && !may_disable_all {
                        all.iter().collect()
                    } else {
                        chosen
                    };
                    kept.extend(chosen.into_iter().flatten().copied());
                    kept
                } else {
                    (0..outgoing.len()).collect()
                };
                kept.sort_unstable();
                (
                    s,
                    kept.into_iter()
                        .filter_map(|i| {
                            let target = outgoing.get(i)?.target();
                            let next = if good(i) {
                                enter(lead + 1, target)
                            } else {
                                At::Free(target)
                            };
                            Some((i, next))
                        })
                        .collect(),
                )
            }
        };
        debug_assert_eq!(tracked.get(from).map(|t| t.on), Some(on));
        for (i, next) in kept {
            let to = state_of(next, &mut tracked, &mut queue)?;
            if let Some(state) = tracked.get_mut(from) {
                state.moves.push((i, to));
            }
        }
    }

    // The automaton. A controller sees the plant's labels, not which target of a label was
    // taken, nor which initial state the plant started in. So a state of the automaton is the
    // SET of tracked states the labels seen so far leave possible, and the automaton is
    // deterministic over labels: composed with the plant it is in one state after each run of
    // labels, whatever the plant chose. (With one tracked state per plant state, a label with
    // two targets sent the automaton to both, and the composition paired the plant in one
    // target with the automaton in the other.) Where every label has one target and the plant
    // one initial state, every set has one member and the automaton is the tracked one.
    //
    // In a set, an uncontrollable label is followed from every member. A controllable label
    // is enabled when no member withholds it where its plant state offers it: a member whose
    // plant state does not have the label is not harmed by enabling it.
    let key_of = |state: &Tracked, i: usize| plant.outgoing(state.on).get(i).map(|t| t.label_key());
    let mut set_ids: HashMap<Vec<usize>, StateId<DefaultStateIdx>> = HashMap::new();
    let mut sets: VecDeque<Vec<usize>> = VecDeque::new();
    let mut used: HashSet<String> = tracked.iter().map(|t| t.name.clone()).collect();
    let mut set_state = |set: Vec<usize>,
                         builder: &mut CltsBuilder<DefaultStateIdx, DefaultLabelIdx>,
                         sets: &mut VecDeque<Vec<usize>>|
     -> Result<StateId<DefaultStateIdx>, ContextError> {
        if let Some(id) = set_ids.get(&set) {
            return Ok(*id);
        }
        if set_ids.len() >= MAX_CONTROLLER_STATES {
            return Err(ContextError::Unsupported(format!(
                "the controller needs more than {MAX_CONTROLLER_STATES} states to follow a plant \
                 whose labels have several targets. A mununu limitation: no option changes it"
            )));
        }
        let members: Vec<&Tracked> = set.iter().filter_map(|m| tracked.get(*m)).collect();
        let id = match members.as_slice() {
            [only] => {
                let id = builder
                    .state_with_name(only.name.clone())
                    .ok_or_else(overflow)?;
                let variables = plant.state_variables(only.on);
                builder.with_variables_for_state(id, variables.iter().map(String::as_str));
                // Preserve structured signal valuations (e.g. `grant0 = 1`) onto the
                // controller state — the RTL emitter derives Moore outputs from them, and
                // traces read them.
                if let Some(valuation) = plant.state_valuation(only.on) {
                    builder.with_valuation_for_state(id, valuation.clone());
                }
                id
            }
            // Several plant states are possible: no one state's variables or values hold.
            several => {
                let first = several.first().map_or("state", |t| t.name.as_str());
                let wanted = format!("{first}__or_{}_more", several.len().saturating_sub(1));
                let mut name = wanted.clone();
                let mut n = 2;
                while !used.insert(name.clone()) {
                    name = format!("{wanted}_{n}");
                    n += 1;
                }
                builder.state_with_name(name).ok_or_else(overflow)?
            }
        };
        set_ids.insert(set.clone(), id);
        sets.push_back(set);
        Ok(id)
    };

    // The core first, in the plant's order, so a controller with no leading step and no
    // state outside the core is the automaton it always was (a core state no run reaches
    // included).
    if let Some(core) = core {
        for c in 0..core.states.len() {
            set_state(vec![c], &mut builder, &mut sets)?;
        }
    }
    if !starts.is_empty() {
        let start = set_state(starts, &mut builder, &mut sets)?;
        builder.initial_state_id(start);
    }

    while let Some(set) = sets.pop_front() {
        let from = set_state(set.clone(), &mut builder, &mut sets)?;
        // Per label set, in the order the members keep them: the label ids, whether the
        // controller decides it, and the tracked states it leads to.
        let mut order: Vec<Vec<usize>> = Vec::new();
        let mut by_label: HashMap<Vec<usize>, (usize, usize, Vec<usize>)> = HashMap::new();
        for member in &set {
            let Some(state) = tracked.get(*member) else {
                continue;
            };
            for (i, to) in &state.moves {
                let Some(key) = key_of(state, *i) else {
                    continue;
                };
                let entry = by_label.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    (*member, *i, Vec::new())
                });
                entry.2.push(*to);
            }
        }
        for key in order {
            let Some((member, i, mut targets)) = by_label.remove(&key) else {
                continue;
            };
            let Some(transition) = tracked
                .get(member)
                .and_then(|state| plant.outgoing(state.on).get(i))
            else {
                continue;
            };
            if transition.is_controllable(plant) {
                let withheld_somewhere = set.iter().filter_map(|m| tracked.get(*m)).any(|state| {
                    let offers = plant
                        .outgoing(state.on)
                        .iter()
                        .any(|t| t.label_key() == key);
                    let keeps = state
                        .moves
                        .iter()
                        .any(|(i, _)| key_of(state, *i).as_ref() == Some(&key));
                    offers && !keeps
                });
                if withheld_somewhere {
                    continue;
                }
            }
            targets.sort_unstable();
            targets.dedup();
            let to = set_state(targets, &mut builder, &mut sets)?;
            builder.transition_ids(from, transition.labels(), to);
        }
    }

    // mununu#1353 — the plant's alphabet with its classes: a step the controller disables is
    // still in its alphabet, so composed with the plant it blocks that step.
    builder.declare_alphabet_of(plant);
    builder.build().map_err(ContextError::Controller)
}

/// The states of `winning` the core of a controller can be in: what the objective's leading
/// steps can reach from `initial`, closed under the plant's moves inside `winning`. An
/// over-approximation is harmless (an unreachable controller state).
pub(super) fn core_states(
    plant: &Plant,
    leading: &Leading<'_>,
    winning: &BitVec<usize, Lsb0>,
    initial: &[PlantState],
) -> BitVec<usize, Lsb0> {
    let mut now: HashSet<PlantState> = initial.iter().copied().collect();
    for (offset, lead) in leading.leads.iter().enumerate() {
        let after = leading.after.get(offset);
        let holds = |s: PlantState| after.is_some_and(|sat| bit(sat, s));
        now = match lead {
            Lead::OrElse { .. } => now.into_iter().filter(|s| holds(*s)).collect(),
            Lead::Step { .. } => now
                .into_iter()
                .flat_map(|s| plant.outgoing(s).iter().map(|t| t.target()))
                .filter(|s| holds(*s))
                .collect(),
        };
    }
    let mut reached = BitVec::<usize, Lsb0>::repeat(false, plant.state_count());
    let mut queue: VecDeque<PlantState> = VecDeque::new();
    for state in now {
        if bit(winning, state) && !bit(&reached, state) {
            reached.set(state.index(), true);
            queue.push_back(state);
        }
    }
    while let Some(state) = queue.pop_front() {
        for transition in plant.outgoing(state) {
            let target = transition.target();
            if bit(winning, target) && !bit(&reached, target) {
                reached.set(target.index(), true);
                queue.push_back(target);
            }
        }
    }
    reached
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mu_calculus::parser::parse;

    /// mununu#1470 — what is taken off the front of an objective before a mode builds its
    /// part: a leading state condition, a leading unrestricted box. A fixpoint, a box that
    /// names labels and a conjunction of two temporal parts are where the core starts.
    #[test]
    fn x1470_the_leading_steps_of_an_objective_are_peeled_down_to_its_core() {
        let c = "[(ctrl = controllable)]";
        let shape = |body: &str| -> (Vec<&'static str>, bool) {
            let formula = parse(&body.replace("C ", &format!("{c} ")))
                .unwrap_or_else(|e| panic!("{body}: {e:?}"));
            let (leads, core) = peel(&formula);
            (
                leads
                    .iter()
                    .map(|lead| match lead {
                        Lead::Step {
                            controllable: true, ..
                        } => "step",
                        Lead::Step {
                            controllable: false,
                            ..
                        } => "plain-step",
                        Lead::OrElse { .. } => "or-else",
                    })
                    .collect(),
                core == formula.root(),
            )
        };
        for (body, leads) in [
            ("b", vec![]),
            ("C b", vec!["step"]),
            ("C (C b)", vec!["step", "step"]),
            ("[] b", vec!["plain-step"]),
            ("a && (nu X. (b && C X))", vec![]),
            ("a || (mu X. (b || (C X && <> true)))", vec!["or-else"]),
            ("C (a || (C b))", vec!["step", "or-else", "step"]),
            ("nu X. (b && C X)", vec![]),
            ("[(labels = {go}, ctrl = controllable)] b", vec![]),
            ("(nu X. (b && C X)) && (mu Y. (a || C Y))", vec![]),
            ("<> b", vec![]),
        ] {
            let (found, core_is_root) = shape(body);
            assert_eq!(found, leads, "{body}");
            // The core is the whole objective exactly when nothing leads it but a dropped
            // conjunct.
            assert_eq!(
                core_is_root,
                leads.is_empty() && !body.starts_with("a && "),
                "{body}"
            );
        }
    }
}

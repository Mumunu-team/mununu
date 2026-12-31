//! Diagnostics and reachability helpers for controller synthesis.
//!
//! This submodule centralises common logic for:
//! - computing the set of reachable satisfying states (BFS),
//! - building diagnostics for unrealizable controllers, and
//! - enriching diagnostics when some initial states are excluded.

use std::collections::{HashMap, VecDeque};

use bitvec::prelude::{BitVec, Lsb0};

use crate::clts::{Clts, CltsBuilder, DefaultLabelIdx, DefaultStateIdx, StateId};
use crate::mu_calculus::{Control, Formula, Node};

use super::{
    Context, ContextError, ControllerDiagnostics, ControllerSynthesis, ControllerSynthesisOptions,
    ProofObligation,
};

use super::CounterExampleExplorer;

/// Result of a breadth-first search over the satisfying region of a CLTS.
#[derive(Debug)]
pub(crate) struct BfsReachability {
    /// Bitset of reachable states that satisfy the requested specification.
    pub visited: BitVec<usize, Lsb0>,
    /// Predecessor relation used to reconstruct counterexample traces.
    pub parent: HashMap<StateId<DefaultStateIdx>, StateId<DefaultStateIdx>>,
    /// Initial states that do *not* satisfy the specification.
    pub violating_initials: Vec<StateId<DefaultStateIdx>>,
}

/// Runs a breadth-first search from all satisfying initial states of `clts`,
/// restricted to states whose bit in `keep_bits` is set.
///
/// Returns:
/// - `visited`: bitset of reachable satisfying states,
/// - `parent`: predecessor relation for reconstructing paths,
/// - `violating_initials`: initial states that do not satisfy the specification.
pub(crate) fn bfs_reachable_states(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    keep_bits: &BitVec<usize, Lsb0>,
) -> BfsReachability {
    let mut visited = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
    let mut queue = VecDeque::new();
    let mut parent: HashMap<StateId<DefaultStateIdx>, StateId<DefaultStateIdx>> = HashMap::new();
    let mut violating_initials = Vec::new();

    // Seed BFS with satisfying initial states and collect violating initials.
    for initial in clts.initial_states() {
        if keep_bits.get(initial.index()).is_some_and(|bit| *bit) {
            visited.set(initial.index(), true);
            queue.push_back(*initial);
        } else {
            violating_initials.push(*initial);
        }
    }

    // Standard BFS restricted to states satisfying `keep_bits`.
    while let Some(state) = queue.pop_front() {
        for transition in clts.outgoing(state) {
            let target = transition.target();
            if keep_bits.get(target.index()).is_some_and(|bit| *bit)
                && !visited.get(target.index()).is_some_and(|bit| *bit)
            {
                parent.insert(target, state);
                visited.set(target.index(), true);
                queue.push_back(target);
            }
        }
    }

    BfsReachability {
        visited,
        parent,
        violating_initials,
    }
}

/// The note an unrealizable result carries when the formula could not have asked the controller
/// to withhold anything (mununu#1412): no modality of it is the controllable box, and the plant
/// has moves a controller could withhold. Such a formula is evaluated on the plant as written
/// (its `[]` ranges over every move), so "unrealizable" there means "the plant does not satisfy
/// it", and the user needs to be told which syntax states a game.
pub(crate) fn no_controllable_step_note() -> String {
    format!(
        "The formula restricts no controllable move: no step of it is the controllable box, so \
         its `[]` ranges over every move of the plant and nothing is withheld. This answer says \
         the plant as it stands does not satisfy the formula, not that no controller exists. \
         To ask whether a controller can keep it by withholding controllable labels, write the \
         step as `[(ctrl = controllable)] X`, e.g. `nu X. (safe && [(ctrl = controllable)] X)`. \
         An `ltl` body is read that way for {}; for any other `ltl` shape synthesis gives no \
         answer.",
        crate::ltl::universal::GAME_SHAPES
    )
}

/// What is said of a trace shown with a result that carries [`no_controllable_step_note`].
pub(crate) const PLANT_PATH_NOTE: &str = "The trace and strategy shown with this result are a path of the plant that violates the \
     formula as written. They take moves the plant declares controllable, so they are not a \
     strategy of the environment against a controller.";

/// No modality of `formula` is the controllable (or environment) box or diamond.
fn restricts_no_controllable_move(formula: &Formula) -> bool {
    !formula.nodes().iter().any(
        |node| matches!(node, Node::Modal { guard, .. } if !matches!(guard.control, Control::All)),
    )
}

/// The plant has a move a controller could withhold.
fn has_controllable_move(clts: &Clts<DefaultStateIdx, DefaultLabelIdx>) -> bool {
    clts.states()
        .any(|state| clts.outgoing(state).iter().any(|t| t.is_controllable(clts)))
}

/// Builds a `ControllerSynthesis` for the case where no initial state satisfies
/// the specification (i.e., the controller is unrealizable).
pub(crate) fn build_unrealizable_initials_synthesis(
    ctx: &Context,
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    formula: &Formula,
    keep_bits: &BitVec<usize, Lsb0>,
    violating_initials: &[StateId<DefaultStateIdx>],
    options: &ControllerSynthesisOptions<'_>,
) -> Result<ControllerSynthesis, ContextError> {
    let mut diagnostics = ControllerDiagnostics::default();
    let proof_obligations_enabled = options
        .diagnostics
        .is_none_or(|diag| diag.proof_obligations);

    let builder = CltsBuilder::with_label_store(ctx.label_store.clone());
    let controller = builder.build().map_err(ContextError::Controller)?;

    let violating_names: Vec<String> = violating_initials
        .iter()
        .filter_map(|state| clts.state_name(*state))
        .map(|name| name.to_owned())
        .collect();

    diagnostics.violating_initials = violating_names.clone();
    if !violating_names.is_empty() {
        diagnostics.messages.push(format!(
            "Controller unrealizable: initial state(s) {} do not satisfy the specification.",
            violating_names.join(", ")
        ));
        if proof_obligations_enabled {
            diagnostics.proof_obligations = violating_names
                .iter()
                .map(|state| ProofObligation {
                    state: state.clone(),
                    detail: Some(
                        "Initial state violates the specification and cannot be controlled."
                            .to_owned(),
                    ),
                })
                .collect();
        }
        if options.diagnostics.is_some_and(|diag| diag.counterexample) {
            if let Some(first) = violating_names.first() {
                diagnostics.counterexample_trace = Some(vec![first.clone()]);
            }
            diagnostics.counterstrategy_traces = violating_names
                .iter()
                .map(|name| vec![name.clone()])
                .collect();
            let explorer = CounterExampleExplorer::build(violating_initials, clts, keep_bits);

            // Generate lasso traces (prefix + cycle) for liveness counterexamples
            for &start in &explorer.starts {
                let lasso = explorer.lasso_from(start, clts);
                if !lasso.cycle.is_empty() {
                    diagnostics.lasso_traces.push(lasso);
                }
            }

            diagnostics.counterstrategy = Some(explorer.strategy(clts));
        } else if let Some(first) = violating_names.first() {
            diagnostics.counterexample_trace = Some(vec![first.clone()]);
        }
    } else {
        diagnostics.messages.push(
            "Controller unrealizable: no initial state satisfies the specification.".to_owned(),
        );
        if proof_obligations_enabled {
            diagnostics.proof_obligations.push(ProofObligation {
                state: "initial_states".to_owned(),
                detail: Some("No initial state satisfies the requested specification.".to_owned()),
            });
        }
    }

    if restricts_no_controllable_move(formula) && has_controllable_move(clts) {
        let note = no_controllable_step_note();
        // The same, typed, for the run-level verdict: what this `violated` is about.
        diagnostics.notes.push(super::SynthesisNote::scope(
            super::NOTE_NO_CONTROLLABLE_STEP,
            "the formula restricts no controllable move, so the answer says that the plant as \
             it stands does not satisfy it, not that no controller exists; write the step as \
             `[(ctrl = controllable)] X` to ask about a controller",
            &note,
        ));
        diagnostics.messages.push(note);
        if options.diagnostics.is_some_and(|diag| diag.counterexample) {
            diagnostics.messages.push(PLANT_PATH_NOTE.to_owned());
        }
    }

    Ok(ControllerSynthesis {
        controller,
        not_decided: None,
        withheld: false,
        realizable: false,
        diagnostics,
    })
}

/// Enriches diagnostics for the case where some initial states are excluded from
/// the controller even though the specification is realizable.
pub(crate) fn enrich_diagnostics_for_excluded_initials(
    diagnostics: &mut ControllerDiagnostics,
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    keep_bits: &BitVec<usize, Lsb0>,
    violating_initials: &[StateId<DefaultStateIdx>],
    options: &ControllerSynthesisOptions<'_>,
    proof_obligations_enabled: bool,
) {
    if violating_initials.is_empty() {
        return;
    }

    let counterexample_enabled = options.diagnostics.is_some_and(|diag| diag.counterexample);
    let explorer = if counterexample_enabled {
        Some(CounterExampleExplorer::build(
            violating_initials,
            clts,
            keep_bits,
        ))
    } else {
        None
    };

    let names: Vec<String> = violating_initials
        .iter()
        .map(|state| clts.state_name(*state).unwrap_or("state").to_owned())
        .collect();
    diagnostics.violating_initials = names.clone();
    if proof_obligations_enabled {
        diagnostics
            .proof_obligations
            .extend(names.iter().map(|name| ProofObligation {
                state: name.clone(),
                detail: Some("Initial state excluded from controller; provide environment strategy or relax specification.".to_owned()),
            }));
    }
    diagnostics.messages.push(format!(
        "Initial state(s) excluded from controller: {}.",
        names.join(", ")
    ));

    if let Some(explorer) = explorer {
        let (trace, mut counter_paths) = explorer.minimal_traces(clts, keep_bits);
        if let Some(limit) = options.diagnostics.and_then(|diag| diag.max_counter_traces) {
            counter_paths.truncate(limit);
        }
        diagnostics.counterexample_trace = Some(trace);
        diagnostics.counterstrategy_traces = counter_paths;

        // Generate lasso traces (prefix + cycle) for liveness counterexamples
        for &start in &explorer.starts {
            let lasso = explorer.lasso_from(start, clts);
            if !lasso.cycle.is_empty() {
                diagnostics.lasso_traces.push(lasso);
            }
        }

        diagnostics.counterstrategy = Some(explorer.strategy(clts));
    } else if let Some(first) = names.first() {
        diagnostics
            .counterexample_trace
            .get_or_insert_with(|| vec![first.clone()]);
    }
}

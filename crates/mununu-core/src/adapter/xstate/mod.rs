//! XState / Statecharts adapter.
//!
//! Translates XState v5 JSON machine definitions into CTXDSL via the
//! explicit-automaton encoding path. Supports:
//! - Simple, compound (hierarchical), and parallel states
//! - Events as labeled transitions with optional guards
//! - Context variables with a finite range, driven by the machine's `assign` actions
//!   (mununu#1375, [`assign`]): folded into the one region that assigns or tests the
//!   variable, its own automaton behind shared `set_` labels when several regions do, and
//!   free (any value at any step) when a write cannot be read
//! - The regions of a parallel state, and the variable automata, in one interleaving
//!   composition: one event per step (mununu#1362)
//! - Mununu annotations for controllability and properties

pub mod assign;
pub mod ast;
pub mod emit_controller;
pub mod flatten;

use super::ir::*;
use super::{
    AdapterError, AdapterErrorKind, AdapterOptions, AdapterOutput, AdapterWarning, FormatAdapter,
    SourceFormat, SourceInfo, WarningKind,
};
use ast::{ContextValue, MununuAnnotations, XStateMachine};
use flatten::FlatRegion;
use std::collections::HashSet;

/// XState adapter implementing [`FormatAdapter`].
pub struct XStateAdapter;

impl FormatAdapter for XStateAdapter {
    fn detect(content: &str) -> bool {
        // XState JSON: must be a JSON object with "states" key and either "initial" or "id"
        let trimmed = content.trim_start();
        if !trimmed.starts_with('{') {
            return false;
        }
        // Quick heuristic before full parse
        trimmed.contains("\"states\"")
            && (trimmed.contains("\"initial\"") || trimmed.contains("\"id\""))
    }

    fn translate(content: &str, options: &AdapterOptions) -> Result<AdapterOutput, AdapterError> {
        let machine: XStateMachine = serde_json::from_str(content).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!("XState JSON parse error: {e}"),
            location: None,
        })?;

        let mut warnings = Vec::new();
        let ir = to_ir(&machine, options, &mut warnings)?;

        let result = super::emit::emit(&ir).map_err(|e| AdapterError {
            kind: AdapterErrorKind::EmitError,
            message: format!("CTXDSL emission failed: {e}"),
            location: None,
        })?;

        let property_count = ir.properties.len();
        let signal_count = count_events(&machine);

        Ok(AdapterOutput {
            sidecars: Vec::new(),
            ctxdsl: result.ctxdsl,
            warnings,
            source_info: SourceInfo {
                format: SourceFormat::XState,
                title: machine.id.clone(),
                signal_count,
                state_count: result.state_count,
                property_count,
            },
            state_valuations: Default::default(),
            transition_observations: Default::default(),
            partition_summary: None,
        })
    }
}

/// Convert an XState machine to the shared AdapterIR.
fn to_ir(
    machine: &XStateMachine,
    options: &AdapterOptions,
    warnings: &mut Vec<AdapterWarning>,
) -> Result<AdapterIR, AdapterError> {
    let machine_id = machine
        .id
        .as_deref()
        .or(options.context_name.as_deref())
        .unwrap_or("xstate_machine");

    // Flatten hierarchy
    let flat = flatten::flatten_machine(&machine.states, machine.initial.as_deref(), machine_id);

    if flat.regions.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::IrConsistencyError,
            message: "XState machine has no states".to_string(),
            location: None,
        });
    }

    // Determine controllability from annotations and options
    let annotations = machine.mununu.as_ref();
    let controllable_events = build_controllable_set(annotations, options);
    let uncontrollable_events = build_uncontrollable_set(annotations);

    // Build automata from flat regions.
    // Track which labels have been claimed as controllable to avoid duplicates
    // across composed automata (CTXDSL requires each controllable label to be
    // claimed by exactly one automaton).
    let mut claimed_controllable: HashSet<String> = HashSet::new();
    let mut automata = Vec::new();
    // mununu#1375 — how each context variable is modelled, from every write and test of it.
    let domains = assign::domains(machine, annotations, options);
    let modes = assign::modes(machine, &flat.regions, &domains);
    for (index, region) in flat.regions.iter().enumerate() {
        let aut = build_automaton_from_region(
            region,
            index,
            &domains,
            &modes,
            &controllable_events,
            &uncontrollable_events,
            &mut claimed_controllable,
            warnings,
        );
        automata.push(aut);
    }
    ignore_shared_events_where_a_region_has_no_transition(&mut automata);

    // Build variable automata for bounded context variables
    build_variable_automata(
        machine,
        &flat.regions,
        &domains,
        &modes,
        &mut automata,
        warnings,
    );

    // Build compositions (if multiple regions from parallel states).
    //
    // mununu#1362 — the regions of a parallel state interleave: a statechart takes one event
    // at a time, the regions that have a transition on it move together and the others stay.
    // That is the asynchronous composition (a label two members share fires in both, a label
    // one member owns moves that member alone). The synchronous one, which this adapter
    // emitted before, moves every member at every step: two regions with no event in common
    // had only joint steps, and a region waiting for an event the other did not offer froze
    // the whole machine.
    let compositions = if automata.len() > 1 {
        let members: Vec<String> = automata.iter().map(|a| a.name.clone()).collect();
        vec![CompositionSpec::Asynchronous {
            name: format!("{machine_id}_system"),
            members,
        }]
    } else {
        vec![]
    };

    // Build properties from annotations
    let properties = build_properties(annotations)?;

    // Build controller spec
    let controller = build_controller(annotations, &automata, &compositions);

    Ok(AdapterIR {
        metadata: Metadata {
            title: machine_id.to_string(),
            source_format: SourceFormat::XState,
            description: Some(format!("Translated from XState machine '{machine_id}'")),
            game_semantics: None,
            known_status: None,
        },
        signals: vec![],
        automata,
        compositions,
        properties,
        controller,
    })
}

/// Build an `AutomatonSpec` from a flattened region.
///
/// mununu#1375 — the variables folded into this region ([`assign::Mode::Folded`]) multiply its
/// states: `<state>_<var>_<value>` for every value, with the valuation on the state so that a
/// formula's `<var>_<value>` and the bare `<state>` both still name the states they did. A
/// transition exists from the valuations its guard holds at (a guard on a folded variable is
/// no label any more), and goes to the valuation its `assign`s leave. An `assign` to a shared
/// variable is a `set_<var>_<value>` label on the transition.
#[allow(clippy::too_many_arguments)]
fn build_automaton_from_region(
    region: &FlatRegion,
    index: usize,
    domains: &std::collections::BTreeMap<String, assign::Domain>,
    modes: &std::collections::BTreeMap<String, assign::Mode>,
    controllable: &HashSet<String>,
    uncontrollable: &HashSet<String>,
    claimed_controllable: &mut HashSet<String>,
    warnings: &mut Vec<AdapterWarning>,
) -> AutomatonSpec {
    use std::collections::BTreeMap;
    // The folded variables, in name order, and every valuation of them (one empty valuation
    // when there is none: the region is then built exactly as before).
    let folded: Vec<&String> = modes
        .iter()
        .filter(|(_, m)| **m == assign::Mode::Folded(index))
        .map(|(v, _)| v)
        .collect();
    let mut valuations: Vec<BTreeMap<String, String>> = vec![BTreeMap::new()];
    for var in &folded {
        let values = domains
            .get(*var)
            .map(|d| d.values.as_slice())
            .unwrap_or(&[]);
        valuations = valuations
            .into_iter()
            .flat_map(|rho| {
                values.iter().map(move |value| {
                    let mut next = rho.clone();
                    next.insert((*var).clone(), value.clone());
                    next
                })
            })
            .collect();
    }
    let name_at = |state: &str, rho: &BTreeMap<String, String>| -> String {
        let mut name = state.to_string();
        for (var, value) in rho {
            name.push_str(&format!("_{var}_{value}"));
        }
        name
    };
    let starts_at = |rho: &BTreeMap<String, String>| {
        rho.iter()
            .all(|(var, value)| domains.get(var).is_some_and(|d| d.initial == *value))
    };

    let mut states: Vec<StateSpec> = Vec::new();
    for s in &region.states {
        for rho in &valuations {
            states.push(StateSpec {
                name: name_at(&s.name, rho),
                is_initial: s.is_initial && starts_at(rho),
                valuations: (!rho.is_empty()).then(|| rho.clone()),
                three_valued: None,
            });
        }
    }

    let mut transitions: Vec<TransitionSpec> = Vec::new();
    for t in &region.transitions {
        let bound = t
            .guard
            .as_deref()
            .and_then(|g| assign::guard_binding(g, domains))
            .filter(|(var, _)| folded.contains(&var));
        let writes = assign::writes_of(&t.actions, domains);
        for rho in &valuations {
            let mut labels = vec![t.event.clone()];
            match (&t.guard, &bound) {
                // A guard on a folded variable: the transition exists only where it holds.
                (_, Some((var, value))) => {
                    if rho.get(var) != Some(value) {
                        continue;
                    }
                }
                // Any other guard is a label for synchronisation, as before.
                (Some(guard), None) => labels.push(format!("test_{guard}")),
                (None, None) => {}
            }
            let mut next = rho.clone();
            for (var, value) in &writes.constants {
                match modes.get(var) {
                    Some(assign::Mode::Folded(r)) if *r == index => {
                        next.insert(var.clone(), value.clone());
                    }
                    Some(assign::Mode::Shared(_)) => labels.push(format!("set_{var}_{value}")),
                    // A free variable's writes are not modelled: it takes any value anyway.
                    _ => {}
                }
            }
            transitions.push(TransitionSpec {
                source: name_at(&t.source, rho),
                target: name_at(&t.target, &next),
                labels,
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            });
        }
    }

    // Collect all events used in this region
    let region_events: HashSet<String> =
        region.transitions.iter().map(|t| t.event.clone()).collect();

    // Classify controllability — only claim labels not yet claimed by another automaton
    // In name order (mununu#1307): the set is hashed, and the block it becomes is text.
    let mut controllable_labels: Vec<String> = region_events
        .iter()
        .filter(|e| controllable.contains(e.as_str()) && !claimed_controllable.contains(e.as_str()))
        .cloned()
        .collect();
    controllable_labels.sort();
    for label in &controllable_labels {
        claimed_controllable.insert(label.clone());
    }

    // Warn about events with no controllability classification, in name order
    let mut unclassified: Vec<&String> = region_events.iter().collect();
    unclassified.sort();
    for event in unclassified {
        if !controllable.contains(event) && !uncontrollable.contains(event) {
            warnings.push(AdapterWarning {
                kind: WarningKind::NeutralControllability,
                message: format!(
                    "Event '{event}' has no controllability annotation; defaulting to uncontrollable"
                ),
                location: None,
            });
        }
    }

    AutomatonSpec {
        name: region.name.clone(),
        states,
        transitions,
        controllable_labels,
        internal_labels: vec![],
    }
}

/// mununu#1362 — a statechart region that has no transition on an event in its current state
/// ignores the event; the other regions still take it. In the composition a label two members
/// share fires only when both can take it, so a region that names the event somewhere and not
/// in this state would block it for every region. Each such state gets a self-loop on the
/// event. Only events more than one region names need it: an event one region owns moves that
/// region alone already.
///
/// SOUNDNESS: for a state whose transitions on the event are all unguarded the self-loop is
/// absent (the region moves, it does not ignore). Where every transition on the event carries
/// a guard that is a label (an opaque name, or a test of a variable that is not folded into
/// the region, mununu#1375), the guard may be false, so the self-loop is added
/// beside the guarded transitions: an over-approximation of the machine's steps (the region
/// may be modelled as ignoring an event it would have taken). Sound for a safety property;
/// pinned by `x1362_a_region_ignores_a_shared_event_it_has_no_transition_on`.
fn ignore_shared_events_where_a_region_has_no_transition(regions: &mut [AutomatonSpec]) {
    use std::collections::{BTreeMap, BTreeSet};
    // The event of a region transition is its first label; a guard follows as `test_<guard>`.
    let event_of = |t: &TransitionSpec| t.labels.first().cloned();
    let mut named_by: BTreeMap<String, usize> = BTreeMap::new();
    for region in regions.iter() {
        let events: BTreeSet<String> = region.transitions.iter().filter_map(event_of).collect();
        for event in events {
            *named_by.entry(event).or_default() += 1;
        }
    }
    for region in regions.iter_mut() {
        let events: BTreeSet<String> = region.transitions.iter().filter_map(event_of).collect();
        let mut ignored = Vec::new();
        for event in events
            .iter()
            .filter(|e| named_by.get(*e).copied().unwrap_or(0) > 1)
        {
            for state in &region.states {
                // Unguarded: the event with no `test_` label beside it (a `set_` label of a
                // shared variable is an effect, not a condition).
                let takes_it_unguarded = region.transitions.iter().any(|t| {
                    t.source == state.name
                        && t.labels.first() == Some(event)
                        && !t.labels[1..].iter().any(|l| l.starts_with("test_"))
                });
                if !takes_it_unguarded {
                    ignored.push(TransitionSpec {
                        source: state.name.clone(),
                        target: state.name.clone(),
                        labels: vec![event.clone()],
                        modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,
                        additional_targets: Vec::new(),
                    });
                }
            }
        }
        region.transitions.extend(ignored);
    }
}

/// Build the automata of the context variables that are not folded into a region, and say
/// what the model does with each variable it cannot carry exactly (mununu#1375).
fn build_variable_automata(
    machine: &XStateMachine,
    regions: &[FlatRegion],
    domains: &std::collections::BTreeMap<String, assign::Domain>,
    modes: &std::collections::BTreeMap<String, assign::Mode>,
    automata: &mut Vec<AutomatonSpec>,
    warnings: &mut Vec<AdapterWarning>,
) {
    for (var_name, value) in &machine.context {
        let Some(domain) = domains.get(var_name) else {
            match value {
                // mununu#1106 item 4 — the remedy names the one route that exists (the
                // `__mununu.bounds` annotation; no CLI verb or API field sets
                // `AdapterOptions::variable_bounds` for XState) and says what skipping
                // does: the variable is absent from the model. Its guards are opaque
                // names (`test_<guard>` labels), so transitions keep firing as if the
                // guard could hold; a property that reads the variable has nothing to
                // bind to.
                ContextValue::Number(_) => warnings.push(AdapterWarning {
                    kind: WarningKind::ApproximateTranslation,
                    message: format!(
                        "context variable '{var_name}' is numeric with no bounds, so it is \
                         left out of the model: transitions guarded on it still fire (a \
                         guard is an opaque name here), and no property can read it. Give \
                         it a range in the machine's annotation block: \"__mununu\": {{ \
                         \"bounds\": {{ \"{var_name}\": [lo, hi] }} }}"
                    ),
                    location: None,
                }),
                ContextValue::String(_) => warnings.push(AdapterWarning {
                    kind: WarningKind::UnsupportedConstruct,
                    message: crate::adapter::owner::mununu_limitation(
                        &format!(
                            "Context variable '{var_name}' is a string; the model drops string \
                             context variables"
                        ),
                        None,
                    ),
                    location: None,
                }),
                // A boolean always has a range.
                ContextValue::Bool(_) => {}
            }
            continue;
        };
        match modes.get(var_name) {
            // Part of a region's states: no automaton of its own.
            Some(assign::Mode::Folded(_)) => {}
            Some(assign::Mode::Constant) => {
                automata.push(driven_variable_automaton(var_name, domain, &[]));
            }
            Some(assign::Mode::Shared(by)) => {
                let uses = shared_variable_uses(var_name, regions, domains);
                automata.push(driven_variable_automaton(var_name, domain, &uses));
                let names: Vec<&str> = by
                    .iter()
                    .filter_map(|i| regions.get(*i).map(|r| r.name.as_str()))
                    .collect();
                warnings.push(shared_variable_warning(var_name, &names));
            }
            Some(assign::Mode::Free(why)) => {
                automata.push(free_variable_automaton(var_name, value, domain));
                warnings.push(free_variable_warning(var_name, why));
            }
            // `modes` has every key of `domains`; a variable with a range and no mode would be
            // a defect of `assign::modes`, and free is the sound reading of it.
            None => {
                automata.push(free_variable_automaton(var_name, value, domain));
                warnings.push(free_variable_warning(var_name, "its writes were not read"));
            }
        }
    }
}

/// The free automaton of a variable with the values of `domain`.
fn free_variable_automaton(
    name: &str,
    value: &ContextValue,
    domain: &assign::Domain,
) -> AutomatonSpec {
    if let ContextValue::Bool(initial) = value {
        return create_bool_variable_automaton(name, *initial);
    }
    // `assign::domains` writes every value of a number's domain from an `i64`.
    let as_int = |s: &String| {
        s.parse::<i64>()
            .expect("a number's domain holds the text of integers")
    };
    let initial = as_int(&domain.initial);
    let lo = domain.values.first().map_or(initial, as_int);
    let hi = domain.values.last().map_or(initial, as_int);
    create_int_variable_automaton(name, lo, hi, initial)
}

/// How one region transition uses a shared variable: the value its guard tests, if its guard
/// is a test of the variable, and the value it assigns.
type SharedUse = (Option<String>, String);

/// Every (tested value, assigned value) pair the regions' transitions use on `var`.
fn shared_variable_uses(
    var: &str,
    regions: &[FlatRegion],
    domains: &std::collections::BTreeMap<String, assign::Domain>,
) -> Vec<SharedUse> {
    let mut uses: std::collections::BTreeSet<SharedUse> = std::collections::BTreeSet::new();
    for region in regions {
        for t in &region.transitions {
            let Some(set) = assign::writes_of(&t.actions, domains).constants.remove(var) else {
                continue;
            };
            let tested = t
                .guard
                .as_deref()
                .and_then(|g| assign::guard_binding(g, domains))
                .filter(|(v, _)| v == var)
                .map(|(_, value)| value);
            uses.insert((tested, set));
        }
    }
    uses.into_iter().collect()
}

/// mununu#1375 — the automaton of a variable the machine drives and no single region owns:
/// one state per value, a `test_` self-loop per value, and the writes the regions make —
/// `set_<var>_<b>` from every value for an unguarded write, and one joint
/// `test_<var>_<a>, set_<var>_<b>` step from `a` to `b` for a write under a test of the same
/// variable (a region transition that carries both labels pairs only with a step that is
/// both). With no use the variable is constant. No `set_` label fires on its own: each is on
/// a region's transition, so the composition takes it only with that transition.
fn driven_variable_automaton(
    name: &str,
    domain: &assign::Domain,
    uses: &[SharedUse],
) -> AutomatonSpec {
    let state = |value: &str| format!("{name}_{value}");
    let step = |source: &str, target: &str, labels: Vec<String>| TransitionSpec {
        source: state(source),
        target: state(target),
        labels,
        modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,
        additional_targets: Vec::new(),
    };
    let mut transitions = Vec::new();
    for (tested, set) in uses {
        match tested {
            None => {
                for source in &domain.values {
                    transitions.push(step(source, set, vec![format!("set_{name}_{set}")]));
                }
            }
            Some(tested) => transitions.push(step(
                tested,
                set,
                vec![format!("test_{name}_{tested}"), format!("set_{name}_{set}")],
            )),
        }
    }
    let mut tests = Vec::new();
    for value in &domain.values {
        let label = format!("test_{name}_{value}");
        transitions.push(step(value, value, vec![label.clone()]));
        tests.push(label);
    }
    AutomatonSpec {
        name: format!("Var_{name}"),
        states: domain
            .values
            .iter()
            .map(|value| StateSpec {
                name: state(value),
                is_initial: *value == domain.initial,
                valuations: None,
                three_valued: None,
            })
            .collect(),
        transitions,
        // As for a free variable: the `test_` labels are this automaton's, the `set_` labels
        // nobody's.
        controllable_labels: tests,
        internal_labels: vec![],
    }
}

/// mununu#1375 — a variable more than one region assigns or tests is exact, and its writes
/// cost the controller the events that make them.
fn shared_variable_warning(name: &str, regions: &[&str]) -> AdapterWarning {
    AdapterWarning {
        kind: WarningKind::ApproximateTranslation,
        message: format!(
            "context variable '{name}' is assigned or tested by more than one region ({}), so \
             it is an automaton of its own and each `assign` to it is a `set_{name}_<value>` \
             label shared with that automaton. Its values are exact. A step that carries a \
             label two automata share is not a controller's to withhold, so an event that \
             assigns '{name}' is uncontrollable in the composition whatever its annotation: \
             a controller that exists is valid, and \"no controller\" may be due to this.",
            regions.join(", ")
        ),
        location: None,
    }
}

/// What the model does with a context variable it cannot follow: `why` is the write the
/// adapter could not read ([`assign::Mode::Free`]). In the interleaving composition the
/// variable's `set_` labels fire on their own, at any step.
///
/// SOUNDNESS: an over-approximation of the variable's values. The `set_` labels are
/// uncontrollable, so a synthesised controller cannot choose the value and must win for every
/// one; a property that holds on every path holds for the machine, and a violation may use a
/// value the machine never assigns. Pinned by
/// `x1375_every_way_a_variable_is_written_has_a_mode`.
fn free_variable_warning(name: &str, why: &str) -> AdapterWarning {
    AdapterWarning {
        kind: WarningKind::ApproximateTranslation,
        message: format!(
            "{}. A property that holds on every path holds for the machine; a violation may \
             rest on a value the machine never assigns.",
            crate::adapter::owner::mununu_limitation(
                &format!(
                    "context variable '{name}' is modelled as free (it may change to any value \
                     of its range at any step, and no controller chooses it): {why}"
                ),
                None,
            )
        ),
        location: None,
    }
}

/// Create a boolean variable automaton (2 states: true/false).
fn create_bool_variable_automaton(name: &str, initial: bool) -> AutomatonSpec {
    let true_state = format!("{name}_true");
    let false_state = format!("{name}_false");
    let set_true = format!("set_{name}_true");
    let set_false = format!("set_{name}_false");
    let test_true = format!("test_{name}_true");
    let test_false = format!("test_{name}_false");

    AutomatonSpec {
        name: format!("Var_{name}"),
        states: vec![
            StateSpec {
                name: true_state.clone(),
                is_initial: initial,
                valuations: None,
                three_valued: None,
            },
            StateSpec {
                name: false_state.clone(),
                is_initial: !initial,
                valuations: None,
                three_valued: None,
            },
        ],
        transitions: vec![
            // set transitions
            TransitionSpec {
                source: false_state.clone(),
                target: true_state.clone(),
                labels: vec![set_true.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
            TransitionSpec {
                source: true_state.clone(),
                target: true_state.clone(),
                labels: vec![set_true.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
            TransitionSpec {
                source: true_state.clone(),
                target: false_state.clone(),
                labels: vec![set_false.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
            TransitionSpec {
                source: false_state.clone(),
                target: false_state.clone(),
                labels: vec![set_false.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
            // test transitions (self-loops)
            TransitionSpec {
                source: true_state.clone(),
                target: true_state.clone(),
                labels: vec![test_true.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
            TransitionSpec {
                source: false_state.clone(),
                target: false_state.clone(),
                labels: vec![test_false.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            },
        ],
        // SOUNDNESS (mununu#1362): the `set_` labels are left uncontrollable, see
        // `free_variable_warning`. The `test_` labels are declared as before; a region that
        // carries one on a guarded transition does not claim it, so in the composition it is
        // uncontrollable (the mununu#592 note says so on every run) and a guarded event is
        // not the controller's to withhold: the conservative side for a controller.
        controllable_labels: vec![test_true, test_false],
        internal_labels: vec![],
    }
}

/// Create a bounded integer variable automaton.
fn create_int_variable_automaton(name: &str, lo: i64, hi: i64, initial: i64) -> AutomatonSpec {
    let mut states = Vec::new();
    let mut transitions = Vec::new();
    let mut ctrl_labels = Vec::new();

    // Create states for each value
    for v in lo..=hi {
        states.push(StateSpec {
            name: format!("{name}_{v}"),
            is_initial: v == initial,
            valuations: None,
            three_valued: None,
        });
    }

    // set transitions: from any state to target value
    for v in lo..=hi {
        // Uncontrollable, as for a boolean variable (`free_variable_warning`).
        let label = format!("set_{name}_{v}");
        for src in lo..=hi {
            transitions.push(TransitionSpec {
                source: format!("{name}_{src}"),
                target: format!("{name}_{v}"),
                labels: vec![label.clone()],
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            });
        }
    }

    // test transitions: self-loops for guard checking
    for v in lo..=hi {
        let label = format!("test_{name}_{v}");
        ctrl_labels.push(label.clone());
        transitions.push(TransitionSpec {
            source: format!("{name}_{v}"),
            target: format!("{name}_{v}"),
            labels: vec![label],
            modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

            additional_targets: Vec::new(),
        });
    }

    AutomatonSpec {
        name: format!("Var_{name}"),
        states,
        transitions,
        controllable_labels: ctrl_labels,
        internal_labels: vec![],
    }
}

/// Build the set of controllable events from annotations and options.
fn build_controllable_set(
    annotations: Option<&MununuAnnotations>,
    options: &AdapterOptions,
) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Some(ann) = annotations {
        set.extend(ann.controllable.iter().cloned());
    }
    // AdapterOptions.controllable_inputs is used inversely: in XState,
    // these are controllable events (not inputs). The name is from AIGER.
    set.extend(options.controllable_inputs.iter().cloned());
    set
}

/// Build the set of uncontrollable events from annotations.
fn build_uncontrollable_set(annotations: Option<&MununuAnnotations>) -> HashSet<String> {
    annotations
        .map(|a| a.uncontrollable.iter().cloned().collect())
        .unwrap_or_default()
}

/// Build properties from Mununu annotations.
///
/// Returns `Err(AdapterError)` if any property is malformed (missing both
/// `formula` and `template_ref`, or referencing an unknown template). This is a
/// fail-loud behavior: previously such properties were silently dropped, leading
/// to false-positive "satisfied" verdicts where violations were never checked.
fn build_properties(
    annotations: Option<&MununuAnnotations>,
) -> Result<Vec<PropertySpec>, AdapterError> {
    let ann = match annotations {
        Some(a) => a,
        None => return Ok(vec![]),
    };

    let registry =
        crate::adapter::templates::TemplateRegistry::configured_default().map_err(|message| {
            AdapterError {
                kind: AdapterErrorKind::ParseError,
                message,
                location: None,
            }
        })?;
    let mut out = Vec::with_capacity(ann.properties.len());
    for p in &ann.properties {
        let role = match p.role.as_str() {
            "assumption" => PropertyRole::Assumption,
            "guarantee" => PropertyRole::Guarantee,
            "invariant" => PropertyRole::Invariant,
            _ => PropertyRole::Standalone,
        };

        let formula_str = if let Some(f) = &p.formula {
            f.clone()
        } else if let Some(tref) = &p.template_ref {
            match registry.instantiate(tref) {
                Ok(inst) => inst.formula,
                Err(e) => {
                    return Err(AdapterError {
                        kind: AdapterErrorKind::ParseError,
                        message: format!(
                            "property '{}' references unknown template '{}': {}. \
                             Add the template to the registry or replace `template_ref` with a raw `formula`.",
                            p.name, tref.template, e
                        ),
                        location: None,
                    });
                }
            }
        } else {
            return Err(AdapterError {
                kind: AdapterErrorKind::ParseError,
                message: format!(
                    "property '{}' declares neither `formula` nor `template_ref` — \
                     cannot translate. Add one of the two fields.",
                    p.name
                ),
                location: None,
            });
        };

        out.push(PropertySpec {
            name: p.name.clone(),
            kind: PropertyKind::Safety,
            formula: PropertyFormula::MuCalculus(formula_str),
            role,
            over: None,
            description: None,
        });
    }
    Ok(out)
}

/// Build controller spec if properties exist.
fn build_controller(
    annotations: Option<&MununuAnnotations>,
    automata: &[AutomatonSpec],
    compositions: &[CompositionSpec],
) -> Option<ControllerSpec> {
    let ann = annotations?;
    let first_prop = ann.properties.first()?;

    // Source is the composition if it exists, otherwise the first automaton
    let source = if let Some(comp) = compositions.first() {
        match comp {
            CompositionSpec::Synchronous { name, .. }
            | CompositionSpec::Asynchronous { name, .. } => name.clone(),
        }
    } else {
        automata.first()?.name.clone()
    };

    Some(ControllerSpec {
        name: "synth".to_string(),
        source_automaton: source,
        formula_name: first_prop.name.clone(),
        may_disable_all: None,
    })
}

/// Count distinct events in the machine.
fn count_events(machine: &XStateMachine) -> usize {
    let mut events = HashSet::new();
    collect_events_recursive(&machine.states, &mut events);
    events.len()
}

fn collect_events_recursive(
    states: &std::collections::BTreeMap<String, ast::XStateNode>,
    events: &mut HashSet<String>,
) {
    for node in states.values() {
        for event in node.on.keys() {
            events.insert(event.clone());
        }
        if let Some(children) = &node.states {
            collect_events_recursive(children, events);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mununu#1106 item 4 — REPRODUCER: the warning for a numeric context variable without
    /// bounds names the one remedy that exists (the `__mununu.bounds` annotation; no verb has a
    /// `--variable-bounds`) and says what leaving the variable out does. On the parent the
    /// message offered `--variable-bounds`.
    #[test]
    fn x1106_a_numeric_variable_without_bounds_is_left_out_with_a_remedy_the_user_can_take() {
        let json = r#"{
            "id": "m",
            "initial": "s0",
            "context": { "count": 0 },
            "states": { "s0": { "on": { "GO": { "target": "s1", "guard": "isReady" } } }, "s1": {} }
        }"#;
        let out = XStateAdapter::translate(json, &AdapterOptions::default()).expect("translates");
        let w = out
            .warnings
            .iter()
            .find(|w| w.message.contains("'count'"))
            .unwrap_or_else(|| panic!("a warning about `count`: {:?}", out.warnings));
        assert!(
            w.message.contains("left out of the model")
                && w.message.contains("transitions guarded on it still fire")
                && w.message
                    .contains("\"__mununu\": { \"bounds\": { \"count\": [lo, hi] } }")
                && !w.message.contains("--variable-bounds"),
            "{}",
            w.message
        );
        // Control: with the annotation the variable is modelled and no such warning is raised
        // (it gets the free-variable one of mununu#1362 instead).
        let json = r#"{
            "id": "m",
            "initial": "s0",
            "context": { "count": 0 },
            "__mununu": { "bounds": { "count": [0, 3] } },
            "states": { "s0": { "on": { "GO": "s1" } }, "s1": {} }
        }"#;
        let out = XStateAdapter::translate(json, &AdapterOptions::default()).expect("translates");
        assert!(
            !out.warnings
                .iter()
                .any(|w| w.message.contains("left out of the model")),
            "{:?}",
            out.warnings
        );
    }

    fn translate_json(json: &str) -> AdapterOutput {
        let options = AdapterOptions::default();
        XStateAdapter::translate(json, &options).expect("translation should succeed")
    }

    /// mununu#1307 — the shipped parallel machine. Its translation is the same text on every
    /// call (the regions and states came out of hashed maps, in a different order from run to
    /// run), the regions are automata in name order, and each property is over the composition,
    /// where the controller has always been synthesised — not over whichever region came first.
    #[test]
    fn x1307_a_parallel_machine_translates_the_same_way_every_time_over_its_composition() {
        let json = include_str!("../../../../../examples/agentic/support_pipeline.xstate.json");
        let texts: std::collections::BTreeSet<String> =
            (0..24).map(|_| translate_json(json).ctxdsl).collect();
        assert_eq!(texts.len(), 1, "one source, {} translations", texts.len());
        let ctxdsl = texts.into_iter().next().expect("one translation");

        let budget = ctxdsl
            .find("automaton system_budget")
            .expect("the budget region");
        let triage = ctxdsl
            .find("automaton system_triage")
            .expect("the triage region");
        assert!(budget < triage, "regions in name order:\n{ctxdsl}");

        let targets: Vec<&str> = ctxdsl
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("over "))
            .collect();
        assert_eq!(
            targets, ["over support_pipeline_system;"; 2],
            "both properties are about the whole machine:\n{ctxdsl}"
        );
    }

    #[test]
    fn detect_xstate_json() {
        assert!(XStateAdapter::detect(
            r#"{"id": "test", "initial": "s0", "states": {}}"#
        ));
        assert!(!XStateAdapter::detect("INFO { TITLE: \"test\" }"));
        assert!(!XStateAdapter::detect("aag 0 0 0 0 0"));
        assert!(!XStateAdapter::detect("active proctype P() { skip }"));
    }

    #[test]
    fn translate_simple_machine() {
        let json = r#"{
            "id": "light",
            "initial": "green",
            "states": {
                "green": { "on": { "TIMER": "yellow" } },
                "yellow": { "on": { "TIMER": "red" } },
                "red": { "on": { "TIMER": "green" } }
            },
            "__mununu": {
                "controllable": ["TIMER"],
                "properties": [
                    { "name": "safety", "formula": "nu X. ([] X)", "role": "guarantee" }
                ]
            }
        }"#;

        let output = translate_json(json);
        assert_eq!(output.source_info.format, SourceFormat::XState);
        assert_eq!(output.source_info.signal_count, 1); // 1 event: TIMER
        assert_eq!(output.source_info.property_count, 1);
        assert!(!output.ctxdsl.is_empty());

        // Verify CTXDSL can be parsed and realized
        let doc = crate::context_dsl::parse(&output.ctxdsl).unwrap();
        let realized = crate::context_dsl::realize_context(&doc, &[]).unwrap();
        let clts = realized.context.clts("light").expect("light automaton");
        assert_eq!(clts.state_count(), 3);
    }

    #[test]
    fn translate_with_controllability_warning() {
        let json = r#"{
            "id": "test",
            "initial": "a",
            "states": {
                "a": { "on": { "GO": "b" } },
                "b": {}
            }
        }"#;
        let output = translate_json(json);
        // GO has no controllability annotation → should warn
        assert!(
            output
                .warnings
                .iter()
                .any(|w| w.kind == WarningKind::NeutralControllability)
        );
    }

    #[test]
    fn translate_parallel_machine() {
        let json = r#"{
            "id": "app",
            "initial": "main",
            "states": {
                "main": {
                    "type": "parallel",
                    "states": {
                        "regionA": {
                            "initial": "off",
                            "states": {
                                "off": { "on": { "TOGGLE": "on" } },
                                "on": { "on": { "TOGGLE": "off" } }
                            }
                        },
                        "regionB": {
                            "initial": "idle",
                            "states": {
                                "idle": { "on": { "START": "active" } },
                                "active": { "on": { "STOP": "idle" } }
                            }
                        }
                    }
                }
            },
            "__mununu": {
                "controllable": ["TOGGLE", "START", "STOP"]
            }
        }"#;

        let output = translate_json(json);
        // Two automata and their interleaving composition (mununu#1362).
        assert!(
            output.ctxdsl.contains("asynchronous app_system"),
            "{}",
            output.ctxdsl
        );
        let doc = crate::context_dsl::parse(&output.ctxdsl).unwrap();
        let realized = crate::context_dsl::realize_context(&doc, &[]).unwrap();

        // Both regions should exist as separate automata
        assert!(realized.context.clts("main_regionA").is_some());
        assert!(realized.context.clts("main_regionB").is_some());

        // Composition should exist
        assert!(realized.context.clts("app_system").is_some());
    }

    /// mununu#1362 — the regions of a parallel state interleave, and a region with no
    /// transition on an event another region names ignores it (a self-loop), so the event is
    /// not blocked for the other region. The cases, by the shape of the event in a state:
    /// named by one region only (no self-loop: it moves that region alone); shared and taken
    /// unguarded (no self-loop); shared and not taken (self-loop); shared and taken only under
    /// a guard (the guarded transition and a self-loop beside it, the over-approximation).
    #[test]
    fn x1362_a_region_ignores_a_shared_event_it_has_no_transition_on() {
        let json = r#"{ "id": "m", "initial": "sys", "states": { "sys": { "type": "parallel",
            "states": {
              "a": { "initial": "a0", "states": {
                  "a0": { "on": { "GO": "a1" } },
                  "a1": { "on": { "E": "a2" } },
                  "a2": { "on": { "E": { "target": "a0", "guard": "again" } } } } },
              "b": { "initial": "b0", "states": {
                  "b0": { "on": { "E": "b1" } },
                  "b1": {} } } } } },
            "__mununu": { "uncontrollable": ["GO", "E"] } }"#;
        let ctxdsl = translate_json(json).ctxdsl;
        assert!(ctxdsl.contains("asynchronous m_system"), "{ctxdsl}");
        let loops = |state: &str, label: &str| {
            ctxdsl
                .lines()
                .filter(|l| {
                    let l = l.trim();
                    l.starts_with(&format!("transition {state} -> {state} on "))
                        && l.ends_with(&format!("label {label};"))
                })
                .count()
        };
        // (state, event, self-loops expected)
        let cases = [
            ("sys_a_a0", "GO", 0), // one region names GO: it moves that region alone
            ("sys_a_a1", "GO", 0),
            ("sys_b_b0", "GO", 0),
            ("sys_a_a0", "E", 1), // shared, not taken here: ignored
            ("sys_a_a1", "E", 0), // shared, taken unguarded
            ("sys_a_a2", "E", 1), // shared, taken only under a guard: may be ignored
            ("sys_b_b0", "E", 0),
            ("sys_b_b1", "E", 1),
        ];
        for (state, event, expected) in cases {
            assert_eq!(
                loops(state, event),
                expected,
                "{state} on {event}:\n{ctxdsl}"
            );
        }
        assert!(
            ctxdsl.contains("transition sys_a_a2 -> sys_a_a0 on label E, label test_again;"),
            "the guarded transition stays:\n{ctxdsl}"
        );
    }

    /// mununu#1362, mununu#1375 — a context variable the adapter cannot follow (here: the
    /// machine has a named action, which may assign anything) is free under the interleaving
    /// composition: its `set_` labels fire on their own, so they are not the controller's, for
    /// a boolean and for a bounded integer; the `test_` labels stay controllable; and the
    /// translation says the variable is free and why.
    #[test]
    fn x1362_a_context_variable_is_free_and_not_the_controllers() {
        let json = r#"{ "id": "m", "initial": "a0", "context": { "ready": false, "n": 0 },
            "states": { "a0": { "on": { "GO": { "target": "a1", "guard": "ready_true",
                                                  "actions": ["notify"] } } },
                        "a1": {} },
            "__mununu": { "controllable": ["GO"], "bounds": { "n": [0, 2] } } }"#;
        let output = translate_json(json);
        let doc = crate::context_dsl::parse(&output.ctxdsl).expect("the translation parses");
        crate::context_dsl::realize_context(&doc, &[]).expect("it realises");
        // The `controllable { … }` block of one automaton, as text.
        let controllable_block = |automaton: &str| -> String {
            let from = output
                .ctxdsl
                .find(&format!("automaton {automaton} "))
                .unwrap_or_else(|| panic!("automaton {automaton}:\n{}", output.ctxdsl));
            let body = &output.ctxdsl[from..];
            let start = body.find("controllable {").expect("a controllable block");
            let end = start + body[start..].find('}').expect("the block closes");
            body[start..end].to_string()
        };
        for (automaton, set, test) in [
            ("Var_ready", "set_ready_true", "test_ready_true"),
            ("Var_n", "set_n_1", "test_n_1"),
        ] {
            let block = controllable_block(automaton);
            assert!(
                !block.contains("set_"),
                "{set} is the controller's: {block}"
            );
            assert!(block.contains(&format!("label {test};")), "{test}: {block}");
            assert!(
                output.ctxdsl.contains(&format!("label {set};")),
                "{set} is a label"
            );
        }
        for name in ["ready", "n"] {
            let said: Vec<&AdapterWarning> = output
                .warnings
                .iter()
                .filter(|w| w.message.contains(&format!("'{name}' is modelled as free")))
                .collect();
            assert_eq!(said.len(), 1, "{name}: {:?}", output.warnings);
            assert!(
                said[0].message.contains("mununu limitation")
                    && said[0].message.contains("(`notify`)"),
                "{}",
                said[0].message
            );
        }
    }

    /// mununu#1375 — every way a machine writes or tests a context variable, and how the
    /// variable is modelled for each: folded into the one region that touches it, shared when
    /// two regions do, constant when nothing does, and free — with the reason — whenever a
    /// write cannot be read.
    #[test]
    fn x1375_every_way_a_variable_is_written_has_a_mode() {
        use assign::Mode;
        let one_region = |on: &str, extra: &str| {
            format!(
                r#"{{ "id": "m", "initial": "a0", "context": {{ "f": false, "n": 0 }},
                    "states": {{ "a0": {{ {extra} "on": {{ {on} }} }}, "a1": {{}} }},
                    "__mununu": {{ "bounds": {{ "n": [0, 2] }} }} }}"#
            )
        };
        let two_regions = r#"{ "id": "m", "initial": "sys", "context": { "f": false, "n": 0 },
            "states": { "sys": { "type": "parallel", "states": {
              "a": { "initial": "a0", "states": { "a0": { "on": {
                  "UP": { "actions": [{ "type": "assign", "params": { "f": true } }] } } } } },
              "b": { "initial": "b0", "states": { "b0": { "on": {
                  "DOWN": { "target": "b0", "guard": "f_true",
                            "actions": [{ "type": "assign", "params": { "f": false } }] } } } } }
            } } },
            "__mununu": { "bounds": { "n": [0, 2] } } }"#
            .to_string();
        let assign_f = |value: &str| {
            format!(
                r#""GO": {{ "target": "a1", "actions": [{{ "type": "assign", "params": {{ "f": {value} }} }}] }}"#
            )
        };
        // (what the machine does, the machine, the mode of `f`: `Err` = free, with a word of
        // the reason)
        let cases: Vec<(&str, String, Result<Mode, &str>)> = vec![
            (
                "a constant assign",
                one_region(&assign_f("true"), ""),
                Ok(Mode::Folded(0)),
            ),
            (
                "a guard only",
                one_region(r#""GO": { "target": "a1", "guard": "f_true" }"#, ""),
                Ok(Mode::Folded(0)),
            ),
            (
                "nothing",
                one_region(r#""GO": "a1""#, ""),
                Ok(Mode::Constant),
            ),
            ("two regions", two_regions, Ok(Mode::Shared(vec![0, 1]))),
            (
                "a value that is not a constant",
                one_region(&assign_f(r#""!f""#), ""),
                Err("not a constant of its range"),
            ),
            (
                "a constant outside the range",
                one_region(&assign_f("7"), ""),
                Err("not a constant of its range"),
            ),
            (
                "a named action",
                one_region(r#""GO": { "target": "a1", "actions": ["notify"] }"#, ""),
                Err("(`notify`)"),
            ),
            (
                "a structured action that is not an assign",
                one_region(
                    r#""GO": { "target": "a1", "actions": [{ "type": "log", "params": {} }] }"#,
                    "",
                ),
                Err("(`log`)"),
            ),
            (
                "an assign on entry",
                one_region(
                    r#""GO": "a1""#,
                    r#""entry": [{ "type": "assign", "params": { "f": true } }],"#,
                ),
                Err("`entry` or `exit`"),
            ),
        ];
        for (what, json, expected) in cases {
            let machine: XStateMachine =
                serde_json::from_str(&json).unwrap_or_else(|e| panic!("{what}: {e}\n{json}"));
            let flat = flatten::flatten_machine(&machine.states, machine.initial.as_deref(), "m");
            let domains = assign::domains(
                &machine,
                machine.mununu.as_ref(),
                &AdapterOptions::default(),
            );
            let modes = assign::modes(&machine, &flat.regions, &domains);
            match (&modes["f"], expected) {
                (got, Ok(mode)) => assert_eq!(*got, mode, "{what}"),
                (Mode::Free(why), Err(word)) => assert!(why.contains(word), "{what}: {why}"),
                (got, Err(_)) => panic!("{what}: {got:?} is not free"),
            }
            // The translation realises in every mode, and says so when a variable is free.
            let output = translate_json(&json);
            let doc = crate::context_dsl::parse(&output.ctxdsl)
                .unwrap_or_else(|e| panic!("{what}: {e}\n{}", output.ctxdsl));
            crate::context_dsl::realize_context(&doc, &[])
                .unwrap_or_else(|e| panic!("{what}: {e}\n{}", output.ctxdsl));
            let free = matches!(modes["f"], Mode::Free(_));
            assert_eq!(
                output
                    .warnings
                    .iter()
                    .any(|w| w.message.contains("'f' is modelled as free")),
                free,
                "{what}: {:?}",
                output.warnings
            );
            assert_eq!(
                output.ctxdsl.contains("automaton Var_f "),
                !matches!(modes["f"], Mode::Folded(_)),
                "{what}:\n{}",
                output.ctxdsl
            );
        }
    }

    /// mununu#1375 — a folded variable: the region's states are `<state>_<var>_<value>`, an
    /// `assign` with no target moves between the values in place, a guard on the variable is
    /// a transition that exists only where it holds (no `test_` label), and the event that
    /// assigns stays in the region's `controllable` block.
    #[test]
    fn x1375_a_variable_one_region_drives_is_folded_into_its_states() {
        let json = r#"{ "id": "door", "initial": "closed", "context": { "locked": true },
            "states": {
              "closed": { "on": {
                  "UNLOCK": { "actions": [{ "type": "assign", "params": { "locked": false } }] },
                  "OPEN": { "target": "open", "guard": "locked_false" } } },
              "open": { "on": { "CLOSE": "closed" } } },
            "__mununu": { "controllable": ["UNLOCK", "CLOSE"], "uncontrollable": ["OPEN"] } }"#;
        let output = translate_json(json);
        let ctxdsl = &output.ctxdsl;
        for line in [
            "state closed_locked_true initial;",
            "state closed_locked_false;",
            "transition closed_locked_true -> closed_locked_false on label UNLOCK;",
            "transition closed_locked_false -> closed_locked_false on label UNLOCK;",
            "transition closed_locked_false -> open_locked_false on label OPEN;",
            "transition open_locked_true -> closed_locked_true on label CLOSE;",
        ] {
            assert!(
                ctxdsl
                    .lines()
                    .any(|l| l.trim().starts_with(line.trim_end_matches(';'))),
                "{line}:\n{ctxdsl}"
            );
        }
        assert!(
            !ctxdsl.contains("closed_locked_true -> open"),
            "the guard holds only where `locked` is false:\n{ctxdsl}"
        );
        for absent in ["Var_locked", "test_locked", "set_locked", "asynchronous"] {
            assert!(!ctxdsl.contains(absent), "{absent}:\n{ctxdsl}");
        }
        assert!(
            ctxdsl.contains("label UNLOCK;")
                && output
                    .warnings
                    .iter()
                    .all(|w| !w.message.contains("locked")),
            "{:?}\n{ctxdsl}",
            output.warnings
        );
    }

    /// mununu#1375 — a variable two regions drive is its own automaton: each `assign` is a
    /// `set_` label on the assigning transition, a write under a test of the same variable is
    /// one joint step of the variable, no `set_` label the regions do not use exists (so none
    /// fires on its own), and the translation says what that costs a controller.
    #[test]
    fn x1375_a_variable_two_regions_drive_is_shared_through_set_labels() {
        let json = r#"{ "id": "m", "initial": "sys", "context": { "f": false },
            "states": { "sys": { "type": "parallel", "states": {
              "a": { "initial": "a0", "states": { "a0": { "on": {
                  "UP": { "actions": [{ "type": "assign", "params": { "f": true } }] } } } } },
              "b": { "initial": "b0", "states": { "b0": { "on": {
                  "DOWN": { "target": "b0", "guard": "f_true",
                            "actions": [{ "type": "assign", "params": { "f": false } }] } } } } }
            } } },
            "__mununu": { "controllable": ["UP"], "uncontrollable": ["DOWN"] } }"#;
        let output = translate_json(json);
        let ctxdsl = &output.ctxdsl;
        let doc = crate::context_dsl::parse(ctxdsl).expect("the translation parses");
        crate::context_dsl::realize_context(&doc, &[])
            .unwrap_or_else(|e| panic!("it realises (no dead vector): {e}\n{ctxdsl}"));
        for line in [
            "transition sys_a_a0 -> sys_a_a0 on label UP, label set_f_true;",
            "transition sys_b_b0 -> sys_b_b0 on label DOWN, label test_f_true, label set_f_false;",
            "transition f_false -> f_true on label set_f_true;",
            "transition f_true -> f_true on label set_f_true;",
            "transition f_true -> f_false on label test_f_true, label set_f_false;",
        ] {
            assert!(ctxdsl.contains(line), "{line}:\n{ctxdsl}");
        }
        assert!(
            !ctxdsl.contains("on label set_f_false;"),
            "`set_f_false` exists only under the test it is written with:\n{ctxdsl}"
        );
        let said: Vec<&AdapterWarning> = output
            .warnings
            .iter()
            .filter(|w| {
                w.message
                    .contains("'f' is assigned or tested by more than one region")
            })
            .collect();
        assert_eq!(said.len(), 1, "{:?}", output.warnings);
        assert!(
            said[0].message.contains("sys_a, sys_b")
                && said[0]
                    .message
                    .contains("uncontrollable in the composition"),
            "{}",
            said[0].message
        );
    }
}

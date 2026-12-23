//! XState / Statecharts adapter.
//!
//! Translates XState v5 JSON machine definitions into CTXDSL via the
//! explicit-automaton encoding path. Supports:
//! - Simple, compound (hierarchical), and parallel states
//! - Events as labeled transitions with optional guards
//! - Context variables as variable automata (Promela pattern); `assign` actions are not
//!   read, so a variable is free (mununu#1375)
//! - The regions of a parallel state, and the variable automata, in one interleaving
//!   composition: one event per step (mununu#1362)
//! - Mununu annotations for controllability and properties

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
    for region in &flat.regions {
        let aut = build_automaton_from_region(
            region,
            &controllable_events,
            &uncontrollable_events,
            &mut claimed_controllable,
            warnings,
        );
        automata.push(aut);
    }
    ignore_shared_events_where_a_region_has_no_transition(&mut automata);

    // Build variable automata for bounded context variables
    build_variable_automata(machine, annotations, options, &mut automata, warnings);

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
fn build_automaton_from_region(
    region: &FlatRegion,
    controllable: &HashSet<String>,
    uncontrollable: &HashSet<String>,
    claimed_controllable: &mut HashSet<String>,
    warnings: &mut Vec<AdapterWarning>,
) -> AutomatonSpec {
    let states: Vec<StateSpec> = region
        .states
        .iter()
        .map(|s| StateSpec {
            name: s.name.clone(),
            is_initial: s.is_initial,
            valuations: None,
            three_valued: None,
        })
        .collect();

    let transitions: Vec<TransitionSpec> = region
        .transitions
        .iter()
        .map(|t| {
            let mut labels = vec![t.event.clone()];
            // If there's a guard, add it as a label for synchronization
            if let Some(guard) = &t.guard {
                labels.push(format!("test_{guard}"));
            }
            TransitionSpec {
                source: t.source.clone(),
                target: t.target.clone(),
                labels,
                modality: crate::context_dsl::ast::TransitionModalitySpec::Sharp,

                additional_targets: Vec::new(),
            }
        })
        .collect();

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
/// a guard, the guard is an opaque name here and may be false, so the self-loop is added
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
                let takes_it_unguarded = region.transitions.iter().any(|t| {
                    t.source == state.name && t.labels.len() == 1 && t.labels[0] == *event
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

/// Build variable automata for bounded context variables.
fn build_variable_automata(
    machine: &XStateMachine,
    annotations: Option<&MununuAnnotations>,
    options: &AdapterOptions,
    automata: &mut Vec<AutomatonSpec>,
    warnings: &mut Vec<AdapterWarning>,
) {
    for (var_name, value) in &machine.context {
        match value {
            ContextValue::Bool(initial) => {
                automata.push(create_bool_variable_automaton(var_name, *initial));
                warnings.push(free_variable_warning(var_name));
            }
            ContextValue::Number(initial) => {
                // Look for bounds in annotations or options
                let bounds = annotations
                    .and_then(|a| a.bounds.get(var_name))
                    .copied()
                    .or_else(|| options.variable_bounds.get(var_name).copied());

                match bounds {
                    Some((lo, hi)) => {
                        let init_i = *initial as i64;
                        automata.push(create_int_variable_automaton(var_name, lo, hi, init_i));
                        warnings.push(free_variable_warning(var_name));
                    }
                    None => {
                        // mununu#1106 item 4 — the remedy names the one route that exists (the
                        // `__mununu.bounds` annotation; no CLI verb or API field sets
                        // `AdapterOptions::variable_bounds` for XState) and says what skipping
                        // does: the variable is absent from the model. XState guards are opaque
                        // names (`test_<guard>` labels), so transitions keep firing as if the
                        // guard could hold; a property that reads the variable has nothing to
                        // bind to.
                        warnings.push(AdapterWarning {
                            kind: WarningKind::ApproximateTranslation,
                            message: format!(
                                "context variable '{var_name}' is numeric with no bounds, so it is \
                                 left out of the model: transitions guarded on it still fire (a \
                                 guard is an opaque name here), and no property can read it. Give \
                                 it a range in the machine's annotation block: \"__mununu\": {{ \
                                 \"bounds\": {{ \"{var_name}\": [lo, hi] }} }}"
                            ),
                            location: None,
                        });
                    }
                }
            }
            ContextValue::String(_) => {
                warnings.push(AdapterWarning {
                    kind: WarningKind::UnsupportedConstruct,
                    message: crate::adapter::owner::mununu_limitation(
                        &format!(
                            "Context variable '{var_name}' is a string; the model drops string \
                             context variables"
                        ),
                        None,
                    ),
                    location: None,
                });
            }
        }
    }
}

/// mununu#1362 — what the model does with a context variable. The adapter does not read the
/// machine's `assign` actions, so nothing in a region drives the variable: in the interleaving
/// composition its `set_` labels fire on their own, at any step.
///
/// SOUNDNESS: an over-approximation of the variable's values. The `set_` labels are
/// uncontrollable, so a synthesised controller cannot choose the value and must win for every
/// one; a property that holds on every path holds for the machine, and a violation may use a
/// value the machine never assigns. Pinned by
/// `x1362_a_context_variable_is_free_and_not_the_controllers`.
fn free_variable_warning(name: &str) -> AdapterWarning {
    AdapterWarning {
        kind: WarningKind::ApproximateTranslation,
        message: format!(
            "{}. A property that holds on every path holds for the machine; a violation may \
             rest on a value the machine never assigns.",
            crate::adapter::owner::mununu_limitation(
                &format!(
                    "context variable '{name}' is modelled as free (it may change to any value \
                     of its range at any step, and no controller chooses it): the machine's \
                     `assign` actions are not read"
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

    /// mununu#1362 — a context variable under the interleaving composition: its `set_` labels
    /// fire on their own (no `assign` is read), so they are not the controller's, for a boolean
    /// and for a bounded integer; the `test_` labels stay controllable; and the translation
    /// says the variable is free.
    #[test]
    fn x1362_a_context_variable_is_free_and_not_the_controllers() {
        let json = r#"{ "id": "m", "initial": "a0", "context": { "ready": false, "n": 0 },
            "states": { "a0": { "on": { "GO": { "target": "a1", "guard": "ready_true" } } },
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
                said[0].message.contains("mununu limitation"),
                "{}",
                said[0].message
            );
        }
    }
}

//! mununu#1375 — reading a machine's `assign` actions.
//!
//! A context variable with a finite range (a boolean, a bounded integer) is modelled in one of
//! four ways ([`Mode`]), decided here from every place the machine writes or tests it:
//!
//! - **folded** into the one region that assigns or tests it: that region's states become
//!   `<state>_<var>_<value>`, an `assign` moves between them and a guard on the variable is a
//!   transition that exists only where it holds. No label is shared, so an event the
//!   controller owns stays the controller's.
//! - **shared**, when more than one region assigns or tests it: the variable is its own
//!   automaton and an `assign` is a `set_<var>_<value>` label on the assigning transition. A
//!   step that carries a label two members share is uncontrollable in the product (the
//!   composition's one-owner rule, mununu#1354), so the translation says so.
//! - **constant**, when nothing assigns or tests it: its own automaton, at its initial value.
//! - **free**, when some write cannot be read: the variable may take any value of its range at
//!   any step, as before this module existed, with the reason.
//!
//! SOUNDNESS: folded, shared and constant are exact for the writes the machine lists on its
//! transitions. Free is an over-approximation of the variable's values. A write is unreadable
//! — and the variable free — whenever the adapter cannot establish the value: an `assign` whose
//! right-hand side is not a constant of the range, an `assign` in an `entry` or `exit` action
//! (those are not modelled), and ANY action that is not a structured `assign` (a named action
//! may be an `assign` in the machine's implementation, so it may write every variable).
//! Pinned by `x1375_every_way_a_variable_is_written_has_a_mode`.

use super::ast::{ActionConfig, ContextValue, MununuAnnotations, XStateMachine, XStateNode};
use super::flatten::FlatRegion;
use crate::adapter::AdapterOptions;
use std::collections::{BTreeMap, BTreeSet};

/// The finite range of a context variable, as the text of its values: `false` / `true`, or
/// the integers of its bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Domain {
    pub values: Vec<String>,
    pub initial: String,
}

/// How a context variable is modelled (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mode {
    /// Any value at any step; the text is why, in the user's words.
    Free(String),
    /// Nothing assigns or tests it.
    Constant,
    /// Part of the states of the region with this index.
    Folded(usize),
    /// Its own automaton, written through shared `set_` labels by the regions with these
    /// indices (more than one assigns or tests it).
    Shared(Vec<usize>),
}

/// The variables the model carries, with their ranges: booleans, and integers that have
/// bounds (`__mununu.bounds`, or the adapter options). The others are reported by the caller.
pub(super) fn domains(
    machine: &XStateMachine,
    annotations: Option<&MununuAnnotations>,
    options: &AdapterOptions,
) -> BTreeMap<String, Domain> {
    let mut out = BTreeMap::new();
    for (name, value) in &machine.context {
        match value {
            ContextValue::Bool(initial) => {
                out.insert(
                    name.clone(),
                    Domain {
                        values: vec!["false".to_string(), "true".to_string()],
                        initial: initial.to_string(),
                    },
                );
            }
            ContextValue::Number(initial) => {
                let bounds = annotations
                    .and_then(|a| a.bounds.get(name))
                    .copied()
                    .or_else(|| options.variable_bounds.get(name).copied());
                if let Some((lo, hi)) = bounds {
                    out.insert(
                        name.clone(),
                        Domain {
                            values: (lo..=hi).map(|v| v.to_string()).collect(),
                            initial: (*initial as i64).to_string(),
                        },
                    );
                }
            }
            ContextValue::String(_) => {}
        }
    }
    out
}

/// The text of a JSON constant an `assign` can give a variable: a boolean, or a whole number.
fn constant_of(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .map(|i| i.to_string()),
        _ => None,
    }
}

/// The variable and value a guard tests, when its name is `<var>_<value>` for a value of that
/// variable's range. A guard named anything else is an opaque name.
pub(super) fn guard_binding(
    guard: &str,
    domains: &BTreeMap<String, Domain>,
) -> Option<(String, String)> {
    domains.iter().find_map(|(var, domain)| {
        let value = guard.strip_prefix(var.as_str())?.strip_prefix('_')?;
        domain
            .values
            .iter()
            .any(|v| v == value)
            .then(|| (var.clone(), value.to_string()))
    })
}

/// What the actions of one transition write, as far as the adapter can read them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Writes {
    /// Variable → the constant it is given (the last `assign` of the list wins).
    pub constants: BTreeMap<String, String>,
    /// Variables given a value the adapter cannot read.
    pub unreadable: BTreeSet<String>,
    /// An action that is not a structured `assign`, by name: it may write any variable.
    pub opaque: Option<String>,
}

/// Read a list of actions against the modelled variables.
pub(super) fn writes_of(actions: &[ActionConfig], domains: &BTreeMap<String, Domain>) -> Writes {
    let mut out = Writes::default();
    for action in actions {
        match action {
            ActionConfig::Named(name) => {
                out.opaque.get_or_insert_with(|| name.clone());
            }
            ActionConfig::Structured(s) if s.type_ != "assign" => {
                out.opaque.get_or_insert_with(|| s.type_.clone());
            }
            ActionConfig::Structured(s) => {
                // In name order: `params` is a hashed map.
                let mut params: Vec<(&String, &serde_json::Value)> = s.params.iter().collect();
                params.sort_by(|a, b| a.0.cmp(b.0));
                for (var, value) in params {
                    let Some(domain) = domains.get(var) else {
                        continue; // not a modelled variable
                    };
                    match constant_of(value).filter(|c| domain.values.contains(c)) {
                        Some(c) => {
                            out.unreadable.remove(var);
                            out.constants.insert(var.clone(), c);
                        }
                        None => {
                            out.constants.remove(var);
                            out.unreadable.insert(var.clone());
                        }
                    }
                }
            }
        }
    }
    out
}

/// Every `entry` and `exit` action list of the machine's state tree.
fn entry_and_exit_actions<'a>(
    states: &'a BTreeMap<String, XStateNode>,
    out: &mut Vec<&'a [ActionConfig]>,
) {
    for node in states.values() {
        out.push(&node.entry);
        out.push(&node.exit);
        if let Some(children) = &node.states {
            entry_and_exit_actions(children, out);
        }
    }
}

/// Decide each modelled variable's [`Mode`] from every write and every test in the machine.
pub(super) fn modes(
    machine: &XStateMachine,
    regions: &[FlatRegion],
    domains: &BTreeMap<String, Domain>,
) -> BTreeMap<String, Mode> {
    let mut free: BTreeMap<String, String> = BTreeMap::new();
    let mut opaque: Option<String> = None;
    let mut touched: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();

    let mut lists = Vec::new();
    entry_and_exit_actions(&machine.states, &mut lists);
    for actions in lists {
        let w = writes_of(actions, domains);
        if let Some(name) = w.opaque {
            opaque.get_or_insert(name);
        }
        for var in w.constants.keys().chain(w.unreadable.iter()) {
            free.entry(var.clone()).or_insert_with(|| {
                "it is assigned in an `entry` or `exit` action, and the adapter reads the \
                 `assign` actions of transitions only"
                    .to_string()
            });
        }
    }
    for (index, region) in regions.iter().enumerate() {
        for t in &region.transitions {
            let w = writes_of(&t.actions, domains);
            if let Some(name) = w.opaque {
                opaque.get_or_insert(name);
            }
            for var in w.unreadable {
                free.entry(var).or_insert_with(|| {
                    "an `assign` gives it a value that is not a constant of its range".to_string()
                });
            }
            for var in w.constants.into_keys() {
                touched.entry(var).or_default().insert(index);
            }
            if let Some((var, _)) = t.guard.as_deref().and_then(|g| guard_binding(g, domains)) {
                touched.entry(var).or_default().insert(index);
            }
        }
    }
    domains
        .keys()
        .map(|var| {
            let mode = if let Some(name) = &opaque {
                Mode::Free(format!(
                    "the machine has an action that is not an `assign` with constant values \
                     (`{name}`), and such an action may assign it"
                ))
            } else if let Some(why) = free.get(var) {
                Mode::Free(why.clone())
            } else {
                let by: Vec<usize> = touched
                    .get(var)
                    .map(|s| s.iter().copied().collect())
                    .unwrap_or_default();
                match by.as_slice() {
                    [] => Mode::Constant,
                    [one] => Mode::Folded(*one),
                    _ => Mode::Shared(by),
                }
            };
            (var.clone(), mode)
        })
        .collect()
}

//! Shared C-extraction types: `RegisterAccess`, `AccessFlow`, and
//! the CTXDSL automaton synthesiser.
//!
//! Historical note: this file used to host an AST-based C extractor
//! (slices 1, 2.a, 2.b, 2.c — PRs #33, #34, #35, #38). At phase L3
//! of the principled-lift plan (see
//! `~/.claude/plans/i-want-you-to-distributed-orbit.md`) the AST
//! backend reached parity with the IR-based backend at
//! [`crate::codesign::c_extract_llvm`] and was removed in favour of
//! it. What survives here are the **shared types** the LLVM
//! extractor still emits — they define the wire format the
//! downstream codesign pipeline expects.
//!
//! See `docs/archive/design/c-extraction-correctness-scope.md` for the
//! soundness framing that motivated the switch.

use crate::codesign::coupling::{AccessKind, rendezvous_label_name};
use crate::codesign::register_map::RegisterMap;
use serde::{Deserialize, Serialize};

/// A single register access lifted from a C function body.
///
/// The `accessor` field used to be the C expression as the
/// programmer typed it (back when the AST extractor was the
/// canonical lifter). With the IR-based extractor, this field now
/// holds an `(IR-resolved @<symbolic-address>)` diagnostic string
/// — the symbolic form is more informative than what the C surface
/// would have shown anyway, especially for macro-expanded
/// accessors. Downstream consumers should treat the field as
/// opaque metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterAccess {
    /// Whether the access is a read or a write.
    pub kind: AccessKind,
    /// The register's `name` from the supplied
    /// [`RegisterMap`](crate::codesign::register_map::RegisterMap).
    pub register: String,
    /// The field's `name`. `None` when the matched accessor refers
    /// to the whole register (e.g. a data-payload register with no
    /// declared fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Diagnostic string describing the access — historical accessor
    /// expression for AST extractions, IR-resolved symbolic address
    /// for LLVM extractions.
    pub accessor: String,
    /// 1-based source-like ordering counter. For IR extractions
    /// this is a monotonic walker counter (the IR has no `!dbg`
    /// metadata by default).
    pub source_line: u32,
    /// Control-flow context for this access.
    #[serde(default, skip_serializing_if = "AccessFlow::is_linear")]
    pub flow: AccessFlow,
    /// Phase-L9 (gap 1 from the verification audit): user-supplied
    /// name for the SOURCE state of this access's transition,
    /// emitted by a `MUNUNU_STATE("Name")` marker call in the C
    /// source. The synthesiser uses this name instead of the
    /// default `S<i>` when rendering the transition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_state_hint: Option<String>,
}

/// Control-flow context for a [`RegisterAccess`].
///
/// `Linear` is the default — one access produces one transition
/// from the previous state to a new state.
///
/// `PollingLoop` is the special case for `while (cond) ;` (or
/// `while (cond) {}` with an empty body) where `cond` is a single
/// register-access read. It produces *three* transitions on the
/// same label, all sharing one new state:
///
/// - `prev → Loop_<i>` (enter the loop — read returns "stay polling")
/// - `Loop_<i> → Loop_<i>` (loop iteration — read still busy)
/// - `Loop_<i> → next` (exit the loop — read returns "go")
///
/// Only the *exit* transition advances state. This is the smallest
/// faithful encoding of a polling loop: the verifier sees that the
/// firmware may stay in `Loop_<i>` arbitrarily long
/// (over-approximation — sound for safety) and that it eventually
/// leaves via the same label (matching the hand-authored Doc C
/// §C.4 `firmware.ctxdsl` shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessFlow {
    /// Default. One linear transition `prev → next` on the access
    /// label.
    #[default]
    Linear,
    /// Polling-loop pattern. Three transitions on the same label
    /// sharing one new state — see [`AccessFlow`] doc-comment.
    PollingLoop,
}

impl AccessFlow {
    /// Used by `#[serde(skip_serializing_if = "AccessFlow::is_linear")]`
    /// to keep the wire format minimal when the access is the default
    /// linear flow.
    pub fn is_linear(&self) -> bool {
        matches!(self, AccessFlow::Linear)
    }
}

/// Synthesise a CTXDSL `automaton { … }` block from a sequence of
/// register accesses.
///
/// The emitted automaton has `N+1` states for a sequence of `N`
/// linear accesses, plus one extra `Loop_<i>` state per
/// [`AccessFlow::PollingLoop`] access. The labels follow the
/// [`crate::codesign::coupling::rendezvous_label_name`] convention
/// so the firmware automaton synchronises with the peripheral
/// chaotic stub on the same alphabet.
///
/// All firmware-driven write labels are declared as
/// `controllable { … }`; reads are left uncontrollable (the
/// default). This matches Doc A §4 and the per-side classification
/// in [`crate::codesign::coupling::register_map_labels`].
pub fn synthesise_automaton_ctxdsl(
    function_name: &str,
    accesses: &[RegisterAccess],
    rm: &RegisterMap,
) -> String {
    use std::fmt::Write;

    let automaton_name = sanitise_ident_for_ctxdsl(function_name);
    let mut buf = String::new();
    let _ = writeln!(buf, "    automata {{");
    let _ = writeln!(buf, "        automaton {automaton_name} {{");

    // Labels — collect controllable writes for the controllable {…}
    // declaration. Reads default to uncontrollable.
    let mut controllable_labels: Vec<String> = Vec::new();
    for access in accesses {
        let label = rendezvous_label_name(&access.register, access.field.as_deref(), access.kind);
        if access.kind == AccessKind::Write && !controllable_labels.contains(&label) {
            controllable_labels.push(label);
        }
    }
    if !controllable_labels.is_empty() {
        // CTXDSL's `controllable { ... }` block expects each entry as
        // `label NAME;` (parser at
        // `crate::context_dsl::parser::parse_label_block` calls
        // `expect_keyword(Keyword::Label)`). Without the `label`
        // keyword the synthesised CTXDSL fails to parse when spliced
        // into a `context { ... }` block — which broke the end-to-end
        // "extract C → eval against CTXDSL" workflow before this fix.
        let _ = writeln!(buf, "            controllable {{");
        for label in &controllable_labels {
            let _ = writeln!(buf, "                label {label};");
        }
        let _ = writeln!(buf, "            }}");
        let _ = writeln!(buf);
    }

    // Phase L9 (gap 1): state-name resolution. `state_names[i]` is
    // the name of the state reached just before access[i] (so
    // `state_names[0]` is the initial state, and `state_names[N]` is
    // the terminal state after the last access). The default name is
    // `S{i}`; a `MUNUNU_STATE("Foo")` marker upstream of access[i]
    // populates `access[i].source_state_hint` and renames
    // `state_names[i]` to `Foo` (sanitised to a CTXDSL identifier).
    let mut state_names: Vec<String> = (0..=accesses.len()).map(|i| format!("S{i}")).collect();
    for (i, access) in accesses.iter().enumerate() {
        if let Some(hint) = &access.source_state_hint {
            state_names[i] = sanitise_state_name(hint);
        }
    }
    let loop_names: Vec<String> = (0..accesses.len()).map(|i| format!("Loop{i}")).collect();

    let _ = writeln!(buf, "            states {{");
    let _ = writeln!(buf, "                state {} initial;", state_names[0]);
    write_path_states(&mut buf, accesses, &state_names[1..], &loop_names);
    let _ = writeln!(buf, "            }}");
    let _ = writeln!(buf);

    let _ = writeln!(buf, "            transitions {{");
    write_path_transitions(&mut buf, accesses, &state_names, &loop_names);
    let _ = writeln!(buf, "            }}");
    let _ = writeln!(buf, "        }}");
    let _ = writeln!(buf, "    }}");

    let _ = rm; // unused — kept for parity with coupling.rs's emitter signature.
    buf
}

/// The state declarations of one access path after its first state: the state each access
/// reaches (`reached[i]` after `accesses[i]`), and before it the loop state of a polling
/// access. A name already in `reached[..i]` or declared by the caller is the caller's to
/// leave out; this writes each name of `reached` it is given.
fn write_path_states(
    buf: &mut String,
    accesses: &[RegisterAccess],
    reached: &[String],
    loop_names: &[String],
) {
    use std::fmt::Write;
    for (i, access) in accesses.iter().enumerate() {
        if access.flow == AccessFlow::PollingLoop {
            let _ = writeln!(buf, "                state {};", loop_names[i]);
        }
        if let Some(name) = reached.get(i).filter(|n| !n.is_empty()) {
            let _ = writeln!(buf, "                state {name};");
        }
    }
}

/// The transitions of one access path: `accesses[i]` leads from `state_names[i]` to
/// `state_names[i + 1]`, through `loop_names[i]` when it is a polling loop (see
/// [`AccessFlow`]).
fn write_path_transitions(
    buf: &mut String,
    accesses: &[RegisterAccess],
    state_names: &[String],
    loop_names: &[String],
) {
    use std::fmt::Write;
    for (i, access) in accesses.iter().enumerate() {
        let label = rendezvous_label_name(&access.register, access.field.as_deref(), access.kind);
        let from = &state_names[i];
        let to = &state_names[i + 1];
        match access.flow {
            AccessFlow::Linear => {
                let _ = writeln!(
                    buf,
                    "                transition {from} -> {to} on label {label}; // {accessor}",
                    accessor = access.accessor
                );
            }
            AccessFlow::PollingLoop => {
                let loop_state = &loop_names[i];
                let _ = writeln!(
                    buf,
                    "                transition {from} -> {loop_state} on label {label}; // {accessor} (enter loop)",
                    accessor = access.accessor
                );
                let _ = writeln!(
                    buf,
                    "                transition {loop_state} -> {loop_state} on label {label}; // {accessor} (loop iteration)",
                    accessor = access.accessor
                );
                let _ = writeln!(
                    buf,
                    "                transition {loop_state} -> {to} on label {label}; // {accessor} (exit loop)",
                    accessor = access.accessor
                );
            }
        }
    }
}

/// mununu#1361 — one automaton for a driver with several entry points: `Idle`, and each
/// entry point's accesses as a path from `Idle` back to `Idle`.
///
/// The rule (maintainer, 2026-12-30): when several C functions write one register, the
/// extraction emits one automaton for the driver, with the functions as alternative paths
/// from an idle state, so each label has one owner. One automaton per function gave two
/// owners of `wr_address_address` when `twim_tx` and `twim_rx` both write ADDRESS, which the
/// realiser refuses; and two automata that share a label would synchronise on it in a
/// composition, which two functions called one at a time do not.
///
/// A path's states are `<Function>_S<i>` (and `<Function>_Loop<i>`); a `MUNUNU_STATE` hint
/// names its state as in the per-function automaton, prefixed by the function when another
/// path already has the name, and a hint on a function's first access is not used (that
/// state is `Idle`). Two entry points that start with the same access leave `Idle` on the
/// same label: the choice between them is the automaton's.
///
/// SOUNDNESS: an over-approximation of the application — it may call any entry point, in
/// any order, any number of times, one at a time; a function's accesses are in source order
/// as in its own automaton. Sound for safety. It does not model two entry points running
/// at once (an interrupt handler is composed beside the driver, not folded in). Pinned by
/// `x1361_a_driver_is_one_automaton_and_every_label_has_one_owner`.
pub fn synthesise_driver_automaton_ctxdsl(entries: &[(&str, &[RegisterAccess])]) -> String {
    use std::fmt::Write;

    let mut controllable_labels: Vec<String> = Vec::new();
    for (_, accesses) in entries {
        for access in *accesses {
            let label =
                rendezvous_label_name(&access.register, access.field.as_deref(), access.kind);
            if access.kind == AccessKind::Write && !controllable_labels.contains(&label) {
                controllable_labels.push(label);
            }
        }
    }
    let mut buf = String::new();
    let _ = writeln!(buf, "    automata {{");
    let _ = writeln!(buf, "        automaton Driver {{");
    if !controllable_labels.is_empty() {
        let _ = writeln!(buf, "            controllable {{");
        for label in &controllable_labels {
            let _ = writeln!(buf, "                label {label};");
        }
        let _ = writeln!(buf, "            }}");
        let _ = writeln!(buf);
    }

    // Every path's names first, so a hint that collides with another path's is prefixed.
    let mut used: Vec<String> = vec!["Idle".to_string()];
    let mut paths: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for (function, accesses) in entries {
        let prefix = sanitise_ident_for_ctxdsl(function);
        let n = accesses.len();
        let mut names: Vec<String> = Vec::with_capacity(n + 1);
        names.push("Idle".to_string());
        for (i, access) in accesses.iter().enumerate().skip(1) {
            let mut name = match &access.source_state_hint {
                Some(hint) => sanitise_state_name(hint),
                None => format!("{prefix}_S{i}"),
            };
            if used.contains(&name) {
                name = format!("{prefix}_{name}");
            }
            while used.contains(&name) {
                name.push('_');
            }
            used.push(name.clone());
            names.push(name);
        }
        names.push("Idle".to_string());
        let loops: Vec<String> = (0..n)
            .map(|i| {
                let mut name = format!("{prefix}_Loop{i}");
                while used.contains(&name) {
                    name.push('_');
                }
                name
            })
            .collect();
        used.extend(
            accesses
                .iter()
                .zip(&loops)
                .filter(|(a, _)| a.flow == AccessFlow::PollingLoop)
                .map(|(_, l)| l.clone()),
        );
        paths.push((names, loops));
    }

    let _ = writeln!(buf, "            states {{");
    let _ = writeln!(buf, "                state Idle initial;");
    for ((_, accesses), (names, loops)) in entries.iter().zip(&paths) {
        // The state after the last access is `Idle`, declared above.
        let mut reached: Vec<String> = names[1..].to_vec();
        if let Some(last) = reached.last_mut() {
            last.clear();
        }
        write_path_states(&mut buf, accesses, &reached, loops);
    }
    let _ = writeln!(buf, "            }}");
    let _ = writeln!(buf);
    let _ = writeln!(buf, "            transitions {{");
    for ((function, accesses), (names, loops)) in entries.iter().zip(&paths) {
        let _ = writeln!(buf, "                // {function}");
        write_path_transitions(&mut buf, accesses, names, loops);
    }
    let _ = writeln!(buf, "            }}");
    let _ = writeln!(buf, "        }}");
    let _ = writeln!(buf, "    }}");
    buf
}

/// Phase L9 (gap 1): sanitise a user-supplied state-name hint from
/// a `MUNUNU_STATE("…")` marker into a CTXDSL state identifier.
/// CTXDSL states are parsed as plain identifiers, so any non-alnum
/// becomes `_`; a leading digit is prefixed with `S_` so the result
/// starts with a letter; empty input falls back to `S`.
fn sanitise_state_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "S".to_string();
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert_str(0, "S_");
    }
    out
}

/// Sanitise a C identifier into a CTXDSL automaton name: first
/// char uppercase, rest preserved (CTXDSL is case-sensitive but
/// convention is PascalCase for automaton names; we cheaply convert
/// `uart_send` → `Uart_send`). Non-alnum becomes `_`. Empty input
/// produces `Func`.
fn sanitise_ident_for_ctxdsl(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut first = true;
    for c in name.chars() {
        let safe = if c.is_ascii_alphanumeric() || c == '_' {
            c
        } else {
            '_'
        };
        if first {
            out.push(safe.to_ascii_uppercase());
            first = false;
        } else {
            out.push(safe);
        }
    }
    if out.is_empty() {
        out.push_str("Func");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codesign::register_map::{
        AccessPath, Field, Register, RegisterDirection, RegisterMap, VisibilityClass,
    };

    fn uart_register_map() -> RegisterMap {
        RegisterMap {
            peripheral: "UART_LITE".to_string(),
            base_address: "0x40010000".to_string(),
            description: None,
            contract_uri: None,
            registers: vec![Register {
                name: "CTRL".to_string(),
                offset: 0,
                width_bits: 32,
                direction: RegisterDirection::Rw,
                visibility_class: VisibilityClass::Control,
                access_path: AccessPath::MmioDirect,
                description: None,
                fields: vec![Field {
                    name: "tx_start".to_string(),
                    bits: [0, 0],
                    sv_signal: None,
                    c_accessor: None,
                    description: None,
                }],
            }],
        }
    }

    #[test]
    fn sanitise_ident_pascal_cases_first_char() {
        assert_eq!(sanitise_ident_for_ctxdsl("uart_send"), "Uart_send");
        assert_eq!(sanitise_ident_for_ctxdsl("Foo"), "Foo");
        assert_eq!(sanitise_ident_for_ctxdsl(""), "Func");
    }

    #[test]
    fn linear_access_emits_one_state_per_access() {
        let accesses = vec![RegisterAccess {
            kind: AccessKind::Write,
            register: "CTRL".to_string(),
            field: Some("tx_start".to_string()),
            accessor: "(IR)".to_string(),
            source_line: 1,
            flow: AccessFlow::Linear,
            source_state_hint: None,
        }];
        let ctxdsl = synthesise_automaton_ctxdsl("fire", &accesses, &uart_register_map());
        assert!(ctxdsl.contains("state S0 initial"));
        assert!(ctxdsl.contains("state S1"));
        assert!(!ctxdsl.contains("Loop"));
        assert!(ctxdsl.contains("S0 -> S1 on label wr_ctrl_tx_start"));
    }

    #[test]
    fn polling_loop_access_emits_three_transitions_on_same_label() {
        let accesses = vec![RegisterAccess {
            kind: AccessKind::Read,
            register: "CTRL".to_string(),
            field: Some("tx_start".to_string()),
            accessor: "(IR)".to_string(),
            source_line: 1,
            flow: AccessFlow::PollingLoop,
            source_state_hint: None,
        }];
        let ctxdsl = synthesise_automaton_ctxdsl("poll", &accesses, &uart_register_map());
        assert!(ctxdsl.contains("state Loop0"));
        assert!(ctxdsl.contains("state S1"));
        let n = ctxdsl.matches("rd_ctrl_tx_start").count();
        assert!(n >= 3, "expected ≥3 enter/iterate/exit; got {n}");
    }

    #[test]
    fn sanitise_state_name_handles_edge_cases() {
        assert_eq!(sanitise_state_name("Polling"), "Polling");
        assert_eq!(sanitise_state_name("Tx Ready"), "Tx_Ready");
        assert_eq!(sanitise_state_name("3State"), "S_3State");
        assert_eq!(sanitise_state_name(""), "S");
        assert_eq!(sanitise_state_name("with-dashes"), "with_dashes");
    }

    #[test]
    fn state_hint_renames_source_states_in_synthesised_automaton() {
        let accesses = vec![
            RegisterAccess {
                kind: AccessKind::Read,
                register: "CTRL".to_string(),
                field: Some("tx_start".to_string()),
                accessor: "(IR)".to_string(),
                source_line: 1,
                flow: AccessFlow::PollingLoop,
                source_state_hint: Some("Polling".to_string()),
            },
            RegisterAccess {
                kind: AccessKind::Write,
                register: "CTRL".to_string(),
                field: Some("tx_start".to_string()),
                accessor: "(IR)".to_string(),
                source_line: 2,
                flow: AccessFlow::Linear,
                source_state_hint: Some("Ready".to_string()),
            },
        ];
        let ctxdsl = synthesise_automaton_ctxdsl("uart_send", &accesses, &uart_register_map());
        // Initial state is renamed by the first hint.
        assert!(
            ctxdsl.contains("state Polling initial"),
            "expected initial state renamed to 'Polling'; got:\n{ctxdsl}"
        );
        // Second hint renames the state between the two accesses.
        assert!(ctxdsl.contains("state Ready;"));
        // Terminal state after the last access keeps its default
        // name since no further hint applies.
        assert!(ctxdsl.contains("state S2;"));
        // Transitions reference the renamed states.
        assert!(
            ctxdsl.contains("Polling -> Loop0"),
            "expected polling-loop entry from 'Polling' state; got:\n{ctxdsl}"
        );
        assert!(
            ctxdsl.contains("Loop0 -> Ready"),
            "expected polling-loop exit into 'Ready' state; got:\n{ctxdsl}"
        );
        assert!(
            ctxdsl.contains("Ready -> S2"),
            "expected linear transition Ready -> S2; got:\n{ctxdsl}"
        );
    }

    #[test]
    fn synthesised_automaton_parses_back_through_ctxdsl_parser() {
        // Regression for the missing-`label`-keyword bug: the
        // synthesised `controllable { ... }` used to emit
        // `wr_data_byte;` without the `label` keyword, which the
        // CTXDSL parser rejected (it calls
        // `expect_keyword(Keyword::Label)` on every entry). The fix
        // emits `label wr_data_byte;` instead. This test wraps the
        // synthesised fragment in a `context { ... }` block and
        // confirms it round-trips through the parser.
        let accesses = vec![
            RegisterAccess {
                kind: AccessKind::Read,
                register: "CTRL".to_string(),
                field: Some("tx_start".to_string()),
                accessor: "(IR)".to_string(),
                source_line: 1,
                flow: AccessFlow::PollingLoop,
                source_state_hint: None,
            },
            RegisterAccess {
                kind: AccessKind::Write,
                register: "CTRL".to_string(),
                field: Some("tx_start".to_string()),
                accessor: "(IR)".to_string(),
                source_line: 2,
                flow: AccessFlow::Linear,
                source_state_hint: None,
            },
        ];
        let fragment = synthesise_automaton_ctxdsl("demo", &accesses, &uart_register_map());
        // The fragment is the `automata { ... }` block alone; wrap it
        // in a context for the parser.
        let full = format!("context Demo {{\n{fragment}}}\n");
        let parsed = crate::context_dsl::parse(&full).unwrap_or_else(|e| {
            panic!("synthesised CTXDSL failed to parse: {e:?}\n--- source ---\n{full}")
        });
        assert_eq!(parsed.automata.len(), 1);
        let auto = &parsed.automata[0];
        assert_eq!(auto.name.name, "Demo");
        // The controllable block carries the write label.
        assert!(
            auto.controllable
                .iter()
                .any(|l| l.name.name == "wr_ctrl_tx_start"),
            "expected wr_ctrl_tx_start in controllable block; got {:?}",
            auto.controllable
        );
    }
}

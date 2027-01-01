//! mununu#1512 — REPRODUCER (`r1512_…` fails on the parent commit, passes on the fix) and the
//! check of what a carried condition means.
//!
//! The condition of the procedural code an assertion sits in, and the `iff` of its clocking
//! event, were dropped: the statement was read at every step. An `assume` is then stronger than
//! written and proves false assertions; an `assert` is refuted where it does not apply.
//!
//! The tests use only API the parent already had (`translate_ast_json`,
//! `exact_symbolic_verdict`), so `make verify-repro TEST=r1512_` compiles against the parent.
//! The statements are built as slang writes them; its own output for every form is the fixture
//! of `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`
//! (`adapter/slang/clocking.rs`).

use mununu_core::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
use mununu_core::adapter::slang::translate::translate_ast_json;
use serde_json::{Value, json};

/// The value of `a`, `b`, `c` at a cycle.
type Wave<'w> = &'w dyn Fn(char, usize) -> bool;
/// Does the statement hold for the attempt that starts at a cycle (a hit, for a cover)?
type Attempt = fn(Wave<'_>, usize) -> bool;

fn signal(name: &str) -> Value {
    let address = 1 + "abc".find(name).unwrap_or(9);
    json!({"kind": "NamedValue", "type": "logic", "symbol": format!("{address} {name}")})
}

fn is(name: &str) -> Value {
    json!({"kind": "Simple", "expr": signal(name)})
}

fn after(parts: &[(u64, &str)]) -> Value {
    let elements: Vec<Value> = parts
        .iter()
        .map(|(delay, s)| json!({"sequence": is(s), "min": delay, "max": delay}))
        .collect();
    json!({"kind": "SequenceConcat", "elements": elements})
}

fn implies(op: &str, left: Value, right: Value) -> Value {
    json!({"kind": "Binary", "op": op, "left": left, "right": right})
}

fn posedge(iff: Option<&str>) -> Value {
    let mut event = json!({"kind": "SignalEvent", "edge": "PosEdge", "expr": signal("clk")});
    if let Some(gate) = iff {
        event["iff"] = signal(gate);
    }
    event
}

fn statement(kind: &str, spec: Value) -> Value {
    json!({"kind": "Block", "blockKind": "Sequential", "block": "90 p",
           "body": {"kind": "ConcurrentAssertion", "assertionKind": kind, "propertySpec": spec,
                    "ifTrue": {"kind": "Empty"}}})
}

/// `p: <kind> property (@(posedge clk iff c) <spec>);` as a module item.
fn under_iff(kind: &str, spec: Value) -> Value {
    let spec = json!({"kind": "Clocking", "clocking": posedge(Some("c")), "expr": spec});
    json!({"kind": "ProceduralBlock", "procedureKind": "Always", "body": statement(kind, spec)})
}

/// `always @(posedge clk) if (c) <statement>`, or its `else`.
fn under_if(kind: &str, taken: bool, spec: Value) -> Value {
    let empty = json!({"kind": "Empty"});
    let (yes, no) = if taken {
        (statement(kind, spec), empty)
    } else {
        (empty, statement(kind, spec))
    };
    json!({"kind": "ProceduralBlock", "procedureKind": "Always", "body": {
        "kind": "Timed", "timing": posedge(None), "stmt": {
            "kind": "Conditional", "conditions": [{"expr": signal("c")}],
            "ifTrue": yes, "ifFalse": no}}})
}

/// `a`, `b`, `c` as registers that repeat the 8 bits of their mask: one path.
fn repeating(masks: [u8; 3]) -> String {
    let mut l = vec![
        "1 sort bitvec 1".into(),
        "2 zero 1".into(),
        "3 one 1".to_string(),
    ];
    for (i, name) in ["a", "b", "c"].iter().enumerate() {
        let state = |k: usize| 10 + 100 * i + k % 8;
        for k in 0..8 {
            let shown = if k == 0 {
                name.to_string()
            } else {
                format!("{name}{k}")
            };
            l.push(format!("{} state 1 {shown}", state(k)));
        }
        for k in 0..8 {
            let start = if masks[i] >> k & 1 == 1 { 3 } else { 2 };
            l.push(format!("{} init 1 {} {start}", 30 + 100 * i + k, state(k)));
            l.push(format!(
                "{} next 1 {} {}",
                50 + 100 * i + k,
                state(k),
                state(k + 1)
            ));
        }
    }
    l.join("\n") + "\n"
}

/// The formula of `member` against the statement's meaning, attempt by attempt, on 60 words.
fn agrees_with_every_attempt(name: &str, member: Value, cover: bool, attempt: Attempt) {
    let ast = json!({"design": {"kind": "Instance", "name": "t", "body": {
        "kind": "InstanceBody", "name": "t", "addr": 80, "members": [member]}}});
    let report = translate_ast_json(&ast.to_string()).expect("the document parses");
    assert_eq!(
        report.unsupported.len(),
        0,
        "{name}: {:?}",
        report.unsupported
    );
    let text = &report.translated[0].formula;
    let formula = mununu_core::mu_calculus::parser::parse(text).expect("the formula parses");
    let mut seed: u32 = 0x1512;
    let mut byte = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as u8
    };
    let mut seen = [0usize; 2];
    for round in 0..60 {
        // `a` and `b` mostly true, then mostly false: both answers come up for every form.
        let masks = if round % 2 == 0 {
            [
                byte() | byte() | byte(),
                byte() | byte() | byte(),
                byte() & byte(),
            ]
        } else {
            [byte() & byte(), byte() & byte(), byte() & byte()]
        };
        let wave = |s: char, t: usize| masks[s as usize - 'a' as usize] >> (t % 8) & 1 == 1;
        let truth = if cover {
            (0..8).any(|t| attempt(&wave, t))
        } else {
            (0..8).all(|t| attempt(&wave, t))
        };
        let want = if truth {
            ExactVerdict::Holds
        } else {
            ExactVerdict::Violated
        };
        let got = exact_symbolic_verdict(&repeating(masks), &formula).expect("it is decided");
        assert_eq!(got, want, "{name}: {text} on {masks:?}");
        seen[usize::from(truth)] += 1;
    }
    assert!(
        seen[0] > 3 && seen[1] > 3,
        "{name}: one answer only: {seen:?}"
    );
}

/// The two shortest forms: `if (c)` and `iff c` around `a`.
#[test]
fn r1512_a_statement_is_not_read_where_its_condition_is_false() {
    let holds: Attempt = |w, t| !w('c', t) || w('a', t);
    for kind in ["Assert", "Assume"] {
        agrees_with_every_attempt("if (c) a", under_if(kind, true, is("a")), false, holds);
        agrees_with_every_attempt("iff c, a", under_iff(kind, is("a")), false, holds);
    }
}

/// The condition is read in the first cycle of the attempt and in no other: with the condition
/// false one cycle later the rest of the property still counts.
#[test]
fn x1512_the_condition_is_read_in_the_first_cycle_only() {
    const NOW: &str = "OverlappedImplication";
    const NEXT: &str = "NonOverlappedImplication";
    let eventually = json!({"kind": "Unary", "op": "SEventually", "expr": is("b")});
    let forms: Vec<(&str, Value, bool, Attempt)> = vec![
        (
            "if (c) a |=> b",
            under_if("Assert", true, implies(NEXT, is("a"), is("b"))),
            false,
            |w, t| !(w('c', t) && w('a', t)) || w('b', t + 1),
        ),
        (
            "if (c) ; else a |=> b",
            under_if("Assert", false, implies(NEXT, is("a"), is("b"))),
            false,
            |w, t| w('c', t) || !w('a', t) || w('b', t + 1),
        ),
        (
            "if (c) a ##1 b |=> a",
            under_if(
                "Assert",
                true,
                implies(NEXT, after(&[(0, "a"), (1, "b")]), is("a")),
            ),
            false,
            |w, t| !(w('c', t) && w('a', t) && w('b', t + 1)) || w('a', t + 2),
        ),
        (
            "if (c) ##1 b",
            under_if("Assert", true, after(&[(1, "b")])),
            false,
            |w, t| !w('c', t) || w('b', t + 1),
        ),
        (
            "if (c) s_eventually b",
            under_if("Assert", true, eventually),
            false,
            |w, t| !w('c', t) || (t..t + 8).any(|u| w('b', u)),
        ),
        (
            "if (c) cover a ##1 b",
            under_if("CoverProperty", true, after(&[(0, "a"), (1, "b")])),
            true,
            |w, t| w('c', t) && w('a', t) && w('b', t + 1),
        ),
        (
            "iff c, a |-> b",
            under_iff("Assert", implies(NOW, is("a"), is("b"))),
            false,
            |w, t| !(w('c', t) && w('a', t)) || w('b', t),
        ),
        (
            "iff c, cover a",
            under_iff("CoverProperty", is("a")),
            true,
            |w, t| w('c', t) && w('a', t),
        ),
    ];
    for (name, member, cover, attempt) in forms {
        agrees_with_every_attempt(name, member, cover, attempt);
    }
}

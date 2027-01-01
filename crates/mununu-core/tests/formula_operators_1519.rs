//! mununu#1519, mununu#1520 — what a formula's operators answer, through the API.
//!
//! Its own top-level integration test, so `make verify-repro FEATURES=api` builds the parent
//! with this file alone; it calls only what the parent already has.

use mununu_core::api::ops::context_verify;
use mununu_core::mu_calculus::parser;
use serde_json::json;

/// `S0` may go to `S1`, where `p` holds, by the controller's move, and to `S2`, where it does
/// not, by the environment's.
const CONTEXT: &str = r#"
context steps {
    alphabet { label c; label u; }
    automata {
        automaton M {
            controllable { label c; }
            states { state S0 initial; state S1; state S2; }
            transitions {
                transition S0 -> S1 on label c;
                transition S0 -> S2 on label u;
                transition S1 -> S1 on label u;
                transition S2 -> S2 on label u;
            }
            predicates { predicate p = state S1; }
        }
    }
    mu_formulas {
        formula one_step { over M; body = <> p; }
        formula bounded_one { over M; body = <(steps <= 1)> p; }
        formula bounded_two { over M; body = <(steps <= 2)> p; }
        formula two_steps_written { over M; body = <> (p || <> p); }
    }
}
"#;

/// `S0` has a transition into `p`: the bounded diamond holds there, as the plain one does. It
/// was refused because the environment's move does not lead into `p`.
#[test]
fn r1519_a_bounded_diamond_asks_for_one_path() {
    for formula in [
        "one_step",
        "bounded_one",
        "bounded_two",
        "two_steps_written",
    ] {
        let request = serde_json::from_value(json!({
            "context": { "name": "steps.ctxdsl", "content": CONTEXT },
            "formula": formula,
            "automaton": "M",
        }))
        .expect("a well-formed request");
        let response = context_verify(request).expect("the context evaluates");
        assert_eq!(
            response.results[0].satisfying_state_names,
            ["S0", "S1"],
            "{formula}"
        );
    }
}

/// A fixpoint whose variable stands under one `!` has no value, and its evaluation never ended.
/// Only the parser is asked here: on the parent the evaluation does not come back.
#[test]
fn r1520_a_fixpoint_that_is_not_monotone_does_not_parse() {
    for text in ["mu X. (!X)", "nu Y. (p && ! ([] Y))"] {
        assert!(parser::parse(text).is_err(), "{text}");
    }
    assert!(parser::parse("mu X. (!(!X))").is_ok());
}

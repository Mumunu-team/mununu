//! mununu#1517 — the counterstrategy is computed on the negation of the formula. The negation of
//! `!p` was `!p`, so for a formula with a negated atom the environment was shown winning from
//! states in which the formula holds.
//!
//! Its own top-level integration test, so `make verify-repro FEATURES=api` builds the parent
//! with this file alone; it calls only what the parent already has.

use mununu_core::api::ops::context_verify;
use serde_json::json;

/// `S0` may go to `S1`, where `p` holds, or to `S2`, from which `p` is never reached.
const CONTEXT: &str = r#"
context neg {
    alphabet { label step; }
    automata {
        automaton M {
            states { state S0 initial; state S1; state S2; }
            transitions {
                transition S0 -> S1 on label step;
                transition S0 -> S2 on label step;
                transition S1 -> S0 on label step;
                transition S2 -> S2 on label step;
            }
            predicates {
                predicate p = state S1;
                predicate s0 = state S0;
                predicate s2 = state S2;
            }
        }
    }
    mu_formulas {
        formula never_p { over M; body = nu X. ((! p) && [] X); }
        formula never_p_unnegated { over M; body = nu X. ((s0 || s2) && [] X); }
        formula settles { over M; body = mu X. ((! p && ! s0) || [] X); }
        formula settles_grouped { over M; body = mu X. (! (p || s0) || [] X); }
    }
}
"#;

/// The environment wins exactly from the states in which the formula does not hold, whether the
/// formula is written with a `!` or without.
#[test]
fn r1517_the_environment_does_not_win_where_the_formula_holds() {
    for formula in ["never_p", "never_p_unnegated", "settles", "settles_grouped"] {
        let request = serde_json::from_value(json!({
            "context": { "name": "neg.ctxdsl", "content": CONTEXT },
            "formula": formula,
            "automaton": "M",
            "counterstrategy": true,
        }))
        .expect("a well-formed request");
        let response = context_verify(request).expect("the context evaluates");
        let row = &response.results[0];
        assert_eq!(row.satisfying_state_names, ["S2"], "{formula}");
        let strategy = row.counterstrategy.as_ref().expect("a violated formula");
        assert_eq!(
            strategy.environment_winning_states,
            ["S0", "S1"],
            "{formula}: {}",
            strategy.inverted_formula
        );
    }
}

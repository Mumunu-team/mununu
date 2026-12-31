//! mununu#1464, mununu#1484 and mununu#1486 — REPRODUCERS (each fails on the parent commit,
//! passes on the fix).
//!
//! A reset condition that is no one-bit input was not read as a tie, the tie questions were
//! answered wrongly on a model with a register that has no initializer, a pin that selects a
//! mode beside a declared reset was read as a reset, and a `violated` found on a model with
//! more runs than the design was a strict `violated`.
//!
//! The tests use only API the parent already had (`held_in_reset`, `tied_not_declared`,
//! `implied_tie`, `inject_reset_init`, `pin_inputs_to_constants`, `emit_assume_ok_monitor`,
//! `exact_ladder_within_run_budget`, `RunVerdict::derive`), so
//! `make verify-repro TEST=r1464_1484_1486_` compiles against the parent and fails there.
//! They live outside the files they test on purpose: `verify-repro` copies every file holding
//! the test name into the parent tree, and a test in a fixed file carries the fix with it.
//!
//! The class tables are beside the code:
//! `x1464_a_reset_condition_a_pinned_wide_input_fixes_is_a_tie` and
//! `x1486_a_pin_that_selects_a_mode_is_not_a_reset` (`adapter/btor2/held_in_reset.rs`),
//! `x1464_the_tie_is_asked_of_the_condition_that_loads_the_registers`
//! (`adapter/slang/verify_auto.rs`),
//! `x1484_a_violated_on_a_model_with_more_runs_than_the_design_is_a_strict_unknown`
//! (`run_verdict.rs`). mununu#1465 has no reproducer here: its question is new output of the
//! translator, which no API of the parent carries.

use mununu_core::adapter::btor2::assume_monitor::{
    AssumeSpec, assume_shape, emit_assume_ok_monitor,
};
use mununu_core::adapter::btor2::held_in_reset::{
    Implied, TieStrength, held_in_reset, implied_tie, tied_not_declared,
};
use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
use mununu_core::adapter::btor2::reset_init::inject_reset_init;
use mununu_core::adapter::btor2::symbolic_bitblast::{
    ExactSymbolicOptions, ExactVerdict, exact_ladder_within_run_budget,
};
use mununu_core::run_verdict::{DeclaredInputs, RunVerdict, verb_for_cli};

fn ties(of: &[(&str, u64)]) -> Vec<(String, u64)> {
    of.iter().map(|(n, v)| (n.to_string(), *v)).collect()
}

/// The model a verb runs with `resets` declared and `pins` tied: the post-reset start written
/// in, then each reset tied inactive and each pin at its value.
fn held(model: &str, resets: &[(&str, u64)], pins: &[(&str, u64)]) -> String {
    let (resets, pins) = (ties(resets), ties(pins));
    let started = inject_reset_init(model, &resets, &pins).expect("the model parses");
    let reset_tied = pin_inputs_to_constants(&started, &resets).0;
    pin_inputs_to_constants(&reset_tied, &pins).0
}

fn reads(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// mununu#1464 — `if (!rc[0]) cnt <= 0; else if (en) cnt <= cnt + 1;` with the 4-bit `rc`
/// pinned to 0: the design never leaves its reset. The parent read a tie only off a one-bit
/// input, said nothing, and a `holds` of that run stood.
#[test]
fn r1464_1484_1486_a_wide_pin_at_the_reset_level_holds_the_design_in_reset() {
    const BIT_OF_A_VECTOR: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 sort bitvec 4\n\
        4 input 3 rc\n5 input 1 en\n6 state 2 cnt\n7 zero 2\n8 one 2\n9 add 2 6 8\n\
        11 ite 2 5 9 6\n20 slice 1 4 0 0\n30 ite 2 20 11 7\n31 next 2 6 30\n";
    for value in [0, 2] {
        let model = held(BIT_OF_A_VECTOR, &[], &[("rc", value)]);
        let found = held_in_reset(&model, &reads(&["cnt"]))
            .unwrap_or_else(|| panic!("rc={value}: the run is held in reset\n{model}"));
        assert_eq!(found.registers, ["cnt"], "rc={value}");
    }
    // Pinned so that the design runs, and free: not held.
    for pins in [&[("rc", 1u64)][..], &[]] {
        let model = held(BIT_OF_A_VECTOR, &[], pins);
        assert!(
            held_in_reset(&model, &reads(&["cnt"])).is_none(),
            "{pins:?}"
        );
    }
}

/// mununu#1464 — `rq <= rst_n;` with no initializer, beside `assume property (rq)`: no run
/// that keeps the assumption has `rst_n` at 0, so the input is tied to 1. The parent asked
/// "is there a run with the input at v" and read the answer at every start state: the start
/// state with `rq` at 0 has no run that keeps the assumption, both answers were "no", and the
/// reading was "no run keeps the assumptions" (nothing tied).
#[test]
fn r1464_1484_1486_a_tie_through_a_register_with_no_initializer_is_found() {
    const COUNTER_AND_COPY: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n\
        4 input 1 en\n5 state 2 cnt\n6 zero 2\n7 one 2\n8 add 2 5 7\n9 ite 2 4 8 5\n\
        10 ite 2 3 9 6\n11 next 2 5 10\n12 state 1 rq\n13 next 1 12 3\n";
    let implied = |body: &str| {
        let assumption =
            mununu_core::mu_calculus::parser::parse(&format!("nu X. (({body}) && [] X)"))
                .expect("an assumption");
        let spec = AssumeSpec {
            shape: assume_shape(&assumption).expect("an applicable shape"),
            hold_after: 0,
            arm_after: 0,
        };
        let (model, refused) =
            emit_assume_ok_monitor(COUNTER_AND_COPY, &[(&assumption, spec)], false)
                .expect("the monitor");
        assert!(refused.iter().all(Option::is_none), "{refused:?}");
        let mut holds = |question: &str| -> Result<bool, String> {
            let formula = mununu_core::mu_calculus::parser::parse(question)
                .map_err(|e| format!("{question}: {e}"))?;
            match exact_ladder_within_run_budget(
                &model,
                &formula,
                &std::collections::HashSet::new(),
                &ExactSymbolicOptions::default(),
            )
            .result
            {
                Ok((ExactVerdict::Holds, _)) => Ok(true),
                Ok((ExactVerdict::Violated, _)) => Ok(false),
                Err(why) => Err(why),
            }
        };
        implied_tie("rst_n", &mut holds)
    };
    assert_eq!(implied("rq"), Implied::Tied(1, TieStrength::Always));
    assert_eq!(implied("(!(rq))"), Implied::Tied(0, TieStrength::Always));
    // An assumption that does not read the copy leaves the input free.
    assert_eq!(implied("en"), Implied::Free);
}

/// mununu#1486 — beside a declared reset, a pin that selects a mode is not a reset. The
/// parent reported the pin of `load` as a reset the run never passes through (a strict
/// `unknown`, with the advice to declare `load` as the reset), and the pin of `en` as holding
/// the design in reset (`unknown`).
#[test]
fn r1464_1484_1486_a_mode_pin_beside_a_declared_reset_is_not_a_reset() {
    // `if (!rst_n) q <= 0; else if (load) q <= 2; else q <= q + 1;`, `q` initialised to 0.
    const LOADER: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 load\n\
        5 state 2 q\n6 zero 2\n7 one 2\n8 add 2 5 7\n9 constd 2 2\n10 ite 2 4 9 8\n\
        11 ite 2 3 10 6\n12 next 2 5 11\n13 init 2 5 6\n";
    let declared = ["rst_n".to_string()];
    let model = held(LOADER, &[("rst_n", 1)], &[("load", 0)]);
    assert_eq!(
        tied_not_declared(&model, &reads(&["q"]), &declared),
        None,
        "the declared reset starts `q`\n{model}"
    );
    // `if (!rst_n) {lk, cnt} <= 0; else begin lk <= arm & en; cnt <= cnt + 1; end`.
    const LOCK: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 en\n\
        5 input 1 arm\n6 state 1 lk\n7 zero 1\n8 and 1 5 4\n9 ite 1 3 8 7\n10 next 1 6 9\n\
        11 state 2 cnt\n12 zero 2\n13 one 2\n14 add 2 11 13\n15 ite 2 3 14 12\n\
        16 next 2 11 15\n";
    let model = held(LOCK, &[("rst_n", 1)], &[("en", 0)]);
    assert_eq!(
        held_in_reset(&model, &reads(&["lk", "cnt"])),
        None,
        "`cnt` runs out of the declared reset\n{model}"
    );
    // The declared reset at the wrong level beside the same pin is still held in reset.
    let wrong = held(LOCK, &[("rst_n", 0)], &[("en", 1)]);
    let found = held_in_reset(&wrong, &reads(&["lk", "cnt"])).expect("held in reset");
    assert_eq!(found.tie, "rst_n=0");
}

/// mununu#1484 — a `violated` beside a caveat that says the model has runs the design lacks
/// (`--cutpoint`: `control-slice`) is not a strict `violated`: the counterexample may be one
/// of those runs. A `cover` that was not reached fails for lack of a run, and stays one. The
/// parent read every `violated` as strict.
#[test]
fn r1464_1484_1486_a_violated_under_a_cut_point_is_a_strict_unknown() {
    let verb = verb_for_cli("sv verify-auto").expect("a verdict verb");
    let report = |formula: &str| {
        serde_json::json!({
            "properties": [{"name": "p", "formula": formula, "outcome": "violated"}],
            "unsupported": [],
            "notes": [{
                "kind": "control-slice",
                "level": "soundness-caveat",
                "summary": "1 net was cut and is driven by a free input",
            }],
        })
    };
    let declared = DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]);
    let assertion = RunVerdict::derive(&report("nu X. ((q != 3) && [] X)"), &declared);
    assert_eq!(assertion.outcome.as_str(), "violated");
    assert_eq!(assertion.strict_outcome.as_str(), "unknown");
    let reason = assertion.strict_reason.unwrap_or_default();
    assert!(reason.contains("control-slice"), "{reason}");
    let cover = RunVerdict::derive(&report("mu X. ((q == 3) || <> X)"), &declared);
    assert_eq!(cover.outcome.as_str(), "violated");
    assert_eq!(cover.strict_outcome.as_str(), "violated");
}

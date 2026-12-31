//! mununu#1466 and mununu#1468 — REPRODUCERS (each fails on the parent commit, passes on the fix).
//!
//! What a declared reset writes to a memory was not applied, a tie held an input on the rising
//! edge only, a reset behind a divider-gated copy was not followed, and the recoverability
//! verbs did not apply the strict reading to a `violated` over storage the reset leaves open.
//!
//! The tests use only API the parent already had (`inject_reset_init`,
//! `pin_inputs_to_constants`, `compose_clock_cycle`, `held_in_reset`, `RunVerdict::derive`), so
//! `make verify-repro TEST=r1466_1468_` compiles against the parent and fails there. They live
//! outside the files they test on purpose: `verify-repro` copies every file holding the test
//! name into the parent tree, and a test in a fixed file carries the fix with it.
//!
//! The class tables are beside the code: `x1466_what_the_reset_writes_to_a_memory_is_its_start`
//! (`adapter/btor2/reset_init.rs`), `x1466_a_tie_holds_at_both_edges_of_the_clock` and
//! `x1468_a_tie_is_followed_through_a_register_written_when_a_divider_ticks`
//! (`adapter/btor2/held_in_reset.rs`),
//! `x1468_the_notes_of_a_single_property_verb_are_read_by_the_strict_reading`
//! (`run_verdict.rs`).

use mununu_core::adapter::btor2::ast::{Node, Op};
use mununu_core::adapter::btor2::both_edges::compose_clock_cycle;
use mununu_core::adapter::btor2::held_in_reset::held_in_reset;
use mununu_core::adapter::btor2::parser;
use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
use mununu_core::adapter::btor2::reset_init::inject_reset_init;
use mununu_core::run_verdict::{DeclaredInputs, RunVerdict, verb_for_cli};

/// A declared reset as the readers hold it: the signal and its inactive value.
fn active_low(signal: &str) -> Vec<(String, u64)> {
    vec![(signal.to_string(), 1)]
}

/// The model a verb runs with `resets` declared: the post-reset start written in, then each
/// reset tied inactive (what `hold_declared_resets` does, by the two functions it calls).
fn held(model: &str, resets: &[(String, u64)]) -> String {
    let started = inject_reset_init(model, resets, &[]).expect("the model parses");
    pin_inputs_to_constants(&started, resets).0
}

/// `initial mem = '{0,0,0,0}; always_ff @(posedge clk) if (!rst_n) mem[1] <= 3;` as the lift
/// writes it. After a reset word 1 is 3. The parent kept the memory's own `init`: the run
/// started with word 1 at 0, and `o != 3` (`o = mem[ra]`) was reported `holds`.
#[test]
fn r1466_1468_a_memory_starts_at_what_the_declared_reset_wrote() {
    const ONE_WORD: &str = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 rst_n\n\
        4 sort bitvec 2\n5 sort array 4 4\n6 const 4 00\n7 state 5 mem\n8 init 5 7 6\n\
        9 const 4 01\n10 read 4 7 9\n11 output 10 o\n12 const 4 11\n13 ite 4 3 6 12\n\
        14 read 4 7 9\n15 not 4 13\n16 and 4 14 15\n17 and 4 12 13\n18 or 4 17 16\n\
        19 write 5 7 9 18\n20 redor 1 13\n21 ite 5 20 19 7\n22 next 5 7 21\n";
    let out = inject_reset_init(ONE_WORD, &active_low("rst_n"), &[]).expect("the model parses");
    let file = parser::parse(&out).expect("what comes out parses");
    let start = file
        .lines
        .iter()
        .find_map(|l| match &l.node {
            Node::Init {
                state: 7, value, ..
            } => Some(value.nid()),
            _ => None,
        })
        .expect("the memory has a start");
    assert_ne!(
        start, 6,
        "the start is not the one constant for every word: the reset wrote word 1\n{out}"
    );
    // The start is built from `write`s the reset phase added (after the model's last line).
    let added_writes = file
        .lines
        .iter()
        .filter(|l| l.nid > 22 && matches!(&l.node, Node::Op { op: Op::Write, .. }))
        .count();
    assert_eq!(added_writes, 4, "one `write` per known word:\n{out}");
}

/// `always @(negedge clk) r <= rst_n ? d : 0;` and the same on the rising edge for `q`, one
/// step per clock period: the falling half reads `rst_n$fall` and `d$fall`. The parent held
/// `rst_n` only: `r` started at any value, and its reset could fire when the clock fell in
/// the middle of a run that declared it.
#[test]
fn r1466_1468_a_declared_reset_and_a_pin_hold_an_input_at_both_clock_edges() {
    let cycle = compose_clock_cycle(
        "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n14 input 1 rst_n\n\
         5 state 1 r\n7 state 1 q\n15 ite 1 14 2 4\n9 ite 1 3 15 5\n10 next 1 5 9\n\
         12 ite 1 -3 15 7\n13 next 1 7 12\n",
        "phase",
    )
    .expect("composes")
    .btor2;
    let tied = held(&cycle, &active_low("rst_n"));
    let keyword_of = |text: &str, name: &str| -> Option<String> {
        text.lines()
            .find(|l| l.split_whitespace().nth(3) == Some(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .map(str::to_string)
    };
    assert_eq!(keyword_of(&tied, "rst_n").as_deref(), Some("one"));
    assert_eq!(
        keyword_of(&tied, "rst_n$fall").as_deref(),
        Some("one"),
        "the reset is held when the clock falls too:\n{tied}"
    );
    // Both registers have a start value: each has an `init` line.
    let file = parser::parse(&tied).expect("parses");
    let started: Vec<i64> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Init { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert!(
        started.contains(&5) && started.contains(&7),
        "`r` (falling edge) and `q` start at their reset value: {started:?}\n{tied}"
    );
    // A pin is reported once and ties both copies.
    let (pinned, names) = pin_inputs_to_constants(&cycle, &[("d".to_string(), 1)]);
    assert_eq!(names, ["d=1"]);
    assert_eq!(keyword_of(&pinned, "d$fall").as_deref(), Some("one"));
}

/// `div <= div + 1; if (div == 0) rst_s <= rst_n;`, and `cnt` is cleared while `!rst_s`. With
/// the reset declared at the wrong level the design is held in reset from the divider's first
/// tick on. The parent did not see it (from every register unknown the enable is never known
/// to rise), and a `holds` of that run stood.
#[test]
fn r1466_1468_a_reset_behind_a_divider_gated_copy_is_followed() {
    const DIVIDER: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 en\n\
        5 state 2 div\n6 one 2\n7 add 2 5 6\n8 next 2 5 7\n9 zero 2\n10 eq 1 5 9\n\
        11 state 1 rst_s\n12 ite 1 10 3 11\n13 next 1 11 12\n30 state 2 cnt\n31 zero 2\n\
        32 one 2\n33 add 2 30 32\n34 ite 2 4 33 30\n35 ite 2 11 34 31\n36 next 2 30 35\n";
    let reads = ["cnt".to_string()];
    // `--reset rst_n=high` on a reset that is active low: held at 0 for the run.
    let wrong = held(DIVIDER, &[("rst_n".to_string(), 0)]);
    let found = held_in_reset(&wrong, &reads).expect("the run is held in reset");
    assert_eq!(found.tie, "rst_n=0");
    assert_eq!(found.registers, ["cnt"]);
    // The right level keeps its verdict.
    assert!(held_in_reset(&held(DIVIDER, &active_low("rst_n")), &reads).is_none());
}

/// The recoverability verbs decide one property. A `violated` beside the note that the
/// target reads storage with no start value is a strict `unknown`, as a row of
/// `sv verify-auto` noted `violated-from-free-start` is. The parent read no such note on
/// these verbs: the strict reading stayed `violated`.
#[test]
fn r1466_1468_a_violated_recoverability_target_over_open_storage_is_a_strict_unknown() {
    for cli in ["btor2 verify-recoverability", "sv verify-recoverability"] {
        let verb = verb_for_cli(cli).expect("a verdict verb");
        let report = serde_json::json!({
            "outcome": "violated",
            "lift_notes": [{
                "kind": "property-reads-free-start",
                "level": "info",
                "summary": "the target reads 1 register(s) that start at any value",
            }],
        });
        let run = RunVerdict::derive(
            &report,
            &DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]),
        );
        assert_eq!(run.outcome.as_str(), "violated", "`{cli}`");
        assert_eq!(run.strict_outcome.as_str(), "unknown", "`{cli}`");
    }
}

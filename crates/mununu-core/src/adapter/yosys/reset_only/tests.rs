//! mununu#1553. The fixtures were captured 2027-01-01 from `testdata/reset_only_shapes.sv` and
//! `reset_only_no_hold.sv` (staged as `work.sv`): the AST by slang 11, the snapshots by the lift
//! script's own prefix (`read_slang …; hierarchy; proc; write_json`) on the plugin of
//! oss-cad-suite 2026-08-24 (`old_plugin`) and 2026-12-10 (`new_plugin`). Types, constants,
//! attributes and parameters are left out of the files; nothing here reads them.
use super::*;

const SHAPES: &str = include_str!("../testdata/reset_only_shapes.sv");
const SHAPES_AST: &str = include_str!("../testdata/reset_only_shapes.ast.json");
const SHAPES_OLD: &str = include_str!("../testdata/reset_only_shapes.old_plugin.json");
const SHAPES_OLD_KEPT: &str = include_str!("../testdata/reset_only_shapes.old_plugin_kept.json");
const SHAPES_NEW: &str = include_str!("../testdata/reset_only_shapes.new_plugin.json");
const NO_HOLD: &str = include_str!("../testdata/reset_only_no_hold.sv");
const NO_HOLD_AST: &str = include_str!("../testdata/reset_only_no_hold.ast.json");
const NO_HOLD_OLD: &str = include_str!("../testdata/reset_only_no_hold.old_plugin.json");

/// Every register of `reset_only_shapes.sv` the 2026-08-24 plugin loses, whole or in part.
const LOST: [&str; 19] = [
    "blocking_b", // blocking assignments
    "by_arm",     // in an arm of a `case`
    "by_case",    // a case on a localparam
    "gg[0].z",    // one iteration of a generate loop
    "high",       // `always @(posedge clk or posedge rst)`, active high
    "init_v",     // a declaration initializer: no `x` anywhere, the net is the initializer
    "looped",     // a loop whose body is a block of one statement
    "macro_v",    // a macro as the reset value
    "mem",        // three of four words of an array, reset in a loop
    "nested",     // a dead `if` inside a live one
    "one",        // the issue's shape
    "only_reset", // an empty else
    "part",       // the bits beside a partial write (mununu#1318)
    "s",          // one field of a packed struct
    "set1",       // set, not reset
    "two_a",      // one of two targets of a concatenation
    "u_off.q",    // in an instance, by its parameter
    "vec",        // a vector beside a register the branch writes
    "wrapped",    // `begin … end` around one statement
];

fn sources(text: &str) -> Vec<(String, String)> {
    vec![("work.sv".to_string(), text.to_string())]
}

fn all_lost(ast: &str, text: &str, hier: &str) -> BTreeSet<String> {
    reset_branches(ast, &sources(text))
        .expect("the AST reads")
        .iter()
        .flat_map(|b| lost(hier, &b.targets))
        .collect()
}

/// The registers the old plugin loses are exactly these, on the flattened lift and on the
/// per-module lift's snapshot; the fixed plugin loses none. What the design leaves open itself
/// (`x_wire`, `undriven`, `x_reg`), a register with a synchronous reset, one that holds itself,
/// and a register no reset writes are on no list.
#[test]
fn x1553_every_register_shape_the_plugin_loses_is_named_and_no_other() {
    // `i` only counts the reset loop: a loop counter is no register, and is not named.
    let expected: BTreeSet<String> = LOST.iter().map(|s| s.to_string()).collect();
    assert_eq!(all_lost(SHAPES_AST, SHAPES, SHAPES_OLD), expected);
    assert_eq!(all_lost(SHAPES_AST, SHAPES, SHAPES_OLD_KEPT), expected);
    assert_eq!(all_lost(SHAPES_AST, SHAPES, SHAPES_NEW), BTreeSet::new());
}

/// The repaired text: each process that lost a register holds its targets at the top of the
/// synchronous branch, every line keeps its number, and a process that lost none is untouched.
#[test]
fn x1553_the_hold_is_the_reset_branch_with_every_value_replaced_by_its_target() {
    let fixed = repair_from(
        SHAPES_AST,
        &sources(SHAPES),
        &YosysOptions::default(),
        SHAPES_OLD,
    )
    .expect("every shape has a hold")
    .expect("registers were lost");
    for needle in [
        "if (!rst_n) one <= 1'b0; else  begin begin one <= one; end if (HAS && e) one <= 1'b1; end ",
        "{two_a, two_b} <= {two_a, two_b};",
        "macro_v <= macro_v;",
        "begin       by_case <= by_case; nested <= nested;     end end begin : run",
        "end : run end ",
        "only_reset <= only_reset; end ; end ",
        "for (i = 0; i < 4; i = i + 1) mem[i] <= mem[i];",
        "s.v <= s.v; s.p[2:0] <= s.p[2:0];",
        "part <= part;",
        "blocking_b = blocking_b;",
        "q <= q; end if (E) q <= d; end ",
        "else begin : run_one  begin begin wrapped <= wrapped; end if (HAS) wrapped <= e; end  end",
        "for (int k = 0; k < 2; k++) begin looped[k] <= looped[k]; end end if (HAS) begin : run_loop",
        "looped[d[0]] <= d; end : run_loop end ",
        "else  begin begin by_arm <= by_arm; end case (d[1:0])",
        "    endcase end ",
    ] {
        assert!(
            fixed.content.contains(needle),
            "{needle}\n{}",
            fixed.content
        );
    }
    for untouched in [
        "if (!rst_n) kept <= 1'b0; else kept <= e;",
        "self <= HAS ? e : self;",
        "if (!rst_n) x_reg <= 1'b0; else x_reg <= 1'bx;",
    ] {
        assert!(fixed.content.contains(untouched), "{untouched}");
    }
    assert_eq!(fixed.content.lines().count(), SHAPES.lines().count());
    assert_eq!(fixed.registers.len(), LOST.len());
    // The check of the second lift: satisfied by registers, not by the first snapshot.
    assert!(fixed.check(SHAPES_NEW).is_ok());
    assert!(fixed.check(SHAPES_OLD).is_err());
    // Nothing lost, nothing written.
    let none = repair_from(
        SHAPES_AST,
        &sources(SHAPES),
        &YosysOptions::default(),
        SHAPES_NEW,
    )
    .expect("reads");
    assert!(none.is_none());
}

/// What cannot be restored with certainty is refused by name, with the reason and the remedy:
/// a process a macro writes, a task in the reset branch, a choice that reads what the branch
/// assigns, a loop counter the design reads elsewhere.
#[test]
fn x1553_a_lost_register_with_no_certain_hold_is_refused_by_name() {
    let err = repair_from(
        NO_HOLD_AST,
        &sources(NO_HOLD),
        &YosysOptions::default(),
        NO_HOLD_OLD,
    )
    .err()
    .expect("refused");
    assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
    for needle in [
        "by_choice",
        "by_macro",
        "by_task",
        "inc",
        "words",
        "2026-10-29",
        "q <= q;",
        "PR #397",
    ] {
        assert!(err.message.contains(needle), "{needle}: {}", err.message);
    }
    for b in reset_branches(NO_HOLD_AST, &sources(NO_HOLD)).expect("reads") {
        assert!(b.hold.is_err(), "{b:?}");
    }
}

/// The plugin's own AST dump carries no positions: the same registers are named, and refused.
#[test]
fn x1553_without_source_positions_the_same_registers_are_refused() {
    let mut ast: Value = serde_json::from_str(SHAPES_AST).expect("json");
    fn strip(n: &mut Value) {
        match n {
            Value::Object(o) => {
                o.retain(|k, _| !k.starts_with("source_"));
                o.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut ast);
    let err = repair_from(
        &ast.to_string(),
        &sources(SHAPES),
        &YosysOptions::default(),
        SHAPES_OLD,
    )
    .err()
    .expect("refused");
    for name in &LOST {
        assert!(err.message.contains(name), "{name}: {}", err.message);
    }
}

/// The registers of the issue beside what must keep its reading, through a real lift.
const LOCKED: &str = r#"module locked_for_ever #(parameter bit HAS_UNLOCK = 0) (
    input logic clk, rst_n, bad, cmd, input logic [3:0] d, output logic locked);
  logic un;
  logic [3:0] cfg = 4'd2;
  logic open_net;
  assign open_net = 1'bx;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) un <= 1'b0; else if (HAS_UNLOCK && cmd) un <= 1'b1;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) cfg <= 4'd9; else if (HAS_UNLOCK) cfg <= d;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) locked <= 1'b0; else if (un) locked <= 1'b0; else if (bad) locked <= 1'b1;
  Un_A: assert property (@(posedge clk) disable iff (!rst_n) !un);
  Cfg_A: assert property (@(posedge clk) disable iff (!rst_n) cfg == 4'd9);
  CfgInit_A: assert property (@(posedge clk) disable iff (!rst_n) cfg == 4'd2);
  Same_A: assert property (@(posedge clk) disable iff (!rst_n) ##1 $stable(un));
  Open_A: assert property (@(posedge clk) disable iff (!rst_n) !open_net);
endmodule
"#;

/// mununu#1553 through both verbs, on whichever plugin the image has: after reset a register
/// only its reset writes holds its reset value (`cfg` too, whose initializer is another value);
/// with no reset declared its value is unknown and the same at every step; an `x` the design
/// writes keeps its reading. On the 2026-08-24 plugin the parent answers `holds` to the
/// recoverability question and `violated` to `Un_A`.
#[test]
#[ignore = "requires slang + Yosys (use the mununu-sva docker image); run with --ignored"]
fn e2e_x1553_a_register_only_its_reset_writes_holds_its_reset_value() {
    use crate::adapter::slang::verify_auto::{VerifyAutoOptions, VerifyOutcome};
    use crate::planner::verify_auto;
    let yopts = YosysOptions {
        top: Some("locked_for_ever".to_string()),
        ..Default::default()
    };
    let sources = vec![("locked.sv".to_string(), LOCKED.to_string())];
    let run = |resets: Vec<(String, u64)>| -> Vec<(String, Option<bool>)> {
        let report = verify_auto(
            &sources,
            &yopts,
            &VerifyAutoOptions {
                resets,
                ..Default::default()
            },
        )
        .expect("verify_auto runs");
        report
            .properties
            .iter()
            .map(|p| {
                let outcome = match &p.outcome {
                    VerifyOutcome::Holds => Some(true),
                    VerifyOutcome::Violated { .. } => Some(false),
                    _ => None,
                };
                (p.label.clone().unwrap_or_default(), outcome)
            })
            .collect()
    };
    let expect = |rows: &[(&str, bool)]| -> Vec<(String, Option<bool>)> {
        rows.iter()
            .map(|(l, o)| (l.to_string(), Some(*o)))
            .collect()
    };
    assert_eq!(
        run(vec![("rst_n".to_string(), 1)]),
        expect(&[
            ("Un_A", true),
            ("Cfg_A", true),
            ("CfgInit_A", false),
            ("Same_A", true),
            ("Open_A", false),
        ]),
        "after the declared reset"
    );
    let free = run(Vec::new());
    let by = |label: &str| free.iter().find(|(l, _)| l == label).and_then(|(_, o)| *o);
    assert_eq!(
        by("Same_A"),
        Some(true),
        "one value, the same at every step"
    );
    assert_eq!(by("Un_A"), Some(false), "no reset: the value is unknown");

    use crate::adapter::sv_verify::{SvLift, sv_verify_recoverability_explained};
    use crate::verdict::PropertyVerdict;
    let lift = SvLift {
        source: LOCKED.to_string(),
        top: Some("locked_for_ever".to_string()),
        ..Default::default()
    };
    let (verdict, ..) = sv_verify_recoverability_explained(
        &lift,
        "locked == 0",
        &[],
        &[],
        &[("rst_n".to_string(), 1)],
    )
    .expect("the verb runs")
    .result;
    assert_eq!(verdict, PropertyVerdict::Violated, "nothing unlocks it");
}

/// Every shape of `reset_only_shapes.sv` lifts on the image's plugin, flattened and per module,
/// with a register for each of them.
#[test]
#[ignore = "requires slang + Yosys (use the mununu-sva docker image); run with --ignored"]
fn e2e_x1553_every_shape_has_its_register_in_the_model() {
    let yopts = YosysOptions {
        top: Some("shapes".to_string()),
        ..Default::default()
    };
    let cells: BTreeSet<String> = sv_discover_state_cells(SHAPES, &yopts)
        .expect("the flattened lift")
        .cells
        .into_iter()
        .map(|c| c.name)
        .collect();
    for name in &LOST {
        let found = cells.iter().any(|c| {
            c == name || c.starts_with(&format!("{name}[")) || c.starts_with(&format!("{name}."))
        });
        assert!(found, "{name} has no register: {cells:?}");
    }
    let modules = translate_sv_per_module(SHAPES, &AdapterOptions::default(), &yopts)
        .expect("the per-module lift");
    assert!(!modules.is_empty());
}

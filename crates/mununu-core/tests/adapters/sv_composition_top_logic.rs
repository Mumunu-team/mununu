//! mununu#1249 — the per-module composition models the top module's own logic.
//!
//! `multi_module = true` composes the instances of the top; what the top does itself — a gate
//! between two instances, a register of its own, a constant tied to an instance input — used to
//! be left out, and an instance input the top fed read as a free value. The fix lifts the top as
//! one more component, the top shell (the top with its instances everted), and composes it with
//! the instances on the nets of the top. What varies is what the top holds besides instances; the
//! table below enumerates it, and each row compares the composition's verdicts with the flattened
//! lift of the same design, two properties per signal so an atom neither model can evaluate
//! cannot pass as agreement. Every row checks `u_a__q` can rise where the design lets it: a
//! product with a dead initial state (a split variant of a combinational output no partner
//! offers at the start, mununu#1249) fails exactly that.
//!
//! Needs a yosys that reads SystemVerilog. The parts that need no tool — the classification of
//! the top's netlist and the shell's script — are pinned beside the code in `adapter/yosys/mod.rs`
//! (`x1249_…`); the compose step on hand-built components is pinned in
//! `adapter/yosys/multi_module.rs`.
//!
//! engine: none decides here. The lift is yosys-slang (`read_slang --keep-hierarchy`) to one
//! BTOR2 per instance and one for the top shell (`expose -evert`), and the BTOR2 adapter; the
//! verdicts are the verify framework's explicit evaluation of the composed model and of the
//! flattened one.

use crate::sv_per_instance_lift::{held_reset, project, refusal, verdicts};
use mununu_core::adapter::AdapterOptions;
use mununu_core::adapter::yosys::YosysOptions;
use mununu_core::adapter::yosys::multi_module::{clts_to_ctxdsl, compose_sv_multi_module};

/// A register that follows its input `d`, reset to 0.
const CHILD: &str = "module child(input logic clk, input logic rst, input logic d, output logic q);\n\
  \x20 always_ff @(posedge clk or posedge rst) begin\n\
  \x20   if (rst) q <= 1'b0;\n\
  \x20   else q <= d;\n\
  \x20 end\n\
  endmodule\n";

/// A top with the inputs every row reads, `u_a` following `go`, and `body` after it.
fn top(body: &str) -> String {
    format!(
        "{CHILD}module top(input logic clk, input logic rst, input logic go);\n\
         \x20 logic a;\n\
         \x20 child u_a(.clk(clk), .rst(rst), .d(go), .q(a));\n\
         {body}endmodule\n"
    )
}

/// `(composed name, flattened name, rises)` of one signal: the atom in the composed model, the
/// same signal in the flattened model, and whether the design lets it reach 1.
type Signal = (&'static str, &'static str, bool);

/// The rows: what the top holds besides instances, the design, and its signals.
fn rows() -> Vec<(&'static str, String, Vec<Signal>)> {
    vec![
        (
            "logic of the top on an instance input, with the instance's own output in it",
            // `b` resets to 0 and follows `a & b`: it never rises. Read as a free input, it does.
            top("  logic b;\n  child u_b(.clk(clk), .rst(rst), .d(a & b), .q(b));\n"),
            vec![("u_a__q", "a", true), ("u_b__q", "b", false)],
        ),
        (
            "logic of the top on an instance input, with an input of the design in it",
            // `b` follows `a & go`: it rises when `go` is held for two steps.
            top("  logic b;\n  child u_b(.clk(clk), .rst(rst), .d(a & go), .q(b));\n"),
            vec![("u_a__q", "a", true), ("u_b__q", "b", true)],
        ),
        (
            "a register of the top feeding an instance",
            // `o` resets to 0 and follows `o & a`: it stays 0, and so does `b`.
            top("  logic b, o;\n\
                 \x20 always_ff @(posedge clk or posedge rst) if (rst) o <= 1'b0; else o <= o & a;\n\
                 \x20 child u_b(.clk(clk), .rst(rst), .d(o), .q(b));\n"),
            vec![("u_a__q", "a", true), ("u_b__q", "b", false)],
        ),
        (
            "a property over a register of the top itself",
            top("  logic b, o;\n\
                 \x20 always_ff @(posedge clk or posedge rst) if (rst) o <= 1'b0; else o <= o & a;\n\
                 \x20 child u_b(.clk(clk), .rst(rst), .d(o), .q(b));\n"),
            vec![("u_a__q", "a", true), ("o", "o", false)],
        ),
        (
            "a constant tied to an instance input",
            top("  logic b;\n  child u_b(.clk(clk), .rst(rst), .d(1'b0), .q(b));\n"),
            vec![("u_a__q", "a", true), ("u_b__q", "b", false)],
        ),
        (
            "an instance reading another instance's output directly, nothing between",
            top("  logic c;\n  child u_c(.clk(clk), .rst(rst), .d(a), .q(c));\n"),
            vec![("u_a__q", "a", true), ("u_c__q", "c", true)],
        ),
        (
            // `u_k` has no register: its output is `a & go` on the same step, so its model is
            // split into one variant per value, and the variant the partners do not offer at a
            // step is a dead state of the product unless the composition removes it.
            "an instance reading another instance's output that is combinational",
            format!(
                "module comb(input logic d, input logic en, output logic q);\n\
                 \x20 assign q = d & en;\n\
                 endmodule\n{}",
                top("  logic k, b;\n\
                     \x20 comb u_k(.d(a), .en(go), .q(k));\n\
                     \x20 child u_b(.clk(clk), .rst(rst), .d(k), .q(b));\n")
            ),
            vec![("u_a__q", "a", true), ("u_b__q", "b", true)],
        ),
        (
            "a deeper hierarchy below an input the top's logic feeds",
            format!(
                "module mid(input logic clk, input logic rst, input logic d, output logic q);\n\
                 \x20 child u_l(.clk(clk), .rst(rst), .d(d), .q(q));\n\
                 endmodule\n{}",
                top("  logic b;\n  mid u_m(.clk(clk), .rst(rst), .d(a & b), .q(b));\n")
            ),
            vec![("u_a__q", "a", true), ("u_m__q", "b", false)],
        ),
    ]
}

/// Every row: the composition of the per-instance models and the top shell gives the verdicts
/// of the flattened lift of the same design, and they are the design's. The composition's notes
/// name the instance inputs the top's own logic drives.
#[test]
fn x1249_the_composition_models_the_top_module_on_every_row() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    for (what, design, signals) in rows() {
        let expected: Vec<(bool, bool)> = signals
            .iter()
            .map(|(_, _, rises)| (*rises, !*rises))
            .collect();

        let dir = tempfile::tempdir().expect("a directory");
        std::fs::write(dir.path().join("top.sv"), &design).expect("the design is written");
        let flattened_names: Vec<&str> = signals.iter().map(|(_, flat, _)| *flat).collect();
        let flattened = verdicts(
            &project(
                "adapter = \"sv-yosys\"\nfiles = [\"top.sv\"]\n\n[sources.options]\ntop = \"top\"\nresets = [\"rst=high\"]",
                &flattened_names,
            ),
            dir.path(),
            signals.len(),
        );

        let yopts = YosysOptions {
            top: Some("top".to_string()),
            per_module_btor: true,
            ..Default::default()
        };
        let composition = compose_sv_multi_module(&design, &held_reset(), &yopts)
            .unwrap_or_else(|err| panic!("{what}: the composition failed: {err}\n{design}"));
        let ctxdsl = clts_to_ctxdsl(&composition.composed, "Circuit", "system")
            .unwrap_or_else(|err| panic!("{what}: the composed model is not emitted: {err}"));
        std::fs::write(dir.path().join("composed.ctxdsl"), ctxdsl).expect("the model is written");
        let composed_names: Vec<&str> = signals.iter().map(|(inst, _, _)| *inst).collect();
        let composed = verdicts(
            &project(
                "adapter = \"ctxdsl\"\nfiles = [\"composed.ctxdsl\"]",
                &composed_names,
            ),
            dir.path(),
            signals.len(),
        );

        assert_eq!(
            flattened, expected,
            "{what}: the flattened lift, (can rise, never rises) per signal of\n{design}"
        );
        assert_eq!(
            composed,
            flattened,
            "{what}: the composition against the flattened lift of\n{design}\ncomposed model:\n{}",
            std::fs::read_to_string(dir.path().join("composed.ctxdsl")).unwrap_or_default()
        );

        // The report says what the top's logic drives: every row but the direct read has the
        // shell driving `u_b.d` or `u_m.d`; the direct-read row has no logic of its own.
        let top_note = composition
            .notes
            .iter()
            .find(|n| n.starts_with("multi-module: the top module"))
            .unwrap_or_else(|| {
                panic!("{what}: no note on the top module: {:?}", composition.notes)
            });
        if what.starts_with("an instance reading another instance") {
            assert!(
                !composition.top_shell,
                "{what}: no shell is needed: {top_note}"
            );
            assert!(
                top_note.contains("only instances and the wires"),
                "{what}: {top_note}"
            );
        } else {
            assert!(
                composition.top_shell,
                "{what}: the shell is composed: {top_note}"
            );
            assert!(top_note.contains("it drives u_"), "{what}: {top_note}");
        }
        // The top's own cells are not instances left out of the model: no row says so.
        assert!(
            !composition
                .notes
                .iter()
                .any(|n| n.contains("has no model and is left out")),
            "{what}: {:?}",
            composition.notes
        );
        // Every row has `u_a` reading the design's input `go` directly, and the note says so.
        let direct = composition
            .notes
            .iter()
            .find(|n| n.starts_with("multi-module: instance inputs read directly"))
            .unwrap_or_else(|| {
                panic!(
                    "{what}: no note on the direct reads: {:?}",
                    composition.notes
                )
            });
        assert!(direct.contains("u_a.d (go)"), "{what}: {direct}");
    }
}

/// mununu#1249 — a port wider than one bit between components is refused, by its name, with the
/// flattened lift as the fix: the split carries a combinational signal as zero / non-zero, so the
/// driver labels of a 2-bit port would carry one bit of it. Both kinds: an instance input the
/// top's logic feeds (the shell drives it), and an instance's combinational output read by
/// another instance. A 2-bit REGISTER output between instances is numeric and composes
/// (`x1248_the_composition_agrees_with_the_flattened_lift_on_every_row`, the width row).
#[test]
fn x1249_a_port_wider_than_one_bit_between_components_is_refused() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    const WIDE: &str = "module wide(input logic clk, input logic rst, input logic [1:0] d, output logic q);\n\
      \x20 always_ff @(posedge clk or posedge rst) if (rst) q <= 1'b0; else q <= d[1];\n\
      endmodule\n";
    let fed_by_the_top = format!(
        "{WIDE}{}",
        top("  logic [1:0] cnt;\n  logic b;\n\
             \x20 always_ff @(posedge clk or posedge rst) if (rst) cnt <= 2'd0; else cnt <= cnt + 2'd1;\n\
             \x20 wide u_w(.clk(clk), .rst(rst), .d(cnt), .q(b));\n")
    );
    let combinational_between_instances = format!(
        "module pair(input logic d, input logic en, output logic [1:0] q);\n\
         \x20 assign q = {{d, en}};\n\
         endmodule\n{WIDE}{}",
        top("  logic [1:0] k;\n  logic b;\n\
             \x20 pair u_p(.d(a), .en(go), .q(k));\n\
             \x20 wide u_w(.clk(clk), .rst(rst), .d(k), .q(b));\n")
    );
    let yopts = YosysOptions {
        top: Some("top".to_string()),
        per_module_btor: true,
        ..Default::default()
    };
    for (what, design, port) in [
        ("fed by the top", fed_by_the_top, "u_w__d"),
        (
            "combinational between instances",
            combinational_between_instances,
            "q",
        ),
    ] {
        let err = compose_sv_multi_module(&design, &AdapterOptions::default(), &yopts)
            .err()
            .unwrap_or_else(|| panic!("{what}: a 2-bit port composed:\n{design}"));
        assert!(
            err.message.contains(&format!("`{port}` is 2 bits wide"))
                && err.message.contains("multi_module = false"),
            "{what}: {}",
            err.message
        );
    }
}

/// mununu#1398 on the real lift, as mununu#1400 left it. The registers of these designs sit
/// behind an asynchronous reset, and yosys writes each as an unnamed cell under a mux of the
/// reset, with the register's name on the mux. With the reset not declared, the name is on no
/// cell of the flattened model.
///
/// * A 2-bit name (`cnt`) is refused, naming the atom: the model has no value for it. This is
///   the refusal of mununu#1398, where `cnt == 1` was false at every state before it.
/// * A 1-bit name (`a`) was refused the same way until mununu#1400; a 1-bit net a property
///   reads now has its value in every state, and the verdicts are the design's: `a` follows
///   `go`, so it can rise. On the parent of mununu#1398 `never_rises` HELD for it.
#[test]
fn x1398_a_property_over_a_name_no_cell_carries_is_refused_on_the_flattened_lift() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    const SOURCE: &str =
        "adapter = \"sv-yosys\"\nfiles = [\"top.sv\"]\n\n[sources.options]\ntop = \"top\"";
    let design = top("  logic [1:0] cnt;\n\
         \x20 always_ff @(posedge clk or posedge rst) if (rst) cnt <= 2'd0; else cnt <= cnt + 2'd1;\n\
         \x20 logic b;\n  child u_b(.clk(clk), .rst(rst), .d(a & b), .q(b));\n");
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::write(dir.path().join("top.sv"), &design).expect("the design is written");
    let why = refusal(&project(SOURCE, &["cnt"]), dir.path());
    assert!(
        why.contains("`cnt == 1`") && why.contains("`cnt`"),
        "the refusal names the atom and the variable: {why}"
    );
    assert_eq!(
        verdicts(&project(SOURCE, &["a"]), dir.path(), 1),
        vec![(true, false)],
        "(can rise, never rises) of the 1-bit `a`, reset not declared"
    );
}

/// The reproducer of mununu#1249, as the issue wrote it: the top ties an instance input to a
/// constant through its own logic, and the composition said the instance's output can rise.
/// Fails on the parent: `b_never_rises` VIOLATED, `b_can_rise` SATISFIED.
#[test]
fn x1249_a_constant_the_top_ties_to_an_instance_input_is_in_the_composed_model() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    let design = top("  logic b;\n  child u_b(.clk(clk), .rst(rst), .d(a & 1'b0), .q(b));\n");
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::write(dir.path().join("top.sv"), &design).expect("the design is written");
    let composed = verdicts(
        &project(
            "adapter = \"sv-yosys\"\nfiles = [\"top.sv\"]\n\n[sources.options]\nmulti_module = true\ntop = \"top\"\nresets = [\"rst=high\"]",
            &["u_b__q"],
        ),
        dir.path(),
        1,
    );
    assert_eq!(
        composed,
        vec![(false, true)],
        "(can rise, never rises) of `u_b__q` under `multi_module = true`"
    );
}

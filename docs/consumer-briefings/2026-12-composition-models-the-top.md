# Consumer briefing: `multi_module = true` runs again, and the composed model holds the top module's own logic (2026-12)

> Source of truth: [`compose_sv_multi_module`](../../crates/mununu-core/src/adapter/yosys/multi_module.rs#L335) and [`lift_top_shell`](../../crates/mununu-core/src/adapter/yosys/mod.rs#L3505) — surface: CLI+API — `mununu verify`, `mununu verify --print-alphabet`, `POST /api/v1/verify`

**Audience:** anyone whose `verify.toml` (or the `config` of a `POST /api/v1/verify` request) has an `sv-yosys` source with `[sources.options] multi_module = true`, and anyone who matched the text of its refusal.

## TL;DR

- **Only a project that sets `multi_module = true` on an `sv-yosys` source is affected.** The option is off by default; without it nothing changes.
- **The option is no longer refused.** From mununu#1273 (2026-11) a project that set it got a validation error before anything was read ([briefing](2026-11-multi-module-refused.md)). Both defects behind the refusal are fixed — mununu#1248 ([briefing](2026-11-per-instance-lift.md)) and, with this change, mununu#1249 — so the project runs and prints verdicts again. A lane that matched the refusal's text sees a report instead.
- **The composed model now holds the top module's own logic (mununu#1249).** The composition composes the instances of the top; what the top did itself — a gate between two instances, a register of its own, a constant tied to an instance input — was not in the model, and an instance input the top fed read as a free value. The top is now lifted as one more component, the *top shell*: the top with its instances everted (yosys `expose -evert`), which leaves exactly the top's own logic between the ports of the top and the ports of its instances. An instance input the top's logic feeds meets the shell on a net named after the port (`u_b__d`); an instance input read from a port of the top or from another instance is wired as before.
- **Verdicts change where the top has logic of its own.** On the issue's design (a constant tied to an instance input through an `&`), `b_never_rises` was VIOLATED and `b_can_rise` SATISFIED; both are now what the flattened lift of the same design says, SATISFIED and VIOLATED. Treat the verdicts of `multi_module = true` runs from before the refusal as unconfirmed where the top held anything besides instances and wires; the new report says which case applies (next item).
- **Two notes on the source in the report, under the source's `warnings`.** One says what the model holds of the top: `multi-module: the top module's own logic is in the model as a component of its own; it drives u_b.d, u_c.d` (or `… it feeds no instance input`, or `multi-module: the top module holds only instances and the wires between them; the model is their composition`). The other names the instance inputs read directly: `multi-module: instance inputs read directly — from the design's inputs: u_a.d (go); from another instance: u_d.d (a)`. An instance left without a model gets a third note naming it and saying the model has more behaviour than the design.
- **A property may name a register of the top** (`o == 1`): the shell's signals keep the top's names, as the flattened lift names them. An instance's signals are `<instance>__<signal>` as before.
- **Three refusals are new, each a limit of the technique with `multi_module = false` as the fix.** (1) A top whose own logic feeds more than 8 instance inputs is refused before yosys runs, with the inputs named: each driven input is a surfaced output of the shell, and each one doubles its states; before, those inputs were free, with a warning about the cap. (2) A port wider than one bit between components whose driving side is combinational (`.d(cnt)` with a 2-bit `cnt` of the top; an instance's `assign q = {d, en}` read by another instance) is refused by the port's name: the model carries such a signal as zero / non-zero, so its value could not synchronise; a register output of any width composes. (3) When the composed model had a state with no step to remove and a component is not input-enabled — its model holds a `constraint` (an assumption), or the source's sidecar narrows an input's domain in `inputs[]` — the composition is refused naming what narrows it. The lift's read ignores assertions, so only the sidecar case can occur today.
- **A component's own warnings are in the report**, under the source's `warnings` as `multi-module: \`<component>\`: <warning>` (an `x` read as free, an out-of-range over-approximation). Before, they were dropped. One more note counts the states of the composed model with no step that were removed (values a combinational port between components cannot take at that step).
- **Two limits, not handled and not refused.** A signal of the top named like an everted port (`u_a__q` for an instance `u_a` with a port `q`) is taken for the instance's and its valuation dropped from the model. A top whose instance outputs, everted, exceed the model reader's input cap gets the reader's refusal, whose sidecar remedy names the everted names rather than the design's.
- **Cost: one more yosys run per `verify`** (the shell), capped at 60 s like each instance's.
- **No JSON shape change.** The notes are strings in the existing `sources[].warnings` array.

## What it looks like

The issue's design: the top ties `u_b`'s input to a constant through its own logic.

```systemverilog
module child(input logic clk, input logic rst, input logic d, output logic q);
  always_ff @(posedge clk or posedge rst) begin
    if (rst) q <= 1'b0;
    else q <= d;
  end
endmodule

module top(input logic clk, input logic rst, input logic go);
  logic a, b;
  child u_a(.clk(clk), .rst(rst), .d(go), .q(a));
  child u_b(.clk(clk), .rst(rst), .d(a & 1'b0), .q(b));
endmodule
```

| property | before (the composition, until mununu#1273 refused it) | now (`multi_module = true`) | `multi_module = false` (flattened) |
|---|---|---|---|
| `b_never_rises` = `nu X. ((!(u_b__q == 1)) && ([] X))` | VIOLATED | SATISFIED | SATISFIED (`b`) |
| `b_can_rise` = `mu X. ((u_b__q == 1) \|\| (<> X))` | SATISFIED | VIOLATED | VIOLATED (`b`) |

The "before" column is the issue's measurement (2026-11-23, `mununu-sva`, the composition before the refusal); the "now" column is `x1249_a_constant_the_top_ties_to_an_instance_input_is_in_the_composed_model`, run in the image on this change (2026-12-10, `mununu-sva`, yosys 0.68+120).

## What the top can hold, and what the model does with it

| in the top | before | now |
|---|---|---|
| an instance input read from a port of the top | the instance reads the port | the same |
| an instance input read from another instance's output, nothing between | the two instances meet on the net | the same |
| logic of the top on an instance input | the input is free | the shell drives it |
| a register of the top feeding an instance | not in the model; the input is free | the register is a state of the shell; the shell drives the input |
| a constant tied to an instance input | the input is free | the shell drives the constant |
| a property over a register of the top | binds to nothing | binds to the shell's signal, under the top's name |
| a top of instances and wires only | composed | the same, and the note says no shell was needed |
| more than 8 instance inputs fed by the top's logic | the excess are free, with a warning | refused before yosys runs, naming them |
| an instance of a module with no body | left out, nothing said | refused by the module's name before any instance is lifted (mununu#1215, unchanged by this change) |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | A lane whose project sets `multi_module = true` on an `sv-yosys` source runs again and prints verdicts where it got the refusal; its verdicts may differ from the ones before the refusal where the top held logic of its own. A lane that matched the refusal's text no longer sees it. | Run the lane again; read the two `multi-module:` notes on the source; drop any match on the refusal's text. If no lane sets the option: none. |
| **monono** | Same. | Same. |
| **mununu-ui** | The typed client of `POST /api/v1/verify` gets a report (200) for such a project where it got a 400. No shape change: the notes are in `sources[].warnings`. | None in the client. |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes, if any project sets `multi_module = true`. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image and set the option: bump the pin. | They consume the binary. |

## Provenance

- **Change:** pending merge — see branch `fix/composition-top-shell-1249`. Issue: [mununu#1249](https://github.com/Mumunu-team/mununu/issues/1249). Class: [`composition-top-logic`](../defect-classes.md#composition-top-logic). Policy: [`docs/policies/cross-repo-impact.md`](../policies/cross-repo-impact.md).
- **Found by:** the issue, measured in the `mununu-sva` image on a small design (2026-11-23), while a fix for the clock scan of the per-module lift was being designed.
- **engine:** none in the defect or the fix, which are in what the composition is given: yosys-slang `read_slang --keep-hierarchy`, then for the top `hierarchy -top <top>`, `proc`, `expose -evert -sep __ <top>`, `write_btor`, and the BTOR2 adapter with the driven everted ports surfaced as per-state valuations (the existing Mealy split; cap 8). The composition is the synchronous product of the explicit KMTSes; the verdicts in the tests are the verify framework's explicit evaluation of two models of one design, the composition and the flattened lift.
- **Tests:** `x1249_the_composition_models_the_top_module_on_every_row` (the table above, each row's verdicts against the flattened lift's and the design's, and the two notes) and the reproducer `x1249_a_constant_the_top_ties_to_an_instance_input_is_in_the_composed_model`, both in the image, in `tests/adapters/sv_composition_top_logic.rs`; `x1249_the_example_project_composes_per_module_and_its_consumer_reacts` and `x1249_the_flattened_lift_of_the_example_gives_its_verdicts` (`tests/adapters/sv_yosys_multi_module_verify.rs`, the example project). On every host the seams `x1249_the_top_netlist_says_what_feeds_each_instance_input`, `x1249_the_shell_script_everts_the_instances_of_the_top`, `x1249_a_top_that_feeds_more_inputs_than_the_cap_is_refused_before_yosys_runs` (`adapter/yosys/mod.rs`), `x1249_the_top_shell_keeps_the_top_s_names_and_drives_the_everted_ports`, `x1249_a_shell_driven_input_meets_the_instance_on_the_everted_net` (`adapter/yosys/multi_module.rs`), and `x1249_the_per_module_composition_validates_and_runs_where_the_file_asks_for_it` (`verify/config.rs`).
- **API schemas:** no shape change.

## Not covered here

- **The clock scan of the per-module lift (mununu#1191).** Fixed on its own branch; until it merges, a multi-clock module composed per module is lifted onto one clock with nothing said.
- **A hierarchical reference across a kept module boundary** (`seen <= u_c.busy` in the top) stops the discovery read with slang's own text; open as mununu#1311.
- **A net wider than one bit that the top assembles from pieces** (`.d({go, a})`) is driven by the shell like any other input the top's logic feeds; no test pins a multi-bit case yet.

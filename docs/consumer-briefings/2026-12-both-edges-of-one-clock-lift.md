# Consumer briefing: a design on both edges of one clock is lifted, one step per clock period (2026-12)

> Source of truth: [`compose_clock_cycle`](../../crates/mununu-core/src/adapter/btor2/both_edges.rs) · [`both_edges_lift`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API — every `sv` verb and route that lifts the flattened design

**Audience:** anyone who runs an `sv` verb, or its HTTP route, on RTL with storage cells on both edges of one clock (`posedge clk` and `negedge clk`, or `posedge clk_n` with `clk_n = ~clk`).

## TL;DR

- **A refusal becomes a verdict.** A design whose only clock domains are the two edges of one input clock was refused (`the design clocks storage cells on both edges of …`). It is now lifted exactly, with **one model step per clock period**: the rising edge, then the falling edge. Its verdicts are about the design.
- **How to tell.** The report carries an informational note, `clock-both-edges` (`notes` of `sv verify-auto`, `lift_notes` of the other verbs): `items` are the clock, the number of cells on the rising edge, the number on the falling edge, then each `name$fall` input.
- **Where the model is read.** A state is the design at the instant before a rising edge, where `@(posedge clk)` samples. `$past`, `|=>`, bounds and trace cycles count clock periods. The clock starts low and rises first.
- **New input names in a trace.** An input a falling-edge cell reads has a second, free copy, `name$fall`: its value when the clock falls. It appears among a step's inputs. The replay bench (`--emit-testbench`) raises the clock, drives those values, lowers the clock and compares.
- **A property clocked on the falling edge is not checked** on such a design: it is listed with the assertions that were not checked (`unsupported`), with the reason. The follow-up is #1378.
- **Still refused**, in new words (`… — a mununu limitation (nothing to change in the design; no flag of this verb changes it; mununu#1256)`): another clock domain beside the two edges; a memory with a write port or a clocked read port, or a latch, in such a design; the module-by-module lift (`sv emit-btor2-per-module`, `verify project` with `multi_module = true`). A consumer that matched the old sentence (`a limit of the technique`, `Verify the cells of each edge as a design of their own`) no longer finds it.
- **`--merge-clock-domains` is unchanged**: the lockstep model, with the `clock-domains-merged` caveat that neither verdict transfers. The caveat's detail now says to leave the flag out for this shape.
- **Unchanged:** every single-edge design, byte for byte (the second tool run happens only for this shape); `sv cdc-lint`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a both-edges design that was refused now returns verdicts and a `clock-both-edges` note; a falling-edge property comes back in `unsupported`; refusal text for the remaining cases changed | drop any workaround that split the design by edge or passed `--merge-clock-domains` for this shape; read `unsupported` |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. No tool version changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1256.
- **Class:** `clock-net-driver` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1256_the_cycle_model_is_two_edge_steps_composed`, `x1256_the_both_edges_decision_covers_every_shape`, `x1256_a_property_off_the_rising_edge_is_withheld_on_a_lift_with_one_step_per_period`, `x1256_a_both_edges_bench_raises_then_drives_the_fall_inputs_then_lowers`, and in the image `e2e_x1256_a_design_on_both_edges_of_one_clock_is_verified`, `e2e_x1324_every_sv_route_reads_an_inverted_copy_as_the_other_edge_of_its_clock`.
- **RTL check:** the VIOLATED of `r == q` on `r <= q ^ e` (falling edge) was replayed under Verilator 5.055 in `mununu-sva` on 2026-12-23: the bench matches the trace (0 of 4 checks disagree) and Verilator reports the assertion failed. The HOLDS verdicts are the model's.
- **Image-sweep:** 144 passed, 0 failed, 0 CRASHED — head f2f24583

## Not covered here

- A property clocked on the falling edge, on this shape or on a single-edge design (where the clocking event is not read at all): #1378.
- How often the shape occurs in the corpora was not measured.
- The wall-class matrix was not run: this is a lift for a shape that was refused, not a lever on a wall class, and single-edge models are unchanged.

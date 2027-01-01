# Consumer briefing: an asynchronous reset is no longer lost on a design clocked on both edges (2027-01)

> Source of truth: [`EDGE_ENABLE_MAP`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API — every `sv` verb and route that lifts the flattened design

**Audience:** anyone with a verdict on a design clocked on both edges of one clock (the report has the `clock-both-edges` note) whose registers have an asynchronous reset or load.

## TL;DR

- **Some verdicts on these designs were wrong, in both directions, and change.** A reset seen only at the edge where a register holds was ignored: a falling-edge register missed a reset seen at the rising edge, a rising-edge register one seen at the falling edge. The model then kept the value from before the reset. A property could be reported `HOLDS` and be violated by the design, or the reverse.
- **Run these again** if the report has the `clock-both-edges` note, a register has an asynchronous reset or load, and that control was not declared with `--reset` or pinned inactive.
- **Unchanged:** designs on one edge of one clock; both-edges designs whose resets are synchronous, declared or pinned inactive; the shape of every report.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts on the designs above can change | run them again |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. No tool version changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1530. The defect came with the both-edges lift (#1256, 2026-12-23).
- **Class:** `async-control-at-the-holding-edge` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1256_the_second_run_enables_every_flop_before_async2sync`, and in the image `e2e_x1530_an_asynchronous_control_acts_at_the_edge_where_the_register_holds`.
- **Measured:** six designs (a reset, a reset with an enable, a load; each on both edges), two properties each. The previous binary had 11 of the 12 verdicts wrong; this one has none wrong. The expected verdicts were checked in simulation (iverilog, 200,000 random half periods per design).
- **Image-sweep:** 158 passed, 0 failed, 0 CRASHED, on d33f9e2c9633c186f99f6f70c545d9a3aa7e1e42. The commits after it change documentation only.

## Not covered here

- A reset pulse that starts and ends between two clock edges is not in the model, on this shape or on a single-edge design.
- How many designs in the corpora have this shape was not measured.

# Consumer briefing: the fault sweep and the Verilator replay no longer take an `x` cell for a signal of the design (2026-12)

> Source of truth: [`split_free_cells`](../../crates/mununu-core/src/adapter/btor2/fault.rs), [`apply_fault_posture`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`trace_replay_x_values`](../../crates/mununu-core/src/adapter/verilator/mod.rs) — surface: CLI+API — `mununu sv verify-auto --fault-model sec-cm` and `POST /api/v1/sv/verify-auto` with a fault model

**Audience:** anyone who runs `sv verify-auto --fault-model sec-cm` on a design with `x` constants or cut points, or who builds a Verilator replay from a counterexample's `inputs`.

## TL;DR

- **A `sec-cm` run that was refused runs again.** Since `x` constants became free cells named `mununu_x_<n>` (#1216), the security-countermeasure selection could pick one as a fault site, and the run ended with `--fault mununu_x_<n>: the register has no \`next\``. The selection now leaves free cells (a cut point, an `x` constant) out of the sites. `diagnostics.fault_model` says how many it left out and names them. No verdict of a run that did complete changes.
- **`--fault <name>` on a free cell is still refused**, with the same message: the user asked for a register and named something else.
- **A replay testbench does not drive `mununu_x_<n>`.** A counterexample's `inputs` can carry values for `x` cells: the values its run needs. The design has no such signal, so a testbench that drove them did not compile. A trace of the predicate-cube engines spells such a value `mununu_x_<n>$next`. `build_trace_replay_tb_cpp` skips both spellings and lists them in a comment; `trace_replay_x_values` returns the names. A replay that disagrees with the model on a trace that assumed such values has not refuted the trace: the model's verdict is for some value of the `x`, and the simulator picks its own.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `sec-cm` run on an IP with `x` constants completes; `diagnostics.fault_model` can end with "… free cell(s) in the rows' cones are not sites …" | if you build your own replay from `counterexample.inputs`, do not drive names of the form `mununu_x_<n>` or `mununu_x_<n>$next` |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1304, #1305. Both found by the image sweep on `main` at `6be8a7b8` (2026-12-09), which had not been run on #1216 before it merged.
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1304_a_free_cell_in_a_flags_cone_is_left_out_of_the_fault_sites`, the `with_x` case of `the_sec_cm_posture_selects_the_compared_cells_and_the_vacuity_check_reads_both_models`, `x1305_a_replay_does_not_drive_the_x_constants_of_the_trace`. The two image tests that failed (`e2e_opentitan_ip_edn_sec_cm_posture`, `e2e_p3_verilator_replays_ag_ef_trap_counterexample`) were not rerun on the machine that wrote the fix; it has no image.

## Not covered here

- An `x` the source does not have (a dead branch of a mux tree) is still counted as an `x` constant: #1303.
- Free start values and `x` cells widen a property's cone, and three recorded verdicts are now withheld past the bit cap: #1303.
- No product verb runs the Verilator replay; the builder is a library function the image tests and the counterexample procedure use.

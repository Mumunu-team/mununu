# Consumer briefing: check-fsm, verify-recoverability and cdc-lint name the registers that start at any value (2026-12)

> Source of truth: [`free_start_note`](../../crates/mununu-core/src/adapter/lift_decisions.rs), [`fsm_scan::start_value_notes`](../../crates/mununu-core/src/adapter/fsm_scan.rs) and [`recoverability::start_value_notes`](../../crates/mununu-core/src/adapter/recoverability.rs) — surface: CLI+API — `mununu sv check-fsm`, `btor2 check-fsm`, `sv verify-recoverability`, `btor2 verify-recoverability`, `sv cdc-lint` and their `/api/v1` routes

**Audience:** anyone who reads the reports of these verbs, or who fails a pipeline on an unexpected `lift_notes` entry.

## TL;DR

- **No verdict changes.** A register the design neither initialises nor resets starts at any value on these verbs (since #1280), and a result over it is a fact about the design as written. Until now the report did not say which registers those were.
- **A new note.** `lift_notes` gains `free-start-values` (level `scope-caveat`): the count, the names in `items` (the first 32), the reset that was held inactive, and what the verb's result means over such a register. The `btor2` verbs, whose `lift_notes` was always empty, can now carry this one note.
- **`sv cdc-lint`** adds one line to `notes` when a multi-bit bus row ran the gray-step check and the model has such registers.
- **`verify-recoverability` without a `--pin` on the reset** leaves the reset free and writes no reset value in, so every register without an initializer is listed.
- **The remedy** is in the RTL: reset the register or give it a declaration initializer.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `lift_notes` of the four verbs can carry `free-start-values`; `cdc-lint` `notes` can carry one more line | none, unless a gate fails on any non-empty `lift_notes`: then allow this kind or fix the RTL |
| **monono** | the same | the same |
| **mununu-ui** | none: these verbs have no panel | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1285.
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1285_every_reader_says_what_a_free_start_value_means`, `x1285_the_fsm_scans_name_the_registers_that_start_at_any_value`, `x1285_recoverability_names_the_registers_that_start_at_any_value`, `x1285_a_gray_step_row_names_the_registers_that_start_at_any_value`.

## Not covered here

- The explicit BTOR2 lift (the sidecar-driven model) started a register with no `init` at 0 when this was written; fixed since (#1297).
- `sv verify-liveness` reads the lifted model with the reset as a free input and has no start-value note.
- `sv cdc-lint` was not run on a design for this change; its line is held by a unit test.

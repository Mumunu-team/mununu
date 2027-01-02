# Consumer briefing: a run ends at its budget when a solver leaves a process behind (2027-01)

> Source of truth: [`run_with_timeout_cancellable`](../../crates/mununu-core/src/adapter/mod.rs) — surface: CLI+API — every verb that starts an external solver or tool

**Audience:** anyone who runs mununu with a time limit: `--timeout-ms`, a per-property budget, or the server's request timeout.

## TL;DR

- **A run no longer waits for a process that a solver started and left running when it ended.** Before, such a process held the run past any limit, and kept using the CPU.
- **New message, rare:** `the tool ended, but a process it started kept its output open, so its answer could not be read to the end`. That solver gives no verdict; the others still count.
- **Unchanged:** every verdict, the JSON shape, the exit codes, the flags.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a run that hung past its limit now ends | none |
| **monono** | the same | none |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1559.
- **Class:** `abandoned-request-work` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1559_a_process_the_child_left_behind_does_not_hold_the_wait`, `x1559_an_output_that_never_closes_is_an_error_at_the_limit`.

## Not covered here

- A single BDD operation does not check the budget while it runs (#996).

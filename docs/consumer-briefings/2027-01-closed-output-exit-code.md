# Consumer briefing: a closed pipe ends the run with exit 141, not with a panic (2027-01)

> Source of truth: [`CLOSED_OUTPUT_EXIT`](../../crates/mununu-core/src/closed_output.rs) — surface: CLI-only — an HTTP response has no exit code; `mununu` and `mununu-extract`

**Audience:** anyone who pipes the output of `mununu` or `mununu-extract` into another program, or reads their exit codes.

## TL;DR

- **New exit code `141`:** the program reading the output closed it before the report was complete (`mununu … | head`). There is no message. Before, the run printed a Rust panic message and exited 101.
- **It is never a pass.** A run whose property holds also exits 141 when its report was cut. Under `set -o pipefail` such a step fails, as it did with 101.
- **An output that cannot be written for another reason** (a full disk) is one line on stderr and exit 1. It was a panic and 101.
- **Unchanged:** every other exit code, every verdict, and the JSON.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | 101 no longer stands for a closed pipe | if a script treats 101 as "the reader left", read 141; 101 is now always a mununu defect to report |
| **monono** | the same | the same |
| **mununu-ui** | nothing: it uses the HTTP API | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1527.
- **Class:** `output-that-cannot-be-written` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1527_a_closed_output_ends_the_run_quietly_and_never_as_a_pass`, `x1527_a_panic_is_read_as_a_failed_write_only_when_it_is_one`, `x1527_every_shipped_main_runs_under_the_closed_output_wrapper`.

## Not covered here

- `mununu server`: a request whose log line cannot be written still ends alone, and the server goes on.

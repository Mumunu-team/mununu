# Consumer briefing: an isolated engine evaluation reads its own model (2026-12)

> Source of truth: [`exact_symbolic_with_exe`](../../crates/mununu-core/src/adapter/engine_isolate.rs) — surface: CLI+API — `mununu sv verify-auto` and `POST /api/v1/sv/verify-auto` with `MUNUNU_ISOLATE_ENGINES` set

**Audience:** anyone who runs `mununu server` (or any one process that evaluates two requests at once) with `MUNUNU_ISOLATE_ENGINES` set.

## TL;DR

- **A wrong verdict is fixed (#1221).** With engine isolation on, the first-pass exact engine runs in a child process and is handed the model through a file. The file had one name per process, so two evaluations at once shared it: the second write replaced the first model before the first child read it, and the first evaluation was given a verdict computed on the other's model. Reproduced with stand-in children: the first evaluation's `holds` came back `violated`.
- **Now** the file is named per call.
- **Who is affected:** only a process that runs two isolated evaluations at the same time. The CLI runs one at a time and was not affected. Without `MUNUNU_ISOLATE_ENGINES` nothing changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none unless it runs a server with isolation on and concurrent requests; then verdicts recorded that way are suspect | re-run those |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1221 (found by reading while fixing #1196; reproduced by this fix's test).
- **Test:** `x1221_two_isolated_evaluations_at_once_each_read_their_own_model` (`adapter/engine_isolate.rs`).

## Not covered here

- A model file left in the temporary directory when the process is killed between the write and the removal is not cleaned up; it costs disk only.

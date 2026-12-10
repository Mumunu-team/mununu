# Consumer briefing: two requests replaying the same row no longer share a Verilator directory (2026-12)

> Source of truth: [`replay_scratch_name`](../../crates/mununu-core/src/api/handlers.rs) and [`per_call_tag`](../../crates/mununu-core/src/adapter/mod.rs) — surface: API — `POST /api/v1/sv/verify-auto` with `replay: true`

**Audience:** anyone who sends `POST /api/v1/sv/verify-auto` with `emit_testbench` and `replay: true` to one server from more than one client, or more than one request at a time.

## TL;DR

- **What was wrong.** The server built each replay in a directory named by its process id, the row's index and the property's name. Two requests at once with a property of the same name at the same row (two clients on the same design is enough) built in one directory. One could compile the other's sources, or have its files removed under its build by the other's clean-up. The row's `replay` then reported a result that was not its own design's, or a build failure, and nothing said the directory was shared.
- **What it is now.** One directory per replay. The `replay` of a row is the result of that request's sources and counterexample.
- **Not reproduced.** The defect was found by reading the code. No wrong `replay` was observed; the test added pins the name, not a race.
- **No shape change.** The response is the same; the directory was never part of it. The CLI was not exposed (one request per process).
- The lift cache's staging directory takes the same per-call name; no result depended on it.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `replay` verdict read from a server that had concurrent requests on the same design before this build could have been another request's | rerun such replays if a decision rests on them |
| **monono** | the same | the same |
| **mununu-ui** | the runner's "replay" option sends `replay: true`; two browsers on one server replaying the same design were exposed | none in the client; the server build is the fix |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary that serves the API. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1302.
- **Class:** `scratch-name-per-call` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1302_two_replays_of_the_same_row_and_name_get_two_directories`, `x1302_every_name_built_from_the_process_id_has_a_per_call_count`.

## Not covered here

- With `MUNUNU_KEEP_VERILATOR_TMP` set, the kept directories now have a different name for every replay; nothing removes them.
- A replay that takes a slot of the server for the length of a Verilator build is unchanged.

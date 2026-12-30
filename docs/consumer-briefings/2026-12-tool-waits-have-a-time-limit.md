# Consumer briefing: the build and simulation tools are waited on with a time limit (2026-12)

> Source of truth: [`run_tool`](../../crates/mununu-core/src/adapter/mod.rs) and [`ReplayResultView`](../../crates/mununu-core/src/trace.rs) — surface: CLI + API (`sv verify-auto --emit-testbench DIR --replay` / `replay` on `POST /api/v1/sv/verify-auto`; `codesign extract-c`; `extract validate`; the reset simulation)

**Audience:** anyone who runs a replay, the C extraction, the extraction-spec validation or the reset simulation, or reads `trace.replay.result.outcome`.

## TL;DR

- **Five tools that were waited on for as long as they ran now have a limit: 15 minutes each**, set by `MUNUNU_TOOL_TIMEOUT_MS` (milliseconds; `0` waits without limit, as before). They are the Verilator build (`verilator`, then `make`), the reset-simulation binary, `make` for a replay testbench (the build and the run), `clang` emitting LLVM IR, and `git rev-parse`.
- **`trace.replay.result.outcome` has a new value, `"timed-out"`.** A replay whose build or run was stopped at the limit says so, with the limit and the variable in `reason`. It is not `"unavailable"`: the bench may be fine, and nothing is known about the trace. The CLI prints `replay: timed out — <reason>`.
- A Verilator build or a reset simulation stopped at the limit fails with a message that starts `adapter/verilator: <what> did not finish within 900 s and was stopped (the tool time limit; set MUNUNU_TOOL_TIMEOUT_MS …)`. `codesign extract-c` fails with the same sentence for `clang`. A stopped `git rev-parse` leaves `commit_match` null (as when git is missing) and logs a warning.
- Nothing changes for a tool that finishes within 15 minutes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `outcome` may be `"timed-out"`; a build of a very large design that took more than 15 minutes is now stopped | handle the value (do not read it as a failed replay); set `MUNUNU_TOOL_TIMEOUT_MS` where a build is known to be long |
| **monono** | the same; `codesign extract-c` on a translation unit clang needs more than 15 minutes for is stopped | the same |
| **mununu-ui** | none: the replay object is shown as it comes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary; the waits are in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1223. The default is the lift's (`MUNUNU_LIFT_TIMEOUT_MS`, 15 minutes). The largest replay build and run measured is about 20 s (a small design, Verilator 5.055 in `mununu-sva`, 2026-12-30); no build of a full IP has been measured.

No verdict changes, so no image sweep is owed. The two end-to-end tests that run the Verilator build and the replay simulation through the new helper (`e2e_x1207_registers_under_generate_scopes_are_replayed_on_the_rtl`, `e2e_x1341_x1347_the_replay_starts_the_rtl_where_the_trace_starts`) pass in `mununu-sva` on this change.

## Not covered here

- The table of live children an interrupt ends holds 256 entries; a child started past that is not ended by an interrupt (it is still ended by the limit and by a cancelled run).
- The limit is per tool call: a replay with waveforms makes two (`make`, then `make trace`).

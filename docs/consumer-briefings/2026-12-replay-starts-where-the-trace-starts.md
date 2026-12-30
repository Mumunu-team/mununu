# Consumer briefing: the Verilator replay drives every held reset and writes the start values the design leaves open (2026-12)

> Source of truth: [`counterexample_testbench`](../../crates/mununu-core/src/adapter/verilator/replay.rs) and [`held_resets`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI + API (`sv verify-auto --emit-testbench DIR [--replay]`; `emit_testbench` / `replay` on `POST /api/v1/sv/verify-auto`)

**Audience:** anyone who replays a `sv verify-auto` counterexample on the RTL.

## TL;DR

- **Every reset the run held is driven.** With two or more declared resets (`--reset a=low --reset b=high`, API `resets`), the generated bench asserted and released one of them (the first in the report's `gated_resets`) and never wrote the others. An active-low reset left unwritten sits at 0 in the simulator, so the registers behind it stayed in reset for the whole replay, and the replay said `MISMATCH` with no reason. The bench now asserts all of them for the reset cycle and releases all of them.
- **A register the design does not initialise starts at the trace's value.** The model starts such a register at any value (the `free-start-values` note), and a counterexample may start it at a value of its choosing. The bench now writes that value into the register before the first comparison and prints `start values written from the trace: N register(s) the design does not initialise`. Before, it compared the simulator's power-up value and said `MISMATCH`.
- **A `MISMATCH` from one of these two causes on an older build was the bench's, not the engine's.** Replay such a counterexample again.
- Registers the design does initialise (a reset, a declaration initialiser) are still only compared, so a start value the lift read wrongly is still a `MISMATCH`.

## What you will see

| run | before | now |
|---|---|---|
| two declared resets (`rst_n=low`, `clr=high`), each the reset of one counter | `tb.cpp` writes `dut->clr` and never `dut->rst_n`; `cycle 1: a = 0x0, trace says 0x1`, `cycle 2: a = 0x0, trace says 0x2`, `MISMATCH (2)` | `MATCH`; `tb.cpp` has `dut->rst_n = 0;` and `dut->clr = 1;` before the reset tick |
| no reset declared, a register with no initialiser | `cycle 0: c = 0x0, trace says 0x3`, `MISMATCH (1)` | `start values written from the trace: 1 register(s) the design does not initialise`, then `MATCH` |
| a free-start register wider than 64 bits, or with a name the bench cannot spell | compared or skipped with no word on its start value | listed in `skipped` (the `// not compared:` header, `trace.replay.testbench.skipped`): *starts at any value in the model, and the bench cannot write the trace's start value (…)* |
| one declared reset, every register reset | `MATCH` | `MATCH`, the same bench |

`trace.replay.result.log` carries the new line. No field is added or removed.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a replay that said `mismatch` at cycle 0 on a design with several resets or uninitialised registers can now say `match`; `log` may hold one more line | re-run stored replays of such designs; do not parse `log` by line position |
| **monono** | the same | the same |
| **mununu-ui** | none: the replay rows show `outcome` and `log` as they come | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the bench generator is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1341, #1347.
- **Class:** `replay-start-state` in [`docs/defect-classes.md`](../defect-classes.md), added here.
- **Engine:** none decides here. The replay is the cross-check of a counterexample any member produced (exact-symbolic ROBDD, the owned IC3 / BMC path search, a subprocess member's witness): an independent simulator, Verilator, on the RTL sources; role: cross-check.
- **Tests:** `x1341_the_bench_drives_every_reset_the_run_held`, `x1347_a_register_that_starts_free_is_written_from_the_trace`, `e2e_x1341_x1347_the_replay_starts_the_rtl_where_the_trace_starts`.
- **Measured:** the two designs of `e2e_x1341_x1347_the_replay_starts_the_rtl_where_the_trace_starts` in `mununu-sva` (Verilator 5.055), 2026-12-29. On `main` 8e375c1e the test fails and the replays print the *before* column of the table above; on this change it passes (`MATCH` on both).
- **Image-sweep:** 152 passed, 0 failed, 0 CRASHED — head 4853ac94 (`make e2e` in `mununu-sva`, on `main` 8e375c1e).

## Not covered here

- A register behind an asynchronous reset the run did not declare has no value in the trace (mununu#1369); a register inside a generate loop is not compared (mununu#1207).
- A design's assertion that did not fire while the registers match still reads as a plain match (mununu#1255).
- A memory's words that start free are not written.

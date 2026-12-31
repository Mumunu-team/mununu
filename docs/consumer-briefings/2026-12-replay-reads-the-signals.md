# Consumer briefing: the replay reads the signals a property reads, and the recoverability witness lists them (2026-12)

> Source of truth: [`counterexample_testbench_with_signals`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI + API (`sv verify-auto --emit-testbench / --replay`, `emit_testbench` / `replay` on `POST /api/v1/sv/verify-auto`; `sv verify-recoverability`, `btor2 verify-recoverability` and their routes)

**Audience:** anyone who reads a replay result, the generated bench, or the witness of a recoverability verb.

## TL;DR

- **No verdict of a property changes. A replay result may.**
- The bench now drives the **failing cycle's inputs** before the edge at which Verilator samples the design's assertions. An assertion that reads an input at that cycle used to be sampled with the inputs of the step before: `replay assertion: did not fire` on a genuine counterexample. Such rows now say it fired.
- The bench **compares the signals** the property reads (`trace.steps[].signals`) at every step, so `checks` grows and a disagreement on one is a `mismatch` like a register's.
- When the property reads a register that sits behind an asynchronous reset the run did not declare, the bench **writes its start value** from the trace, so the simulator starts where the trace starts.
- `replay.gtkw` has a group "signals the property reads".
- The witness of `sv verify-recoverability` / `btor2 verify-recoverability` carries `signals` on its steps, as `sv verify-auto` rows do. Optional fields; no schema change.
- With one step per clock period (a property clocked on both edges) the signals are not compared; `skipped` says so.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a replay that said the assertion did not fire may now say it fired; `checks` counts signal comparisons; recoverability witnesses may carry `signals` | re-run a replay you recorded as "did not fire" on a property that reads an input |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1460 and mununu#1475. Measured in `mununu-sva` on 2026-12-31 (Verilator 5.055):

- `assign y = q + d; assert property (@(posedge clk) q == 4'd2 |-> y != 4'd9)`: the bench generated before this change drove `d = 0` before the last edge where the trace has `d = 7` (read from the generated file); it now drives 7, compares `y` at the three steps, and the replay says `Assertion failed … a_y`.
- `b` behind `negedge clr_n` with only `rst_n` declared, `assert property (@(posedge clk) b != 4'd5)`: before, `match`, `replay assertion: did not fire`; now the bench writes `b = 5`, `match — 0 of 2 checks disagree`, `Assertion failed … a_not_five`.
- `sv verify-recoverability --target "b == 5"` on that design: the witness step lists `signals: b`.

Image sweep (`make e2e` in `mununu-sva`) on the code head 84fb83c1: 157 passed, 0 failed, 0 CRASHED.

## Not covered here

- `verify-liveness` returns a verdict and no path, so there is nothing to list signals on.
- A register with no name of its own that the property does not read is still not written at the start.

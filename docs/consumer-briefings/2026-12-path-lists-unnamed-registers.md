# Consumer briefing: a counterexample lists a register the design gives no name (2026-12)

> Source of truth: [`path_cell_name`](../../crates/mununu-core/src/adapter/btor2/parser.rs) — surface: CLI + API (every verb that returns a safety counterexample: `sv verify-auto`, `btor2 verify --witness`, and their routes)

**Audience:** anyone who reads, renders or replays the `trace` of a violated row.

## TL;DR

- **A safety path may list more cells; no verdict changes.** A register the design gives no name of its own (for one, the cell behind an asynchronous reset the run did not declare) is listed in each step's `state` under the model's name, `state_<node id>`; a free value with no name is listed in `inputs` as `input_<node id>`. The exact engine's lasso and trap paths already listed them; the finite paths did not.
- With the start value in the path, a signal that reads such a register has a value at every step, so the `signal_gaps` that named cycle 0 are gone for it.
- The reason text of a remaining gap is shorter (it no longer speaks of a register with no name).
- The Boolector path now carries the inputs of its failing cycle, as the other producers do (`inputs` has one entry per state).
- The Verilator bench leaves a cell under the model's name out of its comparison, port list and wave file, and lists it under `skipped` with the reason.
- No JSON shape changes, no flag changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `trace.steps[].state` may hold entries named `state_<n>`, and `inputs` entries named `input_<n>`; they are not design signals | do not look them up in the RTL; show them as the model's cells |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1459. Measured in `mununu-sva` on 2026-12-31 on the design of mununu#1346 (`b` cleared by `clr_n`, which the run does not declare; `--reset rst_n=low`): on `assert property (@(posedge clk) b != 4'd5)` the path is `[0] armed=0, state_11=5`, `in: clr_n=1`, `signals: b=5`; before, the step had no entry for the register and `b` had a gap there. The bench for that row builds and runs under Verilator (1 check, `state_11` skipped with its reason).

Image sweep (`make e2e` in `mununu-sva`) on the code head eb082cfc: 156 passed, 0 failed, 0 CRASHED. No verdict changes; the sweep was run because every safety path does.

## Not covered here

- The bench does not write the start value of such a register to the simulator, so on that row Verilator's own assertion does not fire and the replay says it cannot tell why (mununu#1475).
- `sv verify-liveness`, `sv verify-recoverability` and their `btor2` forms still do not list the signals a property reads (mununu#1460).

# Consumer briefing: a long counterexample is written as runs (2026-12)

> Source of truth: [`Trace::wire`](../../crates/mununu-core/src/trace.rs) — surface: CLI + API (every `--json` report and API response that carries a `trace`)

**Audience:** anyone who reads `trace.steps` or `trace.slice`.

## TL;DR

- **Every `trace` has a new field, `length`:** the number of steps of the path.
- **A path of at most 1,000 steps is written exactly as before** (plus `length`).
- **A path of more than 1,000 steps has `encoding: "runs"`, an empty `steps`, and `runs`.** `runs` has one entry per cell (`register`, `role`: `"state"` / `"inputs"` / `"monitor"`, `bits`), each with its values over the whole path as runs `{from, through, value, hex}`; a run with `stride` is a counter (`value + k × stride` modulo 2^`bits` at step `from + k`). Nothing is left out: the steps can be rebuilt.
- **Under `encoding: "runs"`, a `slice` entry may carry `through`:** the same lines decided every cycle from `cycle` to `through`.
- A consumer that reads `steps` without looking at `encoding` sees an empty list on a long path. **Check `encoding`, or `length` against `steps`.**

## Why

The counterexample of `examples/verify/v13_video_timing_raster_twin` is 419,201 steps (one video frame). Its report was 806 MB: each step repeated every register as `{register, value, hex, bits}` and each slice entry repeated the same source lines. The maintainers decided the path ships whole, run-length encoded (mununu#1258).

## Reading the runs

```text
for each cell in trace.runs:
    for each run in cell.runs:
        for step in run.from ..= run.through:
            value(step) = run.stride is absent ? run.hex
                        : (run.value + (step - run.from) * run.stride) mod 2^cell.bits
```

A step that no run of a cell covers does not show that cell (an input the trace gives on some steps only). A cell wider than 64 bits has `value: null` and held runs only.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `length` on every trace; a trace of more than 1,000 steps arrives as `runs` | read `encoding`; rebuild steps from `runs` where the steps are needed |
| **monono** | the same | the same |
| **mununu-ui** | `length` on every trace; the CTXDSL traces it shows carry state names or labels and are always written as steps | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary; the report writer is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1258. The eight schemas under `docs/api-schemas/` that carry a trace are regenerated (additive: `length`, `encoding`, `runs`, `CellRuns`, `ValueRun`, `through` on a slice entry). Measured on that design in `mununu-sva` (2026-12-30, debug build of this change, `--reset rst_n=low`, `MUNUNU_RESCUE_SLICE_MS=900000` so that the path search runs long enough to find the path): the report is 3,313,960 bytes where it was 806,456,915. The 419,201-step trace is 920,524 bytes of compact JSON: 110,880 for the five cells' runs (525 runs for each counter, one per video line) and 809,164 for the slice (1,573 entries). The rest of the report is mostly the other violated row's 800-step path, written as steps (727,056 bytes). With the shipped limits the long path is not found at all on this design today (the row is `violated` with a `witness-unavailable` note), and with `--pin rst_n=1`, the issue's command, the registers start free and the paths are 2 steps.

No verdict changes, so no image sweep is owed.

## Not covered here

- The text report prints every step of a long path.
- A long path with a fault, a label or a state name on a step ships its steps.
- The `verify` project report and the `btor2 cegar` witness have path shapes of their own and are not changed.
- The time the run spends finding the path (mununu#1257).

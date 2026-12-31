# Consumer briefing: a counterexample shows the signals the property reads (2026-12)

> Source of truth: [`TraceNames::attach_signals`](../../crates/mununu-core/src/trace.rs) — surface: CLI + API (`sv verify-auto` and `POST /api/v1/sv/verify-auto`; the `Trace` type every verb's schema shares)

**Audience:** anyone who reads or renders the `trace` of a violated `sv verify-auto` row.

## TL;DR

- **Two new optional fields on a trace; no verdict changes.** A step may carry **`signals`**, and a trace may carry **`signal_gaps`**. Both are absent when empty, so a document without them reads as before.
- `signals` lists the named signals the row's property reads that are neither a register nor an input of the model but a function of them — an output of combinational logic, or a register behind an asynchronous reset the run did not declare — each with its value at that step, in the shape of a `state` cell (`register`, `value`, `hex`, `bits`).
- `signal_gaps` lists `{signal, from, through, reason}`: the steps at which such a signal has no value because the step's listed values do not fix it (it reads an unnamed register that starts at any value).
- On a path written as runs (`encoding: "runs"`), a signal is a cell with `role: "signals"`.
- The CLI prints a `signals:` line under a step and a `signal … has no value at […]` line under the path.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `trace.steps[].signals` and `trace.signal_gaps` may appear on `sv verify-auto` rows; `runs[].role` may be `"signals"` | render them if you render traces; a strict schema validator needs the updated schema |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface; a CTXDSL trace never has them) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1369, the maintainer's rule of 2026-12-30 on that issue. Measured in `mununu-sva` on 2026-12-30 on the design of mununu#1346 (`b` cleared by `clr_n`, which the run does not declare; `--reset rst_n=low`): the path of `(armed && $past(clr_n) && !clr_n) |-> b == 3` had no entry for `b`; it now shows `b=0` at the failing step and a gap at cycle 0, on the exact, the symbolic and the explicit engine. On `assign y = q + d`, a three-step path and a 17-step lasso show `y = q + d` at every step.

Image sweep (`make e2e` in `mununu-sva`) on the code head dcf97c70: 156 passed, 0 failed, 0 CRASHED. No verdict changes; the sweep was run because the shape of the report does.

## Not covered here

- The start value of an unnamed register that starts at any value is not in the path, so a signal that reads it has a gap until the path fixes it (mununu#1459).
- `sv verify-liveness`, `sv verify-recoverability` and their `btor2` forms do not list signals; the Verilator replay does not compare them (mununu#1460).
- The JSON schemas of the other verbs change only because they share the `Trace` type; their traces do not carry the fields.

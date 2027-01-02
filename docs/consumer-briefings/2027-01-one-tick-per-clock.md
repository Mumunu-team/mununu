# Consumer briefing: `sv verify-auto` verifies a design on several independent clocks (2027-01)

> Source of truth: [`per_clock_lift`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API — `sv verify-auto`, `POST /api/v1/sv/verify-auto`

**Audience:** anyone who runs `sv verify-auto` on a design with more than one clock, or reads its JSON.

## TL;DR

- **A design on several independent input clocks is no longer refused by `sv verify-auto`.** Each clock ticks on its own, so a `holds` is for every frequency ratio and phase. No flag is needed.
- **A `violated` is a run of clocks with no declared relation.** If your clocks are related, check that the ticks in the counterexample can happen.
- **No verdict given today changes:** the new case replaces a refusal. `--merge-clock-domains` still gives the lockstep model.
- **A `holds` that checks nothing is `unknown` under `--strict` here too**, as on one clock: an antecedent that never holds at the property's samples, a `disable iff` that is always true, a run held in reset, a register stopped by a `--pin`.
- **Run `sv cdc-lint` too.** The model has no metastability.

## What is new in the report

| field | when | meaning |
|---|---|---|
| note `clocks-tick-independently` | the design was lifted this way | lists the clocks |
| `diagnostics.independent_clocks` | the same | the clock names; absent otherwise |
| `ticks` in each entry of `trace.steps` | the same | the clocks that tick at that step; absent otherwise |

The replay testbench drives every clock and raises the ones that tick.

## What is not covered

Each of these is reported with its reason: a memory with a write port, a latch, a derived clock, and both edges of one clock beside another are refused. Liveness is not checked. An `assume property` is not applied. The other `sv` verbs refuse such a design as before.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a two-clock block that exited with the clock refusal can now return verdicts, and exit as a run with verdicts does | drop `--merge-clock-domains` where it was there only to get past the refusal, and read the verdicts again: the lockstep `holds` did not transfer |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. No tool version changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Closes:** #1487. Design note: [`docs/design/one-tick-per-clock.md`](../design/one-tick-per-clock.md), with the checks made in its §9.
- **Measured:** a depth-8 asynchronous FIFO controller (Gray pointers, no storage), six properties: six decided, all as an explicit-state search made outside mununu says, and both counterexamples reproduced under Verilator.
- **Image-sweep:** 161 passed, 0 failed, 0 CRASHED, on `6347b15e`; only this line changed after it.

## Not covered here

- No design from a public corpus was run in this mode.

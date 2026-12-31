# Consumer briefing: a response property is no longer undecided because of a register it cannot observe (2026-12)

> Source of truth: [`emit_l2s_monitor`](../../crates/mununu-core/src/adapter/btor2/l2s_monitor.rs) — surface: CLI + API (`btor2 verify-liveness` in its response forms, `btor2 verify-justice`, `sv verify-liveness`, the response rescue of `sv verify-auto`, and their routes)

**Audience:** anyone who reads the verdict of a response or justice property (`AG(request -> AF grant)`, with or without fairness).

## TL;DR

- **A verdict can change from `unknown` to `holds` or to `violated`.** Never between `holds` and `violated`.
- The liveness-to-safety monitor used to ask every register of the design to return to an earlier value before it accepted a loop. A register the property cannot observe — a free-running datapath beside the handshake — had to repeat too, which put the proof, and on a violated property the counterexample, out of reach. The monitor now compares the registers the request, the grant and the fairness atoms depend on (through the design's logic and its `constraint`s).
- Nothing to change in a request or a command. Rows that were decided keep their verdict; rows that waited a minute for the proof fallback may now answer in a second.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | some `unknown` response / justice rows become `holds` or `violated`; `decided_by` names an l2s member where it named the k-liveness fallback | re-run rows you recorded as `unknown`; a `violated` that appears is a real counterexample loop |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1210. Measured in `mununu-sva`, 2026-12-30, debug build of `main` eb5d2ffb plus this change, on the timed-handshake family of `response_fallback_marginal_reach` (`crates/mununu-core/tests/wall_class_matrix.rs`; generated BTOR2, not lifted RTL), with a 32-bit mid-square register beside the handshake:

| row | oracle | before (2026-11-22) | now |
|---|---|---|---|
| `hs_midsq32_n10` | holds | l2s undecided at 61 s; holds by the fallback at 62 s | holds by l2s, 1 s |
| `hs_stall_midsq32_n10` | violated | `unknown` at 124 s | violated, 0 s |
| `hs_stall_fair_midsq32_n10` | holds | l2s undecided at 61 s; holds by the fallback at 61 s | holds by l2s, 1 s |
| `hs_gated_midsq32_n10` (the request reads the register) | holds | holds by the fallback, 63 s | unchanged, 61 s |
| `hs_midsq32_n200` | holds | undecided | undecided |

No row contradicts its oracle.

Image sweep (`make e2e` in `mununu-sva`) on the code head f3160213: 155 passed, 0 failed, 0 CRASHED. The full wall-class matrix on the same head: 4 tests passed in 2,920 s, no lever contradicts an oracle.

## Not covered here

- A register the request or the grant reads, however indirectly, is still compared; a row whose datapath is in the cone still waits for the proof fallback (mununu#1211).
- The monitor's model still contains the whole design; only what the loop test compares changed.

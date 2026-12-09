# Consumer briefing: a long counterexample ships as found, not re-derived (2026-12)

> Source of truth: [`shortest_path_for`](../../crates/mununu-core/src/adapter/btor2/witness.rs) — surface: CLI+API — `mununu sv verify-auto`, `POST /api/v1/sv/verify-auto`, and the fault adversary's attack path

**Audience:** anyone who reads the counterexample of a `violated` safety row of `sv verify-auto`, its slice or its `--localize` result, or times such a run.

## TL;DR

- **A run that stalled after its verdict no longer does (#1288).** Since the #1057 fix (after v0.5.11, in no release), a counterexample its finder had not established as the shortest was searched again, one bounded query per depth up to the path's own length, with no other bound. On a counter behind an enable input that took 12 s at 64 steps, 166 s at 128, and an hour at 131,072 — after the verdict was already decided.
- **Now the second search runs only up to the depth the bounded search is given**: 60 cycles plus the property monitor's depth for `sv verify-auto`, `--witness-max-k` for the fault adversary. A path at or below it is still re-derived, and the shortest one ships, as before.
- **A deeper path ships as its finder returned it.** It is a real path to the violation, replayed on the simulator like every other; it is not established as the shortest. The slice and `--localize` read that path.
- **No verdict changes.**

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `violated` row with a counterexample longer than 60 cycles returns in the time the verdict takes; its path may be longer than the shortest one | none; a recorded path length above 60 may differ from one recorded between 2026-11-18 and this change |
| **monono** | the same | none |
| **mununu-ui** | none: the trace shape is unchanged | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1288 (found while measuring a release candidate against v0.5.11 on course material).
- **Class:** `trace-minimality-across-members` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1288_a_path_deeper_than_the_bounded_search_ships_as_carried` (`adapter/reach_rescue.rs`) and `a_path_not_established_shortest_is_rederived_bounded_by_its_depth` (`adapter/btor2/witness.rs`).

## Not covered here

- The `sv verify-auto` report does not say whether the path it prints is the shortest; `btor2 verify --witness` does (`trace_shortest`).
- Why each refuted depth costs so much on a counter behind a free input is not addressed; the bounded search itself is unchanged.

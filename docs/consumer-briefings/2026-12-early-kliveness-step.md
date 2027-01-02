# Consumer briefing: verify-liveness tries a short proof before l2s (2026-12)

> Source of truth: [`kliveness_before_l2s`](../../crates/mununu-core/src/adapter/liveness_rescue.rs) — surface: CLI + API (`btor2 verify-liveness` with `--request/--grant`, `--response`, `--fairness`; `sv verify-liveness`; `POST /api/v1/btor2/verify-liveness`, `POST /api/v1/sv/verify-liveness`)

**Audience:** anyone who reads `decided_by` or the time of a response-liveness row.

## TL;DR

- **No verdict changes. Which engine a `holds` names does, and one class answers much sooner.**
- On a response property (`AG(request -> AF grant)`, with or without fairness), the verb now tries the first three bounds of its k-liveness proof (`k = 1, 3, 15`) before l2s, under a limit of 3 s. A bound proved there is the verdict.
- A design whose request reads a wide datapath register used to answer `holds` only after l2s spent its 60 s member budgets; it now answers in about 2 s.
- A `holds` that l2s used to report (`"decided_by": ["ric3"]`) now usually reads `"decided_by": ["kliveness", "k=15", "ric3"]`.
- A `violated` still comes from l2s, with the same lasso, under a second later.
- The 3 s is not a setting. No flag, field or JSON shape changes.
- The justice form (`--justice`) and `sv verify-auto` are not affected.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `decided_by` of a holding response row may start with `kliveness`, then the bound, then the member | do not match `decided_by` against a fixed member list; a recorded value may need updating |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1211; the order is the maintainer's decision of 2026-12-31 on the measurement below. Measured that day in `mununu-sva` (debug build) on the timed-handshake rows of `crates/mununu-core/tests/wall_class_matrix.rs`:

| row | before | now |
|---|---|---|
| the request gated by a multiplier's register (holds) | `holds` after 61 s | `holds` at `k=15` in 2 s |
| five other holding rows | `holds` in 1 to 2 s, by rIC3 on l2s | `holds` at `k=15` in 1 s |
| two violated rows | `violated` in under 1 s | `violated` in 1 s |
| the 200-step row | undecided at 121 s | the same |

Image-sweep: 157 passed, 0 failed, 0 CRASHED — head fdcafdc2

## Not covered here

- On a host with neither rIC3 nor Pono the early step proves little (native k-induction alone left `k = 3` undecided on the smallest test design); it then costs up to its 3 s limit and l2s decides as before.
- `sv verify-auto`'s response rescue does not use the k-liveness proof at all; that is unchanged.

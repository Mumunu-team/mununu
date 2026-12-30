# Consumer briefing: the reach portfolio's lists have one order, and interpolation's verdict stops its peers (2026-12)

> Source of truth: [`in_engine_order`](../../crates/mununu-core/src/adapter/reach_portfolio.rs) — surface: CLI + API (`btor2 verify`, with and without `--owned-only`, and every verb that reports a reach outcome)

**Audience:** anyone who diffs two reports of one design, or times `btor2 verify`.

## TL;DR

- **`--owned-only`: `refused`, `abstained` and `undecided` are in the fixed engine order** (`exact`, `native`, `interp`, `sat-bmc`, `ic3`, then any other member by name), as the full portfolio's already were. They were in the order the member threads finished, so two runs of one design could list the same members in a different order. The members and their texts are unchanged.
- **Full portfolio: when the interpolation member is the first to decide, the other members are stopped**, as they are for every other member's verdict. Before, the call waited for the slowest remaining member or its budget. The verdict is the same; the wall is shorter, and a member that was stopped is in no list where it used to appear with its own stop.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the order of three JSON arrays under `--owned-only`; fewer entries in `abstained` / `undecided` on a run interpolation decides first | none, unless a stored report is compared whole |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1167 (the order) and mununu#1166 (the stop), both found by reading the two drivers. The shorter wall of #1166 is inferred from the code and pinned by a scripted test; it was not timed on a design.

No verdict changes, so no image sweep was owed; the portfolio unit tests ran on the host.

## Not covered here

- `reachable_by` / `unreachable_by` under `--owned-only` stay in arrival order.

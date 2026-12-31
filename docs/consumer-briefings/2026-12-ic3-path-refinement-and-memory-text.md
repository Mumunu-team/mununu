# Consumer briefing: the abstract IC3 engine refines over the path only, and a memory it does not take is a limitation, not a defect (2026-12)

> Source of truth: [`verify_safety_ic3`](../../crates/mununu-core/src/adapter/btor2/abs_safety.rs) — surface: CLI (`btor2 verify --engine ic3`) — and [`EncodeError`](../../crates/mununu-core/src/adapter/sidecar/predicate_image/btor2_encode.rs) — surface: CLI+API

**Audience:** anyone who runs `btor2 verify --engine ic3`, or who reads the reason a bit-vector-only query gives on a design with a memory.

## TL;DR

- **A design with a memory** in a query that takes bit-vectors only reads "BTOR2 NID n: a memory (array sort) in a query that takes bit-vectors only — not supported by mununu yet (a mununu limitation; nothing to change in the design)". It said "a mununu defect … please report it", which asked for a report nobody needed. The interpolation member, the refinement queries, the predicate image and the abstract IC3 engine share the text.
- **`btor2 verify --engine ic3`** asks one query fewer when it meets a spurious abstract counterexample: the query about a single step is gone, and only the whole path is interpolated. No default verb runs this engine.
- **An `unknown` of that engine can change its reason**: a step that ended as "the refinement stalled … (the grammar ceiling)" can now name the interpolation query that stopped at its limit.
- **No verdict changed** on the 60 designs and windows measured (below).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the text about a memory | none, unless you match on "array sort encoded under the bit-vector-only theory" |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1227.
- **Class:** `member-stop-reason` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1227_a_design_with_a_memory_is_a_limitation_that_names_the_other_engines`, `x1227_a_memory_in_a_bit_vector_query_is_a_limitation_not_a_defect`; the manual census `abstract_ic3_abstentions_1227` prints what the engine decides on the wall-class set.
- **Measured:** the 60 rows of the wall-class set in the `mununu-sva` image, each with and without the single-step query. Both ways the engine answers `violated` on 28, `holds` on 4 and `unknown` on 28, row for row the same, and no definite answer contradicts the portfolio. One reason differs (`wide_trap`, window 4). Total time 694 s with the query, 689 s without.

## Not covered here

- **The engine is still experimental** and decides less than the portfolio; nothing routes to it.
- **Reading memories in the bit-vector-only queries** is not added.

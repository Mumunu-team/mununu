# Consumer briefing: a start value wider than 128 bits is no longer read as 0 by the cube paths (2026-12)

> Source of truth: [`init_valuation`](../../crates/mununu-core/src/adapter/btor2/concrete_oracle.rs) — surface: CLI+API — the predicate-cube paths behind `mununu sv verify-recoverability`, `mununu btor2 verify-recoverability`, `mununu btor2 verify --engine cube` and their HTTP routes

**Audience:** anyone who reads a verdict of the predicate-cube paths on a design with a register wider than 128 bits whose start value is not 0.

## TL;DR

- **A possible wrong verdict is closed (#1292).** The cube paths evaluate their predicates at the design's start state from a table of start values held in 128 bits. A binary or hex start value that did not fit was read as **0**, and an all-ones one as 2^128 − 1. A predicate such as `q == 0` over that register then read true at the start where it is false. Found by reading the code; no design that shows it was run.
- **Now** a start value is carried only when it fits in full. A register whose value does not fit is treated as having a start value the path cannot evaluate: a `holds` needs the property at both truth values of a predicate over it, and a `violated` read only there is `unknown`.
- **Not affected:** a register of any width that starts at 0 or at any value below 2^128, and the exact engine, which never used this table.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a cube-path verdict over a register wider than 128 bits with a start value at or above 2^128 can change, in either direction, or become `unknown` | re-run any such recorded verdict |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1292 (found by reading while fixing #1277 and #1284).
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1292_an_init_value_is_carried_in_full_or_listed_as_not_carried` (`adapter/btor2/concrete_oracle.rs`); the wide-register row of `a_start_cube_bit_is_free_only_over_names_btor2_leaves_free` (`adapter/recoverability.rs`).

## Not covered here

- The cube paths do not evaluate a predicate over a start value wider than 128 bits; they treat it as not known. A row that could be definite is `unknown` there.

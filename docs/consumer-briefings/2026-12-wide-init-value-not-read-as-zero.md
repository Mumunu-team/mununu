# Consumer briefing: a start value too wide for the cube paths' tables is no longer read as 0 (2026-12)

> Source of truth: [`init_values_full`](../../crates/mununu-core/src/adapter/btor2/concrete_oracle.rs) — surface: CLI+API — the predicate-cube paths behind `mununu sv verify-recoverability`, `mununu btor2 verify-recoverability`, `mununu btor2 verify --engine cube`, `mununu btor2 cegar`, the cube engines of `mununu sv verify-auto` (`--engine explicit` / `symbolic`), and their HTTP routes

**Audience:** anyone who reads a verdict of the predicate-cube paths on a design with a register wider than 128 bits whose start value is not 0.

## TL;DR

- **A possible wrong verdict is closed (#1292).** The cube paths evaluate their predicates at the design's start state from tables of start values of a fixed width: 128 bits in the recoverability and safety cube paths, 64 bits in the cube lift and in `sv verify-auto`'s cube path. A binary or hex start value that did not fit was read as **0**, and an all-ones one as the table's largest value; in the 64-bit tables the register was in places left free at the start. A predicate such as `q == 0` over that register could then read true at the start where it is false, or a verdict be read at a start state the design does not have. Found by reading the code; no design that shows it was run.
- **Now** every table reads the literal once, at the register's width, and keeps it only when it fits.
  - The cube lift and `sv verify-auto`'s cube path compare and assert a wider value in full, so their start cubes are the ones the design's start state inhabits.
  - The recoverability and safety cube paths treat a register whose value does not fit 128 bits as having a start value they cannot evaluate: a `holds` needs the property at both truth values of a predicate over it, and a `violated` read only there is `unknown`.
- **Not affected:** a register of any width that starts at 0 or at any value below 2^64, and the exact engine, which never used these tables.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a cube-path verdict over a register wider than 64 bits with a start value at or above 2^64 can change, in either direction, or become `unknown` | re-run any such recorded verdict |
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
- **Tests:** `x1292_an_init_value_is_carried_in_full_or_listed_as_not_carried` (`adapter/btor2/concrete_oracle.rs`); `x1292_initial_cubes_follow_a_start_value_the_64_bit_pins_cannot_carry` (`adapter/btor2/kmts_lift.rs`); `x1292_a_start_value_past_64_bits_is_not_carried_by_the_cube_path` (`adapter/slang/verify_auto.rs`); the wide-register row of `a_start_cube_bit_is_free_only_over_names_btor2_leaves_free` (`adapter/recoverability.rs`).

## Not covered here

- The recoverability and safety cube paths do not evaluate a predicate over a start value wider than 128 bits; they treat it as not known. A row that could be definite is `unknown` there.
- A start value that is not a constant (an `init` that names another register) is not asserted by the cube lift; a `violated` read beside one is withheld.

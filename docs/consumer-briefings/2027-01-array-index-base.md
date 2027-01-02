# Consumer briefing: a table that does not start at index 0 is read at its own indices (2027-01)

> Source of truth: [`place_initial_words`](../../crates/mununu-core/src/adapter/btor2/memory_range.rs) — surface: CLI+API — every `sv` verb and route

**Audience:** anyone with a verdict on a design that loads an unpacked array in an `initial` block, where the array's range does not start at 0 (`logic [4:0] days [1:12]`).

## TL;DR

- **Some verdicts on these designs were wrong, in both directions, and change.** The initial contents sat at the wrong index: for a table that starts at 1, reading index 1 gave the word of index 2. A property could be reported `HOLDS` and be violated by the design, or the reverse. `--strict` did not help.
- **Run these again** if an assertion or an assumption depends on such a table.
- **Unchanged:** arrays that start at 0, `localparam` tables, arrays that only a clocked block writes.
- **New optional field:** `diagnostics.memory_range.initial_words_unread` in the `sv verify-auto` JSON lists arrays whose initial contents could not be read. No design we know of produces it, and it is left out when empty.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts on the designs above can change | run them again |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. No tool version changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1554.
- **Class:** `array-index-base` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1554_the_initial_words_of_an_array_are_where_the_design_reads_them`, and in the image `e2e_x1554_a_table_that_does_not_start_at_zero_is_read_at_its_own_indices`.
- **Measured:** 33 designs (eleven ranges, three ways to load the table), two assertions per word: the right value holds and its negation is violated, on every word.
- **Image-sweep:** 164 passed, 0 failed, 0 CRASHED, on 207e41d3

## Not covered here

- How many designs in the corpora have such a table was not measured.
- An array whose first index is negative still has no check on accesses past its end. The `memory-past-the-end` note says so, as before.

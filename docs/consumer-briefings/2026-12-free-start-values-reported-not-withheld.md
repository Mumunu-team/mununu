# Consumer briefing: a register the design does not initialise starts at any value, and the report says so (2026-12)

> Source of truth: [`note_free_start_values`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`inject_reset_init`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) — surface: CLI+API — `mununu sv verify-auto` and `POST /api/v1/sv/verify-auto`

> Superseded in part (2026-12-30): the level of `free-start-values` on `sv verify-auto` is `scope-caveat`, as on the other verbs. See [the run-verdict briefing](2026-12-run-verdict-object-and-strict.md).

**Audience:** anyone who gates on `sv verify-auto` verdicts, or who branches on `bottom_reason.kind`.

## TL;DR

- **The rule.** A register starts at a value only when the design gives it one: a declaration initializer or an `initial` block, or the value the reset leaves in it. Every other register starts at any value. mununu no longer makes one up, and no longer hides a verdict that depends on one.
- **A wrong `holds` is fixed (#1283).** On a design with **no reset**, every register without an initializer was started at 0 and the report did not say so. An assertion that holds only from 0 came back `holds`. Such a register is now free, so that row is `violated`, with a trace that starts the register at another value.
- **A `violated` is no longer withheld.** On a design **with** a reset, a universal `violated` whose cone read a register the reset does not set was returned as `unknown` with `bottom_reason.kind = "unestablished-initial-state"`. It is now returned as `violated`. **That kind is no longer produced.**
- **Two new notes** say what was free. `free-start-values` (level `info`, one per run) lists the registers that start at any value and says whether a reset was pinned. `violated-from-free-start` (level `scope-caveat`, one per row, `property` set) lists the free registers a `violated` row reads. Both carry the names in `items`.
- **Reset values are read by one rule.** A register gets its post-reset value when, with the reset asserted, its next-value is fixed by the reset and constants alone. This is now the same for a design that reads a memory; before, such a design had its reset values read only from a literal on the reset multiplexer, so a computed reset value left the register free.
- **The remedy** when the hardware cannot start at the value in the trace: reset the register in the RTL, or give it a declaration initializer. No flag sets a start value.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | rows that were `unknown` / `unestablished-initial-state` become `violated`; on a design with no reset, a `holds` that needed the 0 becomes `violated`; two new note kinds | re-run recorded verdicts; remove any branch on `unestablished-initial-state`; read `violated-from-free-start` to tell these rows from the others |
| **monono** | the same on `sv verify-auto` rows | re-run recorded verdicts and compare; a guarantee over a design with no reset needs an initializer or a reset in the RTL to keep a `holds` that depended on 0 |
| **mununu-ui** | the SVA panel shows the verdicts and notes the API returns; `bottom_reason.kind` loses one value, the notes list gains two kinds; no field is added or removed | none, unless the panel special-cases `unestablished-initial-state` |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1283 (found on the released 0.5.11 while preparing course material). Retires the withholding of #577.
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1283_a_violated_from_a_free_start_value_stays_violated_and_names_the_registers`, `x1283_the_free_start_note_says_when_no_reset_was_found`, `a_cutpoint_is_not_listed_among_the_free_start_values` (`adapter/slang/verify_auto.rs`); `x1283_a_computed_reset_value_is_read_in_a_design_with_a_memory` and `every_source_of_a_post_reset_value_is_an_init_or_left_free` (`adapter/btor2/reset_init.rs`).

## Not covered here

- The other withheld `violated` kinds are unchanged: `violation-over-free-leaves`, `violation-over-clock-as-data`, `violation-at-unestablished-initial-cubes`.
- `unestablished-initial-cubes` (nothing decided: too many free start dimensions for the cube path) is unchanged.
- A free register is free independently of the others. Where the hardware's power-up values are related to each other, the model allows start states the hardware does not have; a `holds` is still sound, and a `violated` says which registers its run reads.
- `$past` of an input before the first clock edge still reads 0.
- An `'x` assigned in the RTL is still read as 0 (#1216).
- `btor2 verify`'s explicit lift still derives its start state from one reset cycle simulated from zero, and what `sv check-fsm` and `sv cdc-lint` report over a free start register was not measured (#1285).

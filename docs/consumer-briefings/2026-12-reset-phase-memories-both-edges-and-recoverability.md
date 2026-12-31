# Consumer briefing: the declared reset reaches memories and both clock edges; `verify-recoverability` applies the reset rules and reads `assume` (2026-12)

> Source of truth: [`reset_start`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) · [`request_notes`](../../crates/mununu-core/src/adapter/recoverability.rs) · [`read_assumptions`](../../crates/mununu-core/src/adapter/sv_verify.rs) · [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API — `mununu sv verify-auto`, `sv` / `btor2 verify-recoverability`, `sv` / `btor2 check-fsm`, `sv cdc-lint`, `sv mutate`, `btor2 game`, `verify` (an `sv-yosys` source with `options.resets`) and their routes

**Audience:** anyone who runs an RTL verb with `--reset` (API `resets`) or `--pin` (API `pins`) on a design with a memory or with registers on the falling clock edge, and anyone who runs `sv verify-recoverability`.

## TL;DR

- **What a declared reset writes to a memory is now the start of the run (#1466).** A memory of at most 256 words is stepped through the reset phase with the registers, word by word. Until now a memory kept its own initial contents (or none) whatever the reset wrote.
  - a `holds` that rested on contents the reset replaces can become `violated` (the earlier `holds` was false);
  - a `violated` from contents the reset replaces can become `holds`;
  - a memory an input may write while the reset is held starts at any value in the words concerned; a memory of more than 256 words that something writes starts at any contents, and a new note says so.
- **A memory is named as a memory.** `free-start-values` and `violated-from-free-start` count "register(s)" and "memory(ies)" separately. A memory whose start leaves some word open is now listed (it was not when it had an `init`).
- **`--strict` on a design with a memory:** a `violated` row decided by a later stage of `sv verify-auto` now gets its `violated-from-free-start` note, so the strict reading is `unknown` (exit 3 where it was 2) when every violated row is of that kind. `outcome` is unchanged.
- **A declared reset and a pin hold an input at both clock edges (#1466).** On a design clocked on both edges, the copy `name$fall` of a tied input is tied too, during the reset phase and during the run. A falling-edge register with a synchronous reset now starts at its reset value (it started at any value), and its reset can no longer fire in the middle of a run that declares it (a `violated` of that kind becomes `holds`).
- **`sv` / `btor2 verify-recoverability` apply the reset rules of `sv verify-auto` (#1468):**
  - new notes in `lift_notes`: `reset-not-settled`, `memory-outside-reset-phase` (scope caveats) and `property-reads-free-start` (info: the registers and memories with no start value that the target reads);
  - `--strict`: a `violated` beside `property-reads-free-start` is `unknown` (exit 3 where it was 2). `outcome` and the default exit code are unchanged;
  - a run held in reset through a register written when a free-running divider or a toggle allows it is now `unknown` with `held-in-reset` (it was `holds`). This reading is shared, so `sv verify-auto` sees it too.
- **`sv verify-recoverability` reads the `assume` statements of the file (#1468).** One whose whole body holds one-bit inputs at 0 or 1 is applied by tying them (note `assumptions-applied`; the inputs appear among the run's pins). Any other is not applied: the verdict is `unknown`, with no counterexample, and the note `assumptions-not-applied` names each with the reason. Until now none was read and nothing said so, so a `holds` or a `violated` on a file with assumptions can become `unknown`, or change under an applied tie.
- **`sv` / `btor2 check-fsm`** carry `reset-not-settled` and `memory-outside-reset-phase` in `lift_notes` when they apply.
- **New note kinds:** `memory-outside-reset-phase`, `property-reads-free-start`, `assumptions-applied`, `assumptions-not-applied`. No field was added, removed or renamed; `verdict.assumptions.assumes` of a recoverability run lists the applied assumptions.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts under `--reset` on a design with a memory the reset writes, or with falling-edge registers, can change as listed; under `--strict`, exit 2 can become 3; `sv verify-recoverability` on a source with `assume` statements can answer `unknown` | re-run recorded verdicts taken with `--reset` on such designs; for an `unknown` with `assumptions-not-applied`, write the assumption as a tie if that is what it means, or run on a copy of the source without the assumptions the question does not need |
| **monono** | the same; a harness that relied on `sv verify-recoverability` ignoring its `assume` statements gets `unknown` | the same |
| **mununu-ui** | none: no route or wire type changes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1466 (the reset phase and memories; a tie on a design clocked on both edges), #1468 (the reset rules and the assumptions on `verify-recoverability`). Both found by the outside review of 2026-12-30.
- **The rule:** the one of #1448 (the declared reset is applied until the design settles), carried to memories word by word; for assumptions, the established practice that an assumption constrains every proof run on the file that carries it. What each verb does is in [`docs/verifying-rtl.md`](../verifying-rtl.md).
- **Classes:** `post-reset-value-source` and `reset-declaration` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1466_a_read_and_a_write_agree_with_the_concrete_memory_on_their_known_bits` (`adapter/btor2/ternary.rs`), `x1466_what_the_reset_writes_to_a_memory_is_its_start`, `x1466_a_memory_whose_start_leaves_a_word_open_starts_at_any_value` (`adapter/btor2/reset_init.rs`), `x1466_a_tie_holds_at_both_edges_of_the_clock`, `x1468_a_tie_is_followed_through_a_register_written_when_a_divider_ticks`, `x1468_an_assumption_that_only_ties_inputs_is_read_whole` (`adapter/btor2/held_in_reset.rs`), `x1466_a_row_decided_after_the_first_pass_gets_its_free_start_note` (`adapter/slang/verify_auto.rs`), `x1468_recoverability_says_how_the_reset_phase_ended_and_what_the_target_reads` (`adapter/recoverability.rs`), `x1468_an_assume_of_the_source_is_applied_as_a_tie_or_the_verdict_is_withheld` (`adapter/sv_verify.rs`).

## Not covered here

- A memory of more than 256 words is not followed through the reset phase: it starts at any contents when something may write it.
- A divider wider than 6 bits between the reset and the registers it resets is not followed by the held-in-reset reading: a `holds` of such a run stands.
- `sv verify-liveness` and `sv check-fsm` do not read the `assume` statements of the file and do not say so.
- `sv cdc-lint` and `btor2 game` start from the same state and do not carry `reset-not-settled` or `memory-outside-reset-phase`.
- The liveness verbs take no reset declaration (#1410).
- A design clocked on both edges with a memory that has a write port is still refused by the lift.

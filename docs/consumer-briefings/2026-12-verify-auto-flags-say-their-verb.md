# Consumer briefing: eight `sv verify-auto` messages say which verb their flag is on (2026-12)

> Source of truth: [`REACH`](../../crates/mununu-core/tests/policy/remedies_on_the_verb_1121.rs) and [`plan_concurrent_assumptions`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API — the notes and refusals of `sv verify-auto` and `sv mutate`

**Audience:** anyone who reads the notes of `sv mutate`, or matches the text of an `sv verify-auto` note or refusal.

## TL;DR

- **Wording only; no verdict, field or flag changes.** `sv mutate` runs the whole of verify-auto on each mutant, so it can print verify-auto's messages. Eight of them named a flag `sv mutate` does not take (`--assumes`, `--expect`, `--resume-from`, `--counter-bound`). Each now says "on `sv verify-auto`" after the flag.
- The messages: the two exempt-row reasons of `--assumes check` / `--assumes ignore`, the "every trace breaks an applied assumption" note, the `assumes=` modifier refusal, the two duplicate-name refusals (`@mununu_guarantee`, `@mununu_template`), the resumed-row note, and the counter-bound note.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the text of those eight messages gains "on `sv verify-auto`" | none, unless a script matches their full text |
| **monono** | the same | the same |
| **mununu-ui** | none (no panel reads them) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Only to pick up the wording. | They ship the `mununu` binary; nothing a verdict depends on changed. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | No. | Wording only. |

## Provenance

- **Fixes:** #1220, #1226, #1253, #1254 (the repository's policy scans; the message changes are what the corrected scan of #1253 found).
- **Class:** `policy-scan-blind-spot` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `every_flag_a_message_names_is_on_the_verb_that_produced_it`, `x1253_every_verb_of_the_cli_has_a_place_in_the_reach_table`.

## Not covered here

- The verbs that take `--reset` reach one function of the same module; the scan cannot express that and those messages were read by hand (the open row of the class).
- The `` techmap the lift stages became a raw string in the source. Its text is the same, byte for byte, so no lift changes and no lift cache key moves.

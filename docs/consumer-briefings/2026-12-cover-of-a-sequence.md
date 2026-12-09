# Consumer briefing: a `cover` of a multi-cycle sequence is read over one run (2026-12)

> Source of truth: [`cover_body`](../../crates/mununu-core/src/adapter/slang/translate.rs) — surface: CLI+API — `mununu sv verify-auto` and `POST /api/v1/sv/verify-auto`

**Audience:** anyone who reads `cover` rows of `sv verify-auto`, or gates on a cover being reached.

## TL;DR

- **A wrong `violated` (unreachable) on covers is fixed (#1279).** `cover property (a ##1 b)` was translated with the assert's step, "every next state": `mu X. ((a && [] b) || <> X)`. Where an input can stall the design between `a` and `b`, no state satisfies that, and the cover was reported unreachable on a design that reaches it. It is now `mu X. ((a && <> b) || <> X)`: some next state.
- **Which covers move.** A cover whose body spans more than one cycle: a chain (`##n`), a delay range (`##[m:n]`), a bounded repetition (`[*n]`), an implication with a delay. A row that read `violated` can now read `holds`. The direction is one-way: a cover that read `holds` before still does.
- **Two shapes are now refused, with the reason in the row's skip note:** a cover whose body joins two multi-cycle parts (an `and` of sequences), and one that negates a multi-cycle part. They had a verdict before; that verdict was not sound.
- **Covers over one cycle do not change.** `formula` on a multi-cycle cover row now shows `<>` where it showed `[]`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | multi-cycle cover rows can move from `violated` to `holds`; two shapes move to skipped | re-run recorded cover verdicts; a gate that fails on an unreached cover may now pass |
| **monono** | the same | re-run recorded cover verdicts |
| **mununu-ui** | the SVA panel shows the new `formula` text and verdicts; no shape change | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1279 (found on the released 0.5.11 while preparing course material).
- **Class:** `cover-body-path-quantifier` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1279_a_cover_of_a_sequence_steps_to_some_next_state` and `every_cover_body_shape_is_read_over_one_run_or_refused` (`adapter/slang/translate.rs`).

## Not covered here

- A cover whose formula cannot be combined with the applied `assume`s is still checked without them, and the scope note says so.
- The line under an unreachable multi-cycle cover still names its first atom, not the sequence.

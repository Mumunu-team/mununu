# Consumer briefing: a property whose engine could not be isolated says so (2026-12)

> Source of truth: [`isolation_unavailable_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto` (CLI or HTTP) with `MUNUNU_ISOLATE_ENGINES` set, or who reads the `MUNUNU_VERIFY_AUTO_PARTIAL_JSON` breadcrumb.

## TL;DR

- **A new note.** With `MUNUNU_ISOLATE_ENGINES` set, the first-pass exact engine runs in a child process. When the child cannot be set up for a property, the engine runs in process, as before; the report now carries a note of kind `engine-isolation` on that property with the reason and the words "without containment". Before, nothing said so.
- **A new breadcrumb record.** The same sentence is written to the breadcrumb before the in-process engine starts: `{"index":…,"property":…,"outcome":"unknown","phase":"isolation-unavailable","note":"…"}`. The property's verdict record follows it. A reader that takes the last record per property is unaffected; a reader that rejects an unknown `phase` or an unknown key needs to accept these.
- No verdict changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | one more `engine-isolation` note per affected property; one more breadcrumb record per affected property | accept `phase: isolation-unavailable` and the `note` key if you parse the breadcrumb strictly |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1222, found while fixing #1196.
- **Class:** `isolation-not-attempted` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1222_every_reason_isolation_is_unavailable_reaches_the_report_as_a_note`, `x1222_a_note_record_precedes_the_verdict_record_and_does_not_replace_it`.
- **Measured:** in `mununu-sva`, 2026-12-23, a two-property counter with the program's file removed while the lift ran, so the child could not be started: both rows decided in process, each with the note, and the breadcrumb holds the note record before each verdict record. One of the four reasons was produced this way; the other three are covered by the unit test only.

## Not covered here

- `sv verify-auto --resume-from` reads a note record as an undecided row and re-runs it.
- A child that started and died, or was ended on the budget, is unchanged (mununu#543, mununu#1196).

# Consumer briefing: the note beside a skipped `sv verify-auto` row explains that row's own reason (2026-12)

> Source of truth: [`skip_note_for`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs), [`exact_skip_rescue_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI+API

**Audience:** anyone who reads the notes of an `sv verify-auto` report, or its text transcript.

## TL;DR

- **`skip-diameter-bound` is written only for a row that stopped on the iteration budget.** It was written for any skipped row whose cone fits the bit cap and holds a counter, so a row that stopped on the arena was told a counter had run it out of iterations, and pointed at a ranking certificate.
- **A new note kind, `skip-arena-bound`**, for a row that stopped on the exact engine's arena-safety bound. It names `MUNUNU_BDD_ARENA_NODES`, `--param` and `--engine explicit`.
- **`exact-skip-rescue` quotes the reason the row was skipped for** and now carries the `property` field. Its summary said "could not seed the property (no atoms)" for every row.
- No verdict changes. A skipped row whose reason is none of the above gets no explaining note where it may have had `skip-diameter-bound`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | fewer `skip-diameter-bound` notes; a new kind `skip-arena-bound`; new text and a `property` on `exact-skip-rescue` | if you match the old `exact-skip-rescue` summary text, match the kind |
| **monono** | the same; this is its ask 50 (#1162) | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1162 (found by monono) and #1333.
- **Class:** `note-explains-another-cause` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1162_a_skipped_row_is_explained_by_its_own_abstention`, `rescue_skipped_via_exact_decides_atomless_no_deadlock`.
- **Not measured on the design of #1162:** the fix is pinned by the unit test over the engine's messages; the run that produced the report was not repeated.

## Not covered here

- The text of `skip-diameter-bound` and of `skip-bitblast-oom` is unchanged.
- A row that is `unknown`, not `skipped`, is explained by its `bottom_reason`.

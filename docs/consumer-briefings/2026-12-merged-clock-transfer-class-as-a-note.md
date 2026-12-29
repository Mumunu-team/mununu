# Consumer briefing: the class of a clock merge is a value a program reads, on every `sv` verb (2026-12)

> Source of truth: [`merged_clock_transfer_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) and [`MERGED_CLOCK_TRANSFERS`](../../crates/mununu-core/src/adapter/lift_decisions.rs) — surface: CLI + API (every `sv` verb that takes `--merge-clock-domains` / `merge_clock_domains`)

**Audience:** anyone whose program reads a report computed under `--merge-clock-domains` and has to decide what a VIOLATED or a HOLDS in it is worth.

## TL;DR

- **No verdict changes, and no existing note changes.** One note is added.
- A report that carries the `clock-domains-merged` soundness caveat now carries, right after it, a note of kind **`merged-clock-transfer`** (level `info`). Its `items` hold one value:

  | `items[0]` | a VIOLATED on the merged model | merged shapes |
  |---|---|---|
  | `violated-if-clocks-coincide` | is a run of the design in which the merged clocks tick together | input clocks on different nets |
  | `violated-if-derived-clocks-pass` | is a run of the design only if every derived clock of the list passes its clock onto the listed edge and can stay passing; the lift checks neither | a gated, divided or muxed clock among them, and nothing worse |
  | `neither` | is not known to be a run of the design | a constant clock, a clock with no driver the model can follow, both edges of one clock, a gate on the other edge of its clock |

  A HOLDS transfers to the design under none of the three.
- The value is computed by the function that words the caveat, from the same domain list, so the two cannot disagree. Until now a program had only the caveat's `summary` and `detail` to match on.
- It is on every verb at once: in `notes` on `sv verify-auto` (and `sv plan`, `sv mutate`, which report from it), in `lift_notes` on `sv verify-liveness`, `sv verify-recoverability`, `sv check-fsm`, `sv lint`, `sv cegar` and the other verbs that list the lift's notes.

## What you will see

```json
"lift_notes": [
  { "kind": "clock-domains-merged", "level": "soundness-caveat",
    "summary": "lift: 2 clock domains merged onto one clock — the model ticks every clock on every step: a HOLDS does not transfer; a VIOLATED is a run where they tick together.",
    "items": ["clk_a (posedge, 1 cell)", "clk_b (posedge, 1 cell)"] },
  { "kind": "merged-clock-transfer", "level": "info",
    "summary": "lift: what a verdict on the merged clocks says of the design: `violated-if-clocks-coincide`.",
    "items": ["violated-if-clocks-coincide"] }
]
```

The text output of the CLI prints the note as one more `note [info]` line under the caveat. A report with no merge has neither note.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | one more note in `notes` / `lift_notes` under `--merge-clock-domains` | a gate that accepts a VIOLATED under the flag reads `items[0]` of `merged-clock-transfer` and accepts it only for `violated-if-clocks-coincide`; a gate that counts the notes of a report, or reads `lift_notes[1]` by position, sees one more entry |
| **monono** | the same | the same |
| **mununu-ui** | none: no panel renders these notes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Closes:** #1262 (filed 2026-11-24 from the review of PR #1272, which carried the class as a field of `sv verify-auto` only and was closed as superseded).
- **Why a note and not a field:** the note list is the one thing every verb's report already carries from one builder, and a note's `kind` is an open set, so no response type and no schema changes shape.
- **Tests:** `x1262_the_transfer_class_of_a_merge_is_an_item_a_program_reads` (every clock root the lift can describe and both edges of one clock: the note follows the caveat, its value is one of the three, it says what the caveat's prose says, every value is reached, no merge gives no note).
- **Measured:** in the `mununu-sva` image on head 4d496c20 (`main` 7fc56074): `make e2e` 150 passed, 0 failed, 0 CRASHED; every non-ignored workspace test with the tools required, 30 binaries, 0 failed. No verdict changes; the runs are there because an image-only test can pin the note list of a merge.

## Not covered here

- What each value means is in the table above, in `docs/verifying-rtl.md` and, for the run at hand, in the caveat beside the note; the note's own `detail` lists the three values and points at the caveat.
- A typed field on each response (`diagnostics.merged_clock_transfer`): not added; the note carries the value on every verb.
- `sv cdc-lint`: its `notes` are plain lines, it lists the domains it lints in `domains`, and it returns findings about the crossings, not a verdict on a property; it carries neither the typed caveat nor this note.

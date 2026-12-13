# Consumer briefing: every note that says a verdict transfers to the RTL defers to the soundness caveats of the report (2026-12)

> Source of truth: [`defer_transfer_claims_to_the_caveats`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) and [`TRANSFER_CLAIMING_NOTES`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI + API (`sv verify-auto`, `POST /api/v1/sv/verify-auto`)

**Audience:** anyone who reads the `notes` of an `sv verify-auto` report computed under `--merge-clock-domains`, `--cutpoint`, a black-boxed module or a dropped immediate assume, or who parses a note's `detail`.

## TL;DR

- **No verdict changes.** What changes is what the report says a verdict is worth, in five notes.
- Five notes of `sv verify-auto` say what a definite verdict, or a counterexample, is worth for the design: `coverage-summary` ("a definite verdict transfers to the RTL"), `abstraction-posture` ("a definite HOLDS or VIOLATED transfers to the concrete RTL"; the portfolio form, "a definite verdict is sound under the posture of whichever engine produced it"), `exact-skip-rescue` ("under reset-gating a definite verdict transfers to the RTL"), `violated-from-free-start` and `verdict-over-x` ("it is a run of the design as written"). Each is true of the lifted model. When the report carries a **soundness caveat** — `clock-domains-merged`, one of the four clock-root notes, `control-slice`, `blackbox-cut`, `dropped-immediate-assume`, `portfolio-soundness-alarm`, `portfolio-rescue-contradiction` — the model is not the design, and every one of the five now ends with:

  > That is a statement about the lifted model: what a verdict says of the design is in the `clock-domains-merged` caveat of this report.

  Several caveats are named together: ``… is in the `clock-domains-merged` and `control-slice` caveats of this report.`` Without a caveat the notes end as before.
- **What was wrong.** #1202 added this pointer to `coverage-summary` and `abstraction-posture`, under merged clocks only. The `exact-skip-rescue` note joins the list after the rebuild that added it, so it kept "a definite verdict transfers to the RTL" beside a caveat saying it does not; the posture note a multi-engine portfolio rewrites lost the pointer; the two per-row notes never had one; and under a cut point, whose own `control-slice` note says a VIOLATED may be spurious, none of the five said anything.
- The pointer's wording changed from #1202's ("With the clock domains of this lift merged, that is a statement about the lockstep model: what a verdict says of the design is in the `clock-domains-merged` caveat.") to the sentence above, which names every caveat.

## What you will see

| run | before | now |
|---|---|---|
| `--merge-clock-domains`, a property the predicate cube could not seed and the exact engine decided | `exact-skip-rescue`: "… under reset-gating a definite verdict transfers to the RTL; the property is upgraded only on a definite Holds/Violated." | the same, then "That is a statement about the lifted model: what a verdict says of the design is in the `clock-domains-merged` caveat of this report." |
| `--merge-clock-domains` and `--cutpoint gnt` | `coverage-summary`, `abstraction-posture` named the merge; `exact-skip-rescue` and the per-row notes claimed a transfer | all five end "… is in the `clock-domains-merged` and `control-slice` caveats of this report." |
| `--cutpoint` alone, `--blackbox`/an empty module, an immediate `assume` in procedural code | the five claimed a transfer; `control-slice` / `blackbox-cut` / `dropped-immediate-assume` said otherwise beside them | the five name that caveat |
| a portfolio run (the default engine) under any of the above | the rewritten `abstraction-posture` carried no pointer | it does |
| a design with none of the above | no pointer | no pointer |

The verdict rows, the caveats' own text, and every note's `kind`, `level`, `items` and `property` are unchanged.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the `detail` of five note kinds gains a sentence when a soundness caveat is present | none, unless a gate matches a note's `detail` verbatim; match on `kind` and `level`, which did not change |
| **monono** | the same | the same; a verdict recorded under `--merge-clock-domains` or `--cutpoint` with an `exact-skip-rescue` note is a verdict on the lifted model, as the caveat beside it said |
| **mununu-ui** | none: no panel renders these notes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1332 (found while checking PR #1272 against `main` after #1331, 2026-12-13).
- **Class:** `transfer-claim-beside-a-caveat` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1332_the_exact_skip_rescue_note_defers_to_the_merged_clock_caveat` (the reproducer), `x1332_every_transfer_claiming_note_defers_to_every_caveat_of_the_report` (the five notes × the nine caveats, the refreshes, a caveat that joins late), `x1332_every_transfer_sentence_is_in_a_note_that_defers_to_the_caveats` (reads the source: every such sentence is in a listed note or is a caveat's own), `e2e_x1332_a_rescued_property_under_merged_clocks_defers_to_the_caveats` (the real lift, `engine: symbolic`, in the `mununu-sva` image).
- **Measured:** in the shared `mununu-sva` image (2026-12-10 suite) on 44fb0ac5: the e2e and the nine tests beside it 10 passed, 0 failed; workspace nextest `4265 tests run: 4265 passed (2 slow), 178 skipped`. No sweep: the diff is message text and tests, no verdict changes.

## Not covered here

- The `lift_notes` of the other `sv` verbs: their free-net notes state each reader's rule under a clock note themselves (#1189) and claim no transfer beside one.
- A typed field saying what a merge transfers (#1262).
- The wiki's sentence on which clock shapes claim a VIOLATED (left in PR #1272).

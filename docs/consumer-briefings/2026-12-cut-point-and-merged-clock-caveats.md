# Consumer briefing: the cut-point note is a soundness caveat, and the merged-clock caveat says what a verdict is worth by clock shape (2026-12)

> Source of truth: [`merged_clock_domains_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) and [`lift_decision_notes`](../../crates/mununu-core/src/adapter/lift_decisions.rs) — surface: CLI+API — every `sv` verb that takes `--cutpoint` or `--merge-clock-domains` (`lift.cutpoints`, `lift.merge_clock_domains`) and its `/api/v1` route

**Audience:** anyone who gates on the `level` of a report note, or who reads a verdict computed under `--merge-clock-domains`.

## TL;DR

- **No verdict changes.** What changes is what the report says a verdict is worth.
- **`control-slice` is now `soundness-caveat`** (it was `scope-caveat`), on every verb, in `notes` of `sv verify-auto` and in `lift_notes` of the others. A cut point leaves nets free, like a module with no body (`blackbox-cut`, already a soundness caveat). The note's own detail said that under an `AG EF` property, or beside a clock note, no verdict transfers to the design; the level did not (#1219).
- **`clock-domains-merged` is worded by what was merged** (#1202). It said "an under-approximation, a HOLDS does not transfer" for every shape, which reads as "a VIOLATED does". Now:

  | merged | HOLDS | VIOLATED |
  |---|---|---|
  | several input clocks | does not transfer | transfers (a run where they tick together) |
  | a derived clock (the lift does not tell a gate from a divider) | does not transfer | transfers only if every derived clock is a gate |
  | a clock tied to a constant, a clock with no driver in the lifted design, or both edges of one clock | does not transfer | does not transfer |

  The `summary` ends with the case; the `detail` explains it. `kind`, `level` and `items` of this note are unchanged.
- **Under merged clocks**, the `coverage-summary` and `abstraction-posture` notes of `sv verify-auto` now end by pointing at the caveat. They said "a definite verdict transfers to the RTL" beside it. Superseded in part by [the 2026-12 briefing on transfer claims](2026-12-transfer-claims-defer-to-the-caveats.md): the pointer now names every soundness caveat and is on five notes.
- The help of `--merge-clock-domains` and the description of `lift.merge_clock_domains` say the same.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a run with cut points now carries a `soundness-caveat`; text of `clock-domains-merged` changes | if a gate fails on any `soundness-caveat`, runs with `--cutpoint` will now fail it: that is the intent; allow the kind explicitly where a cut is accepted |
| **monono** | the same | the same; a verdict recorded under `--merge-clock-domains` on a design with both edges of one clock, a divided clock or a driverless clock is not a result on the design |
| **mununu-ui** | none: these verbs have no panel | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1219, #1202.
- **Classes:** `lift-decision-report` and `clock-net-driver` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1202_every_clock_root_has_a_merged_shape`, `x1202_the_summary_and_posture_notes_defer_to_the_merged_clock_caveat`, `x1189_every_reader_reports_every_lift_decision` (the level per decision).

## Not covered here

- The lift still accepts both edges of one clock under `--merge-clock-domains`, and the refusal without the flag still offers the flag for that design; lifting it exactly is #1256.
- The lift does not tell a gated clock from a divided one.
- The counterexample replay does not say when the design's own assertion did not fire (#1255).

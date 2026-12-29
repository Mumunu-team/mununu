# Consumer briefing: the remaining work after a verdict has its own limit, and its stops are in the report (2026-12)

> Source of truth: [`trap_path_notes`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`bound_miss_close`](../../crates/mununu-core/src/adapter/btor2/witness.rs) — surface: CLI+API — the notes and `trace.localization` of `sv verify-auto`, and `trace_unavailable_reason` of `btor2 verify`

**Audience:** anyone who reads the notes of `sv verify-auto`, uses `--localize` or a fault posture, or reads `trace_unavailable_reason` of `btor2 verify`.

## TL;DR

No verdict changes. Four reports of work that runs after a verdict is fixed (mununu#1259, #1260, #1261, #1264; the class of mununu#1257):

- **`--localize` has a limit per row.** Each violated row's repair queries run under `MUNUNU_RESCUE_SLICE_MS` (60 s by default; `0` leaves the run's budget alone to bound them). A row stopped there has `trace.localization.status: "partial"` and a reason that closes with the setting. Before, the first row on a long path could use what was left of the run, and every later row's queries were stopped at once.
- **A trap row says what happened to its path.** An `AG EF` row refuted by a trap certificate now has a `witness-unavailable` note when no path ships (the stage and reason of the search), or a `witness-not-shortest` note when the path is not established the first one. Before, both were log lines, and the row carried the generic `no-path` note.
- **A path search that ended at its depth names the right setting.** `trace_unavailable_reason` of `btor2 verify --witness` and `--fault … --target` ends "raise `--witness-max-k` to search deeper" on the CLI and "raise the request's `witness_max_k` to search deeper" over HTTP. On `sv verify-auto` the `witness-unavailable` note at stage `bound` says the depth is mununu's own and no setting changes it. Before, every surface said "(raise --witness-max-k)", including `sv verify-auto`, which has no such flag.
- **The antecedent-vacuity check says why it was inconclusive.** Under a fault posture, the `antecedent-check-inconclusive` note's detail now says either that the question stopped at its time limit, with the setting, or that it ended undecided before the limit.

A program that matched the old texts: the text of `trace_unavailable_reason` at the bound, and the detail of `antecedent-check-inconclusive`, changed. No field, note kind or stage name was added or removed.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `--localize` rows can be `partial` after 60 s each on a long path; trap rows gain a specific path note; texts above. | Raise `MUNUNU_RESCUE_SLICE_MS` in a lane that needs full localisation of deep paths. |
| **monono** | Same. | Same. |
| **mununu-ui** | No UI affordance for the RTL verbs. | None. |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes, to get the per-row limit and the notes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use, or do not verify. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | When the lane wants them: bump the pin. | They consume the binary. |

## Provenance

- **Fixes:** #1259, #1260, #1261, #1264, all found by reading while fixing #1257. None was measured on a design before the fix.
- **Class:** `post-verdict-work-budget` in [`docs/defect-classes.md`](../defect-classes.md); its table has no open row left.
- **Tests:** `x1261_a_search_miss_closes_with_the_setter_of_the_limit_that_ended_it`, `x1261_a_trap_row_says_why_it_has_no_path_or_that_it_is_not_the_first`, `x1259_a_miss_at_the_depth_bound_names_the_setting_of_its_surface_or_says_there_is_none`, `x1260_each_localised_row_runs_under_its_own_slice_and_a_stop_names_the_setting`, the stopped case of `the_sec_cm_posture_selects_the_compared_cells_and_the_vacuity_check_reads_both_models`; `policy::post_verdict_work_is_bounded_1257` has no open row.
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head 3d543ff3 (the code; this line was added after it)

## Not covered here

- The trap certificate's stop at its own check budget was not produced on a design: the clause is tested at the seam it is built at, for every setter.
- The size of a report that carries a very long path (mununu#1258).
- The stop texts of the single members that have no closing clause (mununu#1243).

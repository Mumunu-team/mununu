# Consumer briefing: an `unknown` of `verify-recoverability` says where the cube ladder stopped (2026-12)

> Source of truth: [`LadderStop`](../../crates/mununu-core/src/adapter/recoverability.rs) — surface: CLI+API

**Audience:** anyone who reads the report of `btor2 verify-recoverability` or `sv verify-recoverability` (the CLI's JSON, `POST /api/v1/btor2/verify-recoverability`, `POST /api/v1/sv/verify-recoverability`).

## TL;DR

- **A new optional field, `ladder_stop`.** Present when the outcome is `unknown` and `engine` is `cube-ladder`: one sentence that says where the ladder stopped and what the request can change, or that it is a limit. Absent otherwise.
- **An error of the ladder's refinement loop now reaches the report**, in that field. It was dropped: the outcome was `unknown` with nothing said.
- **Under `refine`, `partitions` or `discover_assumptions` an input error is an error.** A target that is not a register comparison, or a model that does not parse, gave a 200 with `outcome: "unknown"` and no `engine` (CLI: the JSON and the gate's exit code). It is now the 400 / the non-zero exit the same request gets without those options, with the same message.
- **`sv verify-auto`:** an `AG EF` row with `bottom_reason.kind = "recoverability-not-decided"` has the ladder's stop at the start of the check's part of `detail`.
- No verdict changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a new optional key on the recoverability reports; a request with `refine` (or the other two options) and a bad target or model is refused where it returned `unknown` | read `ladder_stop` next to `exact_abstention`; a caller that sent such a request and read `unknown` now gets the error |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of these reports | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1384.
- **Class:** `member-stop-reason` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1384_every_unknown_of_the_ladder_names_where_it_stopped`, `x1384_every_stop_says_what_happened_and_what_can_be_done`, `x1384_the_attribution_of_an_unknown_carries_the_ladders_stop`, `x1384_an_input_error_on_the_refine_path_is_the_plain_paths_error`, `x1384_the_recoverability_response_says_where_the_ladder_stopped`, `x1384_verify_recoverability_reports_an_input_error_and_the_ladders_stop`, `e2e_x1384_an_unknown_of_sv_verify_recoverability_says_where_the_ladder_stopped`.
- **Two of the six stops are reached by no model in the tests** (an error of the refinement loop, an array-free model the exact engine leaves undecided); their sentences are tested, their paths are not.
- **Image-sweep:** 149 passed, 0 failed, 0 CRASHED — head 8f77bf8b (`make e2e` in `mununu-sva`, on `main` 301cde5c).

## Not covered here

- `verify_recoverability_spcr_only` and `planner::solve_recoverability_combined` return a verdict alone. Their one caller is the wall-class matrix, which has no report to carry a reason.

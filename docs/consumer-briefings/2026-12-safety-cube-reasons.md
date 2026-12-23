# Consumer briefing: the safety cube says why it is `unknown`, and the project flow's cube rows carry a reason (2026-12)

> Source of truth: [`verify_safety_cube`](../../crates/mununu-core/src/adapter/recoverability.rs), [`run_safety_cube_pass`](../../crates/mununu-core/src/verify/orchestrator.rs) — surface: CLI+API

**Audience:** anyone who runs `btor2 verify --engine cube` (CLI or `POST /api/v1/btor2/verify` with `engine: "cube"`), or a `verify` project with `[project] safety_cube = true`.

## TL;DR

- **`btor2 verify --engine cube`: an `unknown` has a `detail`.** Three cases that had none: the refinement loop stopped on an error (the error is quoted); a violation was found and withheld because the design has `constraint` lines; the abstraction does not decide the property at the start states. Each ends with what to run instead (the default portfolio). No verdict changes.
- **`verify` project, `safety_cube_results`: a new optional `reason` on each row**, present when the row is `unknown` or `skipped`.
- **A source the pass cannot run on now has a row**: `verdict: "skipped"`, no `property`, and the `reason` (the file could not be read, no `bad` property, an unreadable `resets`, the toolchain's error, no assertion). It had no row before, so `safety_cube_results` can be longer than it was.
- **A new optional list `safety_cube_notes`** on the project report: the notes of each `sv-yosys` source's run (`source_id`, `kind`, `summary`, `detail`, `property`), the same notes `sv verify-auto` prints. Omitted when empty.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `detail` text on a cube `unknown`; new keys `reason` and `safety_cube_notes`; `skipped` rows for sources that had none | if you count `safety_cube_results` rows or treat every row as a checked property, leave out rows with `verdict: "skipped"` and no `property` |
| **monono** | the same | the same |
| **mununu-ui** | the project report type gains two optional keys; nothing reads them yet | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1225 (found while fixing #1188) and #1343 (found in the review of #1337).
- **Class:** `member-stop-reason` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1225_every_unknown_of_the_safety_cube_has_a_reason`, `x1225_a_violation_withheld_under_a_constraint_says_so`, `safety_cube_pass_gives_a_skipped_row_with_a_reason_to_a_source_it_cannot_run`.
- **Measured:** `e2e_sv_safety_cube_reports_slang_sva_verdict` in `mununu-sva`, 2026-12-23: a decided `sv-yosys` row has no reason, the run's notes are on the report, and a source whose declared reset is no input has one `skipped` row that names it. No full image sweep: no verdict of a row that existed changes.

## Not covered here

- `verify-recoverability`: an error of its refinement loop, and an error under `--refine`, still give `unknown` with no reason (mununu#1384).
- The exit code of `mununu verify` does not read the cube rows, before or after.

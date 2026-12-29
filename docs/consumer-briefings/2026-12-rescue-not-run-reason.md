# Consumer briefing: a row no step of the re-plan searched on says why in `bottom_reason` (2026-12)

> Source of truth: [`BottomReason::RescueNotRun`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who reads `bottom_reason` on an `sv verify-auto` report (the CLI's text report, `POST /api/v1/sv/verify-auto`, a `verify` project's gate).

## TL;DR

- **A new `bottom_reason.kind`: `rescue-not-run`.** It is carried by an `unknown` row that no step of the re-plan searched on. `detail` says which of three causes applies: the run switched the re-plan off (`--no-rescue`, `rescue: false`); no step takes a property of this shape; or the step that takes the shape could not build its monitor on this design (the signal is named).
- **These rows read `unclassified-bottom` before**, with a note that guessed a resource abstain. More time helps none of them; `determinism` is `reproducible`.
- **A response row (`a |-> s_eventually b`) the liveness rescue searched on and returned nothing for now reads `engine-did-not-complete`** for `reach-portfolio`, with the members that refused or stopped, as safety and `EF` rows already did. It also read `unclassified-bottom`.
- **No outcome changes.** Every such row was `unknown` and stays `unknown`. `safety-shape-not-reducible`, `no-state-model-non-safety` and `budget-expired` keep their rows.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a gate that branches on `bottom_reason.kind` sees `rescue-not-run` or `engine-did-not-complete` where it saw `unclassified-bottom`; the per-row `bottom-reason` note's text changes with it | add `rescue-not-run` to the gate's table as "change the property or the options, do not retry with more time" |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1391.
- **Class:** `bottom-reason-attribution` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1391_a_row_no_step_searches_on_names_why`, `x1391_a_response_row_the_portfolio_decides_nothing_on_names_the_members`, `x1391_the_rescue_not_run_reason_crosses_the_api_with_its_cause`, `e2e_x1391_a_row_no_step_of_the_replan_searches_on_carries_the_cause`.
- **Not measured on a consumer's design.** The issue was read from the code; the evidence is small models that reach each lane.
- **Image-sweep:** 148 passed, 0 failed, 0 CRASHED — head 74d3c509 (`make e2e` in `mununu-sva`, on `main` 48d589fb).

## Not covered here

- A row of the mixed or propositional class gets the reason by the same code, and no fixture reaches it.
- `btor2 verify-recoverability` has its own report and is not changed: #1384.

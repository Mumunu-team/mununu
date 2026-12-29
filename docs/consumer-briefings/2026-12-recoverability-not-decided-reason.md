# Consumer briefing: an `AG EF` row left undecided says why in `bottom_reason` (2026-12)

> Source of truth: [`BottomReason::RecoverabilityNotDecided`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who reads `bottom_reason` on an `sv verify-auto` report (the CLI's text report, `POST /api/v1/sv/verify-auto`, a `verify` project's gate).

## TL;DR

- **A new `bottom_reason.kind`: `recoverability-not-decided`.** It is carried by an `AG EF (REG == VALUE)` row that no trap certificate refuted and the recoverability check returned no verdict on. `detail` says what each step did.
- **These rows read `unclassified-bottom` before**, with a `bottom-reason` note that guessed a resource abstain. The cause was only in the `trap-certificate-withheld` and `recoverability-bot-reason` notes.
- **When the trap search was not run, `detail` names the free leaves** in the target register's cone (an undriven net, a cut point, a black-boxed output) and the fix: vendor the module, drop the cut point or provide the driver.
- **An error of the recoverability check now reaches the row.** It was dropped.
- `determinism` is `unestablished`. No outcome changes: the row was `unknown` and stays `unknown`. A wall-clock stop is still `budget-expired`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a gate that branches on `bottom_reason.kind` sees `recoverability-not-decided` where it saw `unclassified-bottom`; the per-row `bottom-reason` note's text changes with it | add the tag to the gate's table; treat it as "fix the model or accept the unknown", not as "retry with more time" |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1319.
- **Class:** `bottom-reason-attribution` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1319_a_recoverability_row_neither_step_decides_names_what_each_step_did`, `x1319_every_step_answer_has_its_sentence_and_a_budget_stop_keeps_its_reason`, `x1319_the_recoverability_reason_crosses_the_api_with_its_tag_and_leaves`.
- **Not re-measured on the design of the issue** (OpenTitan edn): since #1303's fix that row is decided. The evidence is three small models that reach the same lane.
- **Image-sweep:** 146 passed, 0 failed, 0 CRASHED — head 4b89d07d

## Not covered here

- The other lanes that still leave `unclassified-bottom` with a known cause (a response row the liveness rescue is inconclusive on, an `EF` row whose rescue declined, an `AG EF` whose target is not `REG == VALUE`): #1391.
- `btor2 verify-recoverability` has its own report and is not changed: #1384.

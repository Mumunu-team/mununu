# Consumer briefing: an assertion whose antecedent is unreachable is `unknown`, not `holds` (2026-12)

> Source of truth: [`reported_outcome`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`check_assertion_antecedents`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who gates on the verdicts of `sv verify-auto` (CLI `--json` / text, or `POST /api/v1/sv/verify-auto`), and anyone who keeps a recorded list of `holds` rows.

## TL;DR

- **A row that was `holds` can now be `unknown`.** An implication (`a |-> c`, `a |=> c`) whose antecedent no reachable state satisfies was reported `holds`, with nothing said. It is true whatever its consequent says, `a |-> 1'b0` included. It is now reported `unknown` with `bottom_reason.kind: "vacuous-antecedent"` and `vacuity.kind: "antecedent-unreachable"`.
- **A new `bottom_reason.kind`: `vacuous-antecedent`.** `determinism` is `reproducible`: a re-run with more time gives the same row. A gate that retries every `unknown` must not retry this one. `detail` names what to look at: the reset declaration, the pinned inputs, the `assume` statements, the antecedent.
- **`vacuity.kind: "antecedent-unreachable"` now appears without a fault posture**, on any assertion row. Under a fault posture the countermeasure-chain rows that carried it were `holds`; they are `unknown` too.
- **Two notes can appear on a `holds` row**: `antecedent-reachable` (Info: the antecedent was shown reachable) and `antecedent-check-inconclusive` (Info: the check did not finish, and the `holds` stands).
- **No `violated` row changes, and no `holds` whose antecedent is reachable changes.** A row without an implication is not asked.
- **A run takes longer**: one more question per `holds` implication, of the assertion's own shape, answered by the exact engine under the per-property budget. Not yet measured on a large design.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | rows of an IP whose antecedent the lift cannot raise turn `unknown`. On OpenTitan lifts the sparse-FSM fault flags are synthesis constants, so the FSM countermeasure chains (`FpvSecCm…FsmCheck_A`) are expected to turn `unknown` without a fault posture; a lane that counts `holds`, or runs `--expect-all-hold` / `--fail-on unknown`, will fail on them | re-record the lane's expected verdicts on a build with this change; treat `vacuous-antecedent` as "this row checks nothing here", not as a budget stop; run those rows under `--fault-model sec-cm` to ask them under a fault |
| **monono** | a guarantee that is an SVA implication over an antecedent the model cannot reach turns `unknown`. `@mununu_guarantee` and `@mununu_template` rows are not asked and do not change | re-run the suite; a row that turns `unknown` is a guarantee that was checking nothing: fix its environment (reset, pins, assumptions) or the antecedent |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Reading the row

```bash
mununu sv verify-auto dut.sv --top dut --reset rst_n=low --json \
  | jq '.properties[] | select(.bottom_reason.kind == "vacuous-antecedent") | .name'
```

The JSON shape is unchanged (no field added or removed); the schema's descriptions of `bottom_reason.kind` and `vacuity.kind` list the new value and the new reading.

## Provenance

- **Fixes:** #1411.
- **Class:** `vacuous-pass` in [`docs/defect-classes.md`](../defect-classes.md), with the cases this change covers and those it leaves open.
- **Rule:** a property whose antecedent is unreachable is reported `unknown` with that reason, never `holds` (maintainer, 2026-12-29).
- **Tests:** `x1411_only_a_holds_over_an_unreachable_antecedent_is_withheld`, `x1411_the_vacuity_question_is_the_assertion_with_a_false_consequent`, `x1411_a_pass_over_an_unreachable_antecedent_is_reported_unknown_with_the_reason`; end to end `e2e_x1411_an_assertion_whose_antecedent_is_unreachable_is_not_reported_holds`.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- A `holds` that is vacuous for another reason keeps its verdict: an assertion with no implication under a `disable iff` that is always true (it keeps the note of #1339), a `holds` under contradictory `assume` statements that is no implication (it keeps the `assumptions-contradictory` caveat), a recoverability guarantee with `vacuity.kind` `invariant-target` or `witness-refuted`.
- `p and q` is withheld only when no member's antecedent can match.
- `btor2 verify` and `verify` projects take the formula as written and are unchanged.
- Rows taken from `--resume-from` are not asked.

# Consumer briefing: an assertion whose antecedent is unreachable, or whose `disable iff` is never false, is `unknown`, not `holds` (2026-12)

> Source of truth: [`reported_outcome`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`check_assertion_antecedents`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`flag_never_enabled_disables`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who gates on the verdicts of `sv verify-auto` (CLI `--json` / text, or `POST /api/v1/sv/verify-auto`), and anyone who keeps a recorded list of `holds` rows.

## TL;DR

- **A row that was `holds` can now be `unknown`.** An implication (`a |-> c`, `a |=> c`) whose antecedent no reachable state satisfies was reported `holds`, with nothing said. It is true whatever its consequent says, `a |-> 1'b0` included. It is now reported `unknown` with `bottom_reason.kind: "vacuous-antecedent"` and `vacuity.kind: "antecedent-unreachable"`.
- **A new `bottom_reason.kind`: `vacuous-antecedent`.** `determinism` is `reproducible`: a re-run with more time gives the same row. A gate that retries every `unknown` must not retry this one. `detail` names what to look at: the reset declaration, the pinned inputs, the `assume` statements, the antecedent.
- **`vacuity.kind: "antecedent-unreachable"` now appears without a fault posture**, on any assertion row. Under a fault posture the countermeasure-chain rows that carried it were `holds`; they are `unknown` too.
- **Two notes can appear on a `holds` row**: `antecedent-reachable` (Info: the antecedent was shown reachable) and `antecedent-check-inconclusive` (Info: the check did not finish, and the `holds` stands).
- **A second case, same rule (#1426): an assertion under a `disable iff` that is true at every cycle of the run.** The condition reads a declared reset at the value the run holds it at (`disable iff (!rst_n)` with `--reset rst_n=high`: the wrong active level), or an input held by `--pin`. The assertion is never checked; it was reported `holds` beside a `disable-iff-never-enabled` note. It is now `unknown` with `bottom_reason.kind: "never-checked-disable-iff"` and `vacuity.kind: "disable-iff-never-enabled"`, implication or not. `detail` names the condition, the declaration or pin that holds it true, and the declaration to write (`--reset rst_n=low`). `determinism` is `reproducible`. The note stays. No engine question is asked for it, so it costs no time.
- **No `violated` row changes, and no `holds` whose antecedent is reachable changes.** A row without an implication is not asked the antecedent question; under a never-enabled `disable iff` it is withheld as above.
- **A run takes longer**: one more question per `holds` implication, of the assertion's own shape, answered by the exact engine under the per-property budget. Not yet measured on a large design.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | rows of an IP whose antecedent the lift cannot raise turn `unknown`. On OpenTitan lifts the sparse-FSM fault flags are synthesis constants, so the FSM countermeasure chains (`FpvSecCm…FsmCheck_A`) are expected to turn `unknown` without a fault posture; a lane that counts `holds`, or runs `--expect-all-hold` / `--fail-on unknown`, will fail on them | re-record the lane's expected verdicts on a build with this change; treat `vacuous-antecedent` as "this row checks nothing here", not as a budget stop; run those rows under `--fault-model sec-cm` to ask them under a fault |
| **monono** | a guarantee that is an SVA implication over an antecedent the model cannot reach turns `unknown`. `@mununu_guarantee` and `@mununu_template` rows are not asked and do not change | re-run the suite; a row that turns `unknown` is a guarantee that was checking nothing: fix its environment (reset, pins, assumptions) or the antecedent |
| **mununu-ui** | none: it has no view of this report | none |
| **rosf**, **monono**, any caller that guesses a reset's active level from its name (#1426) | a run with the wrong level declared used to pass every assertion under `disable iff (<reset>)`; those rows are now `unknown`, `never-checked-disable-iff`, and a gate on `holds` fails | read `bottom_reason.detail`: it names the declaration to write. Declare the other level and run again; do not retry the same run |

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

# the rows that were never checked, with what to change
mununu sv verify-auto dut.sv --top dut --reset rst_n=high --json \
  | jq '.properties[] | select(.bottom_reason.kind == "never-checked-disable-iff")
        | {name, detail: .bottom_reason.detail}'
```

The JSON shape is unchanged (no field added or removed); the schema's descriptions of `bottom_reason.kind` and `vacuity.kind` list the new value and the new reading.

## Provenance

- **Issues:** #1411 (the unreachable antecedent), #1426 (the never-enabled `disable iff`).
- **Class:** `vacuous-pass` in [`docs/defect-classes.md`](../defect-classes.md), with the cases this change covers and those it leaves open.
- **Rule:** a property whose antecedent is unreachable is reported `unknown` with that reason, never `holds` (maintainer, 2026-12-29). #1426 applies it to a property the run never checks.
- **Tests:** `x1411_only_a_holds_over_an_unreachable_antecedent_is_withheld`, `x1411_the_vacuity_question_is_the_assertion_with_a_false_consequent`, `x1411_a_pass_over_an_unreachable_antecedent_is_reported_unknown_with_the_reason`; end to end `e2e_x1411_an_assertion_whose_antecedent_is_unreachable_is_not_reported_holds`. For #1426: `x1426_every_source_of_a_pass_that_says_nothing_is_withheld_or_named_as_kept`, `x1426_a_property_under_a_never_enabled_disable_is_listed_with_its_remedy`, `x1426_a_holds_under_a_never_enabled_disable_is_reported_unknown_with_the_reason`; end to end `e2e_x1426_an_assertion_under_a_never_enabled_disable_is_not_reported_holds` (image only, not yet run).
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- A `holds` that is vacuous for another reason keeps its verdict: a `holds` under contradictory `assume` statements that is no implication (it keeps the `assumptions-contradictory` caveat), a recoverability guarantee with `vacuity.kind` `invariant-target` or `witness-refuted`, an assertion with no implication under a `disable iff` that is always true for a reason the run's set-up does not show (a signal the design never lowers).
- `sv verify-recoverability` under a reset held active is unchanged (#1410, item 3).
- `p and q` is withheld only when no member's antecedent can match.
- `btor2 verify` and `verify` projects take the formula as written and are unchanged.
- Rows taken from `--resume-from` are not asked.

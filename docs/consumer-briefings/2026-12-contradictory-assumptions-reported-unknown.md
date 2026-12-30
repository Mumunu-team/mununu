# Consumer briefing: a `holds` under contradictory assumptions is `unknown` (2026-12)

> Source of truth: [`finish_assumptions`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`withheld_reason`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who gates on `sv verify-auto` (CLI or `POST /api/v1/sv/verify-auto`) over a design that carries SVA `assume` statements, and anyone who reads `sv mutate` or a `verify` project with `sv-yosys` sources over such a design.

## TL;DR

- **Verdict change (bugfix, mununu#1449).** `sv verify-auto` applies the design's `assume` statements as preconditions (the default, `--assumes precondition`) and checks that some run keeps them all. When none does (`assumptions.consistency: "contradictory"`), a property the engines answered `holds` for under those assumptions used to be reported `holds`, `verdict.strict_outcome: "holds"`, exit `0`, beside a note that said the pass was vacuous. It is now `unknown` with `bottom_reason.kind: "contradictory-assumptions"` and `vacuity.kind: "assumptions-contradictory"`; `verdict.outcome` and `verdict.strict_outcome` are `unknown`, and the exit code is the one of any undecided run: `3` under `--strict` (it was `0`), and under `--fail-on unknown`; `0` by default, as before, so a gate that reads only the default exit code must read `verdict.outcome`.
- **The rule** (maintainer, 2026-12-30): a `holds` under assumptions the tool has found contradictory is `unknown` with the reason, on every surface, as for the other sources of a pass that says nothing about the design (`vacuous-antecedent`, `never-checked-disable-iff`, `held-in-reset`).
- **What counts as contradictory:** every run of the design, as the run is set up, eventually breaks an applied assumption. The assumptions may contradict each other (`assume property (req && !req)`), the declared reset (`assume property (!rst_n)` under `--reset rst_n=low`), a pin (`assume property (req)` under `--pin req=0`), or the design from some cycle on (`assume property (!phase)` on a `phase` that toggles).
- **New values:** `bottom_reason.kind` `contradictory-assumptions` (`determinism: "reproducible"`: do not retry); `vacuity.kind` `assumptions-contradictory`. The note kind `assumptions-contradictory` stays, one per withheld row, with a new summary (`<row>: the engines' HOLDS is withheld (reported unknown) — the assumptions admit no run`); each withheld row also gets the `vacuous-guarantee` note every withheld pass gets. The summary of the `assumptions` note now ends "so a HOLDS under them is vacuous and is reported unknown".
- **Unchanged:** a `violated`; a row not judged under the assumptions (`assumes=ignore`, or listed in `assumptions.unguarded`), which keeps its `holds` and no longer gets the `assumptions-contradictory` note; every verdict when the assumptions are `consistent`, or when the consistency check did not decide (`consistency: "unknown"`).
- **A resumed run (`--resume-from`)** now reads the consistency the killed run decided; it used to report `consistency: "unknown"` and keep the `holds`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a lane over RTL whose `assume` statements contradict each other, the declared reset or a pin passed on `holds`; it is now `unknown` and the gate fails. A lane with satisfiable assumptions: nothing | read `bottom_reason.kind`; on `contradictory-assumptions` run once with `--assumes check` to see which assumption fails, and correct the assumption or the reset declaration. Do not retry |
| **monono** | `@mununu_guarantee` rows of a design with contradictory `assume` statements turn `unknown`. Templates over designs with no `assume`: nothing | if the engine pin moves to a build with this change, re-record any row that was `holds` beside `assumptions.consistency: "contradictory"` |
| **mununu-ui** | none: the SVA panel shows the row's outcome and reason as the API reports them; the two new kind values are strings in existing fields | nothing |
| any caller of the HTTP API | `POST /api/v1/sv/verify-auto`: the rows and the `verdict` object as above; `POST /api/v1/sv/mutate` and `POST /api/v1/verify` read the same rows | treat `contradictory-assumptions` as a defect of the verification set-up, not of the design |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | No shape change; the UI does not branch on the new values. |

## How to read it

```bash
# the rows withheld for this reason
mununu sv verify-auto dut.sv --reset rst_n=low --json \
  | jq '.properties[] | select(.bottom_reason.kind == "contradictory-assumptions") | {name, outcome, why: .bottom_reason.detail}'

# which assumption fails, and at which cycle
mununu sv verify-auto dut.sv --reset rst_n=low --assumes check

# the properties without the assumptions
mununu sv verify-auto dut.sv --reset rst_n=low --assumes ignore
```

## Schema

- `sv-verify-auto-response.schema.json`: the descriptions of `bottom_reason.kind`, `vacuity.kind` and `assumptions.consistency` list the new values; no shape change.

## Provenance

- **Issue:** #1449, the maintainer's ruling of 2026-12-30 on it (the ruling of 2026-12-29 on a vacuous pass, applied to a further source).
- **Class:** `vacuous-pass` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engine:** the consistency is one more property of the run, `AF ¬ok` over the assumption monitor, decided by the engines that decide the run's own rows (the portfolio's exact-symbolic ROBDD fixpoint and its liveness lanes, or the one engine `--engine` names) on the model with the declared reset and the pins applied. The withholding itself asks no engine anything.
- **Tests:** `x1449_a_holds_under_contradictory_assumptions_is_withheld_and_nothing_else_is`, `x1449_a_resumed_holds_under_contradictory_assumptions_is_withheld`, `x1426_every_source_of_a_pass_that_says_nothing_is_withheld_or_named_as_kept` and `x1411_only_a_holds_over_an_unreachable_antecedent_is_withheld` (every `vacuity.kind` × every outcome); end to end `e2e_x1449_a_holds_under_contradictory_assumptions_is_unknown` and `e2e_assumes_are_applied_as_preconditions` (image only).
- **Measured** (2026-12-30, the linux release build of the commit that carries the change, `76699104`, against the build the issue was found on, `4b8618e6`, in a container with the SystemVerilog front end, 25 runs each under `--strict`). 8 runs went from `holds` / `holds`, exit `0`, to `unknown` / `unknown`, exit `3`, with `contradictory-assumptions`: the issue's three designs, and assumptions that contradict each other, a pin, the design after the first cycle, the same with no reset declared, and under `--engine exact-symbolic`. 2 runs stayed `violated` at run level with their `holds` row now `unknown`: beside two `violated` covers, and beside a `violated` assertion, where a `cover` reached before the assumptions die also went from `holds` to `unknown`. 14 runs are unchanged: a legitimate assumption (`holds`, 2 designs), the same assumption without the pin that contradicts it (`violated`), the antecedent case of #1411 (`unknown`), `--assumes check` and `--assumes ignore` (`violated`), and the unchecked restrictions listed below with their controls (a never-true BTOR2 `constraint`: `holds` on `btor2 verify` and `btor2 verify-recoverability`; a `--fairness` atom that never recurs: `holds` on `btor2 verify-liveness` and `sv verify-liveness`). 1 run (`sv mutate`) has no before: both of its runs report the row `unknown` and nothing flips. The image test was not run as a test on this host.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **A `violated` under contradictory assumptions is reported as answered.** One is possible: a property is judged on the prefixes along which the assumptions have held so far, so assumptions that can be kept for some cycles leave real prefixes on which an assertion fails. A `cover` (or an `EF` row) that is `violated` there says only that nothing is reachable under the assumptions, which says nothing about the design: read it with `assumptions.consistency`.
- **A `cover` that is reached before the assumptions die** is withheld like every other `holds` judged under them, although its witness is a real prefix.
- **`consistency: "unknown"`** (the check did not decide) leaves every verdict as answered.
- **Other restrictions are not checked for leaving a run:** a BTOR2 `constraint` that is never true (`btor2 verify`, `btor2 verify-recoverability`, `btor2 verify-liveness`), a `--fairness` atom that never recurs (`btor2 verify-liveness`, `sv verify-liveness`), a `@mununu_assume GF` atom on `sv verify-auto`, an unsatisfiable assumption of `context synth`. Each still gives `holds` (or realizable) with nothing said. `sv verify-liveness` and `sv verify-recoverability` do not apply the design's `assume` statements at all.
- `sv mutate` compares the rows of two runs: with contradictory assumptions both runs are now `unknown` on the rows that were vacuous `holds`, and the report still does not say why.

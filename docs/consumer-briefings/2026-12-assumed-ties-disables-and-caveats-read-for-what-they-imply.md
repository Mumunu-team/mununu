# Consumer briefing: ties, `disable iff` and caveats are read for what they imply (2026-12)

> Source of truth: [`implied_tie`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`check_disables_by_reachability`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`flag_contradictory_assumptions`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

**Audience:** anyone who gates on `sv verify-auto` (CLI or `POST /api/v1/sv/verify-auto`) over a design with SVA `assume` statements or `disable iff`; anyone who gates with `--strict` or reads `verdict.strict_outcome` on any verdict verb over a design lifted with `--merge-clock-domains`, a cut point or a black box; anyone who reads `sv mutate` or a `verify` project with `sv-yosys` sources.

## TL;DR

Four verdict changes, all bugfixes. Three withhold a `holds` that said nothing about the design; one gives back an answer that was withheld wrongly.

- **A reset the assumptions tie is read whatever the way it is written (mununu#1464).** `assume property (rst_n |-> 1'b0)`, `1'b1 |-> !rst_n`, `!rst_n || !rst_n`, an assumption on a wire or a register that follows the input, `rst_n == en` beside `!en`, `!rst_n || go` beside `--pin go=0`: each ties `rst_n` as `assume property (!rst_n)` does. Held active, a `holds` under it was reported `holds`; it is now `unknown` with `bottom_reason.kind: "held-in-reset"`. Held inactive with no `--reset`, the report now carries `reset-tied-not-declared` and `verdict.strict_outcome` of a `holds` is `unknown`. Only the bare forms were read before (mununu#1450).
- **A `disable iff` that leaves nothing checked is decided by reachability (mununu#1465).** A `holds` under a `disable iff` whose condition no reachable cycle has false (a register that never changes, a tautology, an applied `assume`), or whose condition is true exactly where the assertion could fail (`disable iff (st == 3)` on `st != 3`), was `holds`; it is now `unknown` with `bottom_reason.kind: "never-checked-disable-iff"`. Only a condition over an input the run holds was read before (mununu#1426).
- **A `holds` beside a caveat that says it does not transfer is a strict `unknown` (mununu#1467).** On every verdict verb: with a merged-clock caveat (`clock-domains-merged` and the four clock-root notes) or `memory-past-the-end` in the report, `verdict.strict_outcome` of a `holds` is `unknown`, `verdict.strict_reason` is the caveat, and `--strict` exits `3` (it was `0`). With a cut caveat (`control-slice`, `blackbox-cut`, `dropped-immediate-assume`) the same for a pass that needs a run to exist (a `cover`, recoverability, a game); a pass about every run keeps its strict `holds`. `outcome` and the default exit code do not move.
- **Under contradictory assumptions, an answer is read by what it rests on (mununu#1455).** A `cover` reached before the assumptions break was reported `unknown`; it is `holds` again, with an `assumptions-contradictory` note that says the answer stands. A `cover` that is not reached, and a `violated` of a property that is not a universal safety assertion, were `violated`; they are now `unknown` with `bottom_reason.kind: "contradictory-assumptions"`. A `violated` universal safety assertion is unchanged.
- **A check that cannot decide withholds.** When the question of mununu#1464 or mununu#1465 gets no answer (a budget, a cone the exact engine does not take), the `holds` is not kept: the row is `unknown` with the same `bottom_reason.kind`, and its detail says the question was not decided. For a disable, the detail starts `NOT SHOWN TO BE CHECKED` and names `MUNUNU_PROPERTY_BUDGET_MS`. How often this happens on large designs is not measured yet: see "Not covered here".
- **New field:** `verdict.counterexample_model`, present only on a `violated` beside a merged-clock caveat, value `"merged-clock-model"`: the counterexample is a run of the model in which every clock ticks together. The text surfaces say so on the `verdict:` line.
- **No new `bottom_reason.kind`, `vacuity.kind` or note kind.** The existing values cover more cases; their details have new wordings.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a lane whose `assume` statements tie the reset in a form other than the bare one, or whose assertions stand under a `disable iff` that is never false, passed on `holds` and now fails on `unknown`. A lane lifted with `--merge-clock-domains` that gates with `--strict` now exits `3` on a `holds`. A lane with a `cover` under assumptions that later break gets its `holds` back | read `bottom_reason.kind` and `verdict.strict_reason`; correct the assumption, the reset declaration or the `disable iff`. Do not retry. A `NOT SHOWN TO BE CHECKED` row may decide under a larger `MUNUNU_PROPERTY_BUDGET_MS`; if it does not, report it |
| **monono** | `@mununu_guarantee` rows are not asked the new questions; the SVA rows of the same run are. A run under merged clocks read by `verdict.strict_outcome` turns `unknown` | if the engine pin moves to a build with this change, re-record any SVA row that was `holds` under a `disable iff` or beside an `assume` that names the reset |
| **mununu-ui** | none: the SVA panel shows the row's outcome and reason as the API reports them; `verdict.counterexample_model` is a new optional string it does not read | nothing |
| any caller of the HTTP API | `POST /api/v1/sv/verify-auto`: the rows as above. Every verdict route: `verdict.strict_outcome`, `verdict.strict_reason`, and the optional `verdict.counterexample_model`. `POST /api/v1/sv/mutate` and `POST /api/v1/verify` read the rows of `sv verify-auto` | a client that validates `verdict` against a closed schema must take the new optional member |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | One optional member is added; the UI does not read it. |

## How to read it

```bash
# rows withheld because a disable leaves nothing checked, or the run is held in reset
mununu sv verify-auto dut.sv --reset rst_n=low --json \
  | jq '.properties[] | select(.bottom_reason.kind == "never-checked-disable-iff" or .bottom_reason.kind == "held-in-reset") | {name, why: .bottom_reason.detail}'

# the strict reading and its reason, any verdict verb
mununu sv verify-auto dut.sv --merge-clock-domains --json | jq '.verdict | {outcome, strict_outcome, strict_reason, counterexample_model}'

# as a gate: exit 3 on a `holds` the caveat says does not transfer
mununu --strict sv verify-auto dut.sv --merge-clock-domains
```

## Schema

- `run-verdict.schema.json` and every response schema that embeds the object: one new optional member, `counterexample_model` (string).
- `sv-verify-auto-response.schema.json`: the descriptions of `bottom_reason.kind`, `vacuity.kind` and `assumptions.consistency` say what the existing values now cover; no shape change there.

## Provenance

- **Issues:** #1464, #1465, #1467, and the maintainer's ruling of 2026-12-30 recorded on the pull request #1455.
- **Classes:** `vacuous-pass` and `run-result-read-from-parts` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engines:** the tie and the disable questions are asked of `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint) under the per-property budget, as a decider of the vacuity fact and never of a row; the three-valued simulation that already reads a tie is the filter that says which inputs are worth a question. The reading under contradictory assumptions and the strict reading ask no engine anything.
- **Tests:** `x1464_a_reset_the_assumptions_tie_is_read_whatever_the_way_it_is_written`, `x1465_a_disable_true_wherever_the_assertion_could_fail_is_withheld_by_reachability`, `x1455_under_contradictory_assumptions_an_answer_with_a_prefix_witness_is_kept` (`adapter/slang/verify_auto.rs`, on hand-written BTOR2 models), `x1467_a_holds_under_a_caveat_that_says_it_does_not_transfer_is_a_strict_unknown` (`run_verdict.rs`, every verb × every caveat kind).
- **Measured:** at the BTOR2 seam only, by the tests above. The end-to-end tests on SystemVerilog sources are written and were not run: they need the image with the SystemVerilog front end.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **A `disable iff` that is false at some reachable cycle and true from some cycle on** (`disable iff (seen_q)`, set one cycle after the start and never cleared) keeps its `holds`: the assertion is checked at the first cycle only. No rule says how many enabled cycles a pass needs.
- **Over-withholding by a question that is not answered.** A design whose disable condition or assumptions have a cone the exact engine does not take (past its width, a memory it does not read) now gets `unknown` where it had `holds`. The rate on real designs is not measured.
- **An assertion under a `disable iff` whose body is true at every state by itself** is withheld by the second question of mununu#1465, whatever the disable.
- **An assumption that ties the reset from some cycle on** (`started |-> rst_n`) writes no `reset-tied-not-declared` note: the first cycles can reset.
- **A `verify` project** whose sources carry a cut note is not read by the strict rule of mununu#1467.
- `sv verify-liveness` and `sv verify-recoverability` do not apply the design's `assume` statements, so nothing here reaches them except the strict reading.

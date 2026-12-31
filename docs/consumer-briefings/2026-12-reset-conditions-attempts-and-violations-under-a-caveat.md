# Consumer briefing: reset conditions, `disable iff` attempts, and a `violated` under a caveat (2026-12)

> Source of truth: [`load_condition_sites`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`declared_resets_that_load_nothing`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`check_disables_by_reachability`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

**Audience:** anyone who gates on `sv verify-auto` (CLI or `POST /api/v1/sv/verify-auto`) over a design with SVA `assume` statements, `disable iff`, `--pin` or `--cutpoint`; anyone who gates with `--strict` or reads `verdict.strict_outcome` on an RTL verdict verb; anyone who reads `sv mutate` or a `verify` project with `sv-yosys` sources; anyone who parses the `assumptions` note.

## TL;DR

Verdict changes from the rulings of 2026-12-31 on mununu#1464, #1465, #1484 and #1486. Some withhold a `holds` that said nothing about the design, one makes a `violated` a strict `unknown`, and two give back a verdict that was withheld wrongly.

- **The tie of a reset is asked of the condition that loads the registers (mununu#1464).** A reset that is a bit of a vector (`if (!rc[0])`), a reduction, a decoded field or a condition that reads a register, held active by an `assume` or by the `--pin` of an input wider than one bit: a `holds` was reported `holds`; it is now `unknown` with `bottom_reason.kind: "held-in-reset"`. Held inactive with a register left at a start value the reset would replace: the report now carries `reset-tied-not-declared`, and `verdict.strict_outcome` of a `holds` is `unknown`. The same for an assumption on a register with no initializer (`rq <= rst_n;` beside `assume property (rq)`) and for `assume property ($stable(rst_n))`, which were missed.
- **A question that is not answered has a time limit and a reason.** Each question about a tie or a `disable iff` stops at the rescue slice (`MUNUNU_RESCUE_SLICE_MS`, 60 s by default). The row is then `unknown`, and its reason says the question was stopped and which variable moves the limit. A run that gave no output for minutes on such a question now ends.
- **A `disable iff` is judged by whether an attempt can complete (mununu#1465).** `disable iff (tog) go |=> st != 3` with `tog` toggling at every clock has an enabled cycle, and no attempt has two in a row: it was `holds`, it is now `unknown` with `bottom_reason.kind: "never-checked-disable-iff"` (detail "NO ATTEMPT COMPLETES"). The reason of a body that cannot fail where it is enabled now says exactly that.
- **An assertion enabled only in a bounded prefix stays `holds`, with a note (mununu#1465).** New note kind `disable-iff-enabled-in-a-prefix` (a scope caveat, `property` set): it says in how many cycles at the start of a run the assertion is enabled. The strict reading stays `holds`.
- **A `violated` beside a caveat that says the model has more runs than the design is a strict `unknown` (mununu#1484).** With `control-slice` (`--cutpoint`), `blackbox-cut`, `dropped-immediate-assume` or the new `dropped-assume` in the report, `verdict.strict_outcome` of a `violated` is `unknown` on the RTL verbs, and `--strict` exits `3` (it was `2`). `outcome` and the default exit code do not move. A `cover` or `EF` that was not reached stays a strict `violated`.
- **An `assume` that was not applied is a caveat (mununu#1484).** New note kind `dropped-assume` (a soundness caveat) when `sv verify-auto` was asked to apply the design's concurrent `assume` statements and could not apply one. The `assumptions` note names it, and no longer says "applied … (consistency: consistent)" for a run in which one was not applied or in which the assumptions tie the reset. The doubled prefix `assumptions: assumptions:` in the text output is gone.
- **A pin that selects a mode is not a reset (mununu#1486).** Beside a declared reset, a `--pin` on a functional input (`--pin load=0`, `--pin en=0`) was read as `reset-tied-not-declared` (strict `unknown`) or `held-in-reset` (`unknown`). It no longer is when the declared reset brings the register to its start value, or when the registers the property depends on still move.
- **A declared reset that resets nothing is said (mununu#1486).** New note kind `declared-reset-loads-nothing` (a scope caveat) on `sv verify-auto` and the recoverability verbs when no register is loaded at the active level of a `--reset` input; a reset declared at the wrong level gets the same note, which names the declaration to write. The verdict and its strict reading are unchanged.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a lane whose reset is a field of a control vector, tied by an `assume` or a `--pin`, passed on `holds` and now fails on `unknown`. A lane that gates with `--strict` on a design with `--cutpoint` or an unapplied `assume` and expected exit `2` on a `violated` now gets `3`. A lane with a declared reset and a mode pin that was a strict `unknown` is a strict `holds` again | read `bottom_reason.kind`, `verdict.strict_reason` and the new note kinds. Do not retry an `unknown` whose reason says the question was stopped at its time limit without raising `MUNUNU_RESCUE_SLICE_MS` |
| **monono** | `@mununu_guarantee` rows are not asked the tie or the disable questions; the SVA rows of the same run are. The strict reading of a `violated` under a cut applies to every row | if the engine pin moves to a build with this change, re-record SVA rows under a `disable iff` and rows of runs with `--cutpoint` read by `strict_outcome` |
| **mununu-ui** | none: the SVA panel shows the row's outcome, reason and notes as the API reports them | nothing |
| any caller of the HTTP API | `POST /api/v1/sv/verify-auto`: the rows and notes as above. Every RTL verdict route: `verdict.strict_outcome` and `verdict.strict_reason` of a `violated` under a cut caveat. `POST /api/v1/sv/verify-recoverability` and `POST /api/v1/btor2/verify-recoverability`: the `declared-reset-loads-nothing` note in `lift_notes`, and a wide pin that holds the design in reset is now `unknown` with `held-in-reset` | a client that keys on note kinds takes three new ones; no shape change |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | No shape change; the UI reads no note kind. |

## How to read it

```bash
# the three new note kinds, and the two that now cover more cases
mununu sv verify-auto dut.sv --reset rst_n=low --json \
  | jq '.notes[] | select(.kind | IN("dropped-assume", "declared-reset-loads-nothing", "disable-iff-enabled-in-a-prefix", "held-in-reset", "reset-tied-not-declared")) | {kind, summary}'

# a violated found with a cut point: the default reading and the strict one
mununu sv verify-auto dut.sv --reset rst_n=low --cutpoint u_core.busy --json | jq '.verdict | {outcome, strict_outcome, strict_reason}'

# a question that was stopped: the reason names the limit
MUNUNU_RESCUE_SLICE_MS=300000 mununu sv verify-auto dut.sv --json | jq '.properties[] | select(.outcome == "unknown") | .bottom_reason'
```

## Schema

- No shape change in any response schema.
- New note kinds: `dropped-assume` (soundness caveat), `declared-reset-loads-nothing` (scope caveat), `disable-iff-enabled-in-a-prefix` (scope caveat, with `property`).
- The summary of the `assumptions` note has new wordings: it names the assumptions that were not applied, and says "some run keeps them, and they tie the reset" in place of "consistency: consistent" when a `held-in-reset` or `reset-tied-not-declared` note of the run names an assumption.
- The notes `held-in-reset` and `reset-tied-not-declared` have a second form, for a tie that is a condition and no one-bit input: it names the condition by the registers it loads and the signals it reads.
- A pinned input wider than one bit with a value of 2 or more keeps its name in the BTOR2 that `MUNUNU_SHADOW_BTOR2_DUMP` writes (`constd <sort> <value> <name>`).

## Provenance

- **Issues:** #1464, #1465, #1484, #1486, and the maintainer's rulings of 2026-12-31 recorded on them.
- **Classes:** `vacuous-pass` and `run-result-read-from-parts` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engines:** the conditions are found by reading the BTOR2 next-state functions, and a condition fixed by pins by the three-valued simulation (no search). The tie questions and the `disable iff` questions are asked of `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint), each under the per-property budget and the rescue slice, as a decider of the vacuity fact and never of a row. The strict reading and the declared-reset note ask no engine anything.
- **Tests:** `x1464_the_conditions_that_load_the_registers`, `x1464_a_reset_condition_a_pinned_wide_input_fixes_is_a_tie`, `x1486_a_declared_reset_under_which_no_register_is_loaded_is_said`, `x1486_a_pin_that_selects_a_mode_is_not_a_reset` (`adapter/btor2/held_in_reset.rs`); `x1464_the_tie_is_asked_of_the_condition_that_loads_the_registers`, `x1465_a_disable_true_wherever_the_assertion_could_fail_is_withheld_by_reachability`, `x1484_an_assumption_that_was_not_applied_is_a_caveat_and_the_summary_names_it` (`adapter/slang/verify_auto.rs`, on hand-written BTOR2 models); `x1484_a_violated_on_a_model_with_more_runs_than_the_design_is_a_strict_unknown` (`run_verdict.rs`, every verb × every caveat kind).
- **Measured:** at the BTOR2 seam only, by the tests above. The end-to-end test on SystemVerilog sources (`e2e_round6_the_reset_condition_the_attempt_and_the_dropped_assumption`) is written and was not run: it needs the image with the SystemVerilog front end.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **A `disable iff` on a register that is set in the cycle of the failure** (`disable iff (lk_q)`, `lk_q` true exactly when the property's failure state is reached) keeps its `holds`. No question tells it from a reset or a flush that masks a failure by design.
- **`disable iff (started)` under a declared reset**, with `started` set at the first clock whatever the reset: the run starts from the state the reset leaves, where the flag is already set, so the row is `unknown` (`never-checked-disable-iff`), and its reason says this. The bounded-prefix note is given for the cycles of the run as it is started.
- **A reset condition that is constant on the states the run reaches with no assumption and no wide pin involved** (`--pin rst_n=0` under `if (!(rst_n | never))`) is not found.
- **A reset over several bits cannot be declared.** `--reset` takes the name of a one-bit input; the notes say so.
- **With no reset declared**, a pin that selects a mode and a pin that ties a reset are not told apart; the readings are as before.
- **`--assumes ignore`** is a request, not a caveat: a `violated` under it is a strict `violated`.
- **The strict reading beside `declared-reset-loads-nothing`** is unchanged: a `holds` on a run in which a functional input was declared as a reset stays a strict `holds`, with the note.
- **Over-withholding by a question that is not answered** is bounded in time now, not in frequency: the rate on real designs is not measured.

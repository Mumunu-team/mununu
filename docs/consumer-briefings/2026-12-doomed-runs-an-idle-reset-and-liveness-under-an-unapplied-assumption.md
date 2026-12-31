# Consumer briefing: doomed runs, a reset that resets nothing, and liveness verdicts beside an unapplied assumption (2026-12)

> Source of truth: [`relativize`](../../crates/mununu-core/src/adapter/slang/assume_guarantee.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) + [`request_notes`](../../crates/mununu-core/src/adapter/liveness_rescue.rs) + [`check_disables_by_reachability`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who asks whether a design can recover (`sv` / `btor2 verify-recoverability`, the `AG EF` companions of `sv verify-auto`, `sv check-fsm`) under an `assume` statement or a BTOR2 `constraint`; anyone who gates with `--strict` or reads `verdict.strict_outcome`; anyone who runs `sv verify-liveness` or `btor2 verify-liveness`.

## TL;DR

- **Recovery is asked on the runs that can keep the assumptions (mununu#1498).** An assumption that breaks some cycles after the choice that dooms it was still read as kept in between. A recovery that is possible only by such a choice was `holds`, and is now `violated`; a design that is stuck only after such a choice was `violated`, and is now `holds`. It moves when the break comes two cycles after the choice or later. Safety assertions, `cover` and response rows are unchanged.
- **BTOR2 `constraint` lines are read the same way.** `btor2 verify-recoverability` and the FSM inventory gave a verdict on states no run that keeps the constraints visits. With constraints no run keeps, the answer is `unknown` and the reason says so. The predicate-cube ladder does not carry constraints and now declines such a model, so a large constrained model can become `unknown`.
- **An `EF AG` row could be `violated` though the design has the run.** The input of the first cycle was read as chosen against the property. It is now `holds` where some first input leads to the run.
- **A `holds` beside `declared-reset-loads-nothing` is a strict `unknown`.** `outcome` does not move; `verdict.strict_outcome` does, with the note as the reason, and `--strict` exits `3` (it was `0`). The note is also given now when the run has an applied assumption or a `$past`, where it was missing.
- **`sv verify-liveness` keeps a `holds` proved without an assumption.** An `assume` that cannot be applied withheld both answers. A property about every run that is proved without the assumption is `holds`, with a note that says the proof did not use it; a `violated` is still withheld. `sv verify-recoverability` and `sv check-fsm` keep withholding both.
- **A liveness `violated` that starts from a register with no start value is a strict `unknown`** (`sv` and `btor2 verify-liveness`, every form), with the notes the other verbs give: `free-start-values` and `property-reads-free-start`.
- **A masked failure is said.** New informational note `disable-iff-masks-failures` on `sv verify-auto`: the assertion holds, its condition is false in reachable cycles, and every one of them is disabled. The row and its strict reading stay `holds`.
- The `held-in-reset` note no longer names a divider that has nothing to do with the register that waits.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a recovery lane under an `assume` can move in either direction. A lane with a `--reset` on an input that resets nothing fails under `--strict`. A liveness lane that was `unknown` for an unapplied `assume` can be `holds`; one that was `violated` from a power-up state is a strict `unknown` | read `verdict.strict_reason`; re-record recovery verdicts taken under an assumption that reads a registered copy of an input |
| **monono** | `AG EF` and `EF AG` rows of a run with applied assumptions, as above | if the engine pin moves to a build with this change, re-record those rows |
| **mununu-ui** | none: the SVA panel shows outcome, reason and notes as the API reports them | nothing |
| any caller of the HTTP API | the same verdicts and notes on `POST /api/v1/sv/verify-auto`, `/sv/verify-recoverability`, `/sv/verify-liveness`, `/btor2/verify-recoverability` and the three `/btor2/verify-liveness` forms | a client that keys on note kinds takes one new kind; no shape change |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | No shape change; the UI reads no note kind. |

## How to read it

```bash
# recovery under the design's assumptions
mununu sv verify-recoverability dut.sv --reset rst_n=low --target "st_q == 0" --json | jq '.verdict | {outcome, strict_outcome, strict_reason}'

# the assertions whose failures are all disabled
mununu sv verify-auto dut.sv --reset rst_n=low --json | jq '.notes[] | select(.kind == "disable-iff-masks-failures") | {property, summary}'
```

## Schema

- No shape change in any response schema.
- New note kind: `disable-iff-masks-failures` (info, with `property`; in `notes`, not in `verdict.notes`).
- `free-start-values` and `property-reads-free-start` appear on the liveness verbs.

## Provenance

- **Issues:** #1498, and the maintainer's rulings of 2026-12-31 on #1486, #1476, #1465 and #1410.
- **Classes:** `doomed-prefix-read-as-a-run` (new), `cover-body-path-quantifier`, `vacuous-pass` and `note-explains-another-cause` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engines:** `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint) decides the recovery questions and the question behind the new note; the predicate-cube ladder abstains on a constrained model. The other changes ask no engine anything.
- **Tests:** `x1498_a_state_that_can_no_longer_keep_an_assumption_is_on_no_run`, `an_existential_property_reads_the_sampled_cycle0_input_existentially`, `x1476_a_liveness_holds_proved_without_an_assumption_is_kept_and_a_violated_is_not`, `x1410_a_liveness_violated_from_a_free_start_is_a_strict_unknown_on_every_form`, `x1465_a_failure_the_disable_masks_on_every_run_is_noted`.
- **Measured:** on SystemVerilog lifts with a dry-run build, the build before this change beside it: a recovery that dooms the run, with the break 2 cycles after the choice, `holds` before and `violated` after; a design stuck only after such a choice, with 2, 3 and 5 cycles, `violated` before and `holds` after; no verdict moved with 0 and 1.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **`btor2 game` on a model with `constraint` lines** was not examined.
- **`sv verify-liveness` does not say that an applied assumption holds the design in reset.** Its `holds` is a strict `unknown` anyway.
- **`btor2 verify-justice`** does not name registers with no start value.
- **An assumption that is more than a tie** is still not applied by `sv check-fsm` and by `sv verify-liveness`; the note says so.
- This supersedes two lines of [the briefing of the previous round](2026-12-reset-conditions-attempts-and-violations-under-a-caveat.md): the strict reading beside `declared-reset-loads-nothing`, and the masked failure that no question told.

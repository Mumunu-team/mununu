# Consumer briefing: `verdict.strict_outcome`, and a run held in reset is `unknown` (2026-12)

> Source of truth: [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) + [`held_in_reset`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`gate_code`](../../crates/mununu-cli/src/main.rs) — surface: CLI+API

**Audience:** anyone who gates on an RTL verdict of mununu (`sv verify-auto`, `sv verify-recoverability`, `sv verify-liveness`, the `btor2` property verbs; CLI or HTTP), anyone who passes `--strict` or sets `MUNUNU_STRICT`, and anyone who reads the response of `POST /api/v1/context/synth`.

## TL;DR

- **The reset is declared, never inferred.** `--reset SIGNAL=low|high` (API `resets`), the level at which the reset is ACTIVE, read from the reset branch of the RTL (`if (!rst_n)` is `low`), not from the signal's name. **`sv verify-auto` does not take the reset from `disable iff`**: that inference was removed on 2026-12-18 (mununu#1337, briefed in [`2026-12-default-disable-iff-is-read.md`](2026-12-default-disable-iff-is-read.md)); a caller that relied on it and passes no `--reset` runs with the reset free. This briefing says what that run's results mean.
- **New, always present: `verdict.strict_outcome`**, and `verdict.strict_reason` when it differs from `verdict.outcome`. It differs only on an RTL run with **no reset declared**: a `holds` of a property that is not a universal safety assertion ("at every reachable state, P") is `unknown`, and so is a `violated` that every violated property can only start from a register with no start value. A universal safety assertion that holds stays `holds`.
- **`--strict` / `MUNUNU_STRICT=1` now exit by `strict_outcome`.** A gate that ran `--strict sv verify-recoverability` with no `--reset` and passed on `holds` now exits `3`, and stderr says to declare the reset. `--strict sv verify-liveness` (and the `btor2` liveness verbs) can no longer exit `0`: those verbs take no reset declaration. `outcome` and the default exit codes are unchanged.
- **On every surface, default included: a run that holds the design in reset is `unknown`, not `holds`.** A reset declared with the wrong level (`--reset rst_n=high` on an active-low reset) or pinned active (`--pin rst_n=0`) used to give `holds` on `sv verify-recoverability` / `btor2 verify-recoverability`; it is now `outcome: "unknown"` with a `held-in-reset` note, whose summary is `verdict.reason`. On `sv verify-auto` an assertion with no `disable iff` that held on such a run is `unknown` with `bottom_reason.kind: "held-in-reset"`. A `violated` is never withheld.
- **New values:** note kind `held-in-reset` (level `soundness-caveat`); `bottom_reason.kind` and `vacuity.kind` `held-in-reset` on `sv verify-auto` rows (`determinism: "reproducible"`: do not retry).
- **`POST /api/v1/context/synth` and `context synth --json` gain a top-level `notes` list** (typed: `kind`, `level`, `summary`, `detail`), omitted when empty: `no-controllable-step` on an unrealizable answer whose formula restricts no controllable move, `may-disable-all` when the synthesis ran under that option. `verdict.notes` carries them. The texts in `diagnostics.messages` are unchanged.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | lanes that pass `--reset` with the design's level: nothing. A lane with no `--reset`: `outcome` and the default exit are unchanged, `strict_outcome` is `unknown` for recoverability, liveness and `cover` rows, and a `--strict` gate fails on them. A lane that declared the wrong level and passed: the recoverability verdict, and `sv verify-auto` rows with no `disable iff`, turn `unknown` (`held-in-reset`) | declare the reset on every lane, at the level of the RTL's reset branch; gate on `verdict.strict_outcome`; treat `held-in-reset` as a wrong declaration, never as a budget stop |
| **monono** | `@mununu_guarantee` rows that are `AG EF` or reachability, checked with no reset declared, keep their `outcome`; their `strict_outcome` is `unknown`. A suite that runs under `--strict` or `MUNUNU_STRICT=1` fails on them until the reset is declared | pass `--reset` (API `resets`) in the suite's invocation; if the engine pin moves to a build with this change, re-record under the declaration |
| **mununu-ui** | the synth response has a new optional top-level `notes`; the verdict object has two new members. No RTL view | read `notes` where the synthesis result is shown (optional); nothing breaks if ignored |
| any caller of the HTTP API | `verdict.strict_outcome` is in every verdict response; the API has no `--strict`, so the member is the contract | read `strict_outcome` where the gate must not pass on a result that is not about the design after reset |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | The UI does not run the RTL verbs; the new members are additive. |

## The strict reading

| the run | `outcome` | `strict_outcome` |
|---|---|---|
| not RTL (`verify`, `context eval`, `context synth`), or a reset declared | any | the same |
| RTL, no reset declared | `holds`, every property that holds a universal safety assertion | `holds` |
| RTL, no reset declared | `holds`, a property that holds is not one | `unknown` |
| RTL, no reset declared | `violated`, every violated property noted `violated-from-free-start` | `unknown` |
| RTL, no reset declared | `violated` otherwise | `violated` |
| RTL, no reset declared | `unknown`, `skipped` | the same |

A universal safety assertion: on `sv verify-auto`, a row whose `formula` is `nu X. (P && [] X)` with no `<>` and no `mu` (an `assert property` with no eventuality); every property of `btor2 verify`. Recoverability, response liveness, justice, a `cover` and a game are not. A reset tied with `--pin` is not a declaration.

```bash
# gate on the strict outcome
mununu sv verify-recoverability dut.sv --target "state == 0" --reset rst_n=low --json \
  | jq -e '.verdict.strict_outcome == "holds"'

# what the strict reading withdrew, and why
mununu sv verify-auto dut.sv --top dut --json | jq '.verdict | {outcome, strict_outcome, strict_reason}'

# a run held in reset
mununu sv verify-recoverability dut.sv --target "state == 0" --reset rst_n=high --json \
  | jq '{outcome, reason: .verdict.reason}'
```

## Schema

- `run-verdict.schema.json`: `strict_outcome` (required), `strict_reason` (optional). Every response schema that embeds the object changes with it.
- `context-synth-response.schema.json`: optional `notes`.
- Request schemas: the description of `resets` says the rule; no shape change.
- `sv-verify-auto-response.schema.json`: the descriptions of `bottom_reason.kind` and `vacuity.kind` list `held-in-reset`; no shape change.

## Provenance

- **Issue:** #1410, the maintainer's ruling of 2026-12-30 (both parts), on top of the run-level object of [`2026-12-run-verdict-object-and-strict.md`](2026-12-run-verdict-object-and-strict.md).
- **Class:** `run-result-read-from-parts` in [`docs/defect-classes.md`](../defect-classes.md).
- **Practice consulted:** SymbiYosys has no reset command, infers nothing, treats the reset as a free input and stays silent (YosysHQ AP011, "Design initialisation"; AppNote 120 on vacuity by `cover`). JasperGold declares with `reset -expression`, `reset -none` is the explicit free form, and it prints an informational count of the flops the reset assigned (the Cadence FMCAD'22 tutorial slides; the OpenTitan JasperGold script). VC Formal declares with `create_reset -sense low|high` and reports a vacuous proof under its own `vacuous` status (the OpenTitan VC Formal script; a public VC Formal log). No public source shows any of them warning or refusing on an ineffective reset, and nothing citable says which results can be returned with the reset free. Declaring and inferring nothing is the settled practice; the strict reading and the `unknown` of a run held in reset go beyond documented practice, on the maintainer's ruling.
- **Tests:** `x1410_the_strict_reading_for_every_verb_declaration_class_and_outcome`, `x1410_only_at_every_reachable_state_is_a_universal_safety_assertion`, `strict_exits_by_the_strict_outcome_and_the_default_exit_is_unchanged`, `x1410_held_in_reset_cases`, `x1410_a_holds_of_a_run_held_in_reset_is_unknown`, `x1410_a_holds_of_a_run_held_in_reset_is_withheld_row_by_row`; end to end `e2e_x1410_the_stuck_check_pair_under_every_reset_declaration`, `e2e_x1410_no_reset_and_the_wrong_level_on_sv_verify_auto`.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- `sv verify-liveness`, `btor2 verify-liveness` and `btor2 verify-liveness --justice` take no reset declaration; a wrong level cannot be written there, and their `holds` is never a strict `holds`. Adding the declaration is open.
- A run held in reset that the guard does not see keeps its `holds`: a register that loads a non-constant value while in reset, or logic the constant propagation cannot fold. `btor2 game` is not guarded.
- A deliberate pin of a sub-block's reset at its active level, with a property that reads that block, is `unknown` and no flag keeps the `holds`.
- A cell of `--partition` (API `partition`) on the recoverability verbs is not withheld: `rst_n=0` of an active-low reset is still listed under `refinement.config_partition.holds`, beside the value that produced it.
- The UI does not show `strict_outcome` or the synthesis `notes`.

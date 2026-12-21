# Consumer briefing: an `sv verify-auto` run with no property says the design was not lifted; the moving-address lint names its valid-gated exception (2026-12)

> Source of truth: [`NOT_LIFTED_NO_PROPERTY`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`VALID_GATED_READ_EXCEPTION`](../../crates/mununu-core/src/adapter/sv_verify.rs) — surface: CLI+API — `mununu sv verify-auto` and `POST /api/v1/sv/verify-auto`; `mununu sv lint` and `POST /api/v1/sv/lint`

**Audience:** anyone who runs `sv verify-auto` on a design before it has assertions, or reads `diagnostics.state_register_count` or the `abstraction-posture` note from its report.

## TL;DR

- **A run with no property never lifted the design; the report now says so.** When the design holds no assertion the run can turn into a property, it stops before the lift (as before). The report used to show `model: 0 state register(s)` and an `abstraction-posture` note, as if a model existed. A design the lift would refuse (two clock domains, for one) looked like a design that lifts.
- **New field:** `diagnostics.not_lifted` (a string, the reason). Absent on every run that lifted. When present, `state_register_count` is `0` and counts nothing.
- **New note:** `design-not-lifted` (level `scope-caveat`). It replaces `abstraction-posture` on such a run. `coverage-summary` no longer points at a posture there.
- **CLI text:** `model: none (<reason>)` in place of `model: 0 state register(s)`.
- **Unchanged:** the exit status (0), the empty `properties`, every run that has a property. No verdict changes: there is none on this path.
- **To learn whether a design with no assertions lifts**, run `sv lint` on it.
- **`sv lint`, separately:** every `registered-array-read-moving-address` finding now ends its `detail` with the form it does not apply to: a valid-gated FIFO head, where a valid bit is low in every cycle after the address moves and the data is read only under it. The rule still reports that form (it does not read how the data is consumed); the sentence lets a consumer waive the finding on the tool's word. No finding is added or removed.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a no-property report carries `diagnostics.not_lifted` and `design-not-lifted`, and no `abstraction-posture` | if a gate reads "exit 0 and a model line" as "the design lifts", read `diagnostics.not_lifted` first |
| **monono** | the same; and the `cmd_data` finding it allowlists (its upstream ask 51) now states the exception in its `detail` | the same; the allowlist entry can cite the finding's own text |
| **mununu-ui** | none (no panel for the `sv` verbs) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1235, #1171 (its second option: the wording).
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Schema:** `docs/api-schemas/sv-verify-auto-response.schema.json` (one optional field).
- **Tests:** `x1235_a_run_that_did_not_lift_describes_no_model`, `e2e_x1235_a_run_with_no_property_says_the_design_was_not_lifted`, `x1171_the_moving_address_finding_names_the_valid_gated_exception`.

## Not covered here

- The run still does not lift a design with no property. Lifting it anyway was the other choice the issue offered; it would make every such run pay for a lift.
- The lint does not prove a valid-gated head correct (the first option of #1171): it would need the consumer's qualifier, which the rule does not have.
- `sv/plan` with no property to plan also stops before the lift and has no `lift_notes`; its response was not changed.

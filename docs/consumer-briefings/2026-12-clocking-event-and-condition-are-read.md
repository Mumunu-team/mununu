# Consumer briefing: the clocking event and the enabling condition of an SVA statement are part of it (2026-12)

> Source of truth: [`with_clock_and_condition`](../../crates/mununu-core/src/adapter/slang/clocking.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto`, `sv mutate`, `sv verify-recoverability`, `sv verify-liveness` or `sv check-fsm` (CLI or API) on sources that have `@(… iff …)`, assertions inside `always` or `initial` blocks, a default clocking, `restrict property`, or an `assume` on another edge than the design's.

## TL;DR

- **Verdicts change; some old ones were wrong.** Before this change every statement was read at every step of the model. The `iff` of its event and the `if` / `else` / `case` branch around it were dropped with no message. An `assume` read that way removes runs it allows, so **a false assertion could be reported `holds`**. Release 0.5.12 has the defect. Re-run any `holds` obtained beside an `assume` of these forms.
- **Carried:** a property of one cycle under `iff`; a statement under `if`, `else` or `case` of a block on one clock; the event of the procedural block, of the default clocking, of a clocking block.
- **Refused, with the reason:** a property of several cycles under `iff`; `initial`; `casez`, loops and the rest of the table in the guide; two events in one property.
- **An `assume` on another edge is not applied** and is reported as such, on every `sv` verb. It was applied at the model's step.
- **`restrict property` is applied as an `assume`.** It was ignored with no message.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a refused `assert` or `cover` is in `unsupported` and has no row; a refused `assume` is in `assumptions.unapplied` with the `dropped-assume` caveat, and under `--strict` a `violated` beside it is `unknown`. A `violated` that depended on a dropped condition may now be `holds`, and the reverse | re-run the gates of designs that have these forms; write the condition in the property (`@(posedge clk) en |-> …`) where a statement is refused |
| **monono** | the same | the same |
| **mununu-ui** | `POST /api/v1/sv/extract-sva`: each entry of `translated` has a new field `clocking_events` (a list of strings) | none; show it if useful |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1512, under the rule of #1378.
- **Class:** `property-clocking-event` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`, `x1512_the_condition_is_read_in_the_first_cycle_only`, `x1512_an_assumption_off_the_model_edge_is_not_applied`, `e2e_x1512_an_event_and_a_condition_are_part_of_the_property`, `e2e_x1512_the_event_of_an_assumption_reaches_every_request_verb`.
- **Guide:** [`docs/verifying-rtl.md`](../verifying-rtl.md), "When a statement is evaluated".
- **Image-sweep:** see the pull request.

## Not covered here

- A property of several cycles on gated ticks (`@(posedge clk iff en) a |=> b`): refused, not checked.
- A property on the other edge of the clock: refused as before (#1388).
- Immediate assertions in procedural code: unchanged.

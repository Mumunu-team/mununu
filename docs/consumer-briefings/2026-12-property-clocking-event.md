# Consumer briefing: a property clocked on an edge the design's storage is not on is refused (2026-12)

> Source of truth: [`sampling_of`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto` (CLI, `POST /api/v1/sv/verify-auto`, `sv mutate`, a `verify` project's safety-cube pass) on a design whose properties are not all clocked on the edge its registers are.

## TL;DR

- **A verdict is now withheld.** A property clocked on `@(negedge clk)` on a design whose storage is on the rising edge of `clk` was checked at the rising edge, with nothing said. It is now refused: it leaves `properties` and is listed in `unsupported` with its event, the design's edge and "was not checked". The same on a falling-edge design for a `@(posedge clk)` property.
- **`@(edge clk)`, `@(clk)` and an event list are refused** on every design that has storage.
- **A property on the design's own edge is unchanged**, including the falling edge written as `posedge clk_n` with `clk_n = ~clk`.
- The rule, from #1378: a property is checked only when its clocking event is an edge the model has a state at.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a property off the design's edge moves from `properties` (with a verdict) to `unsupported` (with a reason); a gate that counts rows or requires every assertion to have a verdict sees it | re-clock the property on the design's edge if that is the instant meant; a verdict recorded for such a property was for another sampling instant |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1378, with the rule the founder gave on it (2026-12-23).
- **Class:** `property-clocking-event` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1378_a_property_is_checked_only_on_an_edge_the_model_has_a_state_at`, `x1378_a_row_off_the_model_edge_is_withheld_with_the_event_and_the_reason`, `e2e_x1378_a_property_on_the_other_edge_of_a_single_edge_design_is_refused`.
- **Image-sweep:** 145 passed, 0 failed, 0 CRASHED — head e8d36887

## Not covered here

- A property clocked on a signal that is not a clock of the design, and a clock named through a bound checker's port on a design with an inverted clock copy: #1387.
- Checking a property on the other edge instead of refusing it: #1388.
- `sv extract-sva` lists the formula as before and does not show the event.

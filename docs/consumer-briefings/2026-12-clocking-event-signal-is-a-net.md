# Consumer briefing: a property clocked on a signal that is not the design's clock is refused (2026-12)

> Source of truth: [`sampling_of`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto` (CLI, `POST /api/v1/sv/verify-auto`, `sv mutate`, a `verify` project's safety-cube pass) on a design with properties whose clocking event is not written on the design's clock by its own name.

## TL;DR

- **A verdict is now withheld.** A property clocked on a signal that is no clock of the design's storage (`@(posedge strobe)`, an expression) was checked at every edge of the design's clock, with nothing said. It is now refused: it leaves `properties` and is listed in `unsupported` with "is not a clock of the design's storage" and "was not checked".
- **The event's signal is resolved to a net, not compared by name.** The clock under the name a checker's port, an instance's port or a copy through inverters and buffers gives it is the clock, at the edge that name has.
- **On a design with an inverted copy of its clock, two answers swap.** A name the scan did not know was compared with the source clock's edge: a checker port tied to `clk_n = ~clk` was refused on the design's edge and checked on the other one. It is now checked and refused the right way round.
- **A name that does not say which net is refused.** When a clock net and another net of the design carry the same last name (`u_a.clk` a clock, `u_b.clk` a data signal), or two clock nets of one name are on different edges, a property clocked on that name is refused. The event is known by the last name of its signal only.
- A property clocked on the design's clock by its own name is unchanged.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | such a property moves from `properties` (with a verdict) to `unsupported` (with a reason); a gate that counts rows or requires every assertion to have a verdict sees it | a verdict recorded for a property clocked on a non-clock signal was for another sampling instant; re-clock the property on the design's clock if that is the instant meant |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1387, by the rule of #1378 (a property is checked only when its clocking event is an edge the model has a state at).
- **Class:** `property-clocking-event` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1387_the_signal_of_an_event_is_resolved_to_a_clock_net_or_the_row_is_refused`, `x1387_every_name_of_a_clock_net_is_listed_with_its_edge`, `x1378_a_property_is_checked_only_on_an_edge_the_model_has_a_state_at`, `e2e_x1387_the_signal_of_a_clocking_event_is_resolved_to_a_net_of_the_design`.
- **Image-sweep:** 147 passed, 0 failed, 0 CRASHED — head 074a52b0 (`make e2e` in `mununu-sva`, on `main` 61aa0b52).

## Not covered here

- Telling two same-named nets apart by the instance the property is in: not done; such a property is refused.
- Checking a property on the other edge instead of refusing it: #1388.
- `sv extract-sva` lists the formula as before and does not show the event.

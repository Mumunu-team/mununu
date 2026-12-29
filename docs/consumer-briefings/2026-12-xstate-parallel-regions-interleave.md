# Consumer briefing: the regions of an XState parallel state interleave (2026-12)

> Source of truth: [`ignore_shared_events_where_a_region_has_no_transition`](../../crates/mununu-core/src/adapter/xstate/mod.rs) — surface: CLI+API+UI — `mununu context …` on an `.xstate.json` source, `POST /translate` and the import routes

**Audience:** anyone who imports an XState machine with a parallel state or with context variables, and evaluates a property or synthesises a controller on it.

## TL;DR

- **Verdicts and controllers on such a machine can change.** The regions of a parallel state were composed synchronously: every region moved at every step. A statechart takes one event at a time. They are now composed by interleaving: on an event, the regions with a transition on it move together and the others stay (the founder's rule on #1362, 2026-12-22).
- **What the old model got wrong.** Two regions with no event in common had only joint steps (`TICKET_IN` together with `LIMIT_HIT`), and no step in which one moved alone. A region waiting for an event the other did not offer froze the machine: a two-region machine sharing one event had 1 reachable state where the statechart has 5, and every property held on it for no reason. A safety verdict from the old model does not transfer to the machine. Re-run it.
- **A machine with a guard and a composition is now accepted.** It was refused (`compound action(s) … can never fire`) whenever the machine had parallel regions or a context variable.
- **A region ignores an event it has no transition on**, as a statechart does. In the model that is a self-loop, added only for an event more than one region names. Where a region takes the event only under a guard, the self-loop is added too: the guard may be false (an over-approximation).
- **A context variable is free.** `assign` actions are not read (#1375), so a variable may change to any value of its range at any step. Its `set_` labels are no longer controllable: a controller cannot choose the value. The translation carries a warning per variable. A property that holds on every path holds for the machine; a violation, or an unrealisable controller, may rest on a value the machine never assigns.
- **A guarded event is not the controller's.** The guard's `test_` label is uncontrollable in the composition (the run says so in a note), and a step is controllable only when all its labels are; a controller cannot withhold a guarded transition even when its event is declared controllable. Conservative: a controller that is found is valid, one may be missed.
- **Liveness.** The interleaving model has the paths on which one region's events never arrive. A liveness property that needs every region to move can now fail for that reason alone; `fairness weak;` is not declared by the adapter.
- **The shipped example** `examples/agentic/support_pipeline.xstate.json`: both properties hold as before (10 reachable states either way); the synthesised controller is a different one, because the steps are.
- **Unchanged:** a machine with one region and no context variable (no composition); CTXDSL sources; every other adapter.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts and controllers on an XState source with a parallel state or context variables | re-run them; a stored controller for such a machine is for the old steps |
| **monono** | the same | the same |
| **mununu-ui** | an imported XState machine with parallel regions shows an `asynchronous` composition, self-loops for ignored events; the translation carries a warning per context variable | none in code; a stored result for such a machine is stale |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1362.
- **Class:** `shipped-example-unloaded` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1362_a_region_ignores_a_shared_event_it_has_no_transition_on`, `x1362_a_context_variable_is_free_and_not_the_controllers`, `x1362_xstate_parallel_regions_interleave_and_ignore_an_event_they_do_not_take`.
- **Image-sweep:** 143 passed, 0 failed, 0 CRASHED — head b951edbc

## Not covered here

- Reading `assign` actions, and a guard whose name is not `<variable>_<value>`: #1375.
- Hierarchy inside a region (a transition on a parent state taken from a child) is flattened before the regions are composed and is not changed here.

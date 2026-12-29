# Consumer briefing: a property of an imported model with a composition is checked on the composition; XState translation is the same on every run (2026-12)

> Source of truth: [`default_property_target`](../../crates/mununu-core/src/adapter/emit.rs) and [`XStateMachine`](../../crates/mununu-core/src/adapter/xstate/ast.rs) — surface: CLI+API+UI — `mununu context …` on an XState, Promela or extraction source, `POST /translate` and the import routes

**Audience:** anyone who imports an XState machine with parallel regions, a Promela model with more than one process, or an extraction spec with a composition, and checks a property that names no target (`over`) of its own.

## TL;DR

- **Verdicts can change.** A property with no target of its own was checked on the *first automaton* the adapter emitted, even when the source had a composition. It is now checked on the composition (the last one declared). A property of the whole machine was being checked on one region or one process.
- **XState: the first automaton was not even the same one each time.** Regions, states and controllable labels came out of hashed maps. The emitted model, and with it the target above, changed from run to run: the shipped `support_pipeline.xstate.json` was refused in about one run in three and accepted otherwise. They are in name order now, so one source gives one model.
- **Unchanged:** a property with a target of its own; a source with one automaton (TLSF, AIGER, BTOR2); `--automaton` on the command line; the controller, which already took the composition.
- **An unknown predicate lists the states it may be short for.** The XState adapter names a state by its path (`system_budget_over_limit`), and a formula must use that name. The refusal now ends with the states of the target and its members whose name holds the predicate.
- **Shipped examples.** `examples/agentic/support_pipeline.xstate.json` names its state by the path name; `examples/agentic/handoff_protocol.ctxdsl` is rewritten (its agents never left idle, so `mutex` held on nothing); the two `cve_2026_25536_*_fixed` models load. Their labels and state names changed: see the files.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a property with no target in an imported model with a composition is evaluated on the composition | re-run such properties; give a property an explicit target where one member is what you mean |
| **monono** | the same | the same |
| **mununu-ui** | an imported XState machine with parallel regions lists its regions, states and labels in name order, the same on every import; a formula with no target is on the `<id>_system` automaton | none, unless a stored result was keyed on the old order |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1307, #1308.
- **Class:** `shipped-example-unloaded` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `every_shipped_example_model_loads`, `x1307_a_property_with_no_target_is_over_the_whole_system`, `x1307_a_parallel_machine_translates_the_same_way_every_time_over_its_composition`, `x1307_an_unknown_predicate_lists_the_states_named_like_it`.
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head 64008845 (`make e2e` in `mununu-sva`, `main` e8fb41d5 merged in).

## Not covered here

- The regions of an XState parallel state are still composed synchronously (every region moves at every step), which is not how a statechart steps: #1362, open for a rule.
- The two `codesign_nrf52_twim_i2c` firmware models do not parse: #1361.
- `context eval` without `--sanity` still gives no hint when a property holds only over unreachable states.
- Promela and extraction sources: the new target was checked at the emitter (one function for every adapter), not on a corpus of such models.

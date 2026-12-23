# Consumer briefing: the XState adapter reads `assign` actions (2026-12)

> Source of truth: [`assign::modes`](../../crates/mununu-core/src/adapter/xstate/assign.rs) — surface: CLI+API

**Audience:** anyone who imports an XState machine with a `context` (`mununu context eval|synth … --adapter xstate`, the import endpoints, a `verify` project with an `xstate` source).

## TL;DR

- **A context variable moves only where the machine assigns it.** `{ "type": "assign", "params": { "locked": false } }` on a transition is read. Before, no `assign` was read and every variable could take any value at any step.
- **Verdicts change for machines with a context.** A property that was violated only through a value the machine never assigns now holds; a controller that could not exist because the variable was the environment's may now exist.
- **State names change for a region that owns a variable.** A variable one region assigns or tests is folded into that region: its states are `<state>_<variable>_<value>` and the `Var_<variable>` automaton is gone. A formula's `open` and `locked_true` still name the same states. A controller exported as XState JSON lists the folded names.
- **A formula that steps through `set_<variable>_<value>` may no longer have that step.** Those labels exist only for a variable several regions assign or test. For any other variable, write the machine's own event that assigns it (`<ARM>` in place of `<set_ready_true>`); a variable nothing assigns stays at its initial value.
- **A transition with `actions` and no `target` is now a transition** (it stays in its state). It was dropped.
- **A variable is still free, with a warning that says why, when a write cannot be read:** any action that is not a structured `assign` (it may assign anything), an `assign` on `entry` or `exit`, an `assign` whose value is not a constant of the variable's range.
- **A variable several regions assign or test** is exact, as its own automaton behind shared `set_` labels, and an event that assigns it is uncontrollable in the composition. The translation warns.
- A machine with no `context` translates exactly as before.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none: it imports no XState machine | none |
| **monono** | none: it imports no XState machine | none |
| **mununu-ui** | wherever it shows an imported XState machine with a context: folded state names, no `Var_` automaton for a folded variable, new warning text (not checked against the UI) | none required; a stored verdict for such a machine is stale |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1375. The encoding (fold into the region; shared labels only when several regions touch the variable) is the founder's choice of 2026-12-23.
- **Class:** `context-variable-write` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1375_every_way_a_variable_is_written_has_a_mode`, `x1375_a_variable_one_region_drives_is_folded_into_its_states`, `x1375_a_variable_two_regions_drive_is_shared_through_set_labels`, `xstate_assign_drives_a_folded_variable_and_its_event_stays_the_controllers`.
- **Image-sweep:** 145 passed, 0 failed, 0 CRASHED — head 43d868c1. No `e2e_` test imports an XState machine, so the sweep shows only that nothing else moved. The commit after it changes one `cli_session` test (its machine stepped through `set_ready_true` on a variable nothing assigned) and this page.
- **Not measured on a real machine:** the shipped examples declare no context; the evidence is the test machines.

## Not covered here

- A guard whose name is not `<variable>_<value>` is still an opaque label.
- An increment (`count + 1`) is not a constant: the variable is free.
- Several guarded branches of one event are each enabled where their own guard holds; the machine's first-match rule is over-approximated.

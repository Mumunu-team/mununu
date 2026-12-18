# Consumer briefing: a composition carries its members' whole alphabet through every fold (2026-12)

> Source of truth: [`compose_with_notes`](../../crates/mununu-core/src/composition/mod.rs#L794) — surface: CLI+API+UI — every verb that composes automata: `mununu context eval` / `summarize` / `--sanity`, `mununu verify`, the per-module composition of an `sv-yosys` source (`multi_module = true`), and their HTTP routes

**Audience:** anyone who reads a verdict, a sanity report or a mutant table on a composition of three or more automata.

## TL;DR

- **A wrong verdict is fixed (#1350, `soundness`).** A composition of three or more members is built two at a time.
  - Each intermediate product kept only the labels of the steps it could reach. A label a member carried but the product never took (on a state the member cannot reach, behind a step the partner blocks, or inside a synchronisation vector the partner blocks) dropped out of the product's alphabet.
  - The next member folded in then fired that label freely instead of being blocked on it.
  - So the product had runs no run of the members allows, and the verdict depended on the fold order: renaming the automata could change it.
- **The new rule.** A composition's alphabet is the union of its members' alphabets, whatever the product reaches. This holds under `asynchronous`, `synchronous` and `superset`. A label's class is one rule, whether the product reaches the label or not:
  - uncontrollable if a member makes it uncontrollable;
  - internal if its member makes it internal;
  - controllable otherwise.
- **What can move.** On a label that should have been blocked, these verdicts can change, toward the label never firing:
  - a `violated`, a `<…>` (possibility) verdict, or a mutant "killed";
  - a reachability `satisfied`.
  A box or safety verdict that held still holds (it held on more behaviour). `--sanity` now lists the blocked label under "label never fires".
- **A model can now be refused where it was accepted.** When two members both make a label controllable and the fold put a product that never reaches it between them, the composition now says "controllable actions shared between automata: …", followed by what to change. Composing those two members directly always did this. The same applies to an internal label two members share. In CTXDSL: give the label to the automaton that decides it, and let the other take it uncontrollably.
- **Refusals that still depend on the names (#1351, open).**
  - The dead-vector check of mununu#570 ("compound action(s) … can never fire") reads each fold's two operands, so it can refuse in some fold orders and answer in others. This now includes some orders it passed before.
  - Under `synchronous` and `superset`, two automata with no shared label collapse their labels into a joint step a later member may not match. That refusal predates this fix.
  - Every order that answers gives the same answer; only whether the model is refused moves. `allow_dead_vectors;` turns the refusal into a note.
- **`--hide` and `--minimize` no longer turn controllable labels uncontrollable.** Both copy the model through `hide_labels`, which read a label with no explicit class as uncontrollable. A formula with a `(ctrl = controllable)` guard, or a synthesis, evaluated after `--hide` or `--minimize` saw fewer controllable steps. It now sees the model's own classes, so such a verdict can change.
- **A minimised controller keeps its labels' classes.** On the synthesis path, every label of a minimised controller used to read as controllable. A consumer that reads the classes of a minimised controller now sees the real ones.
- **Another refusal can depend on the names (#1354, open).** A label internal in one member and controllable in two others is refused or accepted depending on which pair the fold meets first.
- **Also fixed:**
  - a saved model, a `--hide`'d one and a `--minimize`'d one now keep a label no step carries, with its class; a minimised model also keeps its labels' classes, which it dropped before;
  - the mununu#590 warning (a guard naming a label no step carries) still names a label the product holds but never takes.
- **Not fixed here (#1353, open):** `context eval --minimize` evaluates on a model with no label names, so a guarded box holds vacuously. Do not read a verdict produced with `--minimize` until #1353 is closed.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **monono** | a verdict on a composed CTXDSL model of three or more members can change, toward the blocked label never firing; a model that shares a controllable or internal label between two non-neighbouring members is now refused; the alphabet listed per automaton can grow | re-run the recorded `violated` / possibility verdicts and mutant tables on composed models; fix any refused model as the message says |
| **rosf** | the same, for any composed CTXDSL model it evaluates | the same |
| **mununu-ui** | the `alphabet` list of a composed automaton (inspection, summary) can include labels no step carries; the sanity panel lists them as never firing; the refusal text is longer | none: the shape is unchanged |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui | No. | It calls the server; the server's image is the one to rebuild. |

## Provenance

- **Fixes:** #1350. It was found while reducing a 15-automaton model whose `[sum_publish] false` was reported violated at the initial state. Sibling of #589 (vectors under the pairwise fold) and #592 (declared labels in a member's alphabet).
- **Class:** `composition-alphabet` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:**
  - `x1350_a_label_no_intermediate_product_reaches_still_blocks_a_later_member` (`context_dsl/realize.rs`): three cases and a control under 36 fold orders.
  - `x1350_the_fold_order_does_not_move_a_label_under_any_semantics` (same file): the three semantics.
  - `x1350_the_product_carries_the_members_alphabet_with_its_classification` (`composition/mod.rs`).
  - `x1350_the_vacuity_warning_names_a_label_the_product_holds_but_never_takes` (`context_dsl/realize.rs`).
  - `x1350_round_trip_keeps_an_alphabet_label_no_transition_carries` (`persistence/mod.rs`).
  - `x1350_hide_and_minimize_keep_an_alphabet_label_no_step_carries` (`composition/hide.rs`).
  - `x1350_context_eval_blocks_a_label_the_intermediate_product_never_reaches` (`mununu-cli/tests/cli_session.rs`): the issue's model through the verb.

## Not covered here

- What the dead-vector check should read, so that its refusal no longer depends on the names: #1351.
- `--minimize` without the shared label store: #1353.
- No release carries the fix yet; the last release, 0.5.12, has the defect.

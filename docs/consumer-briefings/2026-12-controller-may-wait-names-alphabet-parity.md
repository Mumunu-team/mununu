# Consumer briefing: a controller may wait for the environment; an answer never depends on a state's name; a written controller composes with its plant (2026-12)

> Source of truth: [`check_closed_loop`](../../crates/mununu-core/src/context/enforcement.rs), [`Fresh`](../../crates/mununu-core/src/ltl/universal.rs), [`NOTE_PLAIN_DIAMOND`](../../crates/mununu-core/src/context/mod.rs), [`declare_carried_labels`](../../crates/mununu-core/src/context_dsl/realize.rs), [`parity_core`](../../crates/mununu-core/src/context/controller_build.rs) — surface: CLI+API

**Audience:** anyone who synthesises a controller from a CTXDSL model (`mununu context synth`, `POST /api/v1/context/synth`, a `controllers { }` block), who evaluates an `ltl` formula with `context eval` or the verify route, or who composes a written controller with its plant.

## TL;DR

- **Answers change. Re-run recorded synthesis verdicts.** Five changes, each a commit of its own.
- **An answer no longer depends on what a state is called** (#1485). An `ltl` body whose atom was spelled like a variable the translation generates (`G1`, `F2`, `GF1`, `P2`, …; `Z`, `Y0`, `W` under fairness; a template's binder) had the atom captured. `context eval` could answer `holds` for a plant that violates the property, and `context synth` `violated` for a realizable objective. Both are fixed; a model with no such name is unaffected.
- **"Stops the plant" now means a full stop** (the maintainer's ruling of 2026-12-31). By default a controller may withhold every controllable move of a state where a move of the environment remains. Only a closed-loop state with no move at all, where the plant has one, fails. Objectives that were `violated` because the controller "had to keep a controllable move" are now realizable: safety and recurrence on a plant where withholding the bad label leaves the environment's move. `may_disable_all` now allows exactly the full stop.
- **How waiting is read for `F` / `G F`.** Runs are maximal paths. Waiting satisfies a liveness objective only when every continuation the environment has does. An environment that may stay silent for ever must be written as an uncontrollable self-loop; then waiting does not satisfy `F` or `G F`.
- **`diagnostics.all_controllable_disabled` is now reported in both readings** (it was present only under `may_disable_all`). `closed_loop_deadlocks` stays an opt-in field and lists full stops.
- **New typed note `plain-diamond`** (level `scope-caveat`) on a synthesis whose objective has a plain diamond `<> φ`: it is solved and checked as written and asks for a possible run, not for every run. The answer and its strict reading do not change.
- **The CTXDSL text of a controller changes again.** It lists the labels it takes part in in the automaton's own `alphabet { }` block, the ones it never enables marked `// never enabled by the controller`. The state `withheld_labels` is gone. The automaton can be pasted beside its plant and composed as written: no "claimed by more than one automaton" error, no `[mununu#592]` note, and the plant's `controllable { }` block still decides each label.
- **CTXDSL: an automaton's own `alphabet { label x; }` block now has a meaning.** It was parsed and ignored by realization. A label listed there is carried: in the automaton's alphabet whether or not a transition uses it, and not classified by that automaton. A model that already had such a block changes meaning.
- **`parity-game` builds an automaton over the plant's labels and is checked like every other mode** (#1420). Its states are no longer game positions with a `pg_step` label; a controller that passes reads strict `holds`, one that fails is withheld.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | synthesis verdicts on plants whose states mix controllable and environment moves; `all_controllable_disabled` may appear without the opt-in; one more note kind; the controller text | re-run recorded synthesis verdicts; a parser of the controller text reads the `alphabet { }` block instead of the `withheld_labels` state |
| **monono** | none unless a model names a state like a generated variable (`G1`, `F2`, …): then an `ltl` verdict may change, to the correct one | re-run `context eval` on models with such names |
| **mununu-ui** | the same result changes; the CTXDSL editor does not know the automaton-level `alphabet { }` block | follow-up below |

### Follow-up for mununu-ui (not done in this change; filed as mununu-ui#100)

1. Regenerate `src/api/types.ts` (`npm run generate:types`); the descriptions of `may_disable_all`, `all_controllable_disabled`, `closed_loop_deadlocks` and `notes` changed.
2. The synthesis panel: show `all_controllable_disabled` whenever present (not only under the opt-in), worded "the controller waits for the environment in …"; reword the opt-in checkbox to "The controller may stop the plant"; show the `plain-diamond` note like the other scope caveats.
3. The CTXDSL editor's grammar: `alphabet { label x; }` as a block of `automaton`.
4. A view that draws a `parity-game` controller no longer finds states named after game positions or a `pg_step` label.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary; the verdict changes are in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Those that pin a `mununu` image, when they move to a release with this change. | They consume the binary. |

## Provenance

- **Issues:** #1485 (names; the stop rule), #1420 (`parity-game`), the game half of #1473. Rulings: the maintainer's, 2026-12-31.
- **Classes:** `fixpoint-variable-captures-atom` (new), `controller-does-not-enforce`, `synthesis-objective-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Schema:** `context-synth-response.schema.json` (descriptions).
- **Tests:** `tests/ctxdsl/synth_names_1485.rs`, `x1485_a_controller_may_wait_where_the_environment_has_a_move`, `tests/ctxdsl/synth_plain_diamond.rs`, `tests/ctxdsl/carried_labels.rs`, the cell tables of `tests/ctxdsl/synth_controller_enforces_1433.rs`, the solver's `a_play_that_regenerates_a_least_fixpoint_for_ever_is_lost`, and their CLI and API counterparts (`x1420_context_synth_checks_the_parity_game_controller_on_the_plant_composed_with_it` for `parity-game`).
- **Image-sweep:** not run on the authoring host (no image there); owed before merge by the rule for verdict-changing changes. No `e2e_` test synthesises a controller from CTXDSL.

## Not covered here

- The adapters that wrap a design's condition in a fixpoint with a fixed variable name (#1488): the same class as the name capture, open.
- An emitted controller's state names bind the plant's state-name atoms when it is composed as written (#1489): open.
- `parity-game` on a controllable diamond (#1490): open.
- The 3-valued evaluation and the symbolic controllable predecessor of the RTL path still read a controllable step per transition, with no waiting (#1473): open.
- The UI.

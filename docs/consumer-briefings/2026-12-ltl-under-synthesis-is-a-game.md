# Consumer briefing: under synthesis an `ltl` formula is a game objective (2026-12)

> Source of truth: [`RealizedFormula::objective_for_synthesis`](../../crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API

**Audience:** anyone who synthesises a controller from a formula with an `ltl` body, or from a μ-calculus formula written with the plain box (`mununu context synth`, `POST /api/v1/context/synth`, a `controllers { }` block).

## TL;DR

- **`context synth` on an `ltl` body now asks whether a controller exists.** `ltl G safe` is realizable when the controller can keep `safe` by withholding controllable labels. Before, it was read over every path of the plant, so it was "unrealizable" whenever the plant alone could leave `safe`, whatever the controller could withhold.
- **This covers `G b`, `F b`, `b U c`, `b W c`, `b R c`, `X` over those, and `b && ψ`, `b || ψ`** (`b`, `c` without temporal operators). Verdicts for these can move from unrealizable to realizable; none moves the other way.
- **Other `ltl` shapes are unchanged**: response `G (p -> F q)`, recurrence `G F p`, `G (p -> X q)`, a conjunction of two temporal formulas, `eltl`, and `ltl` over a `fairness weak;` composition are synthesised as written. For response and recurrence use `--controller-mode gr1`, or write the game in μ-calculus.
- **`context eval` and the verify route do not change.** The same `ltl` body is still read over every path there.
- **A new message, no new field.** When a formula with no controllable step is unrealizable on a plant that has controllable moves, the diagnostics say the formula restricts no controllable move and give the step to write, `[(ctrl = controllable)] X`. With a counterexample asked for, a second message says the trace is a path of the plant, not a strategy of the environment. The answer, the exit code and the JSON shape are the same.
- **The controller must still have a good controllable move wherever it has any.** At a state whose only controllable move is the bad one (`fire`, with nothing else to choose), the objective is unrealizable as before, although withholding `fire` would be safe: the controllable box asks for one good controllable move at every state that has a controllable move. Give the plant a harmless controllable move there (`hold`) until this is decided. This limit, and a `parity-game` disagreement on plants whose states mix controllable and uncontrollable moves, are open and described in [`docs/synthesis.md`](../synthesis.md).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none known: the change is confined to controller synthesis from a CTXDSL formula (its use of synthesis was not checked in its repository) | none unless it synthesises from an `ltl` body |
| **monono** | none known: the verify path reads `ltl` as before (its use of synthesis was not checked in its repository) | none unless it synthesises from an `ltl` body |
| **mununu-ui** | the synthesis page and controller graphs for a formula with an `ltl` body can now show a controller where they showed "unrealizable"; two new diagnostic messages may appear in the list it already renders (not checked against the UI) | none required; a stored synthesis answer for an `ltl` formula is stale |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1412, for the `ltl` shapes listed above. The rule follows settled practice: LTL realizability as a game the system wins against every environment (the reactive synthesis competition's definition), a supervisor that disables only controllable events (Ramadge and Wonham), and safety games solved as the greatest fixpoint of the controllable predecessor.
- **Class:** `synthesis-objective-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1412_an_ltl_safety_objective_is_a_game_under_synthesis`, `x1412_the_game_fragment_shape_by_shape`, `x1412_model_checking_an_ltl_body_still_reads_every_path`, `x1412_an_unrealizable_formula_that_restricts_no_controllable_move_says_so`, `x1412_the_synth_route_and_the_controller_graphs_read_the_ltl_game_objective`, `x1412_context_synth_reads_an_ltl_body_as_a_game_and_eval_does_not`.
- **Recorded verdicts:** no `controllers { }` declaration in the repository names a formula with an `ltl` body, so no shipped synthesis answer moves.
- **Image-sweep:** not owed: no SystemVerilog, SVA or BTOR2 path reads the changed code.

## Not covered here

- A game reading for response, recurrence and conjunctions of temporal formulas outside `gr1` mode.
- The state where every controllable move is bad, and the `parity-game` disagreement.
- The exit code of `context synth` and a `--json` output (#1415).
- What a label is when an automaton declares no `controllable` block, or an empty one: every label is then the controller's, as before.

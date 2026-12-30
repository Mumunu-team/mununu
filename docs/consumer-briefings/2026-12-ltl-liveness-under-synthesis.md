# Consumer briefing: `ltl` recurrence and response are games under synthesis; other `ltl` shapes are not decided (2026-12)

> Source of truth: [`translate_game`](../../crates/mununu-core/src/ltl/universal.rs), [`SynthesisObjective`](../../crates/mununu-core/src/context/mod.rs), [`ControllerSynthesis::outcome`](../../crates/mununu-core/src/context/mod.rs) — surface: CLI+API

**Audience:** anyone who synthesises a controller from a formula with an `ltl` body (`mununu context synth`, `POST /api/v1/context/synth`, a `controllers { }` block), or reads the `outcome` or `realizable` of such a run.

## TL;DR

- **`ltl G F b` and `ltl G (a -> F b)` now ask whether a controller exists.** They were solved as their every-path formulas and came back "unrealizable" whenever the plant alone had a violating path, also where a controller exists (`ltl G Standby` realizable and `ltl G F Standby`, which it implies, unrealizable on the same plant). They are now the Büchi game and the response game. A verdict for these two shapes can move from unrealizable to realizable; none moves the other way.
- **Any other `ltl` shape that synthesis does not read as a game is now "not decided"**, not "unrealizable": `G (p -> X q)`, a conjunction of two temporal formulas, an `ltl` body over a `fairness weak;` composition. On the API and in `--dump-json`: `outcome: "unknown"`, `realizable: false`, and the reason in a new member `detail`. On the CLI: `Realizable: not decided` and the reason. No controller and no counterstrategy are returned. **A consumer that reads only `realizable` must read `outcome` (or `detail`) first**: `realizable: false` under `outcome: "unknown"` does not say that no controller exists.
- **This includes bodies that used to come back realizable** because the plant satisfied them on every path: they are not decided either. A controller exists there, but the one synthesis would build from the every-path formula is not shown to keep the objective.
- **The reason says what to do**: it lists the shapes that are read as a game and gives the remedy, which is to write the objective as a fixpoint with `[(ctrl = controllable)]`. It is a mununu limitation and says so.
- **An unrealizable answer may carry one more message.** When the objective is unrealizable by default and realizable if the controller may disable every controllable move of a state, the diagnostics say so, name the states, and name the opt-in of the surface that asked (`--may-disable-all`, `options.may_disable_all`, the `controller` clause).
- **JSON shape:** one new optional member, `detail` (a string), on the synth response and in the `--dump-json` summary, present exactly when `outcome` is `unknown`. `outcome` gains the value `unknown` on this route.
- **With the run-level `verdict` object** (the briefing [`2026-12-reset-ruling-strict-outcome-and-held-in-reset.md`](2026-12-reset-ruling-strict-outcome-and-held-in-reset.md)): a run that is not decided has `verdict.outcome: "unknown"` with the reason in `verdict.reason`, `verdict.strict_outcome: "unknown"`, and **no `verdict.realizable`** (the member is present only when synthesis decided); `--strict` exits `3` for it. The top-level `notes` list gains two kinds, both carried into `verdict.notes`: `objective-not-read` (the reason of a run that is not decided) and `may-disable-all-would-change` (the message of the previous point; the answer stays `violated`).
- `context eval` and the verify route do not change. A μ-calculus or `eltl` body is synthesised as written, as before.

## If you wrote these games by hand

The two fixpoints, with `C` for `[(ctrl = controllable)]`:

```text
G F b         nu Y. mu X. ((b && C Y) || (C X && <> true))
G (a -> F b)  nu Y. ((!a || mu X. ((b && C Y) || (C X && <> true))) && C Y)
```

Two details matter. Without `<> true` a state with no move satisfies `C X` vacuously, so stopping counts as progress. With a bare `b` as the response goal, the controller may answer "reach `b`" with one move and "stay winning" with another, and the formula accepts a plant on which no strategy wins. Both are pinned by tests (below).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none known: the change is confined to controller synthesis from a CTXDSL formula (its use of synthesis was not checked in its repository) | none unless it synthesises from an `ltl` body; then read `outcome` before `realizable` |
| **monono** | none known: the verify path reads `ltl` as before (its use of synthesis was not checked in its repository) | none unless it synthesises from an `ltl` body; then read `outcome` before `realizable` |
| **mununu-ui** | the synthesis page can receive `outcome: "unknown"` with `detail` and `realizable: false`; shown as "unrealizable" unless the page reads `outcome`. A controller graph is not produced for a declared controller over a shape that is not read (not checked against the UI); filed as mununu-ui#95 | regenerate the API types; show `detail` and a third state for `outcome: "unknown"` (filed in `mununu-ui`, see the pull request) |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1427, the part of #1412 left for `ltl` bodies. The rule follows settled practice: LTL synthesis reads the whole objective as a game between the controller and the plant; recurrence and response are solved by their standard game fixpoints.
- **Class:** `synthesis-objective-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1427_every_ltl_shape_is_a_game_or_is_not_read` (every `LtlFormula` variant), `x1427_the_mode_automaton_recurrence_and_response_are_realizable_when_the_controller_may_idle`, `x1427_the_mode_automaton_each_ltl_form_agrees_with_its_hand_written_fixpoint`, `x1427_the_response_goal_must_stay_winnable`, `x1427_the_fixpoints_quoted_in_the_issue_count_a_deadlock_as_progress`, `x1427_a_shape_that_is_not_read_is_not_decided`, `x1427_an_unrealizable_answer_names_the_opt_in_of_its_own_surface`, `x1427_the_synth_route_reports_not_decided`, `x1427_context_synth_reports_not_decided_and_names_its_own_flag`.
- **Recorded verdicts:** no `controllers { }` declaration in the repository names a formula with an `ltl` body, so no shipped synthesis answer moves.
- **Image-sweep:** not owed: no SystemVerilog, SVA or BTOR2 path reads the changed code.

## Not covered here

- A game reading for `G (a -> X b)`, `G X b`, conjunctions of temporal formulas, and `ltl` over a fair composition. The first two are as mechanical as the two added here and were left.
- The controller built for a recurrence or response objective: as for any formula with two nested fixpoints, the realizability answer is exact; which controller is returned, and whether it keeps the objective, is the subject of [`2026-12-default-controller-enforces-the-objective.md`](2026-12-default-controller-enforces-the-objective.md) (#1433).
- The run-level `verdict` object and `--strict` (#1410, #1415): they are on another branch; when the two meet, `verdict.realizable` must be absent under `outcome: "unknown"`.
- The `parity-game` disagreement on plants whose states mix controllable and uncontrollable moves (#1420).

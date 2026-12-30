# Consumer briefing: the default controller enforces the objective; every controller is checked against it (2026-12)

> Source of truth: [`ControllerMode::default_for`](../../crates/mununu-core/src/context/mod.rs), [`Context::check_closed_loop`](../../crates/mununu-core/src/context/enforcement.rs), [`SynthesisNote`](../../crates/mununu-core/src/context/mod.rs) — surface: CLI+API

**Audience:** anyone who takes a controller from `mununu context synth`, `POST /api/v1/context/synth`, the controller graphs of `POST /api/v1/context/graphs`, or a `controllers { }` block, and anyone who passes `controller_mode` / `--controller-mode`.

## TL;DR

- **With no mode named, the controller you get can be a different one.** The default mode was `projection` for every objective. `projection` keeps every move between winning states; for an objective with a least fixpoint (reach, until, recurrence, response, GR(1)) that controller could stay in the winning region for ever without making progress, so it did not enforce the objective it was reported realizable for. The default now follows the objective: `projection` when it has no least fixpoint, `functional` when it has one, `product-game` when it has two or more (`functional` under `may_disable_all`). If the controller of that mode fails the check of the next point, the other modes are tried and the first controller that passes is returned; `diagnostics.controller_mode` names the mode that built it.
- **`realizable` does not change.** Only which moves the returned controller keeps. For a safety objective nothing changes at all.
- **Every controller is now checked against its objective**, in every mode, and the result is reported: `diagnostics.controller_mode` (the mode that ran) and `diagnostics.controller_check` (`enforces`, `violates`, `not-checked`). The CLI prints both lines.
- **A controller that does not enforce the objective is still returned, with a typed note**: `notes: [{kind: "controller-does-not-enforce", level: "soundness-caveat", summary, detail}]` on the synth response and in `--dump-json`. The text names the mode, the default mode for the objective, and how to ask for it (`--controller-mode <mode>` on the CLI, `options.controller_mode` on the API). **A consumer that deploys a controller should read `diagnostics.controller_check` and treat anything but `enforces` as "not shown to keep the objective".**
- **The run-level verdict reads the check.** Both notes are carried in `verdict.notes`. Beside `controller-does-not-enforce`, `verdict.outcome` stays `holds` (a controller exists) and `verdict.strict_outcome` is `unknown` with the note's summary as `verdict.strict_reason`; `--strict` (or `MUNUNU_STRICT=1`) then exits `3`. `controller-not-checked` changes neither reading. Under `--json` the two new prose lines go to stderr like the rest.
- **`projection` by name still works** and still returns the winning region; on an objective with a least fixpoint it now carries the note.
- **A consumer that sends `controller_mode: "projection"` on every request keeps the old controllers** and now gets the note. To get the default, omit the option.
- **Two fixes change controllers in the named modes too.** `functional`, `signature-memory` and `permissive` followed stale ranks on a recurrence or response objective where some goal states are losing, and could loop between two states that are never a goal. `product-game` never advanced from its first obligation. Both are fixed; a controller from these modes on such objectives can differ.
- **Removed output:** the CLI's `[SOUNDNESS WARNING] Trust level: LOW` block of `context synth` and the message `Warning: positional strategy extraction used on alternation depth …` are gone; the check and the note replace them. The diagnostics message that named the mode by an internal name (`Controller mode: Projection.`) now uses the name the surfaces take (``Controller mode: `projection`.``); read `diagnostics.controller_mode` instead of the message.
- **JSON shape:** on the synth response and in the `--dump-json` summary, `diagnostics` gains `controller_mode` and `controller_check` (strings, absent when no controller was built) and the top level gains `notes` (an array, absent when empty). No member is removed or renamed.

## What is not guaranteed

With no mode named, a controller that enforces the objective is returned in every shape measured but these, and each of these is reported by the note ("no mode builds a controller that enforces the objective"), not silent:

- two or more least fixpoints under `may_disable_all`;
- hand-written formulas that accept a plant on which no single controller wins: a conjunction of two reachabilities, the response fixpoint with a bare goal. `realizable` there is the per-state reading of the formula.

`parity-game` controllers are not checked (`controller_check: "not-checked"`, note `controller-not-checked`).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none known (its use of controller synthesis was not checked in its repository). If it synthesises with no mode named from an objective with a least fixpoint, the controller it receives keeps fewer moves and enforces the objective | read `diagnostics.controller_check` before using a controller |
| **monono** | none known: the verify path does not synthesise (its use of controller synthesis was not checked in its repository) | none unless it synthesises; then as above |
| **mununu-ui** | it sends `controller_mode: "projection"` by name on every synthesis request and labels that choice "(default)", so it keeps receiving the winning region, now with `notes` and `diagnostics.controller_check: "violates"` on liveness objectives, which it does not show. The controller graphs of declared controllers change to the default mode's | regenerate the API types; send no mode unless the user picks one; show `notes` and the check (filed as mununu-ui#97) |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1433. The rule is the maintainer's ruling on it: for an objective with a least fixpoint, the default controller mode becomes one that enforces the objective; `projection` stays available by name.
- **Class:** `controller-does-not-enforce` in [`docs/defect-classes.md`](../defect-classes.md), with the measured table (objective shape × mode × `may_disable_all`).
- **Tests:** `x1433_every_mode_enforces_the_objective_or_says_it_does_not`, `x1433_the_rank_a_strategy_follows_is_the_rank_in_the_winning_region`, `x1433_context_synth_default_controller_enforces_the_response_of_the_issue`, `x1433_the_synth_route_defaults_to_a_controller_that_enforces`.
- **Image-sweep:** not run. No SystemVerilog, SVA or BTOR2 path reads the changed synthesis code; the one shared change is in the 2-valued fixpoint evaluator's rank record, which changes no satisfaction set (stated in the pull request).

## Not covered here

- Withholding a controller that fails the check. It is returned with the note; whether the default should refuse to return it is put to the maintainer in the pull request.
- A controller that enforces in the open cases above.
- The `parity-game` disagreement on plants whose states mix controllable and uncontrollable moves (#1420), and a check for `parity-game` controllers.
- A controller written with `--emit-dsl` and composed back with its plant by hand: the emitted automaton does not claim the labels it withholds, so the composition does not block them. Observed while building the test oracle; reported in the pull request, not changed.

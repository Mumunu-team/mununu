# Consumer briefing: a controller enables labels, is checked on the plant composed with it, and is withheld when it fails (2026-12)

> Source of truth: [`ControllableChoices`](../../crates/mununu-core/src/mu_calculus/evaluator.rs), [`Context::check_closed_loop`](../../crates/mununu-core/src/context/enforcement.rs), [`ControllerSynthesis`](../../crates/mununu-core/src/context/mod.rs), [`ControllerGraphStatus`](../../crates/mununu-core/src/api/models.rs) — surface: CLI+API

**Audience:** anyone who takes a controller or a realizability answer from `mununu context synth`, `POST /api/v1/context/synth`, the controller graphs of `POST /api/v1/context/graphs`, or a `controllers { }` block; anyone who composes a controller written with `--emit-dsl` back with its plant; anyone who reads `realizable` or `verdict` from a synthesis.

## TL;DR

- **Answers change from `realizable` to `unrealizable`** on a plant where a controllable label has two targets from one state and the objective needs the good one. A controller enables or disables labels; which transition of an enabled label fires is the plant's choice (the maintainer's ruling of 2026-12-30, #1469). Before, one good transition was enough and the controller that came back reached the bad target. Objectives where every target of the label is winning, or another label has only winning targets, are unchanged.
- **A controller that fails its check is no longer returned.** The check now runs on the plant composed with the controller (#1470): it fails a controller that omits an uncontrollable move of the plant, has no state for where the plant can go, stops the plant where the plant has a controllable move (unless `may_disable_all`), or leaves a run that violates the objective. When it fails, the controller is **withheld** (#1471): `outcome` is `unknown`, **`realizable` is absent** (it was `true`, or `false` beside an abstention), `controller_withheld` is `true`, the controller fields are empty, `--emit-dsl` writes no file, and the note `controller-does-not-enforce` says which mode built the controller and what failed. **A consumer that reads `realizable` as a boolean must now handle its absence**; read `verdict.outcome` (`holds` / `violated` / `unknown`).
- **Exit codes.** A withheld controller is outcome `unknown`, which exits `0` by default and `3` under `--strict` (or `MUNUNU_STRICT=1`), as a strict `unknown` did before. A caller that gates on the exit code without `--strict` must read `verdict.outcome`.
- **`X b`, `X (X b)` and other objectives with leading steps get a real controller.** They used to get a controller cut at the first step (one state, no move) that was reported `enforces`. The controller now has a state per leading step (`<plant state>__step_<n>`) and then follows the plant (`<plant state>__free`).
- **With no mode named**, the first mode is `projection` for an objective with no least fixpoint and `functional` otherwise; with two or more least fixpoints `functional` is now tried before `product-game` (it was `product-game` first). When the first mode's controller fails the check the others are tried as before; the result now names the modes that failed in `diagnostics.controller_modes_failed` (and in a message).
- **A `parity-game` controller is a strict `unknown`.** It is not checked (`controller_check: "not-checked"`); `outcome` stays `holds`, `verdict.strict_outcome` is now `unknown`, and `--strict` exits `3` (#1420).
- **The CTXDSL text of a controller changes** (`--emit-dsl`, `--output-format ctxdsl`, `controller_content`). The labels the controller holds and never enables are written on a state no move reaches, `withheld_labels`, so they are in the automaton's alphabet and the controller composed with its plant, as written, stops them. Before, a label withheld in every state was absent from the text and the composition left it to the plant. A controller is now deterministic over labels: where a label has several targets, or the plant several initial states, a controller state stands for a set of plant states and is named `<first state>__or_<n>_more`. State counts and structural hashes of controllers change accordingly.
- **`POST /api/v1/context/graphs` with `include_controllers`** gains `controllers`: one row per declared controller with its `outcome`, `controller_mode`, `controller_check`, `controller_modes_failed`, `controller_withheld`, `notes`, and `drawn`. A controller that failed its check is not drawn (before, the check was dropped and it was drawn); a declaration that cannot be synthesised has a row with the reason (before, it was skipped in silence).
- **JSON shape:** the synth response and `--json`: `realizable` becomes optional; `controller_withheld` (boolean, absent when false) is new; `diagnostics.controller_modes_failed` (array of strings, absent when empty) is new. The graphs response gains `controllers` (absent when empty). Nothing is renamed.
- **Message text changes:** the note `controller-does-not-enforce` now starts `Not decided.`; the `--dump-json` and text reports say `Realizable: not decided` and `FAILED its check on the plant composed with it; WITHHELD`.

## What is not guaranteed

With no mode named, a run can end `unknown` with "No mode builds a controller that passes the closed-loop check". Measured cases:

- two or more least fixpoints under `may_disable_all` (`product-game` has no idle step);
- formulas whose game is won state by state on a plant where no single controller wins: a hand-written conjunction of two reachabilities, the response fixpoint with a bare goal, and a plant where two targets of one label are both winning and need different labels next.

Synthesis does not tell "no controller exists" from "these modes do not build it"; `unknown` covers both.

The 3-valued evaluation of the controllable step, and `parity-game`'s own game, still read a controllable label per transition; see "Not covered here" (#1473).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none known (its use of controller synthesis was not checked in its repository). If it synthesises: `realizable` can be absent, a controller can be withheld, and an objective that relied on the good target of a forking controllable label is now unrealizable | read `verdict.outcome`, not `realizable`; treat `controller_withheld` as "no controller" |
| **monono** | none known: the verify path does not synthesise (its use of controller synthesis was not checked in its repository) | none unless it synthesises; then as above |
| **mununu-ui** | the typed client reads `realizable` as a required boolean and has no field for `controller_withheld`, `diagnostics.controller_modes_failed` or the graphs response's `controllers`; a withheld controller would show as "unrealizable" | regenerate the API types; show the third state and the per-controller rows (mununu-ui#99) |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1469, #1470, #1471; the strict reading of an unchecked controller from #1420. The rules are the maintainer's rulings of 2026-12-30, recorded in [`docs/synthesis.md`](../synthesis.md).
- **Class:** `controller-does-not-enforce` in [`docs/defect-classes.md`](../defect-classes.md), with the two measured tables.
- **Tests:** `x1469_a_controllable_label_with_two_targets_is_the_plants_choice`, `x1433_every_mode_enforces_the_objective_or_says_it_does_not`, `x1470_a_controller_that_omits_a_move_of_the_plant_fails_the_check`, `x1470_the_leading_steps_of_an_objective_are_peeled_down_to_its_core`.
- **Image-sweep:** not run; the pull request says what reads the changed evaluator code.

## Not covered here

- The controllable step of the 3-valued evaluation (KMTS, `KleeneT` / `KleeneF` / `KleeneBot`) and of `parity-game`'s own game: still one good transition (#1473).
- A check for `parity-game` controllers.
- A controller for the open cases above.
- The context summary's `realizable` for a declared controller that was not synthesised.

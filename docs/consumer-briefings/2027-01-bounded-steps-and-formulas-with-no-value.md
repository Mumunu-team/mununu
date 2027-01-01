# Consumer briefing: step bounds, and formulas that have no value (2027-01)

> Source of truth: [`eval_modal_generic`](../../crates/mununu-core/src/mu_calculus/evaluator.rs), [`ParseError::NegatedVariable`](../../crates/mununu-core/src/mu_calculus/parser.rs) — surface: CLI+API

**Audience:** anyone who writes a μ-calculus formula with `steps <= N`, `ctrl = controllable` or a `!` above a fixpoint, for `context eval`, `context synth`, `verify`, `btor2 cegar`, `sv cegar` or a `@mununu_guarantee`.

## TL;DR

- **Verdicts change for a formula with `steps <= N`.** `<(steps <= N)> p` was false in a state with a move of the environment that does not lead to `p`, even when another move does. It now holds there, as `<> p` does. A `violated` that rests on it can become `holds`, and under a `!` a `holds` can become `violated`.
- **A bounded controllable box with a `labels` or next-state filter** was false where it should hold. It is now the plain box, repeated.
- **A formula that negates its own fixpoint variable is refused.** `mu X. (!X)` has no value. Its evaluation never ended, and an API request with it ran until its time was up. It is now an input error that names the variable and the formula. As a `@mununu_guarantee` it was reported `holds` (`decided_by: constant`); it is now left out with every other annotation that does not parse, and the `annotation-properties` note names it. Until mununu#1525 such a run can still end `holds`; from that change on it is a `skipped` row and the strict outcome is `unknown`.
- **A `ctrl` guard over a predicate cube is often undecided.** In `btor2 cegar` and `sv cegar`, one step of the cube stands for every value of every input, the controller's and the environment's, also with `--controllable`. It was read as one move of the controller, so `[(ctrl = controllable)] p` held where one successor has `p`: a false `holds` on 6 of the 16 1-bit designs with one input of each player. The answer is now definite only where it does not depend on who owns which input, and undecided otherwise. There is no flag that makes the cube tell them apart. Use `btor2 game` for a question of the form "can these inputs force this atom".
- **`AG EF p` written with a `!` above a fixpoint** is now classified as `AG EF p`. Under `sv verify-auto --fault` with `--engine exact-symbolic` it is skipped, where it was reported `holds`.
- **A formula with none of these is unchanged.**

## What a bound means

`<(steps <= N)> p` is "`p` after some number of steps from 1 to N"; `[(steps <= N)] p` is "`p` after every number of steps from 1 to N". The state itself does not count. `steps <= 0` is `p` at the state itself. This was the meaning before, and it is now written in [`wiki/Mu-Calculus-Reference.md`](../../wiki/Mu-Calculus-Reference.md).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a formula with `steps` or a negated fixpoint variable | rerun a recorded verdict of a formula with `steps` or of a guarantee that negates its own variable; no template that mununu ships uses either |
| **monono** | the same | the same |
| **mununu-ui** | a formula that negates its own variable gives an error at once, and not a timeout | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1519 and #1520. Release 0.5.12 has both defects.
- **Class:** `formula-operator-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `r1519_a_bounded_diamond_asks_for_one_path`, `x1519_a_step_bound_is_the_step_repeated`, `x1519_a_ctrl_step_over_a_cube_is_right_for_every_design`, `r1520_a_fixpoint_that_is_not_monotone_does_not_parse`, `x1520_no_route_takes_a_fixpoint_that_is_not_monotone`.

## Not covered here

- The meaning of a step with `ctrl = environment` and of `<(ctrl = controllable)>`: see [the briefing on the `ctrl` operators](2027-01-four-ctrl-operators.md). A bounded step follows the step without the bound.
- The symbolic engines over a predicate cube still refuse `steps`. Write the steps out: `<> (p || <> p)` for `<(steps <= 2)> p`.

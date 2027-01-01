# Consumer briefing: one meaning for the four `ctrl` operators (2027-01)

> Source of truth: [`ctrl_step`](../../crates/mununu-core/src/mu_calculus/ctrl_step.rs) — surface: CLI+API

**Audience:** anyone who writes `<(ctrl = controllable)>`, `<(ctrl = environment)>` or `[(ctrl = environment)]` in a formula for `context eval`, `context synth`, `verify` or `btor2 cegar`, and anyone who reads a counterstrategy.

## TL;DR

- **Verdicts change for a formula with one of these three operators.** They had a different meaning in each evaluator. Each now has one, in every verb.
- **`[(ctrl = controllable)]` does not change**, and neither does a formula with no `ctrl`. An objective written with the controllable box, and every `ltl` objective, keeps its verdict.
- **`<(ctrl = controllable)> p` is now "the controller can force a step into `p`".** The environment's moves count: each has to lead to `p`. In `context eval` they did not, so a `holds` can become `violated`.
- **`[(ctrl = environment)] p` is not "every environment move leads to `p`".** It is the negation of `<(ctrl = controllable)> !p`. To ask about every move of the environment, name its labels: `[(labels = {…})] p`.
- **A counterstrategy no longer lists states that the controller wins from.** The environment's region is now the complement of the controller's.
- **`context synth` checks a controller built for `<(ctrl = controllable)>`.** It was reported `not-checked`, a strict `unknown`. Every mode now gives the same answer; `parity-game` read the diamond as the box.

## The four operators

| Operator | True at a state where |
|---|---|
| `[(ctrl = controllable)] p` | every environment move leads to `p`, and: no controllable move, or one controllable label has all its outcomes in `p`, or there is an environment move to wait for |
| `<(ctrl = controllable)> p` | every environment move leads to `p`, and a step is taken: one controllable label has all its outcomes in `p`, or there are only environment moves, at least one |
| `<(ctrl = environment)> p` | `[(ctrl = controllable)] !p` is false |
| `[(ctrl = environment)] p` | `<(ctrl = controllable)> !p` is false |

Where the environment's moves all lead to `p` and every controllable label leads out of it, the box is true (the controller waits) and the diamond is false.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a formula with one of the three operators | search your formulas for `ctrl = environment` and for a diamond with `ctrl = controllable`; rerun those. No template that mununu ships uses them |
| **monono** | the same | the same |
| **mununu-ui** | the counterstrategy graph of a formula with a controllable box can have fewer states; `diagnostics.controller_check` of a controllable diamond is now `enforces` or `violates` | none |

No JSON field, flag or route changes.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1521 and #1490. Release 0.5.12 has both defects.
- **Class:** `formula-operator-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1521_every_reader_gives_the_four_operators_one_meaning`, `x1521_a_definite_ctrl_step_is_the_step_of_every_completion`, `x1521_a_controller_for_a_diamond_takes_the_step`.

## Recorded results that moved

Every formula of the CTXDSL examples in this repository was run on the build before and after. One result line moved: `sending_reachable` of `examples/industrial/codesign_uart` holds in 4 of its 16 composed states, where it held in 8. Its verdict stays `violated`.

## Not covered here

- `btor2 game` and the exact engine on RTL give the verdicts they gave. There one step is an input of the environment and then one of the controller, and the box and the diamond are the same question.
- A controller for an objective with a step of the environment, with a negated controllable step, or with a controllable diamond that also names labels, a state condition or a step bound, is still reported `not-checked`, with the reason.
- A `ctrl` guard over a predicate cube stays undecided where the answer depends on which player owns which input.

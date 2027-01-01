# Consumer briefing: a filter beside `ctrl` limits the controller's choice only (2027-01)

> Source of truth: [`ctrl_step`](../../crates/mununu-core/src/mu_calculus/ctrl_step.rs) — surface: CLI+API

**Audience:** anyone who writes `ctrl = controllable` or `ctrl = environment` together with `labels`, `req_next`, `forb_next`, `req_cur` or `forb_cur` in a formula for `context eval`, `context synth` or `verify`.

## TL;DR

- **Verdicts change for a guard with `ctrl` and another filter.** `[(ctrl = controllable, labels = {go})] p` ignored an environment move `fault` that leads out of `p`, so it could hold where the controller cannot keep `p`. It is now false there.
- **A guard with `ctrl` alone does not change**, and neither does a guard with no `ctrl`. No template or example that mununu ships combines the two.
- **A label with an outcome outside the filter does not answer the step.** The plant picks the outcome of a label. Until now the outcomes outside the filter were left out.
- **`context synth` checks a controller of such an objective against every move of the plant.**

## What a filter means now

| In a guard with `ctrl` | Meaning |
|---|---|
| `labels`, `req_next`, `forb_next` | which labels the controller may choose: one whose every outcome passes them and is in `p`. "Nothing to choose" is "no controllable move passes them" |
| an environment move, in or out of them | has to lead to `p` |
| `req_cur`, `forb_cur` | where they fail the step is not asked: both boxes are true and both diamonds false, as before |
| `ctrl = environment` | the exact negation of the controller's operator with the same filters |

A diamond can become true: `<(ctrl = controllable, labels = {go})> p` holds in a state with good environment moves only. There is nothing to choose, and a step is taken.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a formula with `ctrl` and another filter in one guard | search for `ctrl =` beside `labels`, `req_` or `forb_` and rerun those formulas |
| **monono** | the same | the same |
| **mununu-ui** | no field changes | none |

No JSON field, flag or route changes.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1538. Release 0.5.12 has the defect.
- **Class:** `formula-operator-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1538_the_filters_limit_only_the_controllers_choice`, `x1538_a_controller_for_a_filtered_box_answers_the_environment_too`, `x1538_a_step_of_both_players_is_the_step_of_every_split`.

## Not covered here

- The symbolic engines over a predicate cube and the exact engine on RTL refuse `ctrl` with another filter, as before.
- `context synth` reports a controller for a controllable diamond with another filter as `not-checked`, as before.

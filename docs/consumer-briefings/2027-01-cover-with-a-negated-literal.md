# Consumer briefing: a cover with a negated literal was decided on the wrong question (2027-01)

> Source of truth: [`invert`](../../crates/mununu-core/src/mu_calculus/invert.rs) — surface: CLI+API

**Audience:** anyone who reads a `cover` verdict of `sv verify-auto`, or a counterstrategy of `context eval`, `context synth` or `context graph`.

## TL;DR

- **Verdicts change, in both directions.** A `cover` with a negated literal (`!st[0]`, `!full && en`) whose row says `decided_by: reach-rescue` could be wrong: `holds` for a cover that is never reached, `violated` for one that is. It is now decided on its own question.
- **A cover decided by another engine** (`exact-symbolic` and the rest), and one with no negated literal, is unchanged.
- **The counterstrategy of a formula with a negated atom** had states in which the formula holds. They are no longer listed. The outcome of the formula was right and is unchanged.
- **A counterstrategy of a formula with no value is refused.** `mu X. (!X)` negates its own variable. `context graph --counterstrategy` drew a region for it; it now exits with an error that names the variable.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `cover` row with `decided_by: reach-rescue` can move between `holds` and `violated`, and the run's outcome and exit code with it | rerun every recorded `cover` whose text negates a literal and whose row names `reach-rescue`; do not keep the old verdict |
| **monono** | the same | the same |
| **mununu-ui** | the counterstrategy graph of a formula with a negated atom has fewer states | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1517. Release 0.5.12 has the defect.
- **Class:** `formula-negation` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1517_the_negation_is_the_complement_of_the_formula`, `x1517_the_bad_of_an_ef_dual_is_its_target`, `r1517_the_environment_does_not_win_where_the_formula_holds`, `e2e_x1517_a_cover_with_a_negated_literal_is_decided_on_its_own_dual`.

## Not covered here

- The counterstrategy of a formula with `[ctrl = controllable]` can still list states the controller wins from: the evaluator does not read `<ctrl = environment>` as the exact complement. The verdict does not depend on it.
- A formula that negates its own fixpoint variable is refused on every surface by #1520: see the briefing on step bounds of this month.

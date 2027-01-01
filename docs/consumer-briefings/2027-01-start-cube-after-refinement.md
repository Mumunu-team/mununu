# Consumer briefing: the cube engines read a property where the design starts (2027-01)

> Source of truth: [`verify_auto`](../../crates/mununu-core/src/planner/entry.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto` with `--engine symbolic`, `--engine explicit` or the predicate-cube members of a portfolio, and anyone who keeps a verdict of theirs.

## TL;DR

- **A `holds` from a cube engine could be wrong, and so could a `violated`.** When the engine added a predicate to refine its abstraction, it read the verdict as if that predicate were false at the start. Where it is true at the start, the property was read at a state the design does not start in.
- **Example:** a register goes to 3 in the first cycle after reset, while a counter is 0. `--engine symbolic` answered a strict `holds` for "the register is never 3". The answer is now right.
- **The default run asks the exact engine first**, and its verdicts do not change. A cube verdict ships where the exact engine gives up, or where you ask for the cube engine.
- Release 0.5.12 has the defect. No flag, route or JSON field changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf**, **monono** | a row with no `decided_by` comes from a cube engine; it can go from `holds` to `violated` or `unknown`, or the other way | rerun the rows that a cube engine decided |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- Found while #1526 was fixed: with `--fault st:1`, `--engine symbolic` gave `holds` for an invariant that one fault breaks.
- **Class:** `initial-cube-doubt` in [`docs/defect-classes.md`](../defect-classes.md).
- **Test:** `a_refined_cube_is_read_where_the_design_starts`.

## Not covered here

- `btor2 cegar` and `sv cegar` report how many cells satisfy the formula, not a verdict at the start. They do not change.
- `sv verify-recoverability` and the other verbs with their own cube ladder read the start correctly before this.

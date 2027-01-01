# Consumer briefing: in `btor2 game`, whoever breaks a constraint loses (2027-01)

> Source of truth: [`cpre_controllable`](../../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs) + [`btor2_game_handler_impl`](../../crates/mununu-core/src/api/handlers.rs) — surface: (CLI+API) — `btor2 game` / `POST /api/v1/btor2/game`

**Audience:** anyone who runs `btor2 game` on a file with `constraint` lines.

## TL;DR

- **`unrealizable` can become `realizable`.** The environment could win by an input that breaks a `constraint`. It may not play one any more. Under `--fault` the same change turns `holds` into `violated`: the attacker is the controller.
- **The strategy, the counterstrategy and the starvation trace show legal inputs only.**
- **New note.** In a state where every input breaks a constraint the environment cannot move, and the controller wins. When the verdict depends on that, `notes` says so.
- **`--discover-assumptions` shows fewer assumptions.** One that the constraints forbid is not shown.
- **A file with no `constraint` keeps its verdicts.** Its strategy can show more inputs than before, or `complete: false` on a row: a row that left out an input the move needed was wrong.

## The rule

In a step the environment picks its inputs, then the controller picks its own.

| input | legal when |
|---|---|
| the environment's | the controller has some answer that keeps every `constraint` |
| the controller's | every `constraint` holds |

A constraint over the inputs of both players is the controller's to keep, as long as it can.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `realizable`, `outcome`, `strategy`, `trace`, `holds_under` and `notes` on a file with `constraint` lines | rerun those games |
| **monono** | the same | the same |
| **mununu-ui** | no field changes shape | none |

No flag or route changes. In the schema of the response four descriptions change and no field.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1537. Release 0.5.12 has the defect.
- **Class:** `doomed-prefix-read-as-a-run` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1537_whoever_breaks_a_constraint_loses`, `x1537_an_assumption_shown_is_one_the_environment_can_keep`, `x1537_an_attack_keeps_the_constraints_and_so_does_the_environment`, `x1537_the_cube_game_reads_a_constraint_as_the_exact_one`.

## Not covered here

- `btor2 verify --fault --target` has one player, who drives every input. It reads a constraint as before.

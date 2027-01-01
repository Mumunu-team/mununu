# Consumer briefing: in `btor2 game`, whoever breaks a constraint loses (2027-01)

> Source of truth: [`cpre_controllable`](../../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs) + [`btor2_game_handler_impl`](../../crates/mununu-core/src/api/handlers.rs) — surface: (CLI+API) — `btor2 game` / `POST /api/v1/btor2/game`

**Audience:** anyone who runs `btor2 game` on a file with `constraint` lines.

## TL;DR

- **`unrealizable` can become `realizable`.** The environment could win by an input that breaks a `constraint`. It may not play one any more. Under `--fault` the same change turns `holds` into `violated`: the attacker is the controller.
- **The strategy, the counterstrategy and the starvation trace show legal inputs only.**
- **New note.** In a state where every input breaks a constraint the environment cannot move, and the controller wins. When the verdict depends on that, `notes` says so.
- **Such a win is a strict `unknown`.** `outcome` and `realizable` do not change. `verdict.strict_outcome` is `unknown`, `--strict` exits `3`, and `strict_reason` says to check the constraints. A win that does not need such a state stays a strict `holds`. Under `--fault` the same goes for the `violated` of an attack.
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
| **rosf** | `realizable`, `outcome`, `strategy`, `trace`, `holds_under` and `notes` on a file with `constraint` lines; `verdict.strict_outcome` when the win needs a state with no legal input | rerun those games; on a strict `unknown`, read `strict_reason` |
| **monono** | the same | the same |
| **mununu-ui** | one new optional field, `no_legal_input` | none |

No flag or route changes. The schema of the response has one new optional field, `no_legal_input`: a text, present when the win needs such a state or when that could not be checked. Four descriptions change.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1537. Release 0.5.12 has the defect.
- **Class:** `doomed-prefix-read-as-a-run` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1537_whoever_breaks_a_constraint_loses`, `x1537_a_game_won_only_with_no_legal_input_is_a_strict_unknown` (CLI) and its `_over_http` twin, `x1537_an_assumption_shown_is_one_the_environment_can_keep`, `x1537_an_attack_keeps_the_constraints_and_so_does_the_environment`, `x1537_the_cube_game_reads_a_constraint_as_the_exact_one`.

## Not covered here

- `btor2 verify --fault --target` has one player, who drives every input. It reads a constraint as before.

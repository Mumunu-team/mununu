# Consumer briefing: `--engine symbolic` reads a predicate over an input with the next cycle's input (2027-01)

> Source of truth: [`symbolic_cube_verdicts`](../../crates/mununu-core/src/adapter/btor2/symbolic_engine.rs) — surface: CLI+API — `btor2 cegar`, `sv cegar` and `sv verify-auto`, each with the symbolic engine

**Audience:** anyone who runs `--engine symbolic` (API `engine: "symbolic"`) with a predicate that reads an input of the design, directly or through a wire.

## TL;DR

- **Some answers were wrong and change.** The engine read such a predicate in the next state with the current cycle's input. For `q' = a`, the false property "the next `q` equals the next `a`" was reported as holding in every state.
- **Run these again** if a predicate relates a register and an input, such as `q == a`, and the run used `--engine symbolic`.
- **More answers:** a predicate that fixes an input, such as `a == 1`, used to end in a skip with a message that called it a mununu defect. It is decided now.
- **Unchanged:** the default engines, predicates over registers only, and the shape of every report.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | only runs that ask for the symbolic engine | run again those with a predicate over an input |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. No tool version changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1563.
- **Class:** `free-cell-in-atom-cone` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1563_a_predicate_over_an_input_is_read_with_the_next_input_in_the_next_state`, `x1563_a_predicate_over_an_input_is_refused_by_both_relations`.
- **Image-sweep:** <sweep>

## Not covered here

- `sv verify-auto --engine symbolic` now decides assertions over an input that it used to leave to the exact engine. The start cell of a refined run is read correctly only with the fix of mununu#1535, so this change ships after that one.
- The lifted input counts towards the engine's bit cap, twice its width, so a wide input can reach the cap where it was skipped before.

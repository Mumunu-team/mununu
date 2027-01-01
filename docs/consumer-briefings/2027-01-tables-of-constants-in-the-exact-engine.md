# The exact engine reads a table of constants

> Source of truth: [`expand_read_only_memories`](../../crates/mununu-core/src/adapter/btor2/rom.rs) — surface: CLI+API (every verb that runs the exact engine)
> Audience: consumers that run `sv verify-auto` with `--strict` on designs with `assume` statements, and consumers that read which engine decided a row.

## TL;DR

- **A strict `unknown` can become a strict `holds`.** On a design with a full `case` of constants, mununu could not tell whether the applied assumptions hold an input at one value (`stopped-by-ties-not-decided`). It can now.
- **Where the assumptions do hold the input and a register stops because of it,** the strict outcome stays `unknown`, and the note is `stopped-by-ties`, which names the register and the input. `--accept-stopped` applies.
- **Other questions on such designs are decided too:** whether a `disable iff` leaves the assertion enabled, and rows that the exact engine refused, recoverability included. `decided_by` can name another engine than before.
- **The reason of a question that stays open** names a limit only when a limit stopped it.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the strict outcome and the notes, as above | read the note by `kind` |
| **monono** | the same. A gate with `--strict` can pass where it did not | run the gates again |
| **mununu-ui** | nothing | nothing |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1546.
- **Class:** `constant-memory-in-the-cone` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1546_a_memory_that_is_never_written_is_a_function_of_its_address`, `x1546_a_memory_that_is_not_a_table_of_constants_is_left_as_it_is`, `x1546_a_tie_is_decided_on_a_design_with_a_table`, `e2e_x1546_a_tie_is_decided_on_a_design_with_a_table`.

## Not covered here

- A memory that the design writes, and a table of more than 1024 words counted once for each read: the exact engine refuses them as before, and other engines answer.
- No field, flag or route changes.

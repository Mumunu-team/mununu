# Consumer briefing: a construct the synthesis front end does not read is named (2027-01)

> Source of truth: [`unread_construct_refusal`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API — every `sv` verb and route that lifts SystemVerilog

**Audience:** anyone who runs mununu on SystemVerilog that declares named sequences, checkers or clocking blocks.

## TL;DR

- **The error names the construct and its line.** Before, the run ended with the front end's syntax-tree dump and `Feature unimplemented`.
- **It says what to do.** Put the construct, with the assertions that use it, between `` `ifndef SYNTHESIS `` and `` `endif ``. The circuit is then read without it, and the assertions are still checked.
- **Unchanged:** these designs still fail without the guard. Every verdict, the JSON shape, the exit codes and the flags are the same.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the text of this one error | none, unless you match on `Feature unimplemented` |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1560 (the fifth item).
- **Class:** `construct-the-front-end-does-not-read` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1560_a_construct_the_front_end_does_not_read_is_named_with_its_place`, `e2e_x1560_the_guard_the_refusal_offers_keeps_the_assertions`.

## Not covered here

- Reading these constructs without the guard.
- The other items of #1560.

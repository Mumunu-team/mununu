# Consumer briefing: a name on an inverted BTOR2 output is the inverse (2026-12)

> Source of truth: [`parse`](../../crates/mununu-core/src/adapter/btor2/parser.rs) — surface: CLI + API (every `btor2` verb and its HTTP peer)

**Audience:** anyone who gives mununu a BTOR2 file that yosys did not write.

## TL;DR

- **A verdict changes, on one input shape.** BTOR2 writes "the inverse of node N" as the operand `-N`. A named output written that way (`7 output -3 q_n`), and a named `uext` / `sext` by 0 of one (`7 uext 1 -3 0 q_n`), was read as a second name for the register behind node N. A property over `q_n` was decided on `q`: a false `holds` or a false `violated`.
- The name now stands for the inverse, as it does for the `not` node yosys writes.
- **Designs lifted from SystemVerilog are not affected**: yosys writes `assign q_n = ~q` as a `not` node, which was already read correctly. Nothing changes for `sv` verbs.
- No JSON shape changes, no flag changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none if every BTOR2 you submit comes from the SV lift; otherwise a property over a name on an inverted output may change its answer to the correct one | re-run such a property if you have one |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1458, found by reading while fixing mununu#1369 and reproduced on 2026-12-31: on a register `q` that stays 0 with `output -3 q_n`, `btor2 verify-recoverability --target "q_n == 0"` answered `holds` and `--target "q_n == 1"` answered `violated` (the exact engine). Both are now the opposite, and equal to the answers on the same design written with a `not` node.

Image sweep (`make e2e` in `mununu-sva`) on the code head 2bf73de7: 156 passed, 0 failed, 0 CRASHED.

## Not covered here

- `btor2 verify-liveness` with a request or grant over a named inverted output, and the vacuity probe of `verify-recoverability` on one, refuse the name as they did before: those monitors bind a register, an input or an output's plain driver. A mununu limitation; write the inverse as a `not` node behind a plain output.
- `bad`, `constraint`, `fair` and `justice` lines with an inverted operand were already read with their sign.

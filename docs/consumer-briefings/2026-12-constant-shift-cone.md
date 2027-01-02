# Consumer briefing: a register shifted by a constant past its width is decided on the right bits (2026-12)

> Source of truth: [`bit_cone`](../../crates/mununu-core/src/adapter/btor2/dep_graph.rs) — surface: CLI+API

**Audience:** anyone who reads a verdict from the exact engine on a BTOR2 file that shifts or rotates a register by a constant.

## TL;DR

- **A verdict can change, from holds to violated or the reverse.** The exact engine keeps only the register bits a property can depend on. For some constant shifts it kept the wrong bit and fixed the right one to 0. A property over `x >>> 6` on a 5-bit `x`, which is `x`'s sign bit, was reported holds where a run violates it.
- **What is affected:** an arithmetic right shift by the register's width or more; and, in a BTOR2 file, a constant shift or rotate amount that is written as a negative decimal, read through an inverted operand, or wider than 128 bits. A shift by a signal, and a plain shift by less than the width, were right.
- **SystemVerilog:** we have no design that shows it. In the two lifts we tried (`>>> 6` and `>>> -1` on a signed 5-bit register), yosys turns a shift by a constant into single bits before mununu reads the model, and those bits were right. The defect needs a BTOR2 file in which the shift is still an operator: one written by hand, or by another tool.
- **To check a stored verdict on an older build:** run it again with `MUNUNU_COI=signal`, which keeps whole registers and does not have the defect. A different answer is this one.
- **The simulator** behind trace replay rotated by the low 32 bits of a wider amount; it reads the whole amount now.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a verdict on a BTOR2 file with such a shift may change; none is expected on a SystemVerilog design | re-run the properties of BTOR2 files that did not come from the SystemVerilog lift and hold such a shift |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1499.
- **Class:** `dependency-the-cone-leaves-out` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1499_a_bit_outside_the_cone_never_changes_the_result_for_every_operator`, `x1499_a_shift_by_a_constant_past_the_width_gives_the_verdict_of_the_whole_register`, `x1499_a_shift_amount_is_read_whole_at_every_width_of_the_amount`.
- **Measured:** the end-to-end sweep in the `mununu-sva` image: 157 passed, 0 failed, 0 crashed, on 51419d00.

## Not covered here

- The size of the cone, and which designs fit the exact engine's cap: unchanged for the shifts that were right.

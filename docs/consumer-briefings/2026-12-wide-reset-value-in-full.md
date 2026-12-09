# Consumer briefing: a reset value wider than 128 bits is written in full (2026-12)

> Source of truth: [`inject_reset_init`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) — surface: CLI+API — `mununu sv verify-auto`, `POST /api/v1/sv/verify-auto`, and the other verbs that start a design after its reset (`sv verify-recoverability` under a pinned reset, `sv check-fsm`, `sv cdc-lint`)

**Audience:** anyone who verifies a design with a register wider than 128 bits whose reset value is not 0.

## TL;DR

- **A wrong verdict is fixed (#1284).** A register wider than 128 bits started at the low 128 bits of its reset value, with every bit above them 0. Measured on v0.5.11: a 200-bit register reset to `1 << 199` started at 0, and an assertion that bit 199 is set was `VIOLATED` with the counterexample `q=0`. The register now starts at its reset value.
- **Who is affected:** only a register wider than 128 bits whose reset value has a bit set above bit 127. A register that resets to 0, or to a value below 2^128, started right before and starts the same now.
- **A second reader skipped some literals.** When the model reads a memory, the reset value is read off the reset mux. That reader left a register free at the start when its reset literal was all ones or did not fit 128 bits. It now writes the value. A row that was `unknown` with `unestablished-initial-state` for that reason can become definite.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a verdict over a register wider than 128 bits with a nonzero high reset value can change (a false `violated` becomes `holds`; a `holds` that rested on the truncated value can become `violated`) | re-run any recorded verdict on such a design |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1284 (found by reading while fixing #1280; reproduced on v0.5.11 and on `main` on 2026-12-09).
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Test:** `x1284_a_reset_value_is_written_at_the_registers_full_width_by_both_readers` (`adapter/btor2/reset_init.rs`), over the register's width, the literal's spelling and the two readers.

## Not covered here

- The counterexample replay and the trace slice still read a cell wider than 128 bits as unknown; a report says so where it happens.
- A register no reset reaches, and a design with no reset, are separate rows of the same class.

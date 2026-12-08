# Consumer briefing: a register no reset reaches starts free, not at 0 (2026-12)

> Source of truth: [`inject_reset_init`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) — surface: CLI+API — `mununu sv verify-auto`, `sv verify-recoverability`, `btor2 verify-recoverability`, `sv check-fsm`, `sv cdc-lint` and their `/api/v1` routes

**Audience:** anyone who gates on `sv verify-auto` verdicts, or on the other verbs that start a run from the post-reset state.

## TL;DR

- **A wrong `holds` is fixed (#1280).** With the reset pinned inactive, the run starts from the state one reset cycle leaves. That cycle was simulated from zero in every register, and every register was then given the value it ended with. A register no reset reaches — `always_ff @(posedge clk) if (en) q <= !q;`, a data register with no reset branch — was therefore started at a value the design does not promise, usually 0, and an assertion could hold only because of it. On the issue's design `a_o == b_o` held; a bounded check with a free power-up refutes it at step 2.
- **Now** a register starts at a value only when the reset fixes that value: its next-value during reset reads the reset and constants, nothing else. Any other register has no `init` and is free at cycle 0.
- **What you will see on `sv verify-auto`.** A `holds` that needed the made-up value becomes `unknown` with `bottom_reason.kind = "unestablished-initial-state"`, and `registers` names the register. A `violated` whose cone reads such a register becomes the same `unknown`: a violation over a free start value is withheld, as it already was for a register that holds through reset. A property that holds for every power-up value still holds.
- **Designs that read a memory were already on this behaviour** (the pass reads their reset values off the reset mux and never wrote a value for a register without one), so their verdicts do not move.
- **The message and the schema text** of `unestablished-initial-state` now say "it holds through reset, or no reset reaches it". No field is added or renamed.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | rows over a design with a register the reset does not set can move from `holds` or `violated` to `unknown` / `unestablished-initial-state` | re-run recorded verdicts; where a row moves, give the register a reset value in the RTL or accept the `unknown` |
| **monono** | the same on `sv verify-auto` rows; `check-fsm`, `cdc-lint` and the recoverability verbs start from the same freer state | re-run recorded verdicts and compare |
| **mununu-ui** | the SVA panel shows the same verdicts the API returns; no shape change | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1280 (found on the released 0.5.11 while preparing course material).
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1280_a_register_no_reset_reaches_is_left_free` and `every_source_of_a_post_reset_value_is_an_init_or_left_free` (`adapter/btor2/reset_init.rs`).

## Not covered here

- A design with no reset at all still starts every register at 0 under `sv verify-auto`, and the report does not say so.
- `btor2 verify`'s explicit lift still derives its start state from one reset cycle simulated from zero.
- A register wider than 128 bits gets the low 128 bits of its reset value.
- What `check-fsm`, `cdc-lint` and the recoverability verbs report over a free start register was not measured for this fix.
- A value the reset fixes through logic other than a multiplexer (`rst & q`) is not recognised, and the register stays free.

# Consumer briefing: the declared reset is applied until the design settles; an `assume` that ties the reset is a tie (2026-12)

> Source of truth: [`reset_start`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) · [`frozen_by_ties`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) · [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API — `mununu sv verify-auto`, `sv` / `btor2 verify-recoverability`, `sv` / `btor2 check-fsm`, `sv cdc-lint`, `sv mutate`, `btor2 game`, `verify` (an `sv-yosys` source with `options.resets`) and their routes

**Audience:** anyone who runs an RTL verb with `--reset` (API `resets`), with `--pin` (API `pins`), or on a design whose source has an `assume` on its reset.

## TL;DR

- **The start state under a declared reset is the state the reset leaves once the design has settled (#1448).** The reset is held active, every pin at its value, every other input unknown, and the design is stepped from its initializers until its registers stop changing. Until now one reset cycle was read, and the pins were tied afterwards.
- **Verdicts that change, with a reset declared:**
  - a register behind a reset synchroniser, a shift vector or a stretcher now starts at its reset value (it kept its initializer, or started at any value). A false `violated` from such a start becomes `holds`; a `holds` that rested on the initializer can become `violated`;
  - a reset that acts only under a pinned input (a scan-reset mux, an enable, a strap) is now seen with the pin: the register starts at the value the pinned design has after reset;
  - a register with an initializer that a free input writes while the reset is held now starts at any value (it kept the initializer). A `holds` stays sound; a `violated` that needs that start carries `violated-from-free-start`.
- **`--strict`: a `violated` that only starts from a register the declared reset leaves at any value is now `unknown`** (exit 3 where it was 2). `outcome` and the default exit code are unchanged. That row of the strict reading held only with no reset declared.
- **A run held in reset is caught in more shapes (#1448).** The wrong level or a pin of the reset at its active level is now `unknown` (`held-in-reset`) also behind a shift-vector synchroniser, a glitch filter, an arithmetic test of the stages, and beside a register that counts or loads an input in reset. These were `holds`.
- **An `assume` in the source that holds a one-bit input at one value is read as the pin it amounts to (#1450), on `sv verify-auto`.** `assume property (@(posedge clk) !rst_n);` holds the design in reset: a `holds` under it is now `unknown` (`held-in-reset`, naming the assumption). `assume property (@(posedge clk) rst_n);` with no `--reset rst_n=…` gets a `reset-tied-not-declared` note when a register the property reads starts at a value that reset would replace, and a strict `unknown`.
- **New note kind `reset-not-settled`** (`sv verify-auto`, a scope caveat): the design was still changing after 64 reset cycles, and every register still changing then starts at any value.
- **`verify` with a sidecar `reset_sequence`:** the warning on `hold_cycles` above 1 ("a hold of several cycles is not modelled") is gone, since the reset is now applied until the design settles. A `hold_cycles` shorter than the settling time gets a new warning that names the cycles needed.
- **Changed note text:** `free-start-values` and `violated-from-free-start` under a declared reset now say the declared reset "applied until the design settles, does not leave them at one value"; `held-in-reset` and `reset-tied-not-declared` name the assumption when one wrote the tie. The kinds, levels and fields are unchanged; no JSON shape changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts under `--reset` on a design with a reset synchroniser, a gated reset or an initializer on an input-written register can change as listed; under `--strict`, exit 2 can become 3 on a `violated` from a free start; an `assume` that ties a reset now withholds a `holds` | re-run recorded verdicts taken with `--reset`; where a `violated` becomes a strict `unknown`, read the `violated-from-free-start` note and reset the register in the RTL or pin the gate |
| **monono** | the same; a harness that writes `assume property (!rst_n)` to "start in reset" gets `unknown` where it got `holds` | declare the reset with `--reset SIGNAL=low|high` and drop the assumption |
| **mununu-ui** | none: no route or wire type changes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1448 (the reset applied until the design settles, the pins tied first, the held-in-reset reading generalised), #1450 (an `assume` that ties the reset). Both found by the outside review of 2026-12-30.
- **The rule:** the maintainer's ruling on #1448. What was consulted is in [`docs/verifying-rtl.md`](../verifying-rtl.md#a-register-that-starts-at-any-value-free-start-values-violated-from-free-start-mununu1283).
- **Classes:** `post-reset-value-source` and `run-result-read-from-parts` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1448_the_reset_is_applied_until_the_design_settles` (`adapter/btor2/reset_init.rs`), `x1448_the_tied_reset_is_followed_through_whatever_carries_it`, `x1450_the_ties_an_assumption_writes`, `x1450_an_assumed_tie_reads_as_the_same_pin` (`adapter/btor2/held_in_reset.rs`), `x1448_a_violated_from_a_register_the_declared_reset_leaves_open_is_a_strict_unknown` (`run_verdict.rs`), `x1448_every_reader_of_the_start_state_starts_from_the_settled_reset` (`api/handlers.rs`).

## Not covered here

- A register assigned only in an asynchronous reset branch, with a declaration initializer of another value, is lifted by the frontend as the constant initializer: the reset's load is not in the model, and the run starts at the initializer. Open, part of #1448.
- A reset held for fewer cycles than the design needs to settle is not modelled.
- The assumptions of the source are applied by `sv verify-auto` only; the other verbs do not read them, so an `assume` ties nothing there.
- An assumption that contradicts a declaration or another assumption is #1449.
- The liveness verbs take no reset declaration (#1410).

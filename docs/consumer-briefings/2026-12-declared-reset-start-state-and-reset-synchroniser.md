# Consumer briefing: under a declared reset a register starts at its reset value, and a wrong level behind a reset synchroniser is `unknown` (2026-12)

> Source of truth: [`inject_reset_init`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) + [`held_in_reset`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

**Audience:** anyone who runs an RTL verb of mununu with `--reset` (API `resets`, a `verify` project source's `options.resets`) or with a `--pin` on a reset: `sv verify-auto`, `sv mutate`, `sv` / `btor2 verify-recoverability`, `sv` / `btor2 check-fsm`, `sv cdc-lint`, `btor2 game`, `verify` projects with an `sv-yosys` source.

## TL;DR

- **Verdicts change on designs whose registers have both a declaration initializer (or an `initial` value) and a reset branch with another value.** Under a declared reset such a register now starts at its **reset value**. It used to start at the initializer, with the reset held inactive from the first cycle, so the reset branch was never taken: `logic [1:0] q = 0;` beside `if (!rst_n) q <= 3;` started at 0, and `assert property (q != 3)` was `holds` while the report said `start_condition: "post-reset-of-declared-resets"`. It is now `violated`. A verdict can move in either direction: a `violated` that could only be reached from the initializer becomes `holds`.
- **The rule** (the maintainer's ruling of 2026-12-30 on mununu#1431): the declared reset is applied before the run starts; a register the reset assigns starts at its reset value and a declaration initializer does not override it; a register the declared reset does not assign keeps the start value it has. A register that the reset loads with something that is not a constant (`if (!rst_n) q <= d_i;`) and that has an initializer now starts at any value (it started at the initializer).
- **No change** with no reset declared, for a register with no initializer, for an initializer equal to the reset value, and for a register no reset reaches.
- **A wrong reset level behind a reset synchroniser is now `unknown`, not `holds`** (mununu#1432). The `held-in-reset` check of the previous briefing saw only registers that read the reset input directly. It now follows the reset through registers that only carry it (a two-flop synchroniser, an inverted stage, asynchronous assert with synchronous deassert, a reset-done flag). `--reset rst_n=high` on such a design with an active-low reset gave `holds` on `sv verify-recoverability`, also under `--strict`; it gives `outcome: "unknown"` with the `held-in-reset` note. The right level is not withheld. (On `sv verify-auto` the measured design was `violated` from a free start at either level, before and after: the registers behind the synchroniser have no start value.)
- **New note kind `reset-tied-not-declared`** (level `scope-caveat`), on `sv verify-auto` (`notes`) and the recoverability verbs (`lift_notes`), carried in `verdict.notes`: a reset tied with `--pin` at the level the design runs under, not declared, with a register the property reads left at a start value that reset would replace. `outcome` is unchanged (the verdict is correct for the design as pinned). **`verdict.strict_outcome` of a `holds` beside this note is `unknown`**, with the note's summary as `strict_reason`, and `--strict` exits `3`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | lanes that pass `--reset` on RTL whose registers carry declaration initializers that differ from their reset values: the verdict is now computed from the reset state. Lanes that tie the reset with `--pin` instead of declaring it: `outcome` unchanged, a `holds` can become a strict `unknown` (`reset-tied-not-declared`). A lane with the wrong level on a design with a reset synchroniser: `unknown` (`held-in-reset`) instead of `holds` | re-record the lanes that declare a reset on such RTL; replace a `--pin` of the reset by `--reset SIGNAL=low|high`; treat `held-in-reset` as a wrong declaration |
| **monono** | `@mununu_guarantee` rows checked under a declared reset on a module with initializers that differ from the reset values may move | if the engine pin moves to a build with this change, re-record under the declaration |
| **mununu-ui** | no RTL view; no shape change | none |
| any caller of the HTTP API | `resets` gives the reset start state on every route that takes it; a new note kind in `notes` / `lift_notes`; no shape change | read `verdict.strict_outcome`; nothing to change in requests |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | The UI does not run the RTL verbs. |

## Where a register starts under a declared reset

One reset cycle is read, with every other input and every power-up value unknown.

| the register | starts at | before |
|---|---|---|
| the reset loads a constant, no initializer | the reset value | the same |
| the reset loads a constant, an initializer with another value (synchronous or asynchronous reset, active low or high) | the reset value | the initializer |
| an initializer equal to the reset value | that value | the same |
| an initializer; no reset reaches the register, or it holds or counts from its own value through reset | the initializer | the same |
| an initializer; in reset the register loads an input or another register | any value | the initializer |
| no initializer, no constant reset value | any value (`free-start-values` names it) | the same |
| an initializer, behind a register that carries the reset (after a reset synchroniser) | the initializer; the first synchroniser stage starts at the asserted value, so the reset arrives during the run | the same |
| a memory; a `--cutpoint` | untouched | the same |

```bash
# the start state is the reset's: `q != 3` is violated at the first cycle
mununu sv verify-auto u1.sv --reset rst_n=low --json | jq '.verdict | {outcome, strict_outcome}'

# a pin is not a declaration: the verdict is for the design as pinned, and the strict reading says so
mununu sv verify-auto u1.sv --pin rst_n=1 --json \
  | jq '{outcome: .verdict.outcome, strict: .verdict.strict_outcome,
         note: [.notes[] | select(.kind == "reset-tied-not-declared") | .summary]}'
```

## Schema

No shape change. `reset-tied-not-declared` is a new value of a note's `kind` (a free-form string in the schemas).

## Provenance

- **Issues:** #1431 and #1432, each with the maintainer's ruling of 2026-12-30, on top of [`2026-12-reset-ruling-strict-outcome-and-held-in-reset.md`](2026-12-reset-ruling-strict-outcome-and-held-in-reset.md).
- **Class:** `post-reset-value-source` (the start state) and `run-result-read-from-parts` (the held-in-reset guard and the strict reading) in [`docs/defect-classes.md`](../defect-classes.md).
- **Practice consulted:** YosysHQ AppNote 011, "Design initialisation" ("SBY does not consider reset signals special"; the proof is started from reset with `initial assume(reset);`); the OpenTitan VC Formal script (`create_reset rst_ni -sense low`, then `sim_run -stable` and `sim_save_reset`); the OpenTitan JasperGold script (`reset -expr {!rst_ni}`). In each the declared reset is applied before the proof starts. None of these pages discusses a register with both an initial value and a reset branch; the rule for it is what applying the reset first gives. The VC Formal script runs the reset until the design is stable; mununu reads one reset cycle.
- **Tests:** `x1431_under_a_declared_reset_a_register_starts_at_what_the_reset_gives_it`, `x1431_every_reader_of_the_start_state_starts_the_register_at_its_reset_value`, `x1431_a_reset_tied_inactive_and_not_declared_is_named`, `x1431_a_holds_beside_a_reset_tied_and_not_declared_is_a_strict_unknown`, `x1431_a_holds_beside_a_reset_pinned_and_not_declared_is_kept_and_noted`, `x1432_the_tied_reset_is_followed_through_the_registers_that_carry_it`; end to end `e2e_x1431_a_register_with_an_initializer_starts_at_its_reset_value_under_a_declared_reset`, `e2e_x1432_a_wrong_level_behind_a_reset_synchroniser_is_unknown`.
- **Measured:** the two issues' four designs and nine neighbours, 43 CLI runs under `--strict`, on the linux build of this change in an image with the SystemVerilog toolchain; the rows that moved are the ones above, no other.
- **Image-sweep:** not run on the pull request's head; owed before merge.

## Not covered here

- A reset applied for more than one cycle. A register the reset reaches only through another register is not assigned by the one cycle read: it keeps its initializer, or starts at any value. Applying the reset until the design settles is not decided.
- `sv verify-liveness`, `btor2 verify` and `btor2 verify-liveness` take no reset declaration and are unchanged.
- A run held in reset that the guard still does not see keeps its `holds`: a register that loads a non-constant value while in reset, a register behind the synchroniser that counts while in reset, logic the constant propagation cannot fold. `btor2 game` is not guarded.
- A `--pin` of an input wider than one bit is not read as a tie by either check.
- The `reset-tied-not-declared` note is not produced by `sv` / `btor2 check-fsm`, `sv cdc-lint` or `btor2 game`.

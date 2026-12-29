# Consumer briefing: `check-fsm`, `cdc-lint`, `verify-recoverability` and `game` take the reset you declare and infer none (2026-12)

> Source of truth: [`hold_declared_resets`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) and [`declared_reset_pins`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs), read by [`fsm_encoding_scan`](../../crates/mununu-core/src/adapter/fsm_scan.rs), [`sv_cdc_lint`](../../crates/mununu-core/src/adapter/sv_verify.rs), [`apply_pins`](../../crates/mununu-core/src/adapter/recoverability.rs) and [`game_sound_posture_model`](../../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs) — surface: CLI + API (`btor2` / `sv check-fsm`, `sv cdc-lint`, `btor2` / `sv verify-recoverability`, `btor2 game`, and their `POST /api/v1/…` routes)

**Audience:** everyone who runs `check-fsm`, `sv cdc-lint`, `verify-recoverability` or `btor2 game --assume-clock-reset` on a design that has a reset, or who passes `--pin` on a reset to `verify-recoverability`.

## TL;DR

- **Action for every caller: declare the reset.** These verbs no longer find the design's reset for you; `sv verify-auto` and `sv mutate` stopped doing so in the previous change (mununu#1339). Pass `--reset rst_ni=low` (repeatable; API `resets: ["rst_ni=low"]`; the level is the one at which the reset is active), as the established formal tools have you do. The run then starts from the state the declared resets leave and holds exactly those inactive: for a design with one reset whose name contains `rst` or `reset`, that is the model you had before. **Without it nothing is held**: the reset is a free input, and a register the design does not initialise starts at any value.
- **What moves without a declaration:**
  - `check-fsm`: an FSM with no initializer can start in an illegal encoding, so a register that was `holds` can come back `violated`; the `free-start-values` note lists the registers and names `--reset`. In the liveness inventory, a register with no start value has no `reset_value` and `returns_to_reset` is `skipped`.
  - `sv cdc-lint`: a gray-coded bus whose registers start free can step by two bits on its first move; the row can come back `violated`, and the start-value line names `--reset`.
  - `verify-recoverability`: unchanged in the plain run with no `--pin` (nothing was held there before either).
  - `btor2 game --assume-clock-reset`: the reset stays the environment's, so a game that was realizable only because the reset was held comes back unrealizable; the response's new `notes` says no reset was declared.
- **`--pin` on a reset is a tie, not a declaration** (`verify-recoverability`). `--pin rst_n=1` used to write the post-reset start state too, when the pinned input looked like a reset. It now ties the input and nothing else, so registers with no initializer start at any value. Replace the pin of a reset by `--reset rst_n=low` (`resets`). Declaring and pinning the same signal is refused.
- **A functional input whose name looks like a reset is no longer held.** An input such as `rst_req` (a software reset request) on a register's mux was taken for an active-low reset and held at 1 on `check-fsm`, in the CDC gray-step query and in the game posture, hiding every run on which it falls. Those runs are now in the model: a `violated` row that appears this way is real.
- **`verify-recoverability --refine` with no `--partition` no longer partitions over the reset.** The automatic reset axis was inference. Name it: `--partition rst_n=0,1` gives the same cells as before. `--discover-assumptions` under a declared reset searches the declared-reset model directly.
- **New refusals on `verify-recoverability` (HTTP 400 on the API).** A `--partition` (API `partitions`) axis that is also declared with `--reset` or pinned with `--pin` is refused: it is held or tied, so there is nothing to partition over. Before, every cell was decided on the same model under different labels. A partition or pin name that is no input of the design is refused, and the message lists the inputs. With no reset declared, the report carries a `no-reset-declared` note.
- **New flag and request field** `--reset SIGNAL=low|high` / `resets` on `btor2 check-fsm`, `sv check-fsm`, `sv cdc-lint`, `btor2 verify-recoverability`, `sv verify-recoverability` and `btor2 game`. A name that is no input of the design is an error that lists the inputs.
- **Response shapes:** the request schemas of the six routes gain `resets`; `btor2 game`'s response gains `notes` (an array of strings, omitted when empty), on the CLI too. The `free-start-values` note on `check-fsm` and `verify-recoverability` says "no reset was declared" and names `--reset`.

## What you will see

| design and call | before | now |
|---|---|---|
| `check-fsm` on an FSM reset by `rst_ni`, no `--reset` | `rst_ni` found, held at 1, the scan from the reset state | `rst_ni` free, the FSM's start encoding free: illegal encodings reachable at cycle 0 are `violated`; with `--reset rst_ni=low` the old model and verdicts |
| `check-fsm` on a design with a functional `rst_req_i` beside the real reset | both held: runs on which `rst_req_i` falls were missing | declare the real reset only; `rst_req_i` is free and its runs are checked |
| `sv cdc-lint`, gray-coded bus, no `--reset` | `holds` from the reset state | `violated` (a two-bit first step from a free start); with `--reset` `holds` |
| `verify-recoverability --pin rst_n=1` on an FSM with no initializer | the post-reset state written in, the pin tied | the pin tied, every uninitialised register free; `--reset rst_n=low` gives the old model |
| `verify-recoverability --refine` | `config_partition` over `rst_n` ∈ {0, 1} when the verdict depended on it | no `config_partition`; `--partition rst_n=0,1` for the old cells |
| `btor2 game --assume-clock-reset` on `st' = rst ? 0 : c` | `rst` held at 0: realizable | with `--reset rst=high` realizable as before; without, unrealizable and a `notes` line |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | any `check-fsm` / `cdc-lint` / `verify-recoverability` / `game` call on a design with a reset | add `--reset` (API `resets`) to every such call; replace `--pin` of a reset by `--reset`; re-run recorded verdicts |
| **monono** | the same, where it calls these verbs | the same |
| **mununu-ui** | its clients of `POST /api/v1/btor2/check-fsm`, `/btor2/verify-recoverability` and `/btor2/game` send no `resets`: their runs now leave the reset free, and `assume_clock_reset` holds no reset | add `resets` (the reset's name and active level) to the three request types and a field for it in the views; show the game response's `notes` |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1342 (filed 2026-12-16 from the sibling sweep of #1337; the maintainer ruled the same rule applies: a declared reset on each verb, nothing inferred).
- **Class:** `reset-declaration` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1342_an_input_named_like_a_reset_is_free_on_every_reader_until_it_is_declared` (`check-fsm`, recoverability with a pin and with a declaration, the game posture), `x1342_bare_refine_infers_no_reset_axis_and_a_declared_reset_gives_the_operational_verdict`, `x1342_a_declared_reset_gives_the_no_init_shape_its_start_and_discovery_its_model`, `x1285_recoverability_names_the_registers_that_start_at_any_value`, `x1285_the_fsm_scans_name_the_registers_that_start_at_any_value`, `x1285_every_reader_says_what_a_free_start_value_means`, `sound_posture_removes_the_reset_hold_artifact`, and in the `mununu-sva` image `e2e_cdc_lint_decides_the_gray_step_of_a_bus` and `e2e_633_check_fsm_scans_the_state_register_and_sets_the_counters_aside`.
- **Measured:** OpenTitan `csrng` (558921ccc), `sv check-fsm csrng_main_sm.sv --top csrng_main_sm`, on the box in `mununu-sva` with the CLI built from head f23ae60d, 2026-12-18. With `--reset rst_ni=low`: `state_q`'s 8 legal encodings (3, 14, 16, 29, 36, 41, 55, 58), `holds`, no illegal encoding reachable, no notes. With no reset declared: the same 8 encodings, `violated` (exit 2), an illegal encoding reachable because `state_q` may start at any value, and one `free-start-values` note naming `--reset SIGNAL=low|high`.
- **Image-sweep:** 140 passed, 0 failed, 0 CRASHED — head f23ae60d, which contains main 19f3ffce (box, `mununu-sva`, 2026-12-18T20:16–22:00Z). The recorded verdicts that move are this PR's own test edits.

## Not covered here

- The explicit lift behind `verify project`'s sidecar model and the model import still takes a 1-bit input whose name looks like a reset for one when the sidecar's `reset_sequence` names another or none: mununu#1349.
- A clock is still taken by its name in the game posture (`clk`, `clk_i`, …). It is not a reset; whether clocks are declared too is not ruled.
- A reset sequence longer than one asserted cycle, and a reset that is not a top-level input, cannot be declared.

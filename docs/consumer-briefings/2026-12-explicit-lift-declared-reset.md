# Consumer briefing: the explicit lift holds the reset you declare and takes none from a name (2026-12)

> Source of truth: [`explicit_lift_resets`](../../crates/mununu-core/src/adapter/btor2/bit_blast.rs) and [`declared_explicit_resets`](../../crates/mununu-core/src/adapter/btor2/bit_blast.rs), fed by [`AdapterOptions::resets`](../../crates/mununu-core/src/adapter/mod.rs) from [`dispatch_sv_yosys`](../../crates/mununu-core/src/verify/orchestrator.rs) — surface: CLI + API (`verify project`, `context eval` / `context synth` / `context summarize` with `--adapter btor2 | sv-yosys`, `POST /api/v1/verify`, `POST /api/v1/context/import`)

**Audience:** everyone who builds a model from BTOR2 or SystemVerilog through the explicit (bit-blast) lift: `verify project` with an `sv-yosys` source, `mununu context … --adapter btor2 | sv-yosys`, or `POST /api/v1/context/import` with `format` `btor2` / `sv-yosys`, on a design that has a reset.

## TL;DR

- **Action: declare the reset.** The explicit lift no longer takes a reset from an input's name. Declare it with the sidecar's `reset_sequence.reset_input` (`.mununu.json`, `asserted_value` the level at which it is active) or, in `verify project`, the `sv-yosys` source's `options.resets = ["rst_ni=low"]`. This was the last reader that inferred one; `sv verify-auto`, `sv mutate` (mununu#1339), `check-fsm`, `sv cdc-lint`, `verify-recoverability` and `btor2 game` (mununu#1342) already take only a declared reset.
- **What moves without a declaration:** an input such as `rst`, `rst_n`, `rst_ni`, `reset`, `arst_n` used to be held inactive on every step and the model started from the state it leaves. It is now an input like any other: its two values label the model's steps, and a register the design does not initialise starts at any value. A formula that held only from the reset state can now fail; the start-value warning says no reset was declared and where to declare one.
- **`options.resets` now reaches the model as well as the safety cube.** Before, a `verify project` `sv-yosys` source's `resets` were read by the safety-cube pass only; the model the formulas are evaluated on found its reset by name. Both now hold the declared resets, so the two passes of one source agree.
- **New messages.** A declared name that is not a 1-bit input of the design, or that is the input read as the clock, gets a warning that names it and lists the design's inputs; nothing is held for it. One signal declared at two levels (the sidecar's `reset_sequence` and `options.resets` disagree) is refused.
- **No JSON shape changes.** No flag, route or field is added; the warning travels in the existing warnings / per-source notes.

## What you will see

| design and call | before | now |
|---|---|---|
| `context eval --adapter btor2` on a design reset by `rst`, no sidecar | `rst` held at 0, the model starts from the reset state | `rst` free, the uninitialised registers start at any value, a start-value warning; with a sidecar `reset_sequence` naming `rst`, the old model |
| `verify project`, `sv-yosys` source with `resets = ["rst_ni=low"]` | the safety cube from the declared reset; the model from the reset found by name | both from the declared reset |
| `verify project`, `sv-yosys` source with no `resets` and no sidecar `reset_sequence` | the model held every input named like a reset | nothing held: declare the reset to keep the old model |
| a design with a functional `rst` beside a reset named `clear_b`, the sidecar naming `clear_b` | both held | only `clear_b` held; runs on which `rst` falls are in the model |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | any `verify project` `sv-yosys` source or `context --adapter btor2 / sv-yosys` call on a design with a reset | add `options.resets` to the source, or `reset_sequence` to its sidecar; re-run recorded verdicts |
| **monono** | the same, where it lifts RTL through the explicit lift | the same |
| **mununu-ui** | `POST /api/v1/context/import` with `format` `btor2` / `sv-yosys` and no sidecar now returns a model whose reset is a free input | pass the sidecar with a `reset_sequence` where the design has a reset; show the import's warnings |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1349 (found while fixing #1342; the maintainer's rule of 2026-12-16: a reset is declared, nothing inferred).
- **Class:** `reset-declaration` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1349_the_explicit_lift_holds_the_declared_resets_and_takes_none_from_a_name`, `x1297_the_explicit_model_starts_where_the_design_does_and_nowhere_it_does_not`, `x1297_a_reset_hold_of_several_cycles_is_answered`.
- **Measured:** `mununu context eval --adapter btor2 --automaton Circuit --formula safety_bad_0` on a BTOR2 2-bit counter `q` with a 1-bit input `rst` and `bad` at `q == 3`. 0.5.12 (19f3ffce): initial states 1/1, exit 0, both with no sidecar and with a sidecar `reset_sequence` naming `rst` — `rst` was held by its name. This branch (3f839fd9, box, 2026-12-20): with no sidecar, initial 3/4, exit 2, and the "no reset was declared" warning naming `q`; with the sidecar, 1/1, exit 0.
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head 2b441a26 (code head 3f839fd9 with main 5a5def06 merged in; `make e2e` in `mununu-sva`, box, ended 2026-12-20T03:09Z)

## Not covered here

- A clock is still taken by its name (`clk`, `clk_i`, …) in the explicit lift and the game posture. It is not a reset; whether clocks are declared too is not ruled.
- `POST /api/v1/context/import` and `context --adapter` take the reset from the sidecar only; they have no `resets` field or `--reset` flag of their own.

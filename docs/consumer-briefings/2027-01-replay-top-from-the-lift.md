# Consumer briefing: a replay testbench is for the module the run verified (2027-01)

> Source of truth: [`bench_clock`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI+API — `sv verify-auto --emit-testbench --replay`, `"emit_testbench": true, "replay": true`

**Audience:** anyone who replays counterexamples under Verilator without naming the top module or the clock.

## TL;DR

- **Without `--top` (`lift.top`), the testbench is now for the top module the run found.** Before, the CLI took the name of the file and the API took the word `top`, so the replay was `unavailable` unless the module happened to have that name.
- **Without `--tb-clock` (`tb_clock`), the testbench now drives the clock the design is verified on.** Before, it took the first of six usual names found anywhere in the source, a comment included, and a clock with any other name was an error.
- **Unchanged:** every verdict, every counterexample, the JSON shape, the exit codes, and any run that names its top and its clock.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | more rows with a replay result | none; a `--top` or `--tb-clock` given only to get a replay is no longer needed |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1551.
- **Class:** `replay-bench-compile` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `e2e_x1551_the_bench_is_for_the_top_and_the_clock_the_lift_found`, `x1551_the_bench_clock_is_the_lift_s_before_it_is_a_usual_name`.

## Not covered here

- With clocks merged by `--merge-clock-domains`, or a design clocked only by a derived clock, the testbench still looks for a usual clock name; `--tb-clock` names the port.

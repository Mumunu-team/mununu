# Consumer briefing: a replay goes on past another assertion's failure (2027-01)

> Source of truth: [`counterexample_testbench`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI+API — `sv verify-auto --emit-testbench --replay`, `"emit_testbench": true, "replay": true`

**Audience:** anyone who replays counterexamples under Verilator, or reads `trace.replay.result`.

## TL;DR

- **Rows that read `unavailable` can now read `match`.** When another assertion of the design failed earlier on the same trace, Verilator stopped there and the row got no replay. The testbench now goes on to the last step.
- **`assertion: "fired"` in two cases that read `"another-fired"`:** two assertions fail on the last step, or the row's own assertion is written with `else $fatal`.
- **`make` in a testbench directory now exits 0 when the trace matches,** and 1 on a mismatch. Before, it also failed when the design's assertion failed, which is the expected result. Read `MATCH` and the `Assertion failed` line, as mununu does.
- **Unchanged:** every verdict, every counterexample, the JSON shape and mununu's own exit codes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | more rows with a replay result | if a script runs `make` in the testbench directory and reads its exit code, read the output instead |
| **monono** | the same | the same |
| **mununu-ui** | none: RTL verbs have no UI surface | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1543.
- **Class:** `replay-result-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `e2e_x1543_another_assertion_failing_earlier_does_not_end_the_replay`, `x1207_x1255_a_replay_says_what_it_compared_and_whether_the_assertion_fired`.

## Not covered here

- An earlier assertion whose action is `$fatal` still ends the simulation: the row is `unavailable` and names it.

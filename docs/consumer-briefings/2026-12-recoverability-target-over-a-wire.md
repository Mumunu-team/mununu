# Consumer briefing: a recoverability target over a wire is no longer violated from a start state the design lacks (2026-12)

> Source of truth: [`verify_recoverability_scalable`](../../crates/mununu-core/src/adapter/recoverability.rs) — surface: CLI+API — `mununu sv verify-recoverability`, `mununu btor2 verify-recoverability`, `mununu btor2 verify --engine cube`, and their HTTP routes

**Audience:** anyone who reads a `violated` whose `engine` is `cube-ladder` (the predicate-cube fallback of the recoverability verbs), or a verdict of `btor2 verify --engine cube`.

## TL;DR

- **A wrong `violated` is fixed (#1277).** When the exact engine abstains (a memory in the cone, a cone over the cap), the verb falls back to the predicate-cube ladder, which reads its verdict at the design's start state(s). A predicate over a name with no `init` line was read as free at the start, both values being real start states. That is right for a register or an input and wrong for a wire or an output, whose start value follows from the registers. On the issue's design (`c` is an output, 0 while a power-up register holds the reset) the ladder read "`c` is nonzero at cycle 0" as a start state and reported `AG EF (c == 0)` as `violated`, with no trace. `c` is 0 in every reachable state.
- **Now** the start value of such a name is read off the model when every start state agrees on it; the issue's design is `holds`. When the start states do not agree, a `violated` read only there is `unknown`; a `holds` is unaffected.
- **A `violated` from the ladder over a register or an input with no start value is unchanged**: that start state is real.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `violated` with `"engine": "cube-ladder"` and a target or predicate over an output or a wire can become `holds` or `unknown` | re-run any recorded `cube-ladder` `violated` |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1277 (found on course material on v0.5.11; reproduced on `main` on 2026-12-09).
- **Class:** `initial-cube-doubt` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests** (`adapter/recoverability.rs`): `x1277_a_target_over_a_wire_is_not_violated_from_a_start_state_the_design_lacks` (the issue's model as lifted: `holds`), `x1277_a_wire_that_starts_off_target_and_stays_there_is_violated` (the control), `a_start_cube_bit_is_free_only_over_names_btor2_leaves_free` (the kinds of name).

## Not covered here

- An `unknown` from the cube ladder still carries no reason of its own in the report (#1225).
- The start value of a wire is found only through constants, `init` values and the selected arm of a multiplexer; a wire that is constant for another reason is read as not constant, and its row is `unknown` where it could be definite.

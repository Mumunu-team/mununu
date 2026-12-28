# Consumer briefing: a `verify` property may name a 1-bit output of an `sv-yosys` source, and a bare 0/1 variable reads as true or false (2026-12)

> Source of truth: [`property_read_bit_nids`](../../crates/mununu-core/src/adapter/btor2/bit_blast.rs) and [`boolean_variable_bits`](../../crates/mununu-core/src/context_dsl/state_matching.rs) — surface: CLI + API + UI (`mununu verify`, `POST /api/v1/verify`; `mununu context eval` and the context routes for the bare atom)

**Audience:** anyone who runs a `verify` project with an `sv-yosys` source, or who evaluates a formula on a CTXDSL model whose states carry values.

## TL;DR

- **A refusal becomes a verdict.** A property of a `verify` project that names a 1-bit `output` port or a 1-bit named net of a flattened `sv-yosys` source (`mu X. (done_o || <> X)`, `done_o == 1`) is evaluated on that signal. The source's model now gives every such signal a property reads a value in every state. It was refused: *references predicate 'done_o' that is not registered*.
- **Before mununu#1398 (merged 2026-12-25) the same property was false at every state.** A stored `VIOLATED (0/N states)` of a reachability over an output, or a stored `SATISFIED` of a safety property whose only atom is a negated output, from an older build, was computed with the atom bound to nothing: run it again.
- **A bare name over a 0/1 variable reads as `name == 1`**, on every CTXDSL model: a 1-bit register of a lift, an `i64` flag of an unrolled automaton, a key of a hand-written `valuations` block. It was refused. It applies when the variable is 0 or 1 at every state of the model, and a state's name still comes first.
- **A wider variable named bare is still refused**, and the message now shows the comparison to write (`cnt == 5`).
- **State counts of a report can rise.** An output that reads an input has two values at one register state, and that state becomes two states of the model. A property that names only registers gives the same counts as before.

## What you will see

| property over a flattened `sv-yosys` source | before | now |
|---|---|---|
| `mu X. (done_o || <> X)`, `done_o` a 1-bit output | refused as an unregistered predicate | its verdict |
| `nu X. ((!(cnt == 3)) || (hit_o == 1)) && [] X` | refused: `hit_o` is a variable no state carries | its verdict |
| a 1-bit output that is 1 in no state | refused | `VIOLATED` for a reachability over it |
| `a == 1`, `a` a 1-bit register behind an asynchronous reset the source does not declare (the name is on a net, not on a cell) | refused since mununu#1398 | its verdict, with the reset free |
| a bare name over an output or register wider than one bit | refused | refused; for a register the message adds the comparison to write |
| more than 8 surfaced signals in one model | — | the first 8 are given a value, a warning says so, and a property over another is refused |

A project past the explicit limit of 20 state bits is verified per cluster as before, and each cluster's model carries the outputs its own properties read.

## Shipped examples

The six projects whose properties read an output (`r46_sysrst_detect_k5`, `r46_gap2_wide_concretize`, `r46_gap2_per_cluster_concretize`, `r46_pattgen_per_cluster`, `r46_synth_two_cones`, `m3_clustered_coi_csrng_pair`) give the verdicts their READMEs state, as written. `examples/verify/expected-verdicts.txt` records the verdict of every property of the 33 shipped projects, and a test holds each project to it. The two `c-codesign` projects need clang and have no recorded verdict (mununu#1405).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `verify` property over a 1-bit output returns a verdict instead of a load error; `total_states` can be larger for a model with such a property | re-run a project that was refused; discard a stored verdict over an output atom from before 2026-12-25 |
| **monono** | the same | the same |
| **mununu-ui** | a formula with a bare 0/1 variable evaluates instead of failing to load; no shape of a response changes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1400. The rule (a 1-bit output a property reads has a value in every state) is the maintainer's, of 2026-12-26.
- **Class:** `atom-binds-to-nothing` in [`docs/defect-classes.md`](../defect-classes.md); the test over the shipped projects is a row of `shipped-example-unloaded`.
- **Engine:** the explicit lift of `verify` (bit-blast enumeration of the flattened design, at most 20 state bits, each register state split by the values of at most 8 surfaced 1-bit signals), μ-calculus evaluation on the realised model; role: decider. The surfaced value is exact: each state carries the signal's value under the inputs of the steps that leave it.
- **Tests:** `x1400_a_one_bit_output_a_property_reads_has_a_value_in_every_state` (the reproducer), `x1400_only_a_one_bit_output_or_net_a_property_reads_is_surfaced_as_a_number`, `x1400_a_bare_atom_over_a_zero_one_variable_reads_as_equal_to_one`, `x1400_a_wider_signal_named_bare_is_refused_with_the_comparison_to_write`, `x1400_a_cluster_carries_the_one_bit_output_its_property_reads`, `x1400_every_shipped_verify_project_gives_its_recorded_verdicts` and its image half `e2e_every_shipped_sv_verify_project_gives_its_recorded_verdicts`.
- **Image-sweep:** 151 passed, 0 failed, 0 CRASHED — head c5407c87 (`make e2e` in `mununu-sva`, on `main` 3c993b03; `main` has since gained only mununu#1407, an edit of `CLAUDE.md`).
- **Measured on the real lift:** in `mununu-sva` (2026-12-26, this change on `main` 3c993b03), `mununu verify --fail-on none` on each of the 33 projects: 31 give the recorded verdicts (the six above `SATISFIED` on every property, among them `reach_det0..4` over `Circuit__cl0..4` and `u0_err_reachable` / `u1_err_reachable` on 14400 of 14400 states), 2 are refused for clang.

## Not covered here

- An output or net wider than one bit: no value is given to it. Compare the register behind it.
- A variable whose values are written `T` / `F` (the per-module composition's surfaced ports, the native SystemVerilog adapter): not read bare; `name_T` binds as before.
- The two `c-codesign` example projects (mununu#1405).

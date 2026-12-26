# Consumer briefing: a `verify` project verified per cluster gives a verdict for a property over a register (2026-12)

> Source of truth: [`property_seed_atoms`](../../crates/mununu-core/src/adapter/partition/coi.rs) and [`atom_variables`](../../crates/mununu-core/src/mu_calculus/evaluator.rs) — surface: CLI + API (`mununu verify`, `POST /api/v1/verify`)

**Audience:** anyone who runs a `verify` project with an `sv-yosys` source whose flattened design is past the explicit lift's limit of 20 state bits, or who reads the `clustered-COI` line of a project report.

## TL;DR

- **A refusal becomes a verdict.** When the flattened design is past the limit, `verify` clusters the properties by the registers they read and verifies each cluster on the design sliced to that cluster's cone. For a property written as a comparison over a register (`mu X. ((cnt_a == 2047) || (<> X))`) the cone was started from the atom's text instead of from `cnt_a`, so the cluster's model had one state and no register. The run ended with *atom `cnt_a == 2047` reads variable `cnt_a` no state of the model carries a value for*, for a name that is right. It now gives the property's verdict on the sliced design.
- **Before mununu#1398 (merged 2026-12-25) the same run printed `VIOLATED (0/1 states)`.** A stored VIOLATED of a per-cluster run from an older build, on a property written as a comparison, was computed on a model with no register: run it again.
- **The `clustered-COI` line counts signals.** It is computed from the same seeds, so for such properties it counted the atoms' texts (`joint cone 2 signals, 2 cluster(s)` for one counter read by two properties). It now reports the cone of the registers.
- A property over a bare name, and the names of a modal guard, were seeded correctly and are unchanged.
- Not changed: a property over an **output port** of a flattened source (`mu X. (done_o || <> X)`) is still refused, because the model gives no output a per-state value. That is mununu#1400.

## What you will see

| project | before | now |
|---|---|---|
| a design past the limit, two properties each over one counter (`cnt_a == 2047`, `cnt_b == 2046`), reset declared | refused: `cnt_a` "no state of the model carries a value for" | `SATISFIED` for both, each over its cluster's automaton (`Circuit__cl0`, `Circuit__cl1`) |
| the same on a build before mununu#1398 | `VIOLATED (0/1 states)` | — |
| a design within the limit | unchanged verdicts; the `clustered-COI` line now counts registers | |

## Shipped examples

- `examples/verify/microprogram_plus_sv` declares its reset (`resets = ["rst=high"]`) and prints its committed transcript again.
- The six projects whose properties read an output port (`r46_*`, `m3_clustered_coi_csrng_pair`) declare their reset and are still refused; mununu#1400 tracks them.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a per-cluster `verify` run on a comparison atom returns verdicts instead of an evaluation error | re-run any such project; discard a stored `VIOLATED (0/1 states)` from before 2026-12-25 |
| **monono** | the same | the same |
| **mununu-ui** | none: the project report's shape is unchanged | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1403 (found 2026-12-25 while measuring the shipped examples of #1400).
- **Class:** `atom-binds-to-nothing` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engine:** the explicit lift of `verify` (bit-blast enumeration of the design sliced to a cluster's cone, at most 20 state bits per cluster), μ-calculus evaluation on the realised model; role: decider.
- **Tests:** `x1403_a_cluster_of_a_property_over_a_register_holds_that_register` (the reproducer: yosys's text for `examples/verify/r46_synth_two_cones`, seeds taken by the function the project path uses; fails on the parent commit with the refusal above), `x1403_every_atom_shape_seeds_the_names_it_reads` (a bare name, every comparison, two variables, a boolean literal, a modal guard).
- **Image-sweep:** 150 passed, 0 failed, 0 CRASHED — head d4f62656 (`make e2e` in `mununu-sva`, on `main` 88354e22).
- **Measured on the real lift:** in `mununu-sva` (2026-12-25, this change on `main` 88354e22), `two_cones.sv` of `examples/verify/r46_synth_two_cones` with `resets = ["rst_ni=low"]` and the two properties over `cnt_a == 2047` / `cnt_b == 2046`: `a_max_reachable: SATISFIED (2048/2048 states, 1/1 initial)` over `Circuit__cl0`, `b_max_reachable: SATISFIED (2048/2048 states, 1/1 initial)` over `Circuit__cl1`; the same project on `main`: the refusal above. `microprogram_plus_sv` prints the three `SATISFIED` lines of its transcript.

## Not covered here

- A property over an output port or a combinational net of a flattened source (mununu#1400).
- A cluster that is past the limit on its own: the joint error stands, as before.

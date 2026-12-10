# Consumer briefing: the explicit model starts a register where the design does, and at every value otherwise (2026-12)

> Source of truth: [`bit_blast::translate`](../../crates/mununu-core/src/adapter/btor2/bit_blast.rs) and [`reset_init::inject_reset_init`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) — surface: CLI+API+UI — `mununu context …` on a BTOR2 or RTL file, `mununu verify` projects with a `btor2` or `sv-yosys` source, `POST /api/v1/context/import`

**Audience:** anyone who evaluates formulas or synthesises on a model built from BTOR2 or RTL, or who writes `init_policy`, `bounded_init` or `reset_sequence` in an annotation sidecar.

## TL;DR

- **Verdicts can change.** A register the design neither initialises nor resets started at 0 in this model. It now starts at **every value of its abstraction**: each is a start state. A property that held from 0 alone can now fail, and the model can have many start states where it had one.
- **Reset values are read, not simulated.** With a reset (an input named like one, or the sidecar's `reset_sequence.reset_input`), a register starts at the value it takes in a cycle with the reset asserted, when that value is the same from every power-up state. Before, the lift simulated a reset cycle starting from all-zero, so a register that holds through reset came out as 0.
- **A warning names the free registers** (`N register(s) start at any value: …`), with the remedy.
- **A start value outside a sidecar's abstraction is refused.** When a register's initializer or reset value is one its `signals[]` entry's `abstraction` has no value for (a counter's `bound` below it, an enum with no such variant), the model used to start at its first state and say nothing. It is now refused, naming the register, the value and the values the abstraction has. The same for a `bounded_init` that lists only values outside the abstraction.
- **`bounded_init` is reported.** Applied to a register the design gives no start value, it is named in a warning as an assumption of the sidecar's. On a register the design does initialise it is not applied, and a warning says so.
- **`bounded_init` works on its own.** It narrows a register's start values to the ones listed. It used to need `init_policy: anyconst` beside it.
- **`init_policy: anyconst` changes nothing now**: it asked for what every register without a start value gets.
- **`reset_sequence.hold_cycles` above 1** no longer simulates the hold. The model reads one reset cycle; a register that settles later starts at any value, and a warning says so. The model has more start states than the hold leaves, never fewer.
- **A `reset_sequence` no longer steps a register past its initializer.** A register with a declaration initializer starts at that value.
- **The 256 limit on start states is gone**, with its fallback to a single start state.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a `verify` project over RTL can report a property violated from a start value the design allows; more start states | read the start-value warning; reset or initialise the register in the RTL, or list its start values as `bounded_init` |
| **monono** | the same | the same |
| **mununu-ui** | an imported RTL / BTOR2 model can have several initial states | none in code; expect more `initial` states in the imported text |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1297.
- **Class:** `post-reset-value-source` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1297_the_explicit_model_starts_where_the_design_does_and_nowhere_it_does_not`, `x1297_a_reset_hold_of_several_cycles_is_answered`.

## Not covered here

- The `init_policy` key itself was still accepted when this was written, and its `zero` value still handed to the lift's yosys script. It is removed since (#1215, [the briefing](2026-12-model-loads-report-the-lift.md)).
- `simulate_reset` and `vcd_traces` only widen a signal's value set and are unchanged.
- Not measured on a design: the examples under `examples/verify/` that lift RTL were not rerun, and what the added start states cost on a large model is not known.

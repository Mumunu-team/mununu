# Consumer briefing: the predicates a modality guard names are read as atoms (2026-12)

> Source of truth: [`GuardNames`](../../crates/mununu-core/src/mu_calculus/mod.rs) — surface: CLI+API — every verb that evaluates a μ-calculus formula: `mununu context …`, `mununu btor2 cegar`, `mununu sv cegar`, `mununu sv verify-auto`, `mununu verify`, and the routes over them

**Audience:** anyone who writes a μ-calculus formula with `req_cur`, `forb_cur`, `req_next` or `forb_next` in a modality, or synthesises a controller in the `parity-game` mode.

## TL;DR

- **Verdicts on such a formula can flip, and the old ones were wrong.** `[(req_next = {q})] φ` says "after every step into a state where `q` holds, `φ`". The evaluator looked `q` up in a list that a declared `predicate` and the lifted RTL never fill, so the guard kept no step: the box held at every state and `<(req_next = {q})> φ` held at none. `q` is now read as the atom `q` is. Re-run these formulas; a `holds` from an earlier build is no evidence.
- **On `btor2 cegar` it was the default engine** (`--engine explicit`) that was wrong; `--engine symbolic` read a known name correctly.
- **A name the model does not have is refused**, with the model's predicates listed. It used to pass, and the box over it held. In a CTXDSL document the refusal comes when the document is loaded, as it does for an atom.
- **An undecided predicate is refused in a guard.** Over a predicate abstraction `q` may be neither true nor false at some state. The message gives the formula to write, `[] (!(q) || φ)` or `<> (q && φ)`, which carries the undecided value.
- **A bare atom that is no predicate of the run is refused on `btor2 cegar`.** The explicit engine read it as false, so its negation held.
- **A guard with several parts needs parentheses.** `[ labels = {a}, req_next = {q} ] φ` lost its second part, or read it as more labels, with nothing said. It is now a parse error that shows `[ (labels = {a}, req_next = {q}) ] φ`.
- **An annotation inside an instantiated module** has its guard's registers qualified with the instance, as its atoms are (`sv verify-auto`).
- **`parity-game` controllers read comparisons.** A comparison (`n == 2`) in the formula was false at every state in that mode, so a formula that needed it was reported unrealizable and its negation realizable.
- **Two reports that read a formula's shape** no longer take a guarded box for `AG`: the shortest-path counterexample of a safety property, and the `sv verify-auto` check that rows agree with each other.
- **Unchanged:** a formula with none of the four guard names, no unknown atom and no guard of several parts without parentheses, outside `parity-game`. SVA properties: their translation writes no such guard.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the verdict of a hand-written formula with one of the four names | re-run it; on a refusal, name the predicate (`--predicate "q:q == 1"`) |
| **monono** | the same; a `parity-game` controller for a formula with a comparison | re-run it and synthesise again |
| **mununu-ui** | a document whose guard names an unknown predicate is refused on load, with the message it already shows for an atom | none in code |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1507, and the last item taken from #966 (the instance prefix).
- **Class:** `atom-binds-to-nothing` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1507_every_reader_binds_a_guard_name_as_the_atom_of_that_name`, `x1507_both_cube_engines_read_the_predicates_a_modality_guard_names`, `x1507_a_parity_game_controller_reads_guard_names_and_comparisons_as_the_evaluator_does`.
- **Image-sweep:** 157 passed, 0 failed, 0 CRASHED — head 575fed44 (code head; only this line changed after it)

## Not covered here

- The exact engine refuses a guard with labels, predicate names or a step bound, as before.
- A guard takes names, not comparisons: `req_next = {q == 1}` is a parse error. Name the predicate first.

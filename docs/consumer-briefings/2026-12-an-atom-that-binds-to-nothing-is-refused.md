# Consumer briefing: a property over a name the model does not carry is refused, not decided (2026-12)

> Source of truth: [`EvaluationError::UndeclaredVariable`](../../crates/mununu-core/src/mu_calculus/evaluator.rs) + [`translate`](../../crates/mununu-core/src/adapter/btor2/bit_blast.rs) — surface: CLI+API

**Audience:** anyone who runs `mununu verify` / `POST /api/v1/verify` on a SystemVerilog source, or evaluates formulas on a CTXDSL model (`context eval`).

## TL;DR

- **A wrong `holds` is gone.** Since mununu#1349 (merged 2026-12-20: a reset is declared, never taken from a name), `verify` on a flattened `sv-yosys` source whose registers sit behind an **asynchronous** reset the project does not declare evaluated a property over such a register on a name no cell carries. The atom was false at every state, so `nu X. !(q == 1) && [] X` ("q never rises") **held** and `mu X. (q == 1) || <> X` was **violated**, whatever the design does. Such a project is now refused, naming the atom.
- **Declare the reset and the property is decided.** `options = { top = "top", resets = ["rst=high"] }` (or `"rst_n=low"`). Before this change that did not help either: the model still had no cell named after the register. It now does.
- **Two more refusals on CTXDSL models**, both of an atom that used to be read as false at every state:
  - a comparison (`a == 1`) on a model none of whose states carries a value;
  - a bare name that is no predicate, on a model whose states do carry values (a misspelt predicate). It is refused when the document is loaded, with the predicates the automaton has.
- **`sv discover` lists registers behind an asynchronous reset again.** Since mununu#1346 it left them out without a word.
- If you have a stored `holds` from `verify` on an `sv-yosys` source with an asynchronous reset and no `resets`, from a build after 2026-12-20: run it again.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `verify` on such a project returns an error where it returned verdicts; a CTXDSL document with a misspelt predicate fails to load | declare the reset in `options.resets`; fix the name the error gives |
| **monono** | the same | the same |
| **mununu-ui** | a CTXDSL model with a formula over a name it does not define fails to realize, with the error text | show the error; nothing else |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1398.
- **Class:** `atom-binds-to-nothing` in [`docs/defect-classes.md`](../defect-classes.md) (new).
- **Since:** mununu#1349 (merged 2026-12-20), bisected in `mununu-sva`.
- **Tests:** `x1398_an_atom_no_state_carries_a_value_for_is_refused_not_decided` (no tool needed), `x1398_a_property_over_a_name_no_cell_carries_is_refused_on_the_flattened_lift` (the real lift), and the three image tests that had failed since #1349, which now declare their reset.
- **Image:** every non-ignored test of the workspace, run in `mununu-sva` with the tools required (`cargo test --workspace --all-features`, `MUNUNU_REQUIRE_TOOLS=1`): 0 failed on this change; on `main` (9ada0593) seven fail, all from this cause. These tests skip on the pull-request runner and are not in `make e2e`.
- **Image-sweep:** 150 passed, 0 failed, 0 CRASHED — head 95a59a1d (`make e2e` in `mununu-sva`, on `main` 9ada0593).

## Not covered here

- An atom that is neither a plain name nor a comparison the parser reads is not checked.
- Seven shipped example projects under `examples/verify` do not give the verdicts they were written for; three of them printed a verdict on an atom that binds to nothing and are now refused: mununu#1400.
- A register behind an undeclared asynchronous reset still has no name in the model: the property is refused, not answered. Declaring the reset is the way to ask about it.

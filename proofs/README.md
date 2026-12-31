# Machine-checked lemmas

> Source of truth: [`ranking_certificate_holds`](../crates/mununu-core/src/adapter/recoverability.rs) — surface: CLI+API

Two small lemmas behind the recoverability engine, stated and proved in Lean 4 core (no mathlib).

| File | What it proves | Where the engine relies on it |
|---|---|---|
| [`lean/RankingSoundness.lean`](lean/RankingSoundness.lean) | If a natural-number measure strictly decreases along some successor of every state that is not good, every state can reach a good state (`AG EF good`). Also the variant where it decreases along every successor. | `ranking_certificate_holds` in `crates/mununu-core/src/adapter/recoverability.rs` |
| [`lean/ExactTransitionMust.lean`](lean/ExactTransitionMust.lean) | A "must" query over an over-approximated transition relation accepts everything the exact relation accepts, and strictly more. Over-approximating there is therefore unsound. | The must-edge queries in `crates/mununu-core/src/adapter/btor2/smt_must_edge.rs` |

## What this does not prove

- The engine's Rust code is not formally verified. The lemmas are about the mathematics, not about whether the code checks their hypotheses.
- The general theorem that a definite verdict on the abstraction transfers to the concrete system at every alternation depth (Bruns and Godefroid, CONCUR 2000) is taken from the literature. It is not mechanized here.

## Run it

Install [elan](https://github.com/leanprover/elan), then:

```bash
cd proofs/lean
lean RankingSoundness.lean && lean ExactTransitionMust.lean && echo checked
```

`lean-toolchain` pins the version. Each command prints nothing and exits 0 when the kernel accepts every proof. Checked on 2026-12-31 with Lean 4.37.1. Neither file uses `sorry` or declares an axiom. Lean's `#print axioms` reports none for `exact_transition_must`, and the standard `propext`, `Classical.choice` and `Quot.sound` for the ranking theorems.

# Strategy Extraction & Synthesis Modes

> Source of truth: [`crates/mununu-core/src/context/synthesis.rs`](../crates/mununu-core/src/context/synthesis.rs) and [`crates/mununu-core/src/api/handlers.rs`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

## ControllerMode

Several modes control how synthesis extracts a strategy from the winning region:

- **Projection** (default). Keeps **all** transitions between winning states. Not a strategy — just the winning region as a sub-CLTS.
- **Functional** (`--extract-strategy`). Picks **one** controllable transition per state — the one whose target has the lexicographically smallest signature (best mu-progress). Deterministic. **Sound for a single objective, but UNSOUND for conjunctive safety+liveness (GR(1)) objectives**: it can pick different controllable moves for different obligations at the same plant state, and the underlying model-checking evaluation over-approximates the winning region (conjuncts are intersected pointwise — "can force each" ≠ "can force both"). For reactive assume/guarantee specs, use **Gr1**. (Oracle-confirmed on `examples/tlsf/request_grant.tlsf`: the Functional/ProductGame controller violates `G(grant → X !grant)`.)
- **Permissive**. Keeps **all** controllable transitions whose target signature is ≤ the source's. Maximally permissive supervisor (Ramadge-Wonham canonical). Nondeterministic, composable with other supervisors.
- **Gr1** (`--controller-mode gr1`). **Sound** reactive controller synthesis from an LTL assume/guarantee spec, via the direct GR(1) fixpoint (Piterman–Pnueli–Sá'ar) over a monitor-augmented game where the safety guarantees **constrain the game arena** rather than being intersected as denotational conjuncts. So both the realizability verdict and the extracted strategy are sound for conjunctive safety+liveness. Needs the **structured** LTL spec (assumptions + guarantees + input/output signals), so it is driven from the adapter IR rather than the combined μ-calculus formula: CLI `context synth --controller-mode gr1 [--emit-sv FILE]`, API `POST /api/v1/context/synth` with `options.controller_mode: "gr1"` (the controller SV in `controller_native`; 0.5 folded `/synth/gr1` here), UI `synthesizeGr1`. Currently supports TLSF sources and the fragment {invariant safety, transition safety `G(pre → X post)`, input fairness `GF p`, response `G(trig → F resp)`}; ≥2 system guarantees give a sound verdict but no emitted controller yet (multi-guarantee strategy memory is future work).

> Source of truth: [`ControllerMode`](../crates/mununu-core/src/context/mod.rs) · GR(1): [`synthesise_gr1`](../crates/mununu-core/src/mu_calculus/gr1_build.rs), [`gr1_win`](../crates/mununu-core/src/mu_calculus/gr1.rs), [`synthesise_gr1_from_ir`](../crates/mununu-core/src/adapter/gr1_synth.rs), [`gr1_synthesize_handler`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

## What a formula means under synthesis

> Source of truth: [`RealizedFormula::objective_for_synthesis`](../crates/mununu-core/src/context_dsl/realize.rs), [`translate_game`](../crates/mununu-core/src/ltl/universal.rs), [`NO_CONTROLLABLE_STEP_NOTE`](../crates/mununu-core/src/context/diagnostics.rs) — surface: CLI+API

Synthesis evaluates the formula on the plant and keeps the states that satisfy it. Which moves a controller may withhold is said by the formula's own steps, not by the verb:

- **The controllable box `[(ctrl = controllable)] X` is the game step.** It holds at a state when every uncontrollable move leads into `X` and, where the state has controllable moves, at least one of them leads into `X`. A safety objective is `nu X. (safe && [(ctrl = controllable)] X)`; reaching a goal is `mu X. (goal || ([(ctrl = controllable)] X && <> true))`.
- **The plain box `[] X` ranges over every move of the plant.** A formula with only plain steps restricts no controllable move, so synthesis answers whether the plant as it stands satisfies it. When such a formula is unrealizable on a plant that has controllable moves, the result says so and names the controllable box; the trace shown with it is a path of the plant, not a strategy of the environment (mununu#1412).
- **An `ltl` body is a game objective** (mununu#1412): the controller withholds controllable labels to keep it, as in LTL realizability and supervisory control. `context eval` and the verify route still read the same body over every path. The game reading covers the shapes where each step holds one obligation: `G b`, `F b`, `b U c`, `b W c`, `b R c`, `X` over those, and `b && ψ`, `b || ψ` (`b`, `c` without temporal operators; negations are pushed inward first).
- **Other `ltl` shapes are synthesised as written**, over every path: response `G (p -> F q)`, recurrence `G F p`, `G (p -> X q)`, a conjunction of two temporal formulas, an `eltl` body, and an `ltl` body over a composition with `fairness weak;`. Replacing each of their steps by the controllable box would let the controller pick a different move for each obligation and call the objective realizable when it is not, so they keep the path reading and the note above when unrealizable. Use `--controller-mode gr1` for response and recurrence under assumptions, or write the game in μ-calculus.

Two limits of the controllable box, measured and open:

- At a state where **every controllable move is bad** and the environment's moves are good, the controllable box is false, although a supervisor that disables every controllable move there would be safe. An interlock whose only controllable move at a state is the one to withhold is the common case; until this is decided, give the plant a harmless controllable move there. `ltl G b` follows the box, so it is unrealizable on such a plant in every mode (`x1412_where_every_controllable_move_is_bad_the_ltl_objective_follows_the_box`).
- On a plant whose states mix controllable and uncontrollable moves, **`parity-game` can disagree with the other five modes** on a hand-written controllable-box safety formula. The `ltl` objective is held to agree with the hand-written form in that mode, not to be realizable.

## Signatures

The **signature** of a state is its tuple of iteration ranks per fixpoint variable (outermost first). For mu-variables, smaller rank = closer to goal. The functional strategy picks the most progressive move; the permissive supervisor enables all non-regressive moves.

The winning-region / realizability verdict is always correct **for the model** at any alternation depth — the fixpoint engine evaluates the full modal-mu calculus exactly. Counterstrategies are also positional — both players have memoryless winning strategies (positional determinacy of parity games, Zielonka 1998). Memoryless on the model-checking product = finite-memory on the plant; the memory is the iteration-rank signature from fixpoint evaluation.

**Transfer to the concrete system depends on the abstraction.** For pure-safety (ν, depth-1) properties, an over-approximating 2-valued model is enough; sound verdicts transfer. For properties with alternating fixpoints (νμ in GR(1), nested obligations), the 2-valued model is *not* enough — see [`CLAUDE.md` → Soundness Guarantees](../CLAUDE.md#soundness-guarantees) and [`docs/abstraction.md`](abstraction.md). Use the KMTS + Kleene 3-valued path: definite (`KleeneT` / `KleeneF`) verdicts transfer at every alternation depth; `KleeneBot` triggers CEGAR refinement (R.5).

## Lasso traces

Counterexample traces for liveness use lasso format `prefix -> (cycle)^ω` with transition labels; on the wire each lasso is a `Trace` (`kind: "lasso"`, `steps[].labels`, `loop_start`, 0.5). The cycle detection uses DFS in the losing region. The last `cycle_labels` entry is the closing edge back to `cycle[0]`.

## Counterstrategy in synthesis response

The `/context/synth` endpoint automatically returns a `counterstrategy` field (with Cytoscape graph elements) for unrealizable cases. The graph is filtered to states reachable from initials via kept transitions (post-strategy-extraction BFS).

## Formula inversion

When inverting mu-calculus formulas, do **not** negate fixpoint variable references inside the body. Keep variables positive — the dual fixpoint's changed starting point (mu starts empty, nu starts full) handles the semantics. Negating variables causes infinite oscillation between all-true and all-false. This is also stated in CLAUDE.md's API & Endpoint Performance bullet because it bites at the handler layer.

## Nondeterminism and controllability (Skolem paradigm)

The controller chooses **which label** to trigger, but cannot choose **which outcome** occurs when multiple transitions share the same label (nondeterminism). Nondeterministic outcomes are always adversarial — **all** must satisfy — regardless of whether the label is controllable or uncontrollable.

Controllability only determines **who triggers** the label (controller vs environment), **not** the outcome.

This reading belongs to the **controllability-scoped** modalities, `<(ctrl = controllable)> φ` / `[(ctrl = controllable)] φ` and their `environment` forms. A **bare diamond `<> φ`** is the standard existential one (mununu#125): some successor satisfies `φ`, whoever would choose it. `mu X. (Goal || <> X)` therefore asks whether a path to `Goal` exists; `mu X. (Goal || <(ctrl = controllable)> X)` asks whether the controller can force one. On a state with two `risky` transitions, one to `Good` and one to `Bad`, the first holds and the second does not ([`wiki/Mu-Calculus-Reference.md`](../wiki/Mu-Calculus-Reference.md) has the example).

This is the Skolem-paradigm rule and is the reason TLSF / AIGER use a turn-based encoding (see [`adapters/tlsf-aiger.md`](adapters/tlsf-aiger.md)).

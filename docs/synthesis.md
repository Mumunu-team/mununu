# Strategy Extraction & Synthesis Modes

> Source of truth: [`crates/mununu-core/src/context/synthesis.rs`](../crates/mununu-core/src/context/synthesis.rs) and [`crates/mununu-core/src/api/handlers.rs`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

## ControllerMode

Several modes control how synthesis extracts a strategy from the winning region:

- **Projection** (`--controller-mode projection`; the default for an objective with no least fixpoint). Keeps **all** transitions between winning states. Not a strategy — just the winning region as a sub-CLTS. It enforces a safety objective (any move inside the region keeps the invariant) and in general does not enforce an objective with a least fixpoint: staying in the region is not the same as making progress (mununu#1433).
- **Functional** (`--controller-mode functional`, legacy `--extract-strategy`; the default for an objective with a least fixpoint). Picks **one** controllable transition per state — the one whose target has the lexicographically smallest signature (best mu-progress). Deterministic. **Sound for a single objective, but UNSOUND for conjunctive safety+liveness (GR(1)) objectives**: it can pick different controllable moves for different obligations at the same plant state, and the underlying model-checking evaluation over-approximates the winning region (conjuncts are intersected pointwise — "can force each" ≠ "can force both"). For reactive assume/guarantee specs, use **Gr1**. (Oracle-confirmed on `examples/tlsf/request_grant.tlsf`: the Functional/ProductGame controller violates `G(grant → X !grant)`.)
- **Permissive**. Keeps **all** controllable transitions whose target signature is ≤ the source's. Maximally permissive supervisor (Ramadge-Wonham canonical). Nondeterministic, composable with other supervisors.
- **Gr1** (`--controller-mode gr1`). **Sound** reactive controller synthesis from an LTL assume/guarantee spec, via the direct GR(1) fixpoint (Piterman–Pnueli–Sá'ar) over a monitor-augmented game where the safety guarantees **constrain the game arena** rather than being intersected as denotational conjuncts. So both the realizability verdict and the extracted strategy are sound for conjunctive safety+liveness. Needs the **structured** LTL spec (assumptions + guarantees + input/output signals), so it is driven from the adapter IR rather than the combined μ-calculus formula: CLI `context synth --controller-mode gr1 [--emit-sv FILE]`, API `POST /api/v1/context/synth` with `options.controller_mode: "gr1"` (the controller SV in `controller_native`; 0.5 folded `/synth/gr1` here), UI `synthesizeGr1`. Currently supports TLSF sources and the fragment {invariant safety, transition safety `G(pre → X post)`, input fairness `GF p`, response `G(trig → F resp)`}; ≥2 system guarantees give a sound verdict but no emitted controller yet (multi-guarantee strategy memory is future work).

> Source of truth: [`ControllerMode`](../crates/mununu-core/src/context/mod.rs) · GR(1): [`synthesise_gr1`](../crates/mununu-core/src/mu_calculus/gr1_build.rs), [`gr1_win`](../crates/mununu-core/src/mu_calculus/gr1.rs), [`synthesise_gr1_from_ir`](../crates/mununu-core/src/adapter/gr1_synth.rs), [`gr1_synthesize_handler`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

### The default mode follows the objective, and every controller is checked against it

> Source of truth: [`ControllerMode::default_for`](../crates/mununu-core/src/context/mod.rs), [`Context::check_closed_loop`](../crates/mununu-core/src/context/enforcement.rs), [`SynthesisNote`](../crates/mununu-core/src/context/mod.rs), test [`x1433_every_mode_enforces_the_objective_or_says_it_does_not`](../crates/mununu-core/tests/ctxdsl/synth_controller_enforces_1433.rs) — surface: CLI+API

**The rule** (mununu#1433): for an objective with a least fixpoint, the default controller mode is one that enforces the objective. `projection` stays available by name.

With no mode named (`--controller-mode` left out, `options.controller_mode` absent, and always for a `controller` declaration), the mode is chosen from the objective:

| the objective, as synthesis reads it | default mode | default mode under `may_disable_all` |
|---|---|---|
| no least fixpoint (propositional, `G b`, `b W c`, `b R c`, a hand-written `nu`) | `projection` | `projection` |
| one least fixpoint (`F b`, `b U c`, `G F b`, `G (a -> F b)`, a hand-written reachability, Büchi or GR(1) nest) | `functional` | `functional` |
| two or more least fixpoints | `product-game` | `functional` (`product-game` has no idle step) |

**When the controller of that mode fails the check below, the others are tried.** With no mode named, the modes `functional`, `product-game`, `permissive`, `projection` are built in that order (a mode that refuses the request is skipped) and the first controller that passes the check is returned; a message says which mode built it. `ltl X b` is the measured case: `projection` is chosen first, fails, and `functional` passes. The extra builds happen only after a failed check. When none passes, the controller of the first mode is returned with the note of the next paragraph, which then says that no mode builds a controller that enforces the objective.

`parity-game` is not a default: it can disagree with the other modes on a plant that mixes controllable and uncontrollable moves (mununu#1420), and it has no idle step.

**The check.** After a controller is built, in any mode, synthesis model-checks the objective on that controller over every run it leaves: each controllable box of the objective is read as the plain box, and the atoms keep the values they have on the plant. The result is in `diagnostics.controller_check` (`enforces`, `violates`, `not-checked`), next to `diagnostics.controller_mode` (the mode that ran); the CLI prints both. The cost is one more fixpoint evaluation, on the controller, which is no larger than the plant in every mode but `product-game` (plant × least fixpoints).

When the check fails the controller is still returned, and the report carries a typed note in `notes` — on the API response, in `--json` and in `--dump-json` (`kind`, `level`, `summary`, `detail`) — which the run-level verdict carries in `verdict.notes`. Beside `controller-does-not-enforce` the verdict's strict reading is `unknown` (`verdict.strict_outcome`, exit `3` under `--strict`; see [`docs/api-schemas/verdict.md`](api-schemas/verdict.md)); `outcome` stays `holds`:

| `kind` | `level` | when |
|---|---|---|
| `controller-does-not-enforce` | `soundness-caveat` | the controller leaves a run that violates the objective. The text names the mode, the default mode for the objective and how to ask for it on the surface that ran |
| `controller-not-checked` | `scope-caveat` | the check does not read this controller (`parity-game`: its states are game positions) or this objective (a controllable diamond, a negated controllable box) |

The answer `realizable` is not changed by the check: it says a controller exists; the note says the one returned is not it.

**Where no mode named still returns a controller that does not enforce** (measured; each is reported by the note, none is silent):

- two or more least fixpoints under `may_disable_all` (`product-game`, the mode with one counter per goal, has no idle step).
- a hand-written conjunction of two reachabilities, and the response fixpoint with a bare goal (see the next section): the formula is evaluated per state, so it can accept a plant on which no single controller wins. There `realizable` is the branching-time reading of the formula, and no mode enforces it.

## What a formula means under synthesis

> Source of truth: [`RealizedFormula::objective_for_synthesis`](../crates/mununu-core/src/context_dsl/realize.rs), [`translate_game`](../crates/mununu-core/src/ltl/universal.rs), [`game_not_read_reason`](../crates/mununu-core/src/ltl/universal.rs), [`SynthesisObjective`](../crates/mununu-core/src/context/mod.rs), [`no_controllable_step_note`](../crates/mununu-core/src/context/diagnostics.rs) — surface: CLI+API

Synthesis evaluates the formula on the plant and keeps the states that satisfy it. Which moves a controller may withhold is said by the formula's own steps, not by the verb:

- **The controllable box `[(ctrl = controllable)] X` is the game step.** It holds at a state when every uncontrollable move leads into `X` and, where the state has controllable moves, at least one of them leads into `X`. A safety objective is `nu X. (safe && [(ctrl = controllable)] X)`; reaching a goal is `mu X. (goal || ([(ctrl = controllable)] X && <> true))`.
- **The plain box `[] X` ranges over every move of the plant.** A formula with only plain steps restricts no controllable move, so synthesis answers whether the plant as it stands satisfies it. When such a formula is unrealizable on a plant that has controllable moves, the result says so and names the controllable box; the trace shown with it is a path of the plant, not a strategy of the environment (mununu#1412).
- **An `ltl` body is a game objective** (mununu#1412, mununu#1427): the controller withholds controllable labels to keep it, as in LTL realizability and supervisory control. `context eval` and the verify route still read the same body over every path. The game reading covers (`b`, `c` without temporal operators; negations are pushed inward first):
  - the shapes where each step holds one obligation: `G b`, `F b`, `b U c`, `b W c`, `b R c`, `X` over those, and `b && ψ`, `b || ψ`. Each step of the every-path formula becomes the controllable box;
  - **recurrence `G F b`**, the Büchi game: `nu Y. mu X. ((b && [(ctrl = controllable)] Y) || ([(ctrl = controllable)] X && <> true))`;
  - **response `G (a -> F b)`**: `nu Y. ((!a || mu X. ((b && [(ctrl = controllable)] Y) || ([(ctrl = controllable)] X && <> true))) && [(ctrl = controllable)] Y)`. The goal of the inner fixpoint is `b && [(ctrl = controllable)] Y`, not `b`: with a bare `b` the controller could answer "reach `b`" with one move and "stay winning" with another, and the formula would accept a plant on which no single strategy wins. `<> true` is there for the same reason as in `F`: a play that stops has not reached its goal. If you write these two by hand, keep both.
- **For any other `ltl` shape synthesis gives no answer** (mununu#1427): `G (p -> X q)`, a conjunction of two temporal formulas (`G p && F q`, `G F p && G F q`), and an `ltl` body over a composition with `fairness weak;`. The run is **not decided**: `outcome: "unknown"` with the reason in `detail` on the API and in `--dump-json`, `Realizable: not decided` on the CLI, no controller. The run-level `verdict` says `outcome: "unknown"` with the same reason, `strict_outcome: "unknown"`, and has no `realizable`; `--strict` exits `3`. The reason is also the typed note `objective-not-read` of the report's `notes`. It is not reported unrealizable, because the every-path formula of such a body answers "does the plant satisfy it under every move", not "does a controller exist". This holds also where the plant satisfies the body on every path: a controller exists then (one that withholds nothing), but the controller that synthesis would build from the every-path formula is not shown to keep the objective, so no "realizable" is given. It is a mununu limitation; the reason lists the shapes that are read and the remedy, which is to write the objective as a fixpoint with `[(ctrl = controllable)]`. For response and recurrence under assumptions there is also `--controller-mode gr1`.
- **An `eltl` body is synthesised as written** (some path), like a μ-calculus body.

**When an unrealizable answer names `may_disable_all`.** If the objective is unrealizable by default and realizable with the opt-in of the next section, the result says so, names the states whose controllable moves are all bad, and gives the opt-in in the words of the surface that asked: `--may-disable-all` on the CLI, `options.may_disable_all` on the API, the clause `may_disable_all = true;` for a `controller` declaration. The fact is decided by evaluating the same fixpoint once more with the idle step, only after an unrealizable answer. The same text is the typed note `may-disable-all-would-change` of the report's `notes`, which `verdict.notes` carries; the answer stays `violated`.

One limit of the controllable box, measured and open:

- On a plant whose states mix controllable and uncontrollable moves, **`parity-game` can disagree with the other five modes** on a hand-written controllable-box safety formula (mununu#1420). The `ltl` objective is held to agree with the hand-written form in that mode, not to be realizable.

### May the controller disable every controllable move? (`may_disable_all`)

> Source of truth: [`ControllerSynthesisOptions::may_disable_all`](../crates/mununu-core/src/context/mod.rs), [`EvaluationOptions::controller_may_idle`](../crates/mununu-core/src/mu_calculus/evaluator.rs), [`RealizedContext::may_disable_all_for`](../crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API (UI: follow-up, see the briefing)

**By default, no** (the founder's rule of 2026-12-29, mununu#1412): where the plant has controllable moves the controller leaves at least one, so at a state where **every controllable move is bad** the controllable box is false, even when the environment's moves there are all good. An interlock whose only controllable move at a state is the one to withhold is the common case, and it is unrealizable by default.

**The opt-in** lets the controller withhold every controllable move of a state and idle there. It has one name on every surface:

| surface | how |
|---|---|
| CTXDSL | `may_disable_all = true;` in a `controller { … }` |
| HTTP API | `"options": { "may_disable_all": true }` on `POST /api/v1/context/synth` |
| CLI | `mununu context synth … --may-disable-all` |
| MCP | no synthesis tool exists (`context_eval` and `templates` only), so there is nothing to set |

**What it means.** Under the opt-in the controllable box `[(ctrl = controllable)] X` holds at a state `s` when every uncontrollable move leads into `X` and one of: `s` has no controllable move; a controllable move leads into `X`; **`s` itself is in `X`**. Idling is a step that stays in `s`. That one rule gives each kind of objective its expected reading:

- **Safety** (`nu X. (safe && [(ctrl = controllable)] X)`): a safe state may justify itself, so "disable everything and stay" keeps it. This is the supervisor of supervisory control, which only ever disables.
- **Reaching a goal** (`mu X. (goal || [(ctrl = controllable)] X)`): a state enters `X` only through a move into `X` or by being a goal, never through its own idle step. A controller cannot reach anything by stopping, so the opt-in does not make a progress objective hold vacuously.
- The opt-in keeps every state the default keeps: it never turns a realizable objective unrealizable. Where no state has to idle (no controllable move, or a good one beside the bad ones) the two readings give the same states.

**The closed loop may stop.** Where the controller disables everything and the environment has no move either, the closed loop deadlocks. For a safety objective the opt-in accepts that (nonblocking is a separate property in supervisory control, and here it is asked for in the formula). The result says where, in fields a program reads, present only under the opt-in:

| field of `diagnostics` | content |
|---|---|
| `may_disable_all` | `true` |
| `all_controllable_disabled` | the states where the plant has a controllable move and the controller allows none |
| `closed_loop_deadlocks` | those of them where the plant has no uncontrollable move either |

**Precedence: a request only opts in.** The reading is the clause of the `controller` declared for the same automaton and formula, if it has one; otherwise the request. A request for `may_disable_all` against a declaration that says `may_disable_all = false;` is an error naming the controller and the clause; so are two declarations for one automaton and formula that disagree.

**Where it applies.**

| | under `may_disable_all` |
|---|---|
| modes `projection`, `functional`, `signature-memory`, `permissive` | supported. `functional` and `signature-memory` idle rather than take a controllable move that worsens the state's rank |
| mode `product-game` | supported for a formula with no least fixpoint; refused otherwise, naming the modes above |
| mode `parity-game` | refused, naming the modes above (its solver has no idle move) |
| mode `gr1` | refused: the GR(1) game is solved over the specification's inputs and outputs |
| an `ltl` body in the game fragment | follows the controllable box, as by default |
| a composition | supported; a label one member controls and another carries stays uncontrollable (mununu#592) |
| a controllable diamond `<(ctrl = controllable)>`, a controllable box that names labels or a step bound | keep the default reading; the diagnostics say so |
| the 3-valued (may/must) evaluation | refused |
| an unrealizable answer on the API | no counterstrategy graph (it is built for the default reading only); the diagnostics say so |
| XState, SystemVerilog and CTXDSL exports | the state is exported without the disabled moves |

```
controllers {
    controller interlock {
        source Modes;
        satisfying never_fire_unkeyed;
        may_disable_all = true;
    }
}
```

Consulted for the rule: Ramadge & Wonham, *Supervisory control of a class of discrete event processes* (SIAM J. Control Optim. 25(1), 1987, doi:10.1137/0325013), where a supervisor disables controllable events and nonblocking is a separate requirement; *Supervisory Control Theory with Event Forcing* (arXiv:2404.08469), which states the same of the standard theory before adding forcing; the SYNTCOMP conventions (arXiv:1611.07626), where the system always answers, which is the default here. Tests: `tests/ctxdsl/synth_may_disable_all_1412.rs`.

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

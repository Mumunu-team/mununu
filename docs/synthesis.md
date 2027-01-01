# Strategy Extraction & Synthesis Modes

> Source of truth: [`crates/mununu-core/src/context/synthesis.rs`](../crates/mununu-core/src/context/synthesis.rs) and [`crates/mununu-core/src/api/handlers.rs`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

## ControllerMode

Several modes control how synthesis extracts a strategy from the winning region:

- **Projection** (`--controller-mode projection`; the first mode tried for an objective with no least fixpoint). Keeps **all** transitions between winning states. Not a strategy — just the winning region as a sub-CLTS. It enforces a safety objective (any move inside the region keeps the invariant) and in general does not enforce an objective with a least fixpoint: staying in the region is not the same as making progress (mununu#1433).
- **Functional** (`--controller-mode functional`, legacy `--extract-strategy`; the first mode tried for an objective with a least fixpoint). Picks **one** controllable label per state — the one whose worst target has the lexicographically smallest signature (best mu-progress). Deterministic. **Sound for a single objective, but UNSOUND for conjunctive safety+liveness (GR(1)) objectives**: it can pick different controllable moves for different obligations at the same plant state, and the underlying model-checking evaluation over-approximates the winning region (conjuncts are intersected pointwise — "can force each" ≠ "can force both"). For reactive assume/guarantee specs, use **Gr1**. (Oracle-confirmed on `examples/tlsf/request_grant.tlsf`: the Functional/ProductGame controller violates `G(grant → X !grant)`.)
- **Permissive**. Keeps **all** controllable transitions whose target signature is ≤ the source's. Maximally permissive supervisor (Ramadge-Wonham canonical). Nondeterministic, composable with other supervisors.
- **Gr1** (`--controller-mode gr1`). **Sound** reactive controller synthesis from an LTL assume/guarantee spec, via the direct GR(1) fixpoint (Piterman–Pnueli–Sá'ar) over a monitor-augmented game where the safety guarantees **constrain the game arena** rather than being intersected as denotational conjuncts. So both the realizability verdict and the extracted strategy are sound for conjunctive safety+liveness. Needs the **structured** LTL spec (assumptions + guarantees + input/output signals), so it is driven from the adapter IR rather than the combined μ-calculus formula: CLI `context synth --controller-mode gr1 [--emit-sv FILE]`, API `POST /api/v1/context/synth` with `options.controller_mode: "gr1"` (the controller SV in `controller_native`; 0.5 folded `/synth/gr1` here), UI `synthesizeGr1`. Currently supports TLSF sources and the fragment {invariant safety, transition safety `G(pre → X post)`, input fairness `GF p`, response `G(trig → F resp)`}; ≥2 system guarantees give a sound verdict but no emitted controller yet (multi-guarantee strategy memory is future work).

> Source of truth: [`ControllerMode`](../crates/mununu-core/src/context/mod.rs) · GR(1): [`synthesise_gr1`](../crates/mununu-core/src/mu_calculus/gr1_build.rs), [`gr1_win`](../crates/mununu-core/src/mu_calculus/gr1.rs), [`synthesise_gr1_from_ir`](../crates/mununu-core/src/adapter/gr1_synth.rs), [`gr1_synthesize_handler`](../crates/mununu-core/src/api/handlers.rs) — surface: CLI+API+UI

### A controller enables labels; the plant chooses the transition

> Source of truth: [`ControllableChoices`](../crates/mununu-core/src/mu_calculus/evaluator.rs), test [`x1469_a_controllable_label_with_two_targets_is_the_plants_choice`](../crates/mununu-core/tests/ctxdsl/synth_controller_enforces_1433.rs) — surface: CLI+API

**The rule** (the maintainer's ruling of 2026-12-30, mununu#1469): a controller enables or disables **labels**. Which transition of an enabled label fires is the plant's choice. So a controllable label with two targets from one state is not resolved in the controller's favour: the controllable box `[(ctrl = controllable)] X` holds in a state when every uncontrollable move leads into `X` and one controllable label has **all** its transitions leading into `X`. An objective that needs the good target of such a label is unrealizable, in every controller mode; it is realizable when every target is winning, or when another label has only winning targets.

This is the supervisor of Ramadge & Wonham (the reference of the `may_disable_all` section below): it observes and disables events, not the transition the plant takes on one.

Not covered: the 3-valued evaluation of the controllable step (`KleeneT` / `KleeneF` / `KleeneBot` on a KMTS) and the symbolic engines that read RTL still read each controllable transition on its own. Tracked in mununu#1473.

### The first mode follows the objective, and every controller is checked on the plant composed with it

> Source of truth: [`ControllerMode::default_for`](../crates/mununu-core/src/context/mod.rs), [`Context::check_closed_loop`](../crates/mununu-core/src/context/enforcement.rs), [`SynthesisNote`](../crates/mununu-core/src/context/mod.rs), tests [`x1433_every_mode_enforces_the_objective_or_says_it_does_not`](../crates/mununu-core/tests/ctxdsl/synth_controller_enforces_1433.rs), [`x1470_a_controller_that_omits_a_move_of_the_plant_fails_the_check`](../crates/mununu-core/src/context/enforcement.rs) — surface: CLI+API

With no mode named (`--controller-mode` left out, `options.controller_mode` absent, and always for a `controller` declaration), the first mode is chosen from the objective:

| the objective, as synthesis reads it | first mode |
|---|---|
| no least fixpoint (propositional, `X b`, `G b`, `b W c`, `b R c`, a hand-written `nu`) | `projection` |
| one or more least fixpoints (`F b`, `b U c`, `G F b`, `G (a -> F b)`, a hand-written reachability, Büchi or GR(1) nest, two recurrences) | `functional` |

**When the controller of that mode fails the check below, the others are tried.** With no mode named, the modes `functional`, `product-game`, `permissive`, `projection` are built in that order (a mode that refuses the request is skipped) and the first controller that passes the check is returned. The result names the mode that built it (`diagnostics.controller_mode`) and the modes whose controller failed before it (`diagnostics.controller_modes_failed`, and a message). With two or more least fixpoints `functional` is kept when it passes and `product-game` (one counter per goal) is what follows it (the ruling of 2026-12-30). The extra builds happen only after a failed check.

`parity-game` is never chosen when no mode is named: it has no idle step, so it refuses `may_disable_all`. Named, it builds its controller from its own game and the controller is checked like every other mode's (mununu#1420, below).

**The check** runs on the plant composed with the controller, the automaton a user gets by writing the controller out and composing it with the plant (`composition { asynchronous sys { members [Plant, Controller]; } }`): a move on a label both hold is taken together, by every pair of transitions that carry it. On every reachable state of the composition it asks, in this order:

1. no uncontrollable move of the plant is blocked: a controller that omits one, or has no state for where the plant can go, fails;
2. the plant is not stopped: where the plant has a move, the composition has one (not asked under `may_disable_all`). Only a state with **no move at all** is a stop (the maintainer's ruling of 2026-12-31, the nonblocking reading of supervisory control). A controller may withhold every controllable move of a state where a move of the environment remains;
3. every run satisfies the objective: each controllable box of the objective is read as the plain box, and the atoms keep the values they have on the plant.

The result is in `diagnostics.controller_check` (`enforces`, `violates`, `not-checked`); the CLI prints it. A controller of one state and no move, which an earlier check passed for `X b` and `X (X b)` because it read the objective on the controller alone, fails at 1 or 2 (mununu#1470). `diagnostics.all_controllable_disabled` names the states where the controller that is returned withholds every controllable move the plant has. The cost is one composition (at most plant × controller states) and one fixpoint evaluation on it.

**A controller that fails the check is withheld** (mununu#1471). The result is the third state of a synthesis, beside "a controller" and "unrealizable": a controller was built and failed its check. Then

- no controller is in the result (no states, no `--emit-dsl` file, no `controller_content`), and `controller_withheld` is `true` (API response and `--json`);
- `outcome` is `unknown` and `realizable` is absent — not `false`: the run does not say that no controller exists;
- the typed note `controller-does-not-enforce` in `notes` (`kind`, `level`, `summary`, `detail`; carried in `verdict.notes`) says which mode built the controller and what failed. With no mode named it says that no mode builds a controller that passes, and names them.

| `kind` | `level` | when |
|---|---|---|
| `controller-does-not-enforce` | `soundness-caveat` | a controller was built, failed its check and is withheld; the run is not decided |
| `plain-diamond` | `scope-caveat` | the objective has a plain diamond `<> φ` with φ other than `true`: it is solved and checked as written, and asks for a possible run, not for every run the controller leaves. The answer and its strict reading are unchanged |
| `controller-not-checked` | `scope-caveat` | the check does not read this objective (a controllable diamond, a negated controllable box), or the composition is past the size the check reads. The controller is returned, `outcome` is `holds`, and the verdict's strict reading is `unknown` (`verdict.strict_outcome`, exit `3` under `--strict`; see [`docs/api-schemas/verdict.md`](api-schemas/verdict.md)): an unchecked controller is not a strict `holds` |

**Why the game can say "won" where no controller passes.** The winning region is computed state by state. That accepts some plants on which no single controller wins: a hand-written conjunction of two reachabilities, the response fixpoint with a bare goal (see the next section), and a plant where two targets of one label are both winning but need different labels next (a controller sees the label, not the target taken; under `may_disable_all` a safety objective is met there by enabling nothing). Synthesis does not tell "no controller exists" from "these modes do not build it", so the answer is `unknown`. Measured cells that stay `unknown` with no mode named: two or more least fixpoints under `may_disable_all` (`product-game` has no idle step), and the three plants just named.

**The controller that is written out.** A controller with leading steps (`X b`, `X (X b)`, `a || F b`) has a state per step, named `<plant state>__step_<n>`; after the objective asks nothing more it follows the plant in states named `<plant state>__free`. (An objective with no step at all, a state condition, gets the plant under the plant's own names.) **The controller is deterministic over labels.** It sees the plant's labels, not which target of a label was taken, nor which initial state the plant started in (every unrolled copy of an initial location is one, see [`ctxdsl-modelling-guide.md`](ctxdsl-modelling-guide.md) §4). So where a label has several targets, or the plant several initial states, a controller state stands for the set of plant states the labels seen so far leave possible; it is named `<first state>__or_<n>_more`. In such a state an uncontrollable label is followed from every member, and a controllable label is enabled when no member withholds it where its plant state offers it. Where every label has one target and the plant one initial state, each controller state follows one plant state, as before. A mode refuses a plant that would need more than 50 000 controller states. The CTXDSL text (`--emit-dsl`, `--output-format ctxdsl`, `controller_content`) lists every label the controller takes part in in the automaton's own `alphabet { }` block, the labels it holds and never enables included (marked `// never enabled by the controller`; until the ruling of 2026-12-31 they sat on a made-up state `withheld_labels` that no move reaches). Composed with the plant as written, the controller then stops those labels; without them a label the controller withholds everywhere would be the plant's alone in the composition. A label in that block is carried, not classified: the plant's `controllable { }` block still says who decides each label in the composition, which is built with no "claimed by more than one automaton" error and no `[mununu#592]` note. **Who owns controllability in the composition of a plant and its controller: the plant.** The controller automaton enables or withholds; it declares nothing.

## What a formula means under synthesis

> Source of truth: [`RealizedFormula::objective_for_synthesis`](../crates/mununu-core/src/context_dsl/realize.rs), [`translate_game`](../crates/mununu-core/src/ltl/universal.rs), [`game_not_read_reason`](../crates/mununu-core/src/ltl/universal.rs), [`SynthesisObjective`](../crates/mununu-core/src/context/mod.rs), [`NOTE_PLAIN_DIAMOND`](../crates/mununu-core/src/context/mod.rs), [`no_controllable_step_note`](../crates/mununu-core/src/context/diagnostics.rs) — surface: CLI+API

Synthesis evaluates the formula on the plant and keeps the states that satisfy it. Which moves a controller may withhold is said by the formula's own steps, not by the verb:

- **The controllable box `[(ctrl = controllable)] X` is the game step.** It holds at a state when every uncontrollable move leads into `X` and one of: the state has no controllable move; one controllable label has all its transitions leading into `X`; the state has an uncontrollable move (the controller withholds every controllable one and waits, see [Stopping the plant, and waiting for the environment](#stopping-the-plant-and-waiting-for-the-environment)). A safety objective is `nu X. (safe && [(ctrl = controllable)] X)`; reaching a goal is `mu X. (goal || ([(ctrl = controllable)] X && <> true))`. Other filters in the guard (`labels`, `req_next`, `forb_next`) limit which labels the controller may choose, and not what it has to answer for: every uncontrollable move still has to lead into `X`, and a label with an outcome outside the filter is no answer, because the plant picks the outcome (mununu#1538). Where `req_cur` or `forb_cur` fails, the box asks nothing.
- **The controllable diamond `<(ctrl = controllable)> X` asks for a step the controller forces** (mununu#1521). Every uncontrollable move leads into `X`, and a step is taken: one controllable label has all its transitions leading into `X`, or the state has only uncontrollable moves, at least one. Unlike the box it does not accept waiting where the state has a controllable move, nor a state with no move, so `mu X. (goal || <(ctrl = controllable)> X)` needs no `<> true`. Every mode reads it so, `parity-game` included. The closed-loop check reads it as "every move that is left leads into `X`, and where the plant has a controllable move the controller keeps one". It does not read one that also names labels, a state condition or a step bound, one under a negation, or a step of the environment `(ctrl = environment)`: the controller is then reported `not-checked`, with the reason. The four operators are in one table in [`wiki/Mu-Calculus-Reference.md`](../wiki/Mu-Calculus-Reference.md#controllability-aware-modalities).
- **The plain box `[] X` ranges over every move of the plant.** A formula with only plain steps restricts no controllable move, so synthesis answers whether the plant as it stands satisfies it. When such a formula is unrealizable on a plant that has controllable moves, the result says so and names the controllable box; the trace shown with it is a path of the plant, not a strategy of the environment (mununu#1412).
- **The plain diamond `<> X` asks for a possible run, and is solved as written** (the maintainer's ruling of 2026-12-31). It holds at a state where SOME move leads into `X`, the environment's included, so `mu X. (goal || <> X)` is realizable on a plant where the environment can also take every run away from the goal. The answer is the formula's: the controller is built and checked against it as written, and the result carries the typed note `plain-diamond` (in `notes`, in `verdict.notes`, and as a line of the diagnostics), which says so and names the form that asks for every run: the controllable box, `mu X. (goal || ([(ctrl = controllable)] X && <> true))`, or `ltl F goal`. `<> true` ("a move exists") is not such a question and carries no note; nor does a controllable diamond, which asks what the controller can force.
- **An `ltl` body is a game objective** (mununu#1412, mununu#1427): the controller withholds controllable labels to keep it, as in LTL realizability and supervisory control. `context eval` and the verify route still read the same body over every path. The game reading covers (`b`, `c` without temporal operators; negations are pushed inward first):
  - the shapes where each step holds one obligation: `G b`, `F b`, `b U c`, `b W c`, `b R c`, `X` over those, and `b && ψ`, `b || ψ`. Each step of the every-path formula becomes the controllable box;
  - **recurrence `G F b`**, the Büchi game: `nu Y. mu X. ((b && [(ctrl = controllable)] Y) || ([(ctrl = controllable)] X && <> true))`;
  - **response `G (a -> F b)`**: `nu Y. ((!a || mu X. ((b && [(ctrl = controllable)] Y) || ([(ctrl = controllable)] X && <> true))) && [(ctrl = controllable)] Y)`. The goal of the inner fixpoint is `b && [(ctrl = controllable)] Y`, not `b`: with a bare `b` the controller could answer "reach `b`" with one move and "stay winning" with another, and the formula would accept a plant on which no single strategy wins. `<> true` is there for the same reason as in `F`: a play that stops has not reached its goal. If you write these two by hand, keep both.
- **For any other `ltl` shape synthesis gives no answer** (mununu#1427): `G (p -> X q)`, a conjunction of two temporal formulas (`G p && F q`, `G F p && G F q`), and an `ltl` body over a composition with `fairness weak;`. The run is **not decided**: `outcome: "unknown"` with the reason in `detail` on the API and in `--dump-json`, `Realizable: not decided` on the CLI, no controller. The run-level `verdict` says `outcome: "unknown"` with the same reason, `strict_outcome: "unknown"`, and has no `realizable`; `--strict` exits `3`. The reason is also the typed note `objective-not-read` of the report's `notes`. It is not reported unrealizable, because the every-path formula of such a body answers "does the plant satisfy it under every move", not "does a controller exist". This holds also where the plant satisfies the body on every path: a controller exists then (one that withholds nothing), but the controller that synthesis would build from the every-path formula is not shown to keep the objective, so no "realizable" is given. It is a mununu limitation; the reason lists the shapes that are read and the remedy, which is to write the objective as a fixpoint with `[(ctrl = controllable)]`. For response and recurrence under assumptions there is also `--controller-mode gr1`.
- **An `eltl` body is synthesised as written** (some path), like a μ-calculus body.

**When an unrealizable answer names `may_disable_all`.** If the objective is unrealizable by default and realizable with the opt-in below, the result says so, names the states whose moves are all controllable and all bad, and gives the opt-in in the words of the surface that asked: `--may-disable-all` on the CLI, `options.may_disable_all` on the API, the clause `may_disable_all = true;` for a `controller` declaration. The fact is decided by evaluating the same fixpoint once more with the stop allowed, only after an unrealizable answer. The same text is the typed note `may-disable-all-would-change` of the report's `notes`, which `verdict.notes` carries; the answer stays `violated`.

`parity-game` solves its own game, and reads the controllable step by the same rule: the controller chooses one label or, where an uncontrollable move remains, to wait; the environment then answers with one of its own moves or with a transition under the chosen label. On a plant whose states mix controllable and uncontrollable moves it used to count every move as the environment's and could disagree with the other five modes (mununu#1420); it now answers `unrealizable` exactly where they do.

Its controller is an automaton over the plant's labels, like every other mode's (mununu#1420; it used to be a graph of game positions that no composition and no check could read). A state of it is a state of the plant with the set of step sub-formulas the strategy still has open there, named after the plant state (`Choose`, then `Choose__game_2`, … when the same plant state is reached with other sub-formulas open). In each state it keeps every uncontrollable move, and of the controllable labels the open controllable boxes range over, the one its strategy takes; where several boxes are open at once (`G (a -> F b)` has the box of `G` and the box of `F`) it enables one label for all of them, the label of the box inside the innermost least fixpoint, when every other box still wins after it. The controller is then checked on the plant composed with it and withheld when it fails, so a `parity-game` run that returns a controller is a strict `holds`. Two defects of the solver were found on the way and fixed: the strategy it returned was "any move that stays in the winning region", which does not reach a goal; and the game gave a priority to the position of a fixpoint's binder only, which a play passes once, so a play that regenerated a least fixpoint for ever counted as won (`a_play_that_regenerates_a_least_fixpoint_for_ever_is_lost`, `the_strategy_reaches_the_goal_it_does_not_only_stay_in_the_region`). The answer `realizable` was not affected: it is the fixpoint evaluation's, which runs first.

One limit, measured and open: the 3-valued (may/must) evaluation and the symbolic engines that read RTL still take the controllable step per transition, with no waiting (mununu#1473).

### Stopping the plant, and waiting for the environment

> Source of truth: [`has_move_the_controller_cannot_withhold`](../crates/mununu-core/src/mu_calculus/evaluator.rs), [`Context::check_closed_loop`](../crates/mununu-core/src/context/enforcement.rs), test [`x1485_a_controller_may_wait_where_the_environment_has_a_move`](../crates/mununu-core/tests/ctxdsl/synth_controller_enforces_1433.rs) — surface: CLI+API

**The rule** (the maintainer's ruling of 2026-12-31, replacing the rule of 2026-12-29 on mununu#1412). "Stops the plant" means a full deadlock, the nonblocking reading of supervisory control: a state of the plant composed with the controller that has **no move at all**, where the plant alone has one. So

- a controller **may withhold every controllable move** of a state as long as an uncontrollable move remains there. An interlock whose only controllable move at a state is the one to withhold is realizable by default when the environment has a move in that state;
- a controller may not leave a state with no move (unless `may_disable_all`, below). Where every move of a state is controllable, it keeps at least one.

**How waiting is read for a liveness objective.** The closed loop is the plant composed with the controller, and a run of it is a maximal path: a sequence of moves that ends only in a state with no move. No step is added in which nothing happens. Three consequences, each measured by the test above:

1. **Where only moves of the environment remain, one of them is taken.** A controller that withholds every controllable move in a state and waits there satisfies `F goal` or `G F goal` exactly when every run through the moves that remain does: each uncontrollable move of the state must lead on towards the goal. The plant `M0 -c-> Good | Bad`, `M0 -u_ok-> Good`, `Good -again-> M0` satisfies `G F Good` with `c` withheld: from `M0` the only move is `u_ok`.
2. **An environment that may stay silent is modelled, not assumed.** Mununu does not assume that the environment may refuse to move for ever in a state where it has a move; a model in which it may says so with an uncontrollable move that stays in the state (`transition M0 -> M0 on label wait;`). With that move, waiting no longer satisfies `F goal`: the run that takes `wait` for ever never reaches it, and the objective is unrealizable unless a controllable label reaches the goal on all its transitions.
3. **A controller that waits for ever where the environment has no move does not satisfy `F` or `G F`.** Without `may_disable_all` such a controller stops the plant and fails the check. With it, the stop is a run that stays in its state for ever: it satisfies a safety objective that holds there, and `F goal` / `G F goal` only if the state is a goal.

If your plant is closed by a weak-fairness or scheduling assumption instead, state it in the objective (for response and recurrence under assumptions there is `--controller-mode gr1`).

A controller of the modes that pick one label (`functional`, `signature-memory`, `product-game`) keeps its label in a state with an uncontrollable move only when the label's worst target is no further from the goal than the worst target of the environment's moves; otherwise it withholds every controllable move there and waits. `projection` and `permissive` keep every label they kept before.

### May the controller stop the plant? (`may_disable_all`)

> Source of truth: [`ControllerSynthesisOptions::may_disable_all`](../crates/mununu-core/src/context/mod.rs), [`EvaluationOptions::controller_may_idle`](../crates/mununu-core/src/mu_calculus/evaluator.rs), [`RealizedContext::may_disable_all_for`](../crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API (UI: follow-up, see the briefing)

**By default, no**: a controller leaves a move wherever the plant has one (the section above). At a state where **every move is controllable and every one of them is bad** the controllable box is false.

**The opt-in** lets the controller withhold every move of such a state and stop the plant there. It has one name on every surface:

| surface | how |
|---|---|
| CTXDSL | `may_disable_all = true;` in a `controller { … }` |
| HTTP API | `"options": { "may_disable_all": true }` on `POST /api/v1/context/synth` |
| CLI | `mununu context synth … --may-disable-all` |
| MCP | no synthesis tool exists (`context_eval` and `templates` only), so there is nothing to set |

**What it means.** Under the opt-in the controllable box `[(ctrl = controllable)] X` holds at a state `s` when every uncontrollable move leads into `X` and one of: the default cases (no controllable move; a controllable label with all its transitions into `X`; an uncontrollable move beside the controllable ones); or `s` has no uncontrollable move and **`s` itself is in `X`**. A full stop is a step that stays in `s`. That one rule gives each kind of objective its expected reading:

- **Safety** (`nu X. (safe && [(ctrl = controllable)] X)`): a safe state may justify itself, so "disable everything and stay" keeps it. This is the supervisor of supervisory control, which only ever disables.
- **Reaching a goal** (`mu X. (goal || [(ctrl = controllable)] X)`): a state enters `X` only through a move into `X` or by being a goal, never through its own stop. A controller cannot reach anything by stopping, so the opt-in does not make a progress objective hold vacuously.
- The opt-in keeps every state the default keeps: it never turns a realizable objective unrealizable. Where no state has to stop (no controllable move, a good label, or an uncontrollable move) the two readings give the same states.

**The closed loop may stop.** Where the controller disables everything and the environment has no move either, the closed loop deadlocks. For a safety objective the opt-in accepts that (nonblocking is a separate property in supervisory control, and here it is asked for in the formula). The result says where, in fields a program reads:

| field of `diagnostics` | content |
|---|---|
| `may_disable_all` | `true` (present only under the opt-in) |
| `all_controllable_disabled` | the states where the plant has a controllable move and the controller allows none (also without the opt-in: there an uncontrollable move remains in each) |
| `closed_loop_deadlocks` | the states where the plant has a move and the closed loop none (only under the opt-in) |

**Precedence: a request only opts in.** The reading is the clause of the `controller` declared for the same automaton and formula, if it has one; otherwise the request. A request for `may_disable_all` against a declaration that says `may_disable_all = false;` is an error naming the controller and the clause; so are two declarations for one automaton and formula that disagree.

**Where it applies.**

| | under `may_disable_all` |
|---|---|
| modes `projection`, `functional`, `signature-memory`, `permissive` | supported. `functional` and `signature-memory` stop rather than take a controllable move that worsens the state's rank |
| mode `product-game` | supported for a formula with no least fixpoint; refused otherwise, naming the modes above |
| mode `parity-game` | refused, naming the modes above (its solver has no stop) |
| mode `gr1` | refused: the GR(1) game is solved over the specification's inputs and outputs |
| an `ltl` body in the game fragment | follows the controllable box, as by default |
| a composition | supported; a label one member controls and another carries stays uncontrollable (mununu#592) |
| a controllable diamond `<(ctrl = controllable)>`, a controllable box that names labels or a step bound | keep the default reading (waiting where the environment has a move, for the box; a stopped plant takes no step, for the diamond); the diagnostics say so |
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

Consulted for the rule: Ramadge & Wonham, *Supervisory control of a class of discrete event processes* (SIAM J. Control Optim. 25(1), 1987, doi:10.1137/0325013), where a supervisor disables controllable events, may disable all of them, and nonblocking is a separate requirement; *Supervisory Control Theory with Event Forcing* (arXiv:2404.08469), which states the same of the standard theory before adding forcing; the SYNTCOMP conventions (arXiv:1611.07626), where the system always answers; since the ruling of 2026-12-31 the default here is the supervisory one with the full stop excluded. Tests: `tests/ctxdsl/synth_may_disable_all_1412.rs`.

## Signatures

The **signature** of a state is its tuple of iteration ranks per fixpoint variable (outermost first). For mu-variables, smaller rank = closer to goal. The functional strategy picks the most progressive move; the permissive supervisor enables all non-regressive moves.

The winning-region / realizability verdict is always correct **for the model** at any alternation depth — the fixpoint engine evaluates the full modal-mu calculus exactly. Counterstrategies are also positional — both players have memoryless winning strategies (positional determinacy of parity games, Zielonka 1998). Memoryless on the model-checking product = finite-memory on the plant; the memory is the iteration-rank signature from fixpoint evaluation.

**Transfer to the concrete system depends on the abstraction.** For pure-safety (ν, depth-1) properties, an over-approximating 2-valued model is enough; sound verdicts transfer. For properties with alternating fixpoints (νμ in GR(1), nested obligations), the 2-valued model is *not* enough — see [`CLAUDE.md` → Soundness Guarantees](../CLAUDE.md#soundness-guarantees) and [`docs/abstraction.md`](abstraction.md). Use the KMTS + Kleene 3-valued path: definite (`KleeneT` / `KleeneF`) verdicts transfer at every alternation depth; `KleeneBot` triggers CEGAR refinement (R.5).

## Lasso traces

Counterexample traces for liveness use lasso format `prefix -> (cycle)^ω` with transition labels; on the wire each lasso is a `Trace` (`kind: "lasso"`, `steps[].labels`, `loop_start`, 0.5). The cycle detection uses DFS in the losing region. The last `cycle_labels` entry is the closing edge back to `cycle[0]`.

## Counterstrategy in synthesis response

The `/context/synth` endpoint automatically returns a `counterstrategy` field (with Cytoscape graph elements) for unrealizable cases. The graph is filtered to states reachable from initials via kept transitions (post-strategy-extraction BFS).

## Formula inversion

When inverting mu-calculus formulas, do **not** negate fixpoint variable references inside the body. Keep variables positive — the dual fixpoint's changed starting point (mu starts empty, nu starts full) handles the semantics. Negating variables causes infinite oscillation between all-true and all-false. What stands under a `!` is copied, not inverted: the negation of `!p` is `p` (mununu#1517). The inversion ([`invert`](../crates/mununu-core/src/mu_calculus/invert.rs)) tracks the polarity, so a variable under an even number of `!` from its binder stays as written; under an odd number the fixpoint has no value, and the inversion is refused with the variable's name. This is also stated in CLAUDE.md's API & Endpoint Performance bullet because it bites at the handler layer.

## Nondeterminism and controllability (Skolem paradigm)

The controller chooses **which label** to trigger, but cannot choose **which outcome** occurs when multiple transitions share the same label (nondeterminism). Nondeterministic outcomes are always adversarial — **all** must satisfy — regardless of whether the label is controllable or uncontrollable.

Controllability only determines **who triggers** the label (controller vs environment), **not** the outcome.

This reading belongs to the **controllability-scoped** modalities, `<(ctrl = controllable)> φ` / `[(ctrl = controllable)] φ` and their negations, the `environment` forms. A **bare diamond `<> φ`** is the standard existential one (mununu#125): some successor satisfies `φ`, whoever would choose it. `mu X. (Goal || <> X)` therefore asks whether a path to `Goal` exists; `mu X. (Goal || <(ctrl = controllable)> X)` asks whether the controller can force one. On a state with two `risky` transitions, one to `Good` and one to `Bad`, the first holds and the second does not ([`wiki/Mu-Calculus-Reference.md`](../wiki/Mu-Calculus-Reference.md) has the example).

This is the Skolem-paradigm rule and is the reason TLSF / AIGER use a turn-based encoding (see [`adapters/tlsf-aiger.md`](adapters/tlsf-aiger.md)).

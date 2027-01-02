# Mu-Calculus Reference

> **Alpha Software** — Mununu is under active development. APIs, syntax, and behavior may change. We welcome feedback and bug reports via [GitHub Issues](https://github.com/Mumunu-team/mununu/issues).

Mununu uses the modal mu-calculus as its core property language. This page covers every operator, explains fixpoint iteration, and lists common formula patterns you can reuse.

## Boolean Connectives

| Syntax | Meaning |
|--------|---------|
| `true` | Satisfied by every state |
| `false` | Satisfied by no state |
| `phi && psi` | Conjunction -- both must hold |
| `phi \|\| psi` | Disjunction -- at least one must hold |
| `! phi` | Negation |

Parentheses control precedence: `(phi \|\| psi) && chi`.

## State Predicates

State names declared in your automaton serve as atomic propositions. A state predicate is satisfied exactly by the state(s) with that name.

```
// True only in the Lockout state
Lockout

// True in Locked, Strike1, or Strike2
Locked || Strike1 || Strike2
```

## Fixpoint Operators

### Greatest fixpoint: `nu`

```
nu X. phi
```

Computes the **largest** set of states satisfying `phi`, where `X` is a recursion variable that stands for "the set computed so far." Iteration starts from the **full state set** and shrinks.

Use `nu` for **safety and invariance** properties -- things that must hold forever.

### Least fixpoint: `mu`

```
mu X. phi
```

Computes the **smallest** set of states satisfying `phi`. Iteration starts from the **empty set** and grows.

Use `mu` for **reachability and liveness** properties -- things that must eventually happen.

### How fixpoint iteration works

The evaluator repeatedly applies the body `phi` until the result stabilizes:

- **`mu X. phi`**: start with `X = {}` (empty). On each round, compute `phi` with the current `X`, and let the result become the new `X`. Stop when `X` no longer changes. The final `X` is the smallest set closed under `phi`.
- **`nu X. phi`**: start with `X = S` (all states). Same iteration, but shrinking. The final `X` is the largest set closed under `phi`.

Internally, state sets are backed by bitvec for efficient iteration even on large composed systems.

### The variable under a negation

> Source of truth: [`ParseError::NegatedVariable`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/mu_calculus/parser.rs) — surface: CLI+API+UI.

A fixpoint has a value only if its variable stands under an **even** number of `!` inside it. `mu X. (!X)` has none: the iteration goes from no state to every state and back for ever. Such a formula is refused wherever it is written, with the variable and the formula in the message. `mu X. (!(!X))` is accepted, and so is a whole fixpoint under a `!`: `!(mu X. (p || <> X))` says that no state with `p` can be reached.

## Modal Operators

### Box (universal): `[] phi`

```
[] phi
```

Satisfied by a state if **all** of its successors satisfy `phi`. If a state has no successors (deadlock), `[] phi` is vacuously true.

### Diamond (existential): `<> phi`

```
<> phi
```

Satisfied by a state if **at least one** successor satisfies `phi`. If a state has no successors, `<> phi` is false.

## Labeled Modalities

You can restrict modal operators to transitions carrying specific labels.

### Labeled box

```
[ labels = { ack_assert, ack_deassert } ] phi
```

All successors reachable via `ack_assert` or `ack_deassert` transitions must satisfy `phi`. Transitions with other labels are ignored.

### Labeled diamond

```
< labels = { req_assert } > phi
```

There exists a successor reachable via a `req_assert` transition that satisfies `phi`.

### A guard with several parts

Parts are separated by commas inside parentheses: `[ (labels = { a }, req_next = { p }) ] phi`. Without the parentheses the formula is refused.

### A label set is any-of

> Source of truth: [`guard_matches_labels_and_vars`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/mu_calculus/mod.rs) — surface: CLI+API+UI.

`labels = { a, c }` ranges over every transition that carries `a` **or** `c` — the textbook reading of a labelled modality `[K] phi`, and what the two examples above say. A transition carrying a synchronisation vector `{a, b}` matches `labels = { a }`, `labels = { b }` and `labels = { a, b }` alike, since it carries each. (Until mununu#590 the set was matched all-of — only an edge carrying *every* listed label, i.e. the vector itself — so `[ labels = { a, c } ] phi` was vacuously true wherever no single edge carried both; three properties in a real project passed that way.) There is no guard that means "exactly the vector `{a, b}` and nothing else"; that is a property of a transition, not of a modality, and the any-of reading is what "after an `a` or a `c` event" needs.

A guard that names a label **no transition of the model carries** — a typo, or a label from another automaton — makes `[ labels = {…} ] phi` vacuously true and `< labels = {…} > phi` vacuously false. The evaluator warns once per such label (`[mununu#590] modality guard names label …`); the verdict stands, since the formula means what it says.

## Step Bounds

> Source of truth: [`eval_modal_generic`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/mu_calculus/evaluator.rs) — surface: CLI+API+UI.

```
< (steps <= 3) > phi
[ (steps <= 3) ] phi
```

A bound repeats the step of the same modality without the bound:

- `< (steps <= N) > phi`: `phi` after some number of steps from 1 to N. `< (steps <= 2) > phi` is `<> (phi || <> phi)`.
- `[ (steps <= N) ] phi`: `phi` after every number of steps from 1 to N. `[ (steps <= 2) ] phi` is `[] (phi && [] phi)`.

The state itself does not count: `phi` here and nowhere else does not satisfy `< (steps <= 1) > phi`. Write `phi || < (steps <= N) > phi` to count it. `steps <= 0` takes no step and is `phi` at the state itself. `steps = N` is another spelling of `steps <= N`, not "exactly N".

The other fields of the guard (`labels`, `req_cur`, `forb_next`, `ctrl`, …) apply to every one of the steps.

## Controllability-Aware Modalities

> Source of truth: [`ctrl_step`](../crates/mununu-core/src/mu_calculus/ctrl_step.rs) — surface: CLI+API

These operators encode a two-player game between the controller and the environment. They are the key ingredient for controller synthesis.

The controller enables or withholds **labels**. Which transition of an enabled label is taken is the plant's choice. Every other transition is the environment's, and the controller cannot withhold it. The four operators:

| Operator | True at a state where |
|---|---|
| `[ (ctrl = controllable) ] p` | every environment move leads to `p`, **and** one of: the state has no controllable move; one controllable label has all its outcomes in `p`; the state has an environment move to wait for |
| `< (ctrl = controllable) > p` | every environment move leads to `p`, **and** a step is taken: one controllable label has all its outcomes in `p`, or the state has only environment moves, at least one |
| `< (ctrl = environment) > p` | some environment move leads to `p`, **or** the controller has to move and every one of its labels has an outcome in `p`: the state has a controllable move and no environment move |
| `[ (ctrl = environment) ] p` | some environment move leads to `p`, **or** every controllable label has an outcome in `p` and the environment has no move. A state with no move at all is one |

The two environment operators are the exact negations of the controller's: `< (ctrl = environment) > p` is `! [ (ctrl = controllable) ] !p`, and `[ (ctrl = environment) ] p` is `! < (ctrl = controllable) > !p`.

**Which one to use.**

- `[ (ctrl = controllable) ]` asks "can the controller keep the next state in `p`?". It may do so by waiting: where the environment has a move, the controller can enable nothing. Use it for objectives: `nu X. (safe && [ (ctrl = controllable) ] X)`.
- `< (ctrl = controllable) >` asks "can the controller force a step into `p`?". Waiting is no answer where the controller has a label to enable, and a state with no move has no step. Use it for "the controller can force progress".
- The environment's two say where the controller cannot. They appear in the formula of a counterstrategy.
- `[ (ctrl = environment) ] p` is **not** "every environment move leads to `p`". For that, name the environment's labels: `[ (labels = {…}) ] p`.

**A state where the two controllable operators differ.** The environment's moves all lead to `p`, and every controllable label leads out of it. The box is true: the controller waits. The diamond is false: no label of the controller is good, and the environment's moves are not the only ones.

**With other filters in the guard**, the filters limit the controller's choice and nothing else. The environment does not obey them, so its moves are all still asked about.

- `labels`, `req_next`, `forb_next` say which labels the controller may choose. A label is a good choice when **every** one of its outcomes passes the filters and is in `p`: the plant picks the outcome. "No controllable move" in the table reads "no controllable move that passes the filters".
- **Every environment move has to lead to `p`**, whether or not it passes the filters. `[ (labels = {go}, ctrl = controllable) ] p` is false where the environment has a move `fault` that leads out of `p`.
- `req_cur`, `forb_cur` are about the state the step starts from. Where they fail nothing is asked: both boxes are true and both diamonds false.
- The environment's two operators are still the exact negations, with the same filters.

Without `ctrl`, a filter says which transitions the step is about, and the others are not there: `[ (labels = {go}) ] p` says nothing about `fault`.

## Nondeterminism and Controllability (Skolem Paradigm)

There are two diamonds, and they read nondeterminism differently:

- **The bare diamond `<> φ`** is the standard existential one: *some* successor satisfies `φ`. It asks whether a path exists, and says nothing about who chooses it.
- **The controllable diamond** `<(ctrl = controllable)> φ` uses the **Skolem paradigm** described below: the controller picks a label, and every outcome of that label must satisfy `φ`. Every move of the environment must, too: see the table above.

Use the bare diamond for "can this be reached at all"; use the scoped one for "can the controller force it". The rest of this section is about the controllable diamond and the controllable box.

The Skolem paradigm, for nondeterministic transitions under a scoped modality:

- The **controller chooses a LABEL** (action), not a specific transition
- **Nondeterministic outcomes** (multiple transitions with the same label to different targets) are always **adversarial** — ALL outcomes must satisfy the formula
- This holds regardless of whether the label is controllable or uncontrollable

**Controllability determines WHO triggers the label:**
- **Controllable**: the controller can choose to trigger this label or not
- **Uncontrollable**: the environment forces it — the controller can't prevent it

**Nondeterminism determines WHAT happens after triggering:**
- **Deterministic** (one target per label): outcome is predictable
- **Nondeterministic** (multiple targets per label): outcome is adversarial for BOTH players

Example: state S0 with transitions `risky → Good` and `risky → Bad` (both controllable, same label):
- `mu X. (Good || <(ctrl = controllable)> X)` → S0 does NOT satisfy (controller can't guarantee Good — Bad might happen)
- `mu X. (Good || Bad || <(ctrl = controllable)> X)` → S0 DOES satisfy (both outcomes are acceptable)
- `mu X. (Good || <> X)` → S0 DOES satisfy: the bare diamond asks only that some `risky` step reaches Good

## Turn-Based Game Encoding (TLSF/AIGER Adapter)

The TLSF and AIGER adapters generate CTXDSL with a **turn-based encoding** that models Mealy game semantics:

- States include a **turn bit** (LSB): `turn=0` = env's turn (round boundary), `turn=1` = ctrl's turn (intermediate)
- From `turn=0` states: only `env_*` labels (uncontrollable) → `turn=1` states
- From `turn=1` states: only `ctrl_*` labels (controllable) → `turn=0` states

This ensures `[(ctrl=Controllable)]` naturally alternates ∀ env / ∃ ctrl:
- At `turn=0`: all transitions are uncontrollable → **universal** (∀ env moves)
- At `turn=1`: all transitions are controllable → **existential** (∃ ctrl response)

**Turn-guarded formulas**: Propositional checks use `(turn || φ)` to skip evaluation at intermediate states (where the controller hasn't responded yet). Key patterns:

| LTL | Turn-aware mu-calculus |
|-----|----------------------|
| `G φ` | `ν X. ((turn \|\| φ) ∧ [(c)] X)` |
| `F φ` | `μ X. ((!turn ∧ φ) ∨ [(c)] X)` |
| `X φ` | `[(c)] [(c)] φ` |
| `φ U ψ` | `μ X. ((!turn ∧ ψ) ∨ ((turn \|\| φ) ∧ [(c)] X))` |
| `GF φ` | `ν Y. (μ X. ((!turn ∧ φ) ∨ [(c)] X) ∧ [(c)] Y)` |

Where `[(c)]` = `[(ctrl=Controllable)]` and `turn` is a state group for all `turn=1` states.

## Common Patterns

These patterns come up repeatedly in hardware and protocol verification. Copy and adapt them freely. Replace `safe`, `target`, `source` and `p` by state names or predicates of your model.

A formula is read at a state, and a run reports whether the **initial** states satisfy it. To ask something of every reachable state, put it under `nu X. (… && [] X)`.

| Pattern | Formula | Description |
|---------|---------|-------------|
| Safety invariant | `nu X. (safe && [] X)` | `safe` is true in every reachable state |
| Reachability | `mu X. (target \|\| <> X)` | `target` is reachable on some path |
| Controllable reachability | `mu X. (target \|\| <(ctrl=controllable)> X)` | The controller can force reaching `target` |
| `p` stays reachable (AG EF) | `nu X. ((mu Y. (p \|\| <> Y)) && ([] X))` | From every reachable state, some path leads to `p` |
| GF (infinitely often) | `nu X. (mu Y. ((p && [] X) \|\| [] Y))` | Every infinite path visits `p` infinitely often. A path that ends in a state with no successor is not asked about |
| No deadlock | `nu X. ((<> true) && ([] X))` | Every reachable state has at least one successor |
| Conditional reachability | `nu X. (((! source) \|\| (mu Y. (target \|\| <> Y))) && [] X)` | From every reachable `source`, `target` is reachable |
| Labeled reachability | `mu X. (target \|\| < labels = {a} > X)` | `target` is reachable using only `a`-transitions |

The two rows about `p` are different properties. In a model with the moves `A -> A`, `A -> P` and `P -> A`, `P` stays reachable, and the path that loops at `A` for ever never visits it: the AG EF formula holds and the GF formula does not. `body = ltl G F p;` is the GF reading too, and it also asks that a path that ends does so at `p`.

### Worked example: door lock recovery

"From the Lockout state, the Locked state is always reachable (the admin can always recover)."

```
formula can_recover {
    over DoorLock;
    body = nu X. (((! Lockout) || (mu Y. (Locked || <> Y))) && [] X);
}
```

This reads: in every reachable state, either we are not in Lockout, or there exists a path to Locked. Without the `nu X. (… && [] X)` around it, the formula is asked of the initial state only, and a lock that starts outside Lockout satisfies it whatever Lockout does.

### Worked example: controller can force return home

"Despite uncontrollable sensor events, the robot arm controller can always force a return to the Home state."

```
formula ctrl_return_home {
    over RobotArm;
    body = mu X. (Home || < (ctrl = controllable) > X);
}
```

This computes the set of states from which the controller has a winning strategy to reach Home, regardless of what the environment does.

Use the diamond here, not `[ (ctrl = controllable) ]`. The box is also true where no step is taken: a state with no move satisfies `[ (ctrl = controllable) ] X` for every `X`, so `mu X. (Home || [ (ctrl = controllable) ] X)` counts a state where the arm is stuck away from Home as won.

## Nesting Fixpoints

You can nest `mu` inside `nu` (and vice versa) to express properties that combine safety and liveness. The alternation depth determines the complexity of the property.

```
// AG EF Node0: from every reachable state, some path leads to Node0
nu X. ((mu Y. (Node0 || <> Y)) && ([] X))
```

The outer `nu` ensures the property holds forever. The inner `mu` ensures Node0 is reachable from every point along the way.

## Formula Declaration in CTXDSL

Formulas are declared in the `mu_formulas` block and bound to an automaton or composition via `over`:

```
mu_formulas {
    formula no_deadlock {
        over pipeline;
        body = nu X. ((<> true) && ([] X));
    }
}
```

Evaluate from the CLI:

```bash
mununu context eval my_system.ctxdsl --formula no_deadlock --automaton pipeline
```

Synthesize a controller:

```bash
mununu context synth my_system.ctxdsl --formula no_deadlock --automaton pipeline
```

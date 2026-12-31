# Controller Synthesis

> **Alpha Software** — Mununu is under active development. APIs, syntax, and behavior may change. We welcome feedback and bug reports via [GitHub Issues](https://github.com/Mumunu-team/mununu/issues).

## What is Controller Synthesis?

Controller synthesis answers the question: **"Can we automatically build a controller that enforces a given property, no matter what the environment does?"** Instead of manually designing a state machine and then verifying it, you describe the plant (the system to be controlled), declare which actions are under your control, specify the desired property, and let Mununu compute a controller that is correct by construction.

For hardware designers, this is analogous to automatic logic synthesis from temporal specifications -- but at the protocol and control-flow level. You describe the allowable behaviors of your bus arbiter, handshake protocol, or state machine, and Mununu computes the most permissive controller that satisfies your safety or liveness requirements.

## Controllable vs. Uncontrollable Actions

Mununu follows the **Ramadge-Wonham supervisory control** framework. Every action (label) in the system is classified as either:

- **Controllable**: actions the system/controller can choose to enable or disable. These represent outputs, actuator commands, and decisions the designer controls. Examples: motor commands, grant signals, valve open/close.
- **Uncontrollable**: actions the environment triggers and the controller cannot prevent. These represent inputs, sensor events, and external stimuli. Examples: sensor readings, client requests, fault signals.

The key invariant: **the controller can only restrict controllable actions.** Uncontrollable actions always pass through -- if the environment can trigger a transition, the controller cannot block it. A valid controller must tolerate every possible uncontrollable event while ensuring the property holds.

## CTXDSL Syntax

### Declaring Controllable Actions

Inside an automaton block, the `controllable` section lists labels under the controller's authority. All other labels in the alphabet are implicitly uncontrollable. Two things about controllability **under composition** are load-bearing for a realizability verdict and are easy to miss (mununu#592): a label controllable here but *used* by another member of the composition composes as uncontrollable (the realization says so beside the verdict: a `[mununu#592] …` note in `context eval`'s `Notes` block and the API response's `notes`, since mununu#1106), so keep a controllable decision and its effect in one automaton or hand the effect to the partner through a follow-up uncontrollable label; and a label declared here but used by no transition is still in this automaton's alphabet, so a partner cannot fire it on its own. Details and the worked case in [Composition — Key Gotchas](Composition#key-gotchas).

```
automaton RobotArm {
    controllable {
        label extend;
        label retract;
        label grip;
        label release;
    }
    // object_detected, obstacle_detected, idle are uncontrollable
    ...
}
```

### Declaring a Controller

Controllers are declared in the `controllers` block. Each controller references a source automaton and a formula it must satisfy:

```
controllers {
    controller safe_robot {
        source RobotArm;
        satisfying safety_invariant;
    }
}
```

### Controller Options

Controllers support optional configuration for minimization and diagnostics:

```
controllers {
    controller impossible_valve {
        source Valve;
        satisfying impossible_spec;
        minimize = true;
        diagnostics {
            counterexample = true;
            deadlock_traces = true;
        }
    }
}
```

### Letting the controller stop the plant (`may_disable_all`)

> Source of truth: [`ControllerSynthesisOptions::may_disable_all`](../crates/mununu-core/src/context/mod.rs) — surface: CLI+API

By default the controller may withhold every controllable move of a state as long as a move of the environment remains there: it waits, and the environment moves. What it may not do is stop the plant, that is, leave a state with no move at all where the plant has one. At a state whose moves are all controllable and all bad no controller exists under that reading. Opt in to let it withhold them all and stop there:

```
controllers {
    controller interlock {
        source Plant;
        satisfying never_fires;
        may_disable_all = true;
    }
}
```

The same option is `--may-disable-all` on `mununu context synth` and `"options": { "may_disable_all": true }` on `POST /api/v1/context/synth`. A request only opts in: it cannot override a controller that declares `may_disable_all = false;`.

Under the opt-in a stop counts as staying in the state for ever: a safety objective is kept, a goal is never reached by stopping. The result lists in `diagnostics.all_controllable_disabled` the states where the controller withholds every controllable move (with or without the opt-in), and in `diagnostics.closed_loop_deadlocks` those where the closed loop stops. A controller that waits for the environment satisfies `F goal` or `G F goal` only when every move the environment has there leads on to the goal; an environment that may stay silent is written as an uncontrollable move that stays in the state. It is not available in the modes `parity-game` and `gr1`, and in `product-game` only for a safety objective. Details: [`docs/synthesis.md`](../docs/synthesis.md).

## Realizability

A specification is **realizable** when there exists a controller strategy that satisfies the property for all possible environment behaviors. A specification is **unrealizable** when no such controller exists -- the environment has a winning counterstrategy that forces the property to be violated.

Realizability depends on three factors:
1. The structure of the plant (states and transitions)
2. The controllability partition (which actions the controller owns)
3. The property formula (what must be satisfied)

### When a Controller Exists

A controller exists when the initial state(s) of the automaton fall within the **winning region** -- the set of states from which the controller has a strategy to enforce the property indefinitely. Mununu computes this winning region using mu-calculus fixpoint evaluation with game semantics.

### When a Controller Does Not Exist

Synthesis fails when the initial state lies outside the winning region. This means the environment can force a violation from the start. Mununu reports this as unrealizable and can optionally provide diagnostic information (counterexamples and deadlock traces) to help understand why.

### A plain diamond asks for a possible run

> Source of truth: [`NOTE_PLAIN_DIAMOND`](../crates/mununu-core/src/context/mod.rs) — surface: CLI+API

A hand-written objective is solved as written. A plain diamond `<> X` holds where some move leads into `X`, the environment's included, so it asks whether a run that reaches the goal is possible, not whether the controller brings every run there:

```
context plain_diamond {
    alphabet { label go; label slip; label stay; }
    automata {
        automaton P {
            controllable { label go; }
            states { state Start initial; state Goal; state Trap; }
            transitions {
                transition Start -> Goal on label go;
                transition Start -> Trap on label slip;
                transition Goal -> Goal on label stay;
                transition Trap -> Trap on label stay;
            }
        }
    }
    mu_formulas {
        formula may_reach { over P; body = mu X. (Goal || <> X); }
        formula must_reach { over P; body = mu X. (Goal || ([(ctrl = controllable)] X && <> true)); }
    }
}
```

`mununu context synth --automaton P --formula may_reach plain_diamond.ctxdsl` answers `Realizable: yes` with the note `The objective has a plain diamond ...`: the run `go` reaches `Goal`, although the environment's `slip` can take the plant to `Trap` first. `--formula must_reach` answers `Realizable: no`: no controller keeps the environment from `slip`. The same note is the typed entry `plain-diamond` of `notes` in the JSON (`--json`, the API's response). See [`docs/synthesis.md`](../docs/synthesis.md), "What a formula means under synthesis".

## Example: Robot Arm (Tutorial 06)

The robot arm has controllable actuators and uncontrollable sensors:

```
context robot_arm {
    alphabet {
        label extend; label retract; label grip; label release;
        label object_detected; label obstacle_detected; label idle;
    }

    automata {
        automaton RobotArm {
            controllable {
                label extend; label retract;
                label grip;   label release;
            }

            states {
                state Home initial;
                state Extended; state Gripping;
                state Retracting; state Blocked;
            }

            transitions {
                transition Home -> Extended on label extend;
                transition Extended -> Gripping on label grip;
                transition Gripping -> Retracting on label retract;
                transition Retracting -> Home on label release;
                transition Extended -> Gripping on label object_detected;
                transition Extended -> Blocked on label obstacle_detected;
                transition Blocked -> Home on label retract;
                transition Home -> Home on label idle;
                transition Extended -> Extended on label idle;
            }
        }
    }

    mu_formulas {
        formula safety_invariant {
            over RobotArm;
            body = nu X. ([] X);
        }

        formula ctrl_return_home {
            over RobotArm;
            body = mu X. (Home || [ (ctrl = controllable) ] X);
        }
    }

    controllers {
        controller safe_robot {
            source RobotArm;
            satisfying safety_invariant;
        }
    }
}
```

The `safety_invariant` formula (`nu X. ([] X)`) is realizable -- the controller can keep the system in valid states. Its plain box `[] X` ranges over every move of the plant, so a formula written with it asks whether the plant as it stands satisfies it and withholds nothing; to ask what a controller can keep by withholding controllable labels, write the step as `[ (ctrl = controllable) ] X`, or give the property as an `ltl` body (`ltl G safe`), which synthesis reads as a game for `G`, `F`, `U`, `W` and `X` over state conditions, for recurrence `G F b` and for response `G (a -> F b)`; for any other `ltl` shape synthesis answers "not decided" and says which shapes it reads (see [`docs/synthesis.md`](../docs/synthesis.md), "What a formula means under synthesis"). The `ctrl_return_home` formula uses game semantics: `[ (ctrl = controllable) ] X` means all uncontrollable transitions must stay in the winning region AND at least one controllable transition must progress toward `Home`.

**Synthesis output** (via CLI):

```bash
mununu context synth examples/wiki/robot_arm.ctxdsl \
    --formula safety_invariant --automaton RobotArm
```

The controller restricts reachable states to the winning region while allowing all safe controllable actions.

## Unrealizable Example: Impossible Valve (Tutorial 09)

When a specification is physically impossible, synthesis reports unrealizability:

```
context unrealizable_valve {
    automata {
        automaton Valve {
            controllable { label open_valve; label close_valve; }
            states { state Closed initial; state Open; }
            transitions {
                transition Closed -> Open on label open_valve;
                transition Open -> Closed on label close_valve;
                transition Closed -> Closed on label pressure_drop;
                transition Open -> Open on label pressure_rise;
            }
        }
    }

    mu_formulas {
        formula impossible_spec {
            over Valve;
            body = Open && Closed;
        }
    }

    controllers {
        controller impossible_valve {
            source Valve;
            satisfying impossible_spec;
            diagnostics {
                counterexample = true;
                deadlock_traces = true;
            }
        }
    }
}
```

No state can satisfy `Open && Closed` simultaneously -- the formula evaluates to the empty set. The winning region is empty, so the controller is unrealizable from any initial state. With `diagnostics` enabled, Mununu reports counterexample traces showing that the environment wins from every state.

## GR(1) Fix: Fairness Assumptions

When a simple liveness property is unrealizable because the environment can stall, adding **fairness assumptions** in GR(1) form can make it realizable. The GR(1) pattern is:

```
GF(assumption) -> GF(guarantee)
```

In mu-calculus, this becomes:

```
(! (nu X. (mu Y. (assumption || <> Y)) && ([] X)))
    || (nu Z. (mu W. (guarantee || <> W)) && ([] Z))
```

**Example: AMBA Bus Arbiter** -- If client 0 requests infinitely often (fairness assumption), it must be granted infinitely often (liveness guarantee):

```
formula grant0_reachable {
    over bus_system;
    body = (! (nu X. (mu Y. (Requesting0 || <> Y)) && ([] X)))
        || (nu Z. (mu W. (Grant0 || <> W)) && ([] Z));
}
```

This says: if the environment is fair (GF Requesting0), then the system must be fair in response (GF Grant0). Without the fairness assumption, the environment could starve a client by never requesting, making the guarantee vacuously impossible to verify.

## Controller Minimization

When `minimize = true` is set (either in CTXDSL or via `--minimize` on the CLI), Mununu applies bisimulation reduction to the synthesized controller. This produces the smallest controller with equivalent behavior, which is useful for:

- Reducing implementation complexity in hardware
- Generating more readable controller automata
- Comparing controllers structurally

```
controllers {
    controller minimal_arbiter {
        source Arbiter;
        satisfying safety_invariant;
        minimize = true;
    }
}
```

## Diagnostics

When synthesis fails (unrealizable), the API response automatically includes a **counterstrategy graph** showing the environment's winning strategy as Cytoscape-compatible elements. The graph only includes states reachable from initial states via the transitions kept by strategy extraction, filtering out orphaned states.

Additional diagnostics can be enabled:

| Option | CLI Flag | Purpose |
|--------|----------|---------|
| `counterexample = true` | `--counterexample` | Generate counterexample and lasso traces showing how the environment forces violation |
| `deadlock_traces = true` | `--deadlock-traces` | Capture traces that lead to deadlock states (no outgoing transitions in the controller) |

```bash
mununu context synth spec.ctxdsl \
    --formula impossible_spec --automaton Valve \
    --counterexample --deadlock-traces
```

## TLSF/AIGER Turn-Based Encoding

When synthesizing from TLSF or AIGER specifications, the adapter produces a **turn-based compound-label encoding** that correctly models Mealy game semantics:

- **Compound labels**: `env_{bits}` (uncontrollable) and `ctrl_{bits}` (controllable) replace per-signal `set_`/`clr_` labels. Each label atomically commits all signals for one player.
- **Turn bit**: States include a turn bit. At `turn=0` (env's turn), only uncontrollable `env_*` transitions exist. At `turn=1` (ctrl's turn), only controllable `ctrl_*` transitions exist.
- **Skolem alternation**: `[(ctrl=Controllable)]` at `turn=0` states is universal (∀ env transitions). At `turn=1` states it is existential (∃ ctrl transition). This correctly implements Mealy games: for every environment move, the controller can find a response.
- **Formulas**: Emitted as mu-calculus (not LTL) with `(turn || φ)` guards that skip propositional evaluation at intermediate (`turn=1`) states. This prevents false unrealizable verdicts from formulas being checked before the controller has responded.

This encoding doubles the state space (2^(N+1) vs 2^N) but produces semantically correct synthesis verdicts for all SYNTCOMP Lily benchmarks.

## Known Limitations

### Strategy vs Projection

For a safety objective the default controller is the **projection** of the winning region — it retains all transitions between winning states, which is a valid strategy there (any move within the region preserves the invariant). For an objective with a least fixpoint (reachability, liveness, GR(1)) the projection may include transitions that never make progress, so the default is a strategy instead (mununu#1433), and every controller is checked against its objective: see [Controller Modes](Controller-Modes.md).

`--controller-mode functional` (or the legacy `--extract-strategy`) asks by name for the **positional strategy** that keeps only ONE controllable transition per state:

```bash
mununu context synth example.ctxdsl --formula F --automaton A --extract-strategy
```

### GR(1) Obligation Tracking

Mununu evaluates GR(1) formulas as nested mu-calculus fixpoints, which correctly computes the winning region. However, it does **not** implement the Piterman-Pnueli-Sa'ar rank-based algorithm that tracks which obligation is being pursued. This means:

- The winning region is correct
- But the synthesized controller does not cycle through obligations (g₁ → g₂ → ... → gₘ → repeat)
- For `[]<> g₁ && []<> g₂`, the controller knows WHICH states are winning but not HOW to schedule visits

This is planned for a future release via instrumented fixpoint evaluation (Bruse, Friedmann & Lange, 2016).

### Lasso Traces

Counterexample traces for liveness properties include **lasso format** with transition labels:

```
lasso trace #0: Red -[timer_tick]-> PedWaiting -[ped_wait]-> (PedWaiting)^ω
```

The prefix shows the path to the cycle entry, each arrow is annotated with the transition label taken, and the cycle repeats infinitely. The last label in the cycle is the transition from the last cycle state back to the first (the closing edge of the omega loop).

Use `--counterexample` with synthesis to see lasso traces. In the JSON (the API and `--dump-json`), each lasso is a `Trace` with `kind: "lasso"`: `steps[i].state_name` and `steps[i].labels` (the transition out of that step), and `loop_start` marking where the cycle begins (0.5).

## See Also

- [LTL Properties](LTL-Properties.md) -- writing temporal specifications
- [Counterstrategy](Counterstrategy.md) -- understanding formula inversion and environment winning strategies
- [Hardware Verification Patterns](Hardware-Verification-Patterns.md) -- synthesis examples for common hardware protocols
- [CLI Reference](CLI-Reference.md) -- full `synth` command documentation

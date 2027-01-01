# CTXDSL Language Reference

> **Alpha Software** — Mununu is under active development. APIs, syntax, and behavior may change. We welcome feedback and bug reports via [GitHub Issues](https://github.com/Mumunu-team/mununu/issues).

CTXDSL is Mununu's domain-specific language for defining automata, compositions, properties, and controllers in a single file. This page is the complete syntax reference.

## File Structure

Every `.ctxdsl` file has one top-level `context` block:

```
context my_system {
    alphabet { ... }
    constants { ... }
    ranges { ... }
    enums { ... }
    automata { ... }
    composition { ... }
    mu_formulas { ... }
    controllers { ... }
}
```

All sections are optional. Order does not matter.

## Alphabet

The `alphabet` block declares the signal/event labels used across automata. Labels declared here are available to all automata in the context.

```
alphabet {
    label req_assert;
    label req_deassert;
    label ack_assert;
    label ack_deassert;
}
```

You can also give a label a display name (used in graph visualization):

```
alphabet {
    label sclk = "SCLK";
}
```

Labels that appear only inside an automaton's `transitions` or `controllable` block are implicitly added to the alphabet -- you do not need to list them in `alphabet` unless you want to set a display name or make dependencies explicit. A label listed in `controllable { }` but used by no transition is still in the automaton's alphabet, including for composition: a partner that carries it is blocked, since this automaton never offers it (mununu#592).

## Constants and Ranges

Constants and ranges are declared at the context level, before or after automata.

```
const MAX_RETRY = 3;
range counter = 0 ..= MAX_RETRY;
```

Constants are `i64` values. Ranges define inclusive integer intervals and can reference constants in their bounds.

## Enums

Enum types define named finite value sets. Variants are mapped to integers (0, 1, 2, ...) at realization time.

```
enums {
    enum Status { idle, active, error };
    enum MsgType { req, ack, nack };
}
```

Enum types can be used as variable types in automata. Guards and effects reference variants by name:

```
variables {
    var mode: Status = idle;
}

transitions {
    transition S0 -> S1 on label activate
        guard mode == idle
        effects { mode = active; };
}
```

Under the hood, enum variables are desugared to `i64` and unrolled like any other integer variable.

## Automaton

An automaton is a labeled transition system with states, transitions, and optional controllability and variable declarations.

```
automata {
    automaton SpiMaster {
        alphabet { ... }
        controllable { ... }
        variables { ... }
        states { ... }
        transitions { ... }
    }
}
```

### States

One state must be marked `initial`. State names are identifiers that double as atomic propositions in mu-calculus formulas.

```
states {
    state Idle initial;
    state Selected;
    state Shifting;
    state Complete;
}
```

#### Per-state valuations (display metadata)

A state may carry a `valuations { … }` block with structured `key = value;` pairs. Values are integer literals or identifiers. The trace renderer and the graph view print them under the state name as `{key1=val1, key2=val2}`. When every value of the automaton is an integer, a formula atom `key == n` is true at the states that carry that value, and a bare atom `key` over a key that is `0` or `1` at every state reads as `key == 1` (mununu#1400); a key with any other value is compared, never read bare.

Use this to hand-author examples that display the same per-state valuations adapter-driven flows (BTOR2, SV-yosys, extraction) inject through the side-channel:

```
states {
    state Green initial {
        valuations {
            is_red = 0;
            is_green = 1;
            is_yellow = 0;
            phase = green;
        }
    };
    state Yellow {
        valuations {
            is_red = 0;
            is_green = 0;
            is_yellow = 1;
            phase = yellow;
        }
    };
}
```

The block lives inside the optional outer state block; it can coexist with a `vars { … }` block in any order. Reserved-keyword names (e.g. `state`, `on`, `group`) are accepted as keys so the round-trip with adapter-emitted CTXDSL is safe. The five words a formula reads as a constant or an operator, `true`, `false`, `mu`, `nu` and `not`, are refused in any letter case, here and as the name of a state, label, variable, constant, enum variant or predicate: a formula could not spell the name. See [`examples/hw/traffic_light_valuations.ctxdsl`](https://github.com/Mumunu-team/mununu/blob/main/examples/hw/traffic_light_valuations.ctxdsl) for the canonical worked example.

#### Per-state 3-valued (Kleene) predicates

> Source of truth: [`Clts::with_3valued_predicate`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/clts/mod.rs) + [`parse_three_valued_pair`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/context_dsl/parser.rs) — surface: CLI+API+UI (the realized CLTS evaluates under any surface).

A state may carry a `predicates_3v { … }` block with `predicate = tristate;` pairs, where the tristate is `true`, `false`, or `unknown`. Unlike the 2-valued `predicates` block (which asserts a predicate *holds* at a state), these carry a full Kleene verdict and realize into the CLTS's `state_3valued_predicates` map (`KleeneT` / `KleeneF` / `KleeneBot`) — the round-trippable surface for a predicate-cube KMTS produced by the BTOR2 predicate-abstraction lift.

```
states {
    state cube_0 initial {
        predicates_3v {
            boot_fsm_is_idle = true;
            boot_fsm_is_done = false;
            counter_overflow = unknown;
        }
    };
}
```

The block lives inside the optional outer state block and coexists with `vars { … }` / `valuations { … }` in any order. `unknown` ⇒ `KleeneBot` (the abstraction is too coarse to decide the predicate at that cube — the CEGAR loop refines it).

### Alphabet (the labels an automaton carries)

> Source of truth: [`declare_carried_labels`](../crates/mununu-core/src/context_dsl/realize.rs), [`CltsBuilder::declare_unclassified`](../crates/mununu-core/src/clts/mod.rs) — surface: CLI+API

An automaton's own `alphabet` block lists labels the automaton **carries**: it takes part in every step on them, and it does not say who decides them.

```
automaton Watch {
    alphabet { label go; label tick; }
    states { state W0 initial; state W1; }
    transitions {
        transition W0 -> W1 on label go;
        transition W1 -> W0 on label tick;
    }
}
```

- A carried label is in the automaton's alphabet whether or not a transition uses it. In a composition a partner's step on it needs this automaton's, so a carried label this automaton offers in no state is **stopped**, and one it offers in some states is stopped in the others.
- The automaton does not classify a carried label. In a composition its class (controllable, internal, the environment's) is the one the other members give it: a label the plant lists in `controllable { }` stays controllable when a partner only carries it, and no `[mununu#592]` note is written for it. Without the block, a partner that merely takes the label on a transition reads it as the environment's and the composed step is uncontrollable (see [Composition](Composition)).
- On its own (an `eval` or `synth` over the automaton alone) a carried label is the environment's. A label that every member of a composition only carries is the environment's there too.
- A label listed in the block and also in `controllable { }` or `internal { }` of the same automaton is classified by that block; the `alphabet` entry adds nothing.
- The block takes the same entries as `controllable { }` (`label x;`, `label x[i];` in a parameterised automaton). With no block nothing changes: the alphabet is the labels of the transitions and of the `controllable` / `internal` blocks.

This is the form a controller written by `mununu context synth --emit-dsl` has: it lists the plant's labels it takes part in, those it never enables included, and classifies none, so the automaton can be pasted beside its plant and composed with it as written.

### Controllable

The `controllable` block lists labels that the controller is allowed to enable or disable. Labels not listed here are treated as **uncontrollable** (environment actions that the controller cannot prevent).

```
controllable {
    label ack_assert;
    label ack_deassert;
    label latency_tick;
}
```

This distinction is central to controller synthesis. See the [Mu-Calculus Reference](Mu-Calculus-Reference) for controllability-aware modalities.

### Parameters (Process Templates)

An automaton can be parameterized over a range. The tool expands it into multiple concrete instances at realization time.

```
ranges {
    range Clients = 0 ..= 1;
}

automata {
    automaton Client {
        parameters {
            param i in Clients;
        }
        controllable { label req[i]; }
        states { state Idle initial; state Waiting; }
        transitions {
            transition Idle -> Waiting on label req[i];
            transition Waiting -> Idle on label grant[i];
        }
    }
}
```

This expands into `Client_0` and `Client_1`, each with their own labels (`req_0`/`grant_0` and `req_1`/`grant_1`). Composition members reference instances with index syntax: `members [Client[0], Client[1], Arbiter];`.

Currently only a single parameter per automaton is supported.

### State Groups & Wildcards

State groups name a set of states for use in bulk transition declarations. Wildcards match all declared states.

```
state_groups {
    group error_states = { ErrorMinor, ErrorMajor };
}

transitions {
    // Reset from any error state
    transition group error_states -> Init on label reset;

    // Emergency from any state at all
    transition wildcard "*" -> Shutdown on label emergency;
}
```

Groups and wildcards are expanded into individual transitions at realization time. `wildcard "*"` matches all states; `wildcard "Err*"` matches states whose names start with `Err`.

### Variables

Automata can declare typed state variables. Supported types are `i64`, `bool`, and enum types (see [Enums](#enums)). Each declaration starts with the `var` keyword.

```
variables {
    var count : i64 = 0;
    var ready : bool = false;
}
```

Variables are used in guard expressions and updated via effects on transitions.

Three behaviours are load-bearing and easy to get wrong:

- **`effects` are simultaneous and read the pre-state** -- non-blocking-assignment semantics. `effects { a = b; b = a; }` swaps; effects in one transition never see each other's writes.
- **A `guard` is a boolean expression over comparisons** — `&&`, `||`, `!` and parentheses (`guard a >= 2 && b == 0`). A guard the variables cannot decide (a name that is no declared `i64` variable) is a realization error naming the transition, not a transition that silently never fires (changed 2026-10; see [`docs/ctxdsl-modelling-guide.md` §1](https://github.com/Mumunu-team/mununu/blob/main/docs/ctxdsl-modelling-guide.md)).
- **Only `i64` variables bind in formula atoms.** An atom naming a `bool` variable -- or a misspelled name -- evaluates to *true* at every state, with no warning, which makes the property vacuous.

Bound every variable with a guard on the transition that increments it; an unbounded variable enumerates until it hits the state cap.

See [`docs/ctxdsl-modelling-guide.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/ctxdsl-modelling-guide.md) for the full list, each entry verified against the shipped binary, plus the checklist for trusting a hand-authored model.

### Transitions

Transitions connect states and carry one or more labels.

**Single label:**

```
transition Idle -> WaitAck on label req_assert;
```

**Synchronisation vector** -- ONE compound action. The transition fires when all listed labels
occur **together**; it does not fire on any one of them alone. Two spellings, identical meaning:

```
transition Idle -> Active on {label req_assert, label ack_assert};   // preferred
transition Idle -> Active on label req_assert, label ack_assert;     // legacy, same thing
```

Prefer the braced form. A comma reads like "or" to most people, and that misreading is not
harmless: under composition a compound action pairs only with a partner transition whose
shared-alphabet projection is **set-identical**, so a compound nobody can match makes the
automaton freeze. A real 7-automaton model collapsed to one reachable state that way, with a
safety property holding vacuously (mununu#570). Realizing a composition in which one
fires on no reachable step is an error naming the vector and the automaton that wrote it, whatever
the automata are called or the order they are listed in (mununu#1351); a composition that means to
disable the action declares it:

```
synchronous Sys { members [Owner, Partner]; allow_dead_vectors; }
```

**Alternation** -- N independent alternatives, any ONE of which fires the same step. This is what
you want for an "I ignore the other automata's labels" self-loop:

```
transition Live -> Live on label ld_write | label ld_done | label cpu_write;
```

It is exactly equivalent to writing the transitions out separately, and that is how it is
desugared — same source, target, guard, effects and modality on each:

```
transition Live -> Live on label ld_write;
transition Live -> Live on label ld_done;
transition Live -> Live on label cpu_write;
```

**Do not mix `,` and `|` in one list.** `on label a, label b | label c` has no single meaning and
is refused with an error saying so, rather than being resolved silently one way.

**Epsilon** -- an internal (silent) transition with no observable label:

```
transition Buffered -> Ready on epsilon;
```

**Guard** -- a Boolean condition on variables that must hold for the transition to be enabled:

```
transition Active -> Done on label tick
    guard count >= 3;
```

**Effects** -- variable updates that execute when the transition fires:

```
transition Active -> Active on label tick
    effects { count = count + 1; };
```

Guards and effects can be combined:

```
transition Active -> Done on label tick
    guard count >= 3
    effects { count = 0; };
```

## Composition

Compositions combine automata into larger systems with one of three semantics — `synchronous` (lock-step), `asynchronous` (interleaving) and `superset` (interleaving plus joint steps). See the dedicated [Composition](Composition) page for full details.

```
composition {
    synchronous pipeline {
        members [Producer, Consumer];
    }

    asynchronous sensor_network {
        members [SensorA, SensorB, Monitor];
    }

    superset mixed {
        members [SensorA, Monitor];
    }
}
```

After `members`, a composition may carry options, one statement each: `allow_dead_vectors;` keeps a compound action that never fires in the composition as a warning instead of an error, and `fairness weak;` (asynchronous only) reads `ltl` bodies over the composition's fair paths.

When using parameterized automata, member references can include an index to select a specific instance:

```
composition {
    asynchronous system {
        members [Client[0], Client[1], Arbiter];
    }
}
```

This resolves `Client[0]` to `Client_0`, `Client[1]` to `Client_1`, etc.

For processes that share a database row — a web server and a background worker that read and write the same record — see [`docs/ctxdsl-postgresql-synchronization.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/ctxdsl-postgresql-synchronization.md): when a model needs a synchronization mechanism, how to model it with composed automata, and the PostgreSQL construct each modelled mechanism maps to, with worked examples in [`examples/db_synchronization/`](https://github.com/Mumunu-team/mununu/blob/main/examples/db_synchronization/README.md).

## Mu-Calculus Formulas

Formulas are named mu-calculus expressions evaluated over a specific automaton or composition.

```
mu_formulas {
    formula safety_invariant {
        over SpiMaster;
        body = nu X. ([] X);
    }

    formula transfer_completes {
        over SpiMaster;
        body = mu X. (Complete || <> X);
    }
}
```

See the [Mu-Calculus Reference](Mu-Calculus-Reference) for the full expression language.

### A formula from the template catalog

> Source of truth: [`parse_template_clause`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/context_dsl/parser.rs) + [`collect_formulas`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API+UI (every path that realizes a CTXDSL document)

A formula may name a property template in place of a `body`. The clause is expanded when the file
is realized, through the same catalog `context eval --template` and the API's `template_ref` use —
the built-in templates, the deployment's packs (`mununu.toml`) and, on the CLI with
`--templates-file`, the project's — so it means exactly what the flags mean, persisted beside the
model (as `@mununu_template` is beside the RTL):

```
mu_formulas {
    formula trip_exists {
        over protection;
        template reachable { TARGET = Lof; }
    }
    formula rearm_needs_rods_in {
        over protection;
        template mutual_exclusion { A = Armed; B = Scram; }
    }
}
```

`body` and `template` exclude each other. An argument is `KEY = value;` where the value is an
identifier, a string literal or an integer, validated as on the command line: a `Predicate` / `State`
parameter takes a bare identifier, never an expression (`TARGET = "n == 2"` is refused). An unknown
template id, a missing argument or a bad value refuses realization naming the formula; nothing is
dropped silently. A key bound twice in one clause is a parse error naming the key and both lines (as a
repeated `--template-arg` key is on the CLI); the later value never silently replaces the earlier. The CLI prints every expansion before the verdict —
`Template 'reachable' → formula 'trip_exists': mu X. (Lof || <> X)` — read it before trusting a
template's name (`response` is AG(T → **EF** R), the possibility reading). `template` is not a
keyword: a label, a state or an automaton may still be called `template`.

## Controllers

A controller block synthesizes a maximally permissive controller that restricts only controllable labels to enforce a given formula.

```
controllers {
    controller safe_handshake {
        source Handshake;
        satisfying safety_invariant;
    }
}
```

- `source` -- the automaton (or composition) to synthesize over.
- `satisfying` -- the mu-calculus formula the controller must enforce.
- `minimize = true;` -- optional: minimise the synthesized controller.
- `may_disable_all = true;` -- optional: the controller may stop the plant (withhold every move of a state that has no move of the environment).

### `may_disable_all`

> Source of truth: [`parse_controller_entry`](../crates/mununu-core/src/context_dsl/parser.rs), [`ControllerSynthesisOptions::may_disable_all`](../crates/mununu-core/src/context/mod.rs) — surface: CLI+API

By default a controller may withhold every controllable move of a state where a move of the environment remains, and may not leave a state with no move at all where the plant has one. So a state whose moves are all controllable and all bad cannot be kept. `may_disable_all = true;` lets the controller withhold them all there; the plant then stops, and a stop counts as staying in the state for ever (so a safety objective is kept, and a goal is never "reached" by stopping).

```
context mixed {
    alphabet { label tick; label bad; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad;
                transition Bad -> Bad on label tick;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = ltl G (!Bad); }
    }
    controllers {
        controller keep_ok {
            source M;
            satisfying safe;
            may_disable_all = true;
        }
    }
}
```

`mununu context synth --automaton M --formula safe mixed.ctxdsl` answers `Realizable: yes` and notes `The closed loop can stop (no move at all) in: Ok.`; without the clause it answers `Realizable: no`. With one more line, `transition Ok -> Ok on label tick;` (a move of the environment at `Ok`), the answer is `Realizable: yes` with or without the clause: the controller withholds `bad` and the environment's `tick` remains.

- The value is `true` or `false`; with no clause the default applies. `may_disable_all = false;` says the default explicitly, and a request (`--may-disable-all`, the API's `options.may_disable_all`) may then not override it.
- The clause applies to a synthesis over the same `source` and `satisfying` formula, on the CLI and the API.
- `may_disable_all` is not a reserved word: a state or a label may still be called so.
- Modes, limits and the result fields: [`docs/synthesis.md`](../docs/synthesis.md), "May the controller stop the plant?".

The synthesized controller preserves all uncontrollable transitions. If the property is unrealizable (no controller can enforce it), Mununu reports the result and can generate counterstrategy diagnostics via the CLI (`--counterexample`).

## Comments

Line comments start with `//`:

```
// This is a comment
transition Idle -> Active on label start; // inline comment
```

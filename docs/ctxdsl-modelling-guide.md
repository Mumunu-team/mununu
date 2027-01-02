# Hand-authoring CTXDSL models: what binds, what silently doesn't

CTXDSL's grammar is larger than the fragment its back end evaluates, and the
gap is silent in both directions — an unsupported guard disables a transition
with no error, an unbound atom evaluates to *true* with no warning. Neither
shows up as a failure; both show up as a **wrong verdict**. This page is the
list, every entry verified against the shipped binary.

Read it before hand-authoring a model with `variables`, `guards` or `effects`.
For the language surface itself see
[CTXDSL Language Reference](../wiki/CTXDSL-Language-Reference.md); for the
worked example that motivated this page see
[`examples/verify/v10_mem_fabric_client_mux`](../examples/verify/v10_mem_fabric_client_mux/README.md).

## The one rule that decides your model's shape

> **Transition `guard`s accept exactly ONE comparison. Mu-calculus `formula`s
> accept the full Boolean language.**

Everything below follows from that asymmetry. If your enabling conditions are
conjunctive, either lift the conjunction into the property, push it into the
control state, or generate the model — do **not** write `&&` in a guard.

---

## 1. Guards take `&&`, `||`, `!` and parentheses; an undecidable guard is an error

> Source of truth: [`parse_guard_tree`](../crates/mununu-core/src/guard/mod.rs) and
> [`UnrollingError::UndecidableGuard`](../crates/mununu-core/src/abstraction/unrolling.rs) —
> surface: CLI+API+UI (every path that realizes a CTXDSL automaton).

A guard is a boolean expression over comparisons: `||` binds loosest, then `&&`, then `!`, and
parentheses group. Each comparison is `<expr> op <expr>` over the automaton's `i64` variables and
constants (`==`, `!=`, `<`, `<=`, `>`, `>=`).

```
transition Closed -> Open on label open guard a >= 2 && b == 0;
transition Closed -> Trip on label shut guard a > 5 || !(b == 0);
```

Until 2026-10 the guard was split at its first comparison operator, so `a == b && a == 2` became
the comparison `a == "b && a == 2"`, no state satisfied it, and the transition silently never
fired — an under-approximation that turns a reachable bug into "unreachable". The guard now keeps
its structure, and the unroller refines a variable's abstract value against the whole expression.

**An undecidable guard is refused.** When the unroller cannot decide a guard at a state — it reads
a name that is no declared variable (`guard cuont >= 1` for `count`), or a shape the refinement
cannot split — realization fails naming the transition and the guard, instead of dropping the
transition. Without `variables` at all, a guard over an undeclared name is refused as before
(`DynamicGuardsRequireUnrolling`).

## 2. `effects` are simultaneous and read the pre-state

> Source of truth: [`apply_effects`](../crates/mununu-core/src/abstraction/unrolling.rs#L1329)
> — every effect's right-hand side is evaluated by an `ExpressionEvaluator`
> built on `state` (the pre-state) while writes land in `new_state`. Surface:
> CLI+API+UI.

This is **non-blocking-assignment semantics**, which is what you want when a
transition models a clock edge:

```
variables { var a : i64 = 1; var b : i64 = 0; }
transition S -> D on label go effects { a = b; b = a; };
```

reaches `a = 0, b = 1` — a swap, not `a = 0, b = 0`. Effects in one
transition never see each other's writes, regardless of the order you write
them.

For hardware models this is load-bearing: a transition that carries both an
`accept` (which advances a pointer) and a `grant` (which captures that
pointer) captures the **pre-advance** value, exactly as the RTL would.

## 3. Only `i64` variables bind in formula atoms — `bool` silently evaluates *true*

> Source of truth: [the numeric-valuation gate](../crates/mununu-core/src/context_dsl/realize.rs#L414)
> and [the `IntConstant`-only emit](../crates/mununu-core/src/context_dsl/realize.rs#L3383);
> a name no state carries a value for is refused by [`EvaluationError::UndeclaredVariable`](../crates/mununu-core/src/mu_calculus/evaluator.rs) (mununu#1106 item 7).
> Surface: CLI+API+UI.

An unrolled state publishes a per-state valuation for each of its
`IntConstant` variables, and `var == value` atoms bind against those.
`bool`-typed variables emit **no** valuation, so an atom naming one reads a
variable no state carries a value for. Since mununu#1106 such an atom is
**refused** (the error names the atom, the unknown name, the variables that do
carry per-state values, and the remedy); it used to resolve to `Maybe`, be
included, and hold at **every** state. So is a misspelled name.

| atom | binds? | value when it doesn't |
|---|---|---|
| `n == 2` where `var n : i64` | yes | — |
| `p == r` between two `i64` vars | yes | — |
| `flag == true` where `var flag : bool` | **no** | **refused** — the error names `flag` and the numeric variables; write a `predicate` over the bool |
| `nosuchvar == 1` (typo) | **no** | **refused** — the error names `nosuchvar` and the declared variables |

Before mununu#1106 both `flag == true` and `flag == false` returned *every*
state, so a safety property written over a `bool` was vacuous and a
reachability property spuriously held; now neither evaluates.

Two more cases are refused since mununu#1398, where they were read as false at
every state (so their negation held everywhere):

- A bare unknown name with no comparison (`nosuchpred`) in a formula of a
  document is refused when the document is loaded, with the predicates the
  automaton has. Before, a model whose states carry values let any name
  through.
- A comparison (`a == 1`) on a model none of whose states carries a value is
  refused like the misspelt variable above; the error lists no variable,
  because there is none.

**A bare name over a 0/1 variable** (mununu#1400,
[`boolean_variable_bits`](../crates/mununu-core/src/context_dsl/state_matching.rs)). A bare
atom that is no predicate and no state's name, and that names a variable whose
value is `0` or `1` at **every** state of the model, reads as `name == 1`:
with `var busy : i64 = 0;` that only ever holds 0 or 1, `mu X. (busy || <> X)`
is `mu X. ((busy == 1) || <> X)`. A variable that takes any other value is
not read as true or false; the atom is refused and the error shows the
comparison to write (`n == 2`). The reading depends on the values the model
has, so a counter you later let reach 2 stops binding bare: write the
comparison when the variable is not a flag.

**Rules.**

- **Use `i64` for every variable that appears in a property.** Write `var
  busy : i64 = 0;` and compare `busy == 1`, not `bool`.
- **Ship a positive and a negative control with every model.** The failure
  mode is silent-*true*, so a `false` verdict alone does not prove the atom
  channel is live:

  ```
  formula ctl_pos { over A; body = mu X . ((n == 2) || (<> X)); }  // must be TRUE
  formula ctl_neg { over A; body = mu X . ((n == 9) || (<> X)); }  // must be FALSE
  ```

  If the negative control comes back true, an atom in your model is unbound.

- `bool` variables are still fine in `guards` and `effects` — the restriction
  is on formula atoms only.

## 4. Every unrolled copy of an initial location is marked initial

> Source of truth: [`build_clts_from_unrolled`](../crates/mununu-core/src/context_dsl/realize.rs#L3344)
> — `if initial_location_names.contains(&state.location)`. Surface: CLI+API+UI.

`state S initial;` plus `var ptr : i64` unrolls to `S_ptr_0`, `S_ptr_1`,
`S_ptr_2` … and **all** of them are flagged initial. `context eval` then
reports things like

```
Initial states satisfying: 1/3
```

which does not tell you whether the *reset* state is one of the satisfying
ones. (The extra initial states are all reachable from the real one, so for
`EF` and `AG` the aggregate answer is still determined — but you cannot read
it off the count.)

**Idiom: give the model a dedicated reset location** with no incoming edges,
so exactly one unrolled state is initial and the report becomes unambiguous:

```
states { state Reset initial; state S; }
transitions {
    transition Reset -> S on label boot;
    ...
}
```

```
Initial states satisfying: 1/1     ← TRUE from reset
Initial states satisfying: 0/1     ← FALSE from reset
```

## 5. `summarize` shows the declared automaton; `eval` runs the unrolled one

> Source of truth: [`context_summarize`](../crates/mununu-cli/src/main.rs#L8634)
> vs [`context_eval`](../crates/mununu-cli/src/main.rs#L8719) — surface: CLI.

`context summarize` reports `state_count` from the **declared** `states`
block. `context eval` evaluates over the **unrolled** product of states and
variable valuations. The two numbers legitimately differ — a 2-state
automaton with a 0..2 counter summarizes as 2 and evaluates over 4. This is
not a collapse and not a bug; it is two different views. Use `eval`'s state
list, or `--print-structure`, when you need the model the checker actually
saw.

## 6. What formulas support that guards do not

> Source of truth: [Mu-Calculus Reference](../wiki/Mu-Calculus-Reference.md);
> atom binding as in §3. Surface: CLI+API+UI.

Inside a `mu_formulas { formula f { over A; body = … ; } }` body you have:

- `&&`, `||`, `!`
- comparisons against constants (`reg == 2`) **and between variables**
  (`reg == ptr`, `reg < ptr`)
- state names as atomic propositions, and `predicates` declared on the
  automaton
- labelled modalities — `< labels = {accept} > true` holds exactly at states
  with an outgoing `accept` edge; the full guard shape is
  `[(labels = {a}, req_next = {p}, ctrl = controllable)] φ`. The names after
  `req_cur` / `forb_cur` / `req_next` / `forb_next` are the names an atom can
  use, read the same way: `[(req_next = {p})] φ` is `[] (!p || φ)`. A name that
  is no predicate of the automaton is refused. With `ctrl`, `labels` and the
  `next` fields limit the controller's choice; every environment move still has
  to reach `φ`
- `mu` / `nu` fixpoints

So a conjunctive condition you cannot express as a guard is usually
expressible as a property. Prefer that.

## 7. A predicate naming an unreachable state is a hard error, not `false`

> Source of truth: [`bitset_for_state`](../crates/mununu-core/src/context_dsl/realize.rs#L2597)
> and [`StateNameMatcher::matches_pattern`](../crates/mununu-core/src/context_dsl/state_matching.rs#L23).
> Surface: CLI+API+UI.

`predicates { predicate bad = state Bad; }` resolves by exact name, then by
prefix (so `Bad` matches the unrolled `Bad_ptr_2`). If **no** state matches —
which is what happens when unrolling proves the location unreachable —
realization fails:

```
failed to realise context 'T': unknown state 'Bad' referenced by predicate in automaton 'A'
```

The message says "unknown", but the usual cause is "unreachable". This
matters most for **contrast pairs**: the *sound* variant of a design is
precisely the one where the bug state is unreachable, so the sound model
refuses to load while the broken one answers — the opposite of what you want.

**Two ways to get a `false` instead of an error:**

- **Declare the outcome states unconditionally** (with a self-loop) in every
  variant, so all variants are asked the identical question. This is what
  [`v10_mem_fabric_client_mux`](../examples/verify/v10_mem_fabric_client_mux/README.md)
  does.
- **Use an `i64` flag** rather than a state: `EF (dupf == 1)` over a value
  that is never reached returns `0/N`, cleanly false, with no error.

## 8. Composition: declare `controllable` explicitly, or shared labels collide

> Source of truth: [`classify_transition_controllability`](../crates/mununu-core/src/context_dsl/realize.rs#L3914)
> — surface: CLI+API+UI.

If an automaton declares **no** `controllable { … }` / `internal { … }` block,
label classification falls back to legacy inference and every label it uses
becomes **Controllable**. Two automata sharing a label then both claim
ownership:

```
failed to realise context 'T': label(s) controllable in more than one
automaton: `tick` (`P`, `Q`). A label is controllable in the one automaton
that decides it: …
```

Declaring the block — **even empty** — switches to explicit classification,
and anything not listed becomes Uncontrollable and may be shared:

```
automaton P { controllable { }  /* everything is environment-driven */ ... }
```

A third form says "this automaton takes part in these labels and decides none
of them": its own `alphabet { … }` block (the maintainer's ruling of
2026-12-31; [`declare_carried_labels`](../crates/mununu-core/src/context_dsl/realize.rs)).

```
automaton Q { alphabet { label tick; label go; } ... }
```

A label listed there is carried: it is in `Q`'s alphabet whether or not a
transition of `Q` uses it (so `Q` stops it wherever it does not offer it), it
is never claimed by `Q`, and in a composition it keeps the class the other
members give it. A label `P` declares controllable stays controllable beside
`Q`, with no `[mununu#592]` note. A controller written by `context synth
--emit-dsl` has this form, which is why it composes with its plant as written.
A label every member only carries is the environment's.

Also remember synchronous composition needs a **per-automaton skip label**;
two automata sharing one idle label are forced to idle together. Variables
from both members bind in formulas over the product.

## 9. `verify.toml`: template `TARGET`s are identifiers; use `formula` for expressions

> Source of truth: [`validate_param_value`](../crates/mununu-core/src/adapter/templates/mod.rs#L541)
> (`ParamType::Predicate | ParamType::State` must be alphanumeric + `_`) and
> [`PropertySpec::formula`](../crates/mununu-core/src/verify/config.rs#L332).
> Surface: CLI+API.

```toml
# REJECTED: template instantiation failed: parameter 'TARGET':
#           expected identifier (alphanumeric + underscore), got 'n == 2'
[[properties]]
template = "reachable"
args = { TARGET = "n == 2" }

# WORKS — the raw formula field takes the full expression language
[[properties]]
formula = "mu X . ((n == 2) || (<> X))"
```

To persist an instantiation inside the model instead of beside it, write a
`template` clause in place of the formula's `body`
(`formula trip_exists { over protection; template reachable { TARGET = Lof; } }`,
[CTXDSL Language Reference](../wiki/CTXDSL-Language-Reference.md#a-formula-from-the-template-catalog));
the argument rules are the same.

`var == value` atoms bind through the `verify` path for a **single-source**
project. They do **not** bind across a multi-source composition — see the
matrix below.

### Where `var == value` atoms bind

Verified 2026-09-04, positive and negative control per cell.

| path | binds? |
|---|---|
| `context eval`, one automaton | yes |
| `context eval`, in-file `composition { synchronous … }` of two variable-bearing automata | yes |
| `verify.toml`, one `[[sources]]` entry, via `formula = "…"` | yes |
| `verify.toml`, **two or more** `[[sources]]` composed (either semantics) | **NO — every variable atom returns `false`** |

The multi-source case is the dangerous one, because it fails *closed* for
real variables (`false`) while an unknown name still returns `true`:

```
pos_both_two      (pc == 2 && qc == 2)   False   ← reachable; should be True
neg_skew          (pc == 2 && qc == 0)   False
ctl_state_reach   reachable(P0)          True    ← state names bind fine
ctl_typo_atom     (nosuchvar == 7)       True    ← unknown atoms still true
```

A negative control cannot detect this — both come back `false`. **A positive
control can, and is the reason §3 asks for both.**

**So for a multi-source `verify` project, do not put variable atoms in
properties.** Encode the outcome as a state and use `reachable(<StateName>)`;
state-name atoms bind on every path. This is why the shipped multi-model
examples are generated with the configuration in the state name.

## 10. Choosing between `variables` and explicit states

| Use `variables` + `guards` + `effects` when | Generate explicit states when |
|---|---|
| each transition's enabling condition is a **single** comparison | enabling conditions are conjunctive |
| the data is a counter or a small integer you want to compare in properties | the configuration is a tuple of interacting fields |
| the state space is small and you can bound every variable by a guard | you need exact control over what coincides in one step |
| you want `var == value` atoms in your properties | you want `reachable(NamedOutcome)` templates |

An unbounded variable enumerates until it hits the state cap and answers
nothing, so **bound every variable** with a guard on the transition that
increments it. `i64`, `bool` and enum names are the only types
([`parse_type_name`](../crates/mununu-core/src/context_dsl/parser.rs#L636));
there is no range-typed variable, so bounds come from guards or from
structure.

The shipped memory-domain examples —
[`v1_noc_mesh_4router`](../examples/verify/v1_noc_mesh_4router/) (variables,
one comparison per guard),
[`v2_tso_storebuffer`](../examples/verify/v2_tso_storebuffer/) and
[`v10_mem_fabric_client_mux`](../examples/verify/v10_mem_fabric_client_mux/)
(both generated, zero variables) — are the two poles.

## 11. Known documentation drift

Verified 2026-09-04 against the shipped binary. Fixed where noted.

| Claim | Status |
|---|---|
| `wiki/CTXDSL-Language-Reference.md` "Variables" showed `count: i64 = 0;` | **wrong syntax** — the `var` keyword is required. Fixed. |
| `wiki/Property-Templates.md` documents `mununu templates` and `context eval --template` / `--template-arg` | **NOT drift — these all exist.** A 2026-09-04 revision of this page wrongly called them missing; that was read off a stale local binary and is retracted. Corrected 2026-09-05. |
| `examples/verify/v2_tso_storebuffer` README/generator: "`r0 == 0` atoms do not bind through the verify composition path" | **correct for multi-source `verify`, over-broad as written** — atoms bind on `context eval` and on single-source `verify` (which is that example's own shape). Scoped. |

**A note on how this page is verified, added after getting one wrong.** Every
claim here is checked two ways: run against a **freshly built** binary, and
confirmed in the source with a `Source of truth:` anchor. The retracted row
above failed the first check — it was run against a month-old `target/debug`
build that predated the subcommand, and the source was never consulted because
the CLI answer looked conclusive. A `--help` that lacks a subcommand is
evidence about **your binary**, not about the tool. Rebuild before you file
drift.

---

# Part II — modelling traps: what your abstraction asserts

Everything above is about what the **tool** does silently. These two are about
what your **model** claims. Neither is a language feature or a bug; both are
choices that look like ordinary abstraction and are not, and each one cost a
real design real time (mununu#496, mununu#497).

They share a shape with the composition gotcha in
[Composition](../wiki/Composition.md#key-gotchas) — *a shared label the component
cannot take is a label the environment cannot emit, silently.* In all three
cases the model does not **miss** the bug. It **assumes it away**, and then
reports a clean verdict about a system that is not yours.

## 12. Reading a violated verdict: the witness state

> Source of truth: [`violation_witness`](../crates/mununu-core/src/context/witness.rs) — surface: (CLI+API) — `context eval`, `results[].witness` on `POST /api/v1/context/eval`

A violated invariant names one reachable state where it fails, and a shortest path to it. For
"from every reachable state the target stays reachable":

```
formula always_can_finish { over A; body = nu Y. ((mu X. (Done || <> X)) && [] Y); }
```

```
$ mununu context eval m.ctxdsl --automaton A --formula always_can_finish
  Initial states violating: 1/1
    Init
  Witness (target-unreachable):
    `Stuck` is reachable and has no outgoing transition (a deadlock), so the target of the formula's `mu` cannot be reached from it
    path: Init -go-> Work -slip-> Stuck
```

With `--json` the same is `results[].witness`: `kind` (`target-unreachable` or
`invariant-violated`), `state`, `deadlock`, `path` (a finite trace, the shape every verb's
counterexample has), `reachable_states_like_it` and `summary`. The verdict and the exit code do
not change.

**Which formulas get one.** Exactly `nu Y. (psi_1 && … && psi_n && [] Y)` with an unguarded
box (no label, variable or `ctrl` filter) and no `psi_i` that mentions `Y`. For that shape a
state violates the formula exactly when it reaches a state where some `psi_i` is false, so the
nearest such state is the explanation. It is `target-unreachable` when the failing `psi_i` is
`mu X. (target || <> X)`, and `invariant-violated` otherwise (`! Bad`, a predicate, any other
closed formula).

**Which do not.** A least fixpoint at the root (`mu X. (Done || [] X)`), a box with a label or
`ctrl` guard, a response property, and an `ltl` body whose translation is not the shape above:
`witness` is absent and the result reads as it always did (`initial_violating`, the satisfying
states). The trap state is often a deadlock of the composition; `--sanity` lists every reachable
deadlock, intended ones included, and the witness says which one this property trips on.

## A. The atomic-action trap

**An action modelled as one transition asserts that every resource it uses is
held, unchanged, for exactly that step.**

A `fill` label meaning *"the fetcher lands this line's row into the stage"* is a
single transition. Nothing can happen "during" it, because there is no during —
so a payload that changes mid-fill is not a behaviour the model failed to
explore. It is a behaviour the model declared impossible.

> **The rule: if the RTL can do anything between the start and the end of your
> label, your label is wrong.**

The remedy is a pattern, not a feature. Any resource with a handshake wants
**`acquire → use* → release`** as separate labels, with the payload's identity
carried in the automaton's *state* across the `use*`:

```
// WRONG — one transition, so "during the fill" does not exist.
automaton Atomic {
    states { state Idle initial; state Done; }
    transitions {
        transition Idle -> Done on label fill;
        transition Done -> Done on label sink;
    }
}

// RIGHT — the fill is open across the writes, and `src` records WHICH payload
// the line was acquired for, so a mid-fill change is expressible.
automaton Handshake {
    controllable { }
    variables { var src : i64 = 0; var live : i64 = 0; }
    states { state Reset initial; state Free; state Held; }
    transitions {
        transition Reset -> Free  on label boot;
        transition Free  -> Held  on label acquire effects { src = live; };
        transition Held  -> Held  on label write;
        transition Held  -> Free  on label release;
        // The environment may re-point the payload mid-fill.
        transition Held  -> Held  on label payload_change effects { live = 1; };
        transition Free  -> Free  on label payload_change effects { live = 1; };
    }
}
```

The torn fill is now a reachable state rather than an inexpressible one:

```
formula torn_fill { over Handshake; body = mu X . ((Held && (src != live)) || (<> X)); }
formula ctl_neg   { over Handshake; body = mu X . ((src == 9)             || (<> X)); }
```

```
torn_fill   Initial states satisfying: 1/1     <- the bug is expressible, and reachable
ctl_neg     Initial states satisfying: 0/1     <- and the atom channel is live (§3)
```

In the `Atomic` automaton there is no formula that states this property at all —
which is the tell. **If you cannot write the negative, you have not abstracted
the bug away, you have defined it out of the language.**

## B. `N = 1` is not an abstraction of `N` — it is a different system

**Collapsing a multiplicity to one deletes the entire class of "two parties
disagree about which one".**

A model with one implicit slot cannot state *two words disagreeing about which
slot they belong to*, because stating it needs at least two slots. Reducing `N`
to 1 feels like ordinary abstraction — the same move as dropping a data width —
and it is not the same move at all: it removes most of what a shared-resource
model is **for**.

> **`N = 2` is the smallest honest number wherever identity matters.** One
> slot models a resource; two model a resource people can disagree about.

The cost is usually small — a second slot squares a small state space, not a
large one — and the payoff is the whole mis-routing / mis-pairing / mis-arbitration
class. If you genuinely only ever have one, say so as a *comment declaring the
assumption*, so a later reader knows the model is silent on identity rather than
clean about it.

This is why the worked example in
[`v10_mem_fabric_client_mux`](../examples/verify/v10_mem_fabric_client_mux/README.md)
carries a four-word stream rather than a one-word one: a duplicate needs two
words to state, and a skip needs a dropped word *and its successor*.

## C. Shared state across processes: the transition is atomic, the implementation may not be

> Concept: a transition whose guard reads shared state and whose effect writes it is atomic in CTXDSL, and atomic in the implementation only if one statement or one locked transaction makes it so.

Part II §A for the case where the shared state is a database row that several processes write —
a web server and a background worker, each in several containers. A check-then-write on that row
("read the status, decide, write the new status") modelled as one transition asserts that nothing
can happen in between, which in the implementation is true only for a single conditional
`UPDATE … WHERE …` or a transaction that holds the row lock from the read to the commit. An
in-process lock protects neither, because the contenders are not in one process.

[`ctxdsl-postgresql-synchronization.md`](ctxdsl-postgresql-synchronization.md) gives the criteria
for when a model needs a synchronization mechanism, how to split the step to expose the race as a
property violation, the mapping from each modelled mechanism (atomic guarded transition, lock
automaton, try-acquire, lock ordering, abort) to its PostgreSQL construct with the conditions
under which it is faithful, the properties and their caveats, and how a counterexample becomes a
deterministic two-connection test. The worked models, each validated with mununu 0.5.12, are in
[`examples/db_synchronization/`](../examples/db_synchronization/README.md).

## What CTXDSL correctly does not do

Recorded so the technique is not oversold. **CTXDSL models carry no data**, so a
data-placement fault — a bank shifted by one halfword, a byte lane swapped, an
endianness flip — is out of scope, and no amount of modelling discipline will
catch it here. That is not a gap to close: dropping data is exactly what makes
these models cheap enough to write *before* the RTL, which is where their value
is. Data-placement faults want a different instrument — rebuilding the image
from the design's own returns and diffing it against the source, or the
structural `sv lint` rules in
[`verifying-rtl.md`](verifying-rtl.md#preflight-sv-lint--structural-faults-refused-at-write-time).

---

## Checklist before trusting a hand-authored model

0. `mununu context eval MODEL --automaton TOP --sanity` reports no unintended deadlock,
   unreachable state, dead label or internal livelock
   ([`sanity::check`](../crates/mununu-core/src/context/sanity.rs)). A deadlock you meant (a
   terminal `Done`) is listed too; decide it with `no_deadlock` or a property.
1. Every name a `guard` reads is a declared `i64` variable or a constant; realization refuses the rest. (§1)
2. Every variable appearing in a property is `i64`. (§3)
3. A positive control atom returns true and a negative control returns false. (§3)
4. Every variable is bounded by a guard, or encoded structurally. (§10)
5. A dedicated reset location, so initial-state counts read `k/1`. (§4)
6. A non-vacuity gate: the "good" outcome is reachable. (§7)
7. For a contrast pair, both variants declare the same outcome states and are
   asked the identical property. (§7)
8. A control that *removes* the mechanism you believe causes the bug, and
   makes the verdict flip. (see
   [`v10`'s strict-schedule control](../examples/verify/v10_mem_fabric_client_mux/README.md))
9. No label spans an interval in which the RTL can act. (Part II §A)
10. Any multiplicity where identity matters is at least 2. (Part II §B)

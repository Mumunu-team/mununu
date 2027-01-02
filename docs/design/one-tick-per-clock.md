# One free tick per clock: the model of a design with several independent clocks

> Source of truth: [`per_clock_lift`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`tick_model`](../../crates/mununu-core/src/adapter/btor2/tick_model.rs) — surface: (CLI+API), `sv verify-auto`

Design note for mununu#1487 (decision of 2027-01-01: model each clock). §7 says what was measured
before it was built, §9 what was checked after. How to use it:
[`verifying-rtl.md`](../verifying-rtl.md#several-independent-clocks-each-clock-ticks-on-its-own-mununu1487).

## 1. The problem

The lifted model has one implicit clock. A design with two independent input clocks is either
refused or, under `--merge-clock-domains`, stepped in lockstep: both clocks tick on every step.
Lockstep is a subset of the design's runs, so a `violated` transfers and a `holds` does not. A
two-clock design therefore has no route to a strict `holds`.

## 2. The construction

Each input clock `c` gets a free one-bit input `tick_c`. A flop clocked by `c` takes its data
when `tick_c` is 1 and keeps its value otherwise (in the model the input is the clock itself: its value
after the edge, 1 for a clock used on its rising edge and 0 for one used on its falling edge, means that
it ticks):

```text
next(q) = ite(tick_c, d, q)
```

One model step is one instant at which any set of the clocks may have their active edge: none, one,
or several at once. Flops that tick in the same step all read the values from before the step.

Two rules come from the both-edges lift, which uses the same kind of enable:

- **The enable goes in before `async2sync`** and holds the value the register shows, not the stored
  bit behind it, so an asynchronous reset acts on every step, including those where the clock does
  not tick (mununu#1530).
- **Storage the enable does not reach is refused by type:** a memory with a write port or a clocked
  read port, and a latch.

## 3. Why a `holds` transfers, and a `violated` too

Take a run of the design and list the instants at which at least one clock has its active edge.
Choosing `tick_c` at each instant as "`c` has its edge here" gives a run of the model with the same
register values. So every run of the design is a run of the model, and a safety property that holds
on the model holds on the design, for every frequency ratio, phase and drift.

In the other direction, every run of the model is a run of the design for some pair of clocks,
because nothing in the source relates them. A `violated` is then a real run **of two clocks with no
declared relation**. If the clocks are in fact related (a fixed ratio, a maximum skew), the run may
need a ratio the system never has. The report must say so: the `violated` is for unrelated clocks.

Steps on which no clock ticks change no register except through an asynchronous control. They add no
register state the design cannot reach, and they need no constraint for safety.

What the model does not contain, and the report must not claim:

- **Metastability.** A flop that samples a changing signal gets the old or the new value, never an
  unresolved one, and all bits of a bus are sampled at one instant. A binary counter sent across
  without Gray coding can therefore `hold` here and fail in silicon. That is the job of
  `sv cdc-lint`; the note on the report names it.
- **A pulse on an asynchronous control between two instants**, as on a single-clock design.

## 4. What a property means

A property is clocked by one of the clocks. `@(posedge c)` samples at the steps where `tick_c` is 1,
and the next sample is the next such step, not the next model step.

| written | read on the model |
|---|---|
| a boolean `p` | `AG (tick_c → p)` |
| `$past(s, k)` | the value of `s` at the `k`-th previous tick of `c`: a shift chain that moves only when `tick_c` is 1 |
| `a \|=> b`, `##N`, bounded chains of depth `d` | the past form below |
| a property on another clock of the design | the same with its own tick and its own chain |
| unbounded `until`, `s_eventually`, liveness | not checked at first, with the reason (§6) |

**The past form.** A bounded chain of depth `d` in the translator's formula is a boolean over atoms,
each under `j ≤ d` nested boxes. Read at the last tick of the chain instead of the first, an atom
under `j` boxes is the same atom over the values from `d − j` ticks ago. So

```text
AG over ticks of  Φ      becomes      AG ( tick_c ∧ seen_c(d) → Φ′ )
```

where `Φ′` has no box, each signal `s` of an atom at depth `j` is read from stage `d − j` of its
chain, and `seen_c(d)` says that `c` has ticked at least `d` times (a one-bit chain that starts at
0). `a |=> b` becomes `AG (tick_c ∧ seen_c(1) ∧ a_past → b)`.

This is exact for the formulas whose boxes are in the positions `chain_is_exact` accepts, where a
box reads as "at the next sample on every run". Any other formula is not checked, with the reason.

**As built.** The form is compiled to one net per property by the chain monitor that a single-clock
property already uses, with every latch it adds enabled by `tick_c`; each clock has its own `$past`
chains. A `disable iff (D)` ends an attempt at any step and not only at a tick, so the net keeps, per
position of the chain, whether `D` was true since the attempt started. A `cover` is the dual net.

The questions that say whether a `holds` checked anything (does the antecedent ever hold, can an
attempt complete, does the row hold without its `disable iff`) are compiled the same way, one net per
question on the clock of the row (`tick_rows::compile_questions`): over the steps of the model, a
two-cycle antecedent is matched by one clock standing still. A question that does not compile
withholds the `holds`. What a tie does to the registers is read on the model with every tick at 1
(`tick_model::every_clock_ticking`), and the latches of the nets are no registers of the design.

The result is an invariant over the states and inputs of an ordinary single-clock model. Every engine
reads it as it reads any other, and none of them learns about clocks.

**An alternative, kept as the cross-check.** The box can also be rewritten in the logic: `[] φ`
becomes `[] νY. ((tick_c ∧ φ) ∨ (¬tick_c ∧ [] Y))`. It needs no chain, but it adds a fixpoint per
box and the safety engines do not take it. The exact engine does. The two forms must agree on every
case of the test table.

## 5. Resets

`--reset r=low` starts the run from the state a held reset leaves. With the enables in place, one step
of a held reset no longer fixes a synchronously reset flop, because its clock may not tick. The start
state is computed with every tick at 1, which reads "the reset is held until every clock has ticked"
— the assumption a single-clock lift already makes for its one clock. After that the reset is held
inactive, as today. The release of the reset is not modelled as a crossing.

## 6. Scope of the first version

| design or property | first version |
|---|---|
| two or more independent input clocks, one edge each | modelled, no flag needed |
| two names of one clock net | one clock, as the scan already decides |
| both edges of one clock, and another clock | refused, with the reason |
| a gated, divided or muxed clock; a clock with no driver in the design | refused, as today |
| a clock read as data | refused, with the reason |
| a memory with a write port, a latch | refused by type |
| `--merge-clock-domains` | unchanged: the lockstep model, and its caveat |
| a property that reads a clock, or names none | not checked, with the reason |
| an `assume property` | not applied, and listed as not applied: a violation may be a run it excludes |
| `--fault`; `--pin` or `--reset` on a clock | refused |
| liveness and unbounded `until` | not checked: a run on which a clock never ticks again violates them, so they need the assumption that every clock ticks infinitely often |
| verbs other than `sv verify-auto` | refused as today, and the message names `sv verify-auto` |

The modelled case replaces a refusal, so no verdict given today changes.

A memory with a write port is the largest gap: a FIFO's storage is one. Its pointers and flags can be
checked without it. An enable on the write port is the natural next step.

## 7. What was measured first

The observation that would have ended this design: the ticked model finds nothing lockstep misses, or
a small asynchronous FIFO is out of reach on it. Checked on 2027-01-01 by writing the ticks by hand in
SystemVerilog, on a FIFO controller with Gray pointers and two-flop synchronisers (no storage), in the
`mununu-sva` image, on a busy machine:

| property | true of two free clocks? | lockstep | ticked |
|---|---|---|---|
| occupancy ≤ depth | yes | `holds` | `holds` |
| occupancy ≤ depth − 1 | no | `violated` | `violated` |
| the synchronised write pointer is at most one Gray step behind | no | **`holds`** | **`violated`** |

The third row is the lockstep error this mode removes.

Time, for the FIFO at three depths. The first column is the whole `sv verify-auto` run of the three
properties, which the planner gave to `exact-symbolic`; the second is rIC3 (`-e ic3`) alone on a BTOR2
of the first property:

| depth | `sv verify-auto`, lockstep | `sv verify-auto`, ticked | rIC3, lockstep | rIC3, ticked |
|---|---|---|---|---|
| 4 | 12 s | 20 s | 0.1 s | 0.3 s |
| 8 | 96 s | over 300 s | 0.4 s | 0.7 s |
| 16 | 196 s | over 300 s | 1.4 s | 3.3 s |

So the model is in reach, and the exact engine is the wrong first choice for it: the free ticks let the
two halves of the FIFO drift apart, and its state sets grow. btormc finds the third row's violation in
under 0.1 s at every depth; Pono (`ic3bits`) proves only the depth-4 lockstep case within 90 s. The
planner has to send a ticked safety property to the IC3 members first. If it still takes the exact
engine first, or if the owned IC3 alone is not close to rIC3 here, this section is where to look.

## 8. Engines

- engine: the lift — a yosys techmap enable per clock plus a BTOR2 rewrite. Decides nothing.
- engine: `exact-symbolic` (full-state ROBDD, bit-blasted fixpoint) — decider for small cones only (§7), and the
  reader of the alternative form of §4; two more inputs in the cone for two clocks.
- engine: native BMC (QF_BV) finds violations and the IC3 members (owned, rIC3) prove the invariant —
  the first choice for a ticked property (§7).
- engine: btormc / Pono as subprocesses — cross-check on the same BTOR2.

## 9. What was checked

1. The ticked model against an event simulation of the two clocks with random edges, state by state,
   over clock edges × control types: `e2e_x1487_the_ticked_model_is_the_event_simulation_of_the_clocks`.
2. The net of §4 against an evaluator that reads the formula over the samples of a run
   (`x1487_the_net_agrees_with_the_attempts_of_the_trace`), and against the rewritten boxes on the exact
   engine, nine shapes on each edge of two clocks (`x1487_the_net_and_the_rewritten_boxes_get_one_verdict`).
3. The start state of §5 with a synchronous and an asynchronous reset in each domain, and the verdicts of
   twelve properties, with the portfolio and without it:
   `e2e_x1487_a_design_on_two_clocks_is_verified`.
4. The wall-class matrix, `wall_class_safety_on_two_clocks`: the FIFO of §7 at depth 8, six properties,
   the oracle a search of the RTL made outside mununu. No lever contradicts it. The full portfolio and
   the owned engines alone each decide all six; on two of the four that hold, the exact engine in the
   owned portfolio stops at its memory bound and the owned IC3 proves them.
5. The same FIFO with its assertions through `sv verify-auto`: six of six decided, and both
   counterexamples replay under Verilator with every compared register equal. The bench is built from
   the RTL and raises the clocks the trace names.

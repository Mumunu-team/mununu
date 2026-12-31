# Composition

> **Alpha Software** — Mununu is under active development. APIs, syntax, and behavior may change. We welcome feedback and bug reports via [GitHub Issues](https://github.com/Mumunu-team/mununu/issues).

Composition is how you build larger systems from smaller automata. Mununu supports three modes -- `synchronous`, `asynchronous` and `superset` (see [Superset Composition](#superset-composition)) -- and lets you nest them for hierarchical, cross-domain designs.

## Synchronous Composition

In synchronous composition, **all members step simultaneously on every cycle**. Shared labels (labels that appear in more than one member) must fire together. Non-shared labels combine freely when both sides move.

```
composition {
    synchronous pipeline {
        members [Producer, Consumer];
    }
}
```

### Skip Labels

Because every member must take a step on every cycle, each automaton needs its own **skip label** -- a self-loop that lets it do nothing while the other side acts. If two automata share the same idle/skip label, they are forced to idle together, which is usually not what you want.

```
automaton Producer {
    // ...
    transitions {
        transition Empty -> Empty on label p_skip;
        transition DataReady -> DataReady on label p_skip;
        // ...
    }
}

automaton Consumer {
    // ...
    transitions {
        transition Waiting -> Waiting on label c_skip;
        transition Processing -> Processing on label c_skip;
        // ...
    }
}
```

### Example: Producer-Consumer Pipeline

A producer generates data and hands it to a consumer via a shared `transfer` label. Both run on the same clock.

```
context sync_producer_consumer {
    automata {
        automaton Producer {
            controllable { label produce; }
            states {
                state Empty initial;
                state DataReady;
            }
            transitions {
                transition Empty -> DataReady on label produce;
                transition DataReady -> Empty on label transfer;
                transition Empty -> Empty on label p_skip;
                transition DataReady -> DataReady on label p_skip;
            }
        }

        automaton Consumer {
            controllable { label consume; }
            states {
                state Waiting initial;
                state Processing;
            }
            transitions {
                transition Waiting -> Processing on label transfer;
                transition Processing -> Waiting on label consume;
                transition Waiting -> Waiting on label c_skip;
                transition Processing -> Processing on label c_skip;
            }
        }
    }

    composition {
        synchronous pipeline {
            members [Producer, Consumer];
        }
    }
}
```

## Asynchronous Composition

In asynchronous composition, **any single member can step independently** while the others stay still. This models interleaved execution -- no shared clock, no lock-step requirement. Shared labels still synchronize when they fire.

```
composition {
    asynchronous sensor_network {
        members [SensorA, SensorB, Monitor];
    }
}
```

No skip labels are needed because members are not forced to move on every step.

### Liveness over interleavings, and `fairness weak;`

> Source of truth: [`translate_universal_fair`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/ltl/universal.rs) + [`Assumption::WeakEdges`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/verify/fairness.rs) — surface: CLI+API+UI

The asynchronous product contains every scheduling, including unfair ones where one member is starved while another moves forever. A property over every path that holds (`AG`, `ltl F b`) therefore holds under any scheduler, but a liveness property can come back violated only because of starvation: `ltl F a_done` fails on a composition where `B` may loop on its own label forever while `A` waits. Declaring the composition weakly fair reads `ltl` bodies over the fair paths only — every member whose moves stay enabled eventually takes one:

```
composition {
    asynchronous Sys { members [A, B]; fairness weak; }
}
```

Under it the starvation path no longer counts, and a genuine violation (a branch of `A` that never reaches `A1`) still does. The constraint is one weak-fairness condition per member over that member's labels. It applies to `ltl` bodies whose formula targets the composition alone; `eltl` and raw mu-calculus bodies are evaluated as written (use `verify::fairness` encodings there). `fairness weak;` on a `synchronous` composition is a parse error.

### Example: Sensor Network

Two vibration sensors operate independently. A central monitor receives their reports.

```
context async_sensors {
    automata {
        automaton SensorA {
            controllable { label sensor_a_sample; }
            states {
                state IdleA initial;
                state SampledA;
            }
            transitions {
                transition IdleA -> SampledA on label sensor_a_sample;
                transition SampledA -> IdleA on label sensor_a_report;
            }
        }

        automaton SensorB {
            controllable { label sensor_b_sample; }
            states {
                state IdleB initial;
                state SampledB;
            }
            transitions {
                transition IdleB -> SampledB on label sensor_b_sample;
                transition SampledB -> IdleB on label sensor_b_report;
            }
        }

        automaton Monitor {
            controllable { label monitor_process; }
            states {
                state Ready initial;
                state ReceivedA;
                state ReceivedB;
            }
            transitions {
                transition Ready -> ReceivedA on label sensor_a_report;
                transition Ready -> ReceivedB on label sensor_b_report;
                transition ReceivedA -> Ready on label monitor_process;
                transition ReceivedB -> Ready on label monitor_process;
            }
        }
    }

    composition {
        asynchronous sensor_network {
            members [SensorA, SensorB, Monitor];
        }
    }
}
```

## Hierarchical Composition

You can nest compositions: compose groups synchronously first, then combine those groups asynchronously (or vice versa). This is the natural way to model multi-clock-domain hardware.

### Example: Cross-Domain ADC Pipeline

A fast sampling domain (ADC + buffer) runs lock-step on a fast clock. A slow processing domain (processor + result store) runs lock-step on a slow clock. The two domains interleave independently, communicating through a shared FIFO label.

```
context cross_domain_adc {
    automata {
        // Fast domain: ADC and SampleBuffer (each with skip labels)
        automaton ADC { /* ... */ }
        automaton SampleBuffer { /* ... */ }

        // Slow domain: Processor and ResultStore (each with skip labels)
        automaton Processor { /* ... */ }
        automaton ResultStore { /* ... */ }
    }

    composition {
        // Step 1: compose each clock domain synchronously
        synchronous fast_domain {
            members [ADC, SampleBuffer];
        }
        synchronous slow_domain {
            members [Processor, ResultStore];
        }

        // Step 2: compose the two domains asynchronously
        asynchronous system {
            members [fast_domain, slow_domain];
        }
    }
}
```

The full example is [`examples/wiki/cross_domain_adc.ctxdsl`](https://github.com/Mumunu-team/mununu/blob/main/examples/wiki/cross_domain_adc.ctxdsl).

## Superset Composition

> Source of truth: [`CompositionSemantics::Superset`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/composition/mod.rs) — surface: CLI+API+UI

`superset` combines both: independent actions may interleave in either order **and** step jointly in one product step, and shared labels still fire together. Use it when the real system may or may not perform two independent actions in the same cycle and the model must cover both.

```
composition {
    superset Mixed { members [A, B]; }
}
```

## Synchronous vs. Asynchronous: When to Use Each

| | Synchronous | Asynchronous |
|---|---|---|
| **Execution model** | Lock-step; all members move every cycle | Interleaved; one member moves per step, except two independent actions that together complete a declared synchronisation vector (mununu#589) |
| **Shared labels** | Must fire simultaneously | Must fire simultaneously (when chosen) |
| **Skip labels** | Required (per-automaton) | Not needed |
| **Typical use** | Components on the same clock domain | Independent subsystems, different clocks |
| **State space** | Product of member states (dense) | Product of member states (sparser in practice) |
| **Example** | ADC + sample buffer on a fast clock | Two sensors reporting to a monitor |

## Key Gotchas

- **Shared idle labels force mutual idling.** In synchronous mode, if two automata share the same skip/idle label, they can only idle together. Always use per-automaton skip labels (e.g., `p_skip`, `c_skip`).
- **Skip labels are only needed for synchronous composition.** In asynchronous mode, members are not required to step, so self-loop skip labels are unnecessary.
- **Hierarchical composition does not depend on declaration order.** Compositions are realized in dependency order (an outer composition may be declared before the inner one it references); a cycle of compositions referencing each other is an error.
- **Formulas can target any level.** You can write mu-calculus properties over individual automata, inner compositions, or the outermost system -- just set the `over` field accordingly.
- **A shared label the component cannot take is a label the environment cannot emit — silently.** In synchronous composition, if only one side declares a transition on a shared label, the composed system can only fire it when *both* sides are ready. From the component's point of view this makes an unmodelled state look like "the environment does not act here" — but in the real system the environment *does* act; the event just gets dropped by the component. That is a common protocol-modelling footgun: an omitted transition constrains the environment rather than the component, and a liveness property that should have failed will hold vacuously. If the environment can act anyway and you lose the event, model the loss explicitly — a self-loop or a discard transition on the receiving side is the difference between *cannot happen* (a spec claim) and *happens and is lost* (a real bug). Filed against a real monono debug in mununu#477.
- **An action modelled as one transition asserts that every resource it uses is held, unchanged, for exactly that step.** A `fill` label meaning "land this row into the stage" is one transition, so nothing can happen *during* it — a payload that changes mid-fill is not a behaviour the model failed to explore, it is one the model declared impossible. **If the RTL can do anything between the start and the end of your label, your label is wrong.** The remedy is a pattern, not a feature: any resource with a handshake wants `acquire → use* → release` as separate labels, with the payload's identity carried in the automaton's *state* across the `use*`. Worked contrast: [`docs/ctxdsl-modelling-guide.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/ctxdsl-modelling-guide.md) Part II §A. Filed against a real monono debug in mununu#497.
- **A label controllable in one member and merely used by another composes as uncontrollable.** `compose` marks a composed step uncontrollable if any participant takes the label as uncontrollable, and a label may be controllable or internal in only one member (`label(s) claimed by more than one automaton`; since mununu#1354 that covers a label one member makes internal and another controllable, and is checked over all the members at once). So a decision the controller owns in `Ctl` alone is no longer its to withhold once `Plant` carries the same label: `nu X. (!Bad && [ (ctrl = controllable) ] X)` can be realizable over `Ctl` and unrealizable over the composition, and `--print-structure` shows the product's controllable alphabet empty. That is the sound reading — the partner's step is not the controller's — and since mununu#592 it is loud — since mununu#1106 on the **result**, not only the log: `context eval` prints a `Notes` block before the verdict (`notes` on `--json`), `POST /api/v1/context/eval` carries the same strings in `notes`, each naming the composition and the members: `composition \`Sys\`: [mununu#592] label \`go\` is controllable in \`Ctl\` but \`Plant\` carries it too …`. The modelling consequence: keep a controllable decision and its effect in **one** automaton, or expose the effect to the partner through a follow-up *uncontrollable* label the partner synchronises on. Mind the system box's "the controller must have a move" rule in the [Mu-Calculus Reference](Mu-Calculus-Reference): a state whose only moves became uncontrollable has no controllable move at all. (Source of truth: [`compose`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/composition/mod.rs), the `[mununu#592]` warning.)
- **A label declared in `controllable { }` is in the alphabet even if no transition uses it — and under composition that blocks it.** As the [CTXDSL Language Reference](CTXDSL-Language-Reference) says, declared labels are implicitly in the alphabet; since mununu#592 that holds for composition too (`CltsBuilder::declare_in_alphabet`). A partner's step on a label this automaton declares but never offers needs this automaton's participation, so it cannot fire — the standard meaning of a declared alphabet in a parallel composition, and the one a mutation test expects: deleting an automaton's only edge on a shared label now *blocks* its partners rather than freeing them.
- **Who owns a label's controllability in a composition.** The members that *classify* it: at most one member lists it in `controllable { }` or `internal { }` (two claims are refused), and a member that takes it on a transition without declaring anything reads it as the environment's, which makes the composed step uncontrollable (the bullet above, mununu#592). A member that lists the label in its own `alphabet { }` block only **carries** it: it takes part in the step, can stop it by not offering it, and has no say in its class. So a monitor, a scheduler or a synthesized controller that must not take a decision away from the plant lists the plant's labels in `alphabet { }`. A label every member only carries is the environment's. (Source of truth: [`MemberLabelClasses`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/composition/mod.rs); test `a_label_in_an_automatons_alphabet_block_is_carried_without_a_class`. See the [CTXDSL Language Reference](CTXDSL-Language-Reference), "Alphabet (the labels an automaton carries)".)
- **A composition of three or more automata has the union of their alphabets, whatever it reaches.** The members are composed two at a time; since mununu#1350 each intermediate product carries every label its members carry, a label it never takes included, so a member composed in later is blocked on that label exactly as if all the automata were composed at once, whichever order the automata's names give the fold. Whether a model is *refused* does not depend on that order either: a label claimed by two members (mununu#1354) and a multi-label transition that never fires (mununu#1351, read on the finished composition) are refused the same way however the automata are named or listed. `context eval --sanity` lists a label no step takes under "label never fires". (Source of truth: [`compose_with_notes`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/composition/mod.rs).)
- **`N = 1` is not an abstraction of `N` — it is a different system.** Collapsing a multiplicity to one slot deletes the entire class of "two parties disagree about which one", which is most of what a shared-resource model is *for*. It feels like ordinary abstraction (the same move as dropping a data width) and is not. **`N = 2` is the smallest honest number wherever identity matters.** See [`docs/ctxdsl-modelling-guide.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/ctxdsl-modelling-guide.md) Part II §B (mununu#497).

## KMTS Composition — Modality Merge (post-R.1)

> **Source of truth:** [`composition::compose`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/composition/mod.rs), [`Transition::modality`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/clts/mod.rs) — surface: CLI+API+UI.

The synchronous / asynchronous / superset semantics above apply unchanged to Kripke Modal Transition Systems (KMTSes — see [`docs/design/kmts-theory.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/design/kmts-theory.md)). What KMTS composition *adds* is **per-axis modality merging**: each transition carries a `TransitionModality` (`Sharp` for both may and must, `MayOnly` for over-approximation only), and the composition operator merges modalities pointwise on each axis.

### Modality merge rule

Each KMTS transition has two independent capabilities: `may` (the transition is admitted by the abstraction) and `must` (a concrete witness for the transition exists). Standard KMTS enforces `must ⊆ may`, so the valid capability sets are `{may}` (= `MayOnly`) and `{may, must}` (= `Sharp`). A composed transition has capability `c` iff **both** sides have a transition with capability `c` on the synchronizing label:

```text
has_may (left ⊗ right) = has_may (left) ∧ has_may (right)
has_must(left ⊗ right) = has_must(left) ∧ has_must(right)
```

Set-intersection on each axis, independently. The merge table is a corollary:

| `left.modality` | `right.modality` | `composed.modality` |
|---|---|---|
| `Sharp` | `Sharp` | `Sharp` (both have may; both have must) |
| `Sharp` | `MayOnly` | `MayOnly` (both have may; only one has must → composed has may but not must) |
| `MayOnly` | `MayOnly` | `MayOnly` (both have may; neither has must) |

Three cases, not six — the standard-KMTS invariant `must ⊆ may` eliminates a hypothetical `MustOnly` variant.

### Why this is the structural free lunch

Composition is purely structural (no SMT at compose time); refinement is congruential (Larsen–Larsen–Wąsowski FoSSaCS 2007 — refining one module's KMTS refines the composed KMTS without recomposition). The compositional verification problem reduces to the per-module abstraction problem, **without** an assume-guarantee discharge step.

### What this preserves and what it doesn't

**Preserves:** Per-module abstraction; cross-module verdict soundness *under per-module abstractions*; liveness reasoning under fairness; all CTLS-observable behaviour for Sharp-everywhere KMTSes (the legacy case is a structural special case).

**Does not preserve:** *Tightness* — the composed KMTS may have more `KleeneBot` verdicts than a monolithic predicate abstraction of the flattened system. The architecture doc [§7.2 worked counterexample](https://github.com/Mumunu-team/mununu/blob/main/docs/design/native-sv-abstraction.md#§7-compositional-kmts-the-structural-free-lunch) walks through a producer/consumer pair where the composed KMTS returns `KleeneBot` on a safety property because the per-module predicate sets lack a cross-module port-equality predicate; adding `data_eq_on_handshake = (valid ⇒ producer.data_out == consumer.data_in)` to the multi-module sidecar closes the gap.

The KMTS lifter auto-emits canonical port-equality predicates for every declared multi-module connection (`from: "producer.data_out", to: "consumer.data_in"` → `data_eq_on_handshake`). Authors only need to add predicates manually for arbitrated buses, stateful intermediates, and cross-domain CDC bridges.

### How this affects the existing examples

For Sharp-everywhere KMTSes (the case the existing examples above all describe — XState, microcode, ctxdsl, agentic adapters all produce `Sharp` transitions exclusively), the modality merge is `Sharp ⊗ Sharp = Sharp` on every composed transition. The 3-valued evaluator (`KleeneDomain`) reduces to the 2-valued one (`BoolDomain`) on a Sharp-everywhere KMTS: `KleeneBot` never appears in the verdict. So the existing producer-consumer and sensor-network examples are unchanged — the new modality machinery is *additive*, not a behavioural change for adapters that don't produce `MayOnly` transitions.

The KMTS lifter (SV / BTOR2 path, post-R.2) is the adapter that produces `MayOnly` transitions, because predicate abstraction creates over-approximation edges that no concrete witness backs. See [`docs/design/native-sv-abstraction.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/design/native-sv-abstraction.md) §6 for the design and [`docs/design/predicate-abstraction-recipe.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/design/predicate-abstraction-recipe.md) §3 for the predicate-image computation that decides which transitions are `Sharp` vs `MayOnly`.

## See Also

- [Verify Project Flow](Verify-Project-Flow) — composition's place in the verify pipeline; the KMTS pipeline highlights.
- [`docs/design/kmts-theory.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/design/kmts-theory.md) — KMTS theory, refinement preorder, 3-valued mu-calculus semantics, preservation theorem.
- [`docs/design/native-sv-abstraction.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/design/native-sv-abstraction.md) §6.5 (composition modality merge) + §7 (compositional KMTS).
- [`docs/abstraction.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/abstraction.md) — the canonical KMTS recipe and the legacy primitives.

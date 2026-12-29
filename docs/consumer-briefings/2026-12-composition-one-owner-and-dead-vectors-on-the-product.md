# Consumer briefing: a label has one owner in a composition, and a dead vector is read on the finished composition (2026-12)

> Source of truth: [`join_label_claims`](../../crates/mununu-core/src/composition/controllability.rs) + [`vectors_that_never_fire`](../../crates/mununu-core/src/composition/mod.rs) — surface: CLI+API+UI — every verb that realizes a CTXDSL composition (`context eval`, `context synth`, `verify`, `POST /api/v1/context/*`)

**Audience:** anyone who writes or generates CTXDSL models with a `composition` of two or more automata.

## TL;DR

Two refusals of a composition no longer depend on how the automata are named or listed. Both follow a rule the maintainer set on 2026-12-21. A model can now be **refused where it was answered**, and the reverse.

- **A label has one owner (mununu#1354).** A label may be in the `controllable { … }` or the `internal { … }` block of at most one member of a composition; every other member takes it as uncontrollable. Two members that both made it controllable, or both internal, were already refused. New: a label one member makes **internal** and another **controllable** is refused too. Before, that model was accepted. The message is `label(s) claimed by more than one automaton: …`, with both claimants. A composition used as a member of another brings the claims of its own members.
- **A dead synchronisation vector is read on the finished composition (mununu#1351).** A multi-label transition (`on {label a, label b}`) that fires on no reachable step of the whole composition is refused, or noted under `allow_dead_vectors;`. Before, the check read the two automata being combined at each step of the fold, so the same model was refused under some names and answered under others (measured: 12 of 36 namings and listings on one model).
  - **Newly refused:** a vector whose partner offers the matching joint action only on a state it never reaches, and a vector whose own source state is never reached. That includes a vector a supervisor disables by design: declare `allow_dead_vectors;` in that composition.
  - **No longer refused:** under `synchronous` and `superset`, some models with no multi-label transition at all were refused in some namings, because the fold's own joint steps were taken for vectors. They are answered now.
- The refusal and the note name the vector and the automaton that wrote it: ``{go, y} of `B` ``.

No verdict of a model that was answered before and is answered now changes.

- **The refusal of a label two automata claim in the same class names all of them, in a fixed order.** It read "controllable alphabet element 'label 'x' is controllable in both 'A' and 'B'' already claimed by another CLTS" and named whichever label a hashed walk met first, so one document could be refused with a different label on each run. It now lists every such label with its claimants in name order, and says what to change (an automaton with no `controllable` or `internal` block claims the labels it uses; an empty `controllable { }` block claims none).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | A generated composition with a mixed internal / controllable label, or with a vector that never fires, is refused at realization. | Give the label one owner; add `allow_dead_vectors;` where a vector is disabled on purpose. |
| **monono** | Same, for hand-written CTXDSL models. | Same. |
| **mununu-ui** | The realization error text changed for both refusals; the UI shows it as returned. | None, unless a test matches the old text (`controllable actions shared between automata`, `can never fire in`). |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes, to get the two rules. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use, or do not compose CTXDSL. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | When the lane composes CTXDSL models: bump the pin. | They consume the binary. |

## Provenance

- **Fixes:** #1354, #1351. Both rules were decided by the maintainer before the fix.
- **Class:** `composition-alphabet` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1354_a_label_has_one_owner_in_every_fold_order` (nine class combinations × 36 namings and listings), `x1354_a_nested_composition_brings_the_claims_of_its_members`, `x1351_a_vector_that_never_fires_is_refused_in_every_fold_order` (five reasons × 36 × with and without `allow_dead_vectors;`), and the tightened `x1350_*` tests.
- **Measured:** the 48 CTXDSL files under `examples/` that hold a composition, realized with 0.5.12 (19f3ffce) and with this branch's working-tree build (box, 2026-12-21). No file is newly refused for a dead vector. One is newly refused for a mixed claim: `examples/industrial/codesign_uart/verification_with_peripheral_spec.ctxdsl`, where `tick` was controllable in the firmware and internal in the peripheral, so the two synchronised and the peripheral could only make progress while the firmware polled, against the example's own soundness note. The peripheral's label is now `periph_tick`; the example's three composition formulas give the same 7 of 7 states as before. Two files fail to realize on both builds for an unrelated reason (a formula naming an unregistered predicate), listed under mununu#1307.
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head b3a34bee (`make e2e` in `mununu-sva`, `main` e8fb41d5 merged in).

## Not covered here

- #1354 as filed described a label internal in one member and controllable in two others as refused or accepted by fold order. Run, that model was refused in every order by an older check over the whole document; the report came from reading the code. What was open, and is fixed, is the mixed pair.
- Compositions an adapter builds directly (the `sv-yosys` per-module composition) never refuse a dead vector; they keep the per-fold warning, which can still follow the fold order.

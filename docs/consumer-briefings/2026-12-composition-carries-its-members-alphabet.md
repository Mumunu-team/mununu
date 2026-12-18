# Consumer briefing: a composition carries its members' whole alphabet through every fold (2026-12)

> Source of truth: [`compose_with_notes`](../../crates/mununu-core/src/composition/mod.rs) — surface: CLI+API+UI — every verb that composes automata: `mununu context eval` / `summarize` / `--sanity`, `mununu verify`, the per-module composition of an `sv-yosys` source (`multi_module = true`), and their HTTP routes

**Audience:** anyone who reads a verdict, a sanity report or a mutant table on an asynchronous composition of three or more automata.

## TL;DR

- **A wrong verdict is closed (#1350, `soundness`).** A composition of three or more members is built two at a time. Each intermediate product kept only the labels of the steps it could reach, so a label a member carried but the product never took (on a state the member cannot reach, behind a step the partner blocks, or inside a synchronisation vector the partner blocks) dropped out of its alphabet. The next member folded in then fired that label freely instead of being blocked on it. The product had runs no run of the members allows, and the verdict depended on the fold order: renaming the automata could change it.
- **Now** a composition's alphabet is the union of its members' alphabets, whatever the product reaches, and each label keeps its members' classification (internal, uncontrollable, controllable). A label one member holds always synchronises every later member.
- **What can move:** a `violated`, a `<…>` (possibility) verdict, a mutant "killed", or a reachability `satisfied` over a label that should have been blocked can become `holds` / not killed / not reached. A box or safety verdict that held still holds (it held on more behaviour). `--sanity` now lists the blocked label under "label never fires".
- **A model can now be refused** where it was accepted: when two members both make a label controllable and the fold put a product that never reaches it between them, the composition now says "controllable actions shared between automata: …", as composing those two directly always did. In CTXDSL that means two automata listing the same label in `controllable { … }`; give the label to the one that decides it and let the other observe it.
- **Also:** a saved model (`persistence`) now keeps a label no step carries; before, it was lost on load. The modality-guard warning of mununu#590 no longer fires for a member label the product never takes, because the label is in the alphabet; the sanity report names it instead.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **monono** | a verdict on a composed CTXDSL model of three or more members can change, toward `holds`, when a shared label is blocked somewhere in the fold; the alphabet listed per automaton can grow | re-run the recorded `violated` / possibility verdicts and mutant tables on composed models |
| **rosf** | the same, for any composed CTXDSL model it evaluates | the same |
| **mununu-ui** | the `alphabet` list of a composed automaton (inspection, summary) can include labels no step carries; the sanity panel lists them as never firing | none: the shape is unchanged |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the fix is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui | No. | It calls the server; the server's image is the one to rebuild. |

## Provenance

- **Fixes:** #1350 (found while reducing a 15-automaton model whose `[sum_publish] false` was reported violated at the initial state). Sibling of #589 (vectors under the pairwise fold) and #592 (declared labels in a member's alphabet).
- **Class:** `composition-alphabet` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1350_a_label_no_intermediate_product_reaches_still_blocks_a_later_member` (`context_dsl/realize.rs`, three cases and a control under all 36 fold orders); `x1350_the_product_carries_the_members_alphabet_with_its_classification` (`composition/mod.rs`); `x1350_round_trip_keeps_an_alphabet_label_no_transition_carries` (`persistence/mod.rs`); `x1350_context_eval_blocks_a_label_the_intermediate_product_never_reaches` (`mununu-cli/tests/cli_session.rs`, the issue's model through the verb).

## Not covered here

- No release carries the fix yet; the last release, 0.5.12, has the defect.

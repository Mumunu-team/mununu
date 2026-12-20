# Consumer briefing: a synthesised controller and a minimised model keep their own label names (2026-12)

> Source of truth: [`Clts::label_store_builder`](../../crates/mununu-core/src/clts/mod.rs) and [`CltsBuilder::declare_alphabet_of`](../../crates/mununu-core/src/clts/mod.rs), read by [`minimize_bisimulation`](../../crates/mununu-core/src/composition/minimize.rs) and [`synthesise_controller_with_options`](../../crates/mununu-core/src/context/mod.rs) — surface: CLI + API (`context eval --minimize`, `context synth`, `POST /api/v1/context/eval`, `POST /api/v1/context/synth`)

**Audience:** everyone who runs `context eval --minimize`, or synthesises a controller with `context synth` / `POST /api/v1/context/synth` on a context with more than one automaton, or reads a controller's labels, alphabet or classes (its `--emit-dsl` snapshot, its graph, a composition with its plant).

## TL;DR

- **`context eval --minimize` answered on a model with no label names** (mununu#1353). The minimised model's steps carried label ids into an empty store, so any guarded modality matched nothing: `[labels = {go}] φ` held vacuously, `<labels = {go}> φ` failed. It now keeps the model's labels, alphabet and classes, and answers as it does without `--minimize`. **Re-run any recorded `--minimize` verdict of a formula with a label guard.**
- **A controller synthesised over one automaton of a context with several came out with another automaton's label names.** The controller was built over the context's shared label store, where the plant's label ids name other labels. On a two-automaton context, the controller over `B` (`go`, `back`) read `a1`, `a2` (`A`'s) on 8 of 12 runs of `context synth --emit-dsl` with 0.5.12 (19f3ffce, box, 2026-12-19): which one depends on the order the context registered its automata. It is now built over its plant's own labels. Modes affected: `projection` (the default), `functional`, `permissive`, `signature-memory`, `product-game`, with or without `--minimize`. `parity-game` (its own `pg_step` label) and `gr1` were not affected. **Re-generate any controller emitted from a context with more than one automaton.**
- **Every controller now carries its plant's alphabet and classes.** It declared none: its controllable, uncontrollable and internal alphabets were empty (measured by `x1353_a_synthesised_controller_carries_its_plant_label_names` before the change), and the `--emit-dsl` snapshot called every step controllable: `back`, uncontrollable in the plant, was `// controllable` on all 12 runs. Its alphabet is now the plant's, with the plant's classes. By the composition rule (a composition synchronises on the labels both sides have in their alphabets), a controller composed with its plant now blocks a step it pruned; that consequence is derived, not measured here.
- **No JSON shape change, no new flag or field.** What moves is values: `--minimize` verdicts, the label names and `controllable { … }` block of an `--emit-dsl` controller, controller graphs.

## What you will see

| call | before | now |
|---|---|---|
| `context eval --minimize`, `[labels = {go}] false` where `go` fires from the start | `Initial states satisfying: 1/1` | `0/1` (exit 2), as without `--minimize` |
| `context synth --automaton B --emit-dsl c.ctxdsl` on a context whose first automaton is `A` | `c.ctxdsl` steps on `A`'s labels on most runs; every step `// controllable` | `B`'s labels; `back` `// uncontrollable` |
| the controller's label classes (`controllable_alphabet` …) | empty | the plant's |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | any `context synth` on a multi-automaton context, any `context eval --minimize` | re-generate controllers; re-run `--minimize` verdicts with label guards |
| **monono** | the same, where it synthesises or minimises | the same |
| **mununu-ui** | its synthesis and evaluation views: controller graphs and labels from `POST /api/v1/context/synth`, `--minimize`-style evaluation if it requests one | nothing to change in the client; recorded controllers and screenshots of them are stale |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1353 (found while sweeping the readers of the alphabet for #1350), and the controller sibling found by enumerating every builder that copies a CLTS by label id.
- **Class:** `label-store-of-a-copy` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1353_a_synthesised_controller_carries_its_plant_label_names`, `x1353_a_quotient_with_no_store_passed_keeps_the_label_names`, `x1353_context_eval_minimize_keeps_the_label_names`, `x1353_context_synth_emits_the_plant_label_names`.
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head 9c1d67c5 (fix 3dd48164 with main bfc9983c merged in; `make e2e` in `mununu-sva`, box, ended 2026-12-20T05:32Z)

## Not covered here

- The context's shared label store itself is unchanged: it still re-interns each automaton's labels in registration order, and `Context::new_clts_builder` hands it out. A CLTS built through it and registered keeps aligned ids; one built over its own store and copied by id into it would not. No other copy by id was found.

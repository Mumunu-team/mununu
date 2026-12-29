# Consumer briefing — `context eval`: a violated invariant names the state where it fails (2026-12)

> Source of truth: [`violation_witness`](../../crates/mununu-core/src/context/witness.rs) — surface: (CLI+API) — `context eval`, `results[].witness` on `POST /api/v1/context/eval`, the MCP tool `context_eval`

**Audience:** monono, mununu-ui, gtm-vg and anyone who reads a CTXDSL verdict in a program.

## TL;DR

- **New, additive:** a `violated` result of a formula of the shape `nu Y. (psi_1 && … && [] Y)` (unguarded box, `psi_i` free of `Y`) carries `witness`: `kind` (`target-unreachable` | `invariant-violated`), `state`, `deadlock`, `path` (a finite `Trace`, the shape `sanity.deadlocks[]` already uses), `reachable_states_like_it`, `summary`.
- **Nothing else changes.** No verdict, count, exit code or existing field moves. The key is absent when the formula holds and for every other formula shape.
- **Human output:** three lines after `Initial states violating`, starting `Witness (…)`.
- **Origin:** mununu#1414. A violated "the target stays reachable" property used to give a count of satisfying states and no state to look at.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none (RTL only) | none |
| **monono** | one optional key on violated CTXDSL results | none required; a reader that rejects unknown keys in `results[]` must accept `witness` |
| **mununu-ui** | one optional key on `FormulaVerificationResult` | add the field to the typed client and show it in the verdict table (follow-up in mununu-ui; not in this change) |
| **gtm-vg** | one optional key on violated CTXDSL results | none required; same note as monono |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production) | yes, to serve `witness` | new API field |
| `mununu/docker/Dockerfile.bundle` | yes, to serve `witness` | same binary |
| `mununu/docker/Dockerfile.dev` | only if the dev workflow needs the new binary | — |
| `mununu/docker/Dockerfile.sva` (`mununu-sva`) | no | RTL image; no CTXDSL verdict path changes |
| `mununu/docker/Dockerfile.profile` | no | profiling image, unaffected |
| `mununu/docker/Dockerfile.extract`, `.extract-circt`, `.extract-llvm` | no | extraction images do not verify |
| rosf images | no | rosf does not realize CTXDSL |

## Provenance

- Issue: mununu#1414, found by an outside-agent trial of the CLI.
- Tests: `x1414_*` in `crates/mununu-core/src/context/witness.rs` (the function), `x1414_context_verify_names_the_trap_state_of_a_violated_invariant` (API), `x1414_context_eval_names_the_trap_state_of_a_violated_invariant` (CLI).
- Schema: `docs/api-schemas/context-eval-response.schema.json` gains `ViolationWitness` and `WitnessKind`.

## Not covered here

- A witness for other formula shapes (guarded or controllable boxes, response, a least fixpoint at the root): none is given.
- The UI affordance.
- `context synth`: unchanged.

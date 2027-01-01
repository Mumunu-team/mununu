# Consumer briefing: a formula mununu cannot evaluate no longer refuses the whole file (2027-01)

> Source of truth: [`RealizedContext::refused_formulas`](../../crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API — `mununu context eval` / `synth` / `graph` / `summarize` / `merge`, `mununu codesign verify`, and the `/api/v1/context/*` and codesign routes

**Audience:** anyone who keeps several formulas in one CTXDSL document, some of them `ltl`.

## TL;DR

- **The refusal attaches to the formula.** An `ltl` formula outside the fragment mununu translates (`ltl F G p`, `ltl (G F a) -> (G F b)`) used to refuse the document, so the supported formulas beside it could not be evaluated either. They now can.
- **Asking for the refused formula gives the same message as before**, `formula '<name>' cannot be evaluated: …`, without the "failed to realise context" in front on the CLI.
- **A formula over a `fairness weak;` composition together with other automata** is refused the same way.
- **Evaluating every formula of a document that has a refused one is still an error** on `POST /api/v1/context/eval` (and the MCP tool): a `400` naming each refused formula, with the names you can ask for in `details`. A list of results with one missing would read as complete.
- **A summary lists the refused formulas.** `context summarize` and the API's `ContextSummary` gain `refused_formulas`, a map from name to reason, absent when there is none. `formulas_count` counts the formulas that can be evaluated.
- **Unchanged:** a mistake in a formula (a syntax error, an unknown predicate, an unknown template, a name used twice) still refuses the document. No verdict changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a document with one unsupported `ltl` formula can be used for its others | none; name the formula with `--formula` |
| **monono** | the same | none |
| **mununu-ui** | such a document loads; the summary may carry `refused_formulas` | show the map beside the formula count, or the refused formula is missing with no reason on screen |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1437.
- **Class:** `refusal-wider-than-its-cause` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1437_a_formula_outside_the_fragment_is_refused_alone`, `x1437_a_mistake_in_a_formula_still_refuses_the_file`, `x1437_every_context_route_answers_beside_a_refused_formula`, `x1437_every_context_verb_answers_beside_a_refused_formula`.

## Not covered here

- `mununu verify`: a property outside the fragment still ends the run; the error now names the property.
- The fragment itself is as it was.

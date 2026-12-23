# Consumer briefing: two abstention texts say what happened — the abstract IC3 engine's unanswered bounded check, the encoder's unsupported operator (2026-12)

> Source of truth: [`UnconfirmedChecks`](../../crates/mununu-core/src/adapter/btor2/abs_safety.rs) and [`EncodeError`](../../crates/mununu-core/src/adapter/sidecar/predicate_image/btor2_encode.rs) — surface: CLI (the abstract IC3 engine is on `btor2 verify --engine ic3` only), CLI+API for the encoder error

**Audience:** anyone who reads the `detail` of an `unknown` from `btor2 verify --engine ic3`, or an abstention reason that quotes the encoder.

## TL;DR

- **No verdict changes.** Two texts do.
- **`btor2 verify --engine ic3`**: when the bounded check that looks for a concrete counterexample behind an abstract one ends in an error, an `unknown` that follows now ends with "before that, the bounded check … did not answer (once | n times; first: …)". The error was dropped before, and `detail` named the refinement alone.
- **An unsupported operator in the encoder** reads "BTOR2 NID n: operator 'op' is not encoded by the predicate-image encoder — not supported by mununu yet (a mununu limitation; nothing to change in the design)". It no longer ends with "; instead: the sampling may-inference still runs", which was said on paths that have no sampling.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the two texts | none, unless you match on the removed sentence |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1224, #1228. Both read from the code while fixing #1188.
- **Class:** `member-stop-reason` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1224_an_unanswered_bounded_check_is_named_in_the_abstention` (every way the check ends in an error), `x1228_an_encoder_error_does_not_say_what_its_caller_does_next` (every encoder error).
- **Not measured by a run:** no design on which the bounded check errors was run; the tests are at the function that writes the text.

## Not covered here

- The cube's two silent `unknown` paths and the project flow's cube rows: #1225.
- Engine isolation that falls back to an in-process run with nothing said: #1222.

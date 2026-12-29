# Consumer briefing: the per-module lift refuses a hierarchical reference in its own words (2026-12)

> Source of truth: [`kept_boundary_refusal`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API

**Audience:** anyone who runs `mununu verify` / `POST /api/v1/verify` with an `sv-yosys` source set to `multi_module = true`, or `sv emit-btor2-per-module`.

## TL;DR

- A design that reads a signal of an instance by its path (`seen <= u_c.busy;`) was, and is, not lifted per module. The error is now the lift's: it says the per-module lift keeps every module boundary (a limit of the technique), gives the `file:line:column` of each reference, and names what lifts the design on the surface that asked (`multi_module = false` on the source, or the verbs that lift flattened).
- Before, the error was yosys's exit status, the script, and slang's line "hierarchical reference across preserved module boundary".
- The error kind is "unsupported construct" where it was a parse error. No verdict changes: the design was refused before and is refused now.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the text and kind of one error of a `multi_module = true` source | if you match the old text, match the new one; to verify such a design, set `multi_module = false` |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1311.
- **Class:** `instance-elaboration` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1311_a_reference_across_a_kept_boundary_is_found_with_its_places`; the real lift is case (c) of `x1248_a_bodiless_instance_and_a_hierarchical_reference_are_measured`; the fix named per surface is a row of `x1251_a_per_module_lift_message_names_a_fix_of_the_surface_that_asked`.
- **Image:** `x1248_a_bodiless_instance_and_a_hierarchical_reference_are_measured` passes in `mununu-sva` on this change (2026-12-24). No full sweep: the design was refused before and is refused now, and no `e2e_` test reaches the per-module lift. Three other tests of the same binary fail there on `main` as well, for another reason: mununu#1398.

## Not covered here

- The refusal is recognised by slang's sentence. A slang that words it differently gives the old error again; the image test would then fail.
- The per-module lift's other tool failures still show the tool's exit status and its error lines.

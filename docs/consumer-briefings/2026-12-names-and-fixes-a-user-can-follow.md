# Consumer briefing: an unnamed latch, a clock and a per-module lift error are named as the user wrote them (2026-12)

> Source of truth: [`storage_read_by`](../../crates/mununu-core/src/adapter/btor2/reset_init.rs) + [`net_names`](../../crates/mununu-core/src/adapter/yosys/mod.rs) + [`PerModuleUse::flattened_instead`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API

**Audience:** anyone who reads the notes of the `sv` verbs, the multi-clock refusal or `sv cdc-lint`, or the errors of a `verify` project source with `multi_module = true`.

## TL;DR

- **A storage cell with no name of its own is listed by what reads it.** In `free-start-values` and `violated-from-free-start` (and the start-value note of the other verbs), a latch's storage was `n6`, a BTOR2 node id. It is now `unnamed storage read by q`. A consumer that matched `items` against register names: these entries were never register names, and are now sentences.
- **The same in the recoverability diagnosis**: `nid6(16-bit)` in `exact_abstention` / the `sv verify-auto` ladder obstacle is `unnamed storage read by flag (16-bit)`.
- **A clock is named by the top-level port.** A clock net that also carries the clock port of an instance was named by whichever name sorted first (`a_first.ck` for the port `zclk`). The multi-clock refusal, the `clock-domains-merged` note, `sv cdc-lint`'s domains and the trace's clock names now say `zclk`. Strings change; the domains, their count and every verdict are the same.
- **Three errors of the per-module lift name a fix the caller has.** Under `verify` with `multi_module = true`: `multi_module = false` on the source. Under `sv emit-btor2-per-module`: the verbs that lift flattened. The time-limit error says the limit (60 s per yosys run) is fixed.
- No verdict changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | note items, clock names and three error texts change | if you compare a clock name or a `free-start-values` item with a stored string, update the stored string; nothing else |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of these reports | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1320, #1231, #1251.
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1320_an_unnamed_storage_cell_is_named_by_what_reads_it_never_by_a_node_id`, `x1231_a_net_with_several_names_is_named_by_the_top_level_port`, `x1251_a_per_module_lift_message_names_a_fix_of_the_surface_that_asked`; the two `recoverability_bot_diagnosis_…` tests that pinned a node id now pin the reader's name.
- **Image-sweep:** 150 passed, 0 failed, 0 CRASHED — head 9bdf4f2e (`make e2e` in `mununu-sva`, on `main` 8f72fd55).

## Not covered here

- An unnamed memory is still `nid<n>`; no lift was found that produces one.
- The per-module lift's other errors pass an inner error on and name no fix.
- The trace's `state` column and `sv discover` were not checked for a cell with no name.

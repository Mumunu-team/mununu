# Consumer briefing: a property that the run did not ask is `skipped`, and the run is not `holds` (2027-01)

> Source of truth: [`finish_unasked_rows`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who writes `@mununu_…` annotations or runs `sv verify-auto` with `--fault` / `--fault-model`, and anyone who gates on the exit code under `--strict`.

## TL;DR

- **A `@mununu_guarantee` or `@mununu_template` that mununu cannot read is now a `skipped` row, with the parse error and the source line.** It was only named in a note, and the run could end `holds` with exit code 0. The strict outcome is now `unknown`, exit code 3.
- **A misspelt tag counts as a property that was not read**, as a comment (`@mununu_gurantee`) or as an attribute (`(* mununu_gurantee = "…" *)`). So does an annotation written over several lines of a block comment. The last two said nothing at all.
- **An `@mununu_assume` that the run does not apply is listed with the assumptions that were not applied.** A `violated` in such a run is `unknown` under `--strict`, because the counterexample may break the assumption. A `holds` stays. `@mununu_assume SIGNAL = VALUE` counts as applied only with `--pin SIGNAL=VALUE`: the annotation alone never tied the signal, although the note said that it did.
- **Under `--fault`, `AG EF idle` over a corrupted register is `skipped` with every `--engine`.** With the default engine it could be `holds`, reached only because the fault can restore any state.
- **Under `--fault`, a `cover` or an `EF` that holds and reads a corrupted register gets a note**, `holds-with-injected-faults`, in `notes` and in `verdict.notes`: reaching the state may need a fault (#1539). The verdict does not change, also under `--strict`.
- **Under `--fault` with `--engine exact-symbolic`, a response `AG (a -> AF b)` is now decided.** It was skipped for no reason: a fault can only make it fail.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `properties[]` can have rows named `ann_unread_<n>`, with `outcome: "skipped"`. A strict outcome can go from `holds` to `unknown`. The names `ann_guarantee_<n>` do not move | show the reason of a `skipped` row. Correct the annotation |
| **monono** | the same. A gate that runs with `--strict` fails where an annotation was never checked | rerun the gates. Correct the annotation, or state it: `--expect '<label>=skipped'` |
| **mununu-ui** | the same rows in the same table | none |

A `verify` project lists the same rows for its `sv-yosys` sources, and also the SVA assertions that did not translate, which it left out before.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issues:** #1525, #1526 and #1539. Release 0.5.12 has the three defects.
- **Class:** `row-not-asked` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1525_a_property_annotation_that_is_not_read_is_a_skipped_row`, `x1525_a_row_that_was_not_asked_makes_the_run_unknown`, `x1526_a_row_the_fault_could_restore_reaches_no_engine`, `x1539_a_state_reached_under_faults_is_noted`.

## Not covered here

- The `holds-with-injected-faults` note does not say whether the state is reached without a fault. A run without `--fault` does.
- A `violated` of `AG EF idle` under a bounded fault is withheld with the `holds`: the row is skipped before an engine runs.
- A file written by `btor2 inject-fault` is an ordinary model. A verb that reads it does not know that an input is a fault.
- A `@mununu_predicate` that cannot be read stays a note. It is a hint and changes no answer.

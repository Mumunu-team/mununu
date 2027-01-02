# A run with faults reads the declared reset

> Source of truth: [`emit_btor2`](../../crates/mununu-core/src/adapter/btor2/emit.rs) + [`check_disables_by_reachability`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API (`sv verify-auto` with `--fault` / `--fault-model`, `sv mutate`)
> Audience: consumers that run `sv verify-auto` with faults, or read `never-checked-disable-iff`.

## TL;DR

- **`--fault` / `--fault-model`:** an assertion with the usual `disable iff (!rst_n)` can be proved again. It was `unknown` with `never-checked-disable-iff`, whatever the fault was.
- **The same runs can lose a strict `holds`.** A pin that holds the design in reset, that stops a register, or that ties a reset you did not declare was not seen in a run with faults. It now has the note and the strict `unknown` that it has without faults.
- **The note says what was found.** When mununu could not decide whether a `disable iff` leaves the assertion enabled, the `vacuous-guarantee` note says so. It said that the condition was true.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | on a run with faults, a row can go from `unknown` to `holds`, and a strict `holds` can go to `unknown`. The summary of the `vacuous-guarantee` note has a second wording | match the note by `kind`, not by its text |
| **monono** | the same. A gate that runs with faults and `--strict` passes where it failed with `never-checked-disable-iff` | run the gates with faults again |
| **mununu-ui** | none: no screen runs with faults | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Issue:** #1545. Release 0.5.12 does not have the defect: the questions that read the ties are newer.
- **Class:** `rewrite-drops-a-name` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1545_a_constant_keeps_its_name`, `x1545_what_the_run_holds_is_read_the_same_on_a_rewritten_model`, `x1545_the_note_tells_not_decided_from_never_checked`, `e2e_x1545_a_fault_run_reads_the_declared_reset`.

## Not covered here

- A fault on a register that the property reads can still break the property: that `violated` is the answer of the run.
- No field, flag or route changes.

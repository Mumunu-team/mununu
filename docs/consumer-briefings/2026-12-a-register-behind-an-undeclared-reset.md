# Consumer briefing: a register behind a reset the run did not declare is read through its mux (2026-12)

> Source of truth: [`resolve_state_alias`](../../crates/mununu-core/src/adapter/btor2/parser.rs) and [`collect_symbols`](../../crates/mununu-core/src/adapter/btor2/parser.rs) — surface: CLI+API — every verb that reads a lifted design's signals by name

**Audience:** anyone who runs a design with more than one asynchronous reset, or with no reset declared, and reads the verdicts.

## TL;DR

- **Verdicts change, and the old ones were wrong.** An asynchronous reset is lifted as a mux on the register's value: `b = clr_n ? b_q : 0`. When the run declared some *other* reset (`--reset rst_n=low`) and left `clr_n` free, several readers took the name `b` for the bare register `b_q`. In a cycle where `clr_n` is low the two differ. Measured on a two-reset design: `sv verify-auto --reset rst_n=low` returned HOLDS for `… && !clr_n |-> b == 3`, which is false of the RTL, and `--engine explicit` returned VIOLATED for the true `… |-> b == 0`.
- **Now** a name is the register only when the mux's reset is held (declared, so a constant in the model). Otherwise it is the mux, on every engine. The same applies to a mux of that shape on any free input (`o = bypass_i ? '0 : q`).
- **Who is affected:** a run with at least one reset declared and another asynchronous reset left undeclared, on a property that reads a register of the undeclared reset. A run that declares every reset it has is not affected. With no reset declared the exact engine already read the mux; the predicate engines are corrected by the same change.
- **What you will see on such a register:** correct verdicts; the counterexample lists no value for it (the row's `slice_status` names it as a register with no value in the trace); the `free-start-values` note still names it.
- No flag, field or schema changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts on designs with an undeclared asynchronous reset beside a declared one | re-run those designs; a stored HOLDS or VIOLATED on a property over such a register is not to be trusted |
| **monono** | the same | the same |
| **mununu-ui** | none (no RTL panel) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and verdicts change. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Yes, where they pin a mununu version. | The same binary. |

## Provenance

- **Fixes:** #1346 (found in the cross-review of #1337; the wrong verdicts were measured on 2026-12-22).
- **Class:** `reset-declaration` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1346_a_value_alias_follows_a_mux_only_on_a_constant_condition`, `x1346_a_register_behind_an_undeclared_reset_is_read_through_its_mux`, `e2e_x1346_a_register_behind_an_undeclared_reset_is_read_through_its_mux`.
- **Image-sweep:** 143 passed, 0 failed, 0 CRASHED — head a3e41763 (`make e2e` in `mununu-sva`, `main` merged in)

## Not covered here

- The counterexample does not show the value of such a register. Its RTL value is the mux's, which the trace does not compute yet: #1369.
- The predicate engines (`--engine symbolic`, `--engine explicit`) bind a register predicate to a state cell. A register behind an undeclared reset is no longer one by name, so a sidecar predicate over it may be refused where it was accepted; declare the reset.
- `sv mutate --list` and fault targets still address the register by its name. On `o = bypass_i ? '0 : q` the name `o` still picks `q` as a target.

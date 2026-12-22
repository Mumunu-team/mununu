# Consumer briefing: a sidecar that does not parse is refused, and an unread reset simulation is said (2026-12)

> Source of truth: [`refuse_unusable_sidecar`](../../crates/mununu-core/src/adapter/systemverilog/annotation.rs) and [`sidecar_reset_simulation_not_read`](../../crates/mununu-core/src/adapter/btor2/cegar.rs) — surface: CLI+API — every verb and route that takes a `.mununu.json` sidecar

**Audience:** anyone who passes a `.mununu.json` sidecar to mununu: `--sidecar`, a `<stem>.mununu.json` beside a model, the `sidecar` of an import request, the `sidecar` of a `verify project` source.

## TL;DR

- **A run that used to succeed can now fail.** A sidecar that does not deserialize (not JSON, the wrong shape, or one value of the wrong type anywhere in it) used to be read as if no sidecar had been given: exit 0, no warning, and a result computed without its reset sequence, start values, properties, abstractions and predicates. It is now refused before the run, with the file and the line and column of the error. On the API's import route this is a `400`.
- **How to tell whether a stored result was affected:** run `mununu sv validate <sidecar>` on the sidecar that was used. If it reports a parse failure, every result computed with that sidecar was computed without it.
- **A sidecar beside a model that cannot be read** (permissions) is now an error, not skipped.
- **`simulate_reset`:** the reset simulation runs on one surface only, the API's import request with `sv_source_path`. Everywhere else a sidecar that declares the block now gets a warning in the report saying the simulation did not run. No verdict depended on the simulation: it only refines a partition.
- **`btor2 cegar --sv-source` is removed** (the founder's rule on #1263, 2026-12-22). The flag never ran the simulation and had no effect on the run; a command line that still passes it now exits 64 with clap's unknown-argument error. Delete the flag and its value from the command; nothing else changes.
- `sv cegar --design-dir` with a `simulate_reset` sidecar is no longer refused; it runs and carries the warning.
- JSON: the `--json` report of `btor2 cegar --engine symbolic` and `sv cegar --engine symbolic` gains a `warnings` list (always present, usually empty), as the explicit engine's report has.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a run with a malformed sidecar fails where it used to pass silently without the sidecar | run `mununu sv validate` over the sidecars you ship; re-run the designs of any that fail |
| **monono** | the same | the same |
| **mununu-ui** | the import route returns `400` with the parse error for a malformed `sidecar`; `warnings` may carry the `simulate_reset` line | show the error as any other bad request; nothing else |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and a run now withheld is a change of what a verb returns. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Yes, where they pin a mununu version. | The same binary. |

## Provenance

- **Fixes:** #1267 and #1263 (the silence, and the flag that did nothing: retired by the founder's rule of 2026-12-22).
- **Class:** `sidecar-read-as-nothing` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1267_every_taker_of_a_user_sidecar_refuses_one_that_does_not_parse`, `x1267_a_sidecar_that_does_not_parse_is_refused_where_the_command_line_takes_it`, `x1267_context_import_refuses_a_sidecar_its_engine_cannot_parse`, `x1267_a_project_sidecar_that_does_not_parse_fails_its_source`, `x1263_btor2_cegar_says_that_a_sidecars_reset_simulation_is_not_read`, `r_s2b_6_translate_says_the_reset_simulation_did_not_run_without_a_source`.
- **Image-sweep:** 143 passed, 0 failed, 0 CRASHED — head d463843c (`make e2e` in `mununu-sva`, `main` merged in)

## Not covered here

- A `sidecar` sent with an import request of a format that does not read one is still ignored without a word.
- The sidecar keys other than `simulate_reset` that a predicate-cube run does not read are not listed in its report.
- The command line has no way to run the reset simulation. Whether it should get one is open in #1263.

# Consumer briefing: the replay bench finds a design's headers and compiles its files in an order Verilator takes (2026-12)

> Source of truth: [`compile_units`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI + API (`sv verify-auto --emit-testbench [--replay]`, `emit_testbench` / `replay` on `POST /api/v1/sv/verify-auto`)

**Audience:** anyone who replays a counterexample of a multi-file design under Verilator, or reads `trace.replay`.

## TL;DR

- **No verdict changes.** What changes is whether the replay bench of a multi-file design compiles.
- The generated Makefile gains `INCDIRS` (`+incdir+` for the directory of every listed source, then any `--include-dir`). Before, a header beside a source given by path was not found, and the replay was `unavailable`.
- `SOURCES` is no longer the source list as given: a listed file that another listed file includes is left out (Verilator reads it where it is included), and files that declare a package come first. The other files keep their order.
- `trace.replay.result.reason` of an `unavailable` build now starts with Verilator's first error, then `…`, then the last lines.
- Over HTTP the first point changes nothing for flat source names (Verilator already searched the directory the sources are staged in); the second and third apply.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | replays of multi-file designs that were `unavailable` for a missing header, a header compiled twice or a package used before its file can now run; the Makefile text differs | none; if you parse the Makefile's `SOURCES`, read `INCDIRS` too |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1323, found on the OpenTitan `edn` example (`examples/verify/ip_opentitan_edn`). Measured in `mununu-sva` with Verilator 5.055, 2026-12-30:

- Verilator does not search the including file's directory (`Cannot find include file` for a header beside the source) and does search its working directory.
- The 59 `edn` sources elaborate (`verilator --lint-only --assert`, exit 0) with the include directory, the seven included files left out and the fourteen package files first; with the include directory alone they do not (the macro headers listed as sources redefine `ASSERT`), and with the first two alone they do not (`edn.sv` comes before the packages its ports use). That check was made by hand with the file list the rule gives. A replay of a violated row of the full IP was not run.
- Through the CLI, on a three-file fixture with a listed header, a header in a second directory and a package listed after the top: `replay: match — 0 of 4 checks disagree` with the row's assertion failing under Verilator.

No verdict changes, so no image sweep is owed; the new end-to-end test passes in the image.

## Not covered here

- `sv verify-auto --include-dir` is taken by the verb and not used by its SVA extraction (mununu#1445); list the header with `--source`.
- A package that needs a package listed after it still fails in the bench.
- OpenTitan's assertion macros compile to nothing under Verilator, so a replay of such a design compares the registers and reports the assertion as not fired, with the note that says why that is not evidence either way.

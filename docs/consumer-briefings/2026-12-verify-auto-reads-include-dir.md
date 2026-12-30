# Consumer briefing: `sv verify-auto --include-dir` reaches the SVA extraction (2026-12)

> Source of truth: [`extract_sva_with_declarations_in`](../../crates/mununu-core/src/adapter/slang/extract.rs) — surface: CLI-only — `--include-dir` names a directory on disk, and the API passes sources by content

**Audience:** anyone who runs `sv verify-auto` or `sv mutate` on a design whose headers sit in a directory of their own.

## TL;DR

- `sv verify-auto X.sv --include-dir DIR` used to stop with `` `slang -E` produced no output … 'header.svh': No such file or directory `` when `X.sv` included a header from `DIR`: the lift read the flag and the SVA extraction did not. The extraction now searches the same directories, after the listed sources.
- No verdict changes on a run that worked before. A run that stopped with that error now runs.
- Nothing changes over HTTP: the request has no include directory, and a header is passed as an additional source.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `--include-dir` can be used with `sv verify-auto`; listing each header with `--source` still works | none |
| **monono** | the same | none |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1445, found while measuring the replay bench's include directories (mununu#1323). Measured in `mununu-sva`, 2026-12-30, with the CLI of this change on a design whose top file includes one header listed with `--source` and one from `--include-dir`: the run completes with the directory given absolute and relative (one row `violated`, one `holds`); before, both stopped at the include.

## Not covered here

- A header beside the primary source that is neither listed with `--source` nor under an `--include-dir` is still not found by `sv verify-auto`: the verb stages the listed files and searches only there and in the directories given.
- `sv extract-sva` has no `--include-dir`; list the header with `--source`.

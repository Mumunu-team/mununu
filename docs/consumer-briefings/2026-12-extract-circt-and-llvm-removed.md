# Consumer briefing — `mununu-extract circt` and `mununu-extract llvm` are removed (2026-12)

> Source of truth: [`mununu-extract` `Command`](../../crates/mununu-extract/src/main.rs) — surface: CLI (`mununu-extract --help`)

> **Audience:** anyone who ran `mununu-extract circt` or `mununu-extract llvm`, or the scripts
> `tools/circt_extract.py` and `tools/llvm_extract.py`. No consumer repository is known to:
> rosf, monono and mununu-ui were searched for the four names, and none calls them.
>
> **TL;DR — both subcommands and both scripts are gone. A model one of them wrote can lack
> behaviour its source has: do not rely on a verdict taken on such a model. Read SystemVerilog
> with `mununu sv verify-auto`, and C firmware with `mununu codesign extract-c`. There is no
> replacement for Rust compiled to LLVM IR; `mununu-extract ast` reads Rust source.**

## What was wrong

Both readers knew a few forms of their input. An operation outside them was read as 0 or left
out, and the model was written with exit 0 and no message (mununu#1501).

| reader | input | model written | the source |
|---|---|---|---|
| `circt` | a 2-bit counter using `comb.add` | one state, `count_0`, that never changes | counts 0, 1, 2, 3, 0 |
| `llvm` | a function that sets field 0 on one branch and field 1 on the other | one step that sets both | one or the other, never both |
| `llvm` | a function that stores its argument | the field never changes | any value |

A safety property the source violates could therefore hold on the model.

## What changed

| before | now |
|---|---|
| `mununu-extract circt [file]` | an unknown subcommand: the usage error of the command line, exit 2 |
| `mununu-extract llvm <file>` | the same |
| `tools/circt_extract.py`, `tools/llvm_extract.py`, `tools/install_circt.sh` | removed |
| `docker/Dockerfile.extract-circt`, `docker/Dockerfile.extract-llvm` | removed; they were placeholders and built no reader |
| `mununu-extract ast` | unchanged |
| `mununu codesign extract-c`, a `c-codesign` source of a `verify` project | unchanged; they read LLVM IR with other code |

## Per consumer

| consumer | effect | action |
|---|---|---|
| **rosf** | none | none |
| **monono** | none | none |
| **mununu-ui** | none | none |
| a script of your own that calls either reader | it fails with a usage error | move to the verb in the summary above, and take again any verdict the old model gave |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production) | no | it does not carry `mununu-extract` |
| `mununu/docker/Dockerfile.dev`, `Dockerfile.sva`, `Dockerfile.bundle` | no | the `mununu` binary is unchanged |
| `mununu/docker/Dockerfile.extract` | yes, to drop the two subcommands | it ships the `mununu-extract` binary |
| rosf and monono images | no | they do not carry `mununu-extract` |

The release archives carry `mununu-extract`: 0.5.12 has the two subcommands, the next release
does not.

## Provenance

- mununu#1501 has the two inputs and the models they gave.
- `x1501_the_only_reader_is_the_source_code_one` pins the list of subcommands.

## Not covered here

- A verdict taken earlier on a model from either reader is not corrected; run it again on a
  model from another reader.
- Dated notes and earlier briefings that name the two readers stay as the record.

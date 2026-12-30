# Consumer briefing: the C firmware extraction refuses a clang it cannot read, and a firmware with no automaton says why (2026-12)

> Source of truth: [`extract_c_via_llvm`](../../crates/mununu-core/src/codesign/c_extract_llvm.rs) and [`dispatch_c_codesign`](../../crates/mununu-core/src/verify/orchestrator.rs) — surface: CLI + API (`mununu codesign extract-c` is CLI-only; a `c-codesign` source runs under `mununu verify` and `POST /api/v1/verify`)

**Audience:** anyone who runs `mununu codesign extract-c`, or a `verify` project with a `c-codesign` source.

## TL;DR

- **clang older than 15 is refused by name.** It writes LLVM IR with typed pointers (`i32*`), and the extraction reads the `ptr` form only. It used to read such IR as a firmware with no register access at all, and say nothing: `codesign extract-c` printed a summary with `num_volatile_loads: 0` and exit 0, and a `verify` project failed later with *source `firmware` has no `automaton <name> { ... }` declaration*.
- **A firmware that gives no automaton is refused by its source, with the reason:** the functions found and that none reads or writes a register of the map, with what the extraction dropped; or the setting that explains it (`register_map` not set, not a `.json` map, `synthesize_automaton = false`).
- **What the extraction dropped is in the report.** The warnings of a `c-codesign` source (an access whose pointer it could not resolve, an address outside the register map, an access it could not read) are in `sources[].warnings`. They were discarded.
- **A CTXDSL parse error names the token and its place,** on every surface that loads a model: *found `wr_x` at line 31, column 17, expected keyword*. It read *unexpected token Identifier("wr_x"), expected keyword*, with no place, and through `codesign verify` it was the parser's whole debug value. A consumer that matches on the old wording has to change.
- **`codesign extract-c --driver-mode` writes a driver that parses,** and the composition block of a firmware with an interrupt handler is CTXDSL. Both fragments were refused by the parser. An extraction asked for automata that gives none now warns (an error under `--strict`).
- **The two shipped `c-codesign` projects have recorded verdicts,** and `firmware_reaches_sending` is `holds` in both. Their transcripts of 2026-05 said VIOLATED; see "Shipped examples".

## What you will see

| input | before | now |
|---|---|---|
| `codesign extract-c` with clang older than 15 | exit 0, every function with no access | exit 1: *this clang (version 10.0.0) writes LLVM IR with typed pointers (as in `i8*`) … clang 15 or newer writes the form it reads. Put a clang 15 or newer first on PATH, or pass `--clang <path>`.* |
| a `c-codesign` source with clang older than 15 | *has no `automaton <name> { ... }` declaration; cannot resolve composition member* | the same refusal, ending *… or give its path as `clang = "<path>"` in the source's `[sources.options]`* |
| a `c-codesign` source with no clang | *could not spawn clang … or pass --clang <path>* (a flag `verify` does not have) | *could not spawn clang … give its path as `clang = "<path>"` in the source's `[sources.options]`* |
| a `c-codesign` source whose functions touch no register of the map | the assembler's message above | *the firmware gives no automaton to compose: none of its 1 function(s) (`poke`) reads or writes a register of the register map. The extraction dropped: …* |
| a firmware with `MUNUNU_STATE("…")` markers, compiled by a clang whose default target is MSVC (Windows) | the markers dropped, nothing said; a formula over a marker's name refused with *references predicate 'Sending' that is not registered* | the states carry the markers' names, as on Linux and macOS; a marker the reader still cannot name is a warning |
| a `c-codesign` source with an automaton and a dropped access | a report, the drop not in it | the same report, the drop in `sources[].warnings` |
| any model that does not parse (CLI, API, UI) | *unexpected token Identifier("wr_x"), expected keyword* | *found `wr_x` at line 31, column 17, expected keyword* (the column is the editor's, counted from 1) |
| `codesign extract-c --register-map … --synthesize-automaton` on a source with no access to a register of the map | exit 0, a summary with no automaton | the same, with *no automaton was written: none of the 1 function(s) (`poke`) reads or writes a register of the register map* in `warnings` and on stderr; exit 1 under `--strict` |
| `codesign extract-c --driver-mode` | a `Driver` automaton the parser refuses | one it reads |
| an `atomic volatile` access | read as an ordinary load: no access, nothing said | reported as an access the extraction could not resolve |

The extraction of a firmware that clang 15 or newer compiles is unchanged, and so are its verdicts.

## Shipped examples

`examples/verify/uart_codesign_chaotic` and `uart_codesign_protocol_spec` now have their verdicts in `examples/verify/expected-verdicts.txt` (measured with clang 17.0.6), and the test over the shipped projects holds them to it on a host whose clang writes opaque pointers; on a host with no clang, or an older one, it checks that the refusal names the compiler and the setting.

`firmware_reaches_sending` (`mu X. (Sending || <> X)`) is `holds`, 4 of 5 states, in both. The transcripts and READMEs said VIOLATED, 2 of 5: they date from before the bare diamond became the plain existential one (#125, 2026-06-22), and nothing had run them since. The transcripts are regenerated, the text is corrected, and the `validate.sh` of each runs again (its JSON step read the warnings on stderr as JSON). The same stale reading in `docs/synthesis.md`, the wiki, and `examples/industrial/codesign_uart` with its write-up is mununu#1408, not changed here.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the text of a CTXDSL parse error; and, if a project has a `c-codesign` source, a clang older than 15 is refused with a different message, and `sources[].warnings` can be non-empty | match on the new message if you matched on the old one; install clang 15 or newer |
| **monono** | the same | the same |
| **mununu-ui** | no shape of a response changes; the text of a model's parse error changes (shown as it comes); `sources[].warnings` of a `c-codesign` source can now hold entries | none, unless a test matches the old parse-error wording |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. None of them has clang, so a `c-codesign` source is refused there as before, now naming the setting of `verify`. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1405. For #1361 it lands the warning, the readable parse error and the two emitter fixes, and regenerates the nRF52 example's two files; that issue stays open on what a multi-function extraction should look like (see below).
- **Class:** `firmware-access-read-as-nothing` in [`docs/defect-classes.md`](../defect-classes.md), added here; the two projects are rows of `shipped-example-unloaded`.
- **Engine:** none decides here. The change is in the extraction layer (clang's LLVM IR at `-O0`, read line by line into register accesses and a per-function automaton); the verdicts of the two examples come from the μ-calculus evaluation on the explicit composed model, as before.
- **Tests:** `x1405_ir_with_typed_pointers_is_refused_naming_the_compiler` (the reproducer, on the text clang 10.0.0 writes), `x1405_every_form_of_a_volatile_access_is_read_or_reported`, `x1405_every_form_of_a_state_marker_names_its_state_or_is_reported`, `x1405_a_firmware_with_no_automaton_is_refused_saying_what_was_extracted`, `x1361_every_fragment_the_extraction_writes_parses_as_ctxdsl`, `x1361_a_parse_error_names_the_token_and_its_place`, and `x1400_every_shipped_verify_project_gives_its_recorded_verdicts`.
- **Measured:** on one Linux host, 2026-12-28, this change on `main` 8e375c1e: with clang 10.0.0 both projects are refused naming version 10.0.0; with clang 17.0.6 (in a container, same paths) both give the recorded verdicts; with no clang both are refused naming the setting. With clang 17.0.6 `--target=x86_64-pc-windows-msvc` the recipe's firmware gives the three named states (the Windows CI runner was where the dropped markers showed, on head bb050925). clang 15 as the first version that works is the LLVM release that made opaque pointers the default, not a version run here: the refusal itself is decided by the form of the IR, not by a version number.
- **Image-sweep:** 152 passed, 0 failed, 0 CRASHED — head 00ab9321 (`make e2e` in `mununu-sva`, with `main` d20e051a merged in).

## Not covered here

- `docs/synthesis.md`, `wiki/Mu-Calculus-Reference.md`, `examples/industrial/codesign_uart` and its write-up still state the Skolem reading of the bare diamond: mununu#1408.
- `examples/industrial/codesign_nrf52_twim_i2c/firmware.ctxdsl` and `firmware_buggy.ctxdsl` are regenerated (clang 17.0.6) and parse, and still do not load: `twim_tx` and `twim_rx` both write ADDRESS, each automaton declares the write controllable, and the realiser allows one owner. What a multi-function extraction should write is open on mununu#1361. The example's evidence (`validate.sh`, `validate-ci.sh`) runs on the hand-authored models, and passes.
- A register a firmware does not declare `volatile`: its accesses are not seen, and nothing says so.
- IR compiled above `-O0` through `--clang-arg`.

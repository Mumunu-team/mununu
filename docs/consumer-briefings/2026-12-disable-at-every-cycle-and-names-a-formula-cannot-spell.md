# Consumer briefing: `disable iff` at every cycle of an attempt, one question per liveness run, and names a formula cannot spell (2026-12)

> Source of truth: [`guard_with_disable`](../../crates/mununu-core/src/adapter/slang/assume_guarantee.rs) + [`monitored`](../../crates/mununu-core/src/adapter/btor2/bad_monitor.rs) + [`ReservedWord`](../../crates/mununu-core/src/mu_calculus/mod.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

**Audience:** anyone who runs `sv verify-auto` on assertions, assumptions or covers with a `disable iff` over more than one cycle; anyone who runs `btor2 verify-liveness` on a file that has a `bad` line; anyone who writes CTXDSL with names like `TRUE` or `NOT`; anyone who gates with `--strict` on a block with no registers.

## TL;DR

- **A `disable iff` aborts an attempt at any of its cycles (mununu#1508).** It was read at the start and at the cycles at which the property reads a signal, not at a cycle in which the attempt only waits (the gap of `##N`). A correct pipeline flushed in the middle was `violated`, and is now `holds`. The same reading applies to an antecedent of several cycles, to an `assume` (it restricted runs it should not) and to a `cover` (such a cover was refused, and is now decided; a hit that was disabled in the middle is no hit).
- **A pass in which no attempt is ever checked is `unknown`.** When the condition is true at some cycle of every attempt, or of every attempt whose antecedent matches, the row was `holds` with nothing said. It is `unknown` with `never-checked-disable-iff`. If the question about the matching attempts is not answered, the row keeps its `holds` with an informational `disable-iff-match-not-decided` note.
- **`btor2 verify-liveness` answers its own question only (mununu#1513, mununu#1511).** A `bad` line of the file was decided together with the liveness question, so a response that holds was `violated` when that `bad` is reachable, with or without `constraint` lines. The trace was then a run to the `bad` state.
- **A CTXDSL name that a formula reads as a word is refused where it is declared (mununu#1509).** `true`, `false`, `mu`, `nu` and `not`, in any letter case, as a state, label, predicate, variable, valuation, constant or enum variant. A state `TRUE` was the constant in every formula, so `F (TRUE)` was `holds` on a plant that never reaches it. A model with such a name stops with an error that gives the name, the kind and the line. **Rename it, also when no formula uses it:** a document with a state `Nu` that its formulas never name was decided before and is now refused.
- **A block with no registers keeps its strict `holds` beside a declared reset.** The note is said as before, with the kind `declared-reset-no-registers`; the strict reading was `unknown`.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | rows with a `disable iff` over several cycles can move from `violated` to `holds`, and rows never checked to `unknown`. A `btor2 verify-liveness` lane on a lifted file with a `bad` line can move from `violated` to `holds` | re-record those rows; read the reason of a new `unknown` |
| **monono** | as rosf, for assertions under a `disable iff`. CTXDSL contracts: no shipped template or example uses a refused name | rename a state, label or variable called `true`, `false`, `mu`, `nu` or `not` in any letter case |
| **mununu-ui** | a CTXDSL document with such a name returns the error text in place of a verdict | nothing |
| any caller of the HTTP API | the same verdicts on `POST /api/v1/sv/verify-auto`, the three `/btor2/verify-liveness` forms and the context routes | a client that keys on note kinds takes two new kinds; no shape change |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | No shape change; the UI reads no note kind. |

## How to read it

```bash
# assertions that hold and that no attempt checks
mununu sv verify-auto dut.sv --reset rst_n=low --json | jq '.properties[] | select(.bottom_reason.kind == "never-checked-disable-iff") | {label, why: .bottom_reason.detail}'
```

## Schema

- No shape change in any response schema.
- New note kinds: `disable-iff-match-not-decided` (info, with `property`) and `declared-reset-no-registers` (scope caveat).

## Provenance

- **Issues:** #1508, #1509, #1511, #1513, and the maintainer's ruling of 2026-12-31 on a design with no registers.
- **Classes:** `disable-iff-reading`, `monitor-decides-another-question` (new), `name-read-as-a-word` (new) and `vacuous-pass` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engines:** `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint) decides the attempt questions, which only withhold a `holds`; the liveness portfolio (native BMC and k-induction, k-liveness, interpolation, SPACER, `btormc` / Pono where installed) gets a model with one `bad` line. The other changes ask no engine anything.
- **Tests:** `x1508_a_disable_at_any_cycle_of_an_attempt_aborts_it`, `x1508_a_holds_whose_every_match_is_aborted_is_withheld`, `x1513_x1511_a_bad_line_of_the_file_changes_no_liveness_answer`, `x1513_the_question_of_a_monitor_is_the_only_one_of_its_model`, `x1509_a_name_the_formula_parser_reads_as_a_word_is_refused_where_it_is_declared`, `x1486_a_design_with_no_registers_has_nothing_to_reset`.
- **Measured:** with the linux binary of a dry-run build of 2948cd2f, the build of the base branch beside it. Fixtures of this change: the flushed pipeline goes from `violated` to `holds` and the broken one stays `violated`; an assertion of which every attempt, or every match, is aborted in the middle goes from `violated` to `unknown`; a cover with a gap is decided where it was refused; a starvation question on a file with a reachable `bad` and a `constraint` goes from `violated` to `holds`; `F (TRUE)` is refused where it was `holds`; a combinational block under a declared reset goes from a strict `unknown` to a strict `holds`. Of 997 further RTL and BTOR2 runs 34 moved, each to the reading written down for it beforehand, and none the other way; 229 smoke runs did not move.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **A SystemVerilog signal named like one of the five words** (`TRUE`, `Not`) is still read as the word in a translated property (mununu#1488 is the class).
- **Ordering operators in CTXDSL comparisons** (mununu#1507) are not touched.
- **Assertions whose clock carries an `iff`, or that stand under a procedural condition,** are a separate change (mununu#1512).

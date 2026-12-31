# Consumer briefing: a replay says what it compared and whether the row's assertion fired (2026-12)

> Source of truth: [`ReplayResultView`](../../crates/mununu-core/src/trace.rs) and [`counterexample_testbench`](../../crates/mununu-core/src/adapter/verilator/replay.rs) — surface: CLI + API (`sv verify-auto --emit-testbench DIR --replay`; `emit_testbench` / `replay` on `POST /api/v1/sv/verify-auto`)

**Audience:** anyone who reads `trace.replay.result` or the `replay:` lines of `sv verify-auto`.

## TL;DR

- **`outcome` has a fourth value, `"nothing-compared"`.** A bench that ran and compared no register used to report `"match"` with `checks: 0`. It now reports `"nothing-compared"` and a `note`. `"match"` means at least one comparison was made and none disagreed.
- **New field `assertion`: `"fired"`, `"not-fired"` or `"another-fired"`.** On a row that is a violated `assert` written in the RTL, with a finite path, Verilator is expected to report that assertion failing after the last state. The field says whether it did. It is absent on a row with no assertion to expect (an annotation, a template row, a `cover`, a lasso) and on an `unavailable` replay. Before, `assertions: []` meant both "did not fire" and "none expected".
- **New field `note`:** one sentence when nothing was compared or the row's assertion did not fire.
- **A counterexample is confirmed on the RTL when `outcome` is `"match"` and `assertion` is `"fired"`.** A `"match"` with `"not-fired"` is not a confirmation: the design went through the trace's register values and Verilator did not see the property fail.
- **Registers under a generate loop or an instance array are compared.** The bench called `g$0.r` and `u$1.cnt` "not an RTL signal" and skipped them. They are read through Verilator's names for those scopes. A design whose state is all inside generate loops went from 0 checks to all of them.
- **One name per register.** The source map named a generate register `g[0].r` while the trace named it `g$0.r`, and its source lines were missing from the row. The report uses the trace's spelling (the one an atom is written in) everywhere.
- The lines of `assertions` no longer start with the simulation time and `%Error: ` (`[0] %Error: gen.sv:14: …` is now `gen.sv:14: …`).

## What you will see

| run | before | now |
|---|---|---|
| a violated `assert`, registers follow the trace, Verilator reports the assertion | `replay: match — 0 of 6 checks disagree` + `replay assertion: [0] %Error: gen.sv:14: Assertion failed …` | the same lines, the assertion line without `[0] %Error: `; `assertion: "fired"` |
| the same, Verilator reports nothing | `replay: match — 0 of 4 checks disagree` and no other line | plus `replay assertion: did not fire` and `replay note: Verilator did not report this row's assertion (f.sv:9) failing … The replay cannot tell which of two it is: …`; `assertion: "not-fired"` |
| the same, an assertion fails at another line | `match` + that assertion's line | plus `replay assertion: this row's did not fire` and a note; `assertion: "another-fired"` |
| every cell of the trace left out of the comparison | `replay: match — 0 of 0 checks disagree` | `replay: nothing compared — 0 checks` + a note; `outcome: "nothing-compared"` |
| a design with registers in a `for` generate | `(0 checks, 2 cell(s) not compared)`, `// not compared: g$0.r: not an RTL signal` | `g$0.r` compared at every state |
| a cell the synthesis named with a `$` | `not an RTL signal` | `a register the testbench cannot read (…) — a mununu limitation` |

The JSON schemas that carry a trace are regenerated (eight files under `docs/api-schemas/`, `sv-verify-auto-response` among them; the others share the trace type and never fill `replay.result`): `trace.replay.result` gains the optional `assertion` and `note`; the description of `outcome` lists the four values.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `outcome` may be `"nothing-compared"`; two optional fields; a replay on a design with generate loops makes more checks, and a `mismatch` there is new information; the strings of `assertions` lose their `[time] %Error: ` prefix | treat only `"match"` with `assertion: "fired"` (or `"match"` on a row with no `assertion` field) as a confirmed trace; handle the fourth value; do not match `assertions` by prefix |
| **monono** | the same | the same |
| **mununu-ui** | none: the replay object is shown as it comes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary; the bench generator and the result are in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1207 (a register inside a generate loop is never compared; a replay of 0 checks says match) and mununu#1255 (registers match and the assertion did not fire reads as a plain match). Verilator's spelling of a scope index was measured on 5.055 in `mununu-sva`.

- **Image-sweep:** 153 passed, 0 failed, 0 CRASHED — head afe09dad (`make e2e` in `mununu-sva`, on `main` d20e051a).

## Not covered here

- Telling "the assertion did not fire" from "Verilator does not check this assertion": the note names both.
- A `$N` on the signal itself (`arr$0`) and an identifier of the design that contains `$digits`: left out, or read as a scope index (the bench then does not compile and the replay is `unavailable`).
- A register behind an asynchronous reset the run did not declare has no value in the trace (mununu#1369).
- An unpacked array of registers whose second element had no name in the trace of the measured design (`logic [2:0] a [2]`): the row's `slice_status` lists it; not part of this change.

# Consumer briefing: a target or atom that names no signal is an input error, and a constant the signal cannot hold is noted (2026-12)

> Source of truth: [`check_atoms_bind`](../../crates/mununu-core/src/adapter/btor2/atom_names.rs), [`unbuilt_monitor_message`](../../crates/mununu-core/src/adapter/liveness_rescue.rs) and [`request_notes`](../../crates/mununu-core/src/adapter/recoverability.rs) — surface: CLI + API (`mununu btor2|sv verify-recoverability`, `mununu btor2|sv verify-liveness`; `POST /api/v1/btor2|sv/verify-recoverability`, `POST /api/v1/btor2|sv/verify-liveness`)

**Audience:** anyone who calls the recoverability or liveness verbs from a script, a CI lane or an agent, and reads their exit code, their `outcome` or their error text.

## TL;DR

- **An `unknown` becomes an error.** `verify-recoverability --target "idel == 1"`, on a design with no `idel`, exits 1 (API: 400) before any engine runs. It printed `"outcome": "unknown"` and exited 0, with a `ladder_stop` that said nothing in the request could change it.
- **The error says what to write.** It names the atom, the name, the nearest name of the design (`Did you mean \`idle\`?`) and the names the atom could have used: registers, inputs, outputs and named nets. The old list left the outputs out.
- **A misspelt `--predicate` is the same error.** It was dropped without a word whenever the exact engine decided the target.
- **The liveness verbs were already an error; the text changes.** "could not build the liveness monitor — an atom likely binds no signal" is replaced by the atom, its role (`request atom`, `grant atom`, `fairness atom`, `response antecedent`, `response consequent`), the nearest name and the candidates. A consumer that matches the old sentence must match the new one.
- **A constant the signal cannot hold keeps its verdict and gains a note.** `--target "st == 7"` on a 2-bit `st` is still `violated` (the comparison is never true). The report's `lift_notes` now carries a note of kind `constant-out-of-range`. No field is added to any response.

## What you will see

| request | before | now |
|---|---|---|
| `verify-recoverability --target "idel == 1"`, no such signal | exit 0, `"outcome": "unknown"`, `"engine": "cube-ladder"`, a `ladder_stop` | exit 1 / 400: ``recoverability target `idel == 1` names `idel`, and the design has no register, input, output or named net of that name. Did you mean `idle`? Names it has: idle, req, st. Correct the name; nothing was run.`` |
| … `--predicate "p:stt == 1"`, no such signal | the predicate unused, the verdict of the target | exit 1 / 400, the same sentence for the predicate |
| `verify-liveness --request "stt == 1" …`, no such signal | exit 1 / 400, "an atom likely binds no signal" | exit 1 / 400: ``request atom `stt == 1` names `stt`, and the design has no register, input or output of that name. Did you mean `st`? Names it has: idle, req, st. Correct the name; nothing was run.`` |
| `verify-liveness`, an atom over an internal net | the same vague error | exit 1 / 400, saying the verb compares a register, an input or an output |
| `--target "st == 7"`, `st` 2 bits wide | `violated`, nothing said | `violated`, and a `constant-out-of-range` note |
| a request whose names all exist | its verdict | the same verdict |

The note, as it appears in `lift_notes` on both surfaces:

```json
{
  "kind": "constant-out-of-range",
  "level": "scope-caveat",
  "summary": "The recoverability target `st == 7` compares `st` (2 bit(s), values 0 to 3) with 7: the comparison `st == 7` is never true.",
  "items": ["signal=st", "width=2", "constant=7", "comparison=never true"]
}
```

`comparison` is `never true` for `==`, `>`, `>=` and `always true` for `!=`, `<`, `<=`.

A `ladder_stop` for an error of the ladder's refinement loop no longer ends "A mununu limitation: nothing in the design or the request changes it." It ends with a sentence saying the error is the reason.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a recoverability call with a misspelt target or predicate fails (exit 1 / 400) instead of returning `unknown`; the liveness error text changes; `lift_notes` may carry `constant-out-of-range` | treat exit 1 / 400 from these verbs as a request to correct, not a result; if a stored `unknown` came from a misspelt name, run it again; update any match on "likely binds no signal" |
| **monono** | the same | the same |
| **mununu-ui** | none: these verbs have no UI affordance, and no response shape changes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1413.
- **The rule:** a name that is no signal of the design is an error of the request, as in the established tools. Consulted on 2026-12-29: yosys-slang on yosys 0.68 (the front end SymbiYosys reads SystemVerilog with in the course image) stops elaboration on `use of undeclared identifier 'idel'`; Verilator 5.051 reports `Can't find definition of variable: 'idel'` and `Suggested alternative: 'idle'`; IEEE 1800-2017 §6.10 gives no implicit declaration to a name used in an expression. The commercial tools were not run. For the constant: yosys-slang elaborates `st != 7` on a 2-bit `st` with no diagnostic and Verilator warns about the width under `-Wall`, so the verdict stands and the tool says what it saw.
- **Class:** `unbound-name-in-a-request-atom` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engine:** none runs on the refused request. The check reads the model's symbols (pure, before the exact-symbolic ROBDD engine and the predicate-cube ladder of the recoverability verbs; the liveness verbs ask the l2s monitor's own binding, one atom at a time). The verdict beside a `constant-out-of-range` note is computed as before, by the same engines.
- **Tests:** `x1413_a_name_the_design_lacks_is_an_input_error_on_every_btor2_property_verb` (CLI, the reproducer), `x1413_every_btor2_property_route_answers_400_for_a_name_the_design_lacks` (API), `x1413_every_property_entry_refuses_a_name_the_design_lacks` (every core entry), `x1413_a_constant_past_the_signals_width_is_a_typed_note_beside_the_verdict`.
- **Image sweep:** owed before merge. The change withholds a verdict a verb returned (`unknown` becomes an error), so the pull request runs `make e2e` in `mununu-sva` on its head. It was not run where this briefing was written.

## Not covered here

- The `sv` verbs were not run on a lifted design. They lift and then call the functions the `btor2` verbs call.
- A value that fits the signal's width and is no member of its enumeration: not noted. The model carries widths, not enumerations.
- `btor2 cegar --formula`, `btor2 verify --fault … --target` and `sv verify-auto --predicate`: their messages for a name the design lacks are unchanged.
- `sv verify-auto`: its properties come from the design's own assertions, which the front end elaborates; nothing changes there.

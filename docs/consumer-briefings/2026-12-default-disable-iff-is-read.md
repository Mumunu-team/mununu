# Consumer briefing: the reset is declared with `--reset` and nothing is inferred; a `default disable iff` is read, a `disable iff` is never a pin, and a cover is not reached by its disable (2026-12)

> Source of truth: [`scope_default_disable`](../../crates/mununu-core/src/adapter/slang/translate.rs), [`property_body_as`](../../crates/mununu-core/src/adapter/slang/translate.rs), [`parse_reset_declarations`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs), [`pinned_values_read_by`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`disable_never_enabled_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI + API (`sv verify-auto`, `POST /api/v1/sv/verify-auto`, and every verb that reads a design's own SystemVerilog assertions)

**Audience:** everyone who runs `sv verify-auto` or `sv mutate` on a design that has a reset. Also anyone who verifies assertions written under a `disable iff` or a `default disable iff`, who writes `cover` properties under one, or who reads the formulas, the `gated_resets` or the notes of a report.

## TL;DR

- **Action for every caller: declare the reset.** `sv verify-auto` and `sv mutate` no longer find the design's reset for you. Pass `--reset rst_ni=low` (repeatable; API `resets: ["rst_ni=low"]`; the level is the one at which the reset is active), as the established formal tools have you do. The run then starts from the state the declared resets leave and holds exactly those inactive: for a design with one reset whose name is reset-like, that is the model you had before. **Without it nothing is held**: the reset is a free input that can fire at any cycle, and a register the design does not initialise starts at any value. Rows that were HOLDS can come back VIOLATED (from a start state the design never has, or through a reset in mid-run), and `gated_resets` is empty. The `free-start-values` note lists the registers and names `--reset`.
- **Verdicts also change** for four shapes of `disable iff`. All four were wrong before.
  1. **`default disable iff (c);` was not read at all.** slang reports it as a declaration of its scope, not inside the assertions it governs, and nothing read it. Every assertion under one was checked with no disable. It is now applied to every concurrent assertion of the declaring scope and of the generate blocks nested in it that has no `disable iff` of its own (IEEE 1800-2017 §16.15), exactly as the inline form is.
  2. **A `disable iff` over one 1-bit signal was taken for a reset and pinned.** Under reset gating (the default) the guard was dropped and the signal held, for the whole run, at the value that enables the property. For a signal that is not a reset (`disable iff (flush_i)`) every run on which it rises was missing, and a HOLDS could be wrong (mununu#1339, reproduced on 0.5.12). **A `disable iff` is now always a guard at every cycle and never the source of a pin.** The reset follows the practice of the established formal tools: you declare it. `--reset rst_ni=low` on `sv verify-auto` and `sv mutate` (repeatable; API `resets: ["rst_ni=low"]`; the level is the one at which the reset is active) starts the run from the state the declared resets leave and holds exactly those inactive. With no declaration nothing is inferred.
  3. **A `cover` under a kept disable** was read as "some run reaches the disable **or** the body", so it was reached wherever the disable was. It is now "some run reaches the body while not disabled".
  4. **A wrong-polarity disable** (`disable iff (rst_ni)` on an active-low reset) used to hold the design in reset for the whole run, silently. The declared reset is pinned inactive (or the signal is held by a `--pin`), the disable is true at every cycle, the property is never checked, and the report says so with a `disable-iff-never-enabled` soundness caveat, to which the notes that say a verdict transfers to the RTL defer.
- **Reported formulas change.** A property under `disable iff (!rst_ni)` used to be reported without its disable. It now carries the guard, with the pinned reset's value in place of its name: `nu X. (((!(((!((!(true)))) && q_o)))) && [] X)`. Do not compare formula strings with recorded ones.
- **`gated_resets` changes.** It lists the declared resets and nothing else: empty when no `--reset` was given.
- **A new flag and request field:** `--reset SIGNAL=low|high` / `resets` (an array of `"signal=low"` / `"signal=high"` strings) on `sv verify-auto` and `sv mutate`. A name that is no input of the design is an error that lists the inputs.
- **`--no-gate-reset` / `gate_reset: false` has nothing left to switch off.** It is still accepted, with no effect (the flag is hidden from `--help`), and a report of a request that carries it, with either value, has a `gate-reset-ignored` note; `false` together with `--reset` / `resets` is refused. Drop it. **`gate_reset: true` no longer finds and holds the reset.**
- **`--pin rst_ni=1` / `pins` is not a reset declaration.** It ties the input and gives no start state. A run that passed it used to start from the reset state anyway, because the reset was inferred beside the pin; it now starts with every uninitialised register free. Replace the pin of a reset by `--reset rst_ni=low` (`resets`), which holds the reset inactive and starts from the state it leaves.
- **`verify project`: an `sv-yosys` source under `[project] safety_cube = true` declares its resets in its options**, `resets = ["rst_ni=low"]`. Without it the pass now checks the assertions with the reset free. A `resets` the tool cannot read is refused when the project is validated (CLI and HTTP), with what to write.
- **`--engine exact-symbolic` runs with a free reset.** The combination with `--no-gate-reset` used to be refused; a run with no declared reset is that model, and the engine reads the free reset as an input from a free start.
- **No response shape changes.** Two new note kinds, `gate-reset-ignored` (info) and `disable-iff-never-enabled` (`level`: soundness caveat, `items`: the conditions that are true for the whole run). The `reset-gating` and `free-start-values` notes and the remedy for an undecided row over uninitialised registers are reworded: they name `--reset`. The descriptions of `diagnostics.gated_resets` and of `gate_reset` in the schemas are reworded; the request schemas of the two verbs gain `resets`.

## What you will see

| design and property | before | now |
|---|---|---|
| any design with a reset, no `--reset` | the reset found from its name and a register's reset mux (or from a `disable iff`), pinned inactive, the start state the one it leaves | nothing held: the reset free, uninitialised registers free at the start, `gated_resets: []`. HOLDS rows can become VIOLATED. With `--reset rst_ni=low`: the model and the verdicts of before |
| `disable iff (!rst_ni)`, inline or as the default, on a design whose registers `rst_ni` resets | reset pinned inactive, the guard dropped | with `--reset rst_ni=low`: the same pin, the same verdicts; the formula shows the guard with `true` for `rst_ni` |
| `default disable iff (!rst_ni);` (0.5.12 and before) | ignored; the reset was pinned by the structural detection, so the usual case gave the same verdict by another route | read; with the reset declared, the same verdict |
| `disable iff (flush_i)`, a signal that is no reset | `flush_i` pinned to 0 for the whole run: `gated_resets: ["flush_i=0"]`, a HOLDS that covered only the runs with no flush, and the design's real reset left free | a guard at every cycle; `flush_i` free; the design's reset held when declared. A row that was HOLDS can become VIOLATED: that violation is real |
| `disable iff (!rst_ni \|\| flush_i)` beside a property whose disable was `flush_i` alone | skipped: "predicate references unknown register/signal `flush_i`" (the other property's pin removed the input) | checked |
| `disable iff (!clear_b)`, a reset whose name is not reset-like | `clear_b` pinned to 1 and the start state taken from it | declare it, `--reset clear_b=low`, and the model is the old one |
| a design with two reset-like inputs (`rst_ni`, `sw_rst_i`) whose properties say `disable iff (!rst_ni)` | only `rst_ni` held: a property could be VIOLATED through the software reset | you choose: `--reset rst_ni=low` holds `rst_ni` alone, as before; adding `--reset sw_rst_i=high` holds both |
| a `cover` under a disable, either form | reached wherever the disable was reachable | reached only on a run where the body is seen while not disabled; a cover whose sequence cannot be guarded that way (a cycle with no condition of its own, `a ##1 b ##2 c`) is listed as unsupported with what to write instead |
| `disable iff (rst_ni)` on an active-low reset (wrong polarity), inline | `rst_ni` pinned to 0, the design held in reset, `reset-gated (pinned inactive): rst_ni=0`, no caveat | with `--reset rst_ni=low`: `rst_ni` pinned to 1, the property disabled at every cycle (an assert HOLDS with nothing examined, a cover is unreachable), and the `disable-iff-never-enabled` caveat; the same for a compound such as `rst_ni \|\| flush_i` |
| the same as `default disable iff (rst_ni);` | the default was ignored and the assertion checked on the running design | as the inline form |
| an assertion in a module instantiated under a scope with a default | no disable | no disable: a default does not reach into an instance |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | every run on a design with a reset, until the reset is declared; then verdicts on checkers that use `default disable iff`, on properties disabled by a signal that is not a reset, and on covers under a disable; formula strings; one new note kind; a new flag | pass `--reset` (API `resets`) on every call for a design with a reset, and drop `--no-gate-reset` where it is passed. Re-run recorded verdicts. Treat `disable-iff-never-enabled` as a reason to stop: the checker's polarity is almost certainly wrong. Do not match on formula text |
| **monono** | the same | the same. A recorded all-green run of a checker with a wrong-polarity disable was a run on a design held in reset; it now carries the caveat |
| **mununu-ui** | the SVA runner sends `gate_reset` and no `resets`: its runs now leave the reset free | send `resets` (a field for the reset's name and active level) and stop sending `gate_reset` |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1281 (found preparing teaching material on a FIFO checker; rechecked on the released 0.5.12 on 2026-12-15) and #1339 (found in the cross-host review of the first fix; reproduced on the released 0.5.12 the same day, the table is in the issue).
- **Class:** `disable-iff-reading` in [`docs/defect-classes.md`](../defect-classes.md), which states the rule: the practice of the established formal tools, where the user declares the reset and a `disable iff` is part of the property. The general guideline is in [`docs/policies/fix-the-class.md`](../policies/fix-the-class.md) ("Established practice first").
- **Tests:** `x1281_a_default_disable_iff_governs_the_assertions_of_its_scope_and_no_other` (eight placements of an assertion relative to a default), `x1281_the_default_and_the_inline_form_of_a_disable_translate_alike`, `x1281_a_kept_disable_excuses_an_assert_and_withholds_a_cover`, `x1281_a_cover_of_a_sequence_under_a_kept_disable_guards_every_cycle`, `x1281_a_disable_inside_the_property_keeps_the_default_out`, `x1339_a_disable_true_under_the_pinned_reset_is_noted`, `x1339_a_formula_reads_a_pinned_reset_at_its_value`, `x1339_a_declared_reset_is_parsed_and_must_be_an_input`, and in the `mununu-sva` image `e2e_x1281_the_default_and_the_inline_disable_give_one_verdict`, `e2e_x1339_a_disable_over_a_signal_that_is_no_reset_is_a_guard_and_not_a_pin`, `e2e_x1339_the_declared_resets_and_no_others_are_held_inactive` and `e2e_x1339_an_undeclared_reset_is_a_free_input_on_every_engine`.
- **Measured:** the shape slang gives a default was read off its AST dump for the issue's reproducer and for a design with the eight placements (slang 11.0, and slang 12.1 in the image, 2026-12-15): a scope member of kind `defaultDisable`, written after the scope's assertions and folded into none of them. The image sweep on the head is quoted in the pull request.

## Not covered here

- The clock a `default clocking` gives an assertion: not read, as before (one model step is one edge of the design's clock).
- A `default disable iff` declared in a checker, an interface or a program: not examined.
- A reset that is not declared is not held, and a wrong-polarity disable over it gets no caveat: there is nothing to compare the disable with.
- The other verbs that take a reset from the design's structure (`btor2 check-fsm`, the CDC lint, `verify-recoverability`'s reset partition) are unchanged; they are listed in the pull request.
- A reset sequence longer than one asserted cycle, and a reset that is not a top-level input, cannot be declared.
- The reported formula is not simplified after the pinned reset's value is put in it.

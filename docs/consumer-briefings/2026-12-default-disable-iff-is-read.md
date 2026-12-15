# Consumer briefing: a `default disable iff` is read, a `disable iff` is never a pin, and a cover is not reached by its disable (2026-12)

> Source of truth: [`scope_default_disable`](../../crates/mununu-core/src/adapter/slang/translate.rs), [`property_body_as`](../../crates/mununu-core/src/adapter/slang/translate.rs), [`pinned_values_read_by`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`disable_never_enabled_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI + API (`sv verify-auto`, `POST /api/v1/sv/verify-auto`, and every verb that reads a design's own SystemVerilog assertions)

**Audience:** anyone who verifies SystemVerilog assertions written under a `disable iff` or a `default disable iff`, who writes `cover` properties under one, or who reads the formulas, the `gated_resets` or the notes of an `sv verify-auto` report.

## TL;DR

- **Verdicts change**, for four shapes. All four were wrong before.
  1. **`default disable iff (c);` was not read at all.** slang reports it as a declaration of its scope, not inside the assertions it governs, and nothing read it. Every assertion under one was checked with no disable. It is now applied to every concurrent assertion of the declaring scope and of the generate blocks nested in it that has no `disable iff` of its own (IEEE 1800-2017 §16.15), exactly as the inline form is.
  2. **A `disable iff` over one 1-bit signal was taken for a reset and pinned.** Under reset gating (the default) the guard was dropped and the signal held, for the whole run, at the value that enables the property. For a signal that is not a reset (`disable iff (flush_i)`) every run on which it rises was missing, and a HOLDS could be wrong (mununu#1339, reproduced on 0.5.12). **A `disable iff` is now always a guard at every cycle and never the source of a pin.** Reset gating pins only the resets the design itself shows: an input with a reset-like name that drives a register's reset.
  3. **A `cover` under a kept disable** was read as "some run reaches the disable **or** the body", so it was reached wherever the disable was. It is now "some run reaches the body while not disabled".
  4. **A wrong-polarity disable** (`disable iff (rst_ni)` on an active-low reset) used to hold the design in reset for the whole run, silently. The reset is now pinned inactive like any other, the disable is true at every cycle, the property is never checked, and the report says so with a `disable-iff-never-enabled` soundness caveat, to which the notes that say a verdict transfers to the RTL defer.
- **Reported formulas change.** A property under `disable iff (!rst_ni)` used to be reported without its disable. It now carries the guard, with the pinned reset's value in place of its name: `nu X. (((!(((!((!(true)))) && q_o)))) && [] X)`. Do not compare formula strings with recorded ones.
- **`gated_resets` can change.** It lists only resets found in the design's structure. A signal named by a `disable iff` and not found there is no longer listed (and no longer pinned).
- **No JSON shape changes.** One new note `kind`, `disable-iff-never-enabled` (`level`: soundness caveat, `items`: the pinned `name=value` pairs the disables read). The `reset-gating` note's detail is reworded. The description of `diagnostics.gated_resets` in the response schema is reworded (a description only).

## What you will see

| design and property | before | now |
|---|---|---|
| `disable iff (!rst_ni)`, inline or as the default, on a design whose registers `rst_ni` resets | reset pinned inactive, the guard dropped | the same pin, the same verdicts; the formula shows the guard with `true` for `rst_ni` |
| `default disable iff (!rst_ni);` (0.5.12 and before) | ignored; the reset was pinned by the structural detection, so the usual case gave the same verdict by another route | read; the same verdict |
| `disable iff (flush_i)`, a signal that is no reset | `flush_i` pinned to 0 for the whole run: `gated_resets: ["flush_i=0"]`, a HOLDS that covered only the runs with no flush, and the design's real reset left free | a guard at every cycle; `flush_i` free; the design's reset pinned as usual. A row that was HOLDS can become VIOLATED: that violation is real |
| `disable iff (!rst_ni \|\| flush_i)` beside a property whose disable was `flush_i` alone | skipped: "predicate references unknown register/signal `flush_i`" (the other property's pin removed the input) | checked |
| `disable iff (!clear_b)` where the structural detection finds no reset (the name is not reset-like, or the signal resets no register directly) | `clear_b` pinned to 1 | not pinned: the property is guarded and `clear_b` is free. Safety verdicts are for more runs than before. A liveness row can become VIOLATED by a run that stays in reset; tie the input with `--pin clear_b=1` to get the old model |
| a `cover` under a disable, either form | reached wherever the disable was reachable | reached only on a run where the body is seen while not disabled; a cover whose sequence cannot be guarded that way is listed as unsupported with the reason |
| `disable iff (rst_ni)` on an active-low reset (wrong polarity), inline | `rst_ni` pinned to 0, the design held in reset, `reset-gated (pinned inactive): rst_ni=0`, no caveat | `rst_ni` pinned to 1, the property disabled at every cycle (an assert HOLDS with nothing examined, a cover is unreachable), and the `disable-iff-never-enabled` caveat |
| the same as `default disable iff (rst_ni);` | the default was ignored and the assertion checked on the running design | as the inline form |
| an assertion in a module instantiated under a scope with a default | no disable | no disable: a default does not reach into an instance |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts on checkers that use `default disable iff`, on properties disabled by a signal that is not a reset, and on covers under a disable; formula strings; one new note kind | re-run recorded verdicts for designs with any `disable iff`. Treat `disable-iff-never-enabled` as a reason to stop: the checker's polarity is almost certainly wrong. Do not match on formula text |
| **monono** | the same | the same. A recorded all-green run of a checker with a wrong-polarity disable was a run on a design held in reset; it now carries the caveat |
| **mununu-ui** | the SVA panel shows formulas and notes as the API returns them; one new kind | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1281 (found preparing teaching material on a FIFO checker; rechecked on the released 0.5.12 on 2026-12-15) and #1339 (found in the cross-host review of the first fix; reproduced on the released 0.5.12 the same day, the table is in the issue).
- **Class:** `disable-iff-reading` in [`docs/defect-classes.md`](../defect-classes.md), which states the rule.
- **Tests:** `x1281_a_default_disable_iff_governs_the_assertions_of_its_scope_and_no_other` (eight placements of an assertion relative to a default), `x1281_the_default_and_the_inline_form_of_a_disable_translate_alike`, `x1281_a_kept_disable_excuses_an_assert_and_withholds_a_cover`, `x1281_a_cover_of_a_sequence_under_a_kept_disable_guards_every_cycle`, `x1281_a_disable_inside_the_property_keeps_the_default_out`, `x1339_a_disable_true_under_the_pinned_reset_is_noted`, `x1339_a_formula_reads_a_pinned_reset_at_its_value`, and in the `mununu-sva` image `e2e_x1281_the_default_and_the_inline_disable_give_one_verdict` and `e2e_x1339_a_disable_over_a_signal_that_is_no_reset_is_a_guard_and_not_a_pin`.
- **Measured:** the shape slang gives a default was read off its AST dump for the issue's reproducer and for a design with the eight placements (slang 11.0, and slang 12.1 in the image, 2026-12-15): a scope member of kind `defaultDisable`, written after the scope's assertions and folded into none of them. The image sweep on the head is quoted in the pull request.

## Not covered here

- The clock a `default clocking` gives an assertion: not read, as before (one model step is one edge of the design's clock).
- A `default disable iff` declared in a checker, an interface or a program: not examined.
- A reset the structural detection does not find is not pinned, and a wrong-polarity disable over it gets no caveat: there is nothing to compare the disable with.
- The reported formula is not simplified after the pinned reset's value is put in it.

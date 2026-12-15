# Consumer briefing: a `default disable iff` is read, a cover under a kept disable is not reached by the disable, and a disable that holds the design in reset is said (2026-12)

> Source of truth: [`scope_default_disable`](../../crates/mununu-core/src/adapter/slang/translate.rs), [`property_body_as`](../../crates/mununu-core/src/adapter/slang/translate.rs) and [`disable_holds_reset_note`](../../crates/mununu-core/src/adapter/slang/verify_auto_text.rs) — surface: CLI + API (`sv verify-auto`, `POST /api/v1/sv/verify-auto`, and every verb that reads a design's own SystemVerilog assertions)

**Audience:** anyone who verifies SystemVerilog assertions written under a `default disable iff`, who writes `cover` properties under a `disable iff` with a compound condition, or who gates on the notes of an `sv verify-auto` report.

## TL;DR

- **Verdicts change**, for three shapes. All three were wrong before.
  1. **`default disable iff (c);` was not read at all.** slang reports it as a declaration of its scope, not inside the assertions it governs, and nothing read it. Every assertion under one was checked with no disable. It is now applied to every concurrent assertion of the declaring scope and of the generate blocks nested in it that has no `disable iff` of its own (IEEE 1800-2017 §16.15), exactly as the inline form is.
  2. **A `cover` under a disable that reset gating does not drop** (a compound condition such as `!rst_ni || flush_i`, or any condition with gating off) was read as "some run reaches the disable **or** the body", so it was reached wherever the disable was. It is now "some run reaches the body while not disabled".
  3. **A disable whose enabled value keeps the design in reset** (a wrong-polarity condition: `disable iff (rst_ni)` on an active-low reset) was verified silently on a design held in reset, and the report called the pinned value "inactive". The verdicts are unchanged, since that is what the property as written asks, and the report now carries a `disable-iff-holds-reset` soundness caveat, which the notes that say a verdict transfers to the RTL now point to.
- **No JSON shape changes.** One new note `kind`, `disable-iff-holds-reset` (`level`: soundness caveat, `items`: the pinned `name=value` pairs). The `reset-gating` note's summary and detail, and the CLI's `reset-gated` line, change their words when that caveat is present. The description of `diagnostics.gated_resets` in the response schema is reworded (a description only).

## What you will see

| design and property | before | now |
|---|---|---|
| `default disable iff (!rst_ni);` and an assertion with no disable of its own, on a design whose reset mux the lift recognises | the reset was pinned inactive by the structural detection, so the usual case gave the same verdict by another route | the same verdict; the reset is recorded from the disable, as for the inline form |
| the same default, on a design where the structural detection finds no reset (a synchronous reset the lift does not recognise as one, a reset reaching no register directly) | the assertion was checked with the reset free: a spurious VIOLATED during reset was possible | checked out of reset |
| `default disable iff (flush_i);`, a condition that is not the reset | the disable was ignored: a spurious VIOLATED at a cycle the standard disables | `flush_i` is pinned to 0 for the whole run, as the inline form does. **That is narrower than the standard**: runs on which `flush_i` rises and falls again are not checked, so a HOLDS there is not a proof (see "Not covered here") |
| `default disable iff (!rst_ni \|\| flush_i);`, an `assert` | checked with no disable | guarded at every cycle, as the inline form (`(D \|\| body)`) |
| a `cover` under a kept disable, either form | reached wherever the disable was reachable: a HOLDS that showed nothing | reached only on a run where the body is seen while not disabled; a cover whose body cannot be guarded that way is listed as unsupported with the reason |
| `default disable iff (rst_ni);` on an active-low reset (wrong polarity) | the default was ignored, the reset pinned to 1 by the structural detection, and the design verified while running: `a_low: assert property (!q_o)` VIOLATED, although the standard disables it at every cycle where `rst_ni` is 1 | as the inline form: `rst_ni` pinned to 0, the design held in reset, the assertion HOLDS, a cover that needs the design to run is unreachable, and the `disable-iff-holds-reset` caveat says so |
| `disable iff (rst_ni)` inline, wrong polarity | the same verdicts as now, with no caveat and the line `reset-gated (pinned inactive): rst_ni=0` | the caveat, and the line `reset-gated: rst_ni=0 (held ACTIVE by the disable iff: rst_ni=0 — see the disable-iff-holds-reset note)` |
| an assertion in a module instantiated under a scope with a default | no disable | no disable: a default does not reach into an instance |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | verdicts on checkers that use `default disable iff`, and on covers under a compound disable; one new note kind | re-run recorded verdicts for designs whose checkers use `default disable iff` or a cover under a compound `disable iff`. Treat `disable-iff-holds-reset` as a reason to stop: the checker's polarity is almost certainly wrong |
| **monono** | the same | the same. A recorded all-green run of a checker with a wrong-polarity disable was a run on a design held in reset; it now carries the caveat |
| **mununu-ui** | the SVA panel shows notes as the API returns them; one new kind | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1281 (found preparing teaching material on a FIFO checker; rechecked on the released 0.5.12 on 2026-12-15).
- **Class:** `disable-iff-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1281_a_default_disable_iff_governs_the_assertions_of_its_scope_and_no_other` (the reproducer at the translator: eight placements of an assertion relative to a default), `x1281_the_default_and_the_inline_form_of_a_disable_translate_alike`, `x1281_a_kept_disable_excuses_an_assert_and_withholds_a_cover`, `x1281_a_disable_inside_the_property_keeps_the_default_out`, `x1281_a_disable_that_holds_the_design_in_reset_is_noted`, and `e2e_x1281_the_default_and_the_inline_disable_give_one_verdict` (the issue's design on the real lift, in the `mununu-sva` image).
- **Measured:** the shape slang gives a default was read off its AST dump for the issue's reproducer and for a design with the eight placements (slang 11.0, 2026-12-15): the default is a scope member of kind `defaultDisable`, written after the scope's assertions and folded into none of them. The image sweep on the head is quoted in the pull request.

## Not covered here

- **A single 1-bit disable condition that is not the design's reset** (`disable iff (flush_i)`) is taken for a reset and pinned for the whole run under reset gating. This was already so for the inline form and now holds for the default form too. A HOLDS of an `assert` under such a disable covers only the runs on which the signal never rises. Until that is fixed, write the disable with the design's reset in it (`!rst_ni || flush_i`): a compound condition is kept as a guard at every cycle. Or pass `--no-gate-reset` to `sv verify-auto`, which keeps every disable as a guard.

- The clock a `default clocking` gives an assertion: not read, as before (one model step is one edge of the design's clock).
- A `default disable iff` declared in a checker, an interface or a program: not examined.
- A check that the disable condition's polarity matches the design's reset when the structural detection finds no reset in the design: there is then nothing to compare with, and no caveat.

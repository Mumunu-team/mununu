# Consumer briefing: a `--pin` or `--partition` value its input cannot hold is refused, and a verdict the transfer check cannot read is withheld (2026-12)

> Source of truth: [`values_wider_than_their_input`](../../crates/mununu-core/src/adapter/btor2/pin.rs) and [`withhold_violated_over_free_leaves`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API (the pins, the withheld verdict); CLI+API+UI (the Promela import)

**Audience:** anyone who passes `--pin` / `--partition` (API `pins` / `partitions`), or who scripts `sv verify-auto`, or who imports Promela.

## TL;DR

- **A value wider than its input is an error.** `--pin en_i=2` on a 1-bit `en_i` answers "--pin (API `pins`): a value does not fit the input it is for: `en_i=2` needs 2 bits and `en_i` has 1 (its largest value is 1)". Before, the design was decided at the low bits of the number (`en_i = 0`) and the report said 2.
- **It applies to** `btor2 verify-recoverability`, `sv verify-recoverability`, `sv verify-liveness` and `sv verify-auto`.
- **A verdict from an earlier run with such a value was about another configuration.** Run it again with the value you meant.
- **`sv verify-auto` withholds a verdict its last check cannot read.** That check shows a verdict does not rest on a value the hardware never takes. When it could not parse the model or the formula it let the verdict through; the row is now `unknown` with the reason, and asks for a report. No design is known to reach it.
- **A Promela integer mununu cannot hold is refused.** An integer literal past 64 bits was read as 0, so the model compared or assigned another number than the source; the import now says which literal it is.
- **A sidecar `type_name` whose typedef cannot be listed is left alone, with a line that says why.** Three cases: an enum with no width or one wider than 16 bits, a range too large to read, and a value that is a parameter. The first listed every encoding of the type (2^32 for an enum with no width) and could take the machine's memory, even when no signal named that typedef.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | the new refusal | correct any pin whose value does not fit its input |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Origin:** the standing review list, #966 (which stays open for its remaining items).
- **Class:** `value-past-the-width` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x966_a_value_the_input_cannot_hold_is_refused`, `x966_a_value_is_judged_against_the_width_of_its_input`, `x966_a_verdict_the_transfer_check_cannot_read_is_withheld`, `x966_an_integer_that_does_not_fit_is_refused_not_read_as_zero`, `x966_a_typedef_that_cannot_be_listed_says_why`, `x966_a_typedef_that_is_not_usable_is_in_the_summary`.
- **Measured:** the end-to-end sweep in the `mununu-sva` image: 157 passed, 0 failed, 0 crashed, on d9e02dc7.

## Not covered here

- **A constant in a property** that does not fit its signal was settled earlier: see [the briefing on out-of-range constants](2026-11-out-of-range-constant-fold.md).

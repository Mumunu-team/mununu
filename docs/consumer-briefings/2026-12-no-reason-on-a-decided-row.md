# Consumer briefing: a decided `sv verify-auto` row carries no `bottom_reason` (2026-12)

> Source of truth: [`clear_bottom_reason_of_decided_rows`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API

**Audience:** anyone who reads `properties[].bottom_reason` of an `sv verify-auto` report, or gates on a row's verdict.

## TL;DR

- **A `holds` or a `violated` row no longer carries a `bottom_reason`.** When one engine abstained on a row (for example on `MUNUNU_PROPERTY_BUDGET_MS`) and a later engine or the rescue decided it, the report kept the first engine's reason (`budget-expired`) under the definite verdict, on the CLI (JSON and text) and in the HTTP response.
- **Such a row is now part of the report's contradiction check.** That check withholds two definite verdicts that cannot both be right, and it read only rows with no reason, so a row with a leftover reason was not compared. A report can therefore show two rows as `unknown` with `bottom_reason: report-self-contradiction` where it showed two definite verdicts. No design on which this happens is known.
- The `time-budget-exceeded` note that says which engine stopped on the row stays.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a decided row has no `bottom_reason` key, in the CLI's `--json` and in the HTTP response | none, unless you read the key on a decided row |
| **monono** | the same; the text report prints no `bottom-reason` line under a definite verdict | the same |
| **mununu-ui** | none: it has no view of this report | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1380, found while re-measuring #1161 on `main` (2026-12-23).
- **Class:** `reason-on-a-decided-row` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `a_decided_row_ships_no_bottom_reason_and_an_undecided_one_keeps_it`, `a_decided_row_that_carried_a_members_reason_is_still_checked_for_contradiction`.
- **Measured:** the reproducer of #1161 in `mununu-sva` with a 60 s property budget: before, `VIOLATED` and `HOLDS` rows with `bottom-reason [budget-expired]` under them; after, none.
- **Image-sweep:** 144 passed, 0 failed, 0 CRASHED — head 73e0f9b2

## Not covered here

- A `skipped` row keeps what it carries.
- #1161 itself (the run's length against the property budget) is recorded on that issue.

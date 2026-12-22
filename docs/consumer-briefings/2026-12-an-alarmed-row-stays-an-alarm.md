# Consumer briefing: a row with an engine-contradiction alarm keeps it (2026-12)

> Source of truth: [`merge_portfolio_reports`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs) and [`decided_rows`](../../crates/mununu-core/src/planner/mod.rs) — surface: CLI+API — `sv verify-auto` under the default portfolio, and `sv mutate`, which runs it per mutant

**Audience:** anyone who reads `outcome` and `bottom_reason` of an `sv verify-auto` row.

## TL;DR

- **A verdict changes, on rows that carried an alarm.** A portfolio member can withhold its own row as an engine contradiction: it found `violated`, its path search proved the same target unreachable, and the row became `unknown` with `bottom_reason.kind = "engine-contradiction"`. Until now the next member ran that row, and its verdict shipped: the report could say `outcome: "holds"` beside a `bottom_reason` that called the row a soundness alarm. On the design this was found on, the `holds` was false.
- **Now the alarm is the row's verdict for the run.** The row is `unknown`, its `bottom_reason` is the alarm, it has no counterexample and no `decided_by`. A later member does not run it, the re-plan's rescue does not run it, and a verdict another member did return is named in the alarm's detail as not adopted.
- **How to recognise an affected row in an older report:** `bottom_reason.kind == "engine-contradiction"` on a row whose `outcome` is `holds` or `violated`. Treat such a row as undecided.
- No field, flag or schema changes.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a row that used to read `holds` or `violated` beside an `engine-contradiction` reason now reads `unknown` | re-run any design whose stored report has such a row; report the design, an alarm is a mununu defect |
| **monono** | the same | the same |
| **mununu-ui** | none (the panel shows `outcome` and the reason as given) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and a verdict changes. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Yes, where they pin a mununu version. | The same binary. |

## Provenance

- **Fixes:** #1368, found while measuring #1346 (the design that raised the alarm; its own fix is separate).
- **Class:** `alarm-is-final` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1368_a_row_one_member_alarmed_on_stays_an_alarm_in_the_merge`, `x1368_decided_rows_lists_an_alarmed_row`, `x1368_replan_merged_leaves_an_alarmed_row_alone`.
- **Image-sweep:** 142 passed, 0 failed, 0 CRASHED — head 5f01db39 (`make e2e` in `mununu-sva`, `main` merged in)

## Not covered here

- Why the two engines disagreed on that design: #1346.
- In sequential mode a later member no longer runs an alarmed row, so the report does not say what it would have returned. The parallel portfolio still runs every member, and names the verdicts it did not adopt.

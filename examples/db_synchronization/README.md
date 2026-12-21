# Shared database state: CTXDSL models and their PostgreSQL mapping

> Source of truth: [`context_eval`](../../crates/mununu-cli/src/main.rs#L8831) (`mununu context eval`; the same evaluation is `POST /api/v1/context/eval`, [route](../../crates/mununu-core/src/api/server.rs#L289)) — surface: CLI+API

Worked examples for [`docs/ctxdsl-postgresql-synchronization.md`](../../docs/ctxdsl-postgresql-synchronization.md),
which gives the criteria, the CTXDSL → PostgreSQL mapping table and the properties these files use.
Each file opens with a comment block giving the SQL it corresponds to.

The setting, described generically: a web application whose web server and background worker are
separate processes and, in production, several containers, sharing one PostgreSQL database. Two
people saving the same record, two scheduled checks tripping the same record, a cancel racing a
worker's claim, a cancel arriving during a job's last step: each is a check-then-write on a shared
row. No in-process mutex spans two processes, so none of them is protected by one; a database row
lock or a single conditional `UPDATE` is.

**What the verdicts mean.** mununu verifies each *model*. That a verdict carries over to the
database rests on the mapping stated in each file's header and in the guide's table — it is
argued, not proven, and the guide lists what the models leave out.

| file | what it models | expected |
|---|---|---|
| [`a_lost_update_no_lock.ctxdsl`](a_lost_update_no_lock.ctxdsl) | read, compute, blind `UPDATE`, no lock | `no_lost_update` **violated**, with the schedule |
| [`b_row_lock.ctxdsl`](b_row_lock.ctxdsl) | `SELECT … FOR UPDATE` held to `COMMIT` / `ROLLBACK` | no lost update, mutual exclusion, no deadlock: hold |
| [`b2_row_lock_nowait.ctxdsl`](b2_row_lock_nowait.ctxdsl) | `FOR UPDATE NOWAIT`: refused instead of waiting | as (b); the refusal only while the other holds the lock |
| [`c_conditional_update.ctxdsl`](c_conditional_update.ctxdsl) | `UPDATE … WHERE version = $seen`, row count checked | no lost update; the loser is refused: hold |
| [`d_lock_order_opposite.ctxdsl`](d_lock_order_opposite.ctxdsl) | two row locks taken in opposite orders | `no_deadlock` **violated**, with the path |
| [`d_lock_order_fixed.ctxdsl`](d_lock_order_fixed.ctxdsl) | the same two locks in one global order | `no_deadlock` holds |
| [`e_cancel_vs_claim.ctxdsl`](e_cancel_vs_claim.ctxdsl) | cancel vs a worker's claim and last step, each a conditional `UPDATE` | exactly one winner, the other told: holds |

## How to run them

Every command below was run with the released **mununu 0.5.12** (`mununu --version` →
`mununu 0.5.12 (e057ca6)`) on 2026-12-19, from this directory:

```bash
mununu context eval <file> --automaton <Sys|SysFair> --formula <name>
mununu context eval <file> --automaton Sys --sanity      # deadlocks with a path, dead labels
```

`Sys` is the composition over every interleaving; `SysFair` is the same members with
`fairness weak;`, used only by the `ltl` liveness formulas. The tool reports `holds` when every
initial state satisfies the formula and `violated` otherwise; a `violated` verdict exits non-zero
unless `--fail-on none` is passed. For a reachability formula (`mu X . (target || (<> X))`),
`holds` means *the target is reachable* — these are the non-vacuity checks.

## Validation, mununu 0.5.12, 2026-12-19

`initial` is the count of initial states satisfying the formula; every model has one initial state.

| file | formula | over | verdict | initial | states |
|---|---|---|---|---|---|
| a | `no_lost_update` | Sys | **violated** | 0/1 | 12 |
| a | `both_done_reachable` (non-vacuity) | Sys | holds | 1/1 | 12 |
| a | `lost_update_reachable` | Sys | holds | 1/1 | 12 |
| a | `lost_update_trace` (the schedule, below) | Sys | holds | 1/1 | 12 |
| a | `no_deadlock` | Sys | holds | 1/1 | 12 |
| b | `no_lost_update` | Sys | holds | 1/1 | 21 |
| b | `row_counts_commits` | Sys | holds | 1/1 | 21 |
| b | `mutual_exclusion` | Sys | holds | 1/1 | 21 |
| b | `no_deadlock` | Sys | holds | 1/1 | 21 |
| b | `both_finish_any_schedule` | Sys | **violated** (starvation, see below) | 0/1 | 21 |
| b | `both_finish_fair` | SysFair | holds | 1/1 | 21 |
| b | `lock_released_fair` | SysFair | holds | 1/1 | 21 |
| b | `both_committed_reachable` (non-vacuity) | Sys | holds | 1/1 | 21 |
| b | `one_rolled_back_reachable` (non-vacuity) | Sys | holds | 1/1 | 21 |
| b | `both_rolled_back_reachable` (non-vacuity) | Sys | holds | 1/1 | 21 |
| b | `both_in_tx_reachable` (dual of mutual exclusion; expected false) | Sys | violated | 0/1 | 21 |
| b2 | `no_lost_update` | Sys | holds | 1/1 | 29 |
| b2 | `row_counts_commits` | Sys | holds | 1/1 | 29 |
| b2 | `mutual_exclusion` | Sys | holds | 1/1 | 29 |
| b2 | `no_deadlock` | Sys | holds | 1/1 | 29 |
| b2 | `busy_only_while_held` | Sys | holds | 1/1 | 29 |
| b2 | `both_finish_fair` | SysFair | holds | 1/1 | 29 |
| b2 | `a_busy_reachable` (non-vacuity) | Sys | holds | 1/1 | 29 |
| c | `no_lost_update` | Sys | holds | 1/1 | 13 |
| c | `outcome_matches_row` | Sys | holds | 1/1 | 13 |
| c | `no_deadlock` | Sys | holds | 1/1 | 13 |
| c | `both_decided_fair` | SysFair | holds | 1/1 | 13 |
| c | `a_loses_reachable` (non-vacuity) | Sys | holds | 1/1 | 13 |
| c | `both_saved_reachable` (non-vacuity) | Sys | holds | 1/1 | 13 |
| c | `both_refused_reachable` (expected false) | Sys | violated | 0/1 | 13 |
| d opposite | `no_deadlock` | Sys | **violated** | 0/1 | 13 |
| d opposite | `circular_wait_reachable` | Sys | holds | 1/1 | 13 |
| d opposite | `both_commit_fair` (see the caveat below) | SysFair | holds | 1/1 | 13 |
| d opposite | `both_committed_reachable` (non-vacuity) | Sys | holds | 1/1 | 13 |
| d fixed | `no_deadlock` | Sys | holds | 1/1 | 12 |
| d fixed | `circular_wait_reachable` (expected false) | Sys | violated | 0/1 | 12 |
| d fixed | `both_commit_fair` | SysFair | holds | 1/1 | 12 |
| d fixed | `both_committed_reachable` (non-vacuity) | Sys | holds | 1/1 | 12 |
| e | `cancel_and_done_exclusive` | Sys | holds | 1/1 | 10 |
| e | `one_winner` | Sys | holds | 1/1 | 10 |
| e | `outcome_matches_row` | Sys | holds | 1/1 | 10 |
| e | `no_deadlock` | Sys | holds | 1/1 | 10 |
| e | `both_decided_fair` | SysFair | holds | 1/1 | 10 |
| e | `cancel_before_claim_reachable` (non-vacuity) | Sys | holds | 1/1 | 10 |
| e | `cancel_during_last_step_reachable` (non-vacuity) | Sys | holds | 1/1 | 10 |
| e | `cancel_too_late_reachable` (non-vacuity) | Sys | holds | 1/1 | 10 |

`--sanity` on `Sys`: clean for a, b, b2, d fixed and e. For c it lists `a_stale1` and `b_stale1`
as labels that never fire — with two requests, a read of version 1 can only follow the other's
save (the file's header says why they are kept). For d opposite it prints the deadlock and its path:

```
$ mununu context eval d_lock_order_opposite.ctxdsl --automaton Sys --sanity
Sanity of 'Sys' (13 reachable states):
  deadlock: L1_HeldA|L2_HeldB|A_HasFirst|B_HasFirst  (path: L1_Free|L2_Free|A_Idle|B_Idle -a_lock1-> L1_HeldA|L2_Free|A_HasFirst|B_Idle -b_lock2-> L1_HeldA|L2_HeldB|A_HasFirst|B_HasFirst)
```

### The lost update in (a), as a schedule

`context eval` reports which states satisfy a formula, not a path. The schedule below is checked
by the tool all the same: `lost_update_trace` is a chain of labelled diamonds that holds at the
initial state only if exactly this sequence of statements is possible and ends with both requests
done and the row at 1 (changing its last step to `b_write2` makes it `violated`):

```
$ mununu context eval a_lost_update_no_lock.ctxdsl --automaton Sys --formula lost_update_trace
Formula 'lost_update_trace' over automaton 'Sys':
  States satisfying: 1/12
    A_Idle|B_Idle|V0
  Initial states satisfying: 1/1
```

| step | statement | state after (A \| B \| row) |
|---|---|---|
| 0 | | `A_Idle\|B_Idle\|V0` |
| 1 | A: `SELECT edits` → 0 (`a_read0`) | `A_Saw0\|B_Idle\|V0` |
| 2 | B: `SELECT edits` → 0 (`b_read0`) | `A_Saw0\|B_Saw0\|V0` |
| 3 | A: `UPDATE … SET edits = 1` (`a_write1`) | `A_Done\|B_Saw0\|V1` |
| 4 | B: `UPDATE … SET edits = 1` (`b_write1`) | `A_Done\|B_Done\|V1` — A's edit is lost |

This is a trace **of the model**. Reproducing it against a database is the test the guide's
§"From a counterexample to a deterministic test" describes.

### The two liveness caveats

- **`both_finish_any_schedule` is violated in (b)** over every interleaving because a scheduler
  may run one finished request's idle self-loop forever while the other, though able to move,
  never does. That is a property of the unfair scheduler, not of the lock: over `SysFair` the same
  formula holds.
- **`both_commit_fair` holds in (d) opposite**, where the deadlock is reachable. An `ltl` formula
  under `fairness weak;` quantifies over the fair *infinite* paths; the path into the deadlock is
  finite, so it is not one of them. A liveness verdict never stands in for `no_deadlock`.

### Controls: remove the mechanism, the verdict flips

Each was run on a scratch copy with the one-line change shown; the files here are unchanged.

| file | change | result |
|---|---|---|
| (a) vs (b) | no lock at all, reads and writes split | `no_lost_update` holds in (b), violated in (a) |
| (b) | the lock is not released on `ROLLBACK` (`HeldA -> Free on label a_commit;` only) | `lock_released_fair` and `both_finish_fair` violated; `no_deadlock` still holds — the waiting request is starved, not deadlocked, because the finished one keeps idling |
| (b2) | `a_busy` also offered when the lock is free (`Free -> Free on label a_busy;`) | `busy_only_while_held` violated |
| (d) | B locks in the same order as A | `no_deadlock` violated → holds |
| (e) | the last step is a blind `UPDATE … SET status = 'done'` (`Cancelled -> Done on label w_finish;` added) | `cancel_and_done_exclusive`, `one_winner`, `outcome_matches_row` violated |

## Coverage by the test suite

No test in `make ci` parses or evaluates every file under `examples/`; these models are checked
by the commands above, not by CI.

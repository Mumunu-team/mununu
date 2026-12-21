# Concurrent access to shared state: modelling it in CTXDSL, and the PostgreSQL it maps to

> Source of truth: [`context_eval`](../crates/mununu-cli/src/main.rs#L8831) (`mununu context eval`, and `POST /api/v1/context/eval` — [route](../crates/mununu-core/src/api/server.rs#L289)); the worked models in [`examples/db_synchronization/`](../examples/db_synchronization/README.md) — surface: CLI+API

This page is for a model of an application whose processes share a database: when the model needs
a synchronization mechanism, how to model it, which PostgreSQL construct each modelled mechanism
corresponds to, the properties that check it, and how a counterexample becomes a test.

The case that motivated it, described generically: a web application whose web server and
background worker are separate processes and, in production, several containers, sharing one
PostgreSQL database. "Two people save the same record", "two daily checks trip the same record",
"a cancel races a worker claiming a job" and "a cancel arrives during the job's last step" were
all the same defect: a **check-then-write race** on a row. An in-process mutex does not protect
any of them — the two contenders are not in one process. A database row lock, or a single
conditional `UPDATE`, does.

**What is claimed, and what is not.** mununu verifies the *model*. A verdict carries over to the
database only through the mapping of §2, under the conditions stated there; the mapping is
argued, not proven, and §3 lists what it leaves out. Every model and verdict on this page was
checked with the released **mununu 0.5.12** on 2026-12-19; the commands and the full table are in
[`examples/db_synchronization/README.md`](../examples/db_synchronization/README.md). Read
[`ctxdsl-modelling-guide.md`](ctxdsl-modelling-guide.md) first — its Part II §A, the atomic-action
trap, is the general form of §1 below.

---

## 1. Criteria: when a model needs a synchronization mechanism

> Concept: a CTXDSL step is atomic by definition; an implementation step is atomic only when one statement or one transaction makes it so.

**What a CTXDSL step is.** A transition fires as one step: its guard is read and its effects are
written with nothing in between (effects read the pre-state,
[modelling guide §2](ctxdsl-modelling-guide.md#2-effects-are-simultaneous-and-read-the-pre-state)).
Under composition, a label shared by several automata is one joint step of all of them: in
[`b_row_lock.ctxdsl`](../examples/db_synchronization/b_row_lock.ctxdsl) the label `a_lock_read0`
moves the client, takes the lock and reads the row at once. So **a transition whose guard reads
shared state and whose effect writes it is atomic in the model** — whatever it stands for in the
implementation.

**What an implementation step is.** In the application, the same "step" is usually a `SELECT`, some
application code, and an `UPDATE`, on a connection that another process's connection can
interleave with at every statement boundary. It is atomic only if

- it is **one SQL statement** (a single `UPDATE … WHERE …` is atomic at every isolation level), or
- it runs in **one transaction that holds a lock** on what it reads, from the read until `COMMIT`
  or `ROLLBACK`.

Autocommit, an ORM that commits per statement, or a transaction that reads without `FOR UPDATE`
gives neither.

**How to tell which steps must be atomic.** For each step of each process, ask three questions:

1. Does it **read** state another process can **write** — a row, a status column, a counter, the
   existence of a row?
2. Does it **decide** something from what it read — a value to write, whether to proceed, what to
   tell the user?
3. Can the other process act **between** that read and the write the decision leads to?

Three yeses make a check-then-write race, and the step needs a mechanism from §2. State that only
one process writes, or that lives in one process's memory, needs none — but "only one process"
must hold in production, where the web server and the worker each run as several containers.

**How to model the step that is not atomic.** Model what the implementation does, not what it
means to do: split the step into its statements, one transition each, and let the client's
*state* remember what it read. In
[`a_lost_update_no_lock.ctxdsl`](../examples/db_synchronization/a_lost_update_no_lock.ctxdsl)
the row is an automaton whose state is the value; a read is a self-loop of the row on a label
that carries the value read (`a_read0`, `a_read1`), synchronised with the client moving to
`A_Saw0` / `A_Saw1`; a write is a separate label from that client state. The asynchronous
composition then explores every interleaving of the two clients' statements, and the race is a
**property violation** — `no_lost_update` is violated — instead of a behaviour the model cannot
express. Two rules from the modelling guide apply with full force here:

- If the database can do anything between the start and the end of your label, the label is
  wrong ([Part II §A](ctxdsl-modelling-guide.md#a-the-atomic-action-trap)). One label for
  "read, decide, write" *defines the race out of the model*.
- Model **two** contenders ([Part II §B](ctxdsl-modelling-guide.md#b-n--1-is-not-an-abstraction-of-n--it-is-a-different-system)).
  With one, the question "who wins" cannot be stated.

**Which form to give the shared state.** The examples encode the row's value as the row
automaton's *state* (`V0`, `V1`, `V2`) and every read as a label per value. A synchronised label
carries no data, so a value one automaton reads from another has to be in a label or in a
state name; per-value labels keep it explicit. Keep the domain to the values the property needs
(the counter in (a)–(c) never exceeds 2 with two writers).

## 2. Mapping: CTXDSL construct → PostgreSQL

> Concept: each row pairs a modelled mechanism with the PostgreSQL construct whose behaviour it represents, and the conditions under which the pairing is faithful.

| In the model | In PostgreSQL | Faithful when | Example |
|---|---|---|---|
| **An atomic guarded transition** of the row: enabled only in the states its guard names, changing the state | One conditional `UPDATE … SET status = 'running' WHERE id = $1 AND status = 'queued'` (or `… AND version = $seen`), with the **affected-row count checked** | it is one statement; the `WHERE` names exactly the states the transition is enabled in; the application branches on the row count; the "row count 0" outcome is modelled too (next row) | (c), (e) |
| **The refusal** of that transition: a separate label the row offers in every state the guard excludes, leading the client to a refused state | Row count 0, turned into a reason the user or the log receives ("changed since you opened it", "already finished") | the application never treats 0 as success, and never retries silently | (c) `a_stale0`, (e) `u_cancel_refused` |
| **A lock automaton** (`Free`, `HeldA`, `HeldB`), acquire synchronised with the client's first step, release synchronised with **both** of its ends | `SELECT … FROM t WHERE id = $1 FOR UPDATE` in a transaction; the lock is held until `COMMIT` **or** `ROLLBACK` | every process that writes the row takes the lock first (a writer that skips it is not in the model); acquire and read are one statement, so one label; both transaction ends release, so both labels leave `HeldA`; the transaction stays on one connection | (b) |
| **Abort**: back to `Free` and the row restored to what the transaction read | `ROLLBACK`, explicit or after an error; the row's uncommitted writes vanish | the restored value is the one read under the lock (nobody else could write it); a lock automaton whose abort path does not release is a different, wrong model — the control in the examples README starves the other request | (b) `a_rollback0` |
| **A lock automaton with no row** to attach it to | `SELECT pg_advisory_xact_lock(<key>)` — released at transaction end | the key is derived the same way by every process (`pg_advisory_xact_lock(int4, int4)` takes a namespace and an id); the session-level `pg_advisory_lock` is not released by `COMMIT` and needs its own release in the model | — (same shape as (b)) |
| **Try-acquire with an alternative**: the lock offers a second label, enabled only while the other holds it, leading to a refused (or skip) state | `FOR UPDATE NOWAIT` (SQLSTATE `55P03`, lock_not_available), or `FOR UPDATE SKIP LOCKED` (the locked row is skipped) | the error or the skip is handled as the modelled alternative — reported, or the next row taken — and not retried in a loop the model does not have | (b2) |
| **Lock ordering**: every client acquires the lock automata in one global order | Rows locked in a fixed order, e.g. `SELECT … WHERE id = ANY($1) ORDER BY id FOR UPDATE`, or one statement per row in ascending id | every code path follows the order | (d) |
| **A deadlock** (a reachable state with no successor, clients waiting on each other) | PostgreSQL's deadlock detector aborts one transaction after `deadlock_timeout` with SQLSTATE `40P01` | read the model's deadlock as "one of these transactions will fail with an error" — the database does not hang; fix it by ordering, not by catching the error | (d) |
| **An asynchronous composition** of the clients, the row and the locks | Separate connections (processes, containers) whose statements interleave arbitrarily | each modelled statement is one statement; nothing else writes the row | all |
| **`fairness weak;`** on that composition | The assumption that a connection able to proceed eventually does | the lock queue and the scheduler serve waiting connections, and no timeout cuts them off (§3) | (b)–(e) |

## 3. What the models do not capture, and the abstraction direction

> Concept: what a verdict on these models says about the database, by property class.

**Not captured.**

- **Isolation anomalies beyond the modelled statements.** A model reads only through the
  statements it has. A plain `SELECT` inside a `REPEATABLE READ` transaction reads a snapshot, not
  the current row; a write that depends on rows it did not lock (write skew between two rows, two
  `INSERT`s of "the same" record that no unique constraint forbids) is a race the model sees only
  if those rows and reads are in it. Under `REPEATABLE READ` / `SERIALIZABLE`, a transaction that
  waited on a row another committed fails with SQLSTATE `40001` instead of re-reading — a refusal
  path to model as an abort. The examples assume `READ COMMITTED`, PostgreSQL's default.
- **The deadlock detector.** The model shows the deadlock; the database aborts one of the
  transactions (§2). To check what the user sees in that case, add an abort transition from the
  waiting states.
- **Timing.** No clock: `lock_timeout`, `statement_timeout`, `idle_in_transaction_session_timeout`,
  connection-pool limits and job timeouts are abort paths the models do not have. A liveness
  verdict is about the model without them.
- **Data.** The models carry only the values the property needs (§1).
- **Anything not modelled as a writer.** A migration, an admin script or a second code path that
  writes the row without the lock is outside the model; the lock mapping holds only if every
  writer takes it.

**The abstraction direction.** These are hand-written, 2-valued CTXDSL models, so CLAUDE.md
§"Soundness Guarantees" applies in its 2-valued form: only the lattice corners are sound.

- The asynchronous composition contains every interleaving of the modelled statements, so, *given
  the mapping*, the model **over-approximates** the schedules the database can produce at that
  granularity. A **safety** verdict that holds — no lost update, mutual exclusion, one winner —
  therefore transfers (safety + over-approximation). It does not cover what §3 leaves out.
- A **safety violation** names a schedule of the model. Whether the database can run it is
  checked by a test (§5), not assumed: the mapping may be wrong.
- **Liveness** — eventual release, every request decided — on an over-approximation is not sound
  in general, and the examples read it only under `fairness weak;`, an assumption about the
  scheduler and the lock queue, with the timeouts above absent. Treat a liveness verdict as
  "no structural reason it fails", not as a guarantee.

## 4. Properties, and how to write them

> Source of truth: the formulas of [`examples/db_synchronization/`](../examples/db_synchronization/README.md), evaluated by [`context_eval`](../crates/mununu-cli/src/main.rs#L8831) — surface: CLI+API

State names of the composed automata are atoms in formulas over the composition (`A_Done`, `V2`);
a misspelled one is refused at realization, naming the atoms that exist. All the safety shapes are
`nu X . (ok && ([] X))` — `ok` in every reachable state.

| Property | Class | Shape (from the examples) |
|---|---|---|
| **Mutual exclusion**: never both between read and end | safety | `nu X . (!((A_Saw0 \|\| … ) && (B_Saw0 \|\| … )) && ([] X))` — (b) `mutual_exclusion` |
| **No lost update**: once both committed, both edits are in the row | safety | `nu X . ((!(A_Committed && B_Committed) \|\| V2) && ([] X))` — (a), (b), (c) |
| **The row matches what each side was told** (the stronger form) | safety | one implication per pair of outcomes — (b) `row_counts_commits`, (c), (e) `outcome_matches_row` |
| **The loser is told**: once both ended, exactly one succeeded and the other is in its refused-with-reason state | safety | (e) `one_winner`; (b2) `busy_only_while_held` — the refusal is enabled only where the other holds the lock: `nu X . ((!(< labels = {a_busy} > true) \|\| HeldB) && … && ([] X))` |
| **Deadlock freedom** | safety | `nu X . ((<> true) && ([] X))`; give finished clients an idle self-loop, so the only states with no successor are real deadlocks. `context eval … --sanity` prints each reachable deadlock **with a path** — (d) |
| **Released eventually / decided eventually** | liveness | `ltl G (!Free -> F Free)`, `ltl F (A_decided && B_decided)` over a composition declared `fairness weak;` — (b), (c), (e) |
| **Non-vacuity** of each of the above | reachability | `mu X . (target \|\| (<> X))` for every outcome the safety property constrains; it must come back `holds`. Its dual, for the bad state, must come back `violated` |

Three cautions, each measured on the examples:

- **Over every interleaving, liveness fails by starvation.** In (b), `both_finish_any_schedule` is
  violated: a finished request may idle forever while the other is never scheduled. The same
  formula over the `fairness weak;` composition holds. Declare fairness on purpose, and say so.
- **A fair `ltl` verdict does not see deadlocks.** In (d) with opposite lock orders,
  `both_commit_fair` *holds* although the deadlock is reachable: `ltl` under `fairness weak;`
  quantifies over infinite fair paths, and the path into the deadlock is finite. Check
  `no_deadlock` (or `--sanity`) first; a liveness verdict never replaces it.
- **`context eval` prints which states satisfy a formula, not a path.** For a deadlock, `--sanity`
  prints the path. For a safety violation, write the schedule you read off the satisfying states
  as a chain of labelled diamonds and evaluate it — (a) `lost_update_trace`,
  `< labels = {a_read0} > < labels = {b_read0} > < labels = {a_write1} > < labels = {b_write1} > (A_Done && B_Done && V1)`,
  holds at the initial state, so the schedule is the tool's, not a hand reading.

## 5. Guidelines

> Concept: the implementation rules that follow from §1–§4, and how to test them.

**The implementation rule.**

1. **One conditional statement, when the change is a state transition.** Write the check into the
   `WHERE` clause — `UPDATE job SET status = 'cancelled' WHERE id = $1 AND status IN ('queued',
   'running')` — and read the affected-row count. Zero rows is a result, not an error to swallow:
   it reaches the user or the log as a reason ("already finished"). This is (c) and (e), and it
   needs no lock and cannot deadlock.
2. **Otherwise, lock the row you will change, re-read, write.** In one transaction:
   `SELECT … FOR UPDATE`, compute from what that statement returned (not from a read made before
   the lock), write, `COMMIT`. Every writer of that row does the same. This is (b).
3. **Several rows: one global order** (by primary key), every code path. This is (d).
4. **No row to lock** (a scheduled job that must run in one container, a per-record check before
   the record exists): `pg_advisory_xact_lock`, or `pg_try_advisory_xact_lock` when the second
   contender should skip rather than wait.
5. **Never an in-process lock for state another process can write.** A mutex, a `threading.Lock`,
   an `asyncio.Lock` or a module-level flag protects one process; the web server and the worker
   are several.

**From a counterexample to a deterministic test.** The model's trace is a schedule of statements.
A test that reproduces it orders the statements with the database's own locks, never with
`sleep`:

1. Open **two connections**, one per contender in the trace (three if a step needs pausing).
2. Run the trace's statements in its order. Where the trace interleaves statements of two
   requests that the test can call separately — (a): A reads, B reads, A writes, B writes — just
   call them in that order on the two connections and assert the outcome the property demands
   (the row holds 2). It fails before the fix and passes after.
3. Where a request is one function the test cannot split, **pause it with a held lock**: a third
   connection takes the row lock (or the advisory lock) first, the request under test is started
   in a thread or task and blocks on it; the test waits until that connection shows as waiting —
   `SELECT 1 FROM pg_stat_activity WHERE pid = $pid AND wait_event_type = 'Lock'`, with `$pid`
   from `pg_backend_pid()` on that connection — then runs the other contender's step, then
   releases. Polling `pg_stat_activity` is a condition, not a delay.
4. For the fixed version, the same harness checks the loser: the second contender ends with the
   refusal and its reason (row count 0, `55P03`), never with success.

A test built this way pins **one** schedule of the model. The model is what covers the others;
the test is the check that the model's schedule is the database's.

## 6. The worked examples

[`examples/db_synchronization/README.md`](../examples/db_synchronization/README.md) holds the
seven models, the exact commands, the verdict of every formula under mununu 0.5.12, the
deadlock path, the lost-update schedule and the controls (remove the mechanism, the verdict
flips).

| file | mechanism | headline verdict |
|---|---|---|
| `a_lost_update_no_lock.ctxdsl` | none: read, compute, blind write | `no_lost_update` violated |
| `b_row_lock.ctxdsl` | `SELECT … FOR UPDATE`, `COMMIT` / `ROLLBACK` | no lost update, mutual exclusion, no deadlock: hold |
| `b2_row_lock_nowait.ctxdsl` | `FOR UPDATE NOWAIT` | as (b); refused only while held |
| `c_conditional_update.ctxdsl` | `UPDATE … WHERE version = $seen` | no lost update; loser refused: hold |
| `d_lock_order_opposite.ctxdsl` / `d_lock_order_fixed.ctxdsl` | two row locks | deadlock found / `no_deadlock` holds |
| `e_cancel_vs_claim.ctxdsl` | cancel vs claim vs last step, conditional `UPDATE`s | exactly one winner, the other told: holds |

## Checklist for a shared-state model

1. Every step that reads shared state and decides a later write is either one statement / one
   locked transaction in the code, or split into its statements in the model (§1).
2. Two contenders, at least (modelling guide Part II §B).
3. Every writer of the shared row is in the model, and takes the lock if the mapping says so.
4. Both transaction ends release every lock; the abort restores the row (§2).
5. Each mechanism has its row in §2, and its condition holds in the code.
6. Safety properties hold; each has a reachable non-vacuity target and a dual that is violated.
7. `no_deadlock` (or `--sanity`) before any liveness verdict; liveness only under a declared
   `fairness weak;`, and read as §3 says.
8. A control: remove the mechanism and the verdict flips.
9. Each violation found becomes a two-connection test ordered by locks (§5).

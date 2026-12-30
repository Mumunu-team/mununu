# Consumer briefing: a stop at a time limit names the setting that moves it (2026-12)

> Source of truth: [`MemberLimit`](../../crates/mununu-core/src/adapter/reach_portfolio.rs) — surface: CLI + API (every verb that reports a reach outcome, a justice verdict or a counterexample path; `btor2 verify --bmc-only` is CLI-only)

**Audience:** anyone who shows a user why a run ended `unknown`, or matches on the text of an abstention.

## TL;DR

- **No verdict changes.** The text of some abstentions gains a closing clause; no field is added or removed.
- A member of the reach portfolio that stops at a time limit of its own — a subprocess member with no verdict within its budget, SAT BMC or the owned IC3 at their deadline, native BMC at its allowance per check — now closes its entry in `abstained` with **what that limit follows on this run**: `--timeout-ms` on the CLI, the request's `timeout_ms` on the API, one of the three budget variables under `sv verify-auto`, or that the limit is mununu's own and no setting changes it.
- Native BMC's stop at its deterministic query budget no longer names `--timeout-ms` on surfaces that have no such flag. It names `MUNUNU_NATIVE_QUERY_RLIMIT`, and inside the portfolio the setting the time allowance follows, when there is one.
- The justice verbs' rung notes (`l2s`, `kliveness`), the "no witness search ran" note, `bmc_stopped` of `btor2 verify --bmc-only` and the `time-budget-exceeded` note of an isolated engine close the same way. A rung note says the clause once and quotes its members without it.
- **If you match on these texts:** in a member's reason the old text is still there as a prefix and the clause is appended after `; `; the deterministic-budget text and the isolated-engine note's `detail` are reworded. An exact-equality match on `"deadline reached"` or on "… ended undecided)" needs a prefix match.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | longer `abstained` reasons and notes on a run that stopped at a time limit | none, unless a reason is compared whole |
| **monono** | the same | the same |
| **mununu-ui** | none (no CTXDSL surface carries these texts) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1243, the open rows of the class `budget-remedy-knob` in `docs/defect-classes.md` left by mununu#1197.

No verdict changes, so no image sweep is owed; the host gate ran.

## Not covered here

- The errors of the predicate-cube lift, the symbolic refinement and the CEGAR loop stopped before a first verdict name both budget variables whichever stopped them; unchanged.
- The deep counterexample search of `--owned-only` tells its deadline from its own allowance per check by the clock at the moment it stops; a stop in the last instant before the deadline is reported as the allowance's.

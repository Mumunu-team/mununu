# In-flight work at the deep breath

Taken 2026-12-15 on the machine `laptop`, from the primary checkout, after the maintainer called the deep breath there. The first list was written before anything was removed; the maintainer then ruled on the items below the same day, and each line carries its ruling.

One line per item: what — branch — files — capability — state — ruling.

## Machines

| Machine | Deep breath |
| --- | --- |
| `laptop` (this one) | confirmed by the maintainer in this session, 2026-12-15. Five other sessions on this machine received the relay; each replied "nothing in flight" on this repository and "not yet confirmed by my user" |
| `box` | relayed 2026-12-15 and, as its session reported the same day, confirmed by its user there. Since then it works only on the wrong-result fixes listed below |
| the Linux laptop (baseline machine) | not reached: no session of it was listed. Not confirmed |

## Still in flight

- Alignment set-up — `docs/kowloon-alignment` — `ALIGNMENT.md`, `method/`, `BINDINGS.md`, `spec/signers`, three lines of `CLAUDE.md`, the records under `alignment/` — none (the method) — draft pull request #1276 open, in sync with `main` — this work.
- Commercial licence draft — `docs/h4-commercial-license-draft` — `COMMERCIAL-LICENSE.md` — none (licensing) — draft pull request #923 open, waiting on counsel — ruling: stays open, paused.
- Agentics experiment — `exp/agentics` (worktree `../.worktrees/mununu-agentics`) — an untracked `agentics/` directory (`mununu_agentics`, `briefs`, `examples`, `tests`, two documents) — the agentic adapters — uncommitted, no upstream — ruling: stays paused, an experiment candidate.
- Post-verdict path work budget (#1257) — `fix/post-verdict-path-work-budget-1257` (remote; a worktree on `box`) — as pushed at `cd2ac64e`, files not examined here — `sv verify-auto` — pushed, no pull request; issue #1257 open and on hold — ruling: stays paused, reference only.
- Merged-clock caveat leftovers — `fix/merged-clock-caveat-transfer-1202` (remote) — the typed field `diagnostics.merged_clock_transfer` and one sentence of `wiki/Adapter-Formats.md` — `sv verify-auto` — pull request #1272 closed as superseded on the maintainer's ruling; the field is asked for in #1262, on hold — the branch is reference only.
- Pages — `gh-pages` (worktree `../.worktrees/mununu-gh-pages`) — none uncommitted — none (the published site) — clean and pushed; listed because the worktree exists.
- Local branches not merged into `main`, not ruled on — `diag/overflow-abstention-reason`, `docs/claude-md-business-governance`, `exp/opentitan-sva-census`, `feat/portfolio-skip-decided-733`, `feat/slang-only-lift`, `fix/543-to-next-oom-guard`, `fix/579-converge-init-convention`, `fix/recoverability-showcase-soundness`, `perf/bcdd-complement-edges`, `policy/cross-host-review-and-fix-the-class`, `wip/completion-flag-rescue` — state per branch not examined — paused.
- Remote branches not merged into `main`, not ruled on — `diag/overflow-abstention-reason` (its pull request #644 closed), `feat/response-kliveness` (no pull request), `pr/1218` (no pull request) — paused. The first list counted 110 remote branches; all but nine were stale local records of branches the remote had already deleted.
- On `box`, as its session reported, not verified from here — seven stale worktrees: two clean ones for the branches above (`mununu-1202`, `mununu-1257`), one clean detached tree whose build directory needs a container to delete (`mununu-v0511`), and four detached parent-check trees each holding an uncommitted reproducer splice (`mununu-1202-parent`, `mununu-1221-parent`, `mununu-1257-parent`, `mununu-1248-parent`) — ruling: the box clears its worktrees. As its session reported: the three clean ones are removed; the four with a reproducer splice are left.
- Sibling private repository — `main` — about 60 modified or untracked paths, among them the benchmark ledger, the lever-fit catalogue, business and course documents, and today's records of what was removed here — outside this repository — uncommitted.
- CTXDSL to PostgreSQL synchronization guide — `docs/ctxdsl-postgresql-synchronization` (worktree `../.worktrees/mununu-ctxdsl-sql-sync`) — a new page `docs/ctxdsl-postgresql-synchronization.md`, a section and link in `docs/ctxdsl-modelling-guide.md`, a link from `wiki/CTXDSL-Language-Reference.md`, new examples under `examples/db_synchronization/` — CTXDSL modelling (documents and examples only; no source, test or engine change) — started 2026-12-19; merged 2026-12-19 as pull request #1356 (`2f9da4f3`), worktree and branch removed — ruling: exempted from the deep breath by the maintainer on 2026-12-19, at the maintainer's specific request; it adds and removes nothing that exists.

## Removed on the maintainer's ruling, 2026-12-15

- Worktree `../mununu-bugrepro` (`feat/reach-first-safety-rows`; two uncommitted source files) — removed. The branch had no commits of its own.
- Worktree `../mununu-s1` (`feat/slang-only-lift`; three uncommitted files) — removed. The local branch remains.
- Worktree `../.worktrees/mununu-course-preview`, its local branch and its build volume — removed.
- 18 stashes (the first list said 10; it had read only the first ten) — each exported as a patch to the private repository, then dropped.
- 18 local review checkouts (`pr-<n>`, `pr<n>`) — deleted; tips recorded in the private repository.
- Remote branch `fix/isolated-model-per-call-1221` — deleted; its issue and its pull request #1275 were closed. Tip recorded in the private repository.

## Removed on the maintainer's ruling, 2026-12-28

The maintainer exempted a cleanup of the agent's context files and history from the deep breath, by ruling in the session, after the agent reported that section 2 covers instruction files, memory entries and logs. Each removal is named here, as section 2 asks; nothing else moved.

- `CLAUDE.md` — the table of contents, the agent-and-skill table (the harness lists each with its `description:` at session start) and the incident narratives whose full text `docs/policies/` holds; the `[RULE]` / `[REFERENCE]` / `[CONTEXT]` tags move into the headings; no rule changes. Merged 2026-12-28 as pull request #1407 (`bf0fa2b8`); worktree and branch removed.
- The Claude Code project memory index for this repository (`MEMORY.md` under `~/.claude/projects/`) — 54 pointers to merged, released or superseded work moved to its archive index `MEMORY-archive.md`, text unchanged; no memory file deleted or edited. 95 lines → 41.
- `.claude/plans.premigration/` — the copies strictly older than the live plans in the private repository (every line of each is in the live file) deleted; `roadmap.md` kept, since 68 of its lines are not in the live roadmap.
- `.claude/reviews/prospector/staging/*/repro/obj_*` — six Verilator build-output directories (5.6 MB) deleted; the sources, Makefiles, logs and VCDs beside them kept.
- Local branches `pr1345`, `pr1345-b`, `pr1345-c`, `pr1345-d`, `pr1348` (review checkouts of pull requests #1345 and #1348, merged 2026-12-19 and 2026-12-20) and `feat/reach-first-safety-rows` (contained in `main`) — deleted; tips recorded in the private repository (`docs/ops/deleted-branches-2026-12-28.txt`).
- Outside the repository: 1,617 one-line session records that another project's headless agent runs had left under `~/.claude/projects/` (2026-12-17 to 12-24) deleted; the `subagents/` and `tool-results/` folders of nine sessions of this repository that were no longer running (86 MB) deleted, their conversation transcripts kept; seven older sessions still open in editor windows left whole. On 2026-12-29, after the maintainer closed those windows, the same folders of the seven (409 MB) were deleted under the same ruling, transcripts kept; four of their processes had stayed alive for 8 to 14 days after their windows closed and were ended first.

## Running jobs

- GitHub Actions for pull request #1276: `CI` and `OS matrix`, started by today's pushes. They may end; nothing is merged on their result.
- Containers on this machine: none running. Cargo or test processes: none.
- GitHub Actions schedules (the nightly `e2e.yml`, `tracker-audit.yml`) run on their own and are not stopped by this list.
- Reported by another session on this machine, not verified here: the `Review gate` workflow has failed at start-up on every pull-request event since 2026-12-13. A question for the maintainer; CI configuration is not changed by alignment work.

## Wrong-result fixes under way (not frozen), as of 2026-12-18

- `default disable iff` not read, and a `disable iff` taken for a reset and pinned — pull request #1337 merged on 2026-12-18 as `c5f294ef`, closing #1281 and #1339 (sweep on its last head `a3888779`: 140 passed, 0 failed, 0 CRASHED; cross-review from `box` at that head). The reset of a run is a declaration (`--reset`, `resets`, a project source's `options.resets`), with nothing inferred. Worktree `../.worktrees/mununu-1281` and its local branch removed.
- Out-of-range dynamic select reads zero — merged 2026-12-16 as `86a94588` (pull request #1340, from `box`), on the maintainer's instruction in the `laptop` session, after the fifth review from `laptop` approved its head and every required check was green. #1326 is closed.
- #1338 — pull request #1345 from `box`. `laptop` approved its merge head `f08ff8df` on 2026-12-18 (sweep there: 141 passed, 0 failed, 0 CRASHED). Its merge waits for the maintainer.
- #1342 — pull request #1355 from `laptop`, head `d348ff0a`, opened 2026-12-18. Queued on `box` for the verify-repro, the image sweep and the cross-review. Worktree `../.worktrees/mununu-1342`.
- #1344 — pull request #1348 from `box`, head `339a730e`, its full image sweep running on 2026-12-18. The issue was widened on 2026-12-16 from the fourth review of #1340: one `$bwmux` whose select is not the placement's window is enough.
- #1350 — the maintainer's priority on 2026-12-18 ("fix and merge it"). Pull request #1352 from `laptop`, head `1417a922`, after two review rounds from `box`. verify-repro CONFIRMED at the first head; the image sweep and the third review are queued on `box`. Worktree `../.worktrees/mununu-1350`.

## Open issues

61 open on 2026-12-16: the 57 of 2026-12-15 evening and four filed since (#1341, #1342, #1343, #1344). #1341 and #1343, filed from the reviews of #1337, carry neither `soundness` nor `alignment-hold` yet. 53 carry `alignment-hold`: the 44 that had it, and 9 the maintainer had labelled on 2026-12-15 after reading them (#1278, #1307, #1308, #1311, #1317, #1319, #1320, #1323, #1333). Six carried `soundness` and are not frozen; the maintainer ruled that all of them are closed before the inventory starts (four on 2026-12-15, #1342 and #1344 on 2026-12-16). #1326 was closed on 2026-12-16 by #1340, and #1281 and #1339 on 2026-12-18 by #1337; three remain open:

- #1281 — `sv verify-auto`: a wrong-polarity `disable iff` gives opposite verdicts in its default and inline forms. Rechecked on the released 0.5.12: unchanged. Closed 2026-12-18 by #1337.
- #1326 — closed 2026-12-16 by #1340: a dynamic select past the end of its vector read zero where the language gives `x`.
- #1338 — filed 2026-12-15 from `box` while enumerating the cases of #1326: an unpacked-array read or write past the array's end is ordinary storage in the model.
- #1339 — filed 2026-12-15 from the cross-review of #1337: a `disable iff` over one signal that is no reset is pinned for the whole run. Reproduced on the released 0.5.12. Closed 2026-12-18 by #1337.
- #1342 — filed 2026-12-16 from the sibling sweep of #1337: `btor2 check-fsm`, the CDC lint, the recoverability verbs and the synthesis posture model still take the reset from the design's structure and have no way to declare one.
- #1344 — filed 2026-12-16 from `box` after the third review of #1340, widened after the fourth: a write placement read by a `$bwmux` whose select is not the placement's own window is still zero-filled. As measured on `box`, the SystemVerilog front end does not produce it; hand-written netlist text does.

Filed 2026-12-18 from `laptop`, carrying neither `soundness` nor `alignment-hold` (labels are the maintainer's call):

- #1349 — the explicit lift still takes the reset from a signal's name; it is the open row of the `reset-declaration` class.
- #1351 — the #570 dead-vector refusal depends on the fold order, so renaming the automata turns a refusal into an answer. Every answer is sound.
- #1353 — `context eval --minimize` evaluates on a model with no label names, so a guarded box holds vacuously. This is a wrong verdict, measured on the CLI.
- #1354 — a label internal in one member and controllable in two others is refused or accepted depending on the fold order.
- #1350 — filed 2026-12-18 with `soundness`: a composition of three or more automata fired a label an intermediate product never reached.

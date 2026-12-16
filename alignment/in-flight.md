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

## Removed on the maintainer's ruling, 2026-12-15

- Worktree `../mununu-bugrepro` (`feat/reach-first-safety-rows`; two uncommitted source files) — removed. The branch had no commits of its own.
- Worktree `../mununu-s1` (`feat/slang-only-lift`; three uncommitted files) — removed. The local branch remains.
- Worktree `../.worktrees/mununu-course-preview`, its local branch and its build volume — removed.
- 18 stashes (the first list said 10; it had read only the first ten) — each exported as a patch to the private repository, then dropped.
- 18 local review checkouts (`pr-<n>`, `pr<n>`) — deleted; tips recorded in the private repository.
- Remote branch `fix/isolated-model-per-call-1221` — deleted; its issue and its pull request #1275 were closed. Tip recorded in the private repository.

## Running jobs

- GitHub Actions for pull request #1276: `CI` and `OS matrix`, started by today's pushes. They may end; nothing is merged on their result.
- Containers on this machine: none running. Cargo or test processes: none.
- GitHub Actions schedules (the nightly `e2e.yml`, `tracker-audit.yml`) run on their own and are not stopped by this list.
- Reported by another session on this machine, not verified here: the `Review gate` workflow has failed at start-up on every pull-request event since 2026-12-13. A question for the maintainer; CI configuration is not changed by alignment work.

## Wrong-result fixes under way (not frozen), as of 2026-12-16 evening

- `default disable iff` not read, and a `disable iff` taken for a reset and pinned — `fix/default-disable-iff-1281` (worktree `../.worktrees/mununu-1281` on `laptop`, clean) — `adapter/slang/translate.rs`, `extract.rs`, `verify_auto.rs`, `verify_auto_text.rs`, `planner/entry.rs`, `verify/config.rs`, `verify/orchestrator.rs`, the CLI, `api/handlers.rs`, `api/models.rs` and two schemas, the corpus table of the differential tests, documents and examples — `sv verify-auto`, `sv mutate`, `verify project` — pull request #1337 open at `fe7439f1`, for #1281 and #1339. The reset of a run is a declaration (`--reset`, `resets`, a project source's `options.resets`), with nothing inferred. Three sweeps from `box` so far (two failed tests, two, then one), each answered in the next head; the sweep of this head is queued on `box`, and its review line follows a sweep with no failure.
- Out-of-range dynamic select reads zero — `fix/dynamic-select-past-the-vector-1326` (on `box`) — the shared lift script in `adapter/yosys/mod.rs`, a class entry, a briefing, a policy test, four tests — every `sv` verb's lift — pull request #1340 open at `e3959a51`, for #1326; reviewed four times from `laptop`. The fourth review's finding (a soundness comment wider than the code) is closed in this head by reading; the review line waits for this head's sweep and for the description and briefing to carry it.
- #1338 — as the `box` session reported, assigned to it by its user and implemented on a branch stacked on #1340; not pushed as a pull request, not seen from here.
- #1342 — no branch; from `laptop`, after #1337 merges.
- #1344 — as the `box` session reported, assigned to it by its user; measurements under way, no fix chosen. The issue was widened on 2026-12-16 from the fourth review of #1340: one `$bwmux` whose select is not the placement's window is enough.

## Open issues

61 open on 2026-12-16: the 57 of 2026-12-15 evening and four filed since (#1341, #1342, #1343, #1344). #1341 and #1343, filed from the reviews of #1337, carry neither `soundness` nor `alignment-hold` yet. 53 carry `alignment-hold`: the 44 that had it, and 9 the maintainer had labelled on 2026-12-15 after reading them (#1278, #1307, #1308, #1311, #1317, #1319, #1320, #1323, #1333). Six carry `soundness` and are not frozen; the maintainer ruled that all of them are closed before the inventory starts (four on 2026-12-15, #1342 and #1344 on 2026-12-16):

- #1281 — `sv verify-auto`: a wrong-polarity `disable iff` gives opposite verdicts in its default and inline forms. Rechecked on the released 0.5.12: unchanged. Fix in #1337.
- #1326 — a dynamic select past the end of its vector reads zero where the language gives `x`. Fix in #1340.
- #1338 — filed 2026-12-15 from `box` while enumerating the cases of #1326: an unpacked-array read or write past the array's end is ordinary storage in the model.
- #1339 — filed 2026-12-15 from the cross-review of #1337: a `disable iff` over one signal that is no reset is pinned for the whole run. Reproduced on the released 0.5.12. Fix in #1337.
- #1342 — filed 2026-12-16 from the sibling sweep of #1337: `btor2 check-fsm`, the CDC lint, the recoverability verbs and the synthesis posture model still take the reset from the design's structure and have no way to declare one.
- #1344 — filed 2026-12-16 from `box` after the third review of #1340, widened after the fourth: a write placement read by a `$bwmux` whose select is not the placement's own window is still zero-filled. As measured on `box`, the SystemVerilog front end does not produce it; hand-written netlist text does.

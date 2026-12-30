# Cross-host review: a soundness change is reviewed on the other machine, once, at its final head

> Status: policy (binding). `CLAUDE.md` carries the rule in short form under "Cross-Host Review"; this file is the full text with the incidents behind it. Written 2026-11-20; the trigger and the moment of the review were changed on 2026-12-30 (see [that section](#2026-12-30-the-soundness-label-only-and-one-review-of-the-final-head)).

## The rule

> Source of truth: [`scripts/pr_review_gate.py`](../../scripts/pr_review_gate.py) (the `review-gate` commit status, posted by `.github/workflows/review-gate.yml`) — surface: CLI-only — a contributor instrument

Work on this repository runs in sessions on more than one machine. A pull request that carries the **`soundness` label** merges only after a session on a machine other than the one that wrote it has reviewed its final head.

**Which pull requests.** Only the `soundness` label asks for the review. Every other pull request (licence, documentation, hygiene, packaging, website, and a feature or fix without the label) merges on green required checks. The earlier second trigger, a count of changed lines under the prefixes of [`scripts/review-sensitive-paths.txt`](../../scripts/review-sensitive-paths.txt), is suspended, not deleted: the file and the code that reads it stay, behind the switch `PATH_TRIGGER` in `scripts/pr_review_gate.py`.

**When.** The review is of a final head, once. While a pull request, or a stack of pull requests built on one another, still receives pushes, no review is asked, and a push does not ask for one. The author's session says that the head is final by writing one line in the pull request's description; for a stack, in the description of its top pull request, naming the others:

```
Review-ready: head <sha>
Review-ready: head <sha> — covers #a #b #c
```

The other machine then reviews that head once: every pull request the line names, together with the image sweep that the verdict-changing ones owe (the sweep rule of [`ci-and-hooks.md`](ci-and-hooks.md) is unchanged). One `Cross-review: approve` comment on the top pull request covers each named pull request whose own head is contained in the reviewed commit (it is that commit or an ancestor of it). A request for changes on the top holds every pull request the line names.

**A push after `Review-ready` asks again.** The line names a commit. When the head moves, by a push to the top or to a named member, the line no longer declares that head final and an earlier review no longer covers it: the author's session rewrites the line when the new head is final, and the other machine reviews the new head. This is deliberate and did not change on 2026-12-30: the follow-up commit is where the second defect of a chain arrives.

The lines that carry the record:

| Line | Where | Written by |
|---|---|---|
| `Authored-on: <machine>` | the pull request description | the session that opens the pull request |
| `Review-ready: head <sha>` (for a stack: `… — covers #a #b`) | the description of the pull request, or of the stack's top pull request | the author's session, when the head is final |
| `Cross-review: approve — host <machine>, head <sha>` | a comment on the pull request that carries the `Review-ready` line | the reviewing session, on the other machine |
| `Cross-review: changes-requested — host <machine>, head <sha>` | the same | the same, when the review has a merge-blocking finding |

`<machine>` is the machine's nickname (`MUNUNU_MACHINE_NICK`, the one the status board uses) — never a hostname, an address or a person's name. `<sha>` is at least the first seven characters of the commit. A description has one `Review-ready` line; the gate reads the last.

**What the gate says.** `python3 scripts/pr_review_gate.py --pr <N>` prints one of these states with what to do next, and the `review-gate` status carries the same text:

| State | Status | What happens next |
|---|---|---|
| no review needed | success | no `soundness` label: merges on green required checks |
| no `Authored-on:` line | failure | the author's session adds it |
| waiting for `Review-ready` | pending | the author's session keeps pushing; writes the line when the head is final |
| head moved | pending | a `Review-ready` line or a review names an earlier head (or a top that no longer contains this head): the author's session rewrites the line when the new head is final |
| waiting for the other machine | pending | the other machine reviews the declared head and comments; the pull request carries `needs-cross-review` |
| review from the authoring machine | failure | the review must come from the other machine |
| changes requested | failure | the author addresses them, pushes, and rewrites the line for the new final head |
| reviewed, or waived | success | merges on green required checks |

**What the review is.** One `review-orchestrator` run scoped to the pull request, read-only, reading CI rather than starting a build. Its merge-blocking findings (a `[RULE]` violation, or a HIGH soundness / crash / silence site) make the verdict `changes-requested`; advisory findings go in the comment and do not block. The reviewing session reads the diff first and the author's description second, and checks the `Class:` declaration (see [`fix-the-class.md`](fix-the-class.md)): are the cases the class lists the ones this code can meet?

**The review line follows the measurements** (2026-12-12). A pull request that owes measurements (the image sweep of a verdict-changing change, the tool-required tier, a before-and-after table) is approved only after those lines are in its description, taken on the head the review names. The reviewer may read the diff earlier and send findings; the `Cross-review: approve` line waits. Two approvals of one pull request were written before its image results and both were withdrawn when the results showed defects (mununu#1314). A measurement is of the head only if the binary that produced it is that head's: a chain once ran a command-line binary that printed the head's revision and carried the parent's code. A chain that compares two binaries therefore starts by showing, on one fixture, an output only the head can produce and the parent cannot, and stops if either is wrong; the two lines go beside the tables.

**Finding the work.** A pull request waits when it carries the `soundness` label, a `Review-ready` line names its current head (its own line, or the line of a top pull request that names it and contains its head), and no review names that head. The gate labels it `needs-cross-review` and removes the label in every other state. A session that starts, or finishes a task, runs `gh pr list --label needs-cross-review` and reviews those whose `Authored-on:` names another machine before it starts new work of its own. A stack is reviewed once, from its top pull request.

**The waiver.** When the other machine cannot review (it is down, or the fix cannot wait), the founder may waive the review, in the session, for that pull request: `Cross-review: waived by the founder — <reason>, head <sha>`. A session never writes this line on its own judgement. A waiver needs no `Review-ready` line; written on a stack's top at the declared head, it covers the named pull requests as an approval does.

## What the gate can and cannot do

Both machines push from one GitHub account, so GitHub's "required approving review" cannot tell them apart — an account cannot approve its own pull request. The gate reads the lines above instead and posts the commit status `review-gate`; branch protection requires that status. A `soundness` pull request does not pass with no `Authored-on:` line, no `Review-ready` line for its head, no review of that head, a review from the authoring machine, a review of an earlier commit, or a review that asks for changes. `scripts/pr_review_gate.py --control` checks each of those states, a two-member stack and a push after `Review-ready`, and runs before every gate run.

**How a stack's coverage is established.** For a `soundness` pull request the gate lists the open pull requests and keeps those whose `Review-ready` line names it. Such a line counts only while it names its own pull request's current head. The gate then asks GitHub's compare endpoint whether the member's head is contained in that commit (`compare/<member head>...<top head>` answers `ahead` or `identical`). When the answer cannot be had, the gate says so and the member does not pass. A run on a top pull request also brings the status and the label of the pull requests its line names in step, since no event fires on them when the top's description or comments change.

A review line that names a pull request's own current head counts whether or not a `Review-ready` line was written: the review read that head.

It is a forcing function for sessions that follow the rules. It is not an access control: any session could write any of the lines. A review line written on the authoring machine is a rule violation of the same weight as `--no-verify`.

## Why

Measured on 2026-11-20 over the fix commits of the two weeks before it: 27 fixes replaced code less than seven days old, 11 of them replacing an earlier fix. Two chains ran three fixes deep inside a day. In both, the review of the first fix was written on the other machine and arrived **after** the merge — its findings became the next commit on `main` (the cut-net sampling in the exact engine, mununu#1062 → #1086; the cycle-0 cube doubt, mununu#1085). The review was right both times; it was late both times.

The threshold was measured the same day on the 150 pull requests merged since 2026-11-06. At 100 changed lines the gate covers 71 of them and 10 of the 11 that began a fix-of-fix chain; at 250 it covers 35 and 5 of the 11. A path list alone covers 111, which is not a selection. The threshold lives in `scripts/review-sensitive-paths.txt` with those numbers beside it, and is re-measured when it is changed.

## 2026-12-30: the `soundness` label only, and one review of the final head

The maintainer's ruling of 2026-12-30 changed two things. Both are in force until the Apache-2.0 release and the agent-facing release are both out; the maintainer then reviews the rule again.

- **Which pull requests.** Only the `soundness` label asks for a review. The changed-lines trigger is suspended.
- **When.** The review is asked once, of the head the author's session declares final with `Review-ready`, and one review on a stack's top covers the stack.

**The reason.** On 2026-12-30 a stack of ten open pull requests was still changing. Under the rule as written, every push to any of them asked for a new review of that commit, and the reviews went stale faster than they could be answered. In the weeks before, the reviews that did land found real defects in soundness fixes (two approvals withdrawn on mununu#1314; mununu#1339 and mununu#1346 found in the review of mununu#1337; mununu#1344 in the reviews of mununu#1340). So the review stays where it found defects, on `soundness` pull requests, and it moves to the point where its result can still be used: the final head.

**What did not change.** A push after `Review-ready` asks for a new review of the new head. A review line is never written on the machine that authored the pull request. The founder's waiver. `<machine>` is the nickname. The review line follows the measurements, and the image sweep a verdict-changing pull request owes.

**To restore the path trigger:** set `PATH_TRIGGER = True` in [`scripts/pr_review_gate.py`](../../scripts/pr_review_gate.py). The prefixes and the threshold are still in `scripts/review-sensitive-paths.txt`, and `--control` still checks that the trigger works when the switch is on. The paragraph on the threshold above describes that suspended trigger.

**Falsifier for the rule.** If, four weeks after the gate becomes a required check, the weekly count of fixes that replace code under seven days old has not fallen below half of the 2026-11-14 week's 17, the review is not what catches these defects and the rule is narrowed or retired.

## See also

- [`fix-the-class.md`](fix-the-class.md) — the class a fix declares, which the review checks.
- [`ci-and-hooks.md`](ci-and-hooks.md) — the gate that every pull request passes, and the image sweep; this one is for the `soundness` ones.

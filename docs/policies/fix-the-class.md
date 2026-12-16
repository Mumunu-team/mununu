# Fix the class: a fix says which defect class it belongs to, and covers the class

> Status: policy (binding for defect fixes). `CLAUDE.md` carries the rule in short form under "Fix the Class"; this file is the full text with the incidents behind it. Written 2026-11-20.

## The rule

> Source of truth: [`scripts/pr_review_gate.py`](../../scripts/pr_review_gate.py) (`class_failures`; the `review-gate` commit status) — surface: CLI-only — a contributor instrument

A reproducer pins one input. The defect is usually wider than that input: the same code meets other cases of the same thing, and a fix scoped to the reproducer leaves them for the next issue. A pull request that fixes a defect therefore declares, in its description, exactly one of:

```
Class: <slug>
Class: none — <why this is a single site>
```

`<slug>` names an entry of [`docs/defect-classes.md`](../defect-classes.md). The entry may be added in the same pull request.

**Before writing the fix**, answer three questions, in this order:

1. **What varies?** Name the dimension the failing input is one value of — the kinds of free cell an atom's cone can reach, the reasons a portfolio member stops, the places a request can name a file the server reads. If you cannot name a dimension, the defect may be a single site: say why.
2. **What are the other values?** Enumerate them from the code that produces them (the enum, the parser's arms, the lift's cell kinds), not from memory. This is the catalogue entry's case table.
3. **What does this code do on each?** For each case: fixed here, already correct (name the test that shows it), refused with a reason, or open (file the issue and list it in the entry).

Then the fix covers the cases, and one test enumerates them — a table from "the producer can emit case X" to "the consumer handles case X", in the cheapest tier that can express it (`CLAUDE.md` §Test the Layer the Bug Lives In). When the cases come from an enum, the test matches on it exhaustively, so a new variant fails to compile until someone decides it.

**The catalogue entry is updated by every fix in the class.** A fix that meets a case the entry does not list adds the case; that is the signal the class was described too narrowly, and it is the cheapest moment to ask what else is missing.

**`Class: none` needs its reason** — a typo in one message, a constant with one use. "Small" is not a reason; the size of the diff says nothing about how many cases the code meets.

## What the gate checks, and what the reviewer checks

The gate checks form: a fix has exactly one `Class:` line, and a slug has an entry in the catalogue at the pull request's head. It cannot check that the entry's case table is complete. That is the reviewer's question in a cross-host review ([`cross-host-review.md`](cross-host-review.md)): read the producer of the cases and compare.

This rule sharpens Rule 3 of [`failure-paths.md`](failure-paths.md) ("sweep the siblings"). Rule 3 asks for the other **sites** with the same pattern; this asks first for the other **cases** the one site meets, and gives both a place to be written down.

## Why

Rule 3 has been binding since 2026-10-25 and the chains continued, because "the same pattern" was read as "the same line of code elsewhere". Measured on 2026-11-20, four chains of the previous two weeks were each a class fixed one case at a time:

- a free cell behind a property atom: the named cut net (mununu#1062), then the anonymous one (mununu#1086), then a name collision, in 21 hours;
- a file the server reads for a caller: the request's fields, then the paths inside a verify config (mununu#935), then `#include` directives inside the files (mununu#994), then the path separator;
- why a portfolio member gave no verdict: its own bound (mununu#1022), then the unused wall (mununu#1038), then a wall or budget stop reported as "a peer decided" (mununu#1043);
- an initial cube kept on doubt: one doubt measured (mununu#1061), then every doubt (mununu#1085), then the remedy per cause.

In each, the first fix's author had the producer of the cases open in the editor.

**Falsifier for the rule.** If the fix-of-fix count of the four weeks after the gate is required is not lower than the 11 of the two weeks before 2026-11-20, declaring the class did not change how the fix was scoped, and the rule is reworked or retired.

## A fix that makes the next issue

> Concept: five duties on a fix, added 2026-12-12 from a reading of the 200 issues mununu#862 to mununu#1328.

**What was measured.** The 200 issues opened between 2026-11-06 and 2026-12-11 were classified from their text, one line each: category, cause, how the issue was found, and the issue or pull request it names as its origin. 37 were a sibling case an earlier fix left, and 14 a regression from a recent fix: 51 of 200. In the week of 2026-12-07 they were 12 of 25, six of them regressions. 136 issues name a parent, and 60 sit three or more steps deep in a chain. Usage explains little of the rate: 4 issues came from a downstream repository and 16 from corpus runs. The classification is a reading, not a measurement of the code; the counts are approximate. This rule's declaration was required from 2026-11-20 and the chains continued, so the duties below change what a fix contains, not how often it is reviewed.

1. **The rule before the fix.** A fix that depends on what the tool is meant to do, where no document says it, needs the rule first. The first pull request states the rule; the remaining cases are derived from it.

   **Established practice first** (2026-12-16, the maintainer's instruction on mununu#1339). Before a rule is invented or asked for, look up what the language standard says and what the established industrial tools of the domain do with the same case: for RTL properties, IEEE 1800 and the set-up of the commercial formal tools; for other adapters, the standard and the reference tools of that domain. Then:

   - **The practice is settled** (the standard decides it, or the tools agree): follow it. The pull request states the rule, names what was consulted and how (a standard's clause, a vendor's public documentation, a public project's set-up script; "from memory, not checked" is said when that is all there is), and the document that carries the rule says it follows the practice.
   - **mununu departs from a settled practice** (it infers what those tools make the user declare, it accepts what they refuse): the departure is the maintainer's ruling, written with its reason beside the rule, and the report of a run that relies on it says so.
   - **There is no settled practice**, or the tools disagree: stop and ask the maintainer, with what each one does.

   A convenience this tool adds on top of the practice (a default, an inference for a run with no set-up) never overrides what the user declared, and is visible in the report when it was used.

   The worked example is the reset of a formal run. The tools take it from the user's declaration, derive the start state from it and hold it inactive during the proof; a `disable iff` is part of the property and selects nothing. `sv verify-auto` took the reset from a `disable iff` (mununu#1339: a HOLDS on fewer runs than the property asks about), then from the design's structure alone (an inverted verdict in the image sweep of the first fix, on a register whose two branches are constants), before it followed the practice: `--reset` declares it, and an inferred reset is a fallback the report names. Without it each case is decided alone and the next one is the next issue: a register with no reset was started at 0 (mununu#1280), and mununu#1283, #1284, #1285, #1292 and #1297 followed one at a time until the start-value rule was written on 2026-12-09. Twenty of the 200 issues say a decision on intended behaviour was missing.

2. **One place, not one caller.** The largest group of siblings is a fix that lands on one verb or path while the others keep the old behaviour (mununu#1175, #1189, #1214, #1215, #1328). A behaviour that several verbs, engines or readers share is fixed at the point they all pass through, and the fact it produces travels on the result they all receive. mununu#1328 is the worked example: a pass that ran for one verb moved into the shared lift, its tally onto the lift's result, and the count became the same on every verb. A fix that would be repeated per caller is a review finding: either the shared point exists and the fix belongs there, or it does not and the description says why.

3. **A change of meaning sweeps its readers.** A change to what a model, a report field or a verdict means reaches every consumer at once. Reading an `x` constant as a free value (mununu#1216) was followed in three days by mununu#1303, #1304, #1305, #1315, #1317, #1318 and #1328, each a consumer that had not been listed. Before such a change merges, its description lists the consumers, taken from the code that reads the thing and not from memory, with what each does after the change; one test runs a single fixture through all of them. `x1328_every_sv_verb_counts_the_same_x_constants_after_the_pass` and `x1189_every_reader_reports_every_lift_decision` are the pattern.

4. **A path with no end-to-end test gets one.** A side effect cannot be seen on a path the sweep never runs. On 2026-12-12 no `e2e_` test called `sv verify-liveness` or `sv cegar` as a verb, and a change to the model both read was compared by hand on one small design. A fix whose effect reaches a verb or an entry no `e2e_` test calls adds that test; if it cannot, the description says what was compared by hand, on which design, with which two binaries.

5. **A soundness comment names its test.** Seven of the 36 wrong-verdict issues trace to a comment, a document or a recorded expectation that was true for one case and trusted for another: "correctly left out" for a constraint the slice dropped (mununu#1019), "never a wrong verdict" for a kept cube, true for `holds` only (mununu#1085), "a HOLDS transfers", false for an existential row (mununu#1126). A `// SOUNDNESS:` claim says the cases it holds for and names the test that pins them. A claim carried to a new case, a new verb or a new verdict value is measured there before it is relied on. A claim with no test is a review finding.

The review side of the same finding is in [`cross-host-review.md`](cross-host-review.md): the review line follows the measurements, taken on the head it names.

**What is not a failure.** A sibling found and filed before the fix merges is this rule working. The count to bring down is the regressions and the siblings found after the merge.

**Falsifier for these duties.** If the count of regressions and after-merge siblings over the four weeks from 2026-12-12 is not lower than the 12 of the week of 2026-12-07, the duties did not change how fixes are scoped, and they are reworked or retired.

## See also

- [`../defect-classes.md`](../defect-classes.md) — the catalogue.
- [`reproducers-before-fixes.md`](reproducers-before-fixes.md) — the reproducer pins the one case; this rule covers the rest.

#!/usr/bin/env python3
"""The review gate: a `soundness` pull request carries a review written on the other machine, of
its final head, and a fix says which defect class it belongs to.

Policies: docs/policies/cross-host-review.md and docs/policies/fix-the-class.md.

  scripts/pr_review_gate.py --control        the negative controls: each pull request below is
                                             put in the state it must be in (refused, waiting or
                                             passing); else the gate is vacuous and this exits 1
  scripts/pr_review_gate.py --pr N           print the verdict for pull request N and what to do
                                             next (changes nothing)
  scripts/pr_review_gate.py --pr N --post    also post it as the commit status `review-gate` on
                                             the head commit, keep the `needs-cross-review` label
                                             in step, and do the same for the pull requests N's
                                             `Review-ready` line covers (what the workflow runs)

Both machines push from one GitHub account, so GitHub's own "required approving review" cannot
tell them apart. This gate reads three lines instead: `Authored-on: <machine>` and
`Review-ready: head <sha> [— covers #a #b]` in a pull request body, and
`Cross-review: approve — host <machine>, head <sha>` in a comment. It is a forcing function for
sessions that follow the rules, not an access control.
"""
import argparse
import json
import re
import subprocess
import sys
from collections import namedtuple
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PATHS_FILE = ROOT / "scripts" / "review-sensitive-paths.txt"
CATALOG = "docs/defect-classes.md"
STATUS_CONTEXT = "review-gate"
LABEL = "needs-cross-review"
SENSITIVE_LABELS = {"soundness"}
# SUSPENDED 2026-12-30 (the maintainer's ruling, docs/policies/cross-host-review.md §"2026-12-30"):
# until the Apache-2.0 release and the agent-facing release are both out, only the `soundness`
# label asks for a cross-host review; the changed-lines trigger of review-sensitive-paths.txt
# does not. Setting this to True restores the path trigger; nothing else needs to change.
PATH_TRIGGER = False

FIX = re.compile(r"^fix[(:!]")
AUTHORED = re.compile(r"^Authored-on:[ \t]*([A-Za-z0-9][A-Za-z0-9_-]*)[ \t]*$", re.M)
READY_ANY = re.compile(r"^Review-ready:.*$", re.M)
READY = re.compile(
    r"^Review-ready:[ \t]*head[ \t]+([0-9a-f]{7,40})(?:[ \t]+[—-][ \t]+covers((?:[ \t]+#[0-9]+)+))?[ \t]*$"
)
REVIEW = re.compile(
    r"^Cross-review:[ \t]*(approve|changes-requested)[ \t]+[—-][ \t]+host[ \t]+(\S+),[ \t]+head[ \t]+([0-9a-f]{7,40})\b",
    re.M,
)
WAIVER = re.compile(
    r"^Cross-review:[ \t]*waived by the founder[ \t]+[—-][ \t]+(\S.*?),[ \t]+head[ \t]+([0-9a-f]{7,40})\b",
    re.M,
)
CLASS = re.compile(r"^Class:[ \t]*(.*\S)[ \t]*$", re.M)
CLASS_NONE = re.compile(r"^none[ \t]+[—-][ \t]+\S")
SLUG = re.compile(r"^[a-z0-9][a-z0-9-]*$")
CATALOG_HEADING = re.compile(r"^### `([a-z0-9][a-z0-9-]*)`", re.M)

# The verdict on the review. `status` is the commit-status state; `summary` is the status text
# (GitHub keeps 140 characters) and says what to do next; `detail` says it in full; `label` is
# whether the pull request waits for the other machine.
Review = namedtuple("Review", "state status summary detail label")


def body_of(pr):
    return (pr.get("body") or "").replace("\r", "")


def read_paths_file(text):
    """The prefixes and the line threshold from scripts/review-sensitive-paths.txt."""
    prefixes, threshold = [], 0
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("min-changed-lines:"):
            threshold = int(line.split(":", 1)[1])
        else:
            prefixes.append(line)
    return prefixes, threshold


def sensitive_lines(pr, prefixes):
    return sum(
        f.get("additions", 0) + f.get("deletions", 0)
        for f in pr["files"]
        if any(f["path"].startswith(p) for p in prefixes)
    )


def is_sensitive(pr, prefixes, threshold, path_trigger=None):
    """Why the pull request needs a cross-host review, or None."""
    labels = {label["name"] for label in pr.get("labels", [])}
    hit = sorted(labels & SENSITIVE_LABELS)
    if hit:
        return f"it carries the `{hit[0]}` label"
    if PATH_TRIGGER if path_trigger is None else path_trigger:
        changed = sensitive_lines(pr, prefixes)
        if changed >= threshold > 0:
            return f"it changes {changed} lines under the sensitive paths (threshold {threshold})"
    return None


def declaration(pr):
    """What the pull request's description declares final: (sha, the numbers it covers), from its
    last `Review-ready:` line; None with no such line; "malformed" when the last one does not parse."""
    lines = READY_ANY.findall(body_of(pr))
    if not lines:
        return None
    m = READY.match(lines[-1])
    if not m:
        return "malformed"
    return m.group(1), {int(n) for n in re.findall(r"#([0-9]+)", m.group(2) or "")}


def same_commit(a, b):
    return a.startswith(b) or b.startswith(a)


def last_verdict(comments, sha):
    """The last review or waiver among the comments that names `sha`: (kind, host) or None."""
    verdict = None
    for comment in comments:
        text = (comment.get("body") or "").replace("\r", "")
        for m in REVIEW.finditer(text):
            if same_commit(sha, m.group(3)):
                verdict = (m.group(1), m.group(2).lower())
        for m in WAIVER.finditer(text):
            if same_commit(sha, m.group(2)):
                verdict = ("waived", None)
    return verdict


def review_state(pr, why, declarers, is_ancestor):
    """The state of a pull request that needs a cross-host review.

    `declarers` are the other open pull requests whose `Review-ready` line covers this one (each
    with its comments); `is_ancestor(older, newer)` says whether commit `older` is contained in
    `newer` (True / False, or None when it could not be established).
    """
    head, number = pr["headRefOid"], pr.get("number")
    short = head[:8]
    author = AUTHORED.search(body_of(pr))
    if not author:
        return Review(
            "no-authored-on", "failure",
            "needs a cross-host review: add `Authored-on: <machine>` (this machine's nickname) to the description",
            f"this pull request needs a cross-host review ({why}) and its description has no "
            "`Authored-on: <machine>` line. Add one with the nickname of the machine that wrote it.",
            False,
        )
    author_host = author.group(1).lower()

    # Where a review of this head may be: (the reviewed commit, where it is written, the comments,
    # whether a `Review-ready` line declares that commit final).
    own = declaration(pr)
    own_ready = isinstance(own, tuple) and same_commit(head, own[0])
    places = [(head, None, pr.get("comments", []), own_ready)]
    moved = []  # why an earlier declaration or review does not reach this head
    if own == "malformed":
        moved.append(
            "its `Review-ready:` line does not parse (the form is `Review-ready: head <sha>` or "
            "`Review-ready: head <sha> — covers #a #b`)"
        )
    elif own and not own_ready:
        moved.append(f"its `Review-ready` line names {own[0][:8]}, and the head is now {short}")
    for top in declarers:
        declared = declaration(top)
        if not isinstance(declared, tuple) or number not in declared[1]:
            continue
        sha = top["headRefOid"]
        if not sha.startswith(declared[0]):
            # The top was pushed after its line was written: that line declares nothing final now.
            moved.append(
                f"#{top['number']}, the top of its stack, names {declared[0][:8]} in its `Review-ready` line "
                f"and its head is now {sha[:8]}"
            )
            continue
        inside = True if sha == head else is_ancestor(head, sha)
        if inside:
            places.append((sha, top["number"], top.get("comments", []), True))
        elif inside is None:
            moved.append(
                f"#{top['number']} declares {sha[:8]} final for this pull request, and whether {short} "
                "is contained in it could not be established (the GitHub compare request failed; run the gate again)"
            )
        else:
            moved.append(
                f"#{top['number']} declares {sha[:8]} final for this pull request, and {short} is not contained in it"
            )
    if not own_ready and len(places) == 1:
        stale = sorted(
            {m.group(3)[:8] for c in pr.get("comments", []) for m in REVIEW.finditer(c.get("body") or "")}
            - {short}
        )
        if stale and last_verdict(pr.get("comments", []), head) is None:
            moved.append(f"the review of {', '.join(stale)} read an earlier head")

    # One review covers the stack: the best-placed verdict wins, an approval first.
    rank = {"approve": 0, "waived": 0, "changes-requested": 1, "same-machine": 2, "waiting": 3}
    best = None
    for sha, top, comments, ready in places:
        verdict = last_verdict(comments, sha)
        if verdict is None:
            if not ready:
                continue
            kind, host = "waiting", None
        else:
            kind, host = verdict
            if kind != "waived" and host == author_host:
                kind = "same-machine"
        if best is None or rank[kind] < rank[best[0]]:
            best = (kind, host, sha, top)

    line = "`Cross-review: approve — host <machine>, head {}`"
    if best is None:
        if moved:
            reason = "; ".join(moved)
            return Review(
                "head-moved", "pending",
                f"no review of the head {short}, and none asked while it changes. When it is final, write `Review-ready: head {short}`",
                f"this pull request needs a cross-host review ({why}); {reason}. No review is asked while "
                f"the head still changes. When {short} is final, the author's session writes "
                f"`Review-ready: head {short}` in the description (for a stack: in the top pull request's, "
                "with `— covers #a #b`), and the other machine reviews that head once.",
                False,
            )
        return Review(
            "awaiting-review-ready", "pending",
            "no review asked yet. When the head is final, write `Review-ready: head <sha>` in the description (a stack: in its top PR)",
            f"this pull request needs a cross-host review ({why}), and none is asked while it still "
            "receives pushes. When its head is final, the author's session writes "
            f"`Review-ready: head {short}` in the description; for a stack, the line goes in the top pull "
            "request's description and names the others: `Review-ready: head <top sha> — covers #a #b`.",
            False,
        )
    kind, host, sha, top = best
    where = f" on #{top}" if top else ""
    contains = f", which contains this head {short}" if top and not same_commit(head, sha) else ""
    if kind == "waiting":
        return Review(
            "awaiting-review", "pending",
            f"waiting for the other machine: review {sha[:8]}{where}, then comment `Cross-review: approve — host <machine>, head {sha[:8]}`"
            if top else
            f"waiting for the other machine: review {sha[:8]} and comment `Cross-review: approve — host <machine>, head {sha[:8]}`",
            f"this pull request needs a cross-host review ({why}); {sha[:8]}{where}{contains} is declared final "
            f"and no review names it. A session on a machine other than `{author_host}` reviews that head once, "
            f"with every pull request the line covers and the image sweep the verdict-changing ones owe, and "
            f"comments {line.format(sha[:8])}{where}.",
            True,
        )
    if kind == "same-machine":
        return Review(
            "same-machine", "failure",
            f"the review of {sha[:8]}{where} is from `{host}`, the authoring machine; it must come from the other machine",
            f"the review of {sha[:8]}{where} was written on `{host}`, the machine that authored this pull "
            "request. The review must come from the other machine.",
            True,
        )
    if kind == "changes-requested":
        return Review(
            "changes-requested", "failure",
            f"changes requested at {sha[:8]}{where} by `{host}`: address them, then write `Review-ready` for the new final head",
            f"the review of {sha[:8]}{where} on `{host}` asks for changes. Address them; when the new head is "
            f"final, rewrite the `Review-ready` line for it and the other machine reviews that head.",
            False,
        )
    if kind == "waived":
        return Review(
            "waived", "success", f"cross-host review waived by the founder at {sha[:8]}{where}",
            f"the founder waived the cross-host review at {sha[:8]}{where}{contains}. Merges on green required checks.",
            False,
        )
    return Review(
        "reviewed", "success", f"cross-host review recorded: approve by `{host}` at {sha[:8]}{where}",
        f"`{host}` approved {sha[:8]}{where}{contains}. Merges on green required checks; a push asks for a "
        "new `Review-ready` and a new review.",
        False,
    )


def class_failures(pr, catalog_slugs):
    subjects = [pr.get("title") or ""] + [c.get("messageHeadline") or "" for c in pr.get("commits", [])]
    if not any(FIX.match(s) for s in subjects):
        return []
    declared = CLASS.findall(pr.get("body") or "")
    forms = "`Class: <slug>` (an entry of docs/defect-classes.md) or `Class: none — <why this is a single site>`"
    if not declared:
        return [f"this pull request fixes a defect and its description has no `Class:` line. Add one: {forms}."]
    if len(declared) > 1:
        return [f"the description has {len(declared)} `Class:` lines; a fix declares exactly one: {forms}."]
    value = declared[0].strip("`")
    if CLASS_NONE.match(value):
        return []
    if not SLUG.match(value):
        return [f"`Class: {value}` is neither a class slug nor `none — <why>`. Use {forms}."]
    if value not in catalog_slugs:
        known = ", ".join(sorted(catalog_slugs)) or "none yet"
        return [
            f"`Class: {value}` has no entry in docs/defect-classes.md at this pull request's head. "
            f"Add the entry in this pull request, or use an existing class: {known}."
        ]
    return []


def decide(pr, prefixes, threshold, catalog_slugs, declarers=(), is_ancestor=lambda older, newer: None, path_trigger=None):
    """(class failures, the review verdict, why-a-review-is-needed-or-None).

    The pull request passes when the failure list is empty and the review's status is `success`.
    """
    why = is_sensitive(pr, prefixes, threshold, path_trigger)
    failures = class_failures(pr, catalog_slugs)
    if why:
        review = review_state(pr, why, declarers, is_ancestor)
    else:
        text = "no cross-host review needed (no `soundness` label): merges on green required checks"
        review = Review("not-needed", "success", text, text + ".", False)
    return failures, review, why


# --- the negative controls -------------------------------------------------------------------

HEAD = "a" * 40
OLD = "b" * 40
TOP = "c" * 40
BIG = [{"path": "crates/mununu-core/src/adapter/btor2/x.rs", "additions": 200, "deletions": 0}]
SOUND = [{"name": "soundness"}]
ANCESTRY = {(HEAD, TOP): True, (OLD, TOP): True}  # (older, newer): the stack's top contains both


def _pr(**kw):
    base = {"number": 1, "title": "feat: x", "body": "", "headRefOid": HEAD, "labels": [], "files": [], "commits": [], "comments": []}
    base.update(kw)
    return base


def _review(text):
    return [{"body": text}]


def _top(covers="#1", comments=(), head=TOP, declared=TOP):
    return _pr(number=9, headRefOid=head, body=f"Authored-on: box\nReview-ready: head {declared[:8]} — covers {covers}", comments=list(comments))


READY_LINE = f"Authored-on: box\nReview-ready: head {HEAD[:8]}"
APPROVE = f"Cross-review: approve — host laptop, head {HEAD[:8]}"

CONTROLS = [
    # (name, pull request, the pull requests whose Review-ready line covers it, state, passes)
    # -- C: which pull requests
    ("a small docs change needs no review", _pr(files=[{"path": "docs/a.md", "additions": 5, "deletions": 1}]), [], "not-needed", True),
    ("a large change under the sensitive paths needs no review while the path trigger is suspended", _pr(files=BIG), [], "not-needed", True),
    ("the soundness label asks for a review whatever the change touches", _pr(labels=SOUND, body="Authored-on: box"), [], "awaiting-review-ready", False),
    # -- the record
    ("a soundness change with no Authored-on is refused", _pr(labels=SOUND), [], "no-authored-on", False),
    ("the template's unfilled Authored-on line is refused", _pr(labels=SOUND, body="Authored-on: <!-- nickname -->", comments=_review(APPROVE)), [], "no-authored-on", False),
    # -- B: when
    ("before Review-ready no review is asked and the label stays off", _pr(labels=SOUND, body="Authored-on: box\n\nstill pushing"), [], "awaiting-review-ready", False),
    ("a malformed Review-ready line is said to be malformed", _pr(labels=SOUND, body="Authored-on: box\nReview-ready: aaaaaaaa"), [], "head-moved", False),
    ("Review-ready at the head waits for the other machine", _pr(labels=SOUND, body=READY_LINE), [], "awaiting-review", False),
    ("Review-ready after a CRLF edit of the description is still read", _pr(labels=SOUND, body=READY_LINE.replace("\n", "\r\n") + "\r\n"), [], "awaiting-review", False),
    ("a review from the authoring machine is refused", _pr(labels=SOUND, body=READY_LINE, comments=_review(f"Cross-review: approve — host BOX, head {HEAD[:8]}")), [], "same-machine", False),
    ("a review that asks for changes is refused", _pr(labels=SOUND, body=READY_LINE, comments=_review(f"Cross-review: changes-requested — host laptop, head {HEAD[:8]}")), [], "changes-requested", False),
    ("an approval from the other machine at the declared head passes", _pr(labels=SOUND, body=READY_LINE, comments=_review(f"notes\n{APPROVE}")), [], "reviewed", True),
    (
        "a later approval replaces an earlier request for changes",
        _pr(labels=SOUND, body=READY_LINE, comments=_review(f"Cross-review: changes-requested — host laptop, head {HEAD[:8]}") + _review(f"Cross-review: approve - host laptop, head {HEAD[:8]}")),
        [], "reviewed", True,
    ),
    ("a founder waiver at the head passes", _pr(labels=SOUND, body="Authored-on: box", comments=_review(f"Cross-review: waived by the founder — the box is down, head {HEAD[:8]}")), [], "waived", True),
    # -- a push after Review-ready, and after the review
    (
        "a push after Review-ready asks for the line again, not for a review of the old head",
        _pr(labels=SOUND, body=f"Authored-on: box\nReview-ready: head {OLD[:8]}"), [], "head-moved", False,
    ),
    (
        "a push after the approval asks for a new Review-ready and a new review",
        _pr(labels=SOUND, body=f"Authored-on: box\nReview-ready: head {OLD[:8]}", comments=_review(f"Cross-review: approve — host laptop, head {OLD[:8]}")),
        [], "head-moved", False,
    ),
    (
        "a review of an earlier commit, with no Review-ready, is a moved head",
        _pr(labels=SOUND, body="Authored-on: box", comments=_review(f"Cross-review: approve — host laptop, head {OLD[:8]}")), [], "head-moved", False,
    ),
    # -- a stack: member #1 (head HEAD) under top #9 (head TOP, which contains HEAD)
    ("a stack member covered by the top's Review-ready waits for the other machine", _pr(labels=SOUND, body="Authored-on: box"), [_top()], "awaiting-review", False),
    (
        "one approval on the top covers a member whose head it contains",
        _pr(labels=SOUND, body="Authored-on: box"), [_top("#1 #2", _review(f"Cross-review: approve — host laptop, head {TOP[:8]}"))], "reviewed", True,
    ),
    (
        "changes requested on the top hold every member",
        _pr(labels=SOUND, body="Authored-on: box"), [_top("#1 #2", _review(f"Cross-review: changes-requested — host laptop, head {TOP}"))], "changes-requested", False,
    ),
    (
        "a top that does not name the member does not cover it",
        _pr(labels=SOUND, body="Authored-on: box"), [_top("#2 #3", _review(f"Cross-review: approve — host laptop, head {TOP[:8]}"))], "awaiting-review-ready", False,
    ),
    (
        "a member pushed after the top's approval is no longer covered",
        _pr(labels=SOUND, body="Authored-on: box", headRefOid="d" * 40), [_top("#1", _review(f"Cross-review: approve — host laptop, head {TOP[:8]}"))], "head-moved", False,
    ),
    (
        "a top pushed after its Review-ready covers no member until the line names its new head",
        _pr(labels=SOUND, body="Authored-on: box"), [_top("#1", _review(f"Cross-review: approve — host laptop, head {TOP[:8]}"), head="e" * 40)], "head-moved", False,
    ),
    (
        "the pushed top itself has a moved head",
        _pr(number=9, labels=SOUND, headRefOid="e" * 40, body=f"Authored-on: box\nReview-ready: head {TOP[:8]} — covers #1", comments=_review(f"Cross-review: approve — host laptop, head {TOP[:8]}")),
        [], "head-moved", False,
    ),
    (
        "an approval of the top written on the member's authoring machine does not cover the member",
        _pr(labels=SOUND, body="Authored-on: laptop"), [_top("#1", _review(f"Cross-review: approve — host laptop, head {TOP[:8]}"))], "same-machine", False,
    ),
    # -- the defect class
    ("a fix with no Class line is refused", _pr(title="fix(x): y"), [], "not-needed", False),
    ("a fix commit under a feat title still needs a Class line", _pr(commits=[{"messageHeadline": "fix: y"}]), [], "not-needed", False),
    ("a fix naming an unknown class is refused", _pr(title="fix(x): y", body="Class: no-such-class"), [], "not-needed", False),
    ("a fix with two Class lines is refused", _pr(title="fix(x): y", body="Class: known-class\nClass: none — one site"), [], "not-needed", False),
    ("a fix naming a catalogued class passes", _pr(title="fix(x): y", body="Class: known-class"), [], "not-needed", True),
    ("a fix declared a single site, with its reason, passes", _pr(title="fix(x): y", body="Class: none — a typo in one message"), [], "not-needed", True),
    ("a bare `Class: none` is refused", _pr(title="fix(x): y", body="Class: none"), [], "not-needed", False),
]

# Which states carry the `needs-cross-review` label: the ones the other machine can act on.
LABELLED = {"awaiting-review", "same-machine"}


def run_controls():
    prefixes, threshold = ["crates/mununu-core/src/adapter/btor2/"], 100
    bad = 0

    def check(ok, name):
        nonlocal bad
        print(f"{'ok  ' if ok else 'FAIL'} control: {name}")
        bad += not ok

    def ancestor(older, newer):
        return ANCESTRY.get((older, newer), False)

    for name, pr, declarers, state, must_pass in CONTROLS:
        failures, review, _ = decide(pr, prefixes, threshold, {"known-class"}, declarers, ancestor, path_trigger=False)
        passes = not failures and review.status == "success"
        ok = review.state == state and passes == must_pass and review.label == (state in LABELLED)
        check(ok and len(review.summary) <= 139, name)
    # The suspended path trigger still works when the switch is put back.
    _, review, why = decide(_pr(files=BIG, body="Authored-on: box"), prefixes, threshold, set(), path_trigger=True)
    check(bool(why) and review.state == "awaiting-review-ready", "with the path trigger restored, a large change under the sensitive paths asks for a review")
    _, review, why = decide(_pr(files=[dict(BIG[0], additions=99)]), prefixes, threshold, set(), path_trigger=True)
    check(why is None, "with the path trigger restored, a change under the threshold still needs none")
    # A compare request that failed is said, never read as "not contained" or as "contained".
    _, review, _ = decide(_pr(labels=SOUND, body="Authored-on: box"), prefixes, threshold, set(), [_top()], lambda older, newer: None)
    check(review.state == "head-moved" and "could not be established" in review.detail, "an ancestry that could not be established is reported as such and does not pass")
    real_prefixes, real_threshold = read_paths_file(PATHS_FILE.read_text())
    if not real_prefixes or real_threshold <= 0:
        print(f"FAIL control: {PATHS_FILE.name} has no prefix or no `min-changed-lines:` — restoring the path trigger would pass everything")
        bad += 1
    return bad


# --- the live run ----------------------------------------------------------------------------


def gh(*args, check=True):
    out = subprocess.run(["gh", *args], capture_output=True, text=True)
    if check and out.returncode != 0:
        sys.exit(f"gh {' '.join(args[:3])} failed: {out.stderr.strip()}")
    return out


def fetch(number):
    fields = "number,title,body,headRefOid,labels,files,commits,comments"
    pr = json.loads(gh("pr", "view", str(number), "--json", fields).stdout)
    raw = gh(
        "api", "-H", "Accept: application/vnd.github.raw",
        f"repos/{{owner}}/{{repo}}/contents/{CATALOG}?ref={pr['headRefOid']}", check=False,
    )
    slugs = set(CATALOG_HEADING.findall(raw.stdout)) if raw.returncode == 0 else set()
    return pr, slugs


def fetch_declarers(number):
    """The other open pull requests whose `Review-ready` line covers `number`, with their comments."""
    found = []
    for other in json.loads(gh("pr", "list", "--state", "open", "--limit", "500", "--json", "number,body,headRefOid").stdout):
        declared = declaration(other)
        if other["number"] != number and isinstance(declared, tuple) and number in declared[1]:
            other["comments"] = json.loads(gh("pr", "view", str(other["number"]), "--json", "comments").stdout)["comments"]
            found.append(other)
    return found


def is_ancestor(older, newer):
    """Whether commit `older` is contained in `newer`, by GitHub's compare; None when it cannot say."""
    out = gh("api", f"repos/{{owner}}/{{repo}}/compare/{older}...{newer}", "--jq", ".status", check=False)
    if out.returncode != 0:
        return None
    return out.stdout.strip() in ("ahead", "identical")


def gate(number):
    prefixes, threshold = read_paths_file(PATHS_FILE.read_text())
    pr, slugs = fetch(number)
    declarers = fetch_declarers(number) if is_sensitive(pr, prefixes, threshold) else []
    failures, review, why = decide(pr, prefixes, threshold, slugs, declarers, is_ancestor)
    print(f"pull request #{pr['number']} at {pr['headRefOid'][:8]}: {review.state} [{review.status}]")
    print(f"  status text: {review.summary[:139]}")
    print(f"  review: {review.detail}")
    for f in failures:
        print(f"  refused: {f}")
    passes = not failures and review.status == "success"
    if passes:
        print("  passes")
    return pr, failures, review, passes


def post(pr, failures, review):
    # A missing or malformed `Class:` line is a refusal whatever the review says.
    state, text = ("failure", failures[0]) if failures else (review.status, review.summary)
    gh(
        "api", "-X", "POST", f"repos/{{owner}}/{{repo}}/statuses/{pr['headRefOid']}",
        "-f", f"state={state}", "-f", f"context={STATUS_CONTEXT}", "-f", f"description={text[:139]}",
    )
    gh("label", "create", LABEL, "--description", "soundness: its head is declared final and waits for a review from the other machine",
       "--color", "D93F0B", check=False)
    gh("pr", "edit", str(pr["number"]), "--add-label" if review.label else "--remove-label", LABEL, check=False)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--control", action="store_true")
    ap.add_argument("--pr", type=int)
    ap.add_argument("--post", action="store_true")
    args = ap.parse_args()
    if args.control:
        bad = run_controls()
        print("controls:", "all hold" if not bad else f"{bad} did not hold")
        sys.exit(1 if bad else 0)
    if args.pr is None:
        ap.error("give --control or --pr N")
    pr, failures, review, passes = gate(args.pr)
    if args.post:
        post(pr, failures, review)
        # A `Review-ready` line or a review on a stack's top changes the state of the pull requests
        # the line covers, and no event fires on them: bring their status and label in step too.
        declared = declaration(pr)
        if isinstance(declared, tuple):
            open_numbers = {p["number"] for p in json.loads(gh("pr", "list", "--state", "open", "--limit", "500", "--json", "number").stdout)}
            for member in sorted((declared[1] & open_numbers) - {pr["number"]}):
                post(*gate(member)[:3])
    # A posted run reports through the commit status; only a dry run exits non-zero when the pull
    # request does not pass yet (refused, or waiting).
    sys.exit(0 if args.post or passes else 1)


if __name__ == "__main__":
    main()

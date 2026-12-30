# Consumer briefing — the licence file and the usage ledger are removed (2026-12)

> Source of truth: [`licence::status`](../../crates/mununu-core/src/licence.rs) and [`deployment::DeploymentConfig`](../../crates/mununu-core/src/deployment.rs) — surface: CLI+API (`mununu licence status`, `GET /api/v1/licence`, the `licence` field of `GET /api/v1/health` and of every `sv verify-auto` report)

> **Audience:** everyone who runs `mununu` — rosf and monono (subprocess consumers, CI gates in
> the `mununu-sva` image), mununu-ui (the HTTP API), and self-hosted deployments of the bundle.
>
> **Related:** [`docs/licensing.md`](../licensing.md) (rewritten); the two briefings this one
> supersedes, [`2026-11-licence-status.md`](2026-11-licence-status.md) and
> [`2026-11-licence-policy.md`](2026-11-licence-policy.md), kept as history.
>
> **TL;DR — mununu is under the Apache License 2.0 and no longer checks a licence file. Nothing
> stops running after 30 days, on any host; `mununu server` always starts. No action is
> required of any consumer: an old `mununu.lic`, `MUNUNU_LICENSE_FILE`, licence mount or
> `[licensing]` table keeps working and is ignored. Optional: delete them. The one shape change
> is the content of the `licence` object, which now holds one constant.**

## What changed at engine level

No engine, adapter or verdict changes: the licence never reached a verdict, and the code removed
here ran only at start-up and on the status surfaces. Removed: the start-up gate of the CLI
(`enforce_licence`: the stderr line of the evaluation and grace states, the exit 1 of the
expired state, the server's refusal to start), the reading and signature check of `mununu.lic`,
the first-run date file `~/.mununu/first-run` (neither read nor written), the usage ledger
(`usage_ledger`, `MUNUNU_USAGE_LEDGER`, `[licensing] ledger`), and the dependencies
`ed25519-dalek` and `base64`. Kept, with a constant answer: the verb `mununu licence status`
(alias `license`), the route `GET /api/v1/licence`, and the `licence` field of `/api/v1/health`
and of the `sv verify-auto` report. They are kept because removing a route, a verb and a report
field would have been a second breaking change with no gain; no consumer repository reads
`licence.state`, `tier` or `expires` today (searched: rosf, monono, mununu-ui), so the new
value reaches no parser.

### The `licence` object, before and after

| where | 0.5.12 and earlier | now |
|---|---|---|
| `GET /api/v1/health` → `licence`; `sv verify-auto --json` and `POST /api/v1/sv/verify-auto` → `licence` | `{"state": "valid" \| "grace" \| "expired" \| "invalid" \| "evaluation" \| "missing", "tier"?: "evaluation" \| "team", "expires"?: "YYYY-MM-DD"}` | `{"state": "open-source", "licence": "Apache-2.0"}`, always |
| `mununu licence status --json`, `GET /api/v1/licence` | `state`, `source`, `claims`, `days_left`, `reason`, `note`, `evaluation`, `ledger` | `state` (`open-source`), `licence` (`Apache-2.0`), and `notes` (a list of strings) only when the deployment still carries a setting of the removed licence file or ledger |
| `mununu licence status` (text) | `licence: valid` and a block of `key: value` lines | `licence: Apache-2.0 (open source; no licence file is needed or read)`, then one `  note:      …` line per leftover setting |
| stderr of every verb | `mununu: evaluation: N day(s) left of 30 without a licence file (docs/licensing.md)` on a host with no file; a grace line; the refusal text | none of these lines exists |
| exit code | 1 from every verb once the evaluation or the grace days were over | a licence never changes an exit code |

Migration cheat sheet for a reader of the old object: `state` is still a string and still
present; treat `open-source` as "runs" (what `valid` meant). `tier`, `expires`, `claims`,
`days_left`, `source`, `reason`, `evaluation` and `ledger` are absent for good; `licence`
(the SPDX identifier) is new. The schemas
[`licence-status.schema.json`](../api-schemas/licence-status.schema.json) and
[`sv-verify-auto-response.schema.json`](../api-schemas/sv-verify-auto-response.schema.json)
(`LicenceState`, `LicenceSummary`) are regenerated.

### What an old setting does now

| still present | now |
|---|---|
| a `mununu.lic` at any path (valid, expired, or not a licence at all) | not opened |
| `MUNUNU_LICENSE_FILE` | ignored |
| `/etc/mununu/mununu.lic`, as a file or a container mount | not opened |
| `[licensing]` in `mununu.toml`, with `file`, `ledger` or any other key | accepted and ignored (before, an unknown key under it was an error) |
| `MUNUNU_USAGE_LEDGER`, `[licensing] ledger` | no record is written; an existing ledger file is left as it is |
| `~/.mununu/first-run` | not read, not written |

`mununu licence status` and `GET /api/v1/licence` name each of the first five they find in
`notes`. No other verb mentions a leftover licence file on any stream. One line is new on a
verification verb, on stderr only: when the usage ledger is still asked for, `sv verify-auto`
prints `warning: the usage ledger was removed, so no record of this run is written; …` (the
server logs the same as a `warn`), because there mununu does less than the deployment asked.
Standard output and the JSON report do not carry it.

## Per consumer

### rosf

- *What to update on your side:* nothing required. rosf reads no licence field (its mununu
  report reader ignores unknown fields and never names `licence`).
- *What to expect:* the `mununu: evaluation: …` stderr line is gone from every invocation, and
  a long-lived container or a mounted home directory no longer stops after 30 days.
- *Report parsing impact:* none for the fields rosf reads. The `licence` object of the
  `sv verify-auto` report changes content as in the table above.
- *Optional follow-up, yours to decide:* rosf's tool catalogue classes mununu as a licensed,
  opt-in tool under a non-open licence identifier. From the first release that contains this
  change the binary is Apache-2.0; the classification and its documentation can follow.
- *Docker rebuild:* see the table.
- *Test the transition:* in a container with no licence file,
  `HOME=$(mktemp -d) mununu --quiet licence status --json` prints
  `{"state": "open-source", "licence": "Apache-2.0"}` and `ls -A $HOME` shows nothing was written.

### monono

- *What to update on your side:* nothing required. The read-only mount of a licence file at
  `/etc/mununu/mununu.lic` that the formal lane adds when the host has one keeps working: the
  file is not opened.
- *What to expect:* no evaluation line on stderr, and no run that exits 1 for a licence reason,
  `--version` included. With the mount present, `mununu licence status` (only that verb) carries
  one note saying the file is not read.
- *Report parsing impact:* none; monono reads no licence field.
- *Optional follow-up, yours to decide:* the licence mount, the make variable that builds it,
  the workflow notice about a 30-day evaluation, and the places that describe mununu as a
  licensed, opt-in tool can be removed once the engine pin is at or past the release that
  contains this change. Until then they are harmless.
- *Docker rebuild:* see the table.
- *Test the transition:* run the formal lane once with the mount and once without it; the
  verdict lines are the same, and neither run prints a line containing `evaluation` or `licence`.

### mununu-ui

- *What to update on your side:* nothing required. The UI's health check reads `status` and
  `service` only, and no component reads `licence`.
- *What to expect:* `GET /api/v1/health` always carries
  `"licence": {"state": "open-source", "licence": "Apache-2.0"}`; the server never refuses to
  start for a licence reason, so there is no "no `/health` at all" case from that cause.
- *Report parsing impact:* none today. If a licence badge is ever added, the only state is
  `open-source`.
- *Optional follow-up, yours to decide:* the UI repository's own README still names the earlier
  licence; that is the UI's licence statement, not this binary's, and is outside this change.
- *Docker rebuild:* the UI has no Dockerfile; the bundle image that serves it is in the table.
- *Test the transition:* `curl -s localhost:8080/api/v1/health | jq .licence`.

### Self-hosted deployments (the bundle)

- *What to update on your side:* nothing required. An installation made for 0.5.12 or earlier,
  with `./mununu.lic:/etc/mununu/mununu.lic:ro` in its `compose.yaml` and a `[licensing]` table
  in its `mununu.toml`, starts and runs with the new image unchanged. One caution that is
  Docker's and not mununu's: if you delete `mununu.lic` from the host but keep the mount line,
  Docker creates a directory of that name; delete the mount line with the file.
- *What to expect:* `docker compose exec mununu mununu licence status` prints the Apache-2.0
  line and one note per leftover. If you had turned the usage ledger on, no further record is
  written, the existing file is untouched, and each `sv verify-auto` request logs one `warn`
  until the `ledger` line is deleted.
- *The new `compose.yaml` and `mununu.toml`* shipped with the bundle have no licence mount, no
  ledger volume and no `[licensing]` table.
- *Test the transition:* `docker compose up -d && docker compose exec mununu mununu licence status`.

## Docker rebuild table

| Image | Impact | Rebuild required? |
|---|---|---|
| mununu `docker/Dockerfile` | the binary changed (no start-up gate, constant `licence` object) | Yes if consumers pin a version tag |
| mununu `docker/Dockerfile.sva` (`mununu-sva`) | the binary changed; no tool and no pin moved | Yes if consumers pin a version tag |
| mununu `docker/Dockerfile.bundle` (`mununu-bundle`) | the binary changed; `LICENSING.md` in the image is the rewritten page; `deploy/compose.yaml` and `deploy/mununu.toml` beside the tarball lost the licence mount, the ledger volume and the `[licensing]` table | Yes if consumers pin a version tag |
| mununu `docker/Dockerfile.dev` | the dev image builds whatever tree is mounted | Only if the dev workflow requires the new binary |
| mununu `docker/Dockerfile.profile` | profiling image; builds the mounted tree | Only if the dev workflow requires the new binary |
| mununu `docker/Dockerfile.extract`, `Dockerfile.extract-circt`, `Dockerfile.extract-llvm` | `mununu-extract` never read a licence; unchanged | No |
| rosf `docker/Dockerfile`, `docker/Dockerfile.dev`, `docker/Dockerfile.hw`, `docker/Dockerfile.oss-cad` | rosf runs mununu as a subprocess from the mununu image; nothing in these images changes | No |
| monono `docker/Dockerfile.dev`, `docker/Dockerfile.vexriscv` | monono mounts a pinned mununu build; nothing in these images changes | No |
| mununu-ui | no Dockerfile in the repository | No |

## Verification steps for every consumer

```bash
mununu --version                                   # starts, with no licence file anywhere
HOME=$(mktemp -d) mununu --quiet licence status    # licence: Apache-2.0 (open source; …)
curl -s localhost:8080/api/v1/health | jq .licence # {"state":"open-source","licence":"Apache-2.0"}
```

A verdict comparison is not needed: no verdict path changed. It was measured all the same on
the bare host, on the commit before this change and on this one — `context eval` (two models),
`context synth`, `btor2 verify` (three designs), `btor2 check-fsm`, `verify` (two projects) and
`templates`: standard output and exit codes are identical. The SystemVerilog verbs were not
compared (they need the `mununu-sva` image); on them the only difference by construction is the
content of the `licence` object, which the unit test
`the_report_carries_one_constant_licence_whatever_an_old_deployment_still_sets` pins.

## Provenance

- Commit: pending merge — see branch `chore/remove-licence-gate` (on top of
  `chore/relicense-apache-2.0`, which changes the licence text and the crate metadata).
- Decision: the maintainer's ruling of 2026-12-29 to relicense mununu under Apache-2.0, recorded
  in `alignment/in-flight.md`; no issue number.
- Reproducer: `a_verb_runs_with_no_licence_file_however_old_the_first_run_date_is`
  (`crates/mununu-cli/tests/cli_session.rs`), which fails on the parent commit with exit 1.
- Policy: [`docs/policies/cross-repo-impact.md`](../policies/cross-repo-impact.md).

## Not covered here

- Releases 0.5.12 and earlier keep their licence and their licence-file check; this change is
  in no released binary yet.
- The version number and the date of the first Apache-2.0 release.
- The consumers' own wording about mununu's licence (rosf's tool catalogue, monono's lane and
  documents, mununu-ui's README): theirs to change, listed above as optional follow-ups.
- Template packs' `entitlement` field: still reported and not enforced; unchanged.

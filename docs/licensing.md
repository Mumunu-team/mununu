# Licensing

> Source of truth: [`licence::status`](../crates/mununu-core/src/licence.rs#L190) (`mununu licence status`, `GET /api/v1/licence`, the `licence` field of `/api/v1/health` and of every `sv verify-auto` report) — surface: CLI+API

mununu is open source under the **Apache License 2.0** ([`LICENSE`](../LICENSE),
[`NOTICE`](../NOTICE)). Releases 0.5.12 and earlier remain under the licence they shipped with.

**No licence file.** The binary reads no licence file, keeps no first-run date, checks no clock
and never refuses to run for a licence reason: every verb and `mununu server` start on every
host. There is no evaluation term and no usage ledger.

## What the binary reports

```bash
mununu licence status            # human-readable (also: mununu license status)
mununu licence status --json     # the same document as GET /api/v1/licence
curl -s localhost:8080/api/v1/licence
curl -s localhost:8080/api/v1/health | jq .licence
```

```text
licence: Apache-2.0 (open source; no licence file is needed or read)
```

```json
{ "state": "open-source", "licence": "Apache-2.0" }
```

`state` has one value, `open-source`. The same two fields are the `licence` object of
`GET /api/v1/health` and of every `sv verify-auto` report (CLI `--json` and
`POST /api/v1/sv/verify-auto`). The verb, the route and the field are kept so that a client
written for 0.5.12 or earlier keeps finding them; the fields `tier`, `expires`, `claims`,
`days_left`, `source`, `reason`, `evaluation` and `ledger` of those releases are gone, and so are
the states `valid`, `grace`, `expired`, `invalid`, `evaluation` and `missing`. The schema is
[`docs/api-schemas/licence-status.schema.json`](api-schemas/licence-status.schema.json).

## An installation that still has the old settings

> Source of truth: [`licence::notes_for`](../crates/mununu-core/src/licence.rs#L145) — surface: CLI+API

Up to 0.5.12 a signed `mununu.lic` governed whether mununu ran, and an opt-in usage ledger
recorded each `sv verify-auto` run. An installation that still carries their settings keeps
working. Each one is ignored, and none is an error:

| still present | what happens now | what to do |
|---|---|---|
| a licence file (`mununu.lic`), valid, expired or not a licence at all | not opened | delete it |
| `MUNUNU_LICENSE_FILE` | ignored | unset it |
| `/etc/mununu/mununu.lic` (a file, or a container mount) | not opened | delete the file or the mount |
| `[licensing]` in `mununu.toml`, with `file`, `ledger` or any other key | accepted and ignored | delete the table |
| `MUNUNU_USAGE_LEDGER` or `[licensing] ledger` | no record is written; an existing ledger file is left as it is | unset the variable, delete the line |
| `~/.mununu/first-run` (`%USERPROFILE%\.mununu\first-run`) | not read, not written | delete it |

`mununu licence status` and `GET /api/v1/licence` say which of these they found, one line each,
under `notes` (the first-run date file is not looked for):

```text
licence: Apache-2.0 (open source; no licence file is needed or read)
  note:      `[licensing] file` in /etc/mununu/mununu.toml is ignored: mununu reads no licence file and writes no usage ledger; the `[licensing]` table can be deleted
  note:      MUNUNU_LICENSE_FILE is set and ignored: mununu reads no licence file; the variable can be unset
```

No other verb mentions a leftover licence file, on any stream. One line is the exception,
because there mununu does less than the installation asked: when the usage ledger is still asked
for, `sv verify-auto` prints one `warning:` line on stderr (the CLI) or one `warn` in the server
log (the API) saying that no record is written. Standard output and the JSON report do not
change.

## Third-party components

The notices of the files and tools mununu ships or calls are in
[`THIRD_PARTY.md`](../THIRD_PARTY.md) and under [`LICENSES/`](../LICENSES/).

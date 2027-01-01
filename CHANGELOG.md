# Changelog

Changes that a user of mununu sees, newest first. The entries for 0.5.12 and earlier are the
[GitHub release notes](https://github.com/Mumunu-team/mununu/releases); changes to a surface that
another repository consumes are described one by one under
[`docs/consumer-briefings/`](docs/consumer-briefings/).

## Unreleased

### Licence

- **mununu is licensed under the Apache License 2.0 from the next release.** [`LICENSE`](LICENSE)
  holds the unmodified licence text and [`NOTICE`](NOTICE) the copyright line and the notices of
  the third-party files in the repository. The three crates declare `license = "Apache-2.0"`.
- **Releases 0.5.12 and earlier remain under the licence they shipped with** (the Mununu
  Non-Commercial License in each release's archive and at its tag). The change is not
  retroactive.
- New: [`SECURITY.md`](SECURITY.md) (how to report a vulnerability privately),
  [`TRADEMARKS.md`](TRADEMARKS.md) (the name and the logo are not licensed with the code) and
  `CITATION.cff`. [`CONTRIBUTING.md`](CONTRIBUTING.md) now accepts contributions under
  Apache-2.0; the contributor licence agreement it announced is dropped.
- The release archives and the on-prem bundle carry `NOTICE` beside `LICENSE`.
- [`THIRD_PARTY.md`](THIRD_PARTY.md): the caliptra-rtl files are pinned to their upstream commits,
  the lift of the OpenCores I2C core carries that core's notice and is made again from a pinned
  revision, and the extracts and BTOR2 lifts of OpenTitan and Ibex RTL carry the upstream copyright
  line, an SPDX tag and a change notice.
- **The binary no longer checks a licence file.** No `mununu.lic` is read, no first-run date is
  kept and nothing stops running after 30 days; `mununu server` always starts. An installation
  that still has a `mununu.lic`, `MUNUNU_LICENSE_FILE`, a licence mount or a `[licensing]` table
  in `mununu.toml` keeps working: each is ignored, and `mununu licence status` lists the ones it
  finds. `mununu licence status`, `GET /api/v1/licence` and the `licence` field of
  `/api/v1/health` and of the `sv verify-auto` report stay, with one constant answer
  (`{"state": "open-source", "licence": "Apache-2.0"}`); the fields `tier`, `expires`, `claims`,
  `days_left`, `source`, `reason`, `evaluation` and `ledger` are gone
  ([`docs/licensing.md`](docs/licensing.md),
  [the briefing](docs/consumer-briefings/2026-12-licence-gate-removed.md)).
- The release archives and the on-prem bundle carry a first-run example,
  `examples/first-run/safety_demo.btor` (in the image:
  `/usr/share/mununu/examples/first-run/`). The first run in
  [`docs/install.md`](docs/install.md) is `mununu --version` and one verdict on that file, with no
  network; the release smoke runs the same command on the packaged copy.
- **The usage ledger is removed.** `MUNUNU_USAGE_LEDGER` and `[licensing] ledger` are ignored, no
  record is written and an existing ledger file is left as it is; while either is set,
  `sv verify-auto` says so in one stderr `warning:` line.

### Removed

- **`mununu-extract circt` and `mununu-extract llvm` are removed**, with `tools/circt_extract.py` and
  `tools/llvm_extract.py`. An operation they did not know was read as 0 or left out with no
  message, so a property the source violates could hold on the model (mununu#1501,
  [the briefing](docs/consumer-briefings/2026-12-extract-circt-and-llvm-removed.md)).

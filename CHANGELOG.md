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
  and the lift of the OpenCores I2C core carries that core's notice.
- Not changed yet: the binary still performs the licence-file check described in
  [`docs/licensing.md`](docs/licensing.md).

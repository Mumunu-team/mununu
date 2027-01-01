#!/usr/bin/env bash
# Roadmap I2 — the smoke test every release archive passes ON ITS OWN OS before it is packaged
# (.github/workflows/release.yml), and the one a self-hosted install can run from docs/release.md.
#
#   scripts/release_smoke.sh <path-to-mununu> [<path-to-mununu-extract>]
#
# It proves five things, each a line of output: the binary starts and links its libraries
# (`--version` loads libz3 on every OS); `licence status` answers with no licence file on the
# host (exit 0); the CTXDSL front end and the μ-calculus engines run (a summary of the counters
# example); the BTOR2 verb and the engine portfolio decide a tiny design (twocount2c, which
# reaches `bad`); the first-run command docs/install.md documents gives the documented verdict
# on the copy of the example packaged beside the binary. A smoke that does not run the engines would have passed on an archive that
# carried the wrong binary — which is what the release workflow shipped before I2.
set -euo pipefail
M="${1:?usage: release_smoke.sh <mununu> [<mununu-extract>]}"
X="${2:-}"
cd "$(dirname "$0")/.."

echo "== version"
"$M" --version
echo "== licence status (no licence file is needed)"
out=$("$M" --quiet licence status)
echo "$out"
grep -q '^licence: Apache-2.0 ' <<<"$out"
echo "== CTXDSL: context summarize examples/counters/counters.ctxdsl"
# Read whole before it is cut: `head` closing the pipe early fails the writer, and so the script.
out=$("$M" --quiet context summarize examples/counters/counters.ctxdsl)
head -5 <<<"$out"
echo "== BTOR2: btor2 verify examples/btor2/btor2tools_suite/twocount2c.btor2 (JSON summary)"
# The verb is a CI gate: exit 0 = holds / unknown, exit 2 = violated (twocount2c reaches `bad`,
# so 2 is the expected code here); anything else is the binary failing, not a verdict.
set +e
out=$("$M" --quiet btor2 verify examples/btor2/btor2tools_suite/twocount2c.btor2)
rc=$?
set -e
echo "${out:0:400}"
case "$rc" in 0|2) ;; *) echo "release-smoke: btor2 verify exited $rc (not a verdict code)" >&2; exit 1 ;; esac
grep -qE '"outcome"[[:space:]]*:[[:space:]]*"(violated|holds|unknown|bottom|unreachable|reachable)' <<<"$out" \
  || { echo "release-smoke: the BTOR2 verb printed no verdict" >&2; exit 1; }
# The native BMC (over Z3) alone, on the same design: its `violated` proves libz3 was not only
# loaded at start but ran a query on this OS. The portfolio above does not prove it: another
# member may answer first, and the native one then reports nothing.
echo "== BTOR2: the native (Z3) engine alone"
set +e
out=$("$M" --quiet btor2 verify examples/btor2/btor2tools_suite/twocount2c.btor2 --bmc-only --bmc-engine native)
rc=$?
set -e
[ "$rc" = 2 ] && grep -qE '"outcome"[[:space:]]*:[[:space:]]*"violated"' <<<"$out" \
  || { echo "release-smoke: the native (Z3) engine exited $rc without the expected violated — libz3 did not run" >&2; echo "$out" >&2; exit 1; }
# The first run of docs/install.md, word for word: from the folder that holds the binary,
#   ./mununu --quiet btor2 verify examples/first-run/safety_demo.btor   →  "outcome": "violated", exit 2
# The command and the verdict line are kept here once and looked up in the document, so the two
# cannot drift. A binary with no packaged example beside it (a build tree) is not an install:
# the smoke says so and runs the same command on the file the packaging copies.
FIRST_RUN_ARGS="--quiet btor2 verify examples/first-run/safety_demo.btor"
FIRST_RUN_VERDICT='"outcome": "violated"'
echo "== first run: mununu $FIRST_RUN_ARGS"
grep -qF -- "mununu $FIRST_RUN_ARGS" docs/install.md && grep -qF -- "$FIRST_RUN_VERDICT" docs/install.md \
  || { echo "release-smoke: docs/install.md no longer documents this first-run command and verdict" >&2; exit 1; }
case "$M" in /*) m_abs="$M" ;; *) m_abs="$PWD/$M" ;; esac
m_dir=$(dirname "$m_abs")
if [ -f "$m_dir/examples/first-run/safety_demo.btor" ]; then
  first_dir="$m_dir"
else
  echo "   (no examples/first-run beside the binary: not a packaged install; using a copy of examples/btor2/safety_demo.btor)"
  first_dir=$(mktemp -d)
  mkdir -p "$first_dir/examples/first-run"
  cp examples/btor2/safety_demo.btor "$first_dir/examples/first-run/"
fi
set +e
# shellcheck disable=SC2086  # the arguments are the documented words, split on purpose
out=$(cd "$first_dir" && "$m_abs" $FIRST_RUN_ARGS)
rc=$?
set -e
[ "$rc" = 2 ] || { echo "release-smoke: the first-run command exited $rc, the document says 2" >&2; exit 1; }
grep -F -- "$FIRST_RUN_VERDICT" <<<"$out" \
  || { echo "release-smoke: the first-run command did not print $FIRST_RUN_VERDICT" >&2; exit 1; }
if [ -n "$X" ]; then
  # mununu-extract has subcommands and no `--version`; `--help` is its "I start" line.
  echo "== mununu-extract --help (first line)"
  out=$("$X" --help)
  head -1 <<<"$out"
fi
echo "release-smoke: ok"

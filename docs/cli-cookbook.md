# CLI Cookbook

> Concept: common `mununu` invocations grouped by task. The CLI source of truth is `crates/mununu-cli/src/main.rs`; this file is a quick-reference, not a flag manual.

## Mu-calculus evaluation

```bash
mununu context eval context.ctxdsl --formula property_name --automaton automaton_name
```

## Controller synthesis

```bash
mununu context synth context.ctxdsl --formula property_name --automaton automaton_name
```

## Merge context files

```bash
mununu context merge main.ctxdsl sidecar.ctxdsl --output build/
```

## Graph visualization

```bash
mununu context graph context.ctxdsl --output graph.html
```

## Import from external formats

```bash
# XState → synth
mununu context synth machine.xstate \
  --adapter xstate \
  --formula safety \
  --automaton Machine

# SystemVerilog → eval
mununu context eval design.sv \
  --adapter sv \
  --formula safety \
  --automaton FSM
```

## Export controllers to native formats

```bash
# XState
mununu context synth machine.xstate --adapter xstate --formula safety --automaton Machine \
  --output-format xstate --emit-native controller.json

# SystemVerilog
mununu context synth design.sv --adapter sv --formula safety --automaton FSM \
  --output-format systemverilog --emit-native controller.sv
```

## Extraction-spec adapter

```bash
mununu context eval spec.espec.json --mode vulnerable --formula safety --automaton Main
mununu context eval spec.espec.json --adapter extraction --mode fixed --formula safety --automaton Main
```

See [`adapters/extraction.md`](adapters/extraction.md) for mode filtering, property templates, and provenance.

## Templates

```bash
mununu templates --domain agentic     # list agentic-orchestration templates
```

## Read the licence status

```bash
mununu licence status            # licence: Apache-2.0 (open source; no licence file is needed or read)
mununu licence status --json     # the same document as GET /api/v1/licence
```

mununu is under Apache-2.0 and reads no licence file. The verb also lists, one note each, the
settings of the removed licence file and usage ledger an installation still carries; each is
ignored. See [`licensing.md`](licensing.md).

## Agentic orchestration models

Agentic models live in `examples/agentic/` either as native CTXDSL or as XState JSON imported via the XState adapter. See [`adapters/agentic.md`](adapters/agentic.md) and `examples/agentic/README.md`.

## Selecting the predicate source for BTOR2 CEGAR

> Source of truth: [`adapter/btor2/cegar.rs::PredicateSource`](../crates/mununu-core/src/adapter/btor2/cegar.rs#L89) — surface: CLI

The R.5 CEGAR refinement loop accepts three predicate-discovery strategies for the `mununu btor2 cegar` subcommand:

| Value | Mechanism | External dep |
|---|---|---|
| `manual` | User-supplied closure (programmatic use only — not selectable from CLI) | none |
| `wp` (default) | Weakest-precondition heuristic — emits separating predicates over state registers reachable from the failure subgame's classifying transitions that are not yet in the predicate set | none |
| `craig` | Craig interpolation over the exact transition, by a MathSAT 5 subprocess — for a classifying may-but-not-must transition, asks MathSAT for the interpolant that separates the source states that must take it from those that cannot. An iteration whose queries give no predicate refines with `wp` | **MathSAT 5** ([`MUNUNU_MATHSAT_PATH`](external-tools.md#mathsat)) |

```bash
# Default WP — works out of the box, no external deps:
mununu btor2 cegar --file design.btor2 --predicate-source wp

# Craig interpolation (a `mathsat` binary on `$PATH`):
mununu btor2 cegar --file design.btor2 --predicate-source craig

# Explicit MathSAT binary path (checked before `$PATH`):
MUNUNU_MATHSAT_PATH=/opt/mathsat/bin/mathsat mununu btor2 cegar --file design.btor2 --predicate-source craig
```

When `--predicate-source craig` is selected and MathSAT is not found, the run says so in one warning that names `MUNUNU_MATHSAT_PATH`, and every iteration refines with `wp`. When MathSAT is found and a query is not answered (it stopped at its limit, which is fixed at 10 s, or it failed), that iteration refines with `wp` and the run warns once per kind of stop. The verdict is computed either way; only the predicate source differs. cvc5 plays no part in this source: until mununu#1188 the start-of-run check looked for cvc5, so a host with cvc5 and no MathSAT ran `wp` without a word. MathSAT is not bundled, and the `mununu-sva` image does not ship it (checked 2026-11-23); see [`docs/external-tools.md`](external-tools.md#mathsat).

## Preflight a SystemVerilog design for unfaithful partial-write registers

> Source of truth: [`sv_lint_registers`](../crates/mununu-core/src/adapter/sv_verify.rs#L575) — surface: (CLI+API+UI)

`mununu sv lint` lifts a SystemVerilog design and runs purely structural checks — at CI time (~lift cost, **no** model checking, ~0.1 s). Each finding carries a `rule` tag:

- `undriven-partial-write` — a plain-vector `q[hi:lo] <= d` whose unwritten bits the front end models as free inputs. These are exactly the registers a state predicate would be *refused* on by the formal gate, surfaced *before* the minutes-long verify.
- `registered-array-read-moving-address` (mununu#496) — `q <= mem[a_q];` where `a_q` can change in the same cycle `q` is consumed and no register records the correspondence. Satisfied by registering the address alongside the data (`a_d <= a_q;`).

It changes no verdict.

```bash
# Report the unfaithful partial-write registers; exit 2 if any (a CI gate).
mununu --quiet sv lint rtl/mod.sv

# Advisory (report-only, always exit 0):
mununu --quiet sv lint rtl/mod.sv --fail-on none
```

The JSON on stdout lists each flagged `signal` with a `kind` of `"register"` (the root — the register itself) or `"output"` (a downstream combinational output of one). See [`docs/verifying-rtl.md`](verifying-rtl.md) for the soundness background (the mununu#469 guard).

## Lint the clock-domain crossings of a multi-clock design

> Source of truth: [`sv_cdc_lint`](../crates/mununu-core/src/adapter/sv_verify.rs) — surface: (CLI+API)

`mununu sv cdc-lint` classifies every flop that samples another clock's flop (synchronised, logic before the first stage, a capture read by logic, a multi-bit bus with its gray step decided, qualified data, reconvergence, dual-clock memories). The worst row drives `--fail-on`, so an unsafe crossing exits 2. Pulse survival across clocks is functional and runs through SymbiYosys instead; both are described in [`docs/verifying-rtl.md`](verifying-rtl.md) §"Clock-domain crossings".

```bash
mununu --quiet sv cdc-lint rtl/top.sv --top top --reset rst_ni=low
scripts/cdc_formal_sby.sh --top top --mode bmc --depth 20 rtl/top.sv
```

## Verify a design on several independent clocks

> Source of truth: [`per_clock_lift`](../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: (CLI+API)

`mununu sv verify-auto` needs no flag for it: each clock ticks on its own, so a HOLDS is for every relation the clocks can have, and each step of a counterexample names the clocks that tick. The scope and an example are in [`docs/verifying-rtl.md`](verifying-rtl.md) §"Several independent clocks". Run `sv cdc-lint` as well: the model has no metastability.

```bash
mununu --quiet sv verify-auto rtl/fifo.sv --reset rst_n=low --emit-testbench tb --replay
```

## Gate CI on a SystemVerilog design's own assertions (machine-readable)

> Source of truth: [`impl From<&AutoVerifyReport> for SvVerifyAutoResponse`](../crates/mununu-core/src/api/models.rs) — surface: (CLI+API)

`mununu sv verify-auto --json` emits the **same document the HTTP API returns**, described by [`docs/api-schemas/sv-verify-auto-response.schema.json`](api-schemas/sv-verify-auto-response.schema.json) and pinned by a drift test. Parse that; do not parse the human transcript, whose layout is not a contract.

```bash
# every property and its verdict
mununu --quiet sv verify-auto rtl/mod.sv --source rtl/mod_sva.sv --top mod --reset rst_ni=low --json \
  | jq -r '.properties[] | "\(.name) \(.outcome)"'

# declare the design's reset (active-low here): the run starts from the state it leaves and
# holds it inactive; without --reset nothing is held and every input is free, the reset too
mununu --quiet sv verify-auto rtl/mod.sv --top mod --reset rst_ni=low --json \
  | jq -r '.diagnostics.gated_resets[]'

# anything that did NOT translate, with mununu's own reason
mununu --quiet sv verify-auto rtl/mod.sv --reset rst_ni=low --json | jq -r '.unsupported[] | "\(.name): \(.reason)"'

# the ⊥ figure, as a NUMBER (do not parse `detail`, which is prose)
mununu --quiet sv verify-auto rtl/mod.sv --reset rst_ni=low --json \
  | jq -r '.properties[] | select(.outcome=="unknown") | "\(.name) \(.unknown_cells)"'

# what was this run scoped to?
mununu --quiet sv verify-auto rtl/mod.sv --reset rst_ni=low --json | jq '.diagnostics | {frontend, config_values, cutpoints}'
```

**`properties[]` is the verdict record; the `notes` are commentary and must not be counted.** A property that is absent from `properties[]` is not being checked — look for it in `unsupported[]`, which says why.

Exit codes are the usual gate (`0` pass, `2` violated, `3` unknown under `--fail-on unknown`, `1` tool error, `64` usage error, `141` the reader closed the output); `1` implies empty stdout, while `2`/`3` still emit the full document.

### Resume a run the CI killed (roadmap J3)

> Source of truth: [`adapter::resume::parse_breadcrumb`](../crates/mununu-core/src/adapter/resume.rs) — surface: (CLI+API)

```bash
# run 1 — the breadcrumb survives a SIGKILL; the last record per property is its verdict
MUNUNU_VERIFY_AUTO_PARTIAL_JSON=verdicts.ndjson mununu sv verify-auto rtl/mod.sv --reset rst_ni=low --json > run1.json

# run 2 — every row the SAME BUILD decided is carried (`resumed_from`), the rest re-run
MUNUNU_VERIFY_AUTO_PARTIAL_JSON=verdicts.ndjson mununu sv verify-auto rtl/mod.sv --reset rst_ni=low \
  --resume-from verdicts.ndjson --json \
  | jq -r '.properties[] | "\(.name) \(.outcome) \(.resumed_from // "fresh")"'
```

A breadcrumb from another build of mununu is refused (exit `1`), never silently trusted; a resumed row carries its verdict only — no trace, no vacuity finding. Details: [`docs/verifying-rtl.md`](verifying-rtl.md#resuming-a-killed-run---resume-from-roadmap-j3).

### Assert the verdicts you claim (mununu#537)

A gate rarely wants "did it pass" — it wants "did exactly this happen":

```bash
# every property holds, nothing unsupported/unknown/skipped, and EXACTLY 8 of them
mununu sv verify-auto rtl/mod.sv --source rtl/mod_sva.sv --top mod --reset rst_ni=low --expect-all-hold --expect-count 8

# a contrast twin: these must be VIOLATED, every other property must still HOLD
mununu sv verify-auto rtl/faulty.sv --reset rst_ni=low --source rtl/mod_sva.sv --top mod --expect-violated mod_sva_sva_1

# exact per-property claims; an UNNAMED violated is still a failure
mununu sv verify-auto rtl/mod.sv --reset rst_ni=low --top mod --expect 'mod_sva_sva_0=holds,mod_sva_sva_1=unknown'
```

Declaring an expectation **supersedes** `--fail-on` (it must — `--expect-violated` would otherwise exit 2 on the violation you asked for). Exit `4` means "a verdict was not what you claimed"; `1` still means the run itself failed, including a malformed `NAME=VERDICT`.

`--expect-count` is the one that catches a binding that stopped binding: fewer properties, all of them green, which otherwise reads as a clean pass.

## Check that a design's properties are adequate (mutation testing)

> Source of truth: [`mutate_and_compare`](../crates/mununu-core/src/planner/entry.rs#L69) — surface: (CLI+API+UI)

`mununu sv mutate` applies a **named structural mutation** to a SystemVerilog design, re-verifies, and reports whether each property's verdict **flips**. A flip (`holds` → `violated`) confirms the property constrains the mutated behaviour; a property that does *not* flip is the finding — the spec is vacuous with respect to that fault. This is a statement about the **properties**, never a bug report about the design.

```bash
# Discover the mutation targets of a design (every register → stick; reset-mux registers → drop-reset):
mununu sv mutate rtl/counter.sv --list

# Freeze a register and re-verify — exit 2 if NO property catches the fault (a coverage gap):
mununu sv mutate rtl/counter.sv --mutation stick:cnt --engine exact-symbolic

# Remove a register's reset arm (needs the reset free for effect: declare no --reset):
mununu sv mutate rtl/fsm.sv --mutation drop-reset:state_q --engine exact-symbolic
```

The mutation catalog is `stick:<reg>` (freeze a register at its reset value), `drop-reset:<reg>` (remove a register's reset arm), `off-by-one:<reg>[@<const_nid>][:±1]` (perturb a comparison bound the register is checked against, e.g. `cnt < 8` → `cnt < 9`), and `invert-cond:<sig>` (invert a named 1-bit guard at every use site). `sv mutate --list` enumerates all four target classes. A mutation caught by no property maps to the `violated` CI verdict (`--fail-on none` makes it advisory); a mutation that names a missing register or does not apply is a hard error, never a silent no-op.

```bash
# Perturb a threshold and re-verify:
mununu sv mutate rtl/counter.sv --mutation off-by-one:cnt --engine exact-symbolic

# Invert a named guard:
mununu sv mutate rtl/fsm.sv --mutation invert-cond:ready --engine exact-symbolic
```

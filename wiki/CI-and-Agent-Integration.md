# CI and Agent Integration

> **Source of truth:** [`crates/mununu-cli/src/main.rs`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-cli/src/main.rs) (CI-gate exit codes) + [`crates/mununu-core/src/api/server.rs`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/api/server.rs) (HTTP routes) — surface: CLI+API.

This page covers driving mununu from **CI** (GitHub Actions and friends, via the CLI's exit codes) and from an **external agent** that writes RTL (via the HTTP API). For the property vocabulary itself — safety / response-liveness / recoverability and the no-sidecar `sv verify-auto` — see [`docs/verifying-rtl.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/verifying-rtl.md).

Every verdict is one of `holds` / `violated` / `unknown` / `skipped`; a definite `holds` / `violated` is **sound**, `unknown` / `skipped` are honest abstentions.

---

## 1. In CI: the verify verbs are gates

> **Source of truth:** [`FailOn` / `ci_exit_code` / `worst_verdict` / `gate_code`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-cli/src/main.rs) — surface: CLI.

Every verify verb — `btor2 verify` / `verify-liveness` / `verify-recoverability`, the SV-direct `sv verify-liveness` / `verify-recoverability`, `sv verify-auto`, the structural checks `sv lint` / `check-fsm` / `cdc-lint`, and `context eval` (since 0.5: `holds` iff every initial state satisfies the formula, `--sanity` findings count as `unknown`) — maps its verdict to a **process exit code**, so a workflow step fails on a real violation with no JSON parsing.

| Exit code | Meaning |
|-----------|---------|
| `0` | property holds (or all properties hold) — the step passes |
| `2` | a property is **violated** — the step fails |
| `3` | a property is **unknown** *and* `--fail-on unknown` was passed |
| `4` | **an expectation was not met** (mununu#537) — the run worked and disagreed with a `--expect-*` claim. Distinct from `1` (the run failed) on purpose, and it SUPERSEDES `--fail-on`: under `--expect-violated`, `2` would fire on the very violation you asked for. |
| `1` | tool error (missing file, unparseable atom, missing toolchain) |
| `64` | **usage error** — the command line itself was rejected (an unknown flag, a missing argument, a bad value), `EX_USAGE`. Until 0.5 this was clap's `2`, the same code as VIOLATED. |
| `141` | **the output was closed before it was complete** (`mununu … \| head`) — the code a shell gives a program ended by `SIGPIPE`, with no message. The report was cut, so this is never a pass: under `set -o pipefail` the step fails. An output that cannot be written for another reason (a full disk) is a tool error, `1`. |

- **`--fail-on <violated \| unknown \| none>`** picks the gate policy (default `violated`). An undecided `unknown` does **not** fail the build by default — it is "not decided," not "broken." Use `--fail-on unknown` for a strict gate that also fails on `⊥`, or `--fail-on none` for report-only (always exit `0`).
- **`--strict`** (global; `MUNUNU_STRICT=1`) exits non-zero unless the run's strict verdict (`verdict.strict_outcome`) is `holds`: `3` for an `unknown` or `skipped` run and for a run that found no property, `2` for a violated property or an unrealisable `context synth`. On an RTL verb with no `--reset` declared, a `holds` passes only for a universal safety assertion ("at every reachable state, P"); a recoverability or liveness `holds` exits `3` and stderr says to declare the reset. It overrides `--fail-on`. Without it the exit codes are the table's, as before. A gate that must not pass on "not decided" passes `--strict`.
- **Read `verdict.outcome`.** Every verdict verb's JSON carries one `verdict` object for the whole run: its `outcome`, the `reason` when that is `unknown` or `skipped`, the per-outcome `counts`, and the `assumptions` the result rests on (`resets` is `"none-declared"` when no `--reset` was passed, and the result is then not about the design after reset). An empty `properties` list is `unknown` with reason `no properties found`, not a pass. Full description: [`docs/api-schemas/verdict.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/api-schemas/verdict.md) §"Reading a result".
- **`--quiet`** (global) suppresses the `logs/mununu.log` workspace file and the startup banner — errors only to stderr, so the workspace stays clean and stdout is the JSON.

### A GitHub Actions workflow

The SV toolchain (slang + Yosys with yosys-slang's `read_slang`) is not bundled; run in the `mununu-sva` container that pins it.

```yaml
# .github/workflows/verify.yml
name: formal-verify
on: [push, pull_request]
jobs:
  recoverability:
    runs-on: ubuntu-latest
    container: ghcr.io/mumunu-team/mununu-sva:latest   # slang + yosys (read_slang) + mununu
    steps:
      - uses: actions/checkout@v4
      # Fail the PR if the FSM can no longer get back to idle.
      - name: recoverability gate
        run: |
          mununu --quiet --strict sv verify-recoverability rtl/fsm.sv --reset rst_ni=low --target "state_q == 0"
      # Verify the module's own assertions; fail on any violation, allow ⊥.
      # (`--strict` instead would also fail on ⊥, on a skipped property and on a module
      # with no assertion.)
      - name: assertion gate
        run: |
          mununu --quiet sv verify-auto rtl/fsm.sv --reset rst_ni=low --json \
            | tee verify-auto.json
          jq -e '.verdict.outcome != "violated"' verify-auto.json
```

`sv verify-auto` gates on the **worst** property verdict (`violated` > `unknown` > `holds`; a `skipped` property counts as pass). Under `--strict` it gates on `verdict.outcome`, where a `skipped` property, an assertion that was not translated and an empty run are `unknown`. The `--json` stream carries the per-property detail for a summary or `jq` step.

### The zero-input FSM auto-scan (`check-fsm`)

> **Source of truth:** [`fsm_encoding_scan`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/fsm_scan.rs) + `btor2 check-fsm` / `POST /api/v1/btor2/check-fsm` — surface: CLI+API+UI.

Every verb above needs a property or a target atom. **`btor2 check-fsm` needs neither.** It discovers every FSM-like state register, derives each one's set of **legal encodings** from the design itself (the constants its own logic compares it against, plus its start value), and checks — starting from the state the reset you declare leaves (`--reset rst_ni=low`, API `resets`; nothing is inferred, and with no declaration every register the design does not initialise starts at any value) — whether any **illegal encoding** (a value outside that set) is reachable. A reachable illegal encoding (`verdict: violated`) is an unambiguous bug: some input drives the FSM past its enum (an incomplete `case`, a missing `default`, a decoder that emits an out-of-range code).

```bash
# SV-direct: lift + auto-scan in one call. Exit 2 on any reachable illegal encoding.
mununu --quiet sv check-fsm rtl/fsm.sv --reset rst_ni=low   # --fail-on / --quiet / exit codes as above

# Or on a BTOR2 you already have (or lifted with `sv emit-btor2-per-module`):
mununu --quiet btor2 check-fsm fsm.btor2 --reset rst_ni=low
```

Why this and not recoverability? Because reset makes recoverability tautological — with reset free the environment can always assert it to get back to idle, so an FSM trap is invisible; with reset held, every intended reset-recoverable error looks like a trap. Illegal-encoding reachability asks a question reset cannot paper over and design intent cannot excuse: *can the next-state logic, for some input, corrupt the register past its enum?* It is a **safety** property, decided by the word-level reachability portfolio (no bit cap), so it scales past the exact engine. Output is JSON:

```jsonc
{ "file": "fsm.btor2", "fsm_registers_checked": 1, "illegal_encodings_found": 0,
  "registers": [ { "register": "state_q", "legal_encodings": [3,14,16,29,36,41,55,58],
                   "outcome": "holds", "illegal_encoding_reachable": false } ] }
```

A `holds` register provably stays within its encoding (on the real OpenTitan csrng, `state_q`'s 8 sparse encodings are derived automatically; declare its reset with `--reset rst_ni=low`. With the reset declared the scan answers `holds`; with none declared `state_q` may start at any value, so an illegal encoding is reachable, the answer is `violated`, and a `free-start-values` note names `--reset`; measured 2026-12-18).

**`--liveness`: the liveness inventory.** With `--liveness` (API `liveness: true`), each scanned register also gets, from the state the declared reset leaves and with it held inactive: the legal encodings **no path reaches** (`unreachable` — decided by the reach portfolio, no bit cap; a dead enum value is a defect or a leftover), the reachable encodings it can **never leave** (`absorbing` — `AG(reg == v → EF reg ≠ v)` fails, decided by the exact engine), and whether it always gets back to its reset value (`returns_to_reset`, `AG EF`; asked only of a register with a start value — the declared reset's or an initializer's — and `skipped` otherwise). An absorbing state is often intended — a `LOCK` or a fatal `ERROR` only reset clears — so it is listed, not judged; `--terminal state_q=4` (API `terminal: ["state_q=4"]`) moves an intended one to `expected_terminal`. The inventory is report-only: the exit code stays the encoding scan's. Scope: single-register FSMs whose reset is declared (one-hot FSMs split across cells and coupled FSMs are not covered); a raw BTOR2 deadlock is not a question here, since the transition relation is total — "stuck" means absorbing.

```bash
mununu --quiet sv check-fsm rod.sv --top rod --reset rst_ni=low --liveness --terminal state_q=4
```

```jsonc
"liveness": [ { "register": "state_q", "reset_value": 0, "unreachable": [], "absorbing": [],
                "expected_terminal": [4], "returns_to_reset": "violated", "undecided": [] } ]
``` `--max-width <bits>` (default `8`) bounds which registers count as "FSM-like" — a wider register is a datapath / counter and is skipped. A register whose legal set is fewer than 2 values, or already covers every value of its width, has no illegal encoding to reach and is skipped; the portfolio abstains (`unknown`) only when no engine decides.

---

## 2. From an agent that writes RTL: the HTTP API

> **Source of truth:** [`sv_verify_auto_handler`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/api/handlers.rs) + the `/api/v1/sv/*` routes — surface: API.

Start the server (built with `--features api`) on a host that has the SV toolchain:

```bash
mununu server --addr 0.0.0.0:8080
```

An RTL-writing agent has two request styles:

**Check the module's own assertions (no sidecar, no formula):**

```jsonc
POST /api/v1/sv/verify-auto
{ "lift": { "source": "module m(...); ... assert property (...); endmodule" },
  "resets": ["rst_ni=low"],                   // the level at which the reset is ACTIVE
  "must_edge_inference": "smt-hyper-must" }   // sound νμ verdicts; every field but lift.source optional
// → { "properties": [ { "name": "...", "outcome": "holds"|"violated"|"unknown"|"skipped" } ],
//     "unsupported": [ ... ], "notes": [ ... ],
//     "verdict": { "outcome": "holds"|"violated"|"unknown", "reason": "...", "counts": { ... },
//                  "assumptions": { "resets": [ { "signal": "rst_ni", "active": "low" } ], ... } } }
```

**Name any property — including the branching ones SVA cannot express — in one call:**

```jsonc
POST /api/v1/sv/verify-recoverability
{ "lift": { "source": "module m(...); endmodule" }, "target": "state_q == 0", "resets": ["rst_ni=low"] }
// → { "outcome": "holds"|"violated"|"unknown", "property": "AG EF (state_q == 0)", "verdict": { ... } }
```

**The `verdict` object is the contract on this surface**: read `verdict.outcome`, and treat `unknown` (a module with no assertion included) as not passed. Without `resets` the response says `"resets": "none-declared"`, and its result is not about the design after reset.

`POST /api/v1/sv/verify-liveness` (`{request, grant}`) and `/api/v1/sv/verify-recoverability` round out the family; the safety of a module's assertions is `POST /api/v1/sv/verify-auto` (`/sv/verify-bad` was removed in 2026-11: the lift reads the design with its assertions ignored, so nothing could reach the portfolio through it). All return the canonical `outcome`, so the agent gates on `outcome === "violated"`. Every `sv` route takes the design as one `lift` object (`source`, `additional_sources`, `top`, `params`, `lift_overrides`, `cutpoints`, `merge_clock_domains`), the API peer of the CLI's shared lift flags.

**No property to name?** `POST /api/v1/sv/check-fsm { "lift": { "source": "<sv>" } }` lifts the module and auto-scans every FSM register for a reachable illegal encoding, returning `{ fsm_registers_checked, illegal_encodings_found, registers: [{ register, legal_encodings, outcome, illegal_encoding_reachable }] }` — the agent gates on `illegal_encodings_found > 0`. The BTOR2-direct peer is `POST /api/v1/btor2/check-fsm { "content": "<btor2>" }`.

The agent can skip the SV lift entirely and post pre-lifted BTOR2 to `/api/v1/btor2/verify{,-liveness,-recoverability}` — same responses.

---

## 3. What to plan for

- **Toolchain on the host.** `sv verify-auto` and the `sv verify-*` verbs shell out to **slang + Yosys** (yosys-slang's `read_slang`, built into yosys ≥ 0.71 — a yosys without it lifts no SystemVerilog and the error names the fix), discovered via `MUNUNU_<TOOL>_PATH` then `$PATH`. A missing tool is a *structured error / exit `1`*, not a crash. The supported environment is the pinned `docker/Dockerfile.sva` image ([External-Tools](External-Tools)).
- **Assertion-free RTL.** `sv verify-auto` checks the SVA the design *carries*. If the agent emits no `assert property`, use the target-atom verbs (`sv verify-recoverability`, `sv verify-liveness`) to name the property directly.
- **Coverage is a fragment.** Assertions outside the supported SVA fragment come back in `unsupported`; some designs hit the abstraction ceiling and return `unknown`. A definite verdict is sound; treat `unknown` / `skipped` as "not decided here," never as "safe."
- **A recoverability `⊥` is refuted when a trap exists.** For an `AG EF good` row left `⊥`, `verify-auto` first looks for a reachable value of `good`'s register that is closed under every transition (two safety queries on the reach portfolio); a certified trap makes the row `violated` with `decided_by: "trap-certificate"` and the path into the trap. It never produces `holds`, and it is withheld on a cone with an undriven net or a cut point.
- **Safety-⊥ escalation is automatic.** When the cube abstraction leaves a *safety* AG-invariant `⊥`, `verify-auto` retries it with the multi-engine reachability portfolio (exact ⊕ native ⊕ interpolation ⊕ btormc ⊕ Pono ⊕ rIC3) and records a `portfolio-rescue` note if it decides. `--no-rescue` / API `rescue: false` opts out (every ⊥ escalation).

> **Source of truth:** [`escalate_bottom_safety`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: CLI+API.

---

## See also

- [`docs/verifying-rtl.md`](https://github.com/Mumunu-team/mununu/blob/main/docs/verifying-rtl.md) — the property verbs, the no-sidecar flow, and the honest caveats.
- [External-Tools](External-Tools) — installing slang / Yosys (yosys-slang) and the discovery env vars.
- [API-Reference](API-Reference) — the full HTTP surface.

# BTOR2 + SV verb responses — narrative

> Source of truth: [`crates/mununu-core/src/api/models.rs`](../../crates/mununu-core/src/api/models.rs) — surface: API. Machine-readable schemas live alongside as [`*.schema.json`](.) files; this document is the prose you read *before* wiring a consumer to them.

The BTOR2-direct property verbs (`verify`, `verify-liveness`, `verify-recoverability`, `check-fsm`) and their SV-wrapped siblings (`sv/verify-liveness`, `sv/verify-recoverability`, `sv/check-fsm`) all end in the same canonical `PropertyVerdict` vocabulary — `holds` / `violated` / `unknown` / `skipped`. What differs across verbs is *which structured detail* accompanies that verdict.

## The axis map

| Verb pair | Property class | Response type | Detail axis |
|-----------|---------------|---------------|-------------|
| `btor2 verify` | Safety (`bad` unreachable) | `Btor2VerifyResponse` | Per-engine breakdown, soundness-alarm flag |
| `btor2 verify-liveness` / `sv verify-liveness` | Response `AG(a → AF b)` | `Btor2VerifyLivenessResponse` | Reduced-property echo, deciding engines |
| `btor2 verify-liveness --response` / `sv verify-liveness --response` (API `responses`) | Conjunctive `⋀ᵢ AG(aᵢ → AF bᵢ)` | `Btor2VerifyLivenessResponse` | Same as the single response — one merged verdict |
| `btor2 verify-liveness --fairness` / `sv verify-liveness --fairness` (API `fairness`, mununu#477) | Response under fairness `(⋀ⱼ GF fairⱼ) → AG(a → AF b)` | `Btor2VerifyLivenessResponse` | Same shape; empty `fairness` reduces to the plain response exactly |
| `btor2 verify-liveness --justice` (API `justice: true`) | The design's own HWMCC justice lines | `Btor2VerifyLivenessResponse` | `justice[]` per set (`index`, `size`, `outcome`, `decided_by`, `notes`), `converted_from_aiger` |
| `btor2 verify-recoverability` / `sv verify-recoverability` | Recoverability `AG EF good` | `Btor2VerifyRecoverabilityResponse` | Optional `VerdictRefinement` tree (vacuous / config-partition / holds-under / ⊥-hint) |
| `btor2 check-fsm` / `sv check-fsm` | Auto-scan of illegal FSM encodings | `Btor2CheckFsmResponse` | Per-register findings + counts |

The SV wrappers exist so downstream consumers do not need the intermediate `sv emit-btor2` step. They accept SystemVerilog on the wire, lift it with yosys-slang's `read_slang` (the one front end since 2026-11-04; `docs/verifying-rtl.md`), and return the sibling BTOR2 response shape.

## `POST /btor2/verify` — safety portfolio

Schema: [`btor2-verify-response.schema.json`](btor2-verify-response.schema.json)

Runs every available sound reach-portfolio engine (native BMC / k-induction, McMillan interpolation, in-process Boolector when the feature is on, and any external members the binary can locate) against the design's `bad` signal.

```json
{
  "outcome": "holds",
  "reachable_by": [],
  "unreachable_by": ["native_kind", "mcmillan_interp"],
  "contradiction": false
}
```

- `outcome` — the merged canonical answer.
- `reachable_by` / `unreachable_by` — the deciding engines. An `unreachable_by` list of length ≥ 1 is a sound safety proof; a `reachable_by` list of length ≥ 1 is a real counterexample.
- `contradiction` — TRUE only when two sound engines disagree. **Treat this as a soundness alarm**, not a verdict-selection hint: raise it to a human and cross-check the input BTOR2 rather than picking a side.

## `POST /btor2/verify-liveness` — response properties under a fairness assumption (mununu#477 Option B)

Schema: [`btor2-verify-liveness-request.schema.json`](btor2-verify-liveness-request.schema.json) with `fairness` set (response: `btor2-verify-liveness-response.schema.json`). Since 0.5 one route serves every liveness form: `request` / `grant`, `responses`, `fairness`, or `justice`.

Decides `(⋀ⱼ GF fairⱼ) → AG(request → AF grant)` via the Emerson–Lei fair-cycle extension of the plain l2s. The BTOR2 monitor gains one `fairⱼ_seen` latch per fairness atom (each mirroring the existing `b_seen`); `bad = looped ∧ ¬b_seen ∧ ⋀ⱼ fairⱼ_seen`. A reachable `bad` ⇒ a lasso exists that satisfies EVERY fairness constraint AND leaves a request forever ungranted ⇒ VIOLATED. An unreachable `bad` ⇒ HOLDS. Empty `fairness` recovers `verify-liveness` exactly.

Request example:

```json
{
  "content": "<btor2 source>",
  "request": "req == 1",
  "grant": "ack == 1",
  "fairness": ["grant_cpu == 1"]
}
```

Response:

```json
{
  "outcome": "holds",
  "property": "(GF (grant_cpu == 1)) -> AG((req == 1) -> AF (ack == 1))",
  "decided_by": ["native_kind"]
}
```

- `property` echoes the fully-quantified formula for provenance (empty fairness → the plain `AG(...) -> AF(...)` shape).
- Soundness guarantee: the fair-cycle l2s is sound + complete for the response shape (see [`crates/mununu-core/src/adapter/btor2/l2s_monitor.rs`](../../crates/mununu-core/src/adapter/btor2/l2s_monitor.rs) module docs for the construction and Emerson–Lei argument). A useless fairness atom that env satisfies trivially (e.g. `GF (dead_input == 0)` where `dead_input` is not wired to anything) does NOT rescue a genuinely-starving design — validated by the `fair_gated_is_not_rescued_by_useless_fairness` soundness control.

## `POST /btor2/verify-liveness` and `-liveness-all` — response properties

Schema: [`btor2-verify-liveness-response.schema.json`](btor2-verify-liveness-response.schema.json) (shared)

Decides `AG(request → AF grant)` via the standard l2s (liveness-to-safety) reduction, then hands the reduced safety query to the reach portfolio. The `-all` variant does the same for a conjunction `⋀ᵢ AG(aᵢ → AF bᵢ)`.

```json
{
  "outcome": "unknown",
  "property": "AG((st == 1) -> AF (st == 3))",
  "decided_by": []
}
```

- `property` — the reduced formula, echoed for provenance. On the `-all` verb this is the AND of every response's reduction.
- `decided_by` — engines that decided the reduced `bad`-reachability query.

`unknown` here typically means the l2s reduction pushed the bit-width past the portfolio's cap; try `--engine` overrides on the CLI or narrow the atoms.

## `POST /btor2/verify-recoverability` (and `POST /sv/verify-recoverability`) — the deepest response

Schema: [`btor2-verify-recoverability-response.schema.json`](btor2-verify-recoverability-response.schema.json)

Decides `AG EF good` — "from every reachable state, can the design get back to `good`?". This is the recoverability property SVA cannot express, and the one where mununu's structured refinement earns its keep.

```json
{
  "outcome": "unknown",
  "property": "AG EF (state_q == 3)",
  "refinement": {
    "vacuous": null,
    "config_partition": {
      "config_atoms": [["mode", 2]],
      "holds": [[["mode", 0]], [["mode", 1]]],
      "violated": [],
      "unknown": [[["mode", 2]]],
      "vacuous": [],
      "exhaustive": true,
      "engine": "exact-symbolic per-config pin"
    },
    "holds_under": [],
    "bot_diagnosis": {
      "uncertified_counters": [["retry_ctr", 8]],
      "wide_influences": []
    }
  }
}
```

- `outcome` — the CANONICAL (unconditional) answer. A `config_partition` or a non-empty `holds_under` never changes this — a refinement is a diagnostic, not a verdict.
- `property` — the checked formula echoed for provenance.
- `refinement` — present only when the request set `refine`, `config_values`, or `discover_assumptions`. Structured detail:
  - `vacuous` — the recovery target `good` was never reachable from the initial state. Bare `AG EF good` is degenerate then; the plain verdict is misleading.
  - `config_partition` — per-config decided verdicts when `partitions` was requested, every named value included: a single value (`"rst_n=1"`) is a scoped pin, reported as its one cell (mununu#634). Each row is `[(name, u64)]`. `exhaustive: true` means the enumerated cells cover the entire reachable config space. A bare `refine` partitions over nothing: no axis is inferred (mununu#1342; it used to be the reset the design's structure suggested). Name the axis in `partitions`, or declare the reset in `resets` to hold it.
  - `holds_under` — CONDITIONAL results: the property holds under environment assumption `φ`. `kind` names the shape (`InputHold`, `InputConjunction`, `InputFairness`, …). `non_vacuous: true` means the non-vacuity gate passed — `good` is actually reached under `φ`, not just trivially satisfied. `notes` (absent when empty) has one line per portfolio member whose path, in one of the gate's two reach checks, the concrete simulator did not confirm.
  - `bot_diagnosis` — best-effort structural "why ⊥" hint. `uncertified_counters` names counters gating recovery without a ranking certificate; `wide_influences` names wide state/inputs the predicate cube cannot enumerate.
- `engine` — which rung of the recoverability ladder produced the canonical verdict: `"exact"` (the exact-symbolic ROBDD engine), `"exact-reach-restricted"` (its reach-restricted stage — the usual label when the exact run took longer than the ladder's first 2 s slice; the verdict is identical by construction) or `"cube-ladder"` (the predicate-cube ladder, run after the exact engine abstained). Absent only when no engine ran (the target did not parse). Same key on the CLI `btor2 verify-recoverability` document and the `sv verify-recoverability` report.
- `exact_abstention` — present only with `"engine": "cube-ladder"`: the typed reading of the exact engine's abstention before the ladder took over — `bit-cap` (the cone exceeded the admitted width), `arena-overflow` (the bit-blast did not compress), `iteration-budget`, `latency`, `arena-safety`, `deadline`, `cancelled`, `refused-input-atom`, `reach-declined` or `other`. Two `unknown` verdicts used to be indistinguishable here; now one says the exact engine never admitted the cone and the other says it ran out of nodes.

The full refinement tree includes `AssumptionKind`, `VerdictRefinement`, `VacuityWitness`, `ConfigPartition`, `DiscoveredAssumption`, and `RecoverabilityBotDiagnosis`; consult the JSON schema for their exact shape.

## `POST /btor2/check-fsm` (and `POST /sv/check-fsm`) — auto FSM scan

Schema: [`btor2-check-fsm-response.schema.json`](btor2-check-fsm-response.schema.json)

Auto-discovers the design's FSM-like state registers (state registers narrower than `max_width`, default 6 bits), computes each one's legal encoding set from the design's own next-state logic, and reports whether any illegal encoding is reachable — **without the caller naming any property**.

```json
{
  "fsm_registers_checked": 1,
  "illegal_encodings_found": 1,
  "registers": [
    {
      "register": "ctrl_state",
      "kind": "fsm",
      "legal_encodings": [0, 1, 2, 3],
      "outcome": "violated",
      "illegal_encoding_reachable": true
    },
    {
      "register": "retry_cnt_q",
      "kind": "counter",
      "legal_encodings": [],
      "outcome": "skipped",
      "illegal_encoding_reachable": false
    }
  ]
}
```

- `outcome` per register is the same canonical vocabulary. `illegal_encoding_reachable` is a convenience alias for `outcome == "violated"`.
- `register` is the cell's own symbol or a **value-identical** alias of it (`state_q`, the port that mirrors it) — never a next-value wire such as `beat_cnt_d` ([`parser::canonical_register_names`](../../crates/mununu-core/src/adapter/btor2/parser.rs); mununu#633).
- `kind` (mununu#633): `"fsm"` is an enumeration-valued register the scan checked; `"counter"` is a register its own next-state logic steps by ±1 (`cnt + 1`, `cnt - 1`) — its values are a range, not an enumeration, so it is listed with no `legal_encodings` and `"skipped"`, and does not count toward `fsm_registers_checked`. Arithmetic by any other step (`st + 3`) stays `"fsm"`: a computed out-of-enum value is the bug class the scan exists for.
- Wider registers are treated as datapath and skipped (see `default_fsm_max_width` in the source).

## The SV request shapes

Every `sv` route takes the design as one `lift` object (`SvLiftRequest`, since 0.5), the API peer
of the CLI's shared lift flags; unknown keys are refused:

- `source` — the primary SystemVerilog module content; `source_name` — its file name (default
  `<top>.sv`), which `lift_overrides` match.
- `additional_sources` — extra packages / includes / submodules as `FileContent` records.
- `top` — top module for the lift (auto-detected when omitted).
- (no `frontend` field — removed 2026-11-04 with the slang-only lift; a request carrying it is
  refused as an unknown field. The lift is yosys-slang's `read_slang`, reported back as
  `diagnostics.frontend: "yosys-slang (read_slang)"`.)
- `params` (`NAME=VALUE`), `lift_overrides` (lift-only source replacements), `cutpoints`,
  `merge_clock_domains`.

Verb-specific fields (`request` / `grant` / `target` / `responses` / `max_width` / `predicates` / `refine` / `partitions` / `discover_assumptions`) match the BTOR2 sibling's non-`content` fields one-for-one. A downstream consumer that already parses the BTOR2 verbs adds the SV wrappers cheaply.

## Consumer guidance

Same as [`verdict.md`](verdict.md):

- Treat `outcome` as the source of truth; parse structured detail only when the verb ships it.
- Tolerate unknown enum-shaped strings (`AssumptionKind`, `outcome`, `terminated_with`). mununu's stability contract allows additive expansion.
- A `contradiction: true` on `/btor2/verify` is a soundness alarm, not a hint; escalate rather than picking a side.
- `refinement` on `/btor2/verify-recoverability` is optional. Only ask for it (`refine: true`, `partitions: […]`, or `discover_assumptions: true`) when the consumer knows what to do with it — the default path stays minimal.

## Not covered here

- **`POST /btor2/cegar`** and **`POST /sv/cegar`** — the CEGAR refinement-trace endpoint (viewer-shaped); its schema is [`cegar-response.schema.json`](cegar-response.schema.json) (0.5).
- **`POST /sv/verify-auto`** — the flagship BTOR2-free entry with its own richer response tree. Covered in [`verdict.md`](verdict.md).

## See also

- [`README.md`](README.md) — index of every shipped schema file plus the update procedure.
- [`verdict.md`](verdict.md) — narrative for the flagship `sv verify-auto` response.
- [`../verifying-rtl.md`](../verifying-rtl.md) — user-facing walkthrough of each verb from the CLI side.
- [`../policies/cross-repo-impact.md`](../policies/cross-repo-impact.md) — when a wire-format change must ship a briefing.

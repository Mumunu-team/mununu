# API schemas — verdict + verify-auto response

> **Stability:** evolving — see the [stability contract](#stability-contract) at the end of this document. Additions arrive additively (new optional fields); breaking changes ship with a version bump and a consumer briefing under [`../consumer-briefings/`](../consumer-briefings/).
>
> **Source of truth:** [`crates/mununu-core/src/verdict.rs`](../../crates/mununu-core/src/verdict.rs) (types) + [`crates/mununu-core/src/api/models.rs`](../../crates/mununu-core/src/api/models.rs) (JSON views). This document mirrors those types; a divergence between this doc and the code is a `doc`-severity finding.
>
> **Machine-readable schemas** are shipped alongside this file:
> [`sv-verify-auto-request.schema.json`](sv-verify-auto-request.schema.json) +
> [`sv-verify-auto-response.schema.json`](sv-verify-auto-response.schema.json)
> (JSON Schema Draft-07, derived from the Rust types via `schemars`). Consumers
> should code against these for type-generation and validation; this document
> covers the semantics the schema can't express. See [`README.md`](README.md)
> for the consumer flow and drift-detector guarantee.
>
> **Audience:** downstream consumers that parse mununu's `POST /api/v1/sv/verify-auto` JSON responses — ROSF (subprocess `--profile industrial`), monono (direct CLI/API), any custom orchestrator.

Mununu's verify surfaces (CLI, HTTP API, UI) all speak one verdict vocabulary. This document pins down the JSON wire format for the `sv verify-auto` response — the shape downstream tools should code against.

> **mununu#536 — this shape is also the CLI's.** `mununu sv verify-auto --json` emits the *same document* as the HTTP response; both go through one conversion, so the schema and the drift test cover both surfaces. Do not parse the human transcript: its layout is not a contract and has already broken a consumer's gate.

## Reading a result

> Source of truth: [`RunVerdict::derive`](../../crates/mununu-core/src/run_verdict.rs) · [`VERDICT_VERBS`](../../crates/mununu-core/src/run_verdict.rs) · [`gate_code`](../../crates/mununu-cli/src/main.rs) — surface: CLI+API (and the MCP tool `context_eval`)

**Read `verdict.outcome`.** Every verdict verb's JSON carries one `verdict` object, the answer for the whole run, built by one function from the report it sits in. Nothing else in a report moved: the object is added as the last member. Its schema is [`run-verdict.schema.json`](run-verdict.schema.json).

```json
"verdict": {
  "outcome": "unknown",
  "reason": "no properties found",
  "strict_outcome": "unknown",
  "counts": { "found": 0, "holds": 0, "violated": 0, "unknown": 0, "skipped": 0, "unsupported": 0 },
  "assumptions": { "resets": "none-declared", "pins": [], "start_condition": "design-initial-values", "assumes": [] },
  "exhaustive": false,
  "bound": null,
  "notes": [],
  "tool": { "version": "0.5.12", "build": "8e375c1e…" }
}
```

| member | meaning |
|---|---|
| `outcome` | `holds`, `violated`, `unknown` or `skipped`. **`unknown` and `skipped` are not `holds`.** |
| `reason` | present exactly when `outcome` is neither `holds` nor `violated`: why the run did not decide |
| `strict_outcome` | always present. The outcome for a caller that takes nothing on trust about the reset, and what `--strict` exits by. Equal to `outcome` except on an RTL run with no reset declared: see [The strict reading](#the-strict-reading) |
| `strict_reason` | present exactly when `strict_outcome` is not `outcome`: why, and what to declare |
| `realizable` | synthesis only (`context synth`, `btor2 game`): whether a controller exists. `outcome` is `holds` iff it is true |
| `counts` | the properties the run found and what each did; `unsupported` counts the assertions it saw and did not translate |
| `assumptions.resets` | the resets the run held inactive, as `[{ "signal", "active" }]` with `active` the level, `low` or `high`, at which the reset is active; `"none-declared"` on an RTL verb with no `--reset` / API `resets` (a reset input is then free like any other input, so the result is not about the design after reset); `"not-applicable"` on a verb that reads no RTL |
| `assumptions.pins` | the inputs tied to a value |
| `assumptions.start_condition` | `post-reset-of-declared-resets` (the declared reset applied, with the pins tied, until the design settles; a register it does not bring to one value starts at any, mununu#1448), `design-initial-values` (no reset declared: each register at the initial value the design gives it, at any value where it gives none) or `model-initial-states` |
| `assumptions.assumes` | the design's `assume` properties the run applied, by name |
| `exhaustive` | true iff `outcome` is `holds` or `violated`: a statement about every run of the model. There is no bounded pass: a bounded search that finds nothing is `unknown` |
| `bound` | `null` when `exhaustive`; the depth asked of a bounded search that did not decide (`btor2 verify --bmc-only --bmc-k N`) |
| `counterexample` | when `violated`: the key path, in the same document, of the first counterexample (`properties[2].trace`, `trace`, `results[0].witness`) |
| `counterexample_model` | present when `violated` and the report carries a merged-clock caveat (`clock-domains-merged`, or one of the four clock-root notes): `"merged-clock-model"`. The counterexample is a run of the model in which every clock ticks together, not shown to be a run of the design (mununu#1467) |
| `notes` | what the outcome is read with, one line each, the same on every verb: every note of the report at level `soundness-caveat` or `scope-caveat`, as `kind: summary` (from `notes`, `lift_notes`, and a `verify` project's `safety_cube_notes`, there after the source's id), and every entry of a note list of plain strings. Never an `info` note. A note never withdraws `outcome`: what makes a `holds` unsafe to report is an outcome. The strict reading does read the caveats: see [A `holds` beside a caveat](#a-holds-beside-a-caveat-that-says-it-does-not-transfer-mununu1467) |
| `tool` | the version and build of the binary |

The run's outcome is `violated` if any property is; else `unknown` if any property is `unknown` or `skipped`, if an assertion was not translated, or **if the run found no property** (reason `no properties found`); else `holds`. Where a report already has a run-level `outcome` (the single-property verbs, `context eval`, the synthesis verbs), the object says the same.

The verbs that carry it: `sv verify-auto`, `sv verify-liveness`, `sv verify-recoverability`, `btor2 verify`, `btor2 verify-liveness`, `btor2 verify-recoverability`, `btor2 verify-liveness --justice`, `btor2 game`, `verify`, `context eval`, `context synth`, and the HTTP route of each (`btor2 verify-liveness --justice` has none). The advisory verbs (`sv lint`, `sv cdc-lint`, `sv check-fsm`, `btor2 check-fsm`, `sv mutate`, `sv plan`, `sv extract-sva`, the `cegar` drivers) do not: they report findings or the adequacy of a specification, not a verdict about a property of the design. An error document (`{ "verb", "file", "error" }`, exit `1`; an HTTP 4xx or 5xx) carries no `verdict`: the request did not run. `success`, where a response has it, means only that the request ran.

**Exit codes.** They are unchanged by default: `0` unless a property is `violated` (`2`), `--fail-on unknown` adds `3` for an `unknown` property, and `1`, `4` and `64` mean a tool error, an unmet `--expect`, and a usage error. Two additions:

- `--fail-on unknown` now also exits `3` when the run found no property.
- **`--strict`** (any verb; `MUNUNU_STRICT=1`) exits non-zero unless `verdict.strict_outcome` is `holds`: `3` for an `unknown` or `skipped` run, `2` for a violated property or an unrealisable synthesis. It is `--fail-on unknown` applied to the run's strict outcome rather than to each property, so it also fails a `skipped` property and an assertion that was not translated, and it overrides `--fail-on`. When the strict reading changed the exit code, the reason is printed on stderr (`--strict: …`). Expectations declared with `--expect…` still decide the exit code when present.

A script that gates on mununu passes `--strict` and reads `verdict.strict_outcome`.

### The strict reading

> Source of truth: [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) · [`is_universal_safety`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

`outcome` and the default exit code say what the run decided on the model it was given. With no reset declared that model has the reset as a free input and starts from the design's initial values, so some results are not results about the design after reset. `strict_outcome` is the reading that does not take them (the maintainer's ruling of 2026-12-30 on mununu#1410):

| the run | `outcome` | `strict_outcome` |
|---|---|---|
| not RTL (`verify`, `context eval`, `context synth`) | any | the same (one exception for `context synth`, last row) |
| RTL, a reset declared | `violated`, and every violated property carries a `violated-from-free-start` note (a register the declared reset leaves at any value, mununu#1448) | `unknown` |
| RTL, a reset declared | anything else | the same |
| RTL, no reset declared | `holds`, and every property that holds is a universal safety assertion | `holds` |
| RTL, no reset declared | `holds`, and a property that holds is not one | `unknown` |
| RTL, no reset declared | `violated`, and every violated property carries a `violated-from-free-start` note | `unknown` |
| RTL, no reset declared | `violated` otherwise | `violated` |
| RTL, no reset declared | `unknown`, `skipped` | the same |
| any RTL run whose report carries a `reset-tied-not-declared` note | `holds` | `unknown` |
| any RTL run whose report carries a `declared-reset-loads-nothing` note (mununu#1486: no register is loaded at the declared active level, so the declaration only ties the input) | `holds` | `unknown` |
| any RTL run whose report carries a `declared-reset-no-registers` note (the same declaration on a design with no registers: there is no state after reset to miss) | as without the note | as without the note |
| any RTL run whose report carries a `stopped-by-ties` note (mununu#1510: a register the property depends on stops moving because of a `--pin` or an applied assumption, and moves without it), and the request does not accept every register the note names (`--accept-stopped`, API `accept_stopped`); or a `stopped-by-ties-not-decided` note (whether an applied assumption holds an input was not answered), which no flag accepts | `holds` | `unknown` |
| the same, every register accepted | as without the note; `assumptions.accepted_stopped` lists them | as without the note |
| a synthesis whose controller failed its check and is withheld (`controller-does-not-enforce`, mununu#1471) | `unknown` | `unknown` |
| a synthesis whose report carries a `controller-not-checked` note (mununu#1420) | `holds` | `unknown` |
| `btor2 game`, won only because in some state every input breaks a `constraint`, or not checked for that (the report has `no_legal_input`, mununu#1537) | `holds`; `violated` under `--fault`, where the winner is the attacker | `unknown` |
| any run whose report carries a soundness caveat that says no pass transfers to the design (mununu#1467: the merged-clock notes, `memory-past-the-end`, a caveat of a kind not listed below) | `holds` | `unknown` |
| any RTL run whose report carries a soundness caveat that says the model has runs the design lacks (`control-slice`, `blackbox-cut`, `dropped-immediate-assume`, `dropped-assume`), and a violated property that is not a `cover` or `EF` that was not reached (mununu#1484) | `violated` | `unknown` |
| any run whose report carries a soundness caveat that says the model has runs the design lacks (`control-slice`, `blackbox-cut`, `dropped-immediate-assume`, `dropped-assume`), and a property that holds needs a run to exist (it is not a universal safety assertion, and the verb's pass is not about every run) | `holds` | `unknown` |

#### A `holds` beside a caveat that says it does not transfer (mununu#1467)

> Source of truth: [`SOUNDNESS_CAVEAT_READINGS`](../../crates/mununu-core/src/run_verdict.rs) · [`caveat_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

A note at level `soundness-caveat` says the model the run decided on is not the design. `outcome` is what the run decided on that model and is unchanged. `strict_outcome` of a `holds` is `unknown` when the caveat means the pass is not one about the design, with the caveat's kind and summary as `strict_reason`, and `--strict` exits `3`. One table says which caveat means what, and the strict reading is computed from it in one place:

| the caveat | what it says | the strict reading of a `holds` |
|---|---|---|
| `clock-domains-merged`, `clock-rooted-at-black-box`, `clock-undriven`, `clock-constant`, `clock-multi-driven`; `memory-past-the-end` | the model is not shown to have every run of the design | `unknown`, on every verb |
| `control-slice`, `blackbox-cut`, `dropped-immediate-assume`, `dropped-assume` (mununu#1484: a concurrent `assume` of the source that `sv verify-auto` was asked to apply and could not) | the model has every run of the design and more | `holds` for a pass about every run (a universal safety assertion on `sv verify-auto`; `sv verify-liveness`, `btor2 verify`, `btor2 verify-liveness`, `--justice`); `unknown` for a pass that needs a run to exist (a `cover`, recoverability, `btor2 game`) |
| `disable-iff-never-enabled`, `held-in-reset`, `portfolio-soundness-alarm`, `portfolio-rescue-contradiction`; `assumptions-not-applied` (mununu#1468, mununu#1476: `sv verify-recoverability`, and `sv verify-liveness` for a `violated`, report `unknown` beside it; beside a `holds` of `sv verify-liveness`, proved without the assumption, the note is a scope caveat) | already withheld where it was computed | the rows decide |
| `controller-does-not-enforce` | its own rule (mununu#1433, mununu#1471): the controller failed its check and is withheld, and `outcome` is `unknown` already | `unknown` |
| `controller-not-checked` (a scope caveat, read by its kind) | its own rule (mununu#1420): the controller returned was not checked | `unknown` |
| a soundness caveat of any other kind | not classified | `unknown` |

**A `violated` beside a caveat that says the model has more runs than the design** (mununu#1484, the ruling of 2026-12-31): the counterexample may be one of the runs the design does not have (a value of a cut signal the logic behind it never produces, a run an assumption that was not applied excludes). `outcome` stays `violated`, with its trace. `strict_outcome` is `unknown`, with the caveat's kind and summary as `strict_reason`, on the RTL verbs (`sv verify-auto`, `sv verify-liveness`, `sv verify-recoverability`, `btor2 verify`, `btor2 verify-liveness`, `btor2 verify-recoverability`, `--justice`). The exception is a `cover` or an `EF` that was not reached (a formula with `<>` and no `[]`): it fails only for lack of a run, and a model with more runs has no fewer, so it stays a strict `violated`. `--assumes ignore` is a request, not a caveat: the rows are judged without the assumptions and a `violated` is strict.

A `violated` is not withdrawn. Under a merged-clock caveat its counterexample is kept, and `counterexample_model` says which model it is a run of. A `verify` project's cut notes are not read by this rule (open).

**A synthesis whose controller fails its check** (mununu#1433, mununu#1471): the controller the run built was checked on the plant composed with it and failed (`diagnostics.controller_check: "violates"`, the typed note `controller-does-not-enforce` in `notes` and `verdict.notes`). The controller is withheld; `outcome` and `strict_outcome` are `unknown`, `realizable` is absent, and `detail` carries the reason. The run does not say `violated`: it has not shown that no controller exists. **A controller that was not checked** (`controller-not-checked`: an objective the check does not read, such as a controllable diamond; a `parity-game` controller is checked since mununu#1420) is returned with `outcome: holds`; its strict reading is `unknown` with the note's summary as `strict_reason`, and `--strict` exits `3`: a caller that accepts no caveat is asking for a controller shown to work.

A **universal safety assertion** is "at every reachable state, P": on `sv verify-auto`, a row whose `formula` is `nu X. (P && [] X)` with no `<>` and no `mu` in it (an `assert property` with no eventuality); every property of `btor2 verify`. It keeps its `holds` because the run that asserts the reset and then releases it is one of the runs the model has, so every state the design reaches after reset was checked. Recoverability (`AG EF`), response liveness, justice, a `cover` and a game are not universal safety assertions: their `holds` can rest on the environment asserting the free reset, or on something that happened before it.

`strict_reason` names what to do: `--reset SIGNAL=low|high` (API `resets`) on the verbs that take it (`sv verify-auto`, `sv verify-recoverability`, `btor2 verify-recoverability`, `btor2 game`); on `sv verify-liveness`, `btor2 verify-liveness` and `--justice`, which take no reset declaration, it says so (a mununu limitation), and their `holds` is never a strict `holds`. A reset tied with `--pin` is not a declaration.

**A reset tied with `--pin`, or by an `assume` of the source (mununu#1450), at the level the design runs under** (mununu#1431) writes no start state: a register with a declaration initializer starts there, and the reset branch is never taken. When a register the property reads starts at a value that reset would replace, the report carries a `reset-tied-not-declared` note (a scope caveat, in `notes` or `lift_notes`, and in `verdict.notes`); `outcome` is unchanged, and the `strict_outcome` of a `holds` is `unknown` with the note's summary as `strict_reason`, whatever else is declared. Declared with `--reset`, the same register starts at its reset value ([`docs/verifying-rtl.md`](../verifying-rtl.md#a-register-that-starts-at-any-value-free-start-values-violated-from-free-start-mununu1283)).

**A run held in reset is `unknown` on every surface, not only under `--strict`.** When a declared reset or a pin holds the design in reset for the whole run (`--reset rst_n=high` on a reset that is active low, `--pin rst_n=0`), a `holds` says nothing about the design out of reset: `sv verify-recoverability` and `btor2 verify-recoverability` report `outcome: "unknown"` with a `held-in-reset` note (a soundness caveat, in `lift_notes` and in `verdict.notes`), whose summary is `verdict.reason`; `sv verify-auto` reports the row `unknown` with `bottom_reason.kind: "held-in-reset"`. The tied reset is followed through whatever carries it (a reset synchroniser, a shift vector, a filter, mununu#1432 and mununu#1448), and an `assume` of the source that holds a one-bit input at one value is the same tie as the pin (mununu#1450: the note names the assumption). A `violated` is never withheld. What the tool can show, and what it cannot, is in [`docs/verifying-rtl.md`](../verifying-rtl.md#a-run-held-in-reset).

**A `holds` under contradictory assumptions is `unknown` on every surface** (mununu#1449). When `sv verify-auto` applies the design's `assume` statements and its own consistency check finds that no run keeps them all (`assumptions.consistency: "contradictory"`: they contradict each other, the declared reset, a pin, or the design from some cycle on), a row the engines answered `holds` for under them is reported `unknown` with `bottom_reason.kind: "contradictory-assumptions"` and `vacuity.kind: "assumptions-contradictory"`, so `verdict.outcome` and `verdict.strict_outcome` are `unknown` too. Three answers are read by what they rest on (the rulings of 2026-12-30, mununu#1455): a `cover` or an `EF` that is **reached** keeps its `holds`, with an `assumptions-contradictory` note that says the answer stands (the witness is a run prefix on which every applied assumption holds); a `cover` that is **not reached**, and a `violated` of any property that is not a universal safety assertion, are `unknown` with the same `bottom_reason` (the answer may rest on the runs ending where an assumption breaks); a `violated` universal safety assertion is kept. `sv mutate` and a `verify` project over `sv-yosys` sources read the same rows. The verbs that take a restriction of another kind (a BTOR2 `constraint`, a `--fairness` atom) do not check that it leaves a run: [`docs/verifying-rtl.md`](../verifying-rtl.md) says which.

**The caveats travel with the outcome.** `verdict.notes` is not a second verdict, and it is not empty by default: a `holds` with a line in it is a `holds` under that caveat. Two lines matter most to a caller that did not declare a reset:

- `free-start-values: N register(s) start at any value: the design does not initialise them and no reset was declared …`: on `sv verify-auto`, the two recoverability verbs, and `sv verify-liveness` and `btor2 verify-liveness` with atoms, whenever `assumptions.resets` is `"none-declared"` and the design leaves a register without a start value. It is the report's own note, a scope caveat on every verb that reports it (it was `info` on `sv verify-auto` until 2026-12-30, and so was missing here). The recoverability verbs add `no-reset-declared: …`, and `btor2 game` under the clock-and-reset posture says it in its own line.
- a `soundness-caveat` line (`disable-iff-never-enabled: …`, `blackbox-cut: …`, `clock-domains-merged: …`): the report says a verdict may not transfer to the design.

On the liveness verbs a `property-reads-free-start` note beside it names the registers the property reads that start at any value; a `violated` with that note is a strict `unknown`, as on the recoverability verbs: the counterexample may start from a value the reset never leaves there.

`btor2 verify` and `btor2 verify-liveness --justice` report no start-value note, so on them the missing declaration is in `assumptions.resets` and `assumptions.start_condition` only.

### Which field is authoritative

**`properties[]` is the verdict record. `notes[]` is commentary and must never be counted.**

This needs saying because it has bitten a consumer. A note is prose written for a human skimming a terminal — the `coverage-summary` note in particular is a convenience tally, and a harness that counted it under-reported its own coverage. `properties[]` is the answer: one entry per translated assertion, and an assertion **absent** from it is not being checked (look for it in `unsupported[]`, which carries mununu's own reason).

Read the figures from the structured fields, not from prose:

| you want | read | not |
|---|---|---|
| which property this is | `properties[].label` (falls back to `.name`) | `properties[].name` alone — it is positional |
| the verdict | `properties[].outcome` | the `[assert]` transcript line |
| the ⊥ cell count | `properties[].unknown_cells` | `detail` (a sentence containing the number) |
| the violated cell count | `properties[].false_cells` | `detail` |
| why a property was skipped | `properties[].skip_reason` | `detail` |
| why an assertion is missing | `unsupported[].reason` | the `[unsupported]` transcript line |
| a scope caveat to act on | `notes[].level == "scope-caveat"` | string-matching `summary` |
| what the run was scoped to | `diagnostics.config_values` / `.cutpoints` (`.frontend` is provenance, `"yosys-slang (read_slang)"` on every product lift since 2026-11-04) | the `config-concretization` / `control-slice` note prose |

`detail` remains for existing consumers, but it is prose and should be treated as such.

## Contents

1. [PropertyVerdict — the four canonical outcomes](#propertyverdict--the-four-canonical-outcomes)
2. [SvVerifyAutoResponse — top-level shape](#svverifyautoresponse--top-level-shape)
3. [PropertyVerdictView — per-property](#propertyverdictview--per-property)
4. [Trace](#trace)
5. [Model diagnostics + notes](#model-diagnostics--notes)
6. [Unsupported assertions](#unsupported-assertions)
7. [DiscoveredAssumption — refinement-lane fields](#discoveredassumption--refinement-lane-fields)
8. [Stability contract](#stability-contract)
9. [Consumer guidance](#consumer-guidance)

## PropertyVerdict — the four canonical outcomes

Every verify surface reports one of four values as a lowercase string. Wire format:

| Value | Semantics |
|-------|-----------|
| `"holds"` | The property holds on every reachable state / path — a sound proof. Definite. |
| `"violated"` | The property is violated — a real counterexample exists. Definite. |
| `"unknown"` | No engine decided within budget: abstention, over-cap, timeout, or a soundness alarm (contradiction between engines). Definite in intent — never a hidden `Holds`/`Violated`. |
| `"skipped"` | The property was not evaluated: out of the supported fragment, refused by the engine's soundness guard (input-derived antecedent, partial-write havoc, etc.), or filtered pre-run. |

Rust source: [`PropertyVerdict`](../../crates/mununu-core/src/verdict.rs#L23) — `as_str()` at line 155 is the canonical mapping.

**Never treat `skipped` or `unknown` as `holds` in a CI gate.** The default `--fail-on violated` treats both as pass; `--fail-on none` treats both as fail. Choose the polarity your gate actually wants.

## SvVerifyAutoResponse — top-level shape

Rust source: [`SvVerifyAutoResponse`](../../crates/mununu-core/src/api/models.rs#L2657).

```jsonc
{
  "properties": [ /* PropertyVerdictView[] — see below */ ],
  "unsupported": [ /* UnsupportedAssertionView[] — SVA outside the fragment */ ],
  "diagnostics": {
    "state_register_count": 42,
    "blackboxed_modules":   ["some_missing_module"],
    "gated_resets":         ["rst_n=1"],
    "auto_provided_stubs":  ["prim_sparse_fsm_flop"]
  },
  "notes": [ /* VerificationNoteView[] — provenance/scope/soundness notes */ ]
}
```

## PropertyVerdictView — per-property

Rust source: [`PropertyVerdictView`](../../crates/mununu-core/src/api/models.rs#L3495).

```jsonc
{
  "name":               "my_module_sva_0",    // POSITIONAL; re-points on an insertion
  "label":              "my_assertion",        // the SV label; absent when unlabelled
  "kind":               "assert",              // "assert" | "assume" | "cover"
  "formula":            "nu X. ((!req || [] grant) && [] X)",  // as written for an `ltl` annotation row; else the mu-calc lift
  "formula_language":   "mu-calculus",         // "mu-calculus" | "ltl" — how to read `formula`
  "translated":         "...",                  // the mu-calculus the engine decided; present only on an `ltl` row
  "template":           "rtl_never BAD=\"x\"",   // the template instance the row was written as (`@mununu_template` / `--template`); absent otherwise
  "assumes_exempt":     "judged on every ...",   // present when the row's head says `assumes=ignore`: what the modifier did in this run
  "source":             {"file": "dut_sva.sv", "line": 19},   // where the property is written; absent when unknown
  "involves":           [{"file": "dut.sv", "line": 24}],  // the RTL lines of the property's cone; absent when empty
  "outcome":            "holds",               // canonical PropertyVerdict as-string
  "detail":             "cube: 0 false / 12 unknown", // optional; skip reason, cell counts
  "seeded_predicates":  ["req == 1", "grant == 1"],   // atoms auto-seeded for this property
  "trace":              null                   // a Trace on a violated row that carries a path
}
```

**Field-by-field:**

- `name` — **positional**: `<module>_sva_<index>`, or `ann_guarantee_<index>` for a
  `@mununu_guarantee` annotation. *(Corrected in mununu#544: this field was previously documented
  here as "SVA label from the source", which it never was. A consumer reasonably read that and
  pinned an expectation to the label, which did not resolve.)* An insertion mid-file re-points
  every later name, and the pin still resolves — to a different property. Prefer `label`.
- `label` — mununu#544 — the assertion's **SV label**, when it has one (`a_reseed_only_at_a_span_edge:
  assert property …` → `"a_reseed_only_at_a_span_edge"`). This is what the author wrote, so a
  reorder is a no-op and a rename is a hard error. Absent for an unlabelled assertion and for
  every `@mununu_guarantee` annotation. **`--expect NAME=VERDICT` accepts either**, label first.
- `kind` — `"assert"` / `"assume"` / `"cover"`.
- `formula` — the property as its author wrote it when that was not mu-calculus (an `@mununu_guarantee ltl …` row shows its LTL, 2026-10-29); otherwise the mu-calc string the engine actually evaluated, round-trip-parseable via `mu_calculus::parser::parse`.
- `formula_language` — `"mu-calculus"` | `"ltl"`: how to read `formula`.
- `translated` — the mu-calc string the engine evaluated, present only when `formula` is written in another language (an `ltl` row); absent otherwise. `translated ?? formula` is always mu-calculus.
- `template` — the template instance the row was written as, e.g. `rtl_reachable TARGET="state_q == 3"` (a `@mununu_template` annotation or a `--template` flag; 2026-10-30); `formula` is what it instantiated to. Absent for every other row.
- `assumes_exempt` — present when the row's annotation head says `assumes=ignore` (2026-10-30): under `--assumes precondition` with applied assumptions the row was judged on every trace while the others were judged under them; in any other mode the modifier changed nothing and this says why.
- `source` — where the property is written (2026-10-30): an SVA row's assertion statement (slang's AST, joined on `name` and `label`), an annotation row's `@mununu_guarantee` comment. Absent for a template row and when unknown. Text: `source: file:line`.
- `involves` — the RTL lines of the property's cone of influence (2026-10-30): the declaration, the `always` block(s) and every writing statement of each register, input and named wire the property depends on, sorted by file and line. The cone's code, not a causal slice of a counterexample. Absent when the source map placed nothing in the cone. Text: `involves: file:a-b, c; other.sv:d` (runs collapsed).
- `outcome` — one of the four canonical `PropertyVerdict` values. This is the field to gate on.
- `detail` — human-facing extra: `"cube: <false> false / <unknown> unknown"` for cube verdicts; `"skip-<reason>"` for skips (see the skip-reason catalog below). Optional.
- `seeded_predicates` — the abstraction-cube atom strings seeded for this property. Empty for engines that don't use a cube.
- `trace` — see [Trace](#trace) below. Present on a `violated` row that carries a path (safety via native BMC, liveness lassos, trap paths, unreachable `EF` targets); absent otherwise.

## Trace

Rust source: [`Trace`](../../crates/mununu-core/src/api/models.rs) + [`CexCellView`](../../crates/mununu-core/src/api/models.rs). The one counterexample shape since 0.5, on every verb that returns a path (`sv verify-auto` rows, `btor2 verify` with `--witness` / a fault `--target`, cegar, the `btor2 game` starvation lasso):

```jsonc
{
  "kind": "lasso",                 // finite | lasso | trap | unreachable | attack
  "steps": [
    { "cycle": 0, "state":  [ { "register": "st_q", "value": 0, "hex": "0x0", "bits": 2 } ],
                  "inputs": [ { "register": "req",  "value": 1, "hex": "0x1", "bits": 1 } ] },
    { "cycle": 1, "state":  [ { "register": "st_q", "value": 1, "hex": "0x1", "bits": 2 } ] }
  ],
  "loop_start": 1,                 // lasso only: the step the last one loops back to
  "unreachable_target": [],        // unreachable only: the atoms no path reaches
  "sources": [                     // the legend: where each cell the trace shows lives in the RTL
    { "cell": "state_q", "kind": "register",
      "declared": { "file": "pump_pair.sv", "line": 32 },
      "assigned": [ { "file": "pump_pair.sv", "line": 52 } ] },
    { "cell": "flow", "kind": "input", "declared": { "file": "pump_pair.sv", "line": 25 } }
  ],
  "slice": [                       // the trace-relative slice (2026-10-30): per cycle, the lines that decided
    { "cycle": 2, "lines": [       //   the values the property read — the branch taken, the operands that controlled it
        { "file": "pump_pair.sv", "line": 42, "text": "IDLE: if (start_cmd) next = RUN_A;" } ] }
  ],
  "slice_status": { "status": "exact" },   // "exact" | "widened" | "unavailable", with `reason` when not exact
  "repair_candidates": [           // --localize / localize: true — registers whose next-state function, freed at
    { "register": "state_q",       //   `cycles` with the trace's inputs fixed, let the property survive the trace;
      "cycles": [1], "values": ["0x3"],   //   ranked: not read by the property first, closest-acting first
      "lines": [ { "file": "lane_arbiter.sv", "line": 52 } ],
      "reads_property": false }
  ],
  "localization": { "status": "done" },  // "done" | "partial" | "none" | "unavailable", with `reason` when not done
  "replay": {                      // when a Verilator testbench was requested
    "testbench": { "tb_cpp": "…", "makefile": "…", "checks": 16, "skipped": [] },
    "gtkw":   "…",                  // replay.gtkw: the GTKWave save file for the trace's signals
    "dir":    "tb/alternates",      // CLI only: where the files were written
    "result": {                     // --replay / replay: true — the bench built and run
      "outcome": "match",           // "match" | "mismatch" | "unavailable"
      "reason": null,               // unavailable: Verilator or make missing, a compile error
      "checks": 16, "mismatches": 0,
      "first_mismatch": null,       // mismatch: {cycle, register, got, expected}
      "assertions": [],             // Verilator's `Assertion failed` lines on the final state
      "vcd_bytes": 2037,            // replay.vcd, when `make trace` wrote it
      "verilator": "5.0xx",
      "log": "MATCH\nwrote replay.vcd"
    },
    "not_generated": "…"            // instead of `testbench`: why no bench could be written for this design
  }
}
```

- `sources` — the legend (2026-10-29): the first step's registers then its inputs, each with its
  declaration and, for a register, the `always` block(s) driving it — from yosys's netlist
  attributes when present, from slang's AST otherwise (one front end, yosys-slang, since
  2026-11-04); `diagnostics.source_map.status` is `available`, `partial` (with what is missing in
  `reason`) or `unavailable`; the key is omitted when nothing could be placed.
- `slice` — the trace-relative slice (2026-10-30): for each step `cycle`, the RTL lines that
  decided the values the property read at that step, each with `file`, `line` and `text` (the line
  as written, trimmed, ≤ 72 chars, when the run holds the source). The branch taken and the operands
  that controlled it, nothing else — the row's `involves` statements that ran, plus the branch headers
  (`case`, `if` lines) that selected them. Omitted when empty.
- `slice_status` — `exact` (every cell on the path evaluated), `widened` (a cell type the evaluator
  does not know kept its whole fan-in; `reason` names the types — the slice is never smaller than
  the truth) or `unavailable` (`reason`: no netlist because the model was a BTOR2 given directly,
  the property reads no public net). Present on every RTL
  trace a slice was attempted for; absent on a CTXDSL path.
- `repair_candidates` — present when `localize` / `--localize` was requested and found candidates
  (2026-10-30): the registers whose next-state function, freed at `cycles` (with the override
  writing `values`, hex) while the trace's inputs are fixed, let the property survive the trace;
  `lines` are the statements that write the register; `reads_property` marks a register the property
  reads directly (its own bucket, last). Candidates, never causes: ranked by how close to the
  violation the change acts.
- `localization` — present when `localize` ran on the row: `done` | `partial` | `none` | `unavailable`,
  with `reason` when not `done`.
- `replay` — present when `emit_testbench` / `--emit-testbench` was requested on a row with a path:
  `testbench` (the files), `gtkw` (the GTKWave save file), `dir` (CLI only) and, under `replay: true` /
  `--replay`, `result` — the simulator's verdict, with `outcome: "unavailable"` and a `reason` when
  the bench could not run (2026-10-29). When no bench could be written for the design at all — a
  source path or a top module name the bench's `Makefile` cannot name — `testbench`, `gtkw` and
  `dir` are absent and `not_generated` carries the reason (2026-11-22, mununu#1176).

- `finite` — reset → the failing step (a safety violation). `lasso` — a prefix and a cycle repeated forever (a liveness stall). `trap` — reset → a closed trap the target is never reached from again (a refuted `AG EF` decided by the trap certificate). `unreachable` — no steps; `unreachable_target` lists the atoms. `attack` — one step per cycle with the fault injections on `steps[].faults` (`{site, value, hex}`); the adversary records injections, not states.
- `state` / `inputs` are register cells: `value` when it fits 64 bits (else `null`), `hex` and `bits` always. A CTXDSL step names its state in `state_name` and the transition's labels in `labels`.
- A cegar counter-trace lists each step's predicates as 1-bit cells; a game starvation lasso's cells carry the value's bit length in `bits` (the lasso records no widths).

## Model diagnostics + notes

**`diagnostics`** — one object per response:

- `state_register_count` — total state register lines in the lifted BTOR2.
- `blackboxed_modules` — modules instantiated with no body (cut to free inputs). A non-empty list often explains a `skipped` verdict.
- `gated_resets` — reset inputs the run pinned inactive at model level (`"<signal>=<value>"`). A `disable iff` is never dropped from a formula; where it reads a pinned reset the formula shows the reset's value.
- `auto_provided_stubs` — cut flop primitives (e.g. `prim_sparse_fsm_flop`) for which a behavioural stub was auto-injected so the register survives the lift.

**`notes`** — provenance / scope / soundness paragraph objects. Each has:

- `kind` — kebab-case category, e.g. `"config-concretization"`, `"antecedent-shadow"`, `"parameter-override"`, `"control-slice"`, `"lift-retry"`.
- `level` — `"info"` | `"scope-caveat"` | `"soundness-caveat"`.
- `summary` — one-line human line.
- `detail` — longer explanation of the why + implication.
- `items` — structured operands (e.g. `["cfg_detect_timer_i=7"]`).

Every verdict-modifying decision (config pin, parameter override, cut point, reset gating, antecedent shadow, etc.) is echoed in `notes`, so verdict provenance is explicit.

## Unsupported assertions

Rust source: [`UnsupportedAssertionView`](../../crates/mununu-core/src/api/models.rs#L2433). One entry per SVA that could not be translated:

```jsonc
{ "name": "some_property", "kind": "assert", "reason": "unbounded ##[m:$] delay in sequence antecedent" }
```

Unsupported assertions are **surfaced honestly**, never silently dropped. Reasons are terse; the SVA fragment is documented at [`docs/verifying-rtl.md`](../verifying-rtl.md).

## DiscoveredAssumption — refinement-lane fields

`sv verify-auto` doesn't emit `holds_under` today — that field is populated by the recoverability verb's `--discover-assumptions` flow (see [`crates/mununu-core/src/verdict.rs`](../../crates/mununu-core/src/verdict.rs#L148)). Documented here for completeness because both fields share the `PropertyVerdict` vocabulary:

```jsonc
{
  "phi":         "GF(en == 1)",             // human-readable predicate over named inputs
  "kind":        "input_fairness",          // input_hold | input_conjunction | input_schedule
                                            // reset_eventually | env_strategy
                                            // input_fairness | input_fairness_conjunction
  "non_vacuous": true,                      // gate: does `good` actually get reached under phi?
  "engine":      "exact-symbolic per-cell", // provenance
  "notes":       ["ic3: the path it found was not confirmed on the concrete simulator (…); …"]
                                            // absent when empty: one line per portfolio member
                                            // whose path, in one of the gate's two reach checks,
                                            // the concrete simulator did not confirm
}
```

**Critical semantic:** a discovered assumption is a **CONDITIONAL** result. The canonical `PropertyVerdict` remains `unknown` even when a non-vacuous `phi` is found. Consumers must not read `holds_under.length > 0` as "the property holds"; it means "the property would hold under `phi`, and we still don't know unconditionally."

## Stability contract

- **`PropertyVerdict` values** (`"holds"` / `"violated"` / `"unknown"` / `"skipped"`) are **stable**. Adding a new variant would be a breaking change and requires a policy-mandated consumer briefing.
- **`SvVerifyAutoResponse` field shape** is **additive-evolving**: new optional fields land as `#[serde(default)]` (no consumer action required); renaming or removing a field requires a briefing.
- **`PropertyVerdictView` field shape** is **additive-evolving**. Same additive rule.
- **`kind` values on `VerificationNoteView`** are **evolving**: new categories land regularly (each landing carries a note-kind description in a briefing); consumers must treat unknown `kind` as informational (do not error on unknown kinds).
- **`level` values on `VerificationNoteView`** are **stable**: `"info"` | `"scope-caveat"` | `"soundness-caveat"`.
- **`AssumptionKind` values** are **evolving-adding** (each new variant lands with a briefing). Serialized as `snake_case`.
- **Counterexample two-shape polymorphism** (stall-lasso vs unreachable-target) is **stable**: `prefix`/`cycle` for lasso, `unreachable_target` for reachability.

Anything under `notes[].detail` or `notes[].summary` is human-facing prose — **do not string-match against it**. Use `notes[].kind` + `notes[].items` for structured signals.

## Consumer guidance

**For a CI gate**, the minimal parse is:

```js
const bad = report.properties.filter(p => p.outcome === "violated");
process.exitCode = bad.length > 0 ? 2 : 0;
```

Or with the mununu-native semantic — treat both `violated` and `unknown` as failures unless you know you're OK with unknowns:

```js
const bad = report.properties.filter(p => p.outcome === "violated" || p.outcome === "unknown");
```

**For a differential oracle** across two mununu invocations (e.g. shadow-synth on/off): compare `properties[i].outcome` per property. Verdicts that flip between `holds` and `violated` are a soundness alarm; verdicts that gain a definite value from `unknown`/`skipped` are precision gains.

**For a downstream that ingests a stream of verdicts:** always guard against unknown `kind`/`level`/enum values with a default branch. mununu's stability contract permits additive expansion; consumers that error on unknown enums will fail-open on the additive cases.

**For version pinning:** the `Cargo.toml` version is not currently a semantic-version stability commitment. Every downstream that depends on the wire format should either:
- Pin a specific mununu binary version and refresh on a schedule, OR
- Subscribe to consumer briefings under [`../consumer-briefings/`](../consumer-briefings/) and adopt each briefing on its own cadence.

**For error handling:** an HTTP 400 from the API means the request itself was rejected (malformed source, bad flag value); the response body is a `{ "error": string }` shape, not `SvVerifyAutoResponse`. An HTTP 500 means an unexpected engine failure; retry with the same input is usually safe.

## Related

- [`docs/verifying-rtl.md`](../verifying-rtl.md) — user-facing prose on the verify surfaces.
- [`docs/policies/cross-repo-impact.md`](../policies/cross-repo-impact.md) — when a wire-format change requires a consumer briefing.
- [`docs/design/antecedent-shadow-synthesis.md`](../design/antecedent-shadow-synthesis.md) — history: the shadow synthesis was removed in mununu#677 (it checked a `|=>` consequent one cycle late); a `skipped` verdict on an input-reading atom flips to a definite one by inputs-in-the-state, and `no_input_state: true` restores the refusal. `no_antecedent_shadow` is accepted and ignored.
- Consumer briefings that touched this surface:
  - [`../consumer-briefings/2026-08-antecedent-shadow-synth.md`](../consumer-briefings/2026-08-antecedent-shadow-synth.md)
  - [`../consumer-briefings/2026-08-multi-atom-antecedent-shadow.md`](../consumer-briefings/2026-08-multi-atom-antecedent-shadow.md)
  - [`../consumer-briefings/2026-08-no-antecedent-shadow-flag.md`](../consumer-briefings/2026-08-no-antecedent-shadow-flag.md)
  - [`../consumer-briefings/2026-08-sv-mutate-param-api-parity.md`](../consumer-briefings/2026-08-sv-mutate-param-api-parity.md)

# Consumer briefing: one `verdict` object per run, `--strict`, `context synth --json` (2026-12)

> Source of truth: [`RunVerdict::derive`](../../crates/mununu-core/src/run_verdict.rs) · [`gate_code`](../../crates/mununu-cli/src/main.rs) · [`attach_run_verdict`](../../crates/mununu-core/src/api/server.rs) — surface: CLI+API (and the MCP tool `context_eval`)

**Audience:** anything that reads a mununu JSON report or its exit code: rosf, monono, mununu-ui, a CI step, an agent over the HTTP API or MCP.

## TL;DR

- **Every verdict verb's JSON gains one member, `verdict`**, the answer for the whole run: `outcome`, `reason`, `counts`, `assumptions`, `exhaustive`, `bound`, `counterexample`, `notes`, `tool`. It is the last member of the document. **No existing member moved, was renamed or changed value.** A reader that ignores unknown members is unaffected.
- **A run that found no property is `unknown`** in the object, reason `no properties found` (it used to be an empty `properties` list that folds to a pass). A `skipped` property or an assertion that was not translated also makes the run `unknown`.
- **The reset assumption is in the result:** `verdict.assumptions.resets` is the declared resets with their polarity, or `"none-declared"`. With none declared the RTL verbs also print one line saying so and naming `--reset`: on standard error where standard output is JSON, as the first line of the text output of `sv verify-auto`. No verdict changes.
- **Default exit codes are unchanged.** New, opt-in: `--strict` (any verb) or `MUNUNU_STRICT=1` exits `3` for an `unknown` or `skipped` run and for a run with no property, `2` for a violation or an unrealisable synthesis.
- **One exit code does change, under a flag:** `--fail-on unknown` now exits `3` on a run that found no property (it exited `0`).
- **`context synth --json`** prints what `--dump-json FILE` writes, plus `verdict`, as one document on standard output; the prose goes to standard error. `--dump-json` is unchanged, except that the GR(1) document gains `"outcome"` beside `"realizable"`.
- **Text output:** `sv verify-auto` and `verify` end with a line `verdict: <outcome>[: <reason>]`.
- **MCP `context_eval`:** `structuredContent` gains the same member as the HTTP body, and the text now starts with `verdict: <outcome>`.

Full description of the object: [`docs/api-schemas/verdict.md`](../api-schemas/verdict.md) §"Reading a result".

## Where the object appears

| verb | HTTP route | object |
|---|---|---|
| `sv verify-auto` | `POST /api/v1/sv/verify-auto` | yes |
| `sv verify-liveness` (all three forms) | `POST /api/v1/sv/verify-liveness` | yes |
| `sv verify-recoverability` | `POST /api/v1/sv/verify-recoverability` | yes |
| `btor2 verify` | `POST /api/v1/btor2/verify` | yes |
| `btor2 verify-liveness` (all forms) | `POST /api/v1/btor2/verify-liveness` | yes |
| `btor2 verify-recoverability` | `POST /api/v1/btor2/verify-recoverability` | yes |
| `btor2 verify-liveness --justice` | none | yes (CLI) |
| `btor2 game` | `POST /api/v1/btor2/game` | yes |
| `verify` (project) | `POST /api/v1/verify` | yes |
| `context eval` | `POST /api/v1/context/eval`, MCP `context_eval` | yes |
| `context synth` | `POST /api/v1/context/synth` | yes (CLI under `--json`) |
| `sv lint`, `sv cdc-lint`, `sv check-fsm`, `btor2 check-fsm`, `sv mutate`, `sv plan`, `sv extract-sva`, `sv cegar`, `btor2 cegar` | their routes | no: findings or spec adequacy, not a verdict about a property |
| an error (`{verb, file, error}`, HTTP 4xx / 5xx) | any | no: the request did not run |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `verdict` arrives as a new top-level member of every report it reads; its reader keeps unread members and lists them (`unread_fields`), so the name will show up in that list. `context synth --dump-json` for GR(1) gains `outcome` | none required. Reading `verdict.outcome` replaces its own fold over `properties[]` when it re-pins |
| **monono** | it reads the text output of `sv verify-auto`: one new first line when no `--reset` is passed, one new last line `verdict: …`. Neither matches the patterns `verify/lib.sh` greps (`[assert]`, `[unsupported]`, the note prefixes) | none required. `--strict` is available for the gates that must not pass on `unknown` |
| **mununu-ui** | the HTTP responses of the verdict routes gain `verdict`; its typed client ignores unknown members | none required. Showing `verdict.reason` and `verdict.assumptions.resets` is a follow-up |
| **gtm-vg** | its checker reads the text output of `context eval`, which is unchanged; `--json` gains `verdict` | none |

## Schema files

New: `run-verdict.schema.json`. Gain the optional `verdict` property and the object's definitions: `sv-verify-auto-response`, `sv-verify-recoverability-report`, `sv-verify-liveness-report`, `sv-verify-liveness-all-report`, `btor2-verify-response`, `btor2-verify-liveness-response`, `btor2-verify-recoverability-response`, `btor2-game-response`, `context-eval-response`, `context-synth-response`. `success` in the context responses is now described as "the request ran". The `verify` project report and `btor2 verify-liveness --justice` have no published schema; they carry the object all the same.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

No image sets `MUNUNU_STRICT` in this change: turning it on in a published image changes that image's exit codes and is a separate, announced step.

## Provenance

- **Answers:** #1410 (items 1, 2 and 4), #1415, #1416.
- **Class:** `run-result-read-from-parts` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `the_run_outcome_is_the_worst_of_the_properties`, `a_run_that_found_no_property_is_unknown_with_the_reason`, `the_reset_assumption_is_in_the_object_for_every_declaration_state`, `every_verdict_route_answers_with_the_run_verdict_and_it_agrees_with_the_report`, `every_verdict_verb_prints_the_run_verdict_and_default_exit_codes_are_unchanged`, `the_gate_is_unchanged_by_default_and_strict_fails_everything_but_holds`; in the image, `e2e_every_sv_verdict_route_answers_with_the_run_verdict`.
- **Consumer readers checked (2026-12-29):** none of rosf, monono, mununu-ui, gtm-vg rejects an unknown member of a mununu report; the strict readers found there parse their own configuration files.

## Not covered here

- **A reset declared with the wrong polarity, or an input pinned so the design never leaves reset, still gives a `holds`** (#1410 item 3). The object shows the assumption; nothing detects that it leaves no state outside reset.
- `sv verify-liveness` takes no reset declaration, on either surface.
- The object carries no hash of the inputs: a report does not identify the sources it was computed from.
- In a `verify` project, a `safety_cube_results` row that is `violated` makes `verdict.outcome` `violated`, while the default exit code still reads `property_verdicts` only.
- The `cegar` drivers and the advisory verbs have no `verdict` object.

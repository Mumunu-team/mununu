# Consumer briefing: a controller may be allowed to disable every controllable move (2026-12)

> Source of truth: [`ControllerSynthesisOptions::may_disable_all`](../../crates/mununu-core/src/context/mod.rs), [`RealizedContext::may_disable_all_for`](../../crates/mununu-core/src/context_dsl/realize.rs) — surface: CLI+API

**Audience:** anyone who synthesises a controller from a CTXDSL model (`mununu context synth`, `POST /api/v1/context/synth`, a `controllers { }` block), or who reads the result.

## TL;DR

- **Nothing changes unless you ask.** By default a controller still has to leave one controllable move wherever the plant has one. A model, request or command that does not mention `may_disable_all` gets the answers and the JSON it got before.
- **New opt-in, one name on every surface.** `may_disable_all = true;` in a `controller { … }`, `"options": { "may_disable_all": true }` on the synth route, `--may-disable-all` on `context synth`. With it the controller may withhold every controllable move of a state and idle there.
- **What it makes realizable:** a safety objective at a state whose every controllable move is bad (an interlock whose only controllable move is the one to withhold). Idling counts as staying in the state, so a "reach the goal" objective is never satisfied by stopping.
- **A request only opts in.** If the model declares `may_disable_all = false;` for the same automaton and formula, a request that asks for the option is an error (HTTP 400, CLI exit ≠ 0) naming the controller and the clause.
- **Three new result fields, present only under the opt-in**, in `diagnostics`: `may_disable_all` (`true`), `all_controllable_disabled` (state names), `closed_loop_deadlocks` (the states among them where the environment cannot move either, so the closed loop stops).
- **Refused, with the modes that work:** `controller_mode` `parity-game` and `gr1`; `product-game` for a formula with a least fixpoint. On the API an unrealizable answer under the opt-in carries no counterstrategy graph, and says so.
- **MCP:** there is no synthesis tool, so nothing to set there.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | none by default. The synth route accepts one more optional field and may return three more diagnostics fields when it is set | none; set the option only where an interlock needs it |
| **monono** | none: it does not call synthesis with this option | none |
| **mununu-ui** | none by default. The typed client does not know the new request field or the three result fields, and the CTXDSL editor does not know the clause | follow-up below; until then the UI cannot ask for the option, and a model with the clause still loads and synthesises on the server |

### Follow-up for mununu-ui (not done in this change)

1. Regenerate `src/api/types.ts` from the server's OpenAPI document (`npm run generate:types`), so `SynthesisOptions` gains `may_disable_all?: boolean` and `SynthesisDiagnostics` gains `may_disable_all?: boolean`, `all_controllable_disabled?: string[]`, `closed_loop_deadlocks?: string[]`; pass the option through the synthesis call in `src/api/endpoints.ts`.
2. The synthesis panel: a checkbox "The controller may disable every controllable move" bound to the option; show the two state lists when present; show the 400 message as returned (it names the controller and the clause).
3. The CTXDSL editor's grammar: `may_disable_all` as a clause of `controller` taking `true` or `false`.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes, to use the option. | They ship the `mununu` binary, and the option is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image, and only to use the option. | They consume the binary; without the option nothing changes. |

## Provenance

- **Issue:** #1412. The rule (default unchanged; an opt-in as a parameter on the API and the CLI and as a clause of the `controller` construct) is the founder's ruling of 2026-12-29. Stacked on the change that reads an `ltl` body as a game under synthesis (see `2026-12-ltl-under-synthesis-is-a-game.md`).
- **Class:** the row "a state where every controllable move is bad" of `synthesis-objective-reading` in [`docs/defect-classes.md`](../defect-classes.md).
- **Schema:** `context-synth-response.schema.json` gains the three diagnostics fields.
- **Tests:** `tests/ctxdsl/synth_may_disable_all_1412.rs` (the operator for both fixpoint kinds, the modes, a composition, the clause, the precedence, the exports), `x1412_the_synth_route_takes_may_disable_all_and_never_overrides_the_model`, `x1412_context_synth_may_disable_all_is_an_opt_in`.
- **Image-sweep:** not owed. No verdict a verb returns by default changes, and no `e2e_` test synthesises a controller from CTXDSL.

## Not covered here

- `parity-game` on a plant whose states mix controllable and uncontrollable moves (#1420): unchanged and still open.
- A counterstrategy graph for the opt-in reading.
- The option for a controllable diamond, a controllable box that names labels or a step bound, and the 3-valued evaluation: they keep the default reading or refuse, and say so.
- The UI.

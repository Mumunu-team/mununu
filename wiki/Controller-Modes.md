# Controller Modes

mununu's `synth` subcommand offers six **controller extraction modes**. They differ in (a) how aggressively they prune the winning region into a deterministic strategy, and (b) how much memory the resulting controller carries.

Pick a mode based on what you want from the controller: a maximally permissive supervisor, a deterministic Mealy machine, or a memory-aware strategy that handles complex liveness properties.

| Mode | Default | Determinism | Memory | Best for |
|---|---|---|---|---|
| `projection` | for an objective with no least fixpoint (safety) | non-deterministic (keeps all winning transitions) | none | Inspecting the winning region |
| `functional` | for an objective with a least fixpoint | deterministic (one per state) | none | Standard Mealy controller for safety / single-mu reachability |
| `permissive` | | non-deterministic | none | Composable Ramadge-Wonham supervisor |
| `signature-memory` | | deterministic | none (annotation only) | Like `functional` but state names expose obligation rank |
| `product-game` | for two or more least fixpoints | deterministic | mu-obligation index | GR(1) / Buchi (alternation 2) — fair across multiple mu-obligations |
| `parity-game` | | deterministic | the step sub-formulas still open | Arbitrary alternation depth (parity properties) |

## The default follows the objective, and the controller is checked

> Source of truth: [`ControllerMode::default_for`](../crates/mununu-core/src/context/mod.rs), [`Context::check_closed_loop`](../crates/mununu-core/src/context/enforcement.rs) — surface: CLI+API

With no `--controller-mode`, the first mode is chosen from the objective (mununu#1433): `projection` when it has no least fixpoint, `functional` otherwise. If that mode's controller fails the check below, the other modes are tried (`functional`, `product-game`, `permissive`, `projection`) and the first controller that passes is returned. The run prints the mode it used and the modes that failed before it.

Whatever the mode, the controller is then checked on the plant composed with it — what you get by writing the controller out and composing it with the plant: no uncontrollable move of the plant may be blocked, the plant may not be stopped where it has a controllable move (unless `--may-disable-all`), and every run must satisfy the objective. The run prints the result:

```
  Controller mode: functional
  Controller against the objective: enforces it (checked on the plant composed with it)
```

A controller that fails the check is **withheld** (mununu#1471): none is written out, the run is not decided (`Realizable: not decided`, outcome `unknown`, no `realizable` in `--json`, `controller_withheld: true`), and a note says which mode built it and what failed (`notes` in `--dump-json` and in the API response, kind `controller-does-not-enforce`). Asking for `projection` by name on a liveness objective is the usual way to see it: the winning region contains the moves that stay in it for ever without making progress. A `parity-game` controller is checked like the others (mununu#1420). The rules are in [`docs/synthesis.md`](../docs/synthesis.md), with the rule that a controller enables labels and the plant chooses which transition of an enabled label fires (mununu#1469).

## Mode reference

### Projection (`--controller-mode projection`)

Keeps every transition between winning states. The controller is **not a strategy** — it's the winning region as a sub-CLTS. It enforces a safety objective; for an objective with a least fixpoint its controller usually fails the check and is withheld; the run then says so and is not decided.

```bash
mununu context synth model.ctxdsl --formula safety --automaton M --controller-mode projection
```

### Functional (`--controller-mode functional`)

Deterministic strategy: at each winning state, picks **one** controllable transition — the one whose target has the lexicographically smallest signature (best mu-progress). All uncontrollable transitions are kept. Correct for any mu-calculus formula's winning verdict; for liveness properties at alternation ≥ 2, see `product-game` and `parity-game` below.

This is the legacy `--extract-strategy` flag's behavior.

### Permissive (`--controller-mode permissive`)

Maximally permissive supervisor (Ramadge-Wonham canonical object). Keeps all controllable transitions whose target signature is ≤ the source's signature. Non-deterministic but composable with other supervisors.

### Signature memory (`--controller-mode signature-memory`)

Same selection rule as `functional`, but state names are annotated with the iteration-rank signature: `<state>__sig_<rank0>_<rank1>_...`. The controller is functionally identical to `functional`, but the obligation rank is now an observable part of the controller's state — useful for cascading supervisors and downstream tools.

### Product game (`--controller-mode product-game`)

Memory-aware Mealy controller for **alternation ≥ 2** formulas (GR(1), Buchi-style `GFp ∧ GFq`). State space is `(plant_state, oblig_idx)` where `oblig_idx` rotates round-robin through the formula's mu-fixpoints to ensure fairness — at each product state the controller drives progress on the active obligation; when locally satisfied, memory advances to the next obligation. State names: `<state>__pg_<i>`.

Reference: Bruse, Friedmann & Lange, **SPIN 2016**.

### Parity game (`--controller-mode parity-game`)

Full parity-game synthesis. Builds the explicit parity game over `(plant_state, formula_subnode)` positions, solves via Zielonka's recursive algorithm, and turns the controller's positional strategy into an automaton over the plant's labels: one state per plant state and set of step sub-formulas still open there. It handles any alternation depth (parity properties of any depth), and its controller is checked on the plant composed with it like every other mode's. State names: `<state>`, then `<state>__game_<n>` when the same plant state is reached with other sub-formulas open. It refuses `--may-disable-all`.

Reference: Zielonka 1998 (positional determinacy of parity games), Emerson-Jutla.

## When to use which

```
formula has alternation ≥ 3?
├─ yes → parity-game
└─ no
   ├─ alternation = 2 (GR(1), Buchi)?
   │  ├─ yes → product-game (cheaper) or parity-game (uniform)
   │  └─ no
   │     ├─ alternation 0 or 1 (safety / reachability)?
   │     │  ├─ yes → functional (deterministic) or permissive (composable)
   │     │  └─ no
   │     │     └─ projection
```

If you don't know the alternation depth, `parity-game` always works but produces the largest controller. `functional` is a safe default for anything that's not a fairness/liveness property.

## CLI usage

```bash
# Default: the mode follows the objective
mununu context synth elevator.ctxdsl --formula door_always_closes --automaton Elevator

# Memory-aware Mealy
mununu context synth elevator.ctxdsl --formula door_always_closes --automaton Elevator \
    --controller-mode product-game

# Full parity-game synthesis
mununu context synth elevator.ctxdsl --formula door_always_closes --automaton Elevator \
    --controller-mode parity-game
```

The legacy `--extract-strategy` flag still works (equivalent to `--controller-mode functional`). When both `--extract-strategy` and `--controller-mode` are supplied, `--controller-mode` wins.

## API usage

`POST /api/v1/context/synth`:

```json
{
  "context": { "name": "elevator.ctxdsl", "content": "context test {...}" },
  "automaton": "Elevator",
  "formula": "door_always_closes",
  "options": {
    "minimize": true,
    "controller_mode": "parity-game"
  }
}
```

`controller_mode` accepts the same names as the CLI, case-insensitive (dashes/underscores interchangeable). When omitted and `extract_strategy=true`, it is `functional`. Otherwise the mode follows the objective (see above); the response names it in `diagnostics.controller_mode`, the modes that failed before it in `diagnostics.controller_modes_failed`, gives the check in `diagnostics.controller_check`, says in `controller_withheld` whether a controller that failed was withheld (then `realizable` is absent and `outcome` is `unknown`), and carries the typed notes in `notes`. Unknown values return `400 Bad Request` with a list of valid names.

## UI usage

The synthesis options panel in [mununu-ui](https://github.com/your-org/mununu-ui) exposes a **Extraction mode** dropdown above the controllers table. The selection applies to all subsequent controller exports until changed.

## Example: alternation-4 benchmark

The shipped example [`examples/bus_arbiter_retry.ctxdsl`](https://github.com/Mumunu-team/mununu/blob/main/examples/bus_arbiter_retry.ctxdsl) is a 4-state bus-arbiter system whose property has alternation depth **4** — two strict mu/nu alternations beyond GR(1). It demonstrates `parity-game` mode running on a formula that's strictly outside the `product-game` mode's correctness guarantee.

The property is the **recurrence-after-stability** pattern from the Manna-Pnueli temporal hierarchy (Σ₃-complete; appears in SYNTCOMP `lily-demo` and `amba_decomposed_lock_*`):

```
G(req → F(ack ∧ G(retry → F done)))
```

In plain English: every request must eventually be acknowledged, and *from that moment on*, every retry must eventually be answered by `done` — forever after the first ack. The "forever after" obligation is conditional on having entered the granted region, which the adversary may delay arbitrarily; this resists collapse to GR(1).

In mu-calculus this becomes `νZ. μY. νX. μW. (...)` — three strict mu/nu alternations.

Run it:

```bash
mununu context synth examples/bus_arbiter_retry.ctxdsl \
    --formula recurrence_after_stability --automaton BusArbiter \
    --controller-mode parity-game
```

State counts across the modes (representative output):

| Mode | Controller states |
|---|---|
| projection / functional / permissive / signature-memory | 4 (= plant size) |
| product-game | 8 (= plant × 2 mu-obligations) |
| parity-game | 6 (= plant states × the sets of step sub-formulas open there; the game has 89 positions, 78 won by the controller) |

All modes agree on realizability for this small system because it admits a positional strategy. Parity-game solves the explicit product game over `(plant_state, formula_subnode)` pairs — the canonical encoding for arbitrary alternation — and keeps of it only what a controller over the plant's labels needs. Each controller is checked on the plant composed with it after it is built, and on this model each passes (`Controller against the objective: enforces it (checked on the plant composed with it)`); with no mode named the run uses `functional`, the first mode for an objective with a least fixpoint, and keeps it because it passes.

## Example: dual-channel arbiter — memory + strategy selection

[`examples/dual_arbiter_alt4.ctxdsl`](https://github.com/Mumunu-team/mununu/blob/main/examples/dual_arbiter_alt4.ctxdsl) extends the bus arbiter with a SECOND independent channel. The property is the conjunction of two recurrence-after-stability obligations (one per channel) — still alternation 4. This example exercises both required behaviours of memory-aware synthesis:

1. **The controller must remember which liveness goal it is currently servicing.** Both channels can be in `Pending`/`Granted`/`Retrying` simultaneously, and the controller must rotate between obligations to make fair progress on both.
2. **The controller must disable controllable transitions.** Each `Granted` state has multiple outgoing controllables (`release` + `swap`); the synthesized strategy picks one and implicitly disables the others.

Mode-by-mode results on the 16-state composed system:

| Mode | Controller states | Transitions | Notes |
|---|---|---|---|
| `projection` | 16 | 48 | Keeps every winning controllable — not a strategy |
| `functional` | 16 | **27** | Picks one controllable per state — disables 21 transitions |
| `product-game` | 64 | 108 | Plant × 4 mu-obligations (YA, WA, YB, WB); the mode used when none is named |
| `parity-game` | 32 | 96 | The game's strategy as an automaton over the plant's labels |

Run it:

```bash
mununu context synth examples/dual_arbiter_alt4.ctxdsl \
    --formula dual_recurrence_after_stability --automaton System \
    --controller-mode parity-game
```

The 21-transition gap between `projection` and `functional` is the most direct evidence of strategy selection — those 21 controllables are the ones the synthesis explicitly omits.

## Implementation references

- [`crates/mununu-core/src/context/mod.rs`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/context/mod.rs) — `ControllerMode` enum + synthesis branches
- [`crates/mununu-core/src/mu_calculus/parity_game.rs`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/mu_calculus/parity_game.rs) — explicit parity-game construction + Zielonka solver
- [`crates/mununu-core/tests/soundness.rs`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/tests/soundness.rs) — per-mode regression + cross-mode realizability agreement tests

# Engine routing — which engine decides which property, and why

> Status: reference. The map from a verification request to the engine that actually
> decides it, plus the soundness class each engine covers. Written for the agent/CI
> differentiation program (P0.1) so investment targets the *defensible* paths.

mununu has **two distinct portfolios** and one exact oracle. Getting a property to the
right one is the whole game: safety at scale wants the word-level reachability engines;
branching (νμ) properties can only go through the 3-valued engines.

## The engines

| Engine | Decides | Soundness | Scale ceiling |
|---|---|---|---|
| **exact-symbolic** (BDD bit-blast) | full modal-μ incl. νμ, at the *initial state* | definite (exact, no abstraction) | cone ≤ 192 bits by auto-cap (40 by default; 1024 on the recoverability cap ladder); within it the ceiling is the cone's *shape* — a multiplier leaves the exact engine at 9 bits per operand under the default arena (the cube ladder decides it to 32), FSM + timer control logic decides at every width to the 1024-bit ceiling ([measured frontier](../verifying-rtl.md#what-decides-at-what-width--the-measured-frontier)) |
| **cube CEGAR** (+ `smt-hyper-must`) | full modal-μ incl. νμ, over a **predicate abstraction** | Bruns–Godefroid 3-valued (definite verdicts transfer; ⊥ ⇒ refine) | predicate-count bound; needs the right predicates |
| **reach portfolio** (exact ⊕ native BMC/k-induction ⊕ interpolation ⊕ owned SAT BMC (`sat-bmc`, CaDiCaL, dynamic step; counterexamples only) ⊕ owned IC3 (`ic3`, CaDiCaL IC3/PDR, N5.1: proves and refutes, a `Safe` re-checked in a fresh solver and a `Violated` replayed on the concrete simulator — except on a design with a cell wider than 128 bits, where the replay is unavailable and the `Violated` ships on the SAT chain alone, mununu#1143; since its N5.5 gate on by default under `--owned-only` and, in the full portfolio, only on a host with no invokable rIC3 — beside rIC3 it gained no row; `MUNUNU_REACH_IC3=1` / `=0` force it on / off; N5.6: its initiation checks are syntactic on constant-init registers, which is what made the OpenTitan edn sec_cm class decidable for it) ⊕ btormc ⊕ Pono ⊕ rIC3 ⊕ rIC3 dyn-step BMC, all concurrent; `--owned-only` runs exact ⊕ native ⊕ interp ⊕ deep CEX ⊕ `sat-bmc` ⊕ `ic3`) | **`bad`-reachability only** (safety) | each member sound; first-definite wins; disagreement ⇒ contradiction alarm; a member's refusal is carried (mununu#734); subprocess members read a constant-hoisted emission (mununu#736); Z3 SPACER left the portfolio on 2026-11-06 (it had been corroborate-only since mununu#740, after libz3 4.13.3 proved a violated HWMCC design safe) | word-level, **no bit cap** (native/interp/btormc/Pono/rIC3); rIC3 `-e ic3` is the bit-level IC3 that proves inductive-invariant safety (2026-10-19) |

> Source of truth: [`exact_symbolic_verdict`](../../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs#L5822) · [`cegar_refine_loop`](../../crates/mununu-core/src/adapter/btor2/cegar.rs) · [`decide_reach_portfolio_cancellable`](../../crates/mununu-core/src/adapter/reach_portfolio.rs#L1446) — surface: (CLI+API+UI)

**Cube termination bound (`MUNUNU_CUBE_SMT_RLIMIT`).** The exact engine has deterministic
node/iteration budgets; the cube's `smt-hyper-must` must-edge inference can otherwise grind
indefinitely on a **wide combinational cone** (a control signal whose freed-input fanin is
100–250 bits — e.g. i2c's 196-bit cone, a ~2-hour hang). Setting `MUNUNU_CUBE_SMT_RLIMIT` to a
positive integer applies a Z3 `rlimit` (a **machine-independent** resource budget) to each
must-edge query: a query that exceeds it returns `Unknown`, which the inference reads as *no
must-edge* — a **weaker must relation, hence a more conservative (more ⊥) but always SOUND**
abstraction. This turns the hang into a fast, deterministic ⊥ (i2c: ~2 h → 27 s). Unset =
no bound (historical behaviour).

> Source of truth: [`cube_smt_rlimit`](../../crates/mununu-core/src/adapter/btor2/smt_must_edge.rs#L85) — surface: (CLI+API+UI)

## Per-surface routing

| Surface / property | Path → engine | Predicates? |
|---|---|---|
| `sv verify-auto --localize` — repair candidates under a violated row's counterexample (2026-10-30) | the design + the row's safety witness monitor (`safety_bad_model`) + the fault posture's override mux on one register → **native BMC** (in-process Z3, QF_BV; `bmc_bad_reachable_witness`), depth = the trace's last frame, the trace's inputs pinned by `constraint`s, one query per register in the property's cone × the override-budget ladder (1, 2, 3, ∞) — display only, decides no verdict | none |
| `btor2/sv verify` (safety) | `decide_reach_portfolio` → **reach portfolio** | none |
| `btor2/sv verify-liveness` (`AG(a→AF b)`) | Biere l2s → `bad`-monitor → **reach portfolio** | none |
| `btor2/sv verify-recoverability` (`AG EF good`) | `exact_symbolic_verdict` → **exact-symbolic** | **none** |
| `btor2 check-fsm` (auto illegal-encoding per FSM reg) | `fsm_encoding_scan` → **reach portfolio** per register | **none** (legal set auto-derived from the design) |
| `sv verify-auto` (default `portfolio-sequential`) | **exact-symbolic → symbolic → explicit**, early-exit | exact leg none; cube legs **auto-seeded** |
| `sv verify-auto` safety ⊥ | escalate → reduce → **reach portfolio** | none |
| every VIOLATED safety **witness** (`reach_rescue::safety_witness`, the fault adversary's attack trace; mununu#744) | **rIC3 ic3** `--witness` under the rescue slice → `btor2::witness` parses it and **replays it on the concrete simulator** → else **native BMC** (the `--owned-only` path) | none (no verdict is taken here — the portfolio decided; this explains) |
| `btor2 verify --witness` / the API's `witness` (N5.4, 2026-11-16) | the portfolio runs with `ReachMembers::witness`: the member that finds `bad` reachable **carries its own counterexample out** — `sat-bmc` / `ic3` from their SAT model, `btormc` / rIC3 `-e ic3 --witness` / rIC3 `-e bmc --bmc-dyn-step --witness` from their printed BTOR2 witness (the sticky-bad one replayed up to the first frame that fires the original `bad`) — every one **replayed on the concrete simulator** before it ships (`witness::trace_from_witness`; `trace_by` names the member, `trace_shortest` whether it refuted every shorter depth (mununu#1057), `trace_replay_failed` the members whose witness did not replay); when none carried one, `witness_for_violation` runs the trace carriers again under the time left, then **native BMC** from depth 0 (the only shallowest path, and the only step that sets `trace_unavailable_within_k`) | none (the verdict is the portfolio's; a carried trace is the deciding member's path, not necessarily the shallowest) |
| `sv verify-auto` recoverability ⊥ (`AG EF good`) | escalate → **trap certificate** (closure `R == v \|=> R == v` + reach `EF R == v`, both on the **reach portfolio**; VIOLATED only) → else exact+COI / cube + `smt-hyper-must` ladder | none (candidates: sibling terminal rows, the register's value domain) |
| `sv verify-auto` cube-**SKIPPED** (atom-less modal, e.g. no-deadlock `nu X.(<> true && [] X)`) | escalate → **exact-symbolic** rescue | none (exact needs no seeding) |
| `btor2 cegar` (explicit) | `cegar_refine_loop` → **cube** | hand-`--predicate` unless auto-seeded upstream |
| `btor2 verify --fault … [--target ATOM]` (k-fault adversary, one player — the attacker also drives every input) | `fault::inject_faults` (structural budget, topological order) → with a target: `AG !target` through the reach rescue + `safety_witness`; else `decide_reach_portfolio` + BMC witness → **reach portfolio** | none |
| `btor2 game --fault …` (k-fault adversary, two players — fault inputs controllable, the design's inputs the environment) | `inject_faults` after `game_sound_posture_model` → `exact_two_player_reach_realizable` / strategy → **exact-symbolic** (`cpre_controllable`, ∀env ∃ctrl; cap 40 → 192, 1024 by hand) | none |

> Source of truth: [`engine_selection`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs#L2834) + [`planner::execute`](../../crates/mununu-core/src/planner/mod.rs#L342) (the 3-engine sequential/parallel portfolio) — surface: CLI+API.

**The cube-SKIPPED → exact rescue.** A pinned cube engine (`--engine explicit`/`symbolic`) *skips* a property whose formula it cannot seed — an **atom-less** modal obligation like no-deadlock `nu X.(<> true && [] X)` has no state-cell/combinational atom to build a cube dimension from. The full-state exact engine needs no seeding, so after the cube pass every still-`Skipped` property gets one exact-symbolic attempt and is upgraded in place on a **definite** verdict. It runs only on a cube run (the exact main path already ran exact); a reset the run does not declare is a free input the exact engine reads like any other. Sound: the exact engine is the differential oracle, so the upgrade is pure precision, never a contradiction. (This closes the i2c_slave-class gap where the deadlock-freedom obligation was reported `Skipped` under `--engine explicit`.)

> Source of truth: [`rescue_skipped_via_exact`](../../crates/mununu-core/src/adapter/slang/verify_auto.rs#L9033) — surface: (CLI+API+UI)

**The predicate-avoidance rule (P0.2), confirmed by the 2026-07-08 csrng spike:**

1. `verify-auto`'s default (`portfolio-sequential`) tries **exact-symbolic first** — which needs **no predicates** and, on a real OpenTitan FSM, decides recoverability directly (the FSM cone fits under the auto-cap).
2. Only when exact-symbolic is **over-cap** does it fall to the cube legs, which **auto-seed** predicates from the formula's atoms (`seed_from_formula`) — still no hand-written predicates.
3. Hand-written predicates / `config_values` / `counter_bounds` are the **residual** — needed only for the cube's ⊥ ceiling (combinational-input FSM control signals whose cone explodes). That residual is the target of P0.2's follow-up (auto-derive the missing concretizations).

So: **hand-written predicates are already the exception, not the rule** — the default path is auto.

## Defensibility (which paths to lead with)

- **`AG EF` recoverability via exact-symbolic / cube+hyper-must — DEFENSIBLE as a *named* property.** A branching νμ property SVA/LTL cannot express, decided soundly, on real RTL, with no predicates at FSM scale. No mainstream tool offers it. Keep the `verify-recoverability` verb (the user names a meaningful target). **Do not auto-scan it**: reset-free recoverability-to-the-reset-value is *tautological* on a reset-carrying design (reset always provides an escape → `holds` everywhere), and reset-held flags every intended reset-recoverable error — neither is a zero-touch bug signal (soundness finding, 2026-07-08).
- **Illegal-encoding reachability via the reach portfolio — the zero-touch auto bug-finder (P1).** The first P1 slice ships `btor2 check-fsm` (`fsm_encoding_scan`): discover FSM registers, derive each one's legal encoding set from the design (compared constants + reset value), and check from the reset state whether any illegal encoding is reachable. Reset cannot paper it over and design intent cannot excuse it — a reachable out-of-enum value is an unambiguous bug. A *safety* property, so it rides the word-level portfolio (no bit cap). Validated on the real csrng `state_q` (8 legal sparse encodings auto-derived, `holds`).
- **Response-liveness via l2s — partly defensible.** Sound concrete reduction, but liveness-to-safety is known art; keep, don't lead.
- **Safety via the reach portfolio — TABLE-STAKES.** SymbiYosys/commercial do BMC/PDR safety at scale, often better. Keep for completeness + the ⊥ escalation; don't position as the differentiator.

The investment thesis that falls out: **branching properties on the FSM cone** (where mununu is unique *and* under the cap *and* predicate-free) is the defensible core — exactly the P1 auto-property-synthesis + bug-finder target.

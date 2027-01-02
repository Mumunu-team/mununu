# Verifying RTL with Mununu — the property verbs, no-sidecar SV, and agent integration

This page answers three practical questions:

1. **What properties can I check, and how?** — the three property *verbs* over a
   BTOR2 design, all speaking one verdict vocabulary.
2. **Can I verify a SystemVerilog module with no hand-written setup?** — yes,
   `sv verify-auto` extracts the design's own assertions and checks them, no sidecar.
3. **Can an external tool (e.g. an agent writing RTL) drive this over HTTP to check
   its generated designs?** — yes, with three honest caveats spelled out below.

Every verdict below is one of the canonical labels `holds` / `violated` / `unknown`
/ `skipped`.

> Source of truth: [`PropertyVerdict`](../crates/mununu-core/src/verdict.rs#L23) — surface: (CLI+API+UI)

`holds` and `violated` are **definite** (sound within the engine's cap / abstraction);
`unknown` is an honest abstention (over-cap, timeout, or an undecided abstraction);
`skipped` means the property was not evaluated (out of the supported fragment).

---

## The property verbs (BTOR2-direct)

Three commands decide the three property classes over a BTOR2 file. Each ships on
CLI (`mununu btor2 <verb>`), HTTP API (`POST /api/v1/btor2/<verb>`), and the UI
client. They take a BTOR2 design plus, where needed, an explicit atom naming the
signal/value of interest (`"state_q == 3"`).

### `btor2 verify` — safety / reachability

> Source of truth: [`decide_reach_portfolio`](../crates/mununu-core/src/adapter/reach_portfolio.rs#L1406) — surface: (CLI+API+UI)

Decides `bad`-reachability with the multi-engine safety portfolio — the exact BDD
engine, the in-house native BMC + k-induction engine (in-process), plus the `btormc`, `Pono` and `rIC3` (bit-level IC3, 2026-10-19) subprocess members when present — fed a constant-hoisted emission since mununu#736, before which btormc and Pono rejected every `sv verify-auto` design — and a
**last-resort** in-house interpolation engine (owned McMillan forward reachability;
[`native_interp`](../crates/mununu-core/src/adapter/btor2/native_interp.rs)) invoked
only when every other member abstains — merged
under a **differential-oracle** discipline: the first definite verdict wins, and two
sound engines disagreeing raises a `contradiction` soundness alarm rather than a
guess. `verdict` is the property reading (`bad` unreachable = `holds`, reachable =
`violated`); the per-engine `reachable_by` / `unreachable_by` breakdown and the
`contradiction` flag carry the detail.
`refused` (mununu#873, absent when empty) lists each member that refused the design with its
reason (`{"member": "exact", "reason": "exact: … over the cap"}`, a subprocess's own rejection
message); a member in none of the three lists ran and abstained.

```bash
mununu btor2 verify design.btor2
mununu btor2 verify design.btor2 --fault state_q:1   # under the fault-injection posture (below): `violated` = an attack within the budget reaches `bad`
```

### `btor2 verify-liveness` — response liveness `AG(request → AF grant)`

> Source of truth: [`response_liveness_rescue_atoms`](../crates/mununu-core/src/adapter/liveness_rescue.rs#L479) — surface: (CLI+API+UI)

Decides the canonical request/grant property — "whenever `request` holds, `grant` is
eventually reached on **every** path" — by a sound liveness-to-safety reduction
(Biere–Artho–Schuppan): a `pending` latch, a nondeterministic snapshot of the state,
and loop-closure detection turn "a reachable cycle leaves a request forever
ungranted" into a single `bad`-reachability query the portfolio decides at scale.
Cross-checked against the exact engine.

```bash
mununu btor2 verify-liveness design.btor2 --request "st == 1" --grant "st == 2"
```

### `btor2 verify-liveness --fairness` — response liveness under a `GF` fairness assumption (mununu#477)

> Source of truth: [`response_liveness_rescue_under_fairness`](../crates/mununu-core/src/adapter/liveness_rescue.rs#L657) — surface: (CLI+API+UI)

Decides `(⋀ⱼ GF fairⱼ) → AG(request → AF grant)` via the Emerson–Lei extension of the plain l2s: one `fairⱼ_seen` latch per fairness atom (each mirroring the existing `b_seen`), conjuncted into `bad = looped ∧ ¬b_seen ∧ ⋀ⱼ fairⱼ_seen`. A reachable `bad` ⇒ a lasso exists that satisfies every fairness constraint AND leaves a request forever ungranted ⇒ VIOLATED. Empty `--fairness` recovers `verify-liveness` exactly, byte-for-byte on the emitted monitor. Sound + complete for the response shape (a useless fairness atom env satisfies trivially does NOT rescue a genuinely starving design — the `fair_gated_is_not_rescued_by_useless_fairness` soundness control validates this).

Use when a block cannot own its liveness on its own — its grant comes from an arbiter it does not control — and you can express the arbiter's obligation as a `GF <signal>` on a primary input. See [`design/emerson-lei-fair-cycle.md`](design/emerson-lei-fair-cycle.md) for the construction and soundness argument (module-level docs in [`crates/mununu-core/src/adapter/btor2/l2s_monitor.rs`](../crates/mununu-core/src/adapter/btor2/l2s_monitor.rs)).

```bash
mununu btor2 verify-liveness --fairness design.btor2 \
    --request "req == 1" --grant "ack == 1" \
    --fairness "grant_cpu == 1"

# Multiple fairness constraints — conjunctive `GF fair_1 ∧ GF fair_2` — repeat --fairness.
mununu btor2 verify-liveness --fairness design.btor2 \
    --request "req == 1" --grant "ack == 1" \
    --fairness "fair_1 == 1" --fairness "fair_2 == 1"
```

### The proof step: k-liveness before and after l2s (Track V, 2026-11; mununu#1211)

> Source of truth: [`response_kliveness`](../crates/mununu-core/src/adapter/liveness_rescue.rs#L768) · [`kliveness_before_l2s`](../crates/mununu-core/src/adapter/liveness_rescue.rs#L573) · [`emit_response_kliveness_monitor`](../crates/mununu-core/src/adapter/btor2/kliveness_monitor.rs#L124) · [`kliveness_ladder`](../crates/mununu-core/src/adapter/btor2/kliveness_monitor.rs#L339) · [`member_notes`](../crates/mununu-core/src/adapter/liveness_rescue.rs#L728) — surface: CLI+API (`btor2 verify-liveness` in all three forms, `sv verify-liveness`, `POST /api/v1/btor2/verify-liveness`, `POST /api/v1/sv/verify-liveness`)

l2s is complete but its proofs are hard: the safety checker has to find an invariant over the
design and a shadow copy of it. Every verb above also has a second, proof-only method: the
k-liveness bound of the justice verb's `kliveness` rung, applied to the response shape. It runs
twice: its first three bounds (`k = 1, 3, 15`) **before** l2s, under a limit of 3 s, and the rest
of its ladder **after** l2s when l2s leaves the row undecided.

- **The monitor** is the Büchi automaton for the violation `F(request ∧ G ¬grant)`. A fresh
  input picks ("commits to") one request. The commitment dies for good the first time a grant
  follows it, a grant in the request's own cycle included. A round counter then counts the
  rounds in which the commitment is alive and every `--fairness` atom has been seen. This is a
  count of persistence, not of how often a request is pending: a design that grants every
  request is bounded at one round even if requests never stop.
- **HOLDS only.** If no path completes `2^w − 1` rounds (proved for widths 1, 2, 4, 8, 12, 16 bits
  by rIC3 in its portfolio mode, Pono `ic3bits` or native k-induction), no fair path leaves a
  request ungranted forever: the property holds on the concrete design. A bound that is reachable
  is a long-pending request, not a counterexample, so this method never reports `violated`; the
  lasso side stays with l2s.
- **Before l2s, three bounds in at most 3 s** (mununu#1211). A bound proved there is the row's
  verdict and l2s does not run: a design whose request reads a wide datapath register used to
  wait out l2s's 60 s member budgets before a proof that takes a second or two. A bound found
  reachable there is not tried again later. On a violated row this step costs under a second
  before l2s finds the lasso. The 3 s is a limit of mununu's own, not a setting. Without rIC3
  and Pono the step proves little (native k-induction alone left `k = 3` undecided on the
  smallest test design) and l2s decides as before.
- **After l2s, the rest of the ladder, only on an undecided row.** Each width runs under the
  members' 60 s cap, and the ladder stops at the first width no member decides.
- **The report.** A proof reads `"decided_by": ["kliveness", "k=15", "ric3"]`, whichever of the
  two steps found it; a holding row l2s would also have proved now usually names k-liveness,
  because the early step got there first. An undecided row
  now carries `notes`: each member's refusal or budget abstention, and the k-liveness note
  (which bounds it tried, `k=… reachable` / `k=… undecided`). Before this change the response verbs
  reported only `decided_by`, so an undecided row looked the same whether every member refused the
  design or all of them searched to their bound. Decided rows have no `notes` field.

Verify-auto's response rescue (`escalate_bottom`) does not use the fallback yet; that is the
planner-wiring step, measured separately.

**Where the fallback adds reach** (mununu#1145). The wall-class matrix carries a response family,
`response_fallback_marginal_reach` in `crates/mununu-core/tests/wall_class_matrix.rs`: a timed
handshake (`AG(pending == 1 -> AF ack == 1)`, acknowledged `n` cycles after the request), alone or
with a 32-bit register `acc` beside it, and three columns. Measured 2026-12-31 on `23249674` plus
the change of mununu#1211, debug build in `mununu-sva`; `H` holds, `V` violated, `⊥` undecided:

| row | what it is | oracle | l2s alone | fallback alone | shipped |
|---|---|---|---|---|---|
| `hs_n10` | the handshake, `n = 10` | holds | H 1 s | H `k=15` 1 s | H `k=15` 1 s |
| `hs_add32_n10` | an adder over a free input beside it | holds | H 1 s | H `k=15` 1 s | H `k=15` 1 s |
| `hs_midsq32_n10` | a mid-square multiplier beside it | holds | H 1 s | H `k=15` 1 s | H `k=15` 1 s |
| `hs_gated_midsq32_n10` | the request is taken only while `acc[0]` is set | holds | ⊥ 61 s | H `k=15` 2 s | **H `k=15` 2 s** |
| `hs_midsq32_n200` | `n = 200` beside the multiplier | holds | ⊥ 60 s | ⊥ 61 s | ⊥ 121 s |
| `hs_stall_n10` | the counter advances only on a free `go` | violated | V 0 s | ⊥ 58 s | V 1 s |
| `hs_stall_midsq32_n10` | the same beside the multiplier | violated | V 0 s | ⊥ 64 s | V 1 s |
| `hs_stall_fair_n10` | the same under `GF go == 1` | holds | H 1 s | H `k=15` 1 s | H `k=15` 1 s |
| `hs_stall_fair_midsq32_n10` | the same beside the multiplier | holds | H 1 s | H `k=15` 1 s | H `k=15` 1 s |

How to read it:

- **A register the property cannot observe costs nothing** (mununu#1210). The l2s monitor shadows
  the registers in the cone of influence of the request, the grant and the fairness atoms, so the
  rows with the multiplier beside the handshake read like the rows without it. Until that change
  it shadowed every register: those three rows were undecided by l2s after a minute, and the
  violated one was `unknown` on the verb, because the loop it accepted also had to repeat `acc`.
- **The fallback proves one row l2s leaves undecided** (bold): on `hs_gated_midsq32_n10` the
  multiplier is in the cone, so that row is the fallback's own reach.
- **That proof no longer waits for l2s** (mununu#1211): `k = 15` is one of the three bounds tried
  first, so the row answers in 2 s where it took 61 s. With the bounds measured one by one
  (`response_early_ladder_cost_1211`, the same file), the three early bounds take 0.6–0.7 s on a
  violated row and 0.8 s on the row that stays undecided.
- **One row stays undecided.** With `n = 200` the ladder shows `k=15` reachable and no member
  decides `k=255`, and l2s does not close its proof in its budgets.
- **On a violated row the ladder only spends time**: run alone it climbs every width for about a
  minute. The shipped order runs its first three bounds there (under a second) and then l2s, which
  finds the lasso.

engine: l2s monitor decided as `bad`-reachability by the full reach portfolio (exact ROBDD,
native BMC / k-induction, interpolation, owned SAT BMC and IC3, btormc, Pono, rIC3; subprocess
members at 60 s), role: complete decider. Fallback: the commit-and-count monitor decided by rIC3
in its portfolio mode, Pono `ic3bits` or native k-induction, widths 1 to 16 bits, role: HOLDS-only
decider; its first three widths run before l2s under 3 s. Every k-liveness proof in the table was
rIC3's.

### `btor2 verify-recoverability` — recoverability `AG EF good`

> Source of truth: [`verify_recoverability`](../crates/mununu-core/src/adapter/recoverability.rs#L1051) — surface: (CLI+API+UI)

Decides "from every reachable state, can the design still get **back** to a good
state?" — the CTL formula `AG EF good = ν Y. ((μ X. (good ∨ ◇X)) ∧ □Y)`. This is an
alternating fixpoint: the `◇` (some-successor) inside the `□` (all-successors) is
branching content that **SVA / LTL cannot express** (see
[`recoverability-vs-sva.md`](design/recoverability-vs-sva.md)). A `violated` verdict
means a reachable state is a trap from which `good` is unreachable. Decided by the
exact 3-valued engine first (sound at every alternation depth, definite within its bit
cap — 40 by default, auto-raised to fit the cone up to 192, and retried once at the
1024-bit ceiling by this verb), then by the predicate-cube ladder when the exact engine
abstains. The JSON says **who decided and why the exact engine stopped** (mununu#682):
`engine` is `exact`, `exact-reach-restricted` (the same verdict, via the reachable-state
restriction) or `cube-ladder`; `exact_abstention` is the typed reason when the ladder ran
(`bit-cap`, `arena-overflow`, `iteration-budget`, `latency`, `arena-safety`, …). When the
ladder answers `unknown`, `ladder_stop` says where it stopped (mununu#1384): a target that is
not an equality, predicates given on a design with wide arithmetic, an error of its refinement
loop (with the error), more predicates free at the start of a run than it enumerates (counted
by what they read: a register with no start value or an input, for which the remedy is a reset
written or declared; a memory's content or a wire, whose start value the ladder does not
compute, a mununu limitation whatever the reset writes there, mununu#1483), or an
abstraction still undecided at a start state — each with what the request can change, or that
it is a limit. A `violated` of the ladder is a refutation on its abstraction and carries no
counterexample; `engine` says it was the ladder. Where one step of the abstraction may go to
several cubes and the design's own state decides which (a branch a memory read takes), the
ladder refutes only when every such cube is refuted: it answered `violated` on a correct
design whose one branch led to a trap until mununu#1483, and answers `unknown` there now. An input error (a target that is not a register comparison, a model that does
not parse, a name the design does not have) is an error with and without `--refine`,
`--partition` and `--discover-assumptions`. Within
the cap the deciding width is the cone's *shape*, not its bit count — see
["What decides at what width"](#what-decides-at-what-width--the-measured-frontier).

```bash
mununu btor2 verify-recoverability design.btor2 --target "state_q == 3" --reset rst_n=low
```

**Names and constants in the request** (mununu#1413, [`check_atoms_bind`](../crates/mununu-core/src/adapter/btor2/atom_names.rs)).
The target and every `--predicate` name signals of the design: a register, an input, an output or
a named net. A name the design does not have is an error of the request, before any engine runs
(exit 1; API 400), with the nearest name and the names it could have been:

```console
$ mununu btor2 verify-recoverability fsm.btor2 --target "idel == 1"
Error: recoverability target `idel == 1` names `idel`, and the design has no register, input,
output or named net of that name. Did you mean `idle`? Names it has: idle, req, st. Correct the
name; nothing was run.
```

An enumeration's constant is such a name (`st == IDLE`): the model carries values, so write the
number. A constant the signal's width cannot hold is not an error. `st == 7` on a 2-bit `st` is
never true, the verdict is the one computed (`violated` for this target), and `lift_notes` carries
a `constant-out-of-range` note (level `scope-caveat`) whose `items` are `signal=st`, `width=2`,
`constant=7` and `comparison=never true` (or `always true`, for `!=`, `<`, `<=`), so a program can
tell a mistyped value from a trap in the design. A value that fits the width and is no member of
the register's enumeration is not noted. The liveness verbs do both for `--request`, `--grant`,
`--response` and `--fairness`; their atoms name a register, an input or an output, and an internal
net is refused with that reason.

**Declare the reset** ([`apply_pins`](../crates/mununu-core/src/adapter/recoverability.rs)). A
free reset input is one more way back: every state "recovers" by pulsing it, so without a
declaration the verdict answers "can the design recover, reset included" and is `holds` on any
design whose reset reaches the target. `--reset rst_n=low` (repeatable, `SIGNAL=low|high`, the
level at which the reset is active; API `resets`) holds the reset inactive and starts the run from
the state it leaves (the same `inject_reset_init` `sv verify-auto` runs), so `outcome` and the exit
code are for recovery out of reset. Nothing is inferred (mununu#1342): with no `--reset` no input is
held, and a register the design does not initialise starts at any value. `--pin SIGNAL=VALUE`
(API `pins`, echoed in `pins`) ties an input to a constant and does nothing else: a pinned reset
gives no start state, so declare a reset rather than pin it; one signal both declared and pinned is
an error. A name that is no input of the model is an error that lists the inputs. `--partition
rst_n=0,1` splits the verdict over the values instead, in the `refinement`, and leaves `outcome` the
reset-free answer; a bare `--refine` partitions over nothing (the reset axis it used to infer is
gone: name it with `--partition`). A partition axis must be an input the decided model still has
free: one that is also declared with `--reset` (held) or pinned with `--pin` (tied) is refused, and
so is one that is no input (the message lists the inputs). With no reset declared, the report's
`no-reset-declared` note says that every input is free and a `holds` may rest on the environment
pulsing the reset. Both verbs take all of it: `btor2 verify-recoverability` and `sv
verify-recoverability`.

**The trap, as a trace.** A `violated` decided by the exact engine carries `trace` (`kind: "lasso"`):
the path from reset into a state from which the target is unreachable, then the cycle the run stays
in (`loop_start` marks it), with the inputs that drive each step. On `sv verify-recoverability` the
cells carry the design's names and the clock is left out, as on `sv verify-auto`. A verdict the cube
ladder reaches has no concrete path and no `trace`.

For designs wider than the exact engine's cap, the same `AG EF` formula scales via
predicate abstraction on the `btor2 cegar … --must-edge-inference smt-hyper-must`
path (validated on real OpenTitan `csrng` RTL — see `recoverability-vs-sva.md` §3.2).

---

### `btor2 verify-liveness --justice` — HWMCC-style justice (liveness) sets, and `btor2 from-aiger`

> Source of truth: [`adapter::justice::verify_justice`](../crates/mununu-core/src/adapter/justice.rs) · [`adapter::aiger::to_btor2::circuit_to_btor2`](../crates/mununu-core/src/adapter/aiger/to_btor2.rs) · [`adapter::aiger::parser::parse_bytes`](../crates/mununu-core/src/adapter/aiger/parser.rs) — surface: CLI (`btor2 verify-liveness --justice`, `btor2 from-aiger`) + API (`POST /api/v1/btor2/verify-liveness`)

A BTOR2 `justice n l₁ … lₙ` (the AIGER 1.9 justice set HWMCC's liveness tracks use) is **violated**
iff an infinite path exists that respects every `constraint` at every step and visits every `lₖ`
and every `fair` literal infinitely often; it **holds** iff no such path exists. `verify-liveness --justice`
decides every justice line of the design with two sound rungs — `--rung exact|l2s|both`
(default `both`: exact first, l2s when it abstains):

- **exact** — `exact-symbolic` (full-state ROBDD): the Emerson–Lei fair-`EG` fixpoint
  `E_C G true = νZ. ⋀ₖ ◇ μY. ((Z ∧ lₖ) ∨ ◇Y)` is evaluated as `¬E_C G true`, universally over the
  initial states; HOLDS ⇔ no initial state starts a fair path. Bounded by the bit cap
  (`MUNUNU_BDD_MAX_BITS`); constraints restrict the modalities to legal frames. A ν that is still
  iterating after 4,096 steps is peeling a long chain one value per iteration (a stalling counter
  with the literal `cnt ≠ top`: the inner `EU` converges in two steps, the outer ν walks the
  counter); the engine then reads the fair cycle off the transitive closure of the transition
  relation — `Core(s) = ⋀ₖ ∃t. R⁺(s,t) ∧ R⁺(t,s) ∧ lₖ(t)`, `E_C G true = EF(Core)`
  (Touati–Brayton–Kurshan), the same closure the `EF` squaring rescue builds, under the same budget
  and refusal rule (`MUNUNU_BDD_SQUARING=0` disables both). The same set, exactly; a refusal
  resumes the iteration where it was.
- **l2s** — liveness-to-safety: the response monitor with antecedent `true`, consequent `false`
  and the literals as fairness atoms is exactly "a reachable cycle that visits every literal";
  the reachability portfolio (native BMC/k-induction ⊕ interpolation ⊕ btormc ⊕ Pono ⊕ rIC3) decides the `bad`.

Before either rung runs, the literals are exposed as `output`s (`mununu_j<i>_<k>`, `mununu_f<m>`,
`mununu_true`, `mununu_false`) — observation only, the design is otherwise untouched.

The input may be an **AIGER 1.9** file, binary (`.aig`) or ASCII (`.aag`), which is lowered to
BTOR2 on the fly (`btor2 from-aiger` prints that lowering): `input`, `state` + `init`
(an undefined AIGER init is a free state cell) + `next`, `and` / `not`, `output`, `bad`,
`constraint`, `justice`, `fair`. The AIGER toolkit's `aigtobtor` cannot handle latches and yosys
`read_aiger` rejects the binary 1.9 justice sections, which is why the lowering is in-house.

```bash
mununu btor2 verify-liveness --justice design.aig --json        # HWMCC sat = violated, uns = holds
mununu btor2 verify-liveness --justice design.btor2 --rung l2s
mununu btor2 from-aiger design.aig -o design.btor2
```

`scripts/hwmcc_live_study.sh` runs the verb over the HWMCC'17 LIVE set (download it; it is not
vendored) and adjudicates every verdict against the competition's `live.csv`. First sweep
(2026-10-11, ≤192-latch band, 129 instances, 300 s each in `mununu-sva`): 52 decided (13 HOLDS +
39 VIOLATED) with 0 disagreements against the published verdicts; the exact rung decided 28 at a
median of 0.10 s, the l2s rung 24 at a median of 58 s. The open rows are the exact rung's νμ
iterates over the unreachable state space (arena bound) and long chains (iteration budget) — see
[the consumer briefing](consumer-briefings/2026-10-btor2-verify-liveness --justice-from-aiger.md) for the
per-instance evidence.

The levers that measurement pointed at are applied by the exact engine's **ladder**
([`exact_ladder`](../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs)): one
`ExactSession` per property (bit-blast once), then an unrestricted attempt for a short slice, the
reachable-state restriction with a 5 s probe on a retryable abstention, and the unrestricted
remainder. Under `--rung both` the verb runs the ladder for 30 s, then l2s with **half** of what
the slice leaves (the reach portfolio's members take their bounds from it), then **k-liveness**
(`--rung kliveness`; [`kliveness_rung`](../crates/mununu-core/src/adapter/justice.rs#L363)) with half of
what l2s leaves, then the ladder with what remains; without `--timeout-ms` the members run at their
60 s defaults and each abstention note says so, naming every member's refusal or budget abstention.
`--parallel-rungs` ([`verify_justice_with`](../crates/mununu-core/src/adapter/justice.rs#L577)) races the three
rungs on threads, returns the first definite verdict and cancels the rest. In the race the l2s portfolio
runs without its exact member, which has no cancellation point (#816), and k-liveness runs rIC3 as one
`-e ic3` process instead of its portfolio (#986). **It is not a speed-up on a small host:** on the 129
HWMCC'17 LIVE rows at 4 CPUs and 300 s it decides 90 rows to the sequential order's 100 (13 lost, 3
gained, no verdict disagrees), and rows the exact rung decides alone run a median 5.7× slower, because
the rungs' solvers share the cores. The root fixpoint's early exit is on for every verdict path.

**k-liveness (Track V, 2026-11-10)** is the proof-side rung: a justice set is decided by bounding
how many *fair rounds* a path can complete — a round ends once every justice and fairness literal
has been seen since the previous one — and proving `rounds ≤ k` as plain `bad`-reachability
([`emit_kliveness_monitor`](../crates/mununu-core/src/adapter/btor2/kliveness_monitor.rs#L77): one
seen-bit per literal and a counter, no shadow state). The query goes to the proof-directed members
only (rIC3 in its own portfolio mode, Pono, native k-induction — no exact, no BMC), for widths
1, 2, 4, 8, 12, 16 bits. `Unreachable` at any width is HOLDS, sound on the concrete design and
complete on finite state (a reachable cycle that completes a round gives infinitely many, so some
width always suffices); `Reachable` is **not** a violation — the rung tries the next width and
never reports VIOLATED, which stays with l2s and the exact rung. Measured on HWMCC'17 LIVE
instances the exact rung abstains on (node budget) and l2s leaves open at 3,600 s: `cuabq4fro`
proved at k = 15 in 1 s, `cutarb8ro` at k = 255 in 14 s (iimc: 22 s and 3 s). Measured: `cucab09` (91 bits) from an arena
abstention at 137 s to HOLDS in 2.6 s, `cuabq2mfro` from 105 s to 4.3 s, verdict-identical by
gate — see [the levers briefing](consumer-briefings/2026-10-exact-reachable-restriction.md) and
[the gating briefing](consumer-briefings/2026-10-lever-gating-ladder.md). The l2s rung is
decided by the reachability portfolio and never by the exact engine: the monitor doubles the
design's state (a saved copy plus the loop flags), so its product is almost always over the bit
cap — a rule, not an accident of sizes.

A `--timeout-ms` **above** the 60 s default is also the owned members' budget in the full
portfolio: native BMC / k-induction's per-query bound and the interpolation member's bounds follow
it, as they already did under `--owned-only` (mununu#892). Before that fix the raised wall reached
the subprocess members and btormc's depth cap only, and native kept its 5 s per-query default
whatever the flag said.

**A stop at a time limit says what sets the limit** (mununu#1197). A member the portfolio's wall or
the run budget stopped, and the interpolation member stopped at one of its own two limits, close
their reason with the setting that set that limit on this run
([`SetBy`](../crates/mununu-core/src/adapter/run_budget.rs#L56)): `--timeout-ms` on the CLI, the
request's `timeout_ms` on the API, the budget variable that set the deadline under
`sv verify-auto`. A limit that is a constant of mununu's says so, and that no setting changes it.
With a timeout at or under the 60 s default the interpolation member's limits are its defaults, and
its stop says that they follow the timeout once it is above 60000 ms. The stops that still state
the fact alone are listed in mununu#1243.

**Native's per-query bound is not a clock** (mununu#893). The 5 s default — and the raised value
under `--timeout-ms` — is a *nominal* allowance converted into a deterministic z3 resource limit
(3 000 units per nominal millisecond, calibrated on the development laptop: 2.3–3.9 M units per
second on a hard query), so the same query stops at the same point on every host and under any
load. Before #893 it was a z3 `timeout`, and a query finishing in 4.9 s on one run and 5.1 s on the
next flipped a row between ⊥ and `holds` (HWMCC'20 `zipcpu_dcache-p588`). A stop on the limit is
an abstention **with its cause**: the row's `portfolio.abstained` lists `native` with the units and
the depth, and the note is `portfolio-budget-stop` (not `portfolio-refused`: a refusal names a
construct the member cannot carry and more budget will not help; a budget stop may be bought back
with a larger `--timeout-ms`). `MUNUNU_NATIVE_QUERY_RLIMIT` sets the units directly (`0` = none);
`MUNUNU_NATIVE_QUERY_TIMEOUT_MS` is an opt-in wall clock per query, off by default like
`MUNUNU_BDD_TIME_BUDGET_MS`, and a stop on it is named as the wall. The run budgets
(`MUNUNU_PROPERTY_BUDGET_MS`, `MUNUNU_VERIFY_BUDGET_MS`) still cap every query's wall when they are
in effect — that is the user's own clock, reported as `budget-expired`.

### `sv verify-auto` fair-cycle bridge — `// @mununu_assume GF <atom>` (mununu#477)

> Source of truth: [`escalate_bottom`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L8560) — surface: (CLI+API+UI)

A `// @mununu_assume GF <REG op VALUE>` inline annotation is **auto-applied to any response-shape guarantee** (`AG(a → AF b)`) in the same source. The SV verify-auto orchestration parses the `GF <atom>` into a typed fairness atom during annotation scanning; when a response-shape guarantee is left ⊥ by the first-pass members — or is refuted by one of them, which decides without the assumption (mununu#1073, §`violation-without-fairness`) — the ⊥-escalation router dispatches through [`response_liveness_rescue_under_fairness`](../crates/mununu-core/src/adapter/liveness_rescue.rs) (the fair-cycle l2s primitive described above) instead of the plain `response_liveness_rescue`. A definite `holds` under fairness means the guarantee holds against every environment schedule satisfying the assumption infinitely often; a definite `violated` is a reachable lasso satisfying the assumption that still leaves the request forever ungranted.

Multiple `// @mununu_assume GF <atom>` in one source accumulate as a conjunction `(⋀ⱼ GF fairⱼ)`. The scanner records the applied assume in the `annotation-properties` verification note; each fair-cycle rescue emits a `fair-cycle-rescue` note naming the assumption(s) applied.

Assumes that don't fit `GF <REG op VALUE>` — a state predicate, a non-response guarantee shape, or coupled multi-guarantee fairness — remain recorded rather than auto-applied. Route those through `mununu btor2 verify-liveness --fairness` on the emitted BTOR2, or model in CTXDSL where the GR(1) game engine handles multi-pair coupled fairness directly.

```systemverilog
// @mununu_assume GF grant_cpu == 1
// @mununu_guarantee nu Z. ((!(req == 1) || mu Y. ((ack == 1) || [] Y)) && [] Z)
module wb_mem_client(...);
    // ...
endmodule
```

```bash
# The guarantee is decided under GF(grant_cpu == 1) automatically:
mununu sv verify-auto wb_mem_client.sv
```

### An annotation inside a submodule follows it into every instance (mununu#897)

> Source of truth: [`expand_annotation_instances`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L3817) + [`TranslationReport::instance_prefixes`](../crates/mununu-core/src/adapter/slang/translate.rs) + [`MununuAnnotation::module`](../crates/mununu-core/src/mununu_annotations/mod.rs) — surface: (CLI+API)

A `@mununu_guarantee` written inside a module names its registers by their local names
(`fill0_q`). Verified with that module as `--top`, the names bind directly. Verified under a
**parent** top, the lift carries the register as `<instance>.fill0_q` — and since mununu#897 the
annotation follows: the scanner records the module each annotation sits in, the slang elaboration
records every instance of every module with its hierarchical prefix (the same walk that already
reports a sub-instance's `assert property` per instance), and the row is checked **once per
instance**, named `<prefix>ann_guarantee_<n>` with its label prefixed the same way and its atoms
qualified (`u_stage.fill0_q`). A module instantiated twice gives two rows; the top's own
annotations are unchanged; a module with no instance under the top keeps its row as written (it
will skip on the unbound name) and the `annotation-properties` note says so. Before this the row
was `skipped: predicate references unknown register/signal fill0_q` the moment the module was
verified in context — every annotation in a reused block stopped applying under the corpus's top.

```systemverilog
module sprite_stage (...);
  logic [3:0] fill0_q;
  // @mununu_guarantee(fill_bounded) nu X. ((fill0_q <= 12) && [] X)   // local names
endmodule
module stage_cdc (...);
  sprite_stage u_stage (...);
endmodule
```

```
mununu sv verify-auto stage_cdc.sv --source sprite_stage.sv --top stage_cdc --json \
  | jq -r '.properties[] | select(.name | startswith("u_stage.")) | "\(.name) \(.label) \(.outcome)"'
# u_stage.ann_guarantee_0 u_stage.fill_bounded holds
```

Row **names** change only for annotations that previously skipped under a parent top (they gain
the instance prefix); an expectation (`--expect`) or template reference written against the old
positional name of such a row must take the prefixed one.

### Naming an annotation property: `@mununu_guarantee(<name>)` (mununu#550)

> Source of truth: [`split_tag_name`](../crates/mununu-core/src/mununu_annotations/mod.rs) + [`scan_annotation_properties`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L4140) — surface: (CLI+API)

An annotation property is named `ann_guarantee_<index>` by position, so inserting one mid-file
re-points every pin below it. mununu#544 fixed that for SVA assertions by giving them a `label`;
this gives annotations the same thing, **optionally**:

```systemverilog
// @mununu_guarantee(tier3_recover) nu Y.((mu X.((st_q == 0) || <> X)) && [] Y)
// @mununu_guarantee               nu X. ((drop_q <= 1) && [] X)
```

The name becomes the property's **label**, which `--expect` already matches either way, and the
positional `ann_guarantee_<index>` is kept — so an existing index pin does not break when a
neighbour gains a name.

**Optional, never inferred.** An unnamed annotation stays unnamed. A name derived from the formula
text, the source line, or the enclosing module would change under edits that do not change the
property — which is the index-fragility this removes, wearing a different hat.

**Why the name rides on the tag and not the body.** A `name:` prefix inside the value would have to
be told apart from the body's own text, and the parentheses have no such ambiguity. (The body is
mu-calculus as `mu_calculus::parser` reads it — atoms are `ident`, `ident op decimal`, `ident op
ident [+ k]`; a bit-slice or a sized literal such as `wdata[7:0] == 8'hA5` is NOT accepted here:
slices are minted only for SVA-translated formulas.) A name may contain
`[A-Za-z0-9_.-]`; a malformed group (empty, containing a space, unclosed) leaves the tag
unrecognised and the annotation is skipped with a message, rather than being half-accepted under a
truncated name.

**A duplicate name is refused**, with the other property named in the message. A pin names every
property answering to it (mununu#716), so two annotations sharing a name would turn one claim into
a claim about both without the author saying so. This is deliberately stricter than SVA labels,
which may legally repeat — two asserts inside one labelled `begin…end` inherit the same label, so
refusing those would reject valid SystemVerilog. An annotation name is author-chosen, one per
annotation, and has no such excuse.

### Template instances as annotations: `@mununu_template` (2026-10-30)

> Source of truth: [`scan_annotation_properties_with`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L4149) + [`parse_template_body`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L4032) + [`template_annotations`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L5773) — surface: (CLI+API) — every `--source` of `sv verify-auto` and `POST /api/v1/sv/verify-auto`.

A property template (`mununu templates --domain rtl`) can be instantiated next to the design, so the
obligation is persisted with the RTL instead of living in a command line:

```systemverilog
// @mununu_template(no_trip)    rtl_never       BAD=lof_trip
// @mununu_template(trip_reach) rtl_reachable   TARGET="state_q == 3"
// @mununu_template(recover)    rtl_recoverable TARGET="state_q == 0"
```

The body is the template id followed by `KEY=VALUE` pairs; a VALUE with whitespace is double-quoted
(no escapes). The row is a guarantee like any other: labelled by the name in the parentheses — or
`tmpl.<instance>` when unnamed, the label a `--template` row has always had — with the instantiated
mu-calculus as its `formula`, the instance as written on a `template:` line beneath the label, and
its own `source:` line. An id the catalog does not define, a missing or unknown parameter, a KEY
without `=`, a repeated KEY or a quote that never closes is **skipped with that reason** in the
`annotation-properties` note, never dropped. The catalog is the run's: the built-in templates, the
deployment's packs and the project's (`--templates-file`, `verify.toml [templates] files`).

The `--template` / `--template-arg` flags still work and are rendered as these annotations
internally (one path, same labels and formulas as before); a flag that cannot be instantiated is a
hard error, because the user typed it. `--json` carries the instance as the row's `template`.

### Per-property assumptions: the `assumes=` modifier (2026-10-30)

> Source of truth: [`split_tag_head`](../crates/mununu-core/src/mununu_annotations/mod.rs) + [`row_modifiers`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L3998) + [`plan_assumptions`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L862) — surface: (CLI+API).

`--assumes` is one mode for the whole run. Some obligations are only meaningful **without** the
environment's promise — "the trip, once raised, holds until the stop" says nothing under an
assumption that excludes the trip — and the way to judge them used to be a second run with
`--assumes ignore`. The tag's parentheses take modifiers after the name, and `assumes=ignore` marks
one row exempt:

```systemverilog
// @mununu_template(trip_holds, assumes=ignore) rtl_hold_until HOLD=lof_trip RELEASE=stop_cmd
// @mununu_template(trip_reach_unassumed, assumes=ignore) rtl_reachable TARGET="state_q == 3"
// @mununu_guarantee(recover_plain, assumes=ignore) nu Y. ((mu X. ((state_q == 0) || <> X)) && [] Y)
```

Under `--assumes precondition` such a row keeps its formula — it never reads the assumption monitor,
so its cone excludes it and the engines decide it on the un-assumed design — while every other row
is judged under the applied assumptions. The verdict is the one `--assumes ignore` gives that row,
in the same run as the assumed ones; the row prints `assumes: exempt — judged on every trace …`, the
assumptions note lists the exempt rows, and `--json` carries the reason as `assumes_exempt`. Under
`--assumes ignore` or `check`, or when no assumption was applicable, the modifier changes nothing
and the same line says so rather than staying silent. `assumes=precondition` is the default said
out loud; `assumes=check` is refused (a run mode, not a property's), as is any modifier key this
version does not know.

**Refused annotation lines reach the report** (2026-10-30). A `@mununu_…` comment the scanner
cannot read — a tag typo (`@mununu_gurantee`), a malformed head (`@mununu_guarantee(a b)`, an
unclosed `(`, empty `()`) — used to vanish: the obligation was silently not checked. It is now a
`skipped` item of the `annotation-properties` note with the file, the line and the reason, and that
note becomes a scope caveat. An unknown `(* mununu_… *)` attribute is reported in the same way
(mununu#1525); it was skipped silently before. `(* mununu_missing_module *)`, the mark of a stub, is
known and is no annotation.

### An annotation that is not read (mununu#1525)

> Source of truth: [`finish_unasked_rows`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`scan_annotation_properties`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API) — every `--source` of `sv verify-auto` and `POST /api/v1/sv/verify-auto`, and the `sv-yosys` sources of a `verify` project.

A property that the run cannot read is a property that the run did not check, so the strict outcome is
not `holds`.

| The text | What the report says | Strict outcome of a run where everything else holds |
|---|---|---|
| a `@mununu_guarantee` or `@mununu_template` that does not parse, has a malformed name, names no known template, or repeats a name | a `skipped` row `ann_unread_<n>`, labelled with the name you wrote, with the parse error and the source line | `unknown` |
| a tag that mununu does not know (`@mununu_gurantee`, `(* mununu_foo = "…" *)`) | the same row: it may be a misspelt guarantee | `unknown` |
| an `@mununu_assume` that the run cannot read or does not apply | an entry of the `assumptions` note, under what was not applied | `holds` stays; a `violated` is `unknown`, because the counterexample may break the assumption |
| a `@mununu_predicate` that cannot be read | the `annotation-properties` note only: a predicate is a hint to the engine and changes no answer | unchanged |

The rows are numbered apart, so `ann_guarantee_<n>` keeps its number when a neighbour stops parsing.
`--expect '<label>=skipped'` accepts one. Before, the text was named in the `annotation-properties` note and
the run could end `holds`, with exit code 0.

`@mununu_assume SIGNAL = VALUE` is applied only when the run has `--pin SIGNAL=VALUE`. The annotation
alone ties nothing.

## No-sidecar SystemVerilog verification: `sv verify-auto`

> Source of truth: [`verify_auto`](../crates/mununu-core/src/planner/entry.rs#L125) — surface: (CLI+API+UI)

`sv verify-auto` takes a SystemVerilog module and checks its properties with **no
hand-written sidecar and no supplied formula**. End to end:

1. **slang** elaborates the source and extracts the design's own SVA `assert` /
   `assume` / `cover` properties, translating each to mu-calculus.
2. **Yosys** (yosys-slang's `read_slang`) lifts the RTL to a BTOR2 model.
3. Cube predicates are **auto-seeded from each property's atoms** (no sidecar to
   author) and the CEGAR loop refines on an undecided verdict.
4. Each property gets a `holds` / `violated` / `unknown` / `skipped` verdict.

The HTTP request is just the source plus options — there is no `sidecar` or `formula`
field:

> Source of truth: [`sv_verify_auto_handler`](../crates/mununu-core/src/api/handlers.rs#L2429) — surface: API

```bash
mununu sv verify-auto my_module.sv --reset rst_ni=low
```

**Declare the reset.** `--reset SIGNAL=low|high` (repeatable; API `resets`) names the design's reset and the level at which it is active, as the set-up of a formal tool does; a `verify project` source declares it as `resets = ["rst_ni=low"]` in its options. The run starts from the state it leaves and holds it inactive. Nothing is inferred without it: the reset is then a free input and a register the design does not initialise starts at any value. The examples below that show only another flag leave it out for brevity.

> Source of truth: [`parse_reset_declarations`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L1423) — surface: CLI+API

```jsonc
// POST /api/v1/sv/verify-auto
{ "lift": { "source": "module m(...); ... assert property (...); endmodule" },
  "must_edge_inference": "smt-hyper-must" }   // all fields optional; absent = "auto" (mununu#663): per-target must for
                                               // AG EF / AG AF-class properties, may-only for the rest
// → { "properties": [ { "name": ..., "outcome": "holds" | "violated" | ... } ], "unsupported": [...] }
```

The response reports a verdict per translated assertion, plus a list of assertions
that did **not** translate (surfaced honestly, never silently dropped) and
model-level diagnostics.

### LTL bodies in annotations: `@mununu_guarantee ltl …` (2026-10-27)

> Source of truth: [`scan_annotation_properties`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L4140) + [`translate_universal_text`](../crates/mununu-core/src/ltl/universal.rs) — surface: (CLI+API) — every `--source` of `sv verify-auto` and `POST /api/v1/sv/verify-auto`.

A guarantee body that starts with the keyword `ltl` is an LTL formula, read over **every** path
from reset — the same reading as a CTXDSL `body = ltl …;` — and translated into the mu-calculus
the engine decides. The report shows the row **as written** (2026-10-29): the text line reads
`formula: ltl G (…)` with the decided mu-calculus on a `translated:` line beneath it, and the JSON
row carries `formula` (the LTL), `formula_language: "ltl"` and `translated` (the mu-calculus). A
mu-calculus body, a template instance and an SVA row keep `formula` as the mu-calculus, carry
`formula_language: "mu-calculus"` and no `translated` key:

```systemverilog
// @mununu_guarantee(rod_scram_releases_clutch) ltl G (scram_cmd -> F clutch_release)
// @mununu_guarantee(rod_fault_motor_off)       ltl G (state_q == 5 -> !motor_up)
// @mununu_guarantee(rod_scram_next_cycle)      ltl G (scram_cmd && state_q != 5 -> X (state_q == 4))
```

- **Fragment:** the one [`ltl::universal`](../crates/mununu-core/src/ltl/universal.rs) documents —
  `G φ`, `X φ`, `F b`, `b U b`, `b W b`, `φ && φ`, `b || φ`, with `b` propositional; the response
  `G (b -> F b′)` and the recurrence `G F b` are inside it. `F` and `U` require a successor
  (`<> true`), so a path that deadlocks never satisfies them vacuously. A body outside the fragment
  (`F G p`, `G p || G q`, `F (p && X q)`) is **skipped with the subformula named**, under the
  `annotation-properties` note, never translated into a different property.
- **Atoms:** `ident`, `ident op decimal`, `ident op ident [+ k]` with `==`, `!=`, `<`, `<=`, `>`,
  `>=` — the shapes a mu-calculus body takes; no bit-slices, no sized literals.
- **Operators:** `G` / `always`, `F` / `eventually`, `X` / `next`, `U` / `until`, `W` /
  `weak_until`, `R` / `release`, `!`, `&&`, `||`, `->`, parentheses.
- **A violated weak-until ships its path.** `p W q` is translated in the spelling the one-path
  safety witness monitor compiles (`nu W. ((q || p) && (q || [] W))`, the same reading as
  `nu W. (q || (p && [] W))`), so a VIOLATED `G (a -> X (!a W b))` carries its counterexample —
  found by native BMC on the monitor, like any other safety row (mununu#821). A VIOLATED row
  whose shape that monitor cannot compile keeps its `witness-unavailable` note through the report's
  notes rebuild — before mununu#821 the rebuild discarded every per-property note a verdict pass
  had pushed.
- **`eltl` is not an annotation keyword.** The some-path reading (`F p` as `EF p`) is what a plain
  mu-calculus body already expresses — `mu X. (p || <> X)` — and an `eltl` body is skipped with
  that spelled out.
- Naming (`@mununu_guarantee(<name>) ltl …`), the positional `ann_guarantee_<index>`, `--expect`
  and the duplicate-name refusal apply unchanged.

The translated row is decided like any other annotation: `exact-symbolic` under its cap (an atom
over a primary input goes through the inputs-in-the-state product), the cube members, the reach
rescue; `decided_by` says which.

### The machine-readable report: `--json` (mununu#536)

> Source of truth: [`impl From<&AutoVerifyReport> for SvVerifyAutoResponse`](../crates/mununu-core/src/api/models.rs) — surface: (CLI+API)

**Do not parse the transcript.** `sv verify-auto --json` emits the *same document* the HTTP API returns, described by [`docs/api-schemas/sv-verify-auto-response.schema.json`](api-schemas/sv-verify-auto-response.schema.json) and pinned by a drift test. One shape, both surfaces:

```bash
mununu --quiet sv verify-auto design.sv --source design_sva.sv --top design --reset rst_ni=low --json
```

```jsonc
{
  "properties": [
    { "name": "dut_sva_0", "kind": "assert", "formula": "nu X. …", "formula_language": "mu-calculus",
      "outcome": "holds", "detail": null, "seeded_predicates": ["st_q == 2"] },
    { "name": "dut_sva_1", "kind": "assert", "formula": "nu X. …", "formula_language": "mu-calculus",
      "outcome": "unknown", "detail": "32768 cell(s)", "unknown_cells": 32768, "seeded_predicates": [] },
    { "name": "ann_guarantee_0", "label": "alternates", "kind": "assert",
      "formula": "G (start_a -> X (!start_a W start_b))", "formula_language": "ltl",
      "translated": "(nu G1. …)", "outcome": "violated", "detail": "1 cell(s)", "false_cells": 1,
      "seeded_predicates": [] }
  ],
  "unsupported": [ { "name": "dut_sva_2", "kind": null,
                     "reason": "unsupported binary op: BinaryAnd" } ],
  "diagnostics": { "state_register_count": 12, "blackboxed_modules": [], "gated_resets": ["rst_n=1"],
                   "auto_provided_stubs": [], "frontend": "yosys-slang (read_slang)",
                   "config_values": ["cfg_timer=7"], "cutpoints": [] },
  "notes": [ { "kind": "coverage-summary", "level": "info", "summary": "…", "items": [] } ]
}
```

**A run with no property does not lift the design.** When the design holds no assertion the run can turn into a property, it stops before the lift: `diagnostics.not_lifted` holds the reason, a `design-not-lifted` note says what was not reached, and there is no register count and no `abstraction-posture`. Exit 0 from such a run does not mean the design lifts; `sv lint` lifts it.

**`properties[]` is the verdict record. Notes are commentary — never count them.** A note is prose written for a human reading a terminal; `properties[]` is the answer. Concretely: read `outcome` per property, and take the ⊥ figure from `unknown_cells` (or `false_cells` / `skip_reason`) rather than parsing the `detail` sentence that contains it.

```bash
# every property and its verdict
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json | jq -r '.properties[] | "\(.name) \(.outcome)"'

# did anything fail to translate, and why?
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json | jq -r '.unsupported[] | "\(.name): \(.reason)"'

# act on a scope caveat without string-matching prose
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json | jq '[.notes[] | select(.level=="scope-caveat")]'
```

`unsupported[]` carries mununu's own **reason** for every assertion it could not translate (`"unsupported binary op: Divide"`, `"dynamic bit-select …"`). An assertion that does not appear in `properties[]` is not being checked, and this is where it says why.

### Which engines decided a row, and which refused: `portfolio` (mununu#873)

> Source of truth: [`PortfolioAttributionView`](../crates/mununu-core/src/api/models.rs#L3716) — surface: (CLI+API)

When a ⊥ row goes to the reachability portfolio (the safety, liveness, fair-cycle and
reachability rescues), the row carries `portfolio`: the members that answered (`decided_by`) and
the members that refused the design, each with its reason (`refused`). `decided_by` at the row's
top level names the stage (`reach-rescue`); `portfolio.decided_by` names the engines. A member in
neither list ran and abstained: unknown, out of budget, or cancelled after another member won.
The key is absent when no portfolio ran on the row.

```jsonc
{ "name": "wide_zero", "outcome": "holds", "decided_by": "reach-rescue",
  "portfolio": { "decided_by": ["native"],
                 "refused": [ { "member": "exact", "reason": "exact: … over the cap" } ] } }
```

```bash
# which member decided each rescued row, and who refused it
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json \
  | jq -r '.properties[] | select(.portfolio) | "\(.name) \(.outcome) by=\(.portfolio.decided_by) refused=\([.portfolio.refused[].member])"'
```

### The counterexample of a violated safety property (mununu#710)

> Source of truth: [`attach_safety_witnesses`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L2119) — surface: (CLI+API)

Every VIOLATED safety property carries a `trace` (`kind: "finite"`) — whichever engine decided it:
the **shallowest** reset → violation path on a one-path monitor of the formula, one `steps[]` entry
per cycle with its register `state` and the `inputs` that drive it (the last step's inputs are what
tripped the assertion). Since mununu#744 the path is found by a bit-level member when one is
present — rIC3's IC3 (`--witness`, under the rescue slice; its own BMC is as slow as native BMC on am2901) — and its witness is **replayed on the
concrete simulator** before it ships ([`btor2::witness`](../crates/mununu-core/src/adapter/btor2/witness.rs):
the initial frame from the witness, every later frame recomputed from its inputs; a witness that
does not replay is refused); native BMC re-derives the path when rIC3 is absent, declines, or its
witness did not replay, and is the `--owned-only` behaviour. The CLI prints it under the property:

```text
  [assert] u_s.hs_sub_sva_0: VIOLATED (1 cell(s))
        formula: nu X. (((u_s.q == 0)) && [] X)
        counterexample (reset -> violation):
          [0] u_s.q=0
              in: a=1
          [1] u_s.q=1
              in: a=0
          (1 monitor cell(s) per step not shown: the property monitor's latches and $past shadows; --json lists them under steps[].monitor)
```

(`a_sub_q_zero: assert property (q == 1'b0)` inside instance `u_s`, whose `q` follows the free
input `a`.) A trace lists the **design's** registers in `state`: the cells the verifier adds — the
monitor's history latches (`mununu_wit_…`), the `$past` shadows (`a__past`), fault-rewrite state —
go to `steps[].monitor` ([`is_monitor_cell`](../crates/mununu-core/src/trace.rs)); a register yosys
named through a bound checker's port (`u_x_sva.state_q`) shows the design's name (`state_q`) when the
flattened netlist has that net on the same bits; and the clock, which the model steps implicitly, is
not listed among the inputs.

### A counterexample shows the signals the property reads (mununu#1369)

> Source of truth: [`TraceNames::attach_signals`](../crates/mununu-core/src/trace.rs#L323) — surface: (CLI+API), every counterexample of `sv verify-auto` and its route

A step's `state` and `inputs` are the model's registers and free inputs. A property may read a name
that is neither: an output of combinational logic (`assign y = q + d`), or a register behind an
asynchronous reset the run did not declare, which the model holds as `b = clr_n ? <register> : 0`.
Each step lists such a signal under **`signals`**, with the value the model gives it at that step
from the step's own registers and inputs. Only the names the row's property reads are listed.

```text
  [assert] two_resets_sva_0: VIOLATED (1 cell(s))
        formula: nu X. (((!(((armed && clr_n__past) && (!(clr_n)))) || (b == 3))) && [] X)
        counterexample (reset -> violation):
          [0] armed=0, state_11=0
              in: clr_n=1
              signals: b=0
          [1] armed=1, state_11=3
              in: clr_n=0
              signals: b=0
```

`state_11` is the register behind `b`: the design gives that cell no name of its own (its name is
on the mux of `clr_n`), so the path lists it under the model's name, `state_<node id>`
(mununu#1459). Every producer of a path lists such a cell, so a violation that depends on its start
value shows the value: on `assert property (@(posedge clk) b != 4'd5)` the path is
`[0] armed=0, state_11=5`, `signals: b=5`. At cycle 1 above `clr_n` is low and `b` is 0 whatever the
register holds.

A signal has a value at a step only when the step's listed values fix it. Where they do not (it
reads a memory, or a cell the path does not list), the step has no entry for it and the trace's
**`signal_gaps`** says so: `{signal, from, through, reason}`, one entry per run of steps. A path
written as runs carries the signals as cells of role `"signals"`.

**Who else reads the signals (mununu#1460).** The witness of `sv verify-recoverability` and
`btor2 verify-recoverability` lists the signals its target reads, the same way. `verify-liveness`
returns a verdict and no path, so it has nothing to list them on. The Verilator replay compares
them with the simulator: at each step it puts the step's inputs on the ports, lets the design
settle, reads each signal and compares it with the trace, then ticks the clock. The failing
cycle's inputs are driven before the last edge too, so an assertion that reads an input there
(`q == 2 |-> q + d != 9`) fails under Verilator as it does in the model. `replay.gtkw` lists them
under "signals the property reads". When the model takes one step per clock period (a property
clocked on both edges) the signals are not compared, and the bench's `skipped` list says so.

The replay leaves a cell under the model's name out of the comparison and says so. When the
property reads the design's name for it (`b` above), the bench writes the register's start value
from the signal at step 0, so the simulator starts where the trace starts (mununu#1475); a
register with no name that the property does not read is not written.

**Each violated row's path search runs under a slice of its own (mununu#1257).** The verdicts are
fixed before the search starts, so the search of one row takes at most the rescue slice
(`MUNUNU_RESCUE_SLICE_MS`, 60 s by default; `0` leaves the run's budget alone to bound it) and
never the time of the rows after it. A search that stops at the slice leaves the row with a
`witness-unavailable` note (stage `search`) that closes with the setting of the limit that bound
it: that variable, unless less of the run's budget was left. The search is also what can
contradict the row (a member that proves the violation unreachable turns it to `unknown`), so
that cross-check stops at the slice with it. A row whose turn comes
when the run's time is spent, the run was cancelled or the memory ceiling was reached has the same
note with stage `budget`, and a row whose formula does not parse back has stage `parse`. When a
member's path ships and the search for the first one (native BMC, one query per depth up to the
path's) did not finish in the row's slice, the path still ships and the row has a
`witness-not-shortest` note (`items: [member]`) that says so: the path is a confirmed
counterexample, and a shorter one may exist.

A replayed path is a genuine counterexample, so the trace also cross-checks the verdict. It is
absent when neither finder returns a replayable path within its bound (native BMC: 60 cycles plus
the property's own depth; the whole search of a row: its slice), or when only the branching reading fails — and
the row then carries a `witness-unavailable` note (`items: [stage]`) naming which stage of the path
finder declined and why (mununu#803) (`[] a || [] b` can be false at a state although every single path
satisfies one of them). Liveness carries a `lasso` trace (`loop_start` marks where the last step
loops back), a refuted `AG EF` decided by a trap certificate a `trap` trace, and a bare `EF p` an
`unreachable` trace listing `unreachable_target`. A liveness or recoverability row the exact engine
refutes ships its lasso best-effort: when the extraction fails after the verdict (an exhausted BDD
arena, a panic caught at that site) the verdict stands, the trace is absent, and the row carries the
same `witness-unavailable` note with `items: ["exact-witness"]` and the engine's reason (2026-10-27). Every verb that returns a path uses this one
`Trace` shape since 0.5 (`btor2 verify` with `--witness` or a fault `--target`, cegar, the game's
starvation lasso); see [`docs/api-schemas/verdict.md`](api-schemas/verdict.md). Since N5.4 (2026-11-16) `btor2 verify --witness` ships the
counterexample the **deciding member** carried out of the portfolio, replayed on the concrete simulator
(`trace_by` names it: `sat-bmc`, `ic3`, `btormc`, `ric3`, `ric3-bmc`, or `native-bmc` for the
re-derivation) — that member's own path, **not necessarily the shallowest**: `trace_shortest` says whether
the member established that no shorter counterexample exists (`true` for `native-bmc` and for `sat-bmc`'s
plain search; `false` when `sat-bmc`'s dynamic step answered a window with a deeper path, mununu#1057;
absent when the member does not say — `ic3`, btormc, rIC3); a member whose own witness
did not replay is listed in `trace_replay_failed` (`sole_decider` when the verdict rests on it alone; the owned
`ic3` replays inside the engine, so its failure — a cell wider than the simulator's 128 bits — is listed with or
without `--witness`, mununu#1143). **Every verb that reads a reach-portfolio outcome carries that list
(mununu#1175)**, so a result that rests on an unconfirmed path never reads like a replayed one: a `sv verify-auto`
row has it as `portfolio.trace_replay_failed` (text report: an `unconfirmed path:` line under the row), with the
antecedent-vacuity probe and the `AG EF` trap certificate listing theirs as note items; the response and justice
`verify-liveness` / `verify-justice` rows, `check-fsm` rows and a `verify-recoverability` discovered assumption
(`holds_under[].notes`) carry one line per member in `notes` — `<member>: the path it found was not confirmed on
the concrete simulator (<reason>); no other member found a path, so this result rests on it alone` (or `<members>
found a path too`; on a contradiction, `… and <members> proved there is none`); `sv cdc-lint` appends the line to the gray-step finding's detail; `btor2 verify --fault …
--target` has `trace_replay_failed` on its summary. A member
of that second search that PROVES `bad` unreachable is a contradiction, not a note (mununu#1076): the verdict becomes
`unknown` with `contradiction: true`, that member joins `unreachable_by` beside `reachable_by`, no trace ships, and
`trace_unavailable_reason` says so; a `sv verify-auto` row goes to `unknown` with `bottom_reason: engine-contradiction`. That alarm is the row's verdict for the run: no later portfolio member and no rescue runs the row, and a verdict another member returned for it is named in the reason, not adopted (mununu#1368).

### A long counterexample is written as runs (mununu#1258)

> Source of truth: [`Trace::wire`](../crates/mununu-core/src/trace.rs#L933) — surface: (CLI+API) — every `--json` report and API response that carries a `trace`

Every `trace` has **`length`**, the number of steps of the path. A path of at most 1,000 steps is
written as before, one object per step in `steps`. A longer one is written whole in another form,
and says so with **`encoding: "runs"`**:

- `steps` is empty, and **`runs`** has one entry per cell — `register`, `role` (`"state"`,
  `"inputs"`, `"monitor"` or `"signals"`: where a step would list it), `bits`, and its `runs` over the path.
- A run is `{from, through, value, hex}`: the cell holds that value from step `from` to step
  `through`, inclusive. With **`stride`**, the cell counts: its value at step `from + k` is
  `value + k × stride` modulo 2^`bits` (a down-counter's stride is 2^`bits` − 1). A cell wider than
  64 bits has `value: null`, its value in `hex`, and never a stride. A step no run of a cell covers
  does not show that cell.
- A **`slice`** entry covers the cycles from `cycle` to **`through`** when the same lines decided
  each of them.

Nothing is left out: the steps can be rebuilt from the runs. `loop_start` and the cycles of
`repair_candidates` index the path as before. A long path whose steps carry something that is not
a cell — an injected fault, a CTXDSL label or state name — is written as steps whatever its length.
The 419,201-step counterexample of `examples/verify/v13_video_timing_raster_twin` was an 806 MB
report in the step form (2026-11-24, debug build). The text report is not changed: it prints every
step.

### Replaying a counterexample under Verilator: `--emit-testbench` (2026-10-24)

> Source of truth: [`counterexample_testbench`](../crates/mununu-core/src/adapter/verilator/replay.rs#L253) — surface: (CLI+API)

`--emit-testbench DIR` writes, for every property that carries a counterexample, a Verilator
testbench under `DIR/<property>/` (`tb.cpp` and a `Makefile`). The testbench is built from the RTL
sources, not from the lifted netlist, so it is an independent cross-check of the engine's trace in
the sense of the [claims policy](policies/claims-integrity.md). It holds every reset the run held
active for one cycle and then releases them all (the resets and their polarities come from
`diagnostics.gated_resets`; with none declared there is no reset cycle). A register the model
starts at any value (the `free-start-values` note: the design does not initialise it and no held
reset gives it a value) has the trace's start value written into it before the first comparison,
because the simulator would power it up at a value of its own; the bench prints how many it wrote,
and one it cannot write (wider than 64 bits, a name it cannot spell) is listed as skipped with that
reason. It then drives the inputs of every
cycle from the trace, compares every design register the trace names against its value and prints
`MATCH` or the first `MISMATCH`, then clocks one more cycle so that the bound SVA, compiled with
`--assert`, fires on the violating state. Internal registers are read through `--public-flat-rw`,
a register under a generate loop or an instance of an instance array (`g$0.r`, `u$1.cnt` in the
trace) through Verilator's name for that scope;
synthetic cells (`__past` shadows, inputs-in-the-state cells, monitor latches) have no RTL
counterpart and are listed as skipped. On a design with
[several independent clocks](#several-independent-clocks-each-clock-ticks-on-its-own-mununu1487) the
bench drives every one of them and raises those that tick. Otherwise it drives the input the design
is verified on; where that is not one input (merged clocks, a derived clock) it takes the first of
`clk`, `clk_i`, `clock`, `i_clk`, `aclk` and `clk_sys` that the primary source mentions.
`--tb-clock PORT` names another. The bench is for the top module the run verified, whether `--top`
named it or the lift found it (mununu#1551). The testbench writes names as they
are, so each is held to what it can write: a clock (or pinned reset) that is not a port name — a
letter or `_`, then letters, digits and `_` — means no testbench, and the row says why
(`replay testbench: not written — …`, `trace.replay.not_generated`); an input port outside that, or
a register whose flat name is not such names joined by `.`, each scope with its constant indices
(`g$0`), with element indices at the end (`u_sub.cnt`, `mem[3]`, `g$0.h$1.r`), is left out of the
replay and listed as skipped with the reason: a cell the verifier added is "not an RTL signal", any
other is a register the testbench cannot read.

```bash
mununu sv verify-auto rod.sv --source rod_sva.sv --top rod --emit-testbench tb
make -C tb/p_no_fault      # in mununu-sva
# MATCH
# [0] %Error: rod_sva.sv:2: Assertion failed in TOP.rod.u_sva.p_no_fault
```

Over HTTP, `emit_testbench: true` (and optionally `tb_clock`) on `POST /api/v1/sv/verify-auto` puts
the same files in each row's `trace.replay.testbench` (`tb_cpp`, `makefile`, `checks`, `skipped`); the
Makefile's `SOURCES` names `<top>.sv` and the additional sources as the request named them.

**What the Makefile compiles (mununu#1323).** Verilator reads all the files it is given as one
compilation unit and does not look for an `` `include `` beside the including file, so the Makefile
is not the source list as given: `SOURCES` leaves out a listed file that another listed file
includes (it is read where it is included), and puts the files that declare a package first; the
rest keep your order. `INCDIRS` has the directory of every listed source, then any `--include-dir`.
When the build still gives no verdict the row is `replay: unavailable` and its reason starts with
Verilator's first error.

**`make trace` — the same replay as a VCD for GTKWave (2026-10-27).** The generated Makefile has a
second target that builds the testbench with Verilator's `--trace` and `-DMUNUNU_TRACE` in its own
`obj_dir_trace`, runs it, and leaves `replay.vcd` beside `tb.cpp`: every signal of the design, two
time units per cycle (the clock low then high), the reset cycle first. The plain `make` is unchanged
and never needs the VCD library.

```bash
make -C tb/p_no_fault trace       # in mununu-sva
# MATCH … wrote replay.vcd
gtkwave tb/p_no_fault/replay.vcd  # the registers the trace names, and everything else
```

**`--replay` — mununu builds and runs it (2026-10-29).** With `--emit-testbench DIR --replay`, mununu
runs `make` and then `make trace` in each `DIR/<property>/` itself (Verilator from
`MUNUNU_VERILATOR_PATH` or `$PATH`, `make` from the host) and reports the simulator's verdict on the
row, so the transcript carries the replay instead of leaving it to the reader:

```
        replay dir: tb/alternates (16 checks); open: gtkwave replay.vcd replay.gtkw
        replay: match — 0 of 16 checks disagree; verilator 5.0xx
        replay vcd: tb/alternates/replay.vcd (2037 bytes)
```

A `mismatch` names the first disagreeing comparison (`first at cycle 3: state_q = 0x2, trace says
0x1`); an assertion that fires on the final state is a `replay assertion:` line; everything `make`
printed is in `DIR/<property>/replay.log`.

Another assertion of the design may fail at an earlier step of the same trace. The bench goes on to
the last step, and that failure is in the log (`result.log`, `replay.log`) above the `MATCH` line, not
in `result.assertions`. An assertion whose action is `$fatal` does end the simulation: the row is then
`replay: unavailable`, and the reason shows Verilator's line for it.

**What a replay confirmed.** `match` says one thing: the bench made at least one comparison and no
register disagreed with the trace. Two more things are said beside it, never left to the absence of
a line:

- A bench that compared nothing (every cell the trace names was left out) reports
  `replay: nothing compared — 0 checks`, `outcome: "nothing-compared"`, not `match`.
- On a row that is a violated `assert` written in the RTL, with a finite path, Verilator is expected
  to report that assertion failing. `result.assertion` says what it did: `"fired"`; `"not-fired"`
  (`replay assertion: did not fire`); or `"another-fired"` (assertions failed, none at the row's
  source line). When it did not fire, `result.note` (`replay note:`) says what that leaves open:
  either the design does not violate the property on this run, so the trace is a run of the model
  the design does not have (a mununu defect: please report it with the testbench), or Verilator
  does not check this assertion as written; the replay cannot tell which. The field is absent on a
  row with no assertion to expect: a `@mununu_guarantee` annotation, a template row, a `cover`, a
  lasso.

A counterexample is confirmed on the RTL when the outcome is `match` and the assertion `fired`. When the replay cannot run — Verilator or `make`
missing, a compile error — the row says `replay: unavailable — <reason>`, never nothing. A build or
a run that does not finish within the tool time limit (`MUNUNU_TOOL_TIMEOUT_MS`, 15 minutes) is
stopped and the row says `replay: timed out — <reason>` (`outcome: "timed-out"`): nothing is known
about the trace, and the reason names the variable that waits longer. `--json`
carries the same object under `trace.replay.result` (`outcome`, `reason`, `checks`, `mismatches`,
`first_mismatch`, `assertions`, `assertion`, `note`, `vcd_bytes`, `verilator`, `log`), beside `trace.replay.testbench`,
`trace.replay.dir` and `trace.replay.gtkw`; over HTTP, `replay: true` with `emit_testbench: true`
runs the bench in a scratch directory on the server and returns the same `result` (no `dir`).

**Where the bench can be built (mununu#1176).** Verilator builds through `make`, and its makefile
refuses a directory whose full path has whitespace; a `Makefile` word cannot carry whitespace
either. mununu says so in its own words instead of leaving `make`'s:

| what has the whitespace | what the report says | what to do |
|---|---|---|
| the `--emit-testbench` directory (its full path, after links are resolved) | the files are written; under `--replay` the row says `replay: unavailable — Verilator's make build does not run in a directory whose path has whitespace (…)`; without `--replay`, a line on stderr says `make` will not build there | pass `--emit-testbench` a directory whose full path has none |
| a source path (the CLI writes the resolved path; the API writes `source_name` and `additional_sources[].name`), or any character outside ASCII letters, digits and `_` `-` `.` `/` | no bench for that run: the text row says `replay testbench: not written — <why>`, and `trace.replay.not_generated` carries the reason (with `--replay` / `replay: true`, `trace.replay.result` is `unavailable` with the same reason) | CLI: copy the sources under a path with only those characters (a link is not enough: the path is resolved before it is written). API: name the sources with only those characters |
| the server's scratch root (`MUNUNU_LIFT_STAGING_ROOT`, else the system temporary directory) on `replay: true` | `trace.replay.result` is `unavailable`, naming the variable | set `MUNUNU_LIFT_STAGING_ROOT` to a directory whose path has none |
| a top module name with a character a Makefile word cannot carry (an escaped identifier) | `not written`, as a mununu limitation — nothing to change in the design | none |

The verdict and the trace are unaffected in every row; only the Verilator cross-check is missing,
and the report says which one and why.

**`replay.gtkw` — the scene, ready to open.** `--emit-testbench` also writes a GTKWave save file
beside the testbench: the clock, the trace's inputs and the registers it names, in trace order,
under `TOP.<top>.`, vectors in decimal as the report prints them. `gtkwave replay.vcd replay.gtkw`
from that directory opens on exactly the signals the counterexample is about; the API returns the
file as `trace.replay.gtkw`.

### Where in the RTL: the `cells:` legend under a counterexample (2026-10-29)

> Source of truth: [`cell_sources`](../crates/mununu-core/src/adapter/yosys/mod.rs#L1976) + [`source_index_from_ast`](../crates/mununu-core/src/adapter/slang/mod.rs#L509) + [`fill_declarations`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L1237) + [`TraceNames::tidy`](../crates/mununu-core/src/trace.rs#L261) — surface: (CLI+API) — every `sv verify-auto` row with a path, and `POST /api/v1/sv/verify-auto`.

Every counterexample ends with a legend naming where each cell it shows lives in the RTL — the
registers of the first step, then its inputs, in that order:

```
        cells:
          state_q ← pump_pair.sv:33 (register, assigned at pump_pair.sv:52)
          lof_q ← pump_pair.sv:36 (register, assigned at pump_pair.sv:52)
          flow ← pump_pair.sv:26 (input)
```

`file:line` is the net's declaration; a register also names the `always` block(s) of the flop(s)
that drive it, which is where the value the trace shows was assigned. Both halves come from two
sources. **yosys's `src` attributes** carry them where the netlist has them: **yosys-slang**
(`read_slang`, the one product front end since 2026-11-04) stamps storage cells (recent builds stamp
nets too) with the RTL's own file and line. **slang's own AST** (`--ast-json-source-info`, a second
run on the same staged files the SVA extraction uses) fills every gap: each port, net and variable's
declaration, and, for a register, the edge-triggered `always` block(s) assigning it (`always_ff`,
`always @(posedge …)`). What the AST cannot place is a name the lift invented (a yosys-internal
net). Such a cell keeps its kind and no line, and the report lists it. (Before 2026-11-04 an sv2v
pass could rewrite the source first; the netlist's lines were then sv2v's output's and the AST
supplied both halves — that path is now the dev-only oracle of `test_support` builds, never a
product lift.)

The report says what it has: no status line when every cell is placed, `source map: partial — <what
is missing>` under `model:` when something is (`no declaration for …`, `no assignment line for …`),
`source map: unavailable — <reason>` and no legend
when nothing could be placed. A half the map lacks is simply left out of the cell's line
(`state_q (register, assigned at pump_pair.sv:52)`), never shown as a placeholder. `--json` carries
the legend as `trace.sources` (`cell`, `kind`, `declared`, `assigned`) and the status as
`diagnostics.source_map` (`status`: `available` | `partial` | `unavailable`, `reason`). A cell the
map does not know, such as a monitor latch, is simply not listed.

### Where in the RTL: each row's `source:` and `involves:` (2026-10-30)

> Source of truth: [`property_sources_of`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L1353) + [`attach_involves`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L2818) + [`cone_named_signals`](../crates/mununu-core/src/adapter/btor2/dep_graph.rs#L298) + [`compact_lines`](../crates/mununu-core/src/trace.rs#L120) — surface: (CLI+API) — every `sv verify-auto` row, and `POST /api/v1/sv/verify-auto`.

Every row says where the property is written and which RTL lines it is about, whatever its verdict:

```
  [assert] ann_guarantee_0: VIOLATED (1 cell(s))
        label: alternates
        source: pump_pair.sv:13
        formula: ltl G (start_a -> X (!start_a W start_b))
        translated: (nu G1. ...)
        involves: pump_pair.sv:24-26, 31-33, 36-37, 40, 42, 44-45, 47-48, 52, 54-57, 59-63
```

**`source:`** is the property's own line. An SVA row's is the assertion statement, from the same
AST run; it is joined on the row's positional name *and* its label, so if the two slang runs ever
saw different assertions the row gets no line rather than a neighbour's. An `@mununu_guarantee`
row's is its comment. A `@mununu_template` row's is its comment; a `--template` flag's row has no source line and prints none.

**`involves:`** is the code the verdict is about: every register, input and named wire in the
property's cone of influence (the same closure the engines' cone reduction uses: data flow, `next`,
constraints and fairness), mapped to its declaration, the `always` block(s) driving it, and every
statement that writes it — procedural assignments in any `always` block and continuous `assign`s.
A register the model names through a bound checker's port (`u_x_sva.state_q`) counts as the
design's own net. Lines are grouped by file, consecutive lines collapsed into ranges. It is the
cone's code, not a causal slice of a counterexample: on a VIOLATED row the defect is somewhere in
these lines, and on a HOLDS row they are what the proof covered. A reset pinned with `--pin` is a
constant, so its lines are not in the cone. Absent when the source map placed nothing in the cone.

`--json` carries both on the row: `source` (`{file, line}`, absent when unknown) and `involves`
(`[{file, line}]`, absent when empty). The text line is the JSON key followed by the value.

### The lines that decided a counterexample: `slice:` (2026-10-30)

> Source of truth: [`Netlist::slice`](../crates/mununu-core/src/adapter/yosys/netlist.rs) + [`TraceNames::attach_slice`](../crates/mununu-core/src/trace.rs) + [`PropertyVerdict::trace`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L345) — surface: (CLI+API) — every `sv verify-auto` row with a counterexample, and `POST /api/v1/sv/verify-auto`.

`involves:` is the code the verdict is about; the slice is the code that **ran** on this
counterexample. After the `cells:` legend, every RTL counterexample lists, per cycle, the lines that
decided the values the property read at that step — the branch taken and the operands that
controlled it, nothing else:

```
        slice:
          [0] lane_arbiter.sv:34  case (state_q)
          [0] lane_arbiter.sv:35  IDLE:           if (req) next = LANE_A;   // the first draft always grants A
          [0] lane_arbiter.sv:45  always_ff @(posedge clk or negedge rst_n) begin
          [0] lane_arbiter.sv:53  start_a <= (next == LANE_A) && (state_q != LANE_A);
          …
          [2] lane_arbiter.sv:35  IDLE:           if (req) next = LANE_A;   // the first draft always grants A
```

`[t]` is the step whose transition the lines decided. The slice is the path-slicing idea of
software model checking (Jhala & Majumdar, 2005) applied to the netlist: the flattened netlist the
legend already reads (yosys's `write_json` after `flatten` and an `opt_clean` that keeps every named net, every cell stamped with its
statement span) is evaluated on each step's registers and inputs, and walked backwards from the
property's atoms with the **controlling-value rule** — a `$mux` / `$pmux` contributes its selector
and the selected input only (the `case` arm not taken is gone), an `and` whose output is 0 the
operands that are 0, an `or` whose output is 1 the operands that are 1; a register sends the walk
to its `D` at the previous cycle; an input or a constant ends it. The result is the cone's
statements that ran, plus the branch headers that selected them (a `case (state_q)` line writes
nothing, so `involves:` does not list it, and the slice names it because the `$pmux` it lowers to
chose the arm). On the fixture above the cone is 24 lines and the slice four to six per cycle — the
FAULT and default arms write `next`, so the cone lists them, and the slice does not; the `assign`s
to the grant outputs are downstream of what the property reads and are in neither.

**Never smaller than the truth.** A cell type the evaluator does not know keeps its whole fan-in
and the slice says so: `slice: widened — cell type(s) the evaluator does not know, their whole
fan-in kept: $shiftx`. The evaluation is cross-checked against the engine's own one-step evaluator
on the lifted BTOR2 (every register's `D` at `t` is the trace's state at `t+1`, and the engine's
`next_state`). When no slice can be made the report says why, once: `slice: unavailable — no
netlist: the model did not come from the SystemVerilog lift` (a BTOR2 given to the `btor2` verbs), or
`… the property reads no public net of the netlist`. Inputs the run pinned (`--pin`, the gated reset, `--config-value`) are
evaluated at their pinned value, since a trace does not list them. Display only: no engine reads
the slice and no verdict changes.

`--json` carries it as `trace.slice` (`[{cycle, lines: [{file, line, text}]}]`, `text` the line as
written, trimmed, at most 72 characters) and `trace.slice_status` (`{status: "exact" | "widened" |
"unavailable", reason}`), on every `Trace` the response holds.
### Repair candidates under a counterexample: `--localize` (2026-10-30)

> Source of truth: [`repair::localize`](../crates/mununu-core/src/adapter/btor2/repair.rs) + [`attach_repair_candidates`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L2632) + [`AutoVerifyReport::trace_of`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L1195) — surface: (CLI+API) — `sv verify-auto --localize`, `POST /api/v1/sv/verify-auto` with `localize: true`.

`involves:` is the code the verdict is about; a counterexample is what happened. `--localize` asks
the next question, with the counterexample's **inputs fixed**: which register's next-state function,
if it were free to take any value at some cycles, would let the property survive the whole trace?
Each such register is a **repair candidate** — the place a one-register change could remove this
counterexample:

```
        repair candidates (with the trace's inputs fixed, a change here avoids the violation within 4 cycles):
          state_q at [1] := 0x3: lane_arbiter.sv:47, 52
          stall_q at [0] := 0x4: lane_arbiter.sv:48, 55-56
          start_a — reads the property: a change here changes what is measured, not what happens
          start_b — reads the property: a change here changes what is measured, not what happens
```

`[t] := v` is the frame the override acts at and the value it writes; the lines are the statements
that write the register. This is SAT-based design debugging (Smith, Veneris et al., 2005; BugAssist,
Jose & Majumdar, 2011) at register granularity, bounded to the trace. **engine:** native BMC
(in-process Z3, QF_BV), depth = the trace's last frame — where the monitor's `bad` fired; a frame
beyond it would have free inputs, and a violation they cause is not this one — one query per
register in the property's cone and per override budget, which is why it is opt-in. Each row's
queries run under a limit of their own, `MUNUNU_RESCUE_SLICE_MS` (60 s by default; `0` leaves the
run's budget alone to bound them): a row stopped there is `partial`, and its reason names the setting.

**Candidates, never causes.** A register upstream of the property can repair by steering the design
elsewhere: on the fixture above, forcing the stall counter to its limit at reset trips the fault arm
one cycle later, the arbiter parks in FAULT and the second grant never happens — a correct answer
to the question asked, and not where the bug is. So the candidates the property does not read come
first, **ranked by how close to the violation their change acts** (the state register at frame 1 —
the state entering the second request — before the stall counter at reset), and a register the
property reads directly — overriding what is measured "repairs" anything — comes last, in its own
bucket. Override budgets are tried from one frame up (one, two, three, unbounded), and for one frame
the frames from the last backwards, so the report names the latest single-frame change that still
avoids the violation rather than a scatter of harmless overrides. On the fixture that is frame 1,
not 2: the `start_a` pulse is computed from the combinational `next`, so a change to what the
register takes at frame 3 cannot stop it, while any frame-2 state other than IDLE does — the kind of
fact the register-level question answers exactly, and a statement-level one would not.

The model of each query is the design with the row's violation as a `bad` — the same safety witness
monitor the counterexample path itself came from — with the fault posture's override mux on the
register's `next` (`en` / `val` free), a cycle counter and one `constraint (cycle != t) || (in ==
v_t)` per design input and frame, and the design's `bad`s folded into a `seen` latch; the query's
`bad` is "survived to the last frame". A lasso (liveness) counterexample has no finite length to fix
and says so; so does a row whose shape has no `bad` monitor, whose counterexample recorded no
inputs, or whose formula does not parse back (a mununu defect; the row had no status at all before
mununu#1257). The status is always stated: `done`, `partial` (the cap of 64 candidates, or a query that
could not run, with the reason), `none` (no single-register change avoids the violation within the
trace), `unavailable` (with why). Display only: no engine reads it and no verdict changes.

`--json` carries `trace.repair_candidates` (`[{register, cycles, values, lines, reads_property}]`,
in the ranked order) and `trace.localization` (`{status, reason}`); the API request takes
`localize: true`.

### A recoverability row refuted by a trap certificate (2026-10-21)

> Source of truth: [`search_trap`](../crates/mununu-core/src/adapter/trap_certificate.rs#L355) + [`TRAP_CERTIFICATE_DECIDED_BY`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L9800) — surface: (CLI+API) — `sv verify-auto` / `POST /api/v1/sv/verify-auto`, every `AG EF` row the main pass leaves ⊥

`AG EF p` (recoverability) is false iff some reachable state can never reach `p` again. When the
main pass leaves such a row ⊥, the re-plan first looks for a **trap**: a value `v` of `p`'s own
register that is reachable from reset and closed under every transition. Both are safety
questions on the model as given, decided by the reach portfolio: closure is the `|=>` monitor
`R == v |=> R == v` (native k-induction proves a genuine trap at depth 1), reachability is the dual
of `EF (R == v)`. A certified trap makes the row **VIOLATED**, `decided_by: "trap-certificate"`, with
the reset → trap path as the counterexample and a `trap-certificate` note naming the trap, where the
candidate came from and which engines decided each half. The CLI prints the path under the heading
`counterexample (reset -> trap; the trap is closed, the target is never reached again)`.

Candidates are tried cheapest first: a row of the same report that already HOLDS the terminal idiom
`AG (R == v → AG R == v)` (the `*_error_is_terminal` system properties), then the register's value
domain (its enum values, else the constants it is initialised to, compared against or assigned), at
most 16, each check under a 10-s budget inside the row's rescue slice. The certificate **only
refutes**: a search that certifies nothing leaves a `trap-certificate-search` note (each candidate
`reachable-but-open`, `closed-but-unreachable` or undecided) and the recoverability ladder runs as
before. It is **withheld** — `trap-certificate-withheld` (ScopeCaveat) — when the register's
sequential cone reads a free leaf (an undriven net, a `--cutpoint`, a black-boxed output): the
closure would transfer to the RTL, the path into the trap might not. `--no-rescue` turns it off with
the rest of the re-plan.

On the full OpenTitan `edn` IP this is how the three `AG EF Idle` rows decide: each FSM's SEC_CM
`Error` state is reachable (a software `ERR_CODE_TEST` write) and terminal, so none of them recovers
under `rst_ni=1` ([the full-IP section](#running-a-full-ip-opentitan-edn--block-to-ip-scale-measured) below).

### Asserting the verdicts you claim: `--expect-*` (mununu#537)

> Source of truth: [`adapter::slang::expectations::evaluate`](../crates/mununu-core/src/adapter/slang/expectations.rs) — surface: (CLI+API)

A verification gate never wants "did it pass". It wants **"did exactly this happen"**. Three verbs, on both surfaces:

```bash
# every property holds, nothing unsupported/unknown/skipped, and there are EXACTLY 8 of them
mununu sv verify-auto dut.sv --source dut_sva.sv --top dut --reset rst_ni=low --expect-all-hold --expect-count 8

# a contrast twin: these must be VIOLATED, and every other property must still HOLD
mununu sv verify-auto faulty.sv --reset rst_ni=low --source dut_sva.sv --top dut --expect-violated dut_sva_sva_1

# exact per-property claims; unnamed properties are ignored, but an unnamed VIOLATED still fails
mununu sv verify-auto dut.sv --reset rst_ni=low --source dut_sva.sv --top dut \
    --expect 'dut_sva_sva_0=holds,dut_sva_sva_1=unknown'
```

| flag | the failure it exists to catch |
|---|---|
| `--expect-all-hold` | stricter than `--fail-on unknown`: also rejects `skipped` (which the gate treats as a pass) and an assertion that did not translate — both are properties not being checked |
| `--expect-count N` | a binding that stopped binding produces **fewer** properties, and a smaller all-green set reads as a clean pass. Nothing else catches it, because a property that stopped being produced is invisible to every per-property check |
| `--expect-violated a,b` | a twin that breaks *every* property teaches nothing about which property covers which fault, so "everything else still holds" is not optional |
| `--expect 'a=VERDICT,…'` | pins exact verdicts; an **unnamed** VIOLATED is still a failure, so the verb cannot become a way to ignore what you did not mention |

**What a key names (mununu#716).** A key in `--expect-violated` or `--expect` names a property by
its SV **label** or by its positional name, label first: if any property carries the key as its
label, the key names those properties and no positional name is consulted. A repeated label names
**every** property carrying it — each one must have the claimed verdict, and failures are reported
under the instance path. The same rule decides the completeness half of the claim, so a twin
pinned by its label (`--expect-violated a_clr_lands`) is "named" in "every other property must
still hold" and in "an unnamed VIOLATED is still a failure". Before mununu#716 the completeness
rules matched the positional name only, and a label-pinned violated claim always failed.

**Exit codes.** Declaring an expectation **supersedes** `--fail-on` — it has to, or `--expect-violated` would exit 2 on the very violation you asked for.

| exit | meaning |
|---|---|
| `0` | expectations met |
| `4` | **a verdict was not what you claimed** |
| `1` | the run failed (tool error) — including a malformed `NAME=VERDICT` |
| `64` | the command line was rejected (usage error) |

`2` / `3` remain the ordinary verdict gate for runs that declare no expectations.

#### Pinning a ⊥ is the sound way to record one

`--expect 'sva_1=unknown'` records an abstention as a **claim**, and the claim fails when the property becomes decidable. That is the desired behaviour, not an annoyance: monono's `video_timing` twin pinned `sva_1=UNKNOWN`, mununu#503 made it decidable, and the gate failed on the next run — an upstream improvement surfaced as a signal instead of vanishing into silence.

There is deliberately **no** "tolerate undecided" flag. One was written downstream and deleted: it was introduced for three abstaining assertions that turned out to be **false rather than hard**, and the excuse made the abstention comfortable until they were restated decidably and all nine held. A ⊥ should keep feeling like "not checked".

The API peer is an `expectations` object on the request (`all_hold`, `count`, `violated`, `named`), with the result returned as `expectations: { satisfied, failures[] }` — so an HTTP consumer learns *which* claim failed without parsing prose.

### SVA `assume` statements are preconditions: `--assumes`

> Source of truth: [`AssumeMode`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L729) + [`emit_assume_ok_monitor`](../crates/mununu-core/src/adapter/btor2/assume_monitor.rs) + [`relativize`](../crates/mununu-core/src/adapter/slang/assume_guarantee.rs) — surface: (CLI+API)

An `assume property (P)` restricts the traces a design is checked on, as a formal tool reads it.
By default (`--assumes precondition`, API `assumes: "precondition"`) each supported assumption is
applied: the guarantees are checked on the traces along which every applied assumption has held
so far. Under `check` each assumption is instead checked like an assertion and constrains nothing
(the behaviour before 2026-10-15); `ignore` drops them.

```bash
mununu sv verify-auto prim_arbiter_ppc.sv --reset rst_ni=low --top prim_arbiter_ppc ... --json \
  | jq '.assumptions'
# {"mode":"precondition","applied":["ReqStaysHighUntilGranted0_M"],"unapplied":[],
#  "unguarded":[],"consistency":"consistent"}
```

**How.** The assumptions become one monitor signal `mununu_assume_ok`, true while every applied
assumption has held at every cycle so far (a latch: once broken, false for good). Each boolean
block of a guarantee is guarded by it — `(!ok || B)` where the guarantee quantifies universally,
`(ok && B)` inside a `cover`, the `EF` of a recoverability check, or a guarantee whose ROOT is an
`EF` (an `rtl_reachable` instance, a `mu X. (t || <> X)` body; until 2026-10-30 such an `assert`
row got the universal excuse at its root, which the bad cycle-0 input below satisfied at once — a
vacuous HOLDS, mununu#837) — so every engine evaluates the
same relativized formula and the safety and liveness rescue lanes still reduce it. The cycle-0
input is the environment's choice: a property whose first temporal operator is existential (a
`cover`, an `EF …`) is satisfied when SOME cycle-0 input satisfies it, so a bad input at reset
cannot make a reachable cover look unreachable (mununu#757); universal properties quantify that
input universally.

**A state that can no longer keep an assumption (mununu#1498).** An assumption may break some
cycles after the choice that makes the break certain: `assume property (!x2)`, `x2` a copy of the
input `x` two cycles late, still holds in the two cycles after `x` was high. Such a state is on no
run that keeps the assumptions. What it counts for depends on what the answer rests on, and is the
same whatever the distance:

| the property | the answer | a prefix that keeps the assumptions so far and cannot go on keeping them |
|---|---|---|
| a safety assertion (`AG B`, `a \|-> b`, `a \|=> b`) | `violated` | counts: a failure reached before any assumption breaks is a failure |
| the same | `holds` | counts: `B` was shown on it too, which is more than was asked |
| a `cover`, an `EF` | `holds` (reached) | counts: the witness is a prefix on which every assumption holds |
| the same | `violated` (not reached) | counts: not reached on it either |
| a response (`a \|-> s_eventually b`) | `holds`, `violated` | does not count: the answer is about runs that keep the assumptions for ever |
| recoverability (`AG EF t`, the request of `verify-recoverability`), `EF AG t`, an `EF` or `EG` inside an `AG` | `holds`, `violated` | does not count, as a state to recover from or as a way back: both are read on the states from which some run keeps the assumptions for ever, `nu K. (ok && <> K)` |

The BTOR2 `constraint` lines of a model given to `btor2 verify-recoverability` restrict its runs in
the same way and are read in the same way. The verb then has the exact engine alone: when it gives
no verdict, or when no run keeps the constraints for ever, the answer is `unknown` and
`ladder_stop` says which.

**Applied:** `assume property (B)`, `A |=> B`, and the bounded sequence `A1 ##1 … ##1 An |=> B`
(the form `A[*n] |=> B` translates to, as in a datasheet's "a heartbeat at least every 8 cycles":
`(!hb)[*7] |=> hb`), all over booleans (expressions included), each with an optional `disable iff`.
A sequence is tracked with one latch per step, so its obligation falls due in the cycle the
sequence ends and a break in the sequence cancels the attempt. Any other shape is reported under `unapplied` with the reason, and the
guarantees are checked without it — the stronger obligation. Every lossy step makes an assumption
WEAKER, never stronger: an obligation that reads `$past` is enforced only once that history is
filled, and a `disable iff` voids the attempt at any of its cycles.

**Vacuity: contradictory assumptions (mununu#1449).** `consistency` is decided by the engines, as
one more property of the run (`AF ¬ok`: "every run eventually breaks an applied assumption"), on
the model the run decides on, so with the declared reset held inactive and every `--pin` in place.
`consistent` means some run satisfies the assumptions for ever. `contradictory` means none does:
the assumptions contradict each other (`assume property (req && !req)`), the declared reset
(`assume property (!rst_n)` under `--reset rst_n=low`), a pin (`assume property (req)` under
`--pin req=0`), or the design itself from some cycle on (`assume property (!phase)` on a `phase`
that toggles). A property that the engines answer HOLDS for under such assumptions was judged on no
complete run, and it is **not reported as `holds`**: the row is `unknown` with
`bottom_reason.kind = "contradictory-assumptions"` (`determinism: "reproducible"`) and
`vacuity.kind = "assumptions-contradictory"`, the run's `verdict.outcome` and
`verdict.strict_outcome` are `unknown`, and the exit code is the one of any undecided run (`3`
under `--strict` or `--fail-on unknown`, `0` by default). The reason names the assumptions applied and what to do: `--assumes check` to
see which assumption fails and at which cycle, `--assumes ignore` to judge the properties without
them, or correct the `--reset` / `--pin` an assumption contradicts. Each such row also gets an
`assumptions-contradictory` note and the `vacuous-guarantee` note every withheld pass gets.

What the other answers report (the rulings of 2026-12-30, mununu#1455). The runs a row was judged
on all end where an assumption breaks, so what decides is whether the answer needs anything past
that end:

| the row | the engines' answer | reported |
|---|---|---|
| a universal safety assertion | VIOLATED | `violated`: the counterexample is a run prefix on which every applied assumption holds |
| a `cover`, an `EF` | HOLDS (reached) | `holds`, with an `assumptions-contradictory` note that says the answer stands: it was reached before any assumption breaks |
| a `cover`, an `EF` | VIOLATED (not reached) | `unknown`, `contradictory-assumptions`: it may be reached past the end |
| any other shape (recoverability, a response) | HOLDS or VIOLATED | `unknown`, `contradictory-assumptions` |
| any | undecided, skipped | as answered |

Also left as answered: a row that was not judged under the assumptions (`assumes=ignore`,
or listed in `assumptions.unguarded`); and every row when the check itself did not decide
(`consistency: "unknown"`: the verdicts stand, and the `assumptions` note says the consistency is
unknown). `sv mutate` and a `verify` project's `sv-yosys` sources run this verb and read the same
rows.

The check is this verb's, for SVA `assume` statements. No other restriction is checked for
leaving a run, but for the BTOR2 `constraint` lines of `btor2 verify-recoverability` (mununu#1498:
`unknown` when no run keeps them): a `constraint` that is never true (`btor2 verify`,
`btor2 verify-liveness`), a `--fairness` atom that never recurs
(`btor2 verify-liveness`, `sv verify-liveness`) and a `@mununu_assume GF` atom on this verb still
give `holds` with nothing said (a mununu limitation); `btor2 verify-liveness --justice` is `holds`
when no fair path exists, which is the HWMCC reading.

**The verbs that take their property from the request read the `assume` statements of the
file** (mununu#1468, mununu#1476; the ruling of 2026-12-31). An assumption constrains every proof
run on the file that carries it, so on `sv verify-recoverability`, `sv verify-liveness` and
`sv check-fsm` each one is applied, or a verdict it could change is withheld and the report says
so. One reader sorts them ([`read_assumptions`](../crates/mununu-core/src/adapter/sv_verify.rs)):

| the assumption | how it is read |
|---|---|
| its whole body holds one-bit inputs at 0 or 1 at every cycle (`assume property (!done)`, `en == 1'b1`, `!a && b`) | a tie: each input is tied for the run, as `--pin` ties it |
| the same, against a `--pin` or against the inactive level of a declared reset, or on an input a falling-edge register reads | not applied |
| any other invariant (`a \|\| !b`, a comparison, a register; also what a `disable iff` makes of an invariant) and an implication over a fixed number of cycles with no `disable iff` (`a \|=> b`, `a ##1 b \|=> c`), over signals of the design as written | through the signal `mununu_assume_ok`, as `sv verify-auto` applies it |
| an implication under a `disable iff`, an assumption with `$past` or with an expression the translator names, an unbounded sequence, a liveness assumption, an immediate `assume`, one the translator does not carry, any of the third row on a design clocked on both edges | not applied |

| the verb | a tie | through the signal |
|---|---|---|
| `sv verify-recoverability` | applied | applied: `AG EF target` is decided on the runs that keep the assumptions, by the exact engine alone (the predicate-cube ladder does not read the signal; when the exact engine gives no verdict, `ladder_stop` says so) |
| `sv verify-recoverability --refine` | applied | not applied: run without `--refine` |
| `sv verify-liveness --request … --grant …`, with or without `--fairness` | applied | applied: a request is owed its grant on the runs that keep the assumptions |
| `sv verify-liveness --response` | applied | not applied: ask one pair at a time |
| `sv check-fsm`, with or without `--liveness` | applied | not applied (a mununu limitation) |

An `assumptions-applied` note lists what was applied and how; the tied inputs are among the
pins of a recoverability run. When an assumption is not applied, an `assumptions-not-applied`
note names each one with the reason, and what is reported depends on what the property is about:

| the verb | the engines, without the assumption | reported |
|---|---|---|
| `sv verify-liveness`, every form | `holds` | `holds`: the property is about every run, so it holds on the fewer runs the assumption leaves. The note is a scope caveat that says the proof did not use the assumption (the ruling of 2026-12-31) |
| the same | `violated` | `unknown`, no deciding member and no counterexample: the run may be one the assumption removes. With `--response`, the pairs that were proved keep their members |
| `sv verify-recoverability` | `holds`, `violated` | `unknown`: a state may lose its way back when runs are removed, and the state a violation rests on may be one only a removed run reaches |
| `sv check-fsm` | any | every register's verdict and `returns_to_reset` `unknown`, the encodings the inventory had called unreachable or absorbing listed as `undecided` |

Where a verdict is withheld the note is a soundness caveat. When every run of the design breaks
an applied assumption, `sv verify-recoverability` answers `unknown` and `ladder_stop` says the
assumptions leave the design no run. When an assumption applied through the signal fixes the
condition the design's reset reads (`rc == 2'b00` under `if (!rc[0])`), a `holds` of `sv
verify-recoverability` is `unknown` with the `held-in-reset` note, as on `sv verify-auto`. To get
a verdict, write the assumption in an applied form
when that is what it means, or run on a copy of the source without the `assume` statements the
question does not need. Until mununu#1468 no assumption was read on these verbs; until
mununu#1476 `sv verify-liveness` and `sv check-fsm` read none and said nothing, and a request
that starves only on a run the file's assumptions exclude was reported `violated`.

**The report.** Assumptions never appear among `properties`, so `--expect-*`, `--fail-on` and the
pass/fail totals count guarantees only. A note of kind `assumptions` lists what was applied: every
verdict is scoped to the traces those assumptions admit.

### Real assertion macros, synthesis macros for the lift: `--lift-override`

> Source of truth: [`VerifyAutoOptions::lift_overrides`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L3235) + [`apply_lift_overrides`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L5652) — surface: (CLI+API)

`sv verify-auto` reads the sources twice: slang extracts the SVA, and yosys (`read_slang`) lifts the RTL to
BTOR2. Some assertion macro sets do not survive the lift — OpenTitan's real `prim_assert.sv` expands
`ASSERT_FPV_LINEAR_FSM` into a local-variable property and a `posedge !rst_ni` flop, which the
lift rejects — while the design's synthesis shim (every `ASSERT` macro expands to nothing) lifts fine
but leaves slang nothing to extract. `--lift-override NAME=PATH` replaces the source named `NAME`
for the **lift only**; extraction still reads the original:

```bash
mununu sv verify-auto prim_esc_sender.sv --reset rst_ni=low --top prim_esc_sender \
  --source prim_assert.sv --source prim_assert_standard_macros.svh \
  --lift-override prim_assert.sv=shim/prim_assert.sv \
  --lift-override prim_assert_standard_macros.svh=/dev/null
```

Every report of a run with an override says so: the `lift-override` note lists the replaced
sources (in `notes` on `sv verify-auto`, in `lift_notes` on the other verbs), and
`sv verify-auto` has them in `diagnostics.replaced_sources`.

Blank every header the real macro set stages that the shim does not include (the `/dev/null`
line): staged, it re-defines the `ASSERT` macros the shim compiles out and the lift fails as
before. Prefer the real-macro lift when it succeeds — assertion-side logic (OpenTitan's
`fpv_err_present`) exists only there, and a property reading it skips on a shim lift.

`NAME` is a file name as staged — the primary's or a `--source`'s; on the API the primary is
`top.sv` and the field is `lift_overrides: [{name, content}]`. A name that matches no source is an
error (a typo must not silently lift the real file), and so is a name given twice. The override
changes nothing about what is checked: the assertions are the real ones, and the model is the RTL
with its assertion code compiled out, which is what the shim is for.

### One clock per model: multi-clock designs are refused, `--merge-clock-domains` (mununu#758)

> Source of truth: [`clock_domains_with_hierarchy`](../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: (CLI+API) — every SV verb that lifts (`sv verify-auto`, `sv verify-liveness*`, `sv verify-recoverability`, `sv cegar`, `sv check-fsm`, `sv lint`, `sv cdc-lint`, `sv mutate`); API `merge_clock_domains`, reported in `notes` (`sv verify-auto`) or `lift_notes` (the other verbs)

On `sv verify-auto` a design on several independent input clocks is not refused: each clock ticks on
its own ([below](#several-independent-clocks-each-clock-ticks-on-its-own-mununu1487)). This section is
what the other verbs do with it, and what every verb does with the other multi-clock shapes.

The BTOR2 model has one implicit clock: every register steps on it. After `flatten` the lift writes
a netlist snapshot and counts the clock domains — every distinct (clock net, edge) that a flop or
a clocked memory port fires on. The snapshot holds every storage cell the model holds, also one
that no output port reads (a register that only an assertion reads, or a memory read through a
net that only an assertion reads): before 2026-11-23 it held the output ports' cone alone, and a
domain outside that cone was not counted (mununu#1229). More than one domain is refused, naming
them:

```text
adapter/yosys: the design has 2 clock domains (clk_dst (posedge, 2 cells), clk_src (posedge, 1 cell)); …
```

Lifting such a design onto one clock steps every domain together: a crossing defect that needs
one domain to tick while another does not (a lost pulse, an incoherent multi-bit bus) cannot
happen in that model, so a HOLDS does not transfer. What a VIOLATED is worth depends on what was
merged (mununu#1202):

| what was merged | the lockstep model | HOLDS | VIOLATED |
|---|---|---|---|
| several input clocks | a subset of the design's runs | does not transfer | transfers: the domains can tick together |
| a gated clock | the run where the gate stays passing — if its edge is the one the other cells fire on | does not transfer | transfers only under two conditions the reader checks: the gate passes a clock of the list onto the edge the entry names (`on `posedge clk` while the gate passes`: read off the one `$and` / `$or` by the lift, and consistent with that clock's own cells — consistent, never established; nothing is read for a `$mux`, a `$xor`, a divider or a gate whose clock input is not a clock of the list), and the gating can stay passing (never checked) |
| a divided clock | not a run of the design | does not transfer | does not transfer |
| a clock tied to a constant; a clock with no driver in the lifted design (undriven, a black box, a cut net, several drivers) | not a run of the design, or not known to be one | does not transfer | does not transfer |
| both edges of one clock — written directly (`posedge clk` and `negedge clk`) or through an inverted copy (`posedge clk_n` with `clk_n = ~clk`) | not a run of the design: the two edges never tick together | does not transfer | does not transfer |
| a gate that passes a clock of the list onto the other edge of it than that clock's own cells fire on (`posedge g` with `g = ~clk & en`; `negedge g` with `g = clk & en`; `posedge gn` with `gn = ~g` — each beside `posedge clk`) | not a run of the design: for one `$and` / `$or` cell the output cannot make that edge at the instant the clock makes its listed one, whatever the other inputs do | does not transfer | does not transfer |

A clock net that is a copy of an input through inverters and buffers is that input's clock
(mununu#1324): the scan keys the domain on the input and on the edge of it the cells fire on,
flipped once per inverter, and the domain entry says how the design wrote it —
``clk (negedge, 1 cell, written as `posedge clk_n`: an inverted copy of `clk`)``. A `negedge`
flop on the inverted copy is on `posedge clk`'s domain, a copy through two inverters on the
input's own edge. A copy of a *derived* clock's output is read the same way, on that output:
`posedge gn` with `gn = ~g`, `g = clk & en`, is ``g (negedge, 1 cell, derived: driven by `$and`,
on `negedge clk` while the gate passes, written as `posedge gn`: an inverted copy of `g`)``. The
middle clause is the gate's **phase**: for a derived clock driven by one `$and` / `$or`, the scan
reads each input of that cell through inverters and buffers, and for each clock of the list an
input is a copy of, says which edge of that clock the cells fire on while the gate passes it (the
cells' edge on the gate's output, flipped once per inverter between the input and the clock).
Against that clock's own cells the claim is definite: a different edge — `posedge g` with
`g = ~clk & en`, `negedge g` with `g = clk & en`, `posedge gn` with `gn = ~g`, each beside
`posedge clk` — is a lockstep the design cannot run (the gate's output cannot make that edge at the
instant `clk` makes its listed one, whatever the other input does; under Verilator with the gate
passing none of the three ever fails the issue's assertion while the merged model says VIOLATED),
and under the opt-in the caveat says neither verdict transfers. The same edge (`g = ~clk & en`
beside `negedge clk`, which does fail under Verilator; `clk & ~en_n`) is consistent, never
established — the gate may never pass — so the derived caveat states its two conditions and that
the lift checked at most the first. The claim stops at one cell: a gate of a gate is related to
the inner gate's output, never to the clock behind it, and a `$mux`, a `$xor`, a divider or a
gate whose clock input is not a clock of the list records no phase. A copy through anything else
(`clk ^ pol`, a mux of clocks, a gate: its own `derived` root on its output; a black box, a cut:
its own net) is never keyed onto an input's edge: the parity is read only along inverters and
buffers, never guessed. Both edges of one input — and no other clock — are lifted
exactly, with one model step per clock period (mununu#1256; the next section). Where the lift
cannot do that the design is refused in its own words, and the refusal offers no flag:

```text
adapter/yosys: the design clocks storage cells on both edges of `clk_a` (clk_a (posedge, 1 cell); clk_a (negedge, 1 cell, written as `posedge clk_an`: an inverted copy of `clk_a`)). The two edges of one clock never fall at the same instant, so the model needs one step per clock period with the two edges in order, and this design has another clock domain beside them, which a model of one period of this clock does not place — a mununu limitation (nothing to change in the design; no flag of this verb changes it; mununu#1256). Clock domains: …
```

Under `--merge-clock-domains` such a design still lifts in lockstep, with the caveat that neither
verdict transfers (the last row above; a `holds` beside any merged-clock caveat is a strict
`unknown`, and a `violated` carries `verdict.counterexample_model: "merged-clock-model"`,
mununu#1467, [`docs/api-schemas/verdict.md`](api-schemas/verdict.md#a-holds-beside-a-caveat-that-says-it-does-not-transfer-mununu1467)); the caveat's detail says to leave the flag out when the
two edges are the design's only clock domains.
`sv cdc-lint` reads a copy the same way: a path
from a flop on `posedge clk_a` to one on `posedge clk_an` is a same-clock path, not a crossing,
and a crossing into a flop on another input beside it stays a crossing. Before 2026-12-12 the
copy was an independent input clock: the merged model's VIOLATED was claimed to be a run of the
design, and the lint reported a crossing between the two.

The caveat's summary and detail say which case the run is in. The lift does not tell a gated
clock from a divided one (both are `derived`), so for a derived clock the caveat says a VIOLATED
transfers only if it is a gate. Until 2026-10 the lift did exactly that, silently, for any clock
not named like `clk` / `clk_i` (mununu#758). `--merge-clock-domains` (API `merge_clock_domains`)
keeps that reading as an explicit choice, and every verb that takes it says so in its report: the
`clock-domains-merged` soundness caveat lists the domains (its `items`) and says what a verdict is
worth. `sv verify-auto` has it in `notes`, beside `diagnostics.merged_clock_domains`; every other
verb has it in `lift_notes`, an array of the same typed notes (`kind`, `level`, `summary`,
`detail`, `items`) that is absent when the lift has nothing to say (the field also carries the
lift's other decisions, [below](#what-the-lift-decided-besides-the-model-lift_notes-mununu1189)); `sv cdc-lint`, which merges
with or without the flag, lists the domains it lints in `domains`. A design clocked on a single
edge of a single net, falling edge included, is one domain and lifts as before, with no note.

```sh
mununu sv verify-liveness top.sv --request 'req == 1' --grant 'gnt == 1' --merge-clock-domains
```

The report then holds, beside the verb's own fields (the `detail` is cut here):

```json
"lift_notes": [
  { "kind": "clock-domains-merged", "level": "soundness-caveat",
    "summary": "lift: 2 clock domains merged onto one clock — the model ticks every clock on every step: a HOLDS does not transfer; a VIOLATED is a run where they tick together.",
    "items": ["clk_a (posedge, 1 cell)", "clk_b (posedge, 1 cell)"] },
  { "kind": "merged-clock-transfer", "level": "info",
    "summary": "lift: what a verdict on the merged clocks says of the design: `violated-if-clocks-coincide`.",
    "items": ["violated-if-clocks-coincide"] }
]
```

**For a program: `merged-clock-transfer`** (mununu#1262). The caveat says in prose which verdict
transfers; the note right after it says the same as one value, the single entry of its `items`,
on every verb that takes the flag (`notes` on `sv verify-auto`, `lift_notes` elsewhere). A gate
branches on it instead of matching the caveat's text. A HOLDS transfers under none of the three.

| `items[0]` | a VIOLATED on the merged model | merged shapes |
|---|---|---|
| `violated-if-clocks-coincide` | is a run of the design in which the merged clocks tick together | input clocks on different nets |
| `violated-if-derived-clocks-pass` | is a run of the design only if every derived clock of the list passes its clock onto the listed edge and can stay passing; the lift checks neither | a gated, divided or muxed clock among them, and nothing worse |
| `neither` | is not known to be a run of the design | a constant clock, a clock with no driver the model can follow, both edges of one clock, a gate on the other edge of its clock |

The note is at level `info`: it adds no caveat of its own, and the notes that defer to the
caveats of a report name `clock-domains-merged`, not this one.

Until 2026-11-22 only `sv verify-auto` and `sv cdc-lint` reported the merge: the other verbs took
the flag, lifted the lockstep model and returned a verdict with nothing about it (mununu#1181).

Five notes of `sv verify-auto` say what a definite verdict or a counterexample is worth for the
design — `coverage-summary`, `abstraction-posture`, `exact-skip-rescue`, `violated-from-free-start`
and `verdict-over-x`. Each is a statement about the lifted model, so whenever the report carries a
soundness caveat (this one, a clock-root note, `control-slice`, `blackbox-cut`,
`dropped-immediate-assume`, a portfolio alarm) each of them ends with *That is a statement about
the lifted model: what a verdict says of the design is in the `clock-domains-merged` caveat of
this report.*, naming every caveat present (mununu#1202, mununu#1332). Without a caveat the
sentence stands alone.

The domains are counted on the snapshot, so a snapshot that is not a netlist is not a design with
no clock. The lift fails, naming the file and what is wrong with it (truncated, not JSON, no
module), and says it is a mununu defect: the lift's own script wrote the file. Under
`MUNUNU_LIFT_CACHE_DIR` a stored entry with such a snapshot is a cache miss, and the design is
lifted again. Before mununu#1198 the scan read such a text as a design with no storage cell, and a
cache hit on it lifted a multi-clock design with no refusal and no note.

An operation that lifts SystemVerilog and does not take the flag (`sv discover`, `POST /translate`
with `sv-yosys`, `verify project`, `context import`) refuses such a design too. Its refusal says
that the operation has no opt-in, and names the verbs that have one.

What drives a clock net is classified by one walk (mununu#1148, mununu#1180), and every kind but
a top-level input (an `inout` counts) is an abstraction decision. A **`$`-cell** (a gating `$and`,
a divider flop) is a *derived* clock, refused as above. Every other kind is a **free source**: the
lifted design holds no one driver the model can read. There are six:

| what the clock is | how the refusal and the domain list name it |
|---|---|
| a **cut net** (`$anyseq`): the output or the `inout` port of a declared or empty black-box module (a PLL, a clock gate with no body, a pad), or a `--cutpoint` on the clock net | `rooted at a cut net (…)` |
| the declared `output` of a **black box the netlist still holds under its own type** (a `(* mununu_missing_module *)` stub, deleted after the hierarchy snapshot its port directions are read from) | ``rooted at black box `<cell>` `` |
| a net on a **port whose direction the lifted design does not give** — the `inout` of such a stub, or a cell of a module nothing declares — with no other driver | ``on a port of black box `<cell>`, which may drive it`` |
| a net with **no driver** (a stub that only reads the net is not one) | `undriven` |
| a clock pin **tied to a constant** — no edge, so the cells on it never update on a clock edge in the design | ``tied to constant <0, 1, x or z>: never ticks; clocks `<register>` `` |
| a net **more than one cell drives** (two stub outputs; logic and a stub output) | ``driven by more than one cell: `<cell>`, `<cell>` `` |

A known driver or a top-level input wins over a port of unknown direction on the same net: the
design gives a root, and the port is read as a reader. That is a decision, not a measurement of
the missing module: a stub whose `inout` does drive a top-level clock input lifts by default as
an input clock, and no report names the stub (give the port a direction in the stub to settle
it). Each free source is refused by default,
naming the clock, the root and the remedy: ticking it on every step is right for an independent
clock and neither an over- nor an under-approximation of a clock that is gated, divided or never
runs (for a constant: of cells that never update on a clock edge). `--merge-clock-domains` accepts
the lockstep model on every `sv` verb that takes it (the lint merges with or without the flag).
The domain list then prints the root as in the table, and the report carries one soundness caveat
per such clock beside `clock-domains-merged` — in `notes` on `sv verify-auto` and `sv cdc-lint`,
in `lift_notes` on the other verbs:

| note kind | roots | `items` |
|---|---|---|
| `clock-rooted-at-black-box` | a cut net, a black box's output, a port of unknown direction | the net; the cell type, the cell types joined by `, `, or `cut net`; the number of storage cells it clocks |
| `clock-undriven` | no driver | the net; an empty string; the number of cells |
| `clock-constant` | a constant | the constant as the netlist writes it (`1'b0`, `1'b1`); one register it clocks; the number of cells |
| `clock-multi-driven` | several drivers | the net; the driver cell types joined by `, `; the number of cells |

When the report has a clock note and a `control-slice` note (a `--cutpoint` on a clock net gives
both), the `control-slice` note does not claim that a HOLDS transfers: it names the clock notes
and says that no verdict under the cut points transfers on its own (mununu#1189; the rule is in
the next section).

Before 2026-11-21 the cut shape was refused as "derived from logic (driven by `$anyseq`)" and a
deleted stub's output lifted as a silent root clock. Before 2026-11-22 a flop on a constant clock
was in no domain (it lifted on the model's clock and was counted nowhere), a net on several cell
outputs or on a stub's `inout` took the last cell read as its root, and a stub that only read an
undriven clock was named as its driver (mununu#1180).

### Both edges of one clock: one step per clock period, `clock-both-edges` (mununu#1256)

> Source of truth: [`compose_clock_cycle`](../crates/mununu-core/src/adapter/btor2/both_edges.rs#L66) · [`both_edges_lift`](../crates/mununu-core/src/adapter/yosys/mod.rs#L1634) — surface: (CLI+API)

A design with storage cells on `posedge clk` and on `negedge clk` (written directly, or as
`posedge clk_n` with `clk_n = ~clk`) is one clock and no crossing. Every `sv` verb that lifts the
flattened design models it exactly, with **one model step per clock period**: the rising edge,
then the falling edge.

```systemverilog
module both_edges2(input clk, input d, output reg q, output reg r);
  initial q = 1'b0;
  initial r = 1'b0;
  always @(posedge clk) q <= d;
  always @(negedge clk) r <= q;
  a_follow: assert property (@(posedge clk) r == q);
endmodule
```

```text
$ mununu sv verify-auto both_edges2.sv --top both_edges2
  [assert] both_edges2_sva_0: HOLDS
  ℹ [clock-both-edges] the design clocks 1 storage cell(s) on the rising edge of `clk` and 1 on its falling edge; one model step is one period of the clock
```

Before 2026-12-23 the design was refused; under `--merge-clock-domains` it lifted in lockstep,
where this property is VIOLATED on a run the design does not have.

What a reader of the report needs to know:

- **Where the model is read.** A state is the design at the instant before a rising edge — where
  a property clocked on `@(posedge clk)` samples. `$past`, `|=>`, `##N`, every bound and every
  trace count clock periods, as on a single-edge design. In the model `clk` is the constant 0
  (its level at those instants); the clock starts low and rises first, which is how the replay
  bench drives it.
- **Inputs when the clock falls.** An input a falling-edge cell reads has a second, free copy,
  `name$fall`: its value when the clock falls, which nothing ties to its value when the clock
  rose. A declared reset (`--reset`) and a pin (`--pin`) hold the input at both: the copy is
  tied with it, during the reset phase and during the run (mununu#1466; until then the copy
  stayed free, so a falling-edge register with a synchronous reset started at any value and
  its reset could fire in the middle of the run). The note lists the copies (`items` after the clock and the two cell counts). A
  counterexample shows them among a step's inputs, and the replay bench (`--emit-testbench`)
  raises the clock, drives them, lowers the clock and then compares.
- **An asynchronous reset or load acts at both edges**, including the one where the register
  only holds: a falling-edge register is cleared by a reset seen at the rising edge alone. Before
  2027-01-01 such a reset was lost (mununu#1530). A pulse that starts and ends between two edges
  is not in the model, as on a single-edge design.
- **A property clocked on the falling edge is not checked.** `@(negedge clk)`, `@(edge clk)` and
  `@(clk)` sample between the two edges, which is not a state of this model. The row is listed
  with the assertions that were not checked, with the reason. The rule for every design is
  [The clocking event of a property](#the-clocking-event-of-a-property-mununu1378).
- **What is still refused**, as both edges of the clock and with the reason: another clock domain
  beside the two edges; a memory with a write port or a clocked read port, or a latch, in such a
  design; and the module-by-module lift (`sv emit-btor2-per-module`, `verify project` with
  `multi_module = true`).
- **Every verb says it.** `sv verify-auto` has the note in `notes`, the other verbs in
  `lift_notes`, `sv verify-auto --plan-only` as a `note [info] clock-both-edges:` line, and
  `sv discover` on standard error. `POST /translate` with `sv-yosys` and `context import` return
  the same one-step-per-period model; whether their answer carries the note was not checked (the
  BTOR2 has a comment line that says it).
- **The lift runs yosys twice** for such a design, and the lift cache neither stores nor serves
  its model (`--merge-clock-domains` lifts the same sources to another one).

### Several independent clocks: each clock ticks on its own (mununu#1487)

> Source of truth: [`per_clock_lift`](../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: (CLI+API) — `sv verify-auto`, `POST /api/v1/sv/verify-auto`

`sv verify-auto` checks a design whose storage is on two or more independent input clocks, one edge
of each, with no flag. At every step of the model any set of the clocks may tick, so a run of the
model is a run of the design at some frequency ratio, phase and drift, and the reverse:

- a **HOLDS** is for every relation the clocks can have;
- a **VIOLATED** is a run of two clocks with no declared relation. If your clocks are related (one
  divided from the other, a fixed phase), check that the ticks of the counterexample can happen.

```systemverilog
module pulse (input logic clk_a, input logic clk_b, input logic rst_n,
              input logic send, output logic seen);
  logic req, sent, s1, s2;
  always_ff @(posedge clk_a or negedge rst_n)
    if (!rst_n) begin req <= 1'b0; sent <= 1'b0; end
    else begin req <= send; sent <= sent | send; end
  always_ff @(posedge clk_b or negedge rst_n)
    if (!rst_n) begin s1 <= 1'b0; s2 <= 1'b0; seen <= 1'b0; end
    else begin s1 <= req; s2 <= s1; seen <= seen | s2; end
  a_only_if_sent: assert property (@(posedge clk_b) disable iff (!rst_n) seen |-> sent);
  a_pulse_arrives: assert property (@(posedge clk_a) disable iff (!rst_n) send |-> ##4 seen);
endmodule
```

```text
$ mununu sv verify-auto pulse.sv --reset rst_n=low
  [assert] pulse_sva_0: HOLDS
  [assert] pulse_sva_1: VIOLATED (cell count not computed)
        counterexample (reset -> violation):
          [0] req=0, s1=0, s2=0, seen=0, sent=0
              ticks: clk_a
              in: send=1
          [1] req=1, s1=0, s2=0, seen=0, sent=1
              ticks: clk_a, clk_b
              in: send=0
          …
  ℹ [clocks-tick-independently] the design has 2 independent clocks (`clk_a`, `clk_b`); at every model step any set of them may tick
```

`clk_b` ticks once while `clk_a` ticks five times, so the pulse has not arrived. Under
`--merge-clock-domains`, where both clocks tick on every step, both properties are HOLDS.

What a reader of the report needs to know:

- **A property samples on its own clock.** `$past`, `|=>`, `##N` and every bound count ticks of the
  clock the property is written on. A `disable iff` ends an attempt at any step, as in SVA, not only
  at a tick of that clock.
- **The counterexample names the clocks that tick** at each step: `ticks:` in the text, `ticks` in
  each entry of `trace.steps`. `diagnostics.independent_clocks` lists the clocks. The replay bench
  (`--emit-testbench`) raises exactly those clocks at each step.
- **No metastability.** A flop that samples a changing signal gets the old value or the new one, and
  all bits of a bus are sampled at one instant. A binary counter sent across without Gray coding can
  be HOLDS here and fail in silicon: run `sv cdc-lint` too.
- **`--reset`** starts the run from the state the reset leaves after every clock has ticked under it.
- **The checks on a HOLDS are the one-clock ones, asked at the samples of each property's clock:** an
  antecedent that never holds, a `disable iff` that is always true, a run held in reset, a register a
  `--pin` stops. What a tie stops is read with every clock ticking: a clock that may stand still is
  no reason to call a register stopped.
- **The reachability portfolio is asked first** (`reach-rescue` in `decided_by`), because its IC3
  members decide these models where the exact engine often does not. `--no-rescue` turns it off and
  leaves the rows to the selected engine.

What is not checked, or refused, each with its reason in the report:

| design or property | what happens |
|---|---|
| liveness, an unbounded `until`, `s_eventually` | not checked: a clock that never ticks again violates it |
| an `assume property` | not applied, and listed as such: a violation may be a run the assumption excludes |
| a property that reads a clock as data, or that names no clock | not checked |
| a memory with a write port or a clocked read port; a latch | the design is refused |
| a clock that a register reads as data | the design is refused |
| both edges of one clock beside another clock; a derived clock; a clock with no driver | refused as [above](#one-clock-per-model-multi-clock-designs-are-refused---merge-clock-domains-mununu758) |
| `--fault`, or `--pin` / `--reset` on a clock; `sv mutate` and every other verb | refused |

The theory, the routing measurements and the tests are in
[`design/one-tick-per-clock.md`](design/one-tick-per-clock.md).

### The clocking event of a property (mununu#1378)

> Source of truth: [`sampling_of`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

The model has one state per edge the design's storage is on, and a formula has no clock: the
clocking event of a property is removed when it is translated. So `sv verify-auto` checks a
property **only when its clocking event is an edge the model has a state at**, and refuses it
otherwise. A refused property is listed with the assertions that were not checked, with its event
and the design's edge; it gets no verdict, and it is never read at the model's step instead.

| the design's storage | checked | refused |
|---|---|---|
| on the rising edge of `clk` | `@(posedge clk)` | `@(negedge clk)` |
| on the falling edge of `clk` | `@(negedge clk)` | `@(posedge clk)` |
| on the falling edge, written `posedge clk_n` with `clk_n = ~clk` | `@(posedge clk_n)`, `@(negedge clk)` | `@(posedge clk)`, `@(negedge clk_n)` |
| on both edges of `clk` (one step per clock period) | `@(posedge clk)` | `@(negedge clk)` |
| none (a combinational design) | every event | a property on two events |

`@(edge clk)`, `@(clk)` and an event list are refused on every design that has storage. Before
mununu#1378 a falling-edge property on a rising-edge design was checked at the rising edge with
nothing said.

**Which signal the event is on (mununu#1387).** The event's signal is resolved to a net of the
lifted design, through every name a clock net carries there: the clock's own name, a copy of it
through inverters and buffers, and the name a module port or an instance gives the same net. A
checker's property clocked on its own port is reported on the net the port is connected to.

| the event's signal | result |
|---|---|
| a name of a net the storage is clocked on, at that edge | checked |
| the same net at the other edge (also through an inverted copy or a port) | refused, with the design's edge |
| a signal that is no clock of the design's storage (`@(posedge strobe)`), or an expression | refused: "is not a clock of the design's storage" |
| a name that a clock net and another net of the design both carry (`u_a.clk` a clock, `u_b.clk` data) | refused: the name does not say which net |
| a name two clock nets carry, on different edges | refused |

The event is known by the last name of its signal, which is why a name shared with a net that is
no clock is refused. Before mununu#1387 a signal the design does not clock storage on was taken
for the design's clock: a property on `@(posedge strobe)` was checked at every rising edge of
`clk`, with nothing said.

### When a statement is evaluated: `iff`, procedural code, default clocking (mununu#1512)

> Source of truth: [`with_clock_and_condition`](../crates/mununu-core/src/adapter/slang/clocking.rs) — surface: (CLI+API) — every `sv` verb that reads the assertions or assumptions of the source

The clocking event and the condition a statement runs under are part of what it says. mununu
writes them into the property, or refuses the statement with the reason. It never drops them.

| how the statement is written | read as |
|---|---|
| no clocking event of its own | on the event of its procedural block, else the default clocking of its scope |
| `@(cb)`, or a property declared in the clocking block `cb` | on the event of `cb` |
| `@(posedge clk iff en)`, a property of one cycle (`a`, `a \|-> b`) | started only with `en` |
| `@(posedge clk iff en)`, over several cycles or with `$past`, `$rose`, `$stable` | refused: its cycles are the ticks with `en` |
| under `if`, `else` or a `case` item of `always @(posedge clk)` | started only on that branch; the cycles after the first need no condition |
| in the clocked branch of `always_ff @(posedge clk or negedge rst_n)` | the same, on `clk` |
| under `casez`, `casex`, `case … inside`, a loop, or a condition the block writes with `=` | refused |
| in `initial`, `final` or `always_comb`, or after another timing control | refused |
| in a checker instantiated in procedural code | refused |
| two events in one property (`a \|=> @(posedge clk2) b`) | refused |

A refused `assert` or `cover` is listed with the assertions that were not checked. A refused
`assume`, and one clocked on an edge the model has no state at, is **not applied**: it is reported
as every assumption that is not applied (`dropped-assume` on `sv verify-auto`,
`assumptions-not-applied` on the other verbs), and under `--strict` a violation that depends on it
is `unknown`. A `cover` under a condition is reached only in a cycle with the condition true.

A `restrict property` is applied as an `assume`, as formal tools read it. With `--assumes check` it
is neither checked nor applied, and is listed so.

To have a refused form checked, write the condition in the property, as a module item:
`assert property (@(posedge clk) en |-> …);`. Under `iff` that counts every clock cycle, not only
the ones with `en`; for a property of several cycles the two differ.

`sv extract-sva` lists the clocking events of each translated statement (`clocking_events`).

### What the lift decided besides the model: `lift_notes` (mununu#1189)

> Source of truth: `lift_decision_notes` and `LiftReader` in [`adapter/lift_decisions.rs`](../crates/mununu-core/src/adapter/lift_decisions.rs) — surface: (CLI+API) — `sv verify-liveness`, `sv verify-liveness-all`, `sv verify-recoverability`, `sv check-fsm`, `sv lint`, `sv mutate`, `sv verify-auto --plan-only`, `sv cdc-lint` and their `POST /api/v1/sv/…` routes, `POST /api/v1/sv/plan`, `POST /api/v1/sv/cegar`

A lift returns a model, and with it a handful of decisions that make the model something other
than "the design as written". A result is read on the model, so each decision belongs in the
report of the verb that produced the result. `sv verify-auto` has them in `notes`. Every other
verb that lifts has them in `lift_notes`, after the clock notes of the section above:

| note kind | level | when | `items` |
|---|---|---|---|
| `lift-retry` | `info` | the lift ran its yosys script a second time: the BTOR backend's "topological loop", under [The server host needs the SV toolchain](#1-the-server-host-needs-the-sv-toolchain), or a yosys-slang plugin older than its release 2026-10-29 that drops a register only its asynchronous reset writes (mununu#1553); the model is of the design as written in both cases | none; the reason is in the summary |
| `lift-override` | `scope-caveat` | the request replaced sources for the lift (`--lift-override`, API `lift.lift_overrides`) | the names of the replaced sources |
| `parameter-override` | `scope-caveat` | the request set module parameters (`--param`, API `lift.params`) | one `NAME=VALUE` each |
| `control-slice` | `soundness-caveat` (a `scope-caveat` before 0.5.12, mununu#1219) | the request cut nets (`--cutpoint`, API `lift.cutpoints`) | the nets cut |
| `flop-stub` | `info` | a flop primitive the sources do not define was lifted with a behavioural model (`sv verify-auto`'s lift, which the plan and `sv mutate` share) | the primitives |
| `blackbox-cut` | `soundness-caveat` | the sources hold no body for a module the design instantiates | the modules |

The field is absent when the lift made none of these decisions and has no clock note.

A cut module and a cut point both leave nets **free**: such a net takes any value on every step
of the model, and the logic that drove it is left out. When the lift has no clock note, the model
then has every run of the design and more, an over-approximation. What that allows depends on
what the verb computes, so the `detail` of the two cut notes is written per verb:

| verb | what transfers to the design when the model has free nets and the lift has no clock note |
|---|---|
| `sv verify-liveness`, `sv verify-liveness-all` | a HOLDS (a response property speaks of every run). A VIOLATED may follow a run only a free value allows: read its trace against the nets listed. |
| `sv verify-recoverability` | neither verdict on its own. `AG EF target` needs every reachable state *and* some run back from each: a HOLDS may get back through a value the left-out logic never produces, a VIOLATED may start from a state only such a value reaches. |
| `sv check-fsm` | a register reported as staying within its encodings. A reachable illegal encoding may be reached only through a free value; a register whose own logic was left out may be scanned against fewer encodings, or not at all. |
| `sv check-fsm --liveness` | the report holds the scan (`registers`) and the inventory (`liveness`), read off one lift, and its notes state the rule of each by field name. In `registers`, the row above. In `liveness`, an encoding listed as never reached; every other entry (an encoding the register cannot leave, the return to its reset value, the absence of either) may rest on a free value. |
| `sv lint` | a finding on a signal that reads a free net describes the model with that net free; a register that is not in the model is not checked. |
| `POST /api/v1/sv/cegar` | a HOLDS of a formula whose modalities are all universal (`[…]`, negation only on the atoms), a VIOLATED of one whose modalities are all existential (`<…>`). With both kinds nested, neither verdict on its own. |
| `sv mutate --list` | the targets listed are those of the lifted model: a register that is not in it is not among them. |
| `sv mutate` | the verdicts compared are `sv verify-auto`'s on this model, and its note of the same kind says what a free net means for them. A property counts as flipped when its two verdicts differ; one the mutant run no longer has reads there as `skipped`. |
| the plan (`sv verify-auto --plan-only`, `POST /api/v1/sv/plan`) | nothing is decided yet: `sv verify-auto` on the same request reports the note with what a free net means for each verdict. |

**With a clock note, nothing in that table transfers.** When the same lift has a clock note of
the section above (`clock-domains-merged`, or a clock with no driver the model can follow), the
model ticks every clock on every step and so lacks the runs of the design in which they do not
tick together. With free nets on top it has runs the design lacks and lacks runs the design has:
it is neither an over- nor an under-approximation. The two cut notes then do not make the
over-approximation claim. Each names the clock notes it rests on, and says that neither verdict
of `sv verify-liveness`, no answer of `sv check-fsm` (either mode) and no verdict of
`POST /api/v1/sv/cegar` transfers to the design on its own. The other rows of the table make no
transfer claim and read the same. `sv verify-auto`'s own `control-slice` note follows the same
rule: under a clock note it claims no transfer and names the clock notes. Lifting without the
cut points, or with the modules' sources, takes the cut note out, and the clock notes say what
the clocks alone allow.

The `parameter-override`, `lift-retry` and `flop-stub` notes are the same text on every verb,
`sv verify-auto` included.

`sv cdc-lint` has plain lines in `notes` instead of typed notes, and gets one line per decision:
a net the lift cut is unclocked in the netlist the lint walks, so a crossing through a cut point
or through a module with no body is not seen.

The `control-slice` note lists the nets the lift cut, which are the ones the request named: a
cut point that names no net of the design is refused, on every verb, before any result
(mununu#1217). That is a name outside the net grammar, a name no net has, and a bit-select of a
net (a cut takes a whole net). The refusal lists the nets whose last path segment is the name:
a net inside an instance or a generate block is named with its path under the top module
(`g[0].u.mid`, not `mid`). A bracket in a name is the name's own; before, `g[0].t` also cut a
net named `g0.t`.

The `lift-override` note lists the sources the lift read another text for (mununu#1214). The
model is of the design with those texts in place, and the report cannot tell a replaced
assertion-macro file from replaced RTL, so the note makes no claim that the design is the same.
`sv verify-auto` also carries the names in `diagnostics.replaced_sources`.

The operations that load the design as a model say the same decisions in lines, one per
decision, each starting with the note's kind (`blackbox-cut: …`, `x-read-as-free: …`,
`lift-retry: …`) and ending with the modules or signals in brackets (mununu#1215):

| operation | where the lines are |
|---|---|
| a `.sv` path given to `mununu context …` or `mununu synthesize` | printed as `adapter warning: …` on standard error |
| `POST /api/v1/context/import` | in the response's `warnings` |
| `POST /api/v1/translate` with the `sv-yosys` adapter | the response's `warnings` |
| `mununu verify` on a project with a SystemVerilog source (with or without `predicates`) | the source's warnings in the report |
| `mununu sv discover` | printed as `sv discover: …` on standard error; the cells listed are the registers, so the outputs of a cut module and the `x` constants are not among them |
| `mununu sv emit-btor2-per-module` | no report: a design that instantiates a module with no body is refused, and the refusal names the modules. Add their sources |
| a project source with `multi_module = true` | the same refusal before anything is composed; a composition that runs puts its notes under the source's `warnings` (what the model holds of the top module, which instance inputs read the design directly, a component's own warnings) |

Before mununu#1189 only `sv verify-auto` reported any of these decisions; the other verbs returned
a result on the cut or re-sized model with nothing about it.

### Clock-domain crossings: `sv cdc-lint` and the functional recipe (2026-10-24)

> Source of truth: [`cdc_lint`](../crates/mununu-core/src/adapter/cdc_lint.rs#L202) — surface: (CLI+API) — `mununu sv cdc-lint`, `POST /api/v1/sv/cdc-lint`; the functional recipe is [`scripts/cdc_formal_sby.sh`](../scripts/cdc_formal_sby.sh)

A design that the lift refuses for its clock domains still has two questions to answer: whether
every crossing is built as a synchroniser (structural), and whether the behaviour across the
clocks is right (functional). `sv cdc-lint` answers the first one inside mununu. It lifts with the
domains merged, reads the flattened netlist in which every storage cell keeps its own clock, and
classifies each storage cell that samples one of another clock net. A memory is storage too
(mununu#1230): a clocked write port samples its enable, its address and its data on the write
clock, and the word it stores is a source on that clock.

| `kind` | `outcome` | meaning |
|---|---|---|
| `synchronized` | `holds` | a chain of two or more destination flops, the first read only by the second (`stages` gives the depth) |
| `combinational-before-sync` | `violated` | logic between the source flop and the first destination flop (`path` lists the cells with `file:line`) |
| `unsynchronized` | `violated` | the capturing flop's output, which can be metastable, is read by logic |
| `multi-bit-bus` | decided | several bits of one source register through parallel synchronisers; a reach query decides whether the source changes at most one bit per source cycle (gray step): `holds` if so, `violated` with the reason otherwise |
| `qualified-data` | `unknown` | data captured directly, under an enable or mux select synchronised from the source domain; safe if the data holds while the qualifier is asserted |
| `reconvergence` | `unknown` | one destination flop combines two separately synchronised signals from the same source domain |
| `dual-clock-memory` | `unknown` | a register that reads, on its own clock, a word a memory stores on another (the read side of an asynchronous FIFO), or a memory written on more than one clock; safe only if no word is read while it is written, which is a functional property. The pointers, and every value a write port captures, appear as ordinary rows |

The gray-step query runs on the merged model, which is exact for the source register when its
whole sequential cone lies in its own domain; when the cone reaches another domain, also through
a memory written on another clock, the row stays `unknown` and names what it reads. The reset
declared with `--reset SIGNAL=low|high` (API `resets`) is held inactive after the post-reset
state, as in `check-fsm`; with none declared nothing is held or inferred (mununu#1342), and a bus
register the design does not initialise starts at any value, which a line of `notes` says. The report's `notes` state what the
lint does not see: primary inputs carry no clock, so a crossing that starts at an input port is
not checked, and asynchronous set / reset pins, latches (a memory port written without a clock
among them) and black-boxed modules are not analysed. The worst row drives `--fail-on` (exit 2 on
a `violated` row by default); the JSON is `SvCdcLintResponse`, the same type the API returns.

Until 2026-11-23 the lint did not read memories (mununu#1230). A value that a write port captured
from another domain, a word read on another clock than the one that stored it, and a read address
from another domain got no row, and a design whose second clock only wrote a memory was reported
as one clock net with `holds`. A `holds` from an earlier build on a design with a memory between
two clocks says nothing about that memory: run the lint again.

```bash
mununu sv cdc-lint rps_top.sv --top rps_top | jq '.crossings[] | {kind, outcome, source, destination}'
```

A synchroniser passes levels, and whether a pulse survives the crossing depends on the clock
ratio, which no structural check sees. That question is functional, and SymbiYosys answers it with
`multiclock on`: yosys `clk2fflogic` turns each clock into a free input sampled on a global step,
so the engines explore every interleaving of clock edges, every ratio included unless an `assume`
constrains it. `scripts/cdc_formal_sby.sh` writes the `.sby` file and runs it, directly when
`sby` is on the PATH and otherwise in the `mununu-sva` image:

```bash
scripts/cdc_formal_sby.sh --top pulse --mode bmc --depth 12 pulse.sv
# … Assert failed in pulse: pulse.sv:12 …
# cdc_formal_sby: FAIL — trace under cdc_sby/cdc/engine_0/
```

The design's assertions are read with `read -formal` (`ifdef FORMAL`, `always @($global_clock)`,
immediate `assert` / `assume`); `--slang` reads SystemVerilog concurrent assertions through the
yosys-slang plugin. The check runs outside mununu's engines, on abc `pdr` for `prove` and
`smtbmc` for `bmc` by default, and its verdicts carry SymbiYosys's guarantees, not mununu's.
`clk2fflogic` does not model metastability (a flop sampling a changing input takes the old value),
which is why incoherent multi-bit samples are the lint's gray-step question rather than this one.
For a design on several independent input clocks without a memory, `sv verify-auto` explores the same
interleavings on mununu's own engines
([above](#several-independent-clocks-each-clock-ticks-on-its-own-mununu1487)); it takes no constraint on
their ratio.

### Shrinking a parameterised design: `--param`

> Source of truth: [`build_chparam_passes`](../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: (CLI+API+UI)

A design whose timing intervals are **parameters** sizes its counters by those
parameters — a 20 000-cycle power-up wait makes a 15-bit counter, and the exact
engine then abstains (`skip-diameter-bound`) even though the properties are about
the *order* of operations, not durations. `--param NAME=VALUE` (API `params: [...]`)
overrides a module parameter **before elaboration**, so the counters get smaller
without a wrapper module (a wrapper would rename the SVA atoms and break binding):

```bash
mununu sv verify-auto sdram_ctrl.sv --top sdram_ctrl --param INIT_WAIT=4
```

`NAME=VALUE` targets the top module; `MODULE.NAME=VALUE` a submodule. The
mechanism is `read_slang`'s `-G NAME=VALUE` (slang elaborates at read time, so
the value is in the netlist before `hierarchy`). A parameter that is **not** a real
parameter of the design is a hard **error** (it lists the declared parameters),
never a silent drop; the applied overrides are echoed as a `parameter-override`
scope note — every result is scoped to those values. Every `sv` verb that lifts
carries the note: `sv verify-auto` in `notes`, the others in `lift_notes`
([What the lift decided besides the model](#what-the-lift-decided-besides-the-model-lift_notes-mununu1189)).

**The SVA side sees the same values** (mununu#717). The assertions are extracted by a separate
slang run, which until mununu#717 elaborated the design at its parameter **defaults** while the lift
applied the override. A bound checker whose ports are sized for the narrowed width then read a
default-width signal the lifted model does not have (the property was skipped), and a parameter
folded into an atom took its default value (a verdict about a different design). The extraction now
receives each override as `-G NAME=VALUE`, the same top-scoped form the `read_slang` lift uses. A
`MODULE.NAME` override on a module slang does not elaborate as a top cannot reach the extraction;
the run is then **refused** ("the override did not reach the SVA extraction"), naming the value
slang elaborated, rather than judging the properties against the default.

> Source of truth: [`ast_json_args`](../crates/mununu-core/src/adapter/slang/mod.rs) + the reached-the-SVA check in [`prepare_model`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L5928) — surface: (CLI+API)

`--param` is also the remedy for a **bit-blast size wall**: several wide counters
(e.g. six 32-bit counters, each doubled by its `$past` shadow) can push a
property's state cone past the BDD node budget, so the symbolic engine **abstains**
on that one property with a `skip-bitblast-oom` note (naming the cone's bit width)
rather than crashing the run — the other properties still report. Shrink a width
parameter (`--param BW_WIDTH=4`) so the counters fit, or fall back to
`--engine explicit`. This is a size threshold, not a malformed input.

**Each of these notes explains the abstention the row has** (mununu#1162). The reason on a
skipped row is the engine's own; the note beside it is chosen from that reason, not from what
the cone looks like:

| the row's reason | the note |
|---|---|
| the exact engine stopped on its iteration budget, and the cone holds a counter of 12 bits or more | `skip-diameter-bound` |
| the exact engine stopped on its arena-safety bound | `skip-arena-bound`, which names `MUNUNU_BDD_ARENA_NODES`, `--param` and `--engine explicit` |
| the BDD arena was exhausted | `skip-bitblast-oom` |
| the cone is over the bit cap | `skip-over-cap-reason` |
| any other reason | none of these; the reason on the row stands alone |

A skipped row the exact engine then decides carries an `exact-skip-rescue` note whose summary
quotes the reason the row was skipped for (mununu#1333).

The exact engine has **four** independent budgets, and an abstention **names which
one it hit and the knob to raise** — `BIT CAP` (`MUNUNU_BDD_MAX_BITS`), `NODE`
budget (`MUNUNU_BDD_ARENA_NODES`, which scales the OxiDD arena), `ITERATION`
budget (`MUNUNU_BDD_ITER_BUDGET`, the μ/ν fixpoint step cap), and `WALL-CLOCK`
(`MUNUNU_BDD_TIME_BUDGET_MS`, **off by default since mununu#553** — a wall clock makes
the verdict host-dependent, so it is opt-in). Bit count cannot see the reachable
*diameter*, so a cone that fits the bit cap can still abstain on the iteration or
wall-clock budget — the message distinguishes the four so the remedy is not blind
trial-and-error.

> Source of truth: [`bitblast_oom_skip_note`](../crates/mununu-core/src/adapter/slang/verify_auto_text.rs#L1543) — surface: (CLI+API+UI)

### Running a full IP (OpenTitan `edn`) — block-to-IP scale, measured

> Source of truth: [`VerifyAutoOptions::lift_overrides`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L3235) + [`scripts/vendor_opentitan_ip.py`](../scripts/vendor_opentitan_ip.py) — surface: (CLI+API) — `sv verify-auto … --lift-override` / `POST /api/v1/sv/verify-auto` with `additional_sources`; the vendoring script is a developer tool

Everything above was measured on **extracted blocks** — one module and the primitives it needs. A full
IP is the top with its TL-UL register block and every sub-block: `edn` (lowRISC/opentitan 558921c) is
58 files, 200 registers once flattened, 52 assertions of its own. It lifts and runs with no new verb
([`examples/verify/ip_opentitan_edn`](../examples/verify/ip_opentitan_edn/README.md), pinned by
`e2e_opentitan_ip_edn_full`; measured 2026-10-18, branch of mununu#722):

```bash
# vendor the closure without fusesoc (needs slang; run in mununu-sva)
python3 scripts/vendor_opentitan_ip.py --ip edn --commit 558921ccc8aeefab652b45c1402c10bceb63accc \
    --checkout /tmp/ot --out examples/verify/ip_opentitan_edn/source \
    --rewrite "edn_core.sv|'{default: 1'b0}|'{default: '0}" \
    --strip-inc-assert prim_alert_sender.sv --strip-inc-assert prim_sparse_fsm_flop.sv
cd examples/verify/ip_opentitan_edn/source && sh run.sh --json --source mununu_properties.sv
```

`run.sh` is `sv verify-auto edn.sv --top edn --source … --lift-override
prim_assert.sv=prim_assert_shim.sv --lift-override prim_assert_standard_macros.svh=/dev/null
--lift-override prim_assert_sec_cm.svh=/dev/null --lift-override prim_alert_sender.sv=prim_alert_sender_lift.sv
--lift-override prim_sparse_fsm_flop.sv=prim_sparse_fsm_flop_lift.sv --reset rst_ni=low`: the SVA is
extracted from the **real** `prim_assert` macros, the lift sees the **generated synthesis shim** (every
assertion macro of the real set empty, `INC_ASSERT` defined so the assertion-support logic —
`prim_count`'s `fpv_err_present`, the `ASSERT_FPV_LINEAR_FSM` `<name>_cond` flop — is in the model;
2026-10-22), the bus and the endpoint requests stay free inputs. Two upstream files cannot be lifted
with their `ifdef INC_ASSERT` region in (`prim_alert_sender.sv`: `sequence` blocks;
`prim_sparse_fsm_flop.sv`: the enum-method loop of `is_undefined_state` — yosys-slang "unsupported
system task 'next'"), so the script writes a `_lift.sv` variant of
each with that region removed, for the lift only. The sparse-FSM flop's `unused_err_o` is therefore the
synthesis constant `1'b0` in the lift: the nine FSM error → alert rows hold with an antecedent the model
cannot raise (under `--fault-model sec-cm` the flag is re-minted from the state's compared constants — see the posture section below).

| rows (edn) | holds | violated | ⊥ | unsupported | decided by |
|---|---|---|---|---|---|
| `ASSERT_KNOWN` ×13 | 13 | | | | `constant` — `$isunknown` folds to false on a 2-state model, no cone |
| error → alert checks ×15 (`$rose(u_x.….err_o) \|-> ##[0:30] alert_tx_o[1].alert_p`) | **15** | | | | `explicit` cube — the main FSM, all 8 endpoint FSMs, the register-write one-hot; the five 32-bit `prim_count` / FIFO-pointer checks through the bounded-chain monitor (2026-10-18) and the reach portfolio's rIC3 member (bit-level IC3, 2–5 s a row, 2026-10-19) — their proof is the invariant "the two counter copies agree", which k-induction cannot find and z3 SPACER does not find in 60 s or 300 s; SymbiYosys `abc pdr` agrees (8 s) |
| `EdnFatalAlertNoRsp_A` ×8 | | **8** (each 6 cycles from reset, trace attached) | | | the reach rescue's native BMC after the cube's ⊥, 20–30 s a row — a software-triggerable fatal error through the free bus in the cycle an endpoint acks: a spec gap in the assertion, not a design bug (before mununu#726 the rescue's fixed 5-s query timeout let one to three rows decide per run) |
| `EdnDataStableDisable_A` ×8 | **8** | | | | the reach rescue's bounded-chain monitor (2026-10-18), native k-induction, 1–2 s a row — the 32-bit bus cone is over the exact cap, so the cube left it ⊥ |
| `EdnDataStable_A` ×8 | **8** | | | | translates since 2026-10-18 (`throughout b[->1]` as a weak-until); the same monitor with the weak-until block judged by a pending latch, native k-induction, 3–5 s a row; SymbiYosys `abc pdr` proves both families for all eight endpoints in 18 s |
| `@mununu_guarantee` system properties ×15 | **12** | **3** | | | `explicit` / `symbolic` cube: Error terminal / recorded / sticky (FSM → core → register block), endpoint 0 the same, the SWPortMode entry condition; the reach rescue: the fatal-alert-has-a-source invariant (k-induction, 0.5 s) and the four `EF` twins decided on their dual (2026-10-18); `constant` for the no-deadlock row; VIOLATED = the three `AG EF Idle` rows, refuted by a trap certificate (2026-10-21): each FSM's `Error` state is reachable and terminal, so it never returns to `Idle` — they were ⊥ before (FSM cone over the cap, no MUST path into the trap) |

`pattgen` (87 registers) decides 14 of 14 — its four functional assertions on the **exact** engine;
`csrng` (216 registers, `aes_cipher_core` black-boxed; vendored and pinned since 2026-10-23 as
[`examples/verify/ip_opentitan_csrng`](../examples/verify/ip_opentitan_csrng/README.md),
`e2e_opentitan_ip_csrng_full`) 34 of 34 translated rows (3 more are unsupported behind the black box): the `ASSERT_KNOWN` rows and its six FSM / one-hot error → alert checks (`explicit`
cube — until 2026-10-18 the native SMT encoder refused the whole design over a constant wider than 64 bits,
and every one of them was ⊥), and its four `prim_count` fault-flag chains through the reach portfolio's rIC3
member (42–61 s a row under portfolio load — at the edge of the 60-s rescue slice, where
`MUNUNU_RESCUE_SLICE_MS` is the knob). What this does and does not say: **one IP at one commit is measured,
block-to-IP scale** —
not "IP scale" in general, not a second IP, not a SoC, no datapath property through a cipher. What
decides at IP scale is the predicate cube and the reach rescue; the exact engine's cones all exceed the
cap once the register block's bus datapath is in the design. Three things to know before an IP-sized
run: set `MUNUNU_PROPERTY_BUDGET_MS` (a row that hits it carries `bottom_reason: budget-expired` and the rows
after it are still attempted; `MUNUNU_RESCUE_SLICE_MS`, 60 s, bounds each rescue step) and
`MUNUNU_VERIFY_AUTO_PARTIAL_JSON`; carry the `@mununu_guarantee`
annotations in a source of their own (an empty `package` or an empty `module` — a bodiless module nothing
instantiates is no longer reported as a black box, mununu#724);
and read the trace's cells knowing a value wider than 64 bits is carried as `hex` with `value: null` (mununu#723 — it used to be absent).

### The cone of influence is bit-level (mununu#602)

> Source of truth: [`dep_graph::bit_cone`](../crates/mununu-core/src/adapter/btor2/dep_graph.rs) + [`bit_blast::narrow_leaves`](../crates/mununu-core/src/adapter/btor2/bit_blast.rs) — surface: (CLI+API+UI)

What the exact engine counts against the bit cap is the property's **cone of influence**, and
since mununu#602 that cone is computed **per bit**: a register read through a constant part-select
brings the slice into the cone, not its width. The consumer's shape — a 32-bit field of a 23-word
(736-bit) packed vector crossed twice through a `bundle_cdc` — was a 2,208-bit cone at signal
granularity (every property about one field of the record over the cap) and is a 96-bit cone at
bit granularity, which decides. Every partially-read leaf is narrowed to its kept bits before the
bit-blast (NID- and name-preserving, so atoms, `init` lines and a `controllable` declaration are
untouched); the dropped bits read as `0` through a reconstruction, which is what the engine already
did to a whole out-of-cone register. Sound because the per-bit cone is closed under `next` bit by
bit and over-approximates every operator — a pure re-map (`slice`, `concat`, extension, bitwise)
maps exactly, a carry chain makes bit `i` depend on bits `≤ i`, a comparison / reduction /
multiplication / symbolic shift on every bit. The over-cap diagnostic counts the same bits.

**A read through an address mux — antecedent constant propagation (mununu#629).** A read
through a mux (`rdata = addr == k ? word_k : …`) reaches every word structurally — bit `i` of the
output depends on bit `i` of every arm — so no cone computed from the netlist sees that `addr == 4`
selects one (measured: 2,213 bits on the same vector). What the netlist cannot say the formula
does: for a **same-cycle** implication the antecedent fixes the signal wherever the consequent is
evaluated, `AG(sig == K -> C(sig)) ≡ AG(sig == K -> C[sig := K])`. So before the cone is
computed, every implication `sig == K |-> C` of positive polarity has, for each register of a
consequent atom whose cone reaches `sig`, a copy of that cone minted with `sig` replaced by the
constant and constant-folded — the `eq`/`ite` chain of the mux collapses to the selected arm — and
the atom renamed to read it (`rdata__addr_eq_4 == status_word`). When `sig` is a primary **input**
the antecedent is dropped with it (the universal reading over inputs *is* the substitution),
provided no `constraint` / `fair` / `justice` reads the input and no atom of the formula still
does; a **state** antecedent stays as a state atom. Equivalence-preserving per implication, so no
verdict moves; a rewrite the pass cannot make sound (a `Select` atom, a constrained input) is
declined and the formula left as lifted. Measured on the consumer's shape: the correct design
decides HOLDS, the "merge omitted" contrast twin (the field served as it crossed) decides VIOLATED
— a 2-valued refutation of a defect the abstracting engines left ⊥ — where as lifted the exact
engine refused the input atom. The "flags swapped" twin is rewritten the same way but its
refutation is an equality between **misaligned** bits of one register, which is exponential under
the fixed interleaved variable order (the arena exhausts): the ordering wall of
[`docs/design/bdd-variable-ordering.md`](design/bdd-variable-ordering.md), not a cone question.
`--no-antecedent-propagate` / API `antecedent_propagate: false` / `MUNUNU_NO_ANTECEDENT_PROPAGATE=1`
disable the pass for a differential run; the wall-class matrix is identical with it on and off.

> Source of truth: [`antecedent_propagation::propagate`](../crates/mununu-core/src/adapter/btor2/antecedent_propagation.rs) — surface: (CLI+API)

A cone that reaches an array stays signal-level (the memory havoc applies). `MUNUNU_COI=signal`
restores the signal-level cone for a differential run; the verdict is identical wherever both
decide (the wall-class matrix is identical at both granularities, and the `crossed_vector_field`
class decides only at bit level).

### The fault-injection posture — `--fault`, `--fault-model sec-cm`, `btor2 inject-fault` (2026-10-23)

> Source of truth: [`inject_faults`](../crates/mununu-core/src/adapter/btor2/fault.rs) + [`apply_fault_posture`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L6745) — surface: (CLI+API) — `sv verify-auto` / `sv mutate` / `btor2 verify` and their `POST /api/v1/…` peers; `btor2 inject-fault` is CLI-only (a file transform)

OpenTitan's security-countermeasure checks ask what happens AFTER a corruption:
`$rose(u_x.u_state_regs.unused_err_o) |-> ##[0:30] alert_tx_o[1].alert_p`. On the lifted design
nothing ever corrupts a register, the fault flag never rises, and the row holds with an antecedent the
model cannot raise — a vacuous HOLDS (the `edn` IP's fifteen such rows, the OpenTitan Phase 1 finding
of 2026-10-22). The posture puts the adversary the check was written for into the model:

```bash
# the countermeasures' own sites: for every error → alert chain, the cells its flag compares
mununu sv verify-auto edn.sv --top edn … --fault-model sec-cm --reset rst_ni=low --pin alert_rx_i=85
# the "before" instrument: select the sites, inject nothing, run the antecedent-vacuity check
mununu sv verify-auto edn.sv --reset rst_ni=low --top edn … --fault-model sec-cm:0
# named sites, one global budget of two injections after a 10-cycle warm-up
mununu sv verify-auto top.sv --reset rst_ni=low --top top --fault state_q --fault cnt_q:2 --fault-warmup 10
# the rewrite as a file, for another engine
mununu btor2 inject-fault design.btor2 --fault state_q:1 -o faulted.btor2
mununu btor2 verify design.btor2 --fault state_q:1          # `violated` = an attack reaches `bad`
```

**The rewrite** (`crates/mununu-core/src/adapter/btor2/fault.rs`). For each site `r_i` two named inputs,
`mununu_fault_en_i` and `mununu_fault_val_i`, and `next(r_i) := ite(fire_i, val_i, next_i)`. A saturating
warm-up clock (`mununu_fault_warm`, true from `--fault-warmup` cycles on) and a global budget counter
(`mununu_fault_cnt`) gate the firing **structurally**: `fire_i = en_i ∧ warm ∧ (cnt + popcount(en) ≤ k)`,
`cnt' = cnt + popcount(fire)` — the comparison one bit wider than the counter so it cannot wrap for any
counter value an inductive engine considers. No BTOR2 `constraint` is used: the cube engines never read
one, and in a game who breaks a constraint loses, so an injection outside the budget would lose the
game instead of doing nothing; the gating keeps the transition relation total and every engine sees the same model. The budget is global
(two sites fired in one cycle cost two); `REG:unbounded` lifts it; `:0` injects nothing.

**Site selection.** `--fault REG[:k]` names them (`gen[1].q` is read as `gen$1.q`; a cut register, one
with no `next`, is an error — corrupting a free cell is already every value). `--fault-model sec-cm[:k]`
finds them: every row that is a bounded chain whose predicates hold a fault flag ending in `err_o` /
`unused_err_o` together with its `__past` shadow is a countermeasure chain; the flag's combinational
cone is walked to the state cells it compares (one step back through `next` when the flag is itself a
register); the cells inside the flag's own instance are preferred (`selected_by: instance-prefix`),
else every cell (`cone-fallback`); a flag over inputs only yields no site. A sparse-FSM flag the lift left constant (`prim_sparse_fsm_flop.unused_err_o`, see the `edn` README) is **re-minted** from the model — `state ∉ {every constant the design compares the state against}`, read through the async-reset mux — and its state cell becomes the site (`fsm-mint`); a member the design never compares against is over-flagged (it takes the FSM's `default:` arm on OpenTitan's FSMs). The sites, their width, budget
and rows ship in `diagnostics.fault_sites`, the posture's label in `diagnostics.fault_model` and the
dump header (`MUNUNU_SHADOW_BTOR2_DUMP`: `; FAULT MODEL: …`).

**Reading a verdict under the posture — SOUNDNESS.** The injected design over-approximates the
un-faulted one (`en ≡ 0` is one input sequence). A safety / response **HOLDS transfers** to the RTL and
reads "the countermeasure responds for every corruption at these sites within the budget". A
**VIOLATED is a real escape** under the declared sites, budget and warm-up — the fault inputs are named,
so the undriven-net withholding of mununu#751 does not apply; read `mununu_fault_en_i` /
`mununu_fault_val_i` in the trace to see where and what was injected. An **alternating** (νμ) row that
asks for some step (a `<>`, or a `ctrl` guard) and whose cone holds a site is **skipped** with a reason,
whatever `--engine` is: the fault player can restore any state, so `AG EF Idle`
would hold trivially (decide it without `--fault`). Until mununu#1526 only `--engine exact-symbolic`
skipped it, and the other choices could answer `holds`. An alternating row that asks for every step, such
as the response `AG (a -> AF b)`, is decided: a fault can only make it fail. A row with no
alternation that asks for some step (`EF t`, a `cover`) is decided too, and its `holds` stands, also the
strict one (mununu#1539). When a corrupted register is in its cone, the row gets a
`holds-with-injected-faults` note, in `notes` and in `verdict.notes`: reaching the state may need a
fault. Run the property without `--fault` to know whether the design gets there by itself. A
non-countermeasure row whose cone holds a site may
flip to VIOLATED (a corrupted ack FSM against a bus-stability row): sound, labelled per row by the
posture note.

**The antecedent-vacuity check.** Under any posture, every countermeasure chain row that HOLDS is asked
whether its flag can rise at all: `EF (X && !X__past)` on the reach portfolio under the rescue slice.
Proved unreachable ⇒ the row carries `vacuity.kind = "antecedent-unreachable"` and a `vacuous-guarantee`
note, and since mununu#1411 it is reported `unknown` (`bottom_reason.kind = "vacuous-antecedent"`), not `holds`; reachable ⇒ an Info `antecedent-reachable` note naming the deciding engines; inconclusive ⇒
an Info `antecedent-check-inconclusive` note that says whether the question stopped at its time
limit (and then names the setting, `MUNUNU_RESCUE_SLICE_MS` by default) or ended undecided before it. `--fault-model sec-cm:0` is the instrument on the un-faulted model: on OpenTitan's lifts the
FSM fault flags are synthesis constants (`prim_sparse_fsm_flop.unused_err_o`, see the `edn` README), so
those rows read vacuous there and non-vacuous only once the posture mints a corruption they detect
through the `default:` arm. Measured on `edn` (2026-10-23, `e2e_opentitan_ip_edn_sec_cm_posture`): under `sec-cm:0` all 15 rows
are `antecedent-unreachable`; under `sec-cm` with one injection none is violated, 10 hold (6 with the
antecedent shown reachable), 5 stay ⊥ within the budget, and the register-write one-hot row stays vacuous
— its flag reads the write enables, which corrupting the selected cells cannot make non-one-hot.

**Two facts the OpenTitan rows need.** The alert sender's `sigint` logic forces `alert_p` low while the
receiver's `ping_p == ping_n` (`prim_alert_sender.sv:259-262`, from the free `alert_rx_i`), so under a
posture every chain row is VIOLATED as a model artifact unless the receiver is pinned to its idle
encoding: `--pin alert_rx_i=85` (`ALERT_RX_DEFAULT`). And `prim_count`'s `fpv_err_present` /
`fpv_force` are FPV hooks that leave an anonymous input the lift cannot drive — the posture corrupts the
counter copies themselves, which is what the FPV force stands for.

### The k-fault adversary — `btor2 verify --fault … --target`, `btor2 game --fault` (2026-10-23)

> Source of truth: [`verify_fault_reach`](../crates/mununu-core/src/adapter/fault_adversary.rs) + [`btor2_game`](../crates/mununu-cli/src/main.rs) — surface: (CLI+API) — `POST /api/v1/btor2/verify` (`faults`, `target`), `POST /api/v1/btor2/game` (`faults`)

The posture above asks whether a countermeasure RESPONDS to a corruption. The adversary asks whether
corruptions can ACHIEVE something — reach a state the design must never reach, such as a key-producing
state after the FSM was disabled:

```bash
# one player: can at most one injection on state_q (after 10 cycles) reach the target?
mununu btor2 verify keymgr.btor2 --fault state_q:1 --target "state_q == 894 && state_intg_err_q == 0"
# two players: can the attacker win against EVERY environment behaviour?
mununu btor2 game keymgr.btor2 --fault state_q:1 --good "state_q == 680" --assume-clock-reset --reset rst_ni=low
```

| question | engine | `violated` means | `holds` means |
|---|---|---|---|
| `btor2 verify --fault … --target ATOM` | the reach portfolio on the injected model (`AG !target` through the reach rescue; the witness through native BMC) | an attack exists for the **strongest** attacker — it also drives every design input; the JSON's `attack.faults[]` lists `{cycle, site, value}` | for every input behaviour and every schedule of at most `k` injections after the warm-up, the target is never reached |
| `btor2 game --fault … --good ATOM` | the exact engine's two-player fixpoint (`μX. good ∨ ⟨ctrl⟩X`, fault inputs controllable) | `realizable` — an attack wins against every environment behaviour (`outcome: violated`, `attack_exists: true`; the strategy is the attack; `detail` says so) | unrealizable — a positional environment counterstrategy blocks every attack (the counterstrategy is the defence) |

The game's CI verdict is flipped under `--fault`: `realizable` → `violated` (the controller is the
attacker). Without `--fault` nothing changes. `btor2 verify … --target` unreachable implies the game is
unrealizable; `btor2 verify … --target` reachable with the game unrealizable means the attack needs the
environment's cooperation. The game's strategy is indexed by the goal's register alone, so a
state-dependent forced input can be left out of an entry (a recorded follow-up); `strategy_error`
reports an extraction that failed instead of dropping it. The exact engine's cap applies to the game
(40 bits, auto-raised to 192, `MUNUNU_BDD_MAX_BITS` up to 1024 by hand); the one-player question has no
bit cap. The two-player strategy and verdict now agree on what "the controller wins" means — every
initial state is winning (a free initial value used to yield a controller strategy for an unrealizable
game, PR C).

**A `constraint` in a game: whoever breaks it loses** (mununu#1537). In a step the environment picks its
inputs, then the controller picks its own. An input of the environment is legal when the controller has
some answer that keeps every `constraint` of the file. The environment has to play a legal one, and the
controller has to answer within the constraints. The verdict, the strategy, the counterstrategy, the
starvation trace and `--discover-assumptions` all follow this, and so does `--fault`, where the attacker
is the controller. Until this, the environment could win by breaking a constraint: `st' = c & !e` under
`constraint !e` was `unrealizable`.

In a state where **every** input breaks a constraint, the environment cannot move and the controller
wins. Such a win says little about the design. When the verdict depends on it, `outcome` stays `holds`
and `realizable` stays `true`, but `verdict.strict_outcome` is `unknown` and `--strict` exits `3`. The
reason is in `no_legal_input`, in `notes` and in `strict_reason`: `the controller wins only because the
environment is left with no legal input`. Check then that the constraints can be met in every state. A
game that can also be won without such a state is a strict `holds`. Under `--fault` the same goes for an
attack: `violated`, and strict `unknown` when it works only through such a state. An assumption shown by `--discover-assumptions` never rests
on such a state.

`btor2 verify --fault … --target` reports whether the attack it shows is the shallowest one
(mununu#1257): `trace_shortest` is `true` when the member established it or native BMC re-derived
the first attack, and `false` when the re-derivation stopped, with `trace_not_shortest_reason`
saying why and naming the setting of the limit when there is one. The re-derivation runs under
`--timeout-ms` (`timeout_ms` on the API) when one is given, and under the rescue slice
(`MUNUNU_RESCUE_SLICE_MS`) otherwise. Either way the attack shown is a replayed one.

### What decides at what width — the measured frontier (2026-10-14)

> Source of truth: [`default_cap_for_cone`](../crates/mununu-core/src/adapter/btor2/symbolic_bitblast.rs#L260) + [`scripts/bitcap_frontier.py`](../scripts/bitcap_frontier.py) — surface: (CLI+API) — the `engine` / `exact_abstention` fields of `btor2 verify-recoverability` and `sv verify-recoverability` (mununu#682) are what the sweep reads.

"How many bits can the exact engine handle?" has no single answer, and "40 bits" is the wrong one.
The mechanics: `MAX_BITBLAST_BITS = 40` is the admission **floor**; `default_cap_for_cone` raises the cap
to fit the cone up to `AUTO_CAP_CEILING = 192`, so every cone of at most 192 register+input bits (after
the bit-level cone of influence above) is admitted by default; the recoverability verb retries a bit-cap
abstention once at the 1024-bit `HARD_BITBLAST_CEILING` (the cap ladder, 60 s); `MUNUNU_BDD_MAX_BITS`
overrides all of it. Within the cap, what stops a run is the cone's **shape**: the arena (`arena-overflow`,
a BDD that does not compress — `MUNUNU_BDD_ARENA_NODES`), the iteration budget (`iteration-budget` — a
fixpoint traversing a long chain, which the squaring rescue usually absorbs), or the latency bound. The
engine names the budget it hit, and since mununu#682 the verbs carry it as `exact_abstention` next to
`engine` — so a table of *largest deciding width per shape* is a measurement, not a guess.

`scripts/bitcap_frontier.py` is that measurement. For each shape it bisects a width knob whose cone
grows monotonically and records the largest width the exact engine decides (`engine` = `exact` /
`exact-reach-restricted`) and the first it does not, with the typed reason — every probe under the
**shipped defaults** (every `MUNUNU_*` scrubbed, release binary, 300 s wall cap per probe), every probe
kept, non-monotone pairs flagged (the arena tier steps at 40 bits). `make frontier-smoke` asserts the
known points in about 1.5 min. The sweep below is the EXP-0031 archive (manifest, hardware
fingerprint, every probe), kept with the private evaluation data; re-run it with `scripts/bitcap_frontier.py sweep`.

| shape (generator in `scripts/profile_cases.py`) | knob → cone bits | largest width the exact engine decides | first width it does not | bounded by |
|---|---|---|---|---|
| 6-state FSM + W-bit timeout against a programmable limit (`fsm-timeout`) | W → 2W+6 | W = 509, **1024 b**, HOLDS, `exact`, 0.5 s | W = 510 (1026 b) | `bit-cap` — the hard ceiling |
| the same with an absorbing ERROR (`fsm-timeout-stuck`) | W → 2W+5 (`clr` leaves the cone) | W = 509, 1023 b, VIOLATED with witness, `exact`, 152 s | W = 510 | `bit-cap` |
| requester / granter FSM pair + two timers (`fsm-pair`) | W → 3W+9 | W = 338, 1023 b, HOLDS, `exact`, 0.5 s | W = 339 (1026 b) | `bit-cap` |
| two held registers, `done` on `a == b` (`relational`, default interleaved order) | n → 2n+1 | n = 511, 1023 b, VIOLATED, `exact`, 0.4 s | n = 512 (1025 b) | `bit-cap` |
| the same under `MUNUNU_BDD_VAR_ORDER=cell-major` | n → 2n+1 | n = 11, 23 b, VIOLATED, `exact-reach-restricted`, 29 s | n = 12 (25 b) | wall cap 300 s (host) — the representation cliff of the opt-out order |
| two wrapping counters, `done` at both m−1 (`twocount`, squaring on) | w → 2w+2 | w = 346, 694 b, HOLDS, `exact`, 293 s | w = 347 (696 b) | wall cap 300 s (host) — the squaring closure's cost grows with w |
| the same under `MUNUNU_BDD_SQUARING=0` | w → 2w+2 | w = 17, 36 b, HOLDS, `exact-reach-restricted`, 5.6 s | w = 18 (38 b) | `latency` (10 M nodes ∧ > 5 000 iterations) |
| video raster 800 × 2^vb, `vcount == v−1` (`raster`, squaring on) | vb → 10+vb | vb = 64, 74 b, HOLDS, `exact`, 0.7 s | none within reach — the target literal `2^vb−1` is folded by the atom parser and stops past 64 bits (vb = 126 is unrunnable, not undecided) | — |
| the same under `MUNUNU_BDD_SQUARING=0` | vb → 10+vb | vb = 10, 20 b, HOLDS, `exact-reach-restricted`, 5.2 s | vb = 11 (21 b) | `latency` |
| multiplier, `done` on `a·b == k` over two free n-bit registers (`mult`) | n → 2n+1 | n = 9, 19 b, VIOLATED, `exact`, 0.3 s | n = 10 (21 b) | `arena-overflow` — the 16 M-node arena of the ≤ 40-bit tier, during the bit-blast; the predicate-cube ladder still decides VIOLATED to n = 32 (≈ 55 s, 65 b) and reports `unknown` from n = 48 |
| i2c `scl_padoen_o == 1` (real RTL, `wall_classes/`) | 146 kept b | HOLDS, `exact`, 0.2 s | — | — |
| aes cipher control FSM `cs == 9` (real RTL) | 37 kept b | HOLDS, `exact`, 0.1 s | — | — |

Every row: `btor2 verify-recoverability`, `MUNUNU_*` scrubbed, release binary at commit `d7462e57` (the
EXP-0031 manifest), wall cap 300 s per probe, Intel i7-9750H.
`exact-reach-restricted` is the same verdict reached through the reachable-state restriction (stage 2
of the exact ladder, after the 2 s first slice); rows above 192 bits went through the cap ladder's
retry at 1024.

How to read it: **control logic is not what walls the exact engine.** A six-state FSM with a W-bit
timeout counter against a programmable limit, and two such machines coupled by a handshake, decide at
**every** width up to the 1024-bit hard ceiling, in half a second — their BDDs (increment, equality)
are linear in W — and a VIOLATED pays only the witness extraction (152 s at 1023 bits). A relational
`a == b` does the same under the default interleaved order. What walls is a **multiplier**: its BDD is
exponential under every variable order (Bryant 1986), so under the shipped arena the exact engine
leaves it at 9 bits per operand — `arena-overflow` during the bit-blast, before any fixpoint — and the
predicate-cube ladder takes over (VIOLATED to 32 bits per operand, `unknown` from 48). The "decides to
32 bits" figure quoted earlier came from a profiling run with the arena widened to 1<<26; it was never
a default. The opt-out `cell-major` order shows the representation cliff at 25 bits; the counters
that used to trip the iteration budget (`twocount`, the video raster) decide through the squaring
rescue — `twocount` to 694 bits inside the 300 s cap — and their iteration frontier reappears only
with `MUNUNU_BDD_SQUARING=0` (`latency` at 38 and 21 bits). So the honest sentence for a block is:
*admitted up to 192 bits by default (1024 on the recoverability verb), decided or not by shape — read
`engine` and `exact_abstention`, and raise the named knob when the reason is a budget.* Wall times are
the development host's; the deterministic bounds (`bit-cap`, `arena-overflow`, `latency`) reproduce
anywhere.

### Compound-atom safety escalation + `bottom-reason` diagnostic (mununu#492)

> Source of truth: [`reduce_ag_boolean_body`](../crates/mununu-core/src/adapter/reach_rescue.rs) + [`emit_ag_boolean_invariant_monitor`](../crates/mununu-core/src/adapter/btor2/bad_monitor.rs) — surface: (CLI+API+UI)

**Compound-safety rescue.** A residual ⊥ on a safety property of the shape `AG(compound)` — where `compound` is a boolean tree over `And`/`Or`/`Not`/`True`/`False`/`Predicate` nodes and each `Predicate` leaf is a single `REG op VALUE` comparison — is now decided by the reachability portfolio. Widens the existing single-atom escalation to accept exclusion (`!a || !b`), implication (`!a || b`), and conjunctive (`a && b`) shapes, and — critically — resolves each leaf via state cell → output net → **primary input**, so a zero-state model (a purely combinational block like `mem_router`) can have its properties decided at k=0 without a state cone to walk. Preserves byte-for-byte behavior on the shipped single-atom path (single-atom shapes route through the original emitter; the compound emitter is a fallback).


**Non-overlapped implication (`|=>`) rescue (mununu#503).**

> Source of truth: [`reach_rescue::reduce_ag_implies_next`](../crates/mununu-core/src/adapter/reach_rescue.rs) — surface: (CLI+API+UI, via `sv verify-auto`'s escalation pass)

A residual ⊥ on `A |=> C` — which lifts to `nu X. ((¬A ∨ [] C) ∧ [] X)`, i.e. `AG (A → AX C)` — is now reduced to a `bad` monitor and decided by the reachability portfolio, alongside the `AG(compound)` shape above. The monitor synthesises a 1-bit latch (`mununu_ante_prev`, `init 0`, `next = A`) and asserts `bad = mununu_ante_prev ∧ ¬C`.

Two properties of this path are worth knowing:

- **The antecedent may be compound and the consequent may be combinational.** Both were hard limits of the earlier single-atom emitter, and both are what real assertions need — OpenTitan's `sysrst_ctrl_detect` states its FSM transitions as `state_q == DetectSt && !trigger_active && cfg_enable_i |=> state_q == IdleSt`.
- **It decides properties the concrete oracle cannot cross-check.** `concrete_oracle::ag_implies_next` refuses an input-dependent consequent because it evaluates the consequent as a function of the next *state* and has no next-cycle input to evaluate against. A `bad` monitor has no such gap — the next cycle's inputs are part of the trace. Where a differential is wanted for these, the exact-symbolic engine is the cross-check, not the oracle.

**Bounded response chains (2026-10-18).** Every translator shape with MORE than one box — `$rose(x) |-> ##[0:k] y` (a disjunct at every level), `a |=> ##n c`, `throughout` chains, a `$stable(bus)` leaf (`bus == bus__past`) — reduces too ([`reach_rescue::reduce_bounded_chain`](../crates/mununu-core/src/adapter/reach_rescue.rs)): the body compiles to the one-path monitor the counterexample extractor always used (a block at box depth `k` is delayed `D − k` cycles through shared 1-bit latches; `bad` fires when the attempt that started `D` cycles ago fails), and on these shapes the one-path reading is EXACT — every `||` has at most one box-bearing side, so `p ∨ []q` negates to `¬p ∧ ∃succ. ¬q`, a single path — which makes the same monitor a decider: `bad` reachable ⇔ a violation. The body may end in ONE weak-until block `nu Z. (e && (b || [] Z))` — the lowering of `e throughout b[->1]` — at its deepest level: the compiler reads the bounded part twice (the block as `false` and as `true`), and a pending latch carries the block's obligation from every attempt that reaches it until `b` (`bad` when `active ∧ ¬e`); its negation is again one existential path, so the reading stays exact. Before this they were declined in 0 ms and never reached an engine: on the full OpenTitan `edn` IP, 21 of the 54 non-trivial rows.

**The re-plan runs once per run (2026-10-18).** Under a portfolio every member used to re-plan its own ⊥ rows, so a row the next engine's main pass decides in a second first paid a full rescue slice, and a row no engine decides paid one slice per member. The members now leave their ⊥ rows alone ([`VerifyAutoOptions::replan_defer`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L3164), set by the planner) and the planner re-plans the MERGED report once ([`replan_merged`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L5233)) — exactly the rows no engine decided; the rescue's provenance notes land on the merged report, and a `portfolio-replan` note says how many rows were re-planned and how many decided. A single-engine run (`--engine …`) re-plans its own rows as before. And a later member does not re-run a row an earlier one decided (2026-10-19, mununu#733): the merge keeps the first definite verdict, so that work could never change it — the member records the row `unknown` / `not-attempted` and spends nothing; a `portfolio-skip` note counts them. The cost it removes: the census design `keymgr_ctrl` went 256 s → 1 092 s once the cube's SMT image ran on four rows the exact engine had decided. The trade-off, stated: the merge's contradiction alarm cannot fire in sequential mode on a skipped row; `--portfolio parallel` and the census stay the differential check.

**What still declines.** `[] a || [] b` — two box-bearing disjuncts, false at a state with one `¬a` and one `¬b` successor although every single path satisfies the reading; a negated modality; a chain deeper than 64 boxes (the translator's own unroll cap); a `CmpReg` leaf whose sides differ in width; two weak-until blocks, or one with a deeper box beside it; any other fixpoint inside the body. Each declines as `safety-shape-not-reducible` rather than being mis-compiled.

**`bottom-reason` note.** For any property that stays ⊥ after the escalation pass, a new `bottom-reason` verification note classifies WHY the ⊥ stands:

- **`safety-shape-not-reducible`** — the property is Safety-class but in none of the forms the lane decides (listed above and in the note's `detail`: a register compared with another register, a leaf the monitor compiler rejects, an outer shape that is not an `AG`). NOT the same as a resource abstain — write the assertion in one of those forms, not a bigger budget; an assertion already in one of them that still declines is a mununu limitation, please report it.
- **`no-state-model-non-safety`** — the design has zero state registers AND this property is non-Safety (liveness / recoverability). On a stateless model, `AG EF good` is vacuously true and `AG(a → AF b)`'s l2s reduction has no lasso to close. The ⊥ is a modelling issue (compose with a stateful context or restrict to tier-1 safety), not an engine cap.
- **`array-atom-unsupported`** (mununu#518) — the property names a **memory** (a BTOR2 array state), not a scalar register. Arrays are encoded as SMT `Array` constants resolved through a separate name map, not as entries in the bit-vector signal vector, so there is no BV for a cube dimension to range over. The note's `items` carries the memory's name. Rephrase over a scalar register (a read port's output, say). Before #518 such an atom was silently admitted as a BV state cell and could produce a confident wrong answer instead of a diagnosable one.
- **`engine-did-not-complete` with `engine: "reach-portfolio"`** (mununu#734, 2026-10-18) — the ⊥ re-plan handed the row to the reach portfolio and NO member decided it while the rescue slice and the property budget were still intact: either the members REFUSED the design (`detail` = `refused by native: … ; pono: binary not found …`, one entry per member — an encode error, an array sort under the BV-only theory, an absent binary, a child that exited without a verdict; a `portfolio-refused` note carries the same list in `items`) or every member returned a clean `unknown` within its budget (`detail` says so). A refusal is fixed or routed around, never waited out; the clean all-unknown is the genuine search abstention. `MUNUNU_RESCUE_MONITOR_DUMP=<dir>` writes the monitor the portfolio saw, so another engine can be tried on it.
- **`engine-contradiction`** on a rescued row — two sound portfolio members disagreed on the rescue's `bad`-monitor (a `portfolio-rescue-contradiction` SoundnessCaveat note names them). Before mununu#734 this was folded into an "inconclusive".
- **`unclassified`** — the classifier did not narrow further; most commonly a resource abstain the engine already flagged with a `bit-cap` / `abstained on the …` sibling note.

Consumers keying on `verification_notes[i].kind` can distinguish "the engine gave up" from "the property shape doesn't fit this rescue lane," and act accordingly. Prior to mununu#492, the two cases were indistinguishable — a critical distinction for contrast pairs where a stateless block's supposed-to-fail twin was returning ⊥ instead of VIOLATED (the ticket's `mem_router_faulty` case).

### Is this ⊥ reproducible? `determinism` and `budget` (mununu#553)

> Source of truth: [`BottomReason::determinism`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L9368) + [`classify_engine_budget`](../crates/mununu-core/src/adapter/mod.rs) — surface: (CLI+API)

A `⊥` that names its cause still leaves the question a gate has to answer: **would running the
same command again give a different answer?** A deterministic abstention is a property of the
*problem* — pin it, or raise the budget it names. A host-dependent one is a property of the
*afternoon*, and the right response is to treat it as a configuration result rather than a claim
about the design. Both used to arrive identically.

Every `bottom_reason` now carries **`determinism`** — `reproducible` · `host-dependent` ·
`unestablished` — and an engine abstention additionally carries **`budget`** and
**`budget_knob`**:

```bash
# the ⊥s you can honestly pin, and what to raise
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json \
  | jq '[.properties[] | select(.bottom_reason.determinism == "reproducible")
         | {property: .name, budget: .bottom_reason.budget, raise: .bottom_reason.budget_knob}]'
```

**`budget-expired` is host-dependent and on by default.** It comes from the harness clocks
`MUNUNU_PROPERTY_BUDGET_MS` (15 min per property) and `MUNUNU_VERIFY_BUDGET_MS` (1 h per run), so
this case is reachable on an ordinary run with nothing configured. `memory-ceiling-exceeded` is
host-dependent too — RSS varies with allocator state and neighbouring processes, with no clock
anywhere in the mechanism.

**Of the seven engine budgets, exactly one is host-dependent.** `iteration`, `node`, `bit-cap`,
`arena-safety`, `fixpoint-latency` and `arena-exhausted` are deterministic total-work bounds;
only `wall-clock` (`MUNUNU_BDD_TIME_BUDGET_MS`, **off by default since #553**) depends on the
host.

⚠️ Two honest limits. The node-shaped budgets are reproducible *to about 0.01%*, not to the byte,
so a budget pinned exactly at a cone's measured peak can still flip — leave headroom.
And `fixpoint-latency` is a **2-D** bound (nodes AND iterations): `budget_knob` names the node
half, but raising `MUNUNU_BDD_FIXPOINT_ITERS` escapes it equally.

**Why three values.** `unclassified-bottom`, and an engine marker the classifier does not
recognise, have no established answer — a boolean would force one, and guessing `reproducible`
would tell a consumer to pin a `⊥` that may not reproduce. Read `unestablished` as *"do not pin,
do not retry-loop."*

### Machine-readable output on every exit path: `--json` (mununu#541)

> Source of truth: [`JsonArgs`](../crates/mununu-cli/src/main.rs) + [`exit_with_json_error`](../crates/mununu-cli/src/main.rs) — surface: (CLI+API)

`sv verify-recoverability`, `sv verify-liveness` and `sv verify-liveness --response` **already print JSON on
success** — they always did. What they lacked was the `--json` flag `sv verify-auto` established, so
passing it failed argument parsing (exit 2 then, the usage-error code 64 since 0.5), which reads
exactly like "this verb has no structured output":

```console
$ mununu sv verify-recoverability design.sv --target "state == 0" --json
error: unexpected argument '--json' found      # before mununu#541
```

The flag is now accepted on all three, and it does one thing worth having: **it makes JSON the output
on every exit path, errors included.** Without it a failure prints prose to stderr, so a subprocess
consumer parses two formats and picks by exit code.

```console
$ mununu --quiet sv verify-recoverability design.sv --target "state == 0" --json   # exit 0
{ "file": "design.sv", "property": "AG EF (state == 0)", "outcome": "unknown" }

$ mununu --quiet sv verify-liveness design.sv --request "a == 1" --grant "b == 1" --json   # exit 1
{ "verb": "sv-verify-liveness", "file": "design.sv",
  "error": "request atom `a == 1` names `a`, and the design has no register, input or output of that name. Names it has: … Correct the name; nothing was run." }
```

The error document goes to **stdout**, beside the success document, so a consumer reads one stream;
the prose still goes to stderr for a human watching the same run. `verb` and `file` are carried
because a CI lane runs many invocations into one log and an error saying only `error` cannot be
attributed.

The success documents are schema-pinned and drift-tested like `sv verify-auto`'s:
[`sv-verify-recoverability-report`](api-schemas/sv-verify-recoverability-report.schema.json),
[`sv-verify-liveness-report`](api-schemas/sv-verify-liveness-report.schema.json) and
[`sv-verify-liveness-all-report`](api-schemas/sv-verify-liveness-all-report.schema.json) (the
`--response` form).

### A register that starts at any value: `free-start-values`, `violated-from-free-start` (mununu#1283)

> Source of truth: [`note_free_start_values`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`reset_init::inject_reset_init`](../crates/mununu-core/src/adapter/btor2/reset_init.rs) — surface: (CLI+API)

A register starts at a value only when the design text gives it one: a declaration initializer
(`logic q = 1'b0;`, an `initial` block), or the value the reset leaves in it. mununu does not make
one up. Every other register is **free at cycle 0**: each of its values is a start state of the
model.

**Under a declared reset the run starts where the reset leaves the design** (mununu#1431 and
mununu#1448, the maintainer's rulings of 2026-12-30). `--reset SIGNAL=low|high` (API `resets`)
is applied before the run starts, as the established formal tools do it (below): the reset is
held at its active level, every `--pin` at its value, every other input unknown, and the
design is stepped from its declaration initializers until its registers stop changing. A
register that then has one value starts the run at it; a register with a bit the reset phase
cannot show at one value starts at **any** value, and the `free-start-values` note lists it.
The values are followed bit by bit through the logic, each bit 0, 1 or unknown, so a reset
that arrives after several cycles (a synchroniser, a stretcher, a shift vector) or through a
gate a pin opens is seen.

| the register | starts at |
|---|---|
| the reset loads a constant (`if (!rst_n) q <= 3;`), with or without an initializer, synchronous or asynchronous, active low or high | the reset value |
| behind registers that carry the reset: a two-flop synchroniser, a shift vector (`sync <= {sync[0], 1'b1}`), a stretcher, a registered copy of the reset | the reset value, once the reset has gone through (it was: the initializer, or any value) |
| the reset acts only when an input has a value (`if (scan_mode ? scan_rst_n : rst_n)`, `if (!rst_n && en)`), and `--pin` gives that input the value | the reset value (it was: any value, the pin was applied after the start state) |
| the same with the input not pinned | any value: the reset phase does not decide whether the reset acts |
| an initializer, and no reset reaches the register, and nothing else writes it during the reset phase | the initializer |
| an initializer, on a register that an unknown input writes while the reset is held (`always_ff @(posedge clk) if (en) q <= d;`, a register that copies a free input) | any value: the reset may be held for any number of cycles, and the initializer does not survive them (it was: the initializer) |
| a register that counts while the reset is held | any value, unless it stops at one |
| in reset the register loads something that is not a constant (`if (!rst_n) q <= d_i;`) | any value |
| the reset loads some bits of the register and not the others | the whole register at any value when the other bits are unknown: a start value is all of a register or none of it |
| no initializer and no constant reset value | any value |

**A memory is read the same way, word by word** (mununu#1466). A memory (an unpacked array the
lift keeps as one) of at most 256 words is stepped through the reset phase with the registers:
a write at a known address sets that word, a write at an address the phase cannot show at one
value may have changed each word it could name. Until mununu#1466 a memory kept its own
initial contents (or none) whatever the reset wrote.

| the memory | starts at |
|---|---|
| the reset writes a constant to one word (`if (!rst_n) mem[1] <= 3;`), the rest initialised | that word at the reset value, the others as initialised (it was: all as initialised) |
| the reset clears every word in one cycle, or one word a cycle behind a pointer | every word at the reset value; with the pointer the design does not settle, and the note below says so |
| an input may write a word while the reset is held | that word at any value; every word when the address is an input |
| nothing writes it while the reset is held | its initial contents, or any contents when it has none |
| more than 256 words, and something may write it | any contents: it is outside the reset phase, and a `memory-outside-reset-phase` note (a scope caveat) names it |
| more than 256 words, nothing writes it (a ROM) | its initial contents |

A memory with a word at any value is listed in the `free-start-values` note as a memory,
beside the registers (it was: counted as a register, or not listed when it had an `init`).

The reset phase is 64 cycles of exact stepping. A design that is still changing then (a
free-running counter in reset) has each bit that still changes made unknown, the registers
concerned start at any value, and every verb that holds a declared reset says so in a
`reset-not-settled` note (a scope caveat; until mununu#1468 only `sv verify-auto` did). A `holds` of that run stands; a `violated` that reads such a register is a
strict `unknown`. No flag changes the bound.

A start value at "any" is more start states than the design has after its reset, so:

- a `HOLDS` is a result about the design after reset, and stands;
- a `VIOLATED` that reads such a register may start from a state the design is never in. It is
  reported `violated` with its `violated-from-free-start` note, and `verdict.strict_outcome` is
  `unknown` when every violated row is of that kind (mununu#1448: this row of the strict
  reading held only with no reset declared). The note is built from the verdicts the run ends
  with (mununu#1466: a row decided `violated` by a later stage, as on a design with a memory,
  had none). On `sv` / `btor2 verify-recoverability`, which decide one property, the note is
  `property-reads-free-start` (level `info`, whatever the verdict): it names the registers
  and memories with no start value that the target reads, and a `violated` beside it is a
  strict `unknown` (mununu#1468).

Until mununu#1431 a register with an initializer kept it under a declared reset; until
mununu#1448 one reset cycle was read, by pattern, with the pins applied afterwards. With no
reset declared nothing changes: the run starts from the design's own initial values and the
reset is a free input.

What was consulted for the rule. YosysHQ AppNote 011 ("Design initialisation"): "SBY does not
consider reset signals special", and the proof is started from reset by an assumption that
enforces the reset sequence, `initial assume(reset);`. The OpenTitan VC Formal script:
`create_reset rst_ni -sense low`, constants set before the reset simulation, then `sim_run
-stable` and `sim_save_reset` under "Run design initialization". The OpenTitan JasperGold
script: `reset -expr {!rst_ni}`. The FMCAD 2022 tutorial on reset analysis in a commercial tool
(slides 34 to 36): the reset sequence is simulated with three values for a bounded number of
iterations, "initial state values and inputs not specified in the sequence are taken as
ternary X", and "any X in the simulated end state is treated as free value (input) for the
formal Model Checking problem". That is the rule here. None of these pages says what a tool
does when the reset simulation does not become stable, and none discusses a register with both
an initial value and a reset branch: the rows for those are what applying the reset until the
design settles gives, not quoted statements.

**A reset tied with `--pin` is not a declaration, and writes no start state.** With
`--pin rst_n=1` and no `--reset`, a register with an initializer starts at the initializer and
the reset branch is never taken. The verdict is correct for the design as pinned and is not
changed; when a register the property reads starts at a value that reset would replace, the
report carries a `reset-tied-not-declared` note (a scope caveat: the tied signal, the register,
both values, and `--reset` as the remedy), and `verdict.strict_outcome` of a `holds` is
`unknown` with the note as `strict_reason`. That covers a register no reset reaches (`always_ff @(posedge clk) if (en) q <= d;`), one
that holds through reset (`next = ite(rst, d, q)`), one whose reset value is read from a memory
word, and every register of a design with no reset at all.

Both verdicts over a free start value are definite:

- a `HOLDS` is for every power-up value;
- a `VIOLATED` is a run of the model, starting from one of them. With no reset declared it is
  a run of the design as written. It is reported as `violated`, with its trace; the strict
  reading of a run whose violations all start that way is `unknown`.

The report says what was free, in two kinds of note:

- `free-start-values`, once per run, a scope caveat (it was `info` until 2026-12-30; it is now
  the level the other verbs give the same note, and the run's `verdict.notes` carries it): how
  many registers start at any value, their names (the first 32, then a count), and whether a
  reset was pinned.
  A storage cell the lift gives no name (a latch's state: yosys names the net the latch drives)
  is listed as `unnamed storage read by q`, by the named signals that read it, so the cell can
  be found in the RTL (mununu#1320; it was a BTOR2 node id, `n6`).
- `violated-from-free-start`, once per `violated` row whose cone reads such a register: the
  registers that row reads. `property` names the row, and the note is a scope caveat.

```bash
# the violated rows whose run can start from a value the design does not set
mununu --quiet sv verify-auto design.sv --json \
  | jq '[.notes[] | select(.kind == "violated-from-free-start")
         | {property, registers: .items}]'
```

If the hardware cannot start there, say so in the design: reset the register in the RTL, or give
it a declaration initializer. An `assume` over the register restricts the runs too, at every
cycle and not the first only. No flag sets a start value.

**What changed in 0.5.12.** Two readings are gone. On a design with **no reset**, every such
register was started at 0 and the report did not say so; a `HOLDS` could rest on that 0. On a
design **with** a reset, a universal `VIOLATED` whose cone read such a register was turned into
`unknown` with `bottom_reason.kind = "unestablished-initial-state"` (mununu#577); that kind is no
longer produced. The reset values themselves are read by one rule, with or without a memory in
the model: the declared reset is applied until the design settles, and a register gets the
value it then has when every bit of it is known.

**The other verbs** (mununu#1285). `sv` / `btor2 verify-recoverability` and `sv` / `btor2
check-fsm` put the same `free-start-values` note in `lift_notes` (level `scope-caveat`), with a
sentence for what that verb computes: an illegal encoding found for a free register may be its own
start value; an `AG EF` `violated` may be a state reached only from one. On these verbs the reset
values are written in only for a reset declared with `--reset SIGNAL=low|high` (API `resets`):
nothing is inferred (mununu#1342), so without a declaration every register without an
initializer is listed, and the note names `--reset` as the remedy. `sv cdc-lint` says it in a line
of `notes` when a multi-bit bus row ran the gray-step check.

How the reset phase ended is said by the same verbs, from the one place that runs it
(mununu#1468): `sv` / `btor2 verify-recoverability` and `sv` / `btor2 check-fsm` carry
`reset-not-settled` and `memory-outside-reset-phase` in `lift_notes` when they apply.
`sv cdc-lint` and `btor2 game` start from the same state and do not carry the two notes (a
mununu limitation).

**A `--cutpoint` is not listed.** A cut lifts to a state with no `next`: free at every cycle
because you asked for it. Its own caveat in the coverage summary governs a violation under a cut.

### An `x` in the design: `x-read-as-free`, `verdict-over-x` (mununu#1216)

> Source of truth: [`x_free_note`](../crates/mununu-core/src/adapter/lift_decisions.rs) + [`READ_X_AS_FREE`](../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: (CLI+API)

An `x` the design assigns leaves a value open: `o = 'x;` in a `default:` branch, `q <= 'x;` as a
reset value. A tool that builds the design may pick any value there, and a different one at each
use. mununu reads it the same way on every `sv` verb: **any value, a fresh one at every step.**
No flag picks another reading.

Both verdicts over such a value are definite for the design as written:

- a verdict that speaks of every run (a `HOLDS` of an assertion, a cover that is never reached) is
  for every value, so for whatever is built;
- a verdict that needs some run to exist (a `VIOLATED` assertion, a cover that is reached) may
  need an `x` at a particular value. It is reported as it is, with its trace.

The report says so in two kinds of note:

- `x-read-as-free` (scope caveat), once per run: how many `x` constants the design has, their
  width in bits, and in `items` the first named signals they reach, which is where to look in the
  source. On `sv verify-auto` it is in `notes`; on the other verbs in `lift_notes`, with a
  sentence for what that verb computes; on `sv cdc-lint` it is a line of `notes`.
- `verdict-over-x` (scope caveat), on `sv verify-auto`, once per row whose verdict may need one
  at a particular value and whose cone holds one. `property` names the row.

```bash
# the rows whose verdict may need an `x` of the design at a particular value
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json \
  | jq '[.notes[] | select(.kind == "verdict-over-x") | .property]'
```

To close a value, assign it in the RTL. To say the environment keeps a signal at one, add an
`assume` on that signal.

**A read that can run past its vector is an `x` too** (mununu#1326). `vec[idx*8 +: 8]` with an
`idx` that reaches past the last word, or `mem[idx]` on a packed array of 13 words with a 4-bit
`idx`: the language says the bits past the end are `x`, and the lift reads them as above — one
free cell per such read, counted by `x-read-as-free` and named on the rows whose verdict needs it
by `verdict-over-x`. Up to and including 0.5.12 a part-select past the end read as **zero** on every verb (the
BTOR2 backend's fill for a shift), so a property over those bits could hold for an implementation
the source does not pick; a packed-array element read under yosys-slang already read as `x`. To
make the read definite, guard it in the RTL (`idx < 13 ? vec[idx*8 +: 8] : '0`) or add an
`assume` that keeps the index in range. A select that cannot run past its vector gets the same
cell and loses it to the unobservable-cell pass, on the flattened lift, each per-instance lift and
the top module's own component of a composition alike; the `x-not-observable` tally is reported on
the flattened lift and traced, not reported, on the other two (the per-module verbs return models
and nothing about the lift, #1181).

**An unpacked array's access past its end is not storage** (mununu#1338). `logic [7:0] mem [0:12]`
written and read on a 4-bit `idx` is one BTOR2 array over the index's full width, sixteen slots
for thirteen words; up to and including 0.5.12 the three slots past the end were ordinary storage,
so a value written at index 13 was read back, where the language ignores the write and reads `x`.
Every lift now reads the memories' shapes (`SIZE`, `OFFSET`, the index's width) beside the model
and, for an array its index can leave, makes each read `in_range ? read : free` — the free value
counted by `x-read-as-free` like any other — and drops each write past the end. The range is
tested on the address the design computes, so an `int` index at 13 is past the end and 16 is not
slot 0 again. An array its index cannot leave is untouched: by the index's width, and also when the
address is the index widened (a zero-extension, a concatenation under constant zeros, a mux of
such), as it is when another port of the same memory is addressed by a wider signal and the
dump gives the memory that wider address (a 4-word memory read through a 2-bit index and
cleared by a loop was reported guarded, and its read was free, until mununu#1483). The `memory-past-the-end` note (Info)
says how many memories were guarded, how many reads are free and how many writes dropped; the
tally is `diagnostics.memory_range` on the API.

**What changed in 0.5.12.** Every lift read an `x` as 0 and no report said so: a property that
fails for another value came back `HOLDS`. `sv cegar` and `sv emit-btor2-per-module` had
`--setundef-anyseq` / `--setundef-anyconst` (API `setundef_anyseq`, `setundef_anyconst` on
`sv/cegar`; `MUNUNU_YOSYS_SETUNDEF_ANYSEQ`, `MUNUNU_YOSYS_SETUNDEF_ANYCONST` for the model
loader) to choose another reading; those are removed: a request that passes a flag or field is refused
as unknown, and the variables are no longer read. The explicit model (`mununu context …` on an RTL or BTOR2 file, a
`verify` project with an RTL source) now reads a state nothing drives as an input, so an `x` and
a cut point are free at every step there as well; each adds input bits to that model's
enumeration, and a design with many may pass its input limit and be refused with that reason.

### A violation through an undriven net: `violation-over-free-leaves` (mununu#750)

> Source of truth: [`BottomReason::ViolationOverFreeLeaves`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`withhold_violated_over_free_leaves`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L2538) — surface: (CLI+API)

A withheld VIOLATED. A module missing from the source set is not modelled: the lift
leaves its outputs as undriven nets, free at every cycle, and so is any unconnected wire. A
`HOLDS` over such a model transfers to the RTL; a `VIOLATED` does not — the trace may need values
the real module never produces. On the OpenTitan census, four rows violated over a missing
`prim_diff_decode` / `prim_sec_anchor_*` HOLD once those modules are vendored. So a `violated` row
whose cone reads an undriven net becomes `unknown` with
`bottom_reason.kind = "violation-over-free-leaves"`, the nets named in `detail`, and the trace kept
in `trace` as a may-trace. Three things keep their verdict: a refuted `EF p` (the target
is unreachable even on the freer model), a `HOLDS`, and a **deliberate** cut — a `--cutpoint` or a
`(* blackbox *)` stub (mununu#578: a cut you asked for does not change a verdict; its
`control-slice` / `blackbox-cut` caveat stands). The remedy is to add the missing module's source.
(Since the slang-only lift, 2026-11-04, a module missing from the source set stops the lift with
`unknown module '<name>'` rather than leaving undriven nets — except `prim_flop` and
`prim_sparse_fsm_flop`, which `verify-auto` still stubs automatically. An empty stub module with
the missing module's ports, marked `(* mununu_missing_module *)`, restores the undriven-nets
reading this withholding was written for; unmarked it is the deliberate-cut form. See §"Two things
sv-elab needs" under the agent-over-HTTP section.)

### A violation through a clock read as data: `violation-over-clock-as-data` (mununu#1030)

> Source of truth: [`BottomReason::ViolationOverClockAsData`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`trap_certificate::named_inputs_in_cone`](../crates/mununu-core/src/adapter/trap_certificate.rs) — surface: (CLI+API)

Another withheld VIOLATED. The model steps once per clock edge, so a flop never sees its clock
as a value. Logic that reads the clock *level* does: a latch enabled by the clock
(`always_latch if (!clk) l = d;`, the classic clock-gate and latch-based pipeline) lifts as
`l = ite(clk, S, d)`, and `clk` becomes a free input, unrelated to the edges the flops fire on.
The hardware's schedule, with the clock low before each edge, is one of the model's input
sequences, so a `HOLDS` transfers. A `VIOLATED` may need a clock value between edges the
hardware never shows: on the issue's design, a property that holds on the hardware shipped
`VIOLATED`. So a `violated` row whose cone reads a clock net (one of the design's clock domains,
the names in `diagnostics.trace_names.clocks`) as a BTOR2 input becomes `unknown` with
`bottom_reason.kind = "violation-over-clock-as-data"`, the clocks named in `detail`, and the trace
kept as a may-trace. A refuted `EF p` and a universal `HOLDS` keep their verdict, as under
`violation-over-free-leaves`; an **existential `HOLDS`** — a `cover property`, an `EF` — is
withheld too (next section). A latch enabled by a data signal is not affected: it lifts
correctly at cycle level (`q = ite(en, d, S)`). The over-approximation is argued from the lifted
model on one design, not proved for the class (mununu#1030).

### A cover reached only through a free net: `existential-holds-over-clock-as-data`, `existential-holds-over-free-leaves` (mununu#1126)

> Source of truth: [`BottomReason::ExistentialHoldsOverClockAsData`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`withhold_violated_over_free_leaves`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

The same two over-approximations, read in the other direction. Which verdict transfers from a
model with more runs than the hardware is decided by how the formula quantifies over paths — its
modalities under negation, not its fixpoint kind (`s_eventually b` is `mu Y. (b || [] Y)`, a
`mu` that is universal). A universal (`[]`-only) `HOLDS` and an existential (`<>`-only)
refutation transfer; a universal `VIOLATED` (above) and an **existential `HOLDS`** do not: a
cover or an `EF` row reported reachable may be reachable only through a run the hardware never
takes — a clock held across a step, an undriven net at a value its real driver never produces. A
branching formula (both modalities, `AG EF p`) transfers neither verdict. On the mununu#1030 latch, `cover property (r != dq)`
with `dq <= d` is unreachable on the hardware (the latch is transparent through the low phase, so
`r == dq` at every edge) and shipped `HOLDS` with no note. Such a row is now `unknown` with
`bottom_reason.kind = "existential-holds-over-clock-as-data"` (or `…-over-free-leaves`), the nets
named in `detail`; no trace is kept, because a cover carries none. The table:

| row | only `[]` — universal (`assert`, `AG`, `s_eventually`) | only `<>` — existential (`cover`, `EF`) | both — branching (`AG EF`) |
|---|---|---|---|
| `HOLDS` | transfers | withheld | withheld |
| `VIOLATED` | withheld (may-trace kept) | transfers | withheld (may-trace kept) |

A `HOLDS` on a universal row still carries its non-vacuity result, which is itself existential
(the antecedent was reached); over these cones that witness has the same doubt and is not
qualified by this pass. The withholding is by cone, not by truth: a cover the hardware does reach
is withheld as well when its cone reads such a net (on the design above, `cover (r == 1)`), because
the pass cannot tell the two apart without modelling clock levels — a precision loss on the sound
side, and a mununu limitation for that cover today.

### A violation found without the stated fairness: `violation-without-fairness` (mununu#1073)

> Source of truth: [`BottomReason::ViolationWithoutFairness`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`reopen_violations_decided_without_fairness`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

A `// @mununu_assume GF <REG op VALUE>` binds the response-shape rows (`AG(a → AF b)`), and one
route carries it: the fair-cycle liveness-to-safety reduction of the re-plan. The first-pass
members (the exact engine, the cube) decide a row without it. Their `HOLDS` stands, because a
response that holds on every path holds on the fair ones. Their `VIOLATED` does not: the
counterexample may be a schedule the assumption forbids, such as a responder that is never ready.
So a response row a first-pass member refutes, in a run that states a `GF` assumption, is decided
again by the fair-cycle route, and the report carries that verdict with a `fair-cycle-rescue`
note. When the fair-cycle route cannot decide it (a fairness atom that binds no register, or no
verdict within the rescue slice) the row is `unknown` with
`bottom_reason.kind = "violation-without-fairness"` and the assumptions in `detail`; the plain
liveness rescue's `VIOLATED` is withheld the same way. Rows of any other shape, and every row of
a run with no `GF` assumption, are untouched.

### A recoverability row neither step decided: `recoverability-not-decided` (mununu#1319)

> Source of truth: [`BottomReason::RecoverabilityNotDecided`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`trap_certificate::search_trap`](../crates/mununu-core/src/adapter/trap_certificate.rs) — surface: (CLI+API)

An `AG EF (REG == VALUE)` row the first pass leaves undecided gets two more steps. The first looks
for a trap certificate: a value of the target's register that is reachable and closed under every
transition, which refutes the property. The second is the recoverability check (the exact engine
when the reset is held, then the predicate-cube ladder). When neither decides, the row is
`unknown` with `bottom_reason.kind = "recoverability-not-decided"`, and `detail` says what each
step did:

- **The trap search was not run** because the target register's cone reads a free leaf (an
  undriven net, a cut point, a black-boxed output). `detail` names the leaves. Vendor the module,
  drop the cut point or provide the driver, and the search runs.
- **The trap search ran and certified nothing**, or had no candidate value to try. The
  `trap-certificate-search` note lists each candidate.
- **The recoverability check returned no verdict**, with the obstacle the cone walk found (a
  counter with no certified descent, wide state the target's value depends on), or **stopped on an
  error**, with the error.

`determinism` is `unestablished`: the trap step's answer is the model's, but the check can abstain
on a per-query solver timeout. A wall-clock stop of either step is `budget-expired`, where more
time is the response. A reason set before the re-plan (an engine that did not complete, a
contradiction) stays. Before mununu#1319 this row read `unclassified-bottom`, with a note that
guessed a resource abstain.

### A row no step of the re-plan searched on: `rescue-not-run` (mununu#1391)

> Source of truth: [`BottomReason::RescueNotRun`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`NoRescue`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

A row the first pass leaves undecided goes to the re-plan, which has one step per property
shape: an `AG` safety property and a plain `EF p` go to the reach portfolio, a response
`AG (a -> AF b)` to the liveness rescue, an `AG EF (REG == VALUE)` to the two recoverability
steps. When no step searches on the row, it is `unknown` with
`bottom_reason.kind = "rescue-not-run"`, and `detail` says which of three it is:

| cause | when | what to do |
|---|---|---|
| switched off | the run asked for no re-plan (`--no-rescue`, API `rescue: false`) | run without the option |
| shape not taken | no step takes the property's shape: an `AG EF` whose target is not one `==` comparison, an `AG (a -> EF b)`, an `AF p`. `detail` lists what the steps take | write the property in one of those forms if it can be; otherwise a mununu limitation |
| declined | the step takes the shape and could not build its monitor on this design. `detail` carries the step's reason, which names the signal | compare a register, a port or an input the model has |

More time helps in none of the three, and `determinism` is `reproducible`. A safety row in none
of the rescue's forms keeps `safety-shape-not-reducible`; a non-safety row of a model with no
state keeps `no-state-model-non-safety`; a wall-clock stop is `budget-expired`.

A response row the liveness rescue searched on and returned nothing for is not this: it carries
`engine-did-not-complete` for `reach-portfolio`, with the members that refused or stopped, as a
safety or `EF` row does.

### An init-less register is free at cycle 0 on every path: `unestablished-initial-cubes` (mununu#579, #609)

> Source of truth: [`BottomReason::UnestablishedInitialCubes`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`kmts_lift::initial_cube_indices`](../crates/mununu-core/src/adapter/btor2/kmts_lift.rs) — surface: (CLI+API)

**One convention, asserted by a test.** A state cell with no BTOR2 `init` line is **free at cycle 0**
on the predicate-cube path, the explicit lift, the exact engine and the reachability portfolio alike
— the table in [`reset_init.rs`](../crates/mununu-core/src/adapter/btor2/reset_init.rs)'s header is
the record. It was not always one: until mununu#579 the cube path silently pinned such a cell to 0
while the other engines left it free — one portfolio run, two initial states, which is the mechanism
behind mununu#577's pair of mutually-wrong verdicts — and until mununu#609 the explicit lift started
from `cube_0` (every predicate false) whenever no `--pin` was given, a cell no concrete
reset state need inhabit. Now the cube path treats a predicate over an init-less register as a **free
initial dimension** (the same mechanism as a free input), and the explicit lift's initial set is
every cube consistent with the `init` lines (config pins still take precedence).

**The bound.** The initial cube set is the product of the free dimensions, and the cube path
enumerates it only up to **16**; past that the property abstains with
`bottom_reason.kind == "unestablished-initial-cubes"` — `free_dimensions`, `cap`, and `registers`
(how many init-less registers contribute, i.e. the size of the remedy). `determinism` is
`reproducible`; no budget is named because none applies. **Nothing was decided and then withheld** — the start set was never read.

The remedy is the same: establish the value in the RTL — `detail` names the registers; give them a
reset value and declare that reset with `--reset` (its values are injected as `init`). `--pin` ties a
primary input, not a register, and `sv verify-auto` cannot take an initial value today — a mununu
limitation.

### A violation read only at a doubtful start cell: `violation-at-unestablished-initial-cubes` (mununu#1085)

> Source of truth: [`BottomReason::ViolationAtUnestablishedInitialCubes`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`kmts_lift::InitialCubes`](../crates/mununu-core/src/adapter/btor2/kmts_lift.rs) + [`kmts_lift::cycle_zero_feasible_cubes`](../crates/mununu-core/src/adapter/btor2/kmts_lift.rs) — surface: (CLI+API)

**The start set is filtered, and the filter can only drop.** Once the cube path's predicates are
coupled (two over one register, a compound, an atom over a combinational output), the product of
their free dimensions admits cells no cycle-0 state inhabits (mununu#637), so each candidate initial
cube is asked of Z3 under the design's `init` lines (and, since mununu#1061, its memories' `init`).
A cube is dropped on a **proven `Unsat` only**. An inconclusive query, a run budget that had already
expired, a design or a memory `init` the encoder could not take, and a candidate set that proves
empty throughout (the product is kept rather than an empty start set, which every consumer would
read as a vacuous HOLDS) all **keep** the cube. That direction is right for a HOLDS — a kept
infeasible cube can only add ⊥ — and wrong for a VIOLATED: a violation read at a cube the design
never occupies at cycle 0 is not definite.

**What ships.** The filter now names every cube it kept on doubt, with the reason. A `violated` the
cube path read **only** at such cubes is withheld: the row is `unknown` with
`bottom_reason.kind == "violation-at-unestablished-initial-cubes"`, whose `detail` lists each cube
over the row's predicates and why it was kept — `cube 1 {!(out_valid == 0)}: the cycle-0 query was
inconclusive`. A `violated` read at any **established** initial cube (proved `Sat`, or part of an
exact product that needed no query) ships as before, whatever the other cubes carry. `determinism`
follows the doubt: `host-dependent` when a clock or the `MUNUNU_CUBE_SMT_RLIMIT` resource bound
caused it (a re-run with more of it may decide the row), `reproducible` when an encoding gap did.
The ⊥ re-plan still runs on the row, so another engine may decide it. On `btor2 cegar` (CLI and
API), whose verdict is over every lifted cell rather than the start set, the same doubt reaches the
`warnings` list.

### A guarantee judged against its witness: `vacuity` (mununu#599) and the report self-check (mununu#579)

> Source of truth: [`PropertyVerdict::vacuity`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L286) + [`report_consistency::vacuity_of_guarantee`](../crates/mununu-core/src/adapter/slang/report_consistency.rs) + [`report_consistency::definite_pair_contradicts`](../crates/mununu-core/src/adapter/slang/report_consistency.rs) — surface: (CLI+API)

A recoverability guarantee `AG EF(P)` that **HOLDS** is read against the other verdicts of the same
report, and what they say about it is written **on the guarantee's own property** — `vacuity` on
the API (`kind`, `witness`, `detail`), the `vacuity [kind] witness=…` line on the CLI, and a
`vacuous-guarantee` note carrying `property` for readers of the notes stream. The verdict is never
changed: a vacuous HOLDS is a true HOLDS on the model; the field says what it is worth.

| `vacuity.kind` | established by | meaning |
|---|---|---|
| `invariant-target` | `EF(¬P)` VIOLATED, or `AG(P)` HOLDS | **vacuous.** The design never leaves `P`, so no recovery is ever exercised. |
| `witness-refuted` | `EF(Q)` VIOLATED with `Q` over `P`'s register at another value | **not shown non-vacuous.** It does not make the guarantee false (`P` may be left and re-entered by another route); if that property is the guarantee's non-vacuity witness, read the pair as a failed gate. This is the shape mununu#599 met: `EF(st_q == S_WAIT)` VIOLATED beside `AG EF(st_q == S_IDLE)` HOLDS under one cut. |

Absent on every other property, and on a guarantee no other property speaks to. A gate that
pins `outcome == "holds"` on a recoverability guarantee should read this field next to it.

**The self-check grew its HOLDS side.** `report-self-contradiction` (mununu#579) withheld
`AG(P)` VIOLATED beside `EF(¬P)` VIOLATED. The full table of definite pairs that cannot share
one model is now admitted — `EF(P)` HOLDS beside `AG(¬P)` HOLDS; `AG EF(P)` HOLDS beside
`EF(P)` VIOLATED or `AG(¬P)` HOLDS; `AG EF(P)` VIOLATED beside `AG(P)` HOLDS or `EF(¬P)`
VIOLATED — over the same or exactly negated single-comparison atom, nothing weaker. Both
verdicts are withheld and no winner is picked, as before. The check also runs on the **merged
portfolio report** now, where verdicts from different engines meet; until this change each
engine's report was checked against itself and the merge was not.

```bash
mununu --quiet sv verify-auto design.sv --reset rst_ni=low --json \
  | jq '[.properties[] | select(.vacuity != null)
         | {property: .name, outcome, kind: .vacuity.kind, witness: .vacuity.witness}]'
```

### A pass over an antecedent that never happens: `vacuous-antecedent` (mununu#1411)

> Source of truth: [`check_assertion_antecedents`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`reported_outcome`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`TranslatedAssertion::antecedent_never`](../crates/mununu-core/src/adapter/slang/translate.rs) — surface: (CLI+API)

**The rule.** An assertion that is an implication (`a |-> c`, `a |=> c`) and whose antecedent no
reachable state satisfies is reported **`unknown`**, never `holds`. Such an assertion is true
whatever its consequent says: `req |-> 1'b0` passes as well. The usual causes are a reset left
out of the declaration or declared with the wrong polarity, an input pinned to a value that
disables the logic, an `assume` that removes the stimulus, and an antecedent over a value the
signal never takes.

```
  UNKNOWN  fifo_ctl_sva_p_bad_drain
        bottom-reason [vacuous-antecedent]: the engines answered HOLDS, and it is withheld: VACUOUS — no
        reachable state satisfies this assertion's antecedent (the condition left of `|->` / `|=>`) …
        vacuity [antecedent-unreachable] witness=fifo_ctl_sva_p_bad_drain: …
```

On the API the row carries `outcome: "unknown"`, `bottom_reason.kind: "vacuous-antecedent"`
(`determinism: "reproducible"`: a re-run cannot change it) and `vacuity.kind:
"antecedent-unreachable"`; the report has a `vacuous-guarantee` note that says the HOLDS was
withheld. `--fail-on unknown` and `--expect-all-hold` fail on the row, as on any other `unknown`.

**How it is decided.** For every `assert` that HOLDS and is an implication, the translator forms
a second formula: the assertion with `false` for its consequent, under the same clock, the same
kept `disable iff`, the same reset pins, `--pin` values and `assume` preconditions. That formula
holds exactly when no reachable state starts a match of the antecedent.

- engine: `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint, the ladder of the exact path,
  under `MUNUNU_PROPERTY_BUDGET_MS` per question); role: decider of the vacuity fact.
- The question holds ⇒ the row is withheld as above. The question is violated ⇒ the antecedent
  is reachable, the HOLDS stands, and an Info `antecedent-reachable` note says so. The engine
  does not finish ⇒ the HOLDS stands and an Info `antecedent-check-inconclusive` note says the
  row is shown neither vacuous nor non-vacuous, with the engine's reason.
- Cost: one more question per HOLDS implication, of the assertion's own shape. Not yet measured
  on a large design; the time is charged to the row's wall time.

**What is checked, and what is not.**

| the assertion | the check |
|---|---|
| `a \|-> c`, `a \|=> c` | checked |
| a sequence antecedent (`a ##1 b \|-> c`, `(a or b) \|-> c`) | checked: the question is whether the whole sequence can match |
| under a clocking event, or a `disable iff` the run keeps | checked, under the same event and the same disable |
| `p and q`, both implications | checked: withheld when neither antecedent can match |
| `p and q` with a member that is not an implication, a nested implication's inner antecedent | not checked; the HOLDS is reported as before |
| no implication (`assert property (c)`), a `cover`, an `assume` | nothing to check |
| a security-countermeasure chain under a fault posture | checked by the posture's own question (§"The fault-injection posture"), and reported the same way |
| a `@mununu_guarantee` / template row, a row taken from `--resume-from` | not checked |
| contradictory `assume` statements | every HOLDS judged under them is withheld (mununu#1449, §"Vacuity: contradictory assumptions"): an implication as `vacuous-antecedent` when this check reaches it first (no state satisfies its antecedent under them), every other one as `contradictory-assumptions` |
| any assertion under a `disable iff` that is true at every cycle of the run | not asked: the row is withheld as `never-checked-disable-iff` (next section) |

`btor2 verify` and the `verify` project path take a formula the user wrote, with no antecedent to
ask about; they are unchanged.

### A pass under a `disable iff` that is never false: `never-checked-disable-iff` (mununu#1426)

> Source of truth: [`flag_never_enabled_disables`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`withheld_reason`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) + [`TranslationReport::property_disables`](../crates/mununu-core/src/adapter/slang/translate.rs) — surface: (CLI+API)

**The rule, applied to a disable.** An assertion under a `disable iff` whose condition is true at
every cycle of the run is never checked, and the engines answer HOLDS for it whatever the design
does. It is reported **`unknown`**, never `holds`. The condition is true at every cycle when it
reads a signal the run holds: a declared reset, held at its inactive value, or an input held by
`--pin`. The usual cause is a reset declared with the wrong active level:

```bash
# `disable iff (!rst_n)` on an active-low reset, declared active high: `rst_n` is held at 0
mununu sv verify-auto fifo_simple.sv --reset rst_n=high
```

```
  UNKNOWN  fifo_ctl_sva_a_bound
        bottom-reason [never-checked-disable-iff]: the engines answered HOLDS, and it is withheld: NEVER
        CHECKED — this assertion stands under a `disable iff` whose condition, `(!(rst_n))` as the
        property reads it, is true at every cycle of this run: `rst_n` is held at 0 by the reset
        declaration `--reset rst_n=high` (API `resets`). … To have it checked: if `rst_n` is active
        low, declare it so (`--reset rst_n=low`); …
```

The transcript above is the form of the row, written from the code and not yet taken from a run
in the image. With `--reset rst_n=low` the same assertions are checked: the issue's `a_bound`
(`count <= 2` on a FIFO that fills to 4) is `violated`.

On the API the row carries `outcome: "unknown"`, `bottom_reason.kind:
"never-checked-disable-iff"` (`determinism: "reproducible"`) and `vacuity.kind:
"disable-iff-never-enabled"`; the report keeps its `disable-iff-never-enabled` soundness caveat,
which lists the conditions. The same holds for a signal held by `--pin` (the reason names the
pin). A `violated` is never withheld, and a `cover` under such a disable is unreachable, as before.

- engine: none. The fact is read off the run's set-up: the condition, with the held values in
  place, folds to true. No question is asked, and the antecedent check above is not run on a
  row that was never checked.

**Decided by reachability for every other cause (mununu#1465).**

> Source of truth: [`check_disables_by_reachability`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

A condition can be true at every cycle for a reason the set-up does not show: a register the
design never changes (`disable iff (!armed)`), a tautology (`go || !go`), an applied `assume`
(`disable iff (!rst_n || mode)` beside `assume property (mode)`). And it can be true exactly where
the assertion could fail (`disable iff (st == 3)` on `st != 3`). Each was `holds`. The question
is whether an attempt of the assertion can run to its end un-aborted where it could fail, not
whether some cycle is enabled (the rulings of 2026-12-31): `disable iff (tog) go |=> st != 3`
with `tog` toggling at every clock has an enabled cycle, and no attempt has two in a row. For
every assertion under a `disable iff` that the engines answer HOLDS for, these questions are
asked in order of the model the run decided on:

| the question | the answer that withholds | the row |
|---|---|---|
| 1. is the condition false at some cycle the design reaches? | no | `unknown`, `never-checked-disable-iff` ("NEVER CHECKED") |
| 2. can an attempt run to its end with the condition false at each of its cycles? | no: the condition is true at one of them on every run | `unknown`, `never-checked-disable-iff` ("NO ATTEMPT COMPLETES") |
| 2b. of an implication over more than one cycle: can an attempt that matches the antecedent get to its consequent with the condition false all the way? (mununu#1508) | no, and the antecedent does match somewhere: each match is aborted before its consequent is decided (`disable iff (st == 1) (st == 0 && go) \|-> ##3 st != 3` on a machine that goes from 0 through 1) | `unknown`, `never-checked-disable-iff` ("NO MATCH IS CHECKED") |
| 3. can the body fail at a state at which it is enabled? | no: the condition is true at every state at which the body is false, whatever the registers of the design hold | `unknown`, `never-checked-disable-iff` ("NEVER CHECKED WHERE IT COULD FAIL": the body cannot fail in any state at which the `disable iff` leaves it enabled) |
| 1, 2 or 3 is not decided | | `unknown`, `never-checked-disable-iff`: the reason says which was not decided and why, and names a limit when one stopped the question |
| 2b is not decided | | `holds`, with an informational `disable-iff-match-not-decided` note, as the antecedent check does when it is not decided |
| none withholds | | `holds` |

A row that keeps its `holds` is asked one more thing: is the assertion enabled in a bounded
number of cycles only (its condition is true for ever from some cycle on, on every run)? When it
is, the report carries a `disable-iff-enabled-in-a-prefix` note (a scope caveat, with
`property` set) that says in how many cycles at the start of a run the assertion is enabled
("the first cycle", "the first 3 cycles"; counted to 8, "more than 8" past it). The row stays
`holds` and so does its strict reading: `disable iff (seen_q)`, `seen_q` set one cycle after the
start, is checked at the first cycle only, and the note says so. The cycles are those of the run
as mununu starts it: with a declared reset the run starts from the state that reset leaves, so a
flag that a register sets at the first clock whatever the reset is already set there, the
condition is true at every cycle of the run, and the row is `unknown` by question 1 (its reason
says this).

- engine: `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint), under the per-property
  budget, each question also under the rescue slice (`MUNUNU_RESCUE_SLICE_MS`, 60 s by default);
  role: decider of the vacuity fact, never of a row. Question 1 is `AG condition` (guarded by
  the assumption monitor when the row was judged under the assumptions). Question 2 is the
  assertion as it is lowered, with every boolean block of its body replaced by `false`: the
  strongest body there is, so when it holds the assertion holds whatever its body says.
  Question 3 is the row's own formula on the model with every register free. The prefix
  question is `AF AG condition`, then `AX^n AG condition` for the count.
- Question 3 also withholds an assertion under a `disable iff` whose body is true at
  every state by itself: its pass says nothing about the design either way.
- A `disable iff` on a register that is set in the cycle the failure happens (`disable iff
  (lk_q)`, `lk_q` true exactly when `st == 3` on the states the design reaches) masks the
  failure on this design only, which is also what a reset or a flush under a `disable iff`
  does. The row and its strict reading stay `holds`, and the report carries an informational
  `disable-iff-masks-failures` note (`property` set): the condition is false in cycles the
  design reaches, and every one of them is disabled. The question is the assertion with its
  `disable iff` taken away, asked of the same engine on the same runs; when it is not answered,
  nothing is said. The note is in the report's `notes`, not in `verdict.notes`, which carries
  the caveats only.
- A `cover` that was reached is not asked.
- A question the exact engine cannot answer (a cone past its width, a memory it does not take)
  withholds the row. How often that happens on large designs is not measured yet.

### The reset is declared, never inferred; what a result without it means

> Source of truth: [`strict_reading`](../crates/mununu-core/src/run_verdict.rs) + [`is_universal_safety`](../crates/mununu-core/src/run_verdict.rs) + [`gate_code`](../crates/mununu-cli/src/main.rs) — surface: (CLI+API)

**The rule** (the maintainer's ruling of 2026-12-30 on mununu#1410). The design's reset is
declared with `--reset SIGNAL=low|high` (API `resets`). Nothing is inferred: not from a signal's
name, not from the design's structure, not from a `disable iff`. The level is the one at which
the reset is ACTIVE, read from the reset branch of the RTL (`if (!rst_n)` is `low`, `if (rst)` is
`high`), not from the signal's name.

With no `--reset`, the reset is a free input like any other and the run starts from the design's
initial values (any value for a register the design does not initialise). What such a result says
about the design after reset depends on the property:

| the property | a `holds` with no reset declared | under `--strict` |
|---|---|---|
| a universal safety assertion, "at every reachable state, P" (an `assert property` with no eventuality; every property of `btor2 verify`) | carries over: asserting the reset and releasing it is one of the runs checked, so every state reached after reset was checked | `holds` |
| recoverability `AG EF`, response liveness, justice, a `cover`, a game | does not: the answer can rest on the environment asserting the free reset (every state "recovers" by pulsing it), or on something that happened before it | `unknown`, and `verdict.strict_reason` names `--reset` |

A `violated` stays `violated`, except when every violated property reads a register that starts
at any value (`violated-from-free-start`): the counterexample may start from a state the reset
never leaves the design in, and the strict outcome is `unknown`. Since mununu#1448 that holds
with a reset declared too, for a register the declared reset leaves at any value (above): the
ruling's text names only the run with no reset declared, and the extension follows from the
start state being an over-approximation.

By default `outcome` and the exit code are what they were. `verdict.strict_outcome` is always in
the report, `verdict.strict_reason` when it differs, and `--strict` (`MUNUNU_STRICT=1`) exits by
it and prints the reason on stderr.

```bash
# the reset free: `holds` by the reset escape; `verdict.strict_outcome` is `unknown`, exit 0
mununu sv verify-recoverability lnk_bug.sv --target "state == 0"
# the same, as a gate: exit 3, and stderr says to declare the reset
mununu --strict sv verify-recoverability lnk_bug.sv --target "state == 0"
# the reset declared: the trap state is found, `violated`, exit 2
mununu sv verify-recoverability lnk_bug.sv --target "state == 0" --reset rst_n=low
```

The exit codes above are the ones the gate's table test pins
(`strict_exits_by_the_strict_outcome_and_the_default_exit_is_unchanged`); the three runs on this
design are the image test `e2e_x1410_the_stuck_check_pair_under_every_reset_declaration`, not
yet taken from a run in the image.

`sv verify-liveness`, `btor2 verify-liveness` and `btor2 verify-liveness --justice` take no reset
declaration: a mununu limitation. Their `holds` is never a strict `holds`, and the reason says
so. A `violated` of the first two is a strict `unknown` when the property reads a register with no
start value: the counterexample may start from a value the design never has after reset. The
report names those registers (`property-reads-free-start`, and `free-start-values` for every one of
the design); a declaration initializer (`logic q = 1'b0;`) fixes a start value. `btor2 verify` takes none either and needs none for the strict reading: its properties are
universal safety assertions.

**What the established tools do, and where this goes beyond them.** What was consulted:
SymbiYosys has no reset command, infers nothing, treats the reset as a free input and stays
silent about it (YosysHQ AP011, "Design initialisation"; AppNote 120 on vacuity by `cover`).
JasperGold declares the reset with `reset -expression`, has `reset -none` as the explicit free
form, and prints an informational count of the flops the reset assigned (the Cadence FMCAD'22
tutorial slides; the OpenTitan JasperGold script). VC Formal declares it with
`create_reset -sense low|high` and reports a vacuous proof under its own `vacuous` status (the
OpenTitan VC Formal script; a public VC Formal log). No public source shows any of them warning
or refusing on a reset that has no effect, and nothing citable says which results can be
returned with the reset free. Declaring the reset and inferring nothing is the settled practice,
and mununu follows it. The strict reading above, and the `unknown` of a run held in reset below,
go beyond documented practice, on the maintainer's ruling.

### A run held in reset

> Source of truth: [`held_in_reset`](../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`verify_recoverability_explained`](../crates/mununu-core/src/adapter/recoverability.rs) + [`flag_held_in_reset_deciding`](../crates/mununu-core/src/adapter/slang/verify_auto.rs) — surface: (CLI+API)

A declared reset is held at the level opposite to the one declared. Declare the wrong level
(`--reset rst_n=high` on a reset that is active low) and the run holds the design IN reset for
every cycle; so does a pin of the reset at its active level (`--pin rst_n=0`). Every register the
reset writes then sits at its reset value, and a `holds` says nothing about the design out of
reset. On every surface, with or without `--strict`, that `holds` is reported **`unknown`**:

```bash
# active-low reset declared active high: held at 0, the design never leaves reset
mununu sv verify-recoverability lnk_ok.sv --target "state == 0" --reset rst_n=high
```

- `sv verify-recoverability`, `btor2 verify-recoverability` (CLI and API): `outcome: "unknown"`,
  and a `held-in-reset` note in `lift_notes` (a soundness caveat) whose summary is
  `verdict.reason`: the tied signal, the registers it freezes, and what to declare
  (`--reset SIGNAL=low|high` at the level of the RTL's reset branch; drop the `--pin`).
- `sv verify-auto`: the row is `unknown` with `bottom_reason.kind: "held-in-reset"`
  (`vacuity.kind: "held-in-reset"`), and the report carries the note once. This is the wrong
  level on assertions with **no** `disable iff`; with `disable iff (!rst_n)` the row is already
  `never-checked-disable-iff` (above).
- A `violated` is never withheld. On a run held in reset with no reset declared for the start
  state, registers start at any value, so an assertion can be violated at the first cycle; that
  is reported as it is, with its `violated-from-free-start` note.

**What is shown, and on what** (mununu#1448). The fact is decided on the model the verdict is
computed on, after the declared resets are held and the pins tied, by the same bit-by-bit
simulation that builds the start state. A register **settles** under a tie when all its bits
come to one value from some cycle on, whatever the start state and the free inputs. For a
tied 1-bit input `r` at value `v`, among the registers the property depends on: the run is held
in reset when some register settles with `r = v` and does not with `r` at the other level, and
either no register does the reverse, or every register the property reads directly settles
with `r = v`. The second arm is for a design with a counter that runs only while in reset.
When the property reads only registers that have one value at each level (the stages of a
synchroniser, a "reset done" flag), they do not say which level is the reset: the same question
is then asked of all the registers of the design.

**The tie is followed through whatever carries it.** A two-flop synchroniser, an inverted
stage, the asynchronous-assert / synchronous-deassert shape, a "reset done" flag, a reset
stretcher (mununu#1432); a shift-vector synchroniser, a glitch filter, an arithmetic test of
the stages, a register that counts or loads an input beside the ones the reset freezes
(mununu#1448: these were `holds`). The right level on each of those designs is not withheld.

A reset copied under an enable (`if (tick) rst_q <= rst_n;`) is not shown from any state: until
the enable has been high once the copy keeps its power-up value. The note then says the design
is held in reset once each such register has sampled the tie, and names them.

When the enable comes from registers that run on their own (a free-running divider, a toggle
used as a clock enable: at most 6 bits of them, on a model of at most 4,000 lines), the
simulation is run from each of their values and the results joined, so the copy is seen to
take the tie when the divider ticks (mununu#1468: these were `holds` on
`sv verify-recoverability`, and on every verb that reads the guard). Six bits is the bound that
is followed value by value, and it is met in full: a value a register takes in the last
followed cycle now reaches the registers behind it (a 6-bit divider was `holds`,
mununu#1478).

**Past the bound the verdict is withheld, not kept** (mununu#1478, the ruling of 2026-12-31).
With a wider divider, or on a larger model, the registers that run on their own are taken at
any value, and the question becomes: once the registers behind the enable have been written
from the tie, is the design held in reset? When it is, a `holds` is `unknown` with
`held-in-reset`, and the note says that mununu does not show the run gets there, names the
registers it does not follow, and says what to declare. The right level is not withheld by
this reading at any width. To get a verdict on a design whose divider is wider than 6 bits,
declare the reset at the level of the RTL's reset branch; nothing else in the request changes
the bound (a mununu limitation).

**An enable that an input drives is read in the same way** (mununu#1510, the ruling of
2026-12-31): under `if (go) st <= rst_n ? st + 1 : 0` with `--pin rst_n=0` the only value `st`
can load is its reset value, so a `holds` is `unknown` with `held-in-reset`, whatever drives the
enable and whatever else runs in the design. It was a `holds` unless a wide divider ran somewhere.

**A tie an `assume` writes is the same tie** (mununu#1450). An applied assumption that holds a
one-bit input at one value at every cycle is read as the pin it amounts to: `assume property
(@(posedge clk) !rst_n);`, the same without a clocking event, `rst_n == 1'b0`, `rst_n != 1'b1`,
and each side of a conjunction. Held active, a `holds` under it is `unknown` with
`held-in-reset`, and the note names the assumption; held inactive with no `--reset` on that
signal, the report carries `reset-tied-not-declared` and the strict reading of a `holds` is
`unknown`.

**The tie is what the assumptions imply, not how one is written** (mununu#1464). `rst_n |-> 1'b0`,
`1'b1 |-> !rst_n`, `!rst_n || !rst_n`, `!(rst_n && 1'b1)`, an assumption on a wire or a register
that follows the input, `rst_n == en` beside `!en`, `!rst_n || go` beside `--pin go=0`: each ties
`rst_n` as the bare form does, and each was `holds`. For every one-bit input the applied
assumptions read, when a tie of it would change a row, the run asks of the model with the
assumptions and the pins in place: is there a run that keeps the assumptions for ever and has the
input at 1 at some cycle, and one that has it at 0?

| what the assumptions and pins imply | read as |
|---|---|
| the input is at one value at every cycle of every run that keeps them | that tie |
| the input is at one value from some cycle on (`started \|-> !rst_n`) | held active: `held-in-reset`, the note says "from some cycle of the run on". Held inactive: no `reset-tied-not-declared` note, the first cycles can reset |
| both values recur (`rst_n \|\| go` alone, `rst_n == en` alone) | free: nothing changes |
| no run keeps the assumptions | nothing here: the consistency check reports it |
| not decided | the rows are read as if the input may be tied at either level: `unknown` with `held-in-reset` when one of them would hold the design in reset, and the notes say "may be tied (not decided)" |

- engine: `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint), under the per-property
  budget and, each, under the rescue slice (`MUNUNU_RESCUE_SLICE_MS`), two questions per level,
  each asked as a statement about every run from every start state ("no run that keeps the
  assumptions for ever has `sig = v` at some cycle", "… infinitely often"), and one more per
  level when both values recur ("no run has `sig = v` and later the other value");
  role: decider of the tie, never of a row. The bare forms are still read by their shape, with
  no question.

**The tie is asked of the condition that loads the registers** (mununu#1464, the ruling of
2026-12-31). The reset of a design is not always a one-bit input: `if (!rc[0])` (a bit of a
vector), `if (!(|rc))` (a reduction), `if (mode == 2'd0)` (a decoded field, a field of a packed
struct), `if (!(rst_n | never))` with `never` a register that stays 0. The conditions are read
off the next value of each register (the select of an `if`, at any depth; an operand of a
one-bit `&`, `|`, `!`; the whole next value of a one-bit register), whatever they read. A
condition that reads a register it loads (`if (cnt == 7) cnt <= 0`) is a step of the design and
is not asked.

| what fixes the condition | how it is found | read as |
|---|---|---|
| the pin of an input wider than one bit (`--pin rc=0` under `if (!rc[0])`) | the value the pins give it, no engine question | the tie of the condition: `held-in-reset`, or `reset-tied-not-declared`, as for a one-bit reset |
| the applied assumptions (`assume (!rc[0])`, `assume (mode == 0)`, `assume (!rst_n)` beside `never`) | the same questions as for an input, asked of the condition | the same |
| assumptions on a register with no initializer (`rq <= rst_n;` beside `assume (rq)`) | the questions are asked of every start state | the tie of `rst_n` (it was missed: a start state at which the assumption is already broken answered "no run" for both values) |
| `assume ($stable(rst_n))`, `!$changed(rst_n)` | no run has one value and later the other | never changes: the runs at each level are examined, so nothing is held in reset; a register the reset would reload gets `reset-tied-not-declared` ("never changes on a run"), strict `unknown` |
| not decided (the question stopped at its time limit, `MUNUNU_RESCUE_SLICE_MS`, 60 s by default, or the engine does not take the cone) | | `unknown`, the note says "may" and gives the reason |

The note names a condition by what it loads and what it reads ("the condition under which `st`
is loaded (it reads `rc`)"), and its remedy is the pin or the assumption that fixes it. There is
no `--reset` declaration for a reset over several bits (a mununu limitation): the run examines
it only when the condition is left free. Not found: a condition that is constant on the states
the run reaches with no assumption and no wide pin involved (`--pin rst_n=0` under
`if (!(rst_n | never))`).

**A pin that selects a mode is not a reset** (mununu#1486, the ruling of 2026-12-31). A tie
that freezes one register is not read as holding the design in reset when a register the
property depends on still moves and has a reset of its own that the run holds inactive, unless
the property reads only registers the tie freezes (`--reset rst_n=low --pin en=0` on
`lk <= arm & en` beside a counter: not withheld). A pin is not reported as a reset the run never
passes through for a register that a declared reset brings to its start value
(`--reset rst_n=low --pin load=0` on `else if (load) q <= 5`). With no reset declared the two
are not told apart, and the readings are as before.

**A declared reset that resets nothing is said** (mununu#1486). When no register is loaded at
the active level of a declared reset (`--reset go=high` on an input that enables a counter),
the report carries a `declared-reset-loads-nothing` note (a scope caveat; on `sv verify-auto`
and the recoverability verbs): the declaration only ties the input for the whole run, and the
runs on which it has its other value are not examined. The note says what to write instead:
drop the `--reset` entry, or `--pin NAME=VALUE` when the tie is intended. When registers are
loaded with constants at the level the run holds the input at (a reset declared at the wrong
level, `--reset rst_n=high` on `if (!rst_n)`; also an input that sets a sticky register), the
note says so and names the declaration to write if the input is a reset (`--reset rst_n=low`). `outcome` is unchanged; the strict
reading of a `holds` beside the note is `unknown`, with the note's summary as `strict_reason` (the
ruling of 2026-12-31): the runs the declaration removed were not examined. On a design with no
registers at all the note has the kind `declared-reset-no-registers` and withholds nothing: a
`holds` is a strict `holds`, because there is no state after reset for the run to have missed.

### A register that the ties stop

> Source of truth: [`StoppedByTies`](../crates/mununu-core/src/adapter/btor2/stopped_by_ties.rs) + [`strict_reading`](../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API (`sv verify-auto`, `sv verify-recoverability`, `btor2 verify-recoverability`: `--accept-stopped`, API `accept_stopped`)

A `--pin`, or an `assume` that holds an input, removes behaviour. When a register the property
depends on **stops moving because of it, and moves without it**, a `holds` is a result about a
design with that register switched off (mununu#1510, the ruling of 2026-12-31). The row keeps its
`holds`, the report carries a `stopped-by-ties` note (a scope caveat) that names each register, the
value it stays at and the tie, and the strict reading is `unknown`.

```bash
# the boot counter never counts, so `st` never leaves reset: holds, strict unknown (exit 3)
mununu --strict sv verify-auto dut.sv --reset rst_n=low --pin boot_en=0
# the counter is meant to stand still in this run: holds, strict holds
mununu --strict sv verify-auto dut.sv --reset rst_n=low --pin boot_en=0 \
    --accept-stopped boot_cnt --accept-stopped st
```

The register is judged by what the ties do to it, not by the shape of the logic in between:

| the register, over every run | with the ties | without them | read as |
|---|---|---|---|
| a boot counter, a sticky ready flag, a filter whose enable or set input is tied | one value from the first cycle on | moves | stopped |
| a mode register that settles and then holds the design in reset | one value from some cycle on | moves | stopped |
| a register whose only loadable value is its reset value, whatever drives its enable | one value | moves | stopped |
| `cfg_q <= cfg` with `cfg` tied | the tied value | moves | not counted: it is the tie itself |
| a reset-done flag, a counter that saturates | one value from some cycle on | the same | not stopped by the tie |
| a scan register behind `test_mode ? scan_q : d` with `test_mode=0` | | | not counted: the property no longer depends on it |
| an error flag that `assume (a \|=> b)` keeps still, every input free to take both values | one value | moves | not a tie: noted, not withheld |

**Only an input held at one value is a tie** (the ruling of 2026-12-31): by a `--pin`, or by the
applied assumptions together, whatever the way they are written.

| the applied assumptions | the input | strict reading of the `holds` |
|---|---|---|
| `!en`, `en \|-> 1'b0`, or `en \|-> x` beside `en \|-> !x` (neither holds `en`, both do) | `en=0` at every cycle | `unknown`, `stopped-by-ties` |
| `started \|-> !en` | `en=0` from some cycle on | `unknown`, `stopped-by-ties`; the register "may stop", because what it does before is not followed |
| `a \|=> b`, `!(a && c)` | every input takes both values | `holds`, with a `stopped-by-assumption` note |

The `stopped-by-assumption` note names the register, the load condition that is never true and the
assumption. It withholds nothing: an assumption that relates signals over time is there to remove
runs, and the `holds` is for the runs that keep it. `--accept-stopped` has nothing to accept there.
When the question about a load condition is not answered, the same note says so. This is the
reading of a run whose reset is declared; with no reset declared, a load condition that never
comes true is still read as a reset that the run may have skipped (`reset-tied-not-declared`,
strict `unknown`).

A declared reset is not a tie here: it is held inactive on both sides of the comparison.
`--accept-stopped REGISTER` (repeatable, a name of the note) accepts one register; the run lists
the accepted ones in `verdict.assumptions.accepted_stopped`, and a name that no tie stops is said
in `verdict.notes` and accepts nothing. A `violated` and a `cover` that is hit are not changed:
the run they show keeps the ties and is a run of the design. `btor2 verify-recoverability` reads
the same. `sv mutate` puts the note in its baseline notes and has no strict reading.

- engine: none. The three-valued simulation of the BTOR2 model, from the start state, with the
  ties and without them, and once per tie to name the one that stops the register; role: a guard
  on the strict reading of a `holds`, never a decider. It has no budget and gives the same answer
  on every host.
- **Not found:** a register that stops for a reason the simulation cannot fold (a relation between
  two registers; a counter that moves first and then stops at a value it is compared with). An
  assumption that is not a tie by its form is asked of the exact engine whether it holds an input;
  when that question is not answered, the report says so (`stopped-by-ties-not-decided`, a
  scope caveat) with the reason, and the strict reading of a `holds` is `unknown`. A `case` that is
  a table of constants does not keep the question open (mununu#1546); a memory the design writes
  does, when the input or the assumption depends on it.

**An assumption that makes an undeclared reset impossible** (the ruling of 2026-12-31): when the
condition of a `disable iff` can never be true under the applied assumptions, or is never false
again once it is true, and that is not so without them, the report carries a `disable-iff-removed-by-assumptions`
note that names the condition and suggests to declare the reset. `outcome` and the strict reading
are unchanged. A reset branch in the design with no `disable iff` on the property is not noted.

Not a tie: an internal net that follows no input, and an assumption
`--assumes ignore` or `assumes=ignore` leaves out. The reading by what the assumptions imply is
`sv verify-auto`'s. `sv verify-recoverability`, `sv verify-liveness` and `sv check-fsm` apply an
assumption that is nothing but ties in the bare forms as the pins they are, and so read those
the same way; what they do with every other form is in the table
[above](#sva-assume-statements-are-preconditions---assumes) (mununu#1468, mununu#1476).

- engine: none. The three-valued simulation of the BTOR2 model (each bit 0, 1 or unknown), from
  every register unknown until the state repeats, at both levels of each tie that a register
  reads; role: a guard on a `holds`, never a decider.
- **Not withheld, by construction:** a right declaration on a design whose reset writes no
  register (nothing reads the tie); a design whose only reset register is a flag that is constant
  at both levels; a tie that freezes a block the property does not read. These are rows of
  `x1410_held_in_reset_cases`.
- **Open, reported as before (`holds`):** a design held in reset through logic the simulation
  cannot fold (a comparison of two unknown words that are always equal); the wrong level on `sv
  verify-liveness` and the `btor2` liveness verbs, which take no reset declaration and no pin;
  `btor2 game`.
- **Withheld with no way to keep it:** a deliberate pin of a sub-block's reset at its active
  level, when the property reads a register of that block; a property that reads only a
  register that runs while the reset is asserted and stops at one value when it is released
  (a counter of the cycles spent in reset), under the right declaration. There is no flag that
  keeps the `holds`: a mununu limitation.

### Process-wide memory ceiling: `MUNUNU_MAX_PROCESS_MEMORY_BYTES` (mununu#490, default revised in #504)

> Source of truth: [`adapter::memory_budget::check_process_memory_budget`](../crates/mununu-core/src/adapter/memory_budget.rs) — surface: (CLI+API+UI, env var — process-global)

The four exact-engine budgets above (`BIT_CAP` / `NODE` / `ITERATION` / `WALL-CLOCK`) protect the exact engine's own fixpoint. They do NOT stop the default Rust allocator from calling `abort()` (exit 134) on a failed allocation, which crashes the whole process and takes every property in the same invocation down with it. A verify-lane consumer then sees a crash instead of an `unknown` verdict, so a run that would have decided N-1 properties reports none.

`MUNUNU_MAX_PROCESS_MEMORY_BYTES` is a **process-RSS ceiling** — auto-derived from a detected container limit, or set explicitly — that mununu polls itself between properties and at each `escalate_bottom` step. When the ceiling is exceeded, the current + remaining properties abstain (`unknown`) with a `memory-budget-exceeded` verification note, and prior verdicts are preserved. This trades an OS-level `abort()` for a graceful degradation, so a downstream gate can distinguish "ran out of memory" from "the engine did not decide."

**The default changed in mununu#504 C6 — unset now means AUTO, not disabled.**

| value | ceiling |
|---|---|
| a positive integer | that many bytes (explicit; unchanged) |
| `0` | **disabled** — the deliberate escape hatch |
| non-numeric | disabled, with a debug log |
| **unset** | **auto**: 80% of a detected cgroup limit (v2 `/sys/fs/cgroup/memory.max`, then v1 `memory/memory.limit_in_bytes`), or **disabled** when no limit is detected |

```bash
# Explicit — cap at 24 GiB:
MUNUNU_MAX_PROCESS_MEMORY_BYTES=25769803776 mununu sv verify-auto design.sv --reset rst_ni=low

# Opt OUT of the auto ceiling entirely:
MUNUNU_MAX_PROCESS_MEMORY_BYTES=0 mununu sv verify-auto design.sv --reset rst_ni=low
```

**Why the default moved.** The ceiling converts an allocator `abort()` — which kills every property in the invocation — into per-property abstentions. Defaulting it off meant the protection was absent exactly where it is needed most: a containerised CI lane, whose operator has no reason to know the variable exists until a run has already crashed.

**What it costs, stated plainly.** An auto ceiling can abstain on a run that would have finished, because RSS at 80% of the limit does not guarantee an OOM. Three things bound that: the ceiling engages only when a container limit is actually **detected** (an unconstrained developer machine gets no ceiling and behaves exactly as before), 80% is deliberately loose, and `=0` turns it off. An unlimited cgroup (`max`, or a v1 "unlimited" sentinel) counts as no limit.

**Sizing an explicit value:** 70-80% of the process's real memory limit (`ulimit -m`, container `--memory`), leaving headroom for allocator overhead + non-mununu memory. Sizing too tight causes spurious abstentions on properties that would have decided; sizing too loose lets the process abort before the ceiling fires.

**Coarse granularity.** The check fires BETWEEN checkpoints (per property + per escalation step). It does NOT catch an allocation that fails within a single BDD blast between checkpoints — a single property's blowup can still crash the process. The ceiling is a graceful-degradation lever for the multi-property `sv verify-auto` lane, not an absolute crash guarantee.

**Complementary to `--pin`.** The bit cap counts kept cone bits AFTER COI and AFTER pinning, so `--pin SIG=V` shrinks the real problem and often keeps a property under the memory ceiling that would otherwise trip it. `@mununu_predicate` hints do NOT — they seed cube dimensions, and an alternating νμ formula is decided by the exact engine which does not use them.

### Handing over a reproducer: `MUNUNU_SHADOW_BTOR2_DUMP` (mununu#552)

> Source of truth: [`dump_prepared_model`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L6970) — surface: (CLI+API, env var)

`MUNUNU_KEEP_YOSYS_TMP=1` and `sv emit-btor2-per-module` give you the **pre-shadow** lift. They do
not give you the model the engine ran, and for a `$past`-bearing property that is exactly where
the two diverge — the shadow chain is the part that widens the cone. Reproducing mununu#543
in-house meant hand-rebuilding the augmented model from a guessed base list, which could never
settle whether the reconstruction matched the real lift. That cost two definite answers.

```bash
MUNUNU_SHADOW_BTOR2_DUMP=/tmp/repro.btor2 mununu sv verify-auto design.sv --reset rst_ni=low
```

One file, written once per run, carrying both halves of a reproducer: the BTOR2 **and** every
property's mu-formula as BTOR2 comments — including the `<base>__past` shadow atoms and
`<base>__bits<hi>_<lo>` slice atoms, which are the names a reader otherwise cannot reconstruct.
The header is all `;` comments, so the file still parses as BTOR2 and can be fed straight to
`btor2 verify`.

**It states what it omits.** The inputs-in-the-state lift (mununu#656: a sampled state cell per
primary input the property's atoms reach, the input renamed `name$next`) runs *later* and
*per-property* inside the engine, so it is not in the dump, and the header says so. A dump that
silently dropped a rewrite would be the trap this exists to close. (Until mununu#677 the omitted
rewrite was the antecedent shadow synthesis, since removed.)

Diagnostic only, like the breadcrumb above: a write failure warns once and can never change a
verdict.

### Crash-survivable partial verdicts: `MUNUNU_VERIFY_AUTO_PARTIAL_JSON` (mununu#504 C7)

> Source of truth: [`adapter::partial_json::Breadcrumb`](../crates/mununu-core/src/adapter/partial_json.rs) — surface: (CLI+API+UI, env var — process-global)

It is read inside `verify_auto` itself, so it applies to **any** process running a verification — the CLI, and equally the API server, which can be OOM-killed mid-request and would otherwise return nothing for properties it had already decided.

The memory ceiling above degrades gracefully when mununu can observe its own trouble. It cannot help when the process is killed from **outside** — the kernel OOM killer, a CI step timeout, `docker stop`. `SIGKILL` runs no Rust code: no destructor, no panic handler, no report. A lane that verified 24 of 25 properties then reports nothing at all.

Point `MUNUNU_VERIFY_AUTO_PARTIAL_JSON` at a path and `sv verify-auto` appends one JSON object per property, flushing after every write. The record is written at the **top of the NEXT property's iteration** — flushing before the dangerous work is what makes the breadcrumb survive a death mid-property — **so the property that killed the process is the first one ABSENT from the file, not the last one present** (mununu#549):

```bash
MUNUNU_VERIFY_AUTO_PARTIAL_JSON=/tmp/verdicts.ndjson mununu sv verify-auto design.sv --reset rst_ni=low
```

```json
{"index":0,"property":"fifo_sva_0","outcome":"holds","phase":"main"}
{"index":1,"property":"fifo_sva_1","outcome":"unknown","phase":"main"}
{"index":1,"property":"fifo_sva_1","outcome":"holds","phase":"escalated"}
```

**Read the LAST record per `property`** (the JSON field is `property`; the Rust parameter is `name`, which is not what you grep for). A verdict can change after the main loop — the ⊥ re-plan pass may turn an `unknown` into a definite verdict, and appends a second record with `"phase":"escalated"`. Only properties that actually moved get a second record. Under the default portfolio (2026-10-19, mununu#733): every member appends its own records, a later member writes `unknown` (`bottom_reason: not-attempted`) for a row an earlier member decided, and the planner ends the file with one `"phase":"merged"` record per property — the verdict that ships. A reader that stops at the last `main` record will read `unknown` for decided rows.

**It is a diagnostic, never a gate.** An unwritable path, a full disk, or a serialization problem is swallowed after a single warning; a breadcrumb must not be able to fail a verification run, which would trade a recoverable crash for an unconditional one.

**One path, one run.** The file is truncated on open, so a process that calls `verify_auto` more than once — the API server across requests, `sv mutate`'s baseline-then-mutant pair — reuses the path and the last opener wins. Use a distinct path per run when that matters.

**Not a substitute for the report.** It carries verdicts only — no counterexamples, notes, or seeded predicates — with one exception (mununu#1222): when `MUNUNU_ISOLATE_ENGINES` is set and the child process cannot be set up for a property, a record with `"phase":"isolation-unavailable"`, `"outcome":"unknown"` and a `"note"` that gives the reason is written **before** that property's engine starts in process, because a crash of that engine would end the run and the report with it. The property's verdict record follows it when the engine finishes. A run that finishes normally still emits the full report, and consumers should prefer it. This is for the run that does not get to finish.

**Every record names its build** (roadmap J3, 2026-11): `"build": "<commit sha>"` (`-dirty` appended when the tree was not clean) is the identity of the binary that wrote the record — `mununu --version`'s commit — omitted when the binary has none. It is what the resume below checks. Since mununu#933 every record also names its **run**, `"run": "<16 hex digits>"`: a stable hash of the run's inputs (every source's name and content, the files its include directories reach, the top, the lift options and every option that can change a verdict, `resume::run_fingerprint`).

### Estimating a run before running it: `--plan-only` (roadmap J2)

> Source of truth: [`RoutingRationale::estimate`](../crates/mununu-core/src/routing.rs#L129) + [`plan_auto`](../crates/mununu-core/src/planner/entry.rs#L211) — surface: (CLI+API: `sv verify-auto --plan-only [--json]` · `POST /api/v1/sv/plan`)

`sv verify-auto --plan-only` lifts the design and runs the planner, and **no engine**: it prints,
per property, a **time band** (`seconds` < 10 s, `minutes` < 10 min, `hour`, `wall`), a
**memory class** (`small`: no exact BDD work; `medium`: within the default arena; `large`: the
arena may overflow or the cap ladder runs), a **confidence**, and the **basis** — the row of the
measured table it came from, with that row's evidence. It costs the lift alone and exits 0. The API
takes the same request body as `POST /api/v1/sv/verify-auto` at `POST /api/v1/sv/plan`; the CLI's
`--json` prints the same document (`sv-plan-response.schema.json`). Every normal run's report
carries the same `estimate` under each row's `routing`, beside the measured `wall_ms`, so a run
checks its own plan.

```bash
mununu sv verify-auto design.sv --reset rst_ni=low --source design_sva.sv --top design --plan-only
mununu sv verify-auto design.sv --reset rst_ni=low --plan-only --json | jq '.bands'      # {"minutes": 18, "seconds": 49}
```

**The table is keyed by static shape, and measured.** Width does not predict cost (EXP-0031); the
features are read off each property's cone and formula without solving — multipliers / dividers,
memories, inputs, fixpoint alternation, constancy, register-versus-register comparisons — beside
the class, cone width vs the cap, and the widest in-cone counter of at least 12 bits (any register
that steps itself, by a constant or by an input; a narrower counter is a few thousand fixpoint
steps at most and does not count, mununu#929). The cells
were fitted and checked on one host's data (the second e2e machine, 2026-11-08/09): on the full
OpenTitan `edn` IP the table places **65 of 67** rows in their measured band and predicts no
`seconds` row that ran over 10 minutes. The first end-to-end `--plan-only` run scored 42 of 67:
the multiplier cell fired on 39 over-cap rows, where the reach portfolio (SAT-based) decides and a
multiplier is no wall (23 of them ran 1.3–7.4 s). That cell now applies in the cap only, where the
exact BDD engine runs — the end-to-end counterfactual is 65 of 67 (in-sample: those rows motivated
the fix). **Out of sample**, on the 18-design differential corpus re-measured one design at a time:
**186 of 210** rows in band (88.6 %), none predicted `seconds` over 10 minutes. It found the same
mechanism mismatch in the alternation cell (over-cap recoverability ladders cost minutes; in the cap
the exact engine decides alternating rows in 1 s or less, 0 of 19 hit), now applied over the cap
only. The remaining under-estimates were four `prim_count` rows inside `prim_esc_receiver` (up to
163 s, estimated `seconds`): the planner's counter detector was the strict one the counter
abstraction uses, which refuses a counter stepped by an input or compared against its twin. With
a detector for any self-stepping register of at least 12 bits (mununu#929), re-planned against the
same measured walls, the corpus scores **201 of 210 with no under-estimate left**, and edn stays at
65 of 67. Counting every self-stepping register instead scored 158 of 210: 2–6-bit FIFO pointers
and FSM counters sat on 54 rows that all decided in under 0.3 s. The nine misses are all
over-estimates: eight `prim_count` siblings of the slow rows with identical static facts (54 ms —
the verdict-dependent depth no static feature sees) and the single in-cap multiplier row. No row
between 7 and 21 bits has been measured, so the 12-bit cut inside that gap is reasoned (a `W`-bit
counter bounds the fixpoint at about `2^W` preimage steps), not fitted.

**What it cannot see, and says.** On an in-cap row decided by the exact engine with an in-cone
counter, the wall follows the *verdict's* fixpoint depth: the bit-cap probes `fsm-timeout` (holds,
0.3 s) and `fsm-timeout-stuck` (violated, 108.6 s) have the same shape and width. No static feature
separates them, so that cell says `minutes` with `low` confidence: size for the top of the band,
never the bottom. Out of sample, the probes are mostly over-predicted, which is the safe direction.
A property whose cone width could not be established (a memory-only cone, mununu#577) has no
estimate rather than a guessed one, and says why: `no_estimate_reason` on the plan row and on the
report row names one of three causes — the model or the formula did not parse for the planner, or
the width is unknown (mununu#941). **The plan honours the run's row selection** (mununu#939): a row
a `--resume-from` breadcrumb decided, one in the skip set, or one `MUNUNU_VERIFY_AUTO_ONLY_ROWS`
leaves out is still listed — the run reports it, as not attempted — but carries `not_run` with the
reason and counts under `not_run` in `bands`, not in a time band. A breadcrumb the run would refuse
fails the plan the same way. The estimate is a scheduler hint; nothing reads it on a verdict path.

### Resuming a killed run: `--resume-from` (roadmap J3)

> Source of truth: [`adapter::resume::parse_breadcrumb`](../crates/mununu-core/src/adapter/resume.rs) — surface: (CLI+API: `sv verify-auto --resume-from FILE` · `POST /api/v1/sv/verify-auto` `resume_from`)

The breadcrumb is also the next run's input. `--resume-from FILE` reads it back, takes the **last record per property**, and every property whose last record is a definite verdict (`holds` / `violated`) is **not re-run**: the row carries that verdict with `decided_by: "resumed"` and `resumed_from: "<build tag>"` in `--json`, and a `resumed: from the breadcrumb of build …` line in the transcript. Every other row — `unknown`, `skipped`, absent from the file — runs as usual. The API takes the file's **content** in `resume_from` (the server has no access to the client's disk).

```bash
MUNUNU_VERIFY_AUTO_PARTIAL_JSON=verdicts.ndjson mununu sv verify-auto design.sv --reset rst_ni=low   # killed at property 18 of 25
mununu sv verify-auto design.sv --reset rst_ni=low --resume-from verdicts.ndjson --json \
  | jq -r '.properties[] | "\(.name) \(.outcome) \(.resumed_from // "fresh")"'
```

**Refused, not warned.** A breadcrumb written by **another build** of mununu is refused outright — exit `1` on the CLI, `400` on the API — and so are a record without a `build` (an older binary) and a binary without an identity (built without git and without `MUNUNU_BUILD_SHA`): a verdict is a fact about one engine (mununu#715: `--version` stayed `0.4.0` for a month while verdicts changed), and an equality that cannot be checked is not one. The message names the fix. Two dirty builds of the same commit compare equal; the identity cannot tell them apart. **A breadcrumb from another run is refused the same way** (mununu#933): a record whose `run` differs from this run's — another design, an edited source, another top, another pin or option — or that has no `run` at all. Without that check a breadcrumb from one design carried `holds` / `violated` onto every same-named row of another (default names like `ann_guarantee_0` repeat). Only the options that choose which rows run (`--resume-from` itself, the skip and only-rows selections) are outside the hash, so resuming the exact command that was killed matches. The files reached through include directories are hashed by path and content (mununu#1146), so an edited header is another run. Not covered: the `MUNUNU_*` budgets (which can turn a verdict into `unknown`, never flip one).

**Not resumed either:** a property whose records disagree (one portfolio member wrote `holds`, another `violated`). The merge would have raised its engine-contradiction alarm; resuming either side would hide it, so the row is re-run and named in the `resumed-from-breadcrumb` note, which also lists every carried row and every breadcrumb row this design no longer has.

**What a resumed row does not carry.** The breadcrumb holds verdicts only. A resumed row has no counterexample, no vacuity finding, no seeded predicates and no `wall_ms`; its `detail` reads `resumed from the breadcrumb of build …`, and the planner's `plan-accuracy` tally leaves it out (no engine ran). For the trace of a resumed `violated` row, run without `--resume-from`.

**Same file in and out.** The CLI reads `--resume-from` before the run opens its own breadcrumb (which truncates), so the two may name the same path; after the run the file holds this run's records plus one `"phase": "resumed"` record per carried row, so it can be resumed from again.

### Pinning a config input: `--pin`

> Source of truth: [`partition_config_pins`](../crates/mununu-core/src/adapter/slang/verify_auto.rs#L1487) — surface: (CLI+API+UI)

`--pin SIGNAL=VALUE` (API `pins: [...]`) pins a primary input to
a decimal constant and substitutes it into every formula atom, scoping the verdicts
to that value (a `config-concretization` note lists the applied pins). A pin that
mununu **cannot apply** is a hard **error**, never a silent drop that would verify a
different question than the one asked: a non-decimal value (`rst_n=0x1` — decimal
`u64` only) is rejected at parse; a `SIGNAL` that is not a primary input of the
lifted model (misspelled, or a state/output/optimized-away name) is rejected against
the model's real inputs. Every applied pin is echoed in the `config-concretization`
note. A pin is a tie, not a reset declaration: it writes no start state (declare a
reset with `--reset`, API `resets`).

### SVA `|=>` with input-derived antecedents: inputs in the state

> Source of truth: [`input_state::lift_atom_inputs`](../crates/mununu-core/src/adapter/btor2/input_state.rs) — surface: (CLI+API+UI, engine-internal, no user flag required)

SVA `A |=> C` whose antecedent `A` reads primary inputs — directly or through a
combinational chain (`req = ready && !done_q && …`, `mem_rvalid_mine = mem_rvalid && …`,
address decoders, enable stacks) — is the common shape in real RTL. The exact-symbolic
engine's states are register valuations, so such an atom has no value *at a state*; the
engine used to refuse it. Since mununu#656 the property is decided over the product
`(s, i)`: every primary input the atoms reach becomes a sampled state cell carrying the
input's name, every reader of the input is redirected to it, and the input line becomes
the free next-cycle choice `name$next`. The antecedent reads the same sampled value the
transition consumes, and `[] C` reads the next state — exactly the SVA sampling
semantics. Definite verdicts transfer at every alternation depth (nothing is abstracted).
`--no-input-state` / API `input_state: false` / `MUNUNU_NO_INPUT_STATE` restore the
refusal (a definite `Skipped` naming the input).

**History (mununu#476 → mununu#677).** From 2026-08 to 2026-10-14 this shape went through
an *antecedent shadow synthesis*: a register sampling `A`, the atom renamed to it. The
implementation kept the `[] C` after the rename, which checks the consequent one cycle
late (`A@N → C@N+2`); invisible on a sticky consequent (`done_q |=> done_q`), it refuted
every one-shot one (monono `dram_preload`: `waddr_q == 0 |=> waddr_q == 1`), and was masked
until the lift removed the refusal that had routed those properties to the cube engine.
The shadow is removed; its switches (`--no-antecedent-shadow`, API `no_antecedent_shadow`) were
removed in 0.5, and `MUNUNU_NO_ANTECEDENT_SHADOW` is read by nothing. Design note kept as history:
[`docs/design/antecedent-shadow-synthesis.md`](design/antecedent-shadow-synthesis.md).

**Still refused by both:** an antecedent whose cone reaches an *anonymous* input (a
black-boxed submodule output, an undriven net) — a verdict over it would read a chaotic
stub.

**A cut net is an input in all but its keyword (mununu#1062, #1086).** A `state` with no
`next` line — what `--cutpoint` and a `(* blackbox *)` output leave behind — is free at every
step, so when a property atom's cone reaches one it is sampled exactly like a primary input:
the lift gives it `next = name$next`, a fresh free choice, and the atom and the transition
read one value per cycle. A cut net nothing names (no symbol, no alias) is sampled under the
name the engine gives every symbol-less cell, `state_<nid>` — it used to be skipped, and the
engine read one value of it in the atom and another in the step, a verdict that was neither
reading of the design. With the lift opted out such an atom is refused (the `--no-input-state`
message names the cell and says what it is). A design that already names another cell
`state_<nid>` keeps the anonymous cell unsampled, said on the log.

---

## Driving it from an external agent (e.g. an agent writing RTL)

> Concept: integrating mununu's HTTP API into an automated design/verify loop.

An external tool — including an LLM agent generating RTL — can `POST` a generated
module to `/api/v1/sv/verify-auto` and get back per-property verdicts to gate or
repair its output. Start the server with:

```bash
mununu server --addr 127.0.0.1:8080   # built with --features api
```

Three caveats are load-bearing; plan for them.

### 1. The server host needs the SV toolchain

> Source of truth: [`locate_yosys`](../crates/mununu-core/src/adapter/yosys/mod.rs#L3750) + [`read_slang_hint`](../crates/mununu-core/src/adapter/yosys/mod.rs#L3863) — surface: (CLI+API+UI)

`sv verify-auto` shells out to **slang** (elaboration + SVA) and **Yosys** with
yosys-slang's `read_slang` (SV → BTOR2 — built into yosys ≥ 0.71 and the pinned
image; `MUNUNU_YOSYS_SLANG_PLUGIN` loads a plugin with `-m` on a yosys that lacks
it). These are **not bundled** — mununu discovers each via a `locate_*` helper (a
`MUNUNU_<TOOL>_PATH` env var, then `$PATH`) and returns a **structured error** if one
is missing, rather than crashing. A yosys without `read_slang` (Homebrew's 0.59, say)
lifts **no** SystemVerilog at all: the error names the fix (yosys ≥ 0.71 or
`MUNUNU_YOSYS_SLANG_PLUGIN`). Run the API on a host that has them installed (the
pinned `docker/Dockerfile.sva` image is the supported environment). See
[`external-tools.md`](external-tools.md).

**Net-type normalization (lift widening).** A net-type qualifier on a *port* header
(`input tri0 baud8x`) is rejected by both yosys's reader (a parse error) and slang's
lowering (`net type 'tri0' unsupported`) — the pull / wired-resolution of
`tri0`/`tri1`/`wand`/`wor`/… is a strength-resolution (simulation) concept a word-level
backend does not model. mununu strips such a qualifier on **port** declarations before
staging the source, so the design parses: a port net type only governs that port's
*external* resolution, so for isolated single-module verification an input is havoc'd and
an output is driven internally — dropping it is **sound** (exact for inputs). **Internal**
net-type declarations are left untouched (their pull / resolution semantics matter).

> Source of truth: [`strip_port_net_types`](../crates/mununu-core/src/adapter/yosys/mod.rs#L364) — surface: (CLI+API+UI)

**The front end is yosys-slang's `read_slang` — the only one (N1, 2026-11-04).** A complete
SystemVerilog front end: module-header `import pkg::*;`, packages, interfaces, a bounded `while`
loop in an `always @*` block — everything yosys's native `read_verilog` used to reject (and
black-box) lifts. It reads the RTL **only** (`--ignore-assertions`: concurrent SVA is extracted
separately by slang and translated by mununu; an *immediate* `assert` inside a procedural block
is not lifted — without the flag yosys-slang refuses any temporal property as "unsupported SVA
feature" and has no finer switch, and sv2v dropped immediate assertions too, so no default path
ever lifted them) and names named registers/ports `instance.signal`, so cutpoints /
`--pin` / atoms resolve by name. `read_slang` is built into yosys ≥ 0.71 and the pinned
`mununu-sva` image (oss-cad-suite 2026-12-10, yosys 0.71); set `MUNUNU_YOSYS_SLANG_PLUGIN` to a
yosys-slang plugin only on a yosys without it (then yosys is started with `-m <plugin>`). A yosys
with neither lifts no SystemVerilog: the error names the fix. There is no second front end to fall
back to and no `--frontend` / `lift.frontend` to choose one (removed 2026-11-04 with the
`read_verilog` + sv2v path, which survives only as the dev-only differential oracle of
`test_support` builds — two lifts of one source, the verdicts compared). One front end means the
mununu#464/#465 class — two lifts modelling a *partial* register write (`q[hi:lo] <= d` /
`q[idx] <= d`) differently, so a silent choice between them was green about a different question —
is gone by construction; the partial-write refusal stands on its own, and writing the register whole
is the route that works. `diagnostics.frontend` still names the reader (`"yosys-slang (read_slang)"`)
as provenance.

**Two things sv-elab needs that `read_verilog` did not (measured 2026-11-04).** (1) **Every
instantiated module needs a definition.** `read_verilog` lifted an instantiation with no definition
silently, in two shapes: a known flop primitive (`prim_flop`, which holds `prim_count`'s counters;
`prim_sparse_fsm_flop`, which *is* the FSM state register in the non-simulation branch of
`PRIM_FLOP_SPARSE_FSM`) got `verify-auto`'s behavioural stub after the first lift reported it cut
(`--no-auto-stub-flops` turns that off); any other missing module left its cell undefined, and
yosys's BTOR backend made the cell's outputs anonymous undriven inputs — the module named in
`diagnostics.blackboxed_modules`, a VIOLATED over them withheld (`violation-over-free-leaves`,
above). sv-elab refuses the instantiation (`error: unknown module 'prim_flop'`; its
`--ignore-unknown-modules` is retired upstream). The known flop primitives are still stubbed
automatically — the names now come from the failed lift's log. For any other module the lift
error names it and the stub to write, an **empty module with the missing module's ports**, in two
forms. Marked `(* mununu_missing_module *)` it stands in for the missing module exactly as before:
the read keeps it as a black box (`--empty-blackboxes`), the hierarchy snapshot names it in
`blackboxed_modules`, and the lift deletes the module again before writing the BTOR2, so the cell
is undefined and its outputs are the same anonymous free inputs (measured: two anonymous inputs,
no next-less state — `read_verilog`'s shape to the byte). Unmarked, or `(* blackbox *)`, it is a
deliberate cut: `cutpoint -blackbox` frees its outputs as next-less states and a VIOLATED keeps its
verdict under the `blackbox-cut` caveat. No SystemVerilog construct gives the undriven shape under
sv-elab on its own — an empty module without the flag, or an `'x` assignment, reads constant zero,
an unsound pin — which is why the flag and the attribute exist. (2) **sv-elab predefines
`SYNTHESIS` and `YOSYS`.** OpenTitan's
`prim_assert.sv` therefore takes its `SYNTHESIS` branch and includes `prim_assert_dummy_macros.svh`
and `prim_flop_macros.sv`: stage both next to it (a lift staged for sv2v's branch — the standard
macros only — fails with `unknown macro '\`ASSERT'`). Both facts were invisible while `yosys -q`
kept sv-elab's diagnostics off the console; the driver now keeps yosys's full log (`-l`) beside the
BTOR2 and puts its `error:` lines into the lift error.

**The BTOR backend's "topological loop".** yosys's `write_btor` walks the netlist cell by cell and can
report `Found topological loop while processing cell $N` on a design `check` finds loop-free: yosys-slang
emits thousands of `$buf` cells, and a wide buffer chained bit-wise through another wide cell reads as a
cycle at cell granularity (OpenTitan `csrng`, 2026-10-22: 4,035 `$buf` cells, the loop through the command
arbiter's grant vector). On exactly that error the lift reruns its script
once, with every named net marked `keep` and then `opt_clean` before `write_btor`. The pass folds the
buffers into connections and drops only cells that reach no named net and no output port, which the
backend does not write either, so the model has the same registers and the verdicts are over the same
design. The lift reports the retry as the `lift-retry` note (`sv verify-auto`: in `notes`, with
`diagnostics.lift_retry`; every other `sv` verb that lifts: in `lift_notes`, since mununu#1189). Before
2026-11-23 the retry ran a bare `opt_clean`, which also dropped every register that no output port reads
(mununu#1229). Any other yosys error is not retried, and a lift that succeeds on the first run
is unchanged, unless the plugin is older than 2026-10-29 and dropped a register that only its
asynchronous reset writes: then the design is lifted again with the hold of that register written
out, and the same note names it (mununu#1553).

> Source of truth: [`plan_lift`](../crates/mununu-core/src/adapter/yosys/mod.rs#L830) + [`slang_plugin_arg`](../crates/mununu-core/src/adapter/yosys/mod.rs#L3803) — surface: (CLI+API+UI)
> Source of truth: [`SvFrontend::lift_label`](../crates/mununu-core/src/adapter/yosys/mod.rs#L92) (the `diagnostics.frontend` provenance string) — surface: (CLI+API+UI)

### 2. Properties come from the module's own assertions

> Source of truth: [`verify_auto`](../crates/mununu-core/src/planner/entry.rs#L125) — surface: (CLI+API+UI)

`sv verify-auto` checks the SVA the design *carries*. An agent that emits RTL **with**
`assert property` statements gets those checked automatically. Properties the design does not
carry are added with **templates** — `--template rtl_response --template-arg 'TRIGGER=req == 1'
--template-arg 'RESPONSE=gnt == 1'` (API `templates: [{template, args}]`; the `rtl_*` catalog and
its readings are in [`wiki/Property-Templates.md`](../wiki/Property-Templates.md) §"On RTL"), each
reported as a row labelled `tmpl.<instance>` — or with an **SV-direct verb**, which lifts the
module *and* decides one property in one call:

> Source of truth: [`sv_verify::sv_verify_recoverability_explained`](../crates/mununu-core/src/adapter/sv_verify.rs#L344) — surface: (CLI+API+UI)

```bash
mununu sv verify-recoverability my_module.sv --reset rst_ni=low --target "state_q == 3"
mununu sv verify-liveness      my_module.sv --request "req == 1" --grant "grant == 1"
```

Same over HTTP: `POST /api/v1/sv/verify-liveness` ·
`/sv/verify-recoverability`. These let the agent name *any* property — including the
branching ones (recoverability) SVA cannot state at all — against raw SV, no BTOR2
round-trip. (The two-step `sv emit-btor2-per-module` → `btor2 verify-*` path still
works when you want the intermediate BTOR2.)

### 3. Coverage is a fragment, and verdicts are honest

> Source of truth: [`property_body_as`](../crates/mununu-core/src/adapter/slang/translate.rs#L2280) + [`bool_expr`](../crates/mununu-core/src/adapter/slang/translate.rs#L3100) (the translator `sv verify-auto` runs; the executable table `the_shipped_fragment_truth_table` in the same file has one row per supported and per rejected form, against the real slang 11.0.448 shapes in `adapter/slang/testdata/sva_fragment_forms.{sv,ast.json}`) — surface: (CLI+API)

The SVA translator supports a defined fragment; assertions outside it come back in the `unsupported`
list **with a reason**, never dropped. Since 2026-10-14 the fragment is an executable table in the
repo, so the lists below cannot drift from the code without a red test.

| form | lowering | since |
|---|---|---|
| `assert property (b)`, `a \|-> b`, `a \|=> b` | `AG b`, `AG(a → b)`, `AG(a → AX b)` | XL.1 |
| consequents `##k`, `##[m:n]`, `b[*n]`, bounded `##` chains (`a \|-> b ##1 c ##2 d`) | nested `[]` — `a \|-> ##2 b` → `AG(a → AX² b)`; the range form is "b within [m,n]" | XL.4 / XL.5 |
| **fixed-delay sequence antecedents** `(a ##1 b) \|-> c`, `a[*n] \|-> c` | `AG(a → AX(b → c))` | XL.5 |
| **ranged antecedents** `(a ##[m:n] b) \|-> c`, `a[*m:n] \|-> c`, `a[*2] ##1 b \|-> c` | the consequent at **every** match end (IEEE 1800-2017 §16.12.7), a conjunction over the alternatives in negation-normal form; ≤ 64 alternatives, ≤ 64 cycles | 2026-10-15 |
| `$past(x[, k])` any k ≥ 1, `$stable`, `$changed`, `$rose`, `$fell` | shadow registers `x__past`, `x__pastk` (added flops, exact) | XL.3 |
| `$onehot` / `$onehot0` (≤ 32-bit), `x inside {v, [lo:hi], …}` (≤ 64 values) | value-set disjunctions over the comparison fragment | #204, XL.6 |
| `sig[hi:lo]` slices, reductions `\|x` `&x`, `reg OP reg`, `reg == $past(reg) + k` | minted slice signals; relational / addend atoms | #565, XL.1c, H.D/H.G |
| enum members, `parameter` / `localparam` references | the elaborated integer | XL.6b, #632 |
| `disable iff (r)` | a guard at every cycle of the attempt: `(r \|\| body)` for an `assert` / `assume`, `(!r && body)` for a `cover`. Never the source of a pin: the run holds the declared resets (`--reset`) and infers none, and a disable that reads one shows its value (`true` / `false`) in the reported formula | XL.1c, mununu#1339 |
| `default disable iff (r);` | the same, for every concurrent assertion of the declaring scope and of the generate blocks nested in it that has no `disable iff` of its own (IEEE 1800-2017 §16.15); a nested scope's own default replaces it, and it does not reach into an instantiated module | mununu#1281 |
| constant bit-select `sig[k]` (packed vector, typedef or packed struct) | the 1-bit slice, bare in boolean position; `$rose` / `$fell` / `$stable` / `$changed` over a bit or a slice | 2026-10-15 |
| `$isunknown(x)` | `false` — the model is 2-state; the property carries a **`two-state-fold`** note | 2026-10-15 |
| `e throughout S` (`S` bounded) | `S` with `e` at every cycle of its match, gap cycles and the match end included | 2026-10-15 |
| `$countones(x) op k` (x a signal, output port or `[hi:lo]` slice, ≤ 64 bits) | a minted combinational count `x__popcount` (one slice, zero-extension and adder per bit) | 2026-10-15 |
| `s_eventually b`, `a \|-> s_eventually b` | `AG AF b`, `AG(a → AF b)` — liveness; the exact engine decides it, the liveness-to-safety rescue carries it past the exact engine's reach | 2026-10-15 |
| `a \|-> ##[m:$] b`, `strong(##[m:$] b)` | `AG(a → AXᵐ AF b)`; an unmarked one carries a **`strong-sequence-reading`** note | 2026-10-15 |
| `a \|-> b[*n:$]` (the whole consequent, n ≥ 1) | `b[*n]` — its first match, exact | 2026-10-15 |
| `s_eventually [m:n] b`, `eventually [m:n] b`, `nexttime p`, `always p` | `b` within `[m, n]`; `AX p`; `AG p` | 2026-10-15 |
| packed-struct members `s.f`, `s.f.g` (any member typedef'd or not) | the member's slice, first member most significant; bare in boolean position when 1-bit, `!= 0` otherwise; history calls shadow the whole struct | 2026-10-15 (OpenTitan Phase 1) |
| element of a multi-dimensional packed array (`cnt_q[1]` of `logic [1:0][W-1:0]`) | the element's W-bit slice | 2026-10-15 (OpenTitan Phase 1) |
| `a -> b`, `a <-> b`; `&`, `\|`, `^`, `~^`, `~` over **1-bit** operands | `!a \|\| b`, XNOR; the boolean connectives | 2026-10-15 (OpenTitan Phase 1) |
| constants slang folds (`{W{1'b1}}`, `W - 1`, a converted literal) | the folded value; an X/Z constant stays refused | 2026-10-15 (OpenTitan Phase 1) |
| a bare sequence as the whole property (`assert property (##1 a == b)`) | read as a consequent: it holds at a start iff it matches from there (IEEE 1800-2017 §16.12.2) | 2026-10-15 (OpenTitan Phase 1) |
| **expressions**: `+ - *` (≤ 32 bits), unary `-`, `& \| ^ ~^ ~` over vectors, `<< >> >>>`, `?:`, concatenation and constant replication, signed and unsigned comparisons, reductions (`^x` included), `$past(expr, k)`, `$stable` / `$changed` / `$rose` / `$fell` of an expression (`$rose` / `$fell` read its LSB), `$countones` / `$onehot` / `$onehot0` of an expression, a dynamic bit-select whose index cannot leave the range | one **minted** combinational node `mununu_x_<hash>` per expression, built from slang's own types and conversions; the formula reads it as an atom (`(mununu_x_… == 3)` against a constant, so the predicate cube keeps a dimension) | 2026-10-15 (OpenTitan Phase 2) |
| a call to a user function whose body is one `return` (OpenTitan's `min` / `max`) | inlined into the expression, arguments bound with assignment semantics | 2026-10-15 (OpenTitan Phase 3) |
| an assertion inside a sub-instance, at any depth (a module instantiated several times included; a logic-free checker module bound or instantiated into the design) | checked once **per instance**, over that instance's signals by their flattened names (`u_rx.state_q`) and with its own parameter values; an **input port** reads the expression connected to it, in the parent's scope; the property's `name` carries the instance path (`u_rx.u_dec.prim_diff_decode_sva_12`) | 2026-10-16 (mununu#709) |
| a hierarchical reference, `u_rx.state_q`, `u_core.u_fifo.gen_normal_fifo.u_cnt.err_o` — into any instance, however many times its module is instantiated, written directly or through a macro argument (OpenTitan's `ASSERT_PRIM_*_ERROR_TRIGGER_ALERT`) | that instance's flattened signal: the unit is preprocessed (`slang -E`) and the AST dumped with source positions, so the path is read as written and walked over the instance tree (generate blocks, `gen[i]` through the genvar, `$root.`) | 2026-10-16 (#709), any instance 2026-10-17 (mununu#722) |
| a member of an element of a packed array of structs (`edn_o[i].edn_ack`, `alert_tx_o[1].alert_p`) | the member's slice of the right element | 2026-10-17 (mununu#722) |
| `e throughout b[->1]` — a boolean held until and including the first `b` (OpenTitan's `EdnDataStable_A`: `$stable(bus) throughout (req \|\| !enable)[->1]`) | `nu Z. (e && (b \|\| [] Z))`, the weak reading: `e` forever if `b` never comes — not vacuous, `e` constrains every cycle; a bare `b[->1]` consequent, `[->n]` with n ≥ 2 and `[=n]` stay Tier-3b | 2026-10-18 |
| a property's **local variable** assigned once in the antecedent's match item and read in the consequent — OpenTitan's `ASSERT_FPV_LINEAR_FSM` (`(!$stable(s) & cond, init = $past(s)) \|-> (s != init) until !cond`, `init` of the state's enum type) | one implication per value of the variable's domain, `E == d` conjoined to the antecedent and `d` substituted in the consequent — the enum's members (rom_ctrl 7, keymgr 11) or `0..2^W` for a packed `logic [W-1:0]`, capped at 64 — plus, for an enum, the coverage implication `ante \|-> (E == d₁ \|\| … \|\| E == dₙ)` so a HOLDS never rests on the register leaving its encoding | 2026-10-23 |
| `p until q`, `p until_with q` (booleans) | `nu Z. ((q \|\| p) && (q \|\| [] Z))` / `nu Z. (p && (q \|\| [] Z))` — the weak readings, `p` forever if `q` never comes; several such blocks conjoined (one per enum member) are judged by one pending latch each in the bounded-chain monitor, so the reach portfolio decides them | 2026-10-23 |
| `p s_until q`, `p s_until_with q` (booleans) | `mu Z. (q \|\| (p && [] Z))` / `mu Z. (p && (q \|\| [] Z))` — the strong readings over every path; Mixed class, the exact engine only | 2026-10-23 |
| `P1 and P2` in property position | `(P1 && P2)` | 2026-10-23 |
| `disable iff ((0) !== '0)` — OpenTitan's `ASSERT(name, prop, clk, 0)`, a constant disable | no guard, no reset recorded (a constantly TRUE disable is refused: the property can never be checked) | 2026-10-23 |
| an assertion inside a `for` generate, or in an instance a `for` generate elaborates (`csrng_cmd_stage`, `prim_alert_sender`) | checked once per iteration; the iteration `gen[k]` is spelled **`gen$k`** in formulas, counterexamples and the model (`[` opens a box in the μ-calculus) — `g_ch$1.r`, `u_core.gen_cmd_stage$0.u_cmd_stage.state_q` | 2026-10-17 (mununu#713) |

Each definite verdict transfers exactly as in the plain `|=>` case — the lowerings add boxes,
flops and fixpoints, never an abstraction.

**Bit positions, not SV indices** (fixed 2026-10-15). yosys numbers a vector's bits from 0 at the
right-most declared index, whatever the range. A slice or bit-select is minted at those positions:
`x[11:8]` of `logic [15:8] x` is `x__bits3_0`, and `y[1]` of `logic [0:7] y` is `y__bits6_6`. Before
this fix the slice path used SV indices as positions, so a slice of a vector not declared `[N-1:0]`
either never bound (the property skipped) or read the wrong bits silently; a zero-based vector was
unaffected. A typedef is resolved through the AST; a packed struct is `[W-1:0]` by definition; an
enum-typed or otherwise opaque base declines rather than guess. In the same change
`$past(sig[7:0])` gained the shadow of `sig` it had never requested — such properties skipped.

**Unbounded sequences are read strongly.** IEEE 1800-2017 §16.12.2 makes a sequence in an `assert`
weak by default, and a weak `a |-> ##[1:$] b` is satisfied by every infinite trace: it can never
fail. mununu reads it as `a |-> s_eventually b`, what such an assertion is almost always written to
mean, and says so in a per-property `strong-sequence-reading` note. A VIOLATED is a path on which
`b` never arrives; under the weak reading the assertion would pass vacuously. Write `s_eventually`
or `strong(…)` to state the intent and drop the note; an explicit `weak(##[1:$] b)` is refused,
because it checks nothing.

**Immediate assertions are reported, not checked** (mununu#988, mununu#1001). The lift reads the
design with `read_slang --ignore-assertions`, and only concurrent assertions are extracted, so an
`assert (…)`, `assume (…)` or `cover (…)` inside an `always` block is neither checked nor applied.
The report says so. Immediate `assert` and `cover` statements are listed in a
`dropped-immediate-assertion` note. Each immediate `assume` is listed in `assumptions.unapplied`
and in a `dropped-immediate-assume` soundness note: the model allows what the assume excludes, so a
universal HOLDS transfers, a VIOLATED may break the assume, and an existential or branching HOLDS
does not. `sv extract-sva` lists them under `immediate_assertions`. Rewrite them as `assert property`
/ `assume property` / `cover property` to have them checked or applied.

> Source of truth: [`ImmediateAssertionSite`](../crates/mununu-core/src/adapter/slang/translate.rs) — surface: CLI+API

**Ranged antecedents are decided by the exact engine.** The lowering is ordinary nested-box
safety, and the default `portfolio-sequential` engine decides it — VIOLATED with a witness when a
later match end fails. With `--engine explicit` (the predicate cube alone) a HOLDS still decides,
but a violation at a nested match end can stay ⊥: the cube's may-relation cannot witness it and no
rescue lane reduces the shape. A semantic differential pins the lowering against a brute-force SVA
matcher on random periodic waveforms (`ranged_antecedent_lowering_agrees_with_a_brute_force_matcher`).

**Rejected, each with a named reason** (the second half of the same test): an unbounded gap
anywhere but before the last element (`##[1:$] b ##1 c` is `F(b ∧ X c)`, which the box lowering
would strengthen), `[*0…]`, unbounded antecedents (`##[m:$]` / `[*n:$]` before `|->` — unboundedly
many match ends), goto `[->n]` / non-consecutive `[=n]` (a sequence automaton); a nested
sub-sequence inside an antecedent, an antecedent past 64 alternatives, and `[*m:n]` as a consequent
or inside a consequent chain; `s_eventually` or `##[m:$]` over a sequence; a `cover` of an
eventuality, and a `cover` whose body joins two multi-cycle parts or negates one (a cover asks for
one run that shows the whole body; every other multi-cycle cover is read with each step as "some
next state", `mu X. ((a && <> b) || <> X)` for `cover property (a ##1 b)` — until mununu#1279 the
steps were the assert's "every next state", and such a cover could read unreachable on a design that
reaches it); ranged `nexttime [k]` / `always [m:n]`; `weak()` of an unbounded sequence;
`throughout` over an unbounded sequence; dynamic `sig[idx]` and the content `mem[i]` of an unpacked
array that is not a port (a memory); a named `sequence` with local variables, a recursive `property`, and
a property local variable outside the one expanded shape (assigned twice, assigned from another local,
read in the antecedent, assigned inside a `##` chain antecedent, or of a type that is not an enum or a
packed vector of at most 6 bits); the `until` family over a sequence operand; indexed
part-selects `x[i +: w]` (#565); `$countones` past 64 bits; `/ % **` and a multiplication wider
than 32 bits; a dynamic select whose index can leave the declared range (SV reads X there, and the
model has no X); an X/Z constant; a function body other than one `return`; `>>>` of a signed
operand in an unsigned context (the standard fills with 0, Verilator / iverilog / yosys with the
sign — the design's lift follows the tools, so neither reading is assumed). Goto / `[=n]` /
unbounded antecedents / PSL stay out.

**Since 2026-10-21 these translate** (`assertion_rewrite`): an instance of a named `sequence` or
`property` (`##1 PingSigInt_S |-> …` — slang binds the actuals, the body is inlined); a sequence `or`
in an antecedent (`S1 or S2 |-> C` is checked as `S1 |-> C` and `S2 |-> C`); and an element of an
unpacked **port** — `data_i[3]` is the slice sv2v flattens it to (the range's left bound at the top:
`logic [3:0] data_i [8]` puts `data_i[0]` at bits 31:28), and `data_o == data_i[idx_o]` is checked
per element (`idx_o != k || data_o == data_i[k]` for every `k`) when every value of `idx_o` is an
index.

**The expression compiler** (`adapter/slang/expr_ir.rs`, emitted by
`adapter/btor2/minted_expr.rs`) takes over where the atom lowering refuses. It follows slang's
per-node `type` and every `Conversion` — inside an expression an operand is extended by the
expression's signedness (a signed `s` in an unsigned comparison is zero-extended), a function
argument by its own — and refuses on any width it would have to guess. `$past(e)` reads every
signal of `e` from its shadow. Three checks pin it: the BTOR2 it emits against a reference
evaluator on every valuation of random expressions; the minted IR of real slang JSON (prim_count's
`min` / `max` checks) against hand-computed values; and an **independent elaborator** —
`e2e_minted_expressions_agree_with_yosys_elaboration` has the dev-only `read_verilog` + sv2v oracle (`test_support` builds) elaborate random expressions
into `assign r = E` while the assertion `r == E` is lowered by the compiler: every translated
assertion must HOLD.

**A `default disable iff` is read, a `disable iff` is never a pin, and a disable that is true
for the whole run is said** (fixed 2026-12-15, mununu#1281 and mununu#1339). slang reports `default disable iff (c);` as a declaration of its
scope, not inside the assertions it governs, and nothing read it: every assertion under one was
checked with no disable at all, so the default and the inline form of one condition could give
opposite verdicts. The two forms are now one property. A `disable iff (c)` whose condition is one
1-bit signal used to be taken for a reset: the guard was dropped from the formula and the signal
pinned, for the whole run, at the value that enables the property. For a signal that is no reset
(`disable iff (flush_i)`) that removed every run on which it rises, and a HOLDS was a statement
about fewer runs than the property asks about. A `disable iff` is now always a guard at every
cycle, whatever its condition, and it selects no reset. The reset follows the practice of the
established formal tools: **the user declares it** — `--reset rst_ni=low` (repeatable; API
`resets: ["rst_ni=low"]`), the level being the one at which the reset is active — and the run
starts from the state the declared resets leave and holds exactly those inactive. With no
declaration **nothing is inferred**, as in those tools: no input is held, whatever it is called,
so the reset is a free input like any other, and a register the design does not initialise starts
at any value (the `free-start-values` note lists them and names `--reset`). A property can then
be VIOLATED from a start state the design never has, or through a reset fired in mid-run; that
is the answer for the design with no reset set up, and declaring the reset is the set-up. The
older `--no-gate-reset` (API `gate_reset: false`) has nothing left to switch off: it is accepted
with no effect, and refused together with `--reset`. When a
disable is true at the held values (a wrong-polarity condition such as `disable iff (rst_ni)` on
an active-low reset, alone or inside a compound) it is true at every cycle of the run: the
property is never checked, and the report carries a **`disable-iff-never-enabled`** soundness
caveat listing the conditions; a HOLDS there says nothing about the design, and since mununu#1426
it is not reported: the row is `unknown` with `bottom_reason.kind = "never-checked-disable-iff"`
(§"A pass under a `disable iff` that is never false"). A `cover` under a disable is read as "some run reaches the body while
not disabled" (`!c && body`); it was read as "reaches the disable or the body", reached wherever
the disable was. The disable is asked at each cycle of the match, a gap included
(`a ##1 b ##2 c`; refused until mununu#1508).

**A kept `disable iff` voids the attempt at any of its cycles** (mununu#705, mununu#708, completed
by mununu#1508).
> Source of truth: [`guard_with_disable`](../crates/mununu-core/src/adapter/slang/assume_guarantee.rs) — surface: (CLI+API)

IEEE 1800 §16.12 aborts an attempt when the condition is true at any cycle from its start to its
end, whether or not the property looks at a signal there. The guard is on what the attempt still
owes at each of its cycles: `disable iff (D) a |-> ##2 c` is `D || !a || [] (D || [] (D || c))`,
and a `cover` has the dual, `!D && …` with `<>`. The cycles are the ones of every form that is
translated: a delay, a ranged delay, a repetition, `|=>`, a sequence on either side, `throughout`,
the `until` family, `s_eventually`, `always`, `nexttime`. An attempt that starts in a disabled
cycle is aborted too, and an aborted match of an antecedent or of a cover is no match. An `assume`
is read the same way: an attempt the disable aborts restricts nothing.

Until mununu#1508 the guard was at the start and at the cycles at which the body reads a signal, so
a cycle at which the attempt only waits did not look at `D`: a pipeline with
`disable iff (!rst_n || flush) vld |-> ##2 v2`, flushed in the middle, was `violated`.

**An assertion in a sub-instance reads that instance's signals** (fixed 2026-10-16, mununu#709).
> Source of truth: [`scope_refs`](../crates/mununu-core/src/adapter/slang/translate.rs#L1293) — surface: (CLI+API)

Before, it was checked against the TOP-level signal of the same name, or skipped when the top had
none — a wrong-signal check that could report a false HOLDS (`e2e_a_sub_instance_assertion_reads_its_own_signals`
is the reproducer). Each assertion is now collected once per instance (slang serialises a body
several instances share once; the walk visits it per instance, and skips the generate branches the
elaboration did not take), and every reference declared in that body is named with the instance
path, generate blocks included (`u_rx.u_dec.gen_no_async.diff_pq`) — except an input port, which
is the expression connected to it, read in the parent's scope: exact by definition, and the only
name a port of a logic-free checker module has once yosys flattens it away. Enum members and parameters fold
by their DECLARATION, not their name: `Width` is 6 in one module and 2 in another, and the former
name-keyed map gave every reference the first one's value. On the `prim_esc_rxtx` harness this turns
40 skipped sub-block assertions into checked ones.

**`for`-generate iterations are spelled `gen$k`** (2026-10-17, mununu#713).
> Source of truth: [`flat_name`](../crates/mununu-core/src/adapter/btor2/parser.rs#L1114) — surface: (CLI+API)

yosys names what a `for` generate elaborates `gen_cmd_stage[0].…`, and `[` opens a box in the
μ-calculus, so an atom could not name it: every assertion that read a signal of an iteration — its
own, or one in an instance the loop elaborates — was refused. Every constant index is now written
`$k`, in the translated formulas and in the lifted model's symbols alike (`MUNUNU_SHADOW_BTOR2_DUMP`
shows them so); property *names* keep the brackets (`g_sub[0].u_s.fg_sub_sva_4`), and `sv mutate`
accepts the bracketed register names `--list` prints. An input port connected to `a[j]` reads the
iteration's own bit (the genvar is folded first).

**A register is named only by a value-identical alias** (fixed 2026-10-16, mununu#711).
> Source of truth: [`collect_symbols`](../crates/mununu-core/src/adapter/btor2/parser.rs#L494) — surface: (CLI+API)

A flattened design's registers carry no symbol of their own; yosys names them through `uext … 0`
aliases. The naming pass used to forward any width-matched named node to a register in its fan-in —
a bit-swapped struct port (`esc_rx_o = {resp_p, resp_n}` over the flop `{resp_nq, resp_pq}`), an
inverted output (`out_n = ~q`), a register's own next-value function (`cnt_d`) — and every engine then
read the raw register for that name: a false HOLDS on `AG(out_n == 0)` is the reproducer
(`x711_an_inverted_alias_is_not_read_as_its_register`). A name now reaches a register only through a
`uext` / `sext` by 0, a passthrough output or the async-reset mux of a reset the run holds (its
condition is a constant in the model); any other named node is evaluated as itself.

**A register behind a reset the run did not declare** (mununu#1346). An asynchronous reset is lifted
as a mux on the register's value, `b = clr_n ? b_q : 0`. Declared, the reset is a constant and `b` is
`b_q`. Not declared, it is a free input, and `b` is read as that mux on every engine: 0 in every
cycle `clr_n` is low, whatever the register holds. Before this fix, declaring any *other* reset made
the readers take `b` for the bare register (a false HOLDS on `… && !clr_n |-> b == 3`,
`e2e_x1346_a_register_behind_an_undeclared_reset_is_read_through_its_mux`); a mux of the same shape
on any other free input (`o = bypass_i ? '0 : q`) was read the same way. Two things follow for such
a register: a counterexample lists no value for it (the row's `slice_status` names it), and the
register-facing verbs (`sv mutate --list`, `check-fsm`, a fault target) still address it as `b`.

**Comparison conversions are applied** (fixed 2026-10-15, mununu#702). The atom lowering compared
the operands with slang's conversions stripped: `r == 8'(s)` read the raw 4-bit `s` (its sign
extension dropped), and `x4 != 4'(20)` read `20` instead of the folded `4'd4` — both could report a
false HOLDS. A value-changing conversion (a sign extension or a truncation) now sends the comparison
to the expression compiler, and a literal is read after its conversions.
A slice or a `$countones` of an **output port** resolves to the port's driver (fixed 2026-10-15: a
slice of an output was never minted and its property skipped).

**`$past` of an output or a named net samples that net** (fixed 2026-10-15, mununu#696). The shadow
resolver used to walk an output's cone to the *nearest register* and shadow it, so `$past(o)` with
`o = q | 8` read `$past(q)`: `q == 5 |=> $past(o) == 5` reported HOLDS although `o` is 13 there. The
shadow now samples the output's driver; a plain wire to one register (`w = q`) still mirrors that
register, init included. A combinational source starts from zero at cycle 0, as a primary input's
shadow does ([`design/past-shadow-soundness.md`](design/past-shadow-soundness.md)).

**The liveness rescue's reach.** Every liveness shape the translator emits reduces to the
liveness-to-safety monitor, so it decides past the exact engine's reach and past a primary-input
atom the exact engine refuses: `AG(a → AF b)` (`a |-> s_eventually b`), `AG AF b`
(`s_eventually b`), and `AG(a → AXᵐ AF b)` (`a |=> s_eventually b`, `a |-> ##[m:$] b`), the last
through an m-latch delay line on the request — `a` held m cycles earlier on the path — which is
exactly equivalent. The request and the grant may be boolean combinations
(`(req && st == IDLE) |-> s_eventually done`): they compile through the same boolean compiler the
`|=>` safety monitor uses, with leaves resolving to a state cell, an output, a primary input or a
named internal net. An eventuality over a relational atom (`s_eventually (x == y)`) is the recorded
gap — the compiler binds register-vs-constant comparisons — so past the exact engine it stays ⊥
with a reason (`every_translator_liveness_shape_is_recognised_by_the_rescue`).

**Which comparison OPERANDS are accepted** (mununu#565). Until now this fragment was documented
only in the refusal message, so the boundary was discoverable only by hitting it — which is how a
consumer spent two SVA rewrites on it. A comparison operand may be:

| operand | example | notes |
|---|---|---|
| a signal | `state_q == IDLE` | register, output net, or primary input |
| an integer literal | `8'hA5`, `3'd2`, `'0` | either side; the comparison is normalised |
| a **bit-slice** | `wdata[7:0] == 8'hA5` | **`[hi:lo]` only** — see below |
| `$past(x[, k])` | `d_q == $past(din)` | over a register or an input |
| `$past` of a slice | `q == $past(src[7:0])` | translates; **skips** if the comparison is relational — see below |
| a 1-bit boolean / reduction | `!a == b`, `\|vec == 1'b1` | both sides must be 1 bit |
| `signal + literal` | `cnt == $past(cnt) + 1` | the sole arithmetic form |

**Which comparison CONSTANTS fold** (mununu#632). An enum member (`state_q == MainSmError`) has
folded to its value since XL.6b; a `parameter` / `localparam` reference (`state_q == S_XFER`,
`retry_cnt_q == MAX_RETRIES`) folds the same way since mununu#632, to the value slang elaborated
(since mununu#717 that is the `--param` override; before it, the default). Until then the translator kept the parameter's
NAME in the atom and the engine skipped the property as "unknown register/signal" — on the design
that found it, one of the four skipped properties was VIOLATED, and `localparam` state encodings
are the dominant hand-written and LLM-written FSM style. A parameter whose value is not an integer
literal (a string, a type) still does not fold, and its reference still skips by name. Fixture:
`examples/verify/v12_link_ctrl_llm_fsm/` (`e2e_632_localparam_atoms_decide_on_link_ctrl`).

> Source of truth: [`collect_parameter_values`](../crates/mununu-core/src/adapter/slang/translate.rs) — surface: (CLI+API)

> Source of truth: [`compare`](../crates/mununu-core/src/adapter/slang/translate.rs) + [`augment_with_slices`](../crates/mununu-core/src/adapter/btor2/shadow.rs) — surface: (CLI+API)

A bit-slice becomes a **named derived signal** in the lifted model (`wdata[7:0]` → `wdata__bits7_0`),
minted exactly the way a `$past` base becomes a shadow register. That is why the atom you see in a
formula or a counterexample is a plain identifier rather than bracketed: `[` already means a box
modality in the mu-calculus, so a bracketed atom would misparse rather than fail.

⚠️ **A slice inside a RELATIONAL atom (`reg == reg`) currently skips**, with the reason
`atom(s) over non-state signals (combinational/IO — not cube-bindable)`. A *simple* atom
(`slice == literal`) seeds via the input-dependent-combinational path and decides; a *relational*
one requires its registers to be all-state, and a slice is combinational by construction. That
rule predates slice support — `q == $past(src)` unsliced seeds fine — and lifting it is separate
work. The property is skipped with a named atom, never given a verdict it did not earn.

⚠️ **Only the `[hi:lo]` range form is supported. An indexed part-select — `x[i +: w]` or
`x[i -: w]` — is refused with a reason, and that is deliberate rather than an oversight.** slang
serialises `wdata[7 -: 8]` with `left: 7, right: 8`, which is the base index and the **width**, not
a high and a low bit. Reading those two numbers as a range yields bits `[7:8]` — inverted, wrong,
and silent. Declining is the honest option until the indexed arithmetic is written and tested;
rewrite it as `wdata[7:0]`.

The history functions work over a **register or a primary input**. That second
half matters more than it sounds: it is what makes a data-integrity property —
"what goes in comes out" — checkable at all, since the antecedent samples an
input.

> Source of truth: [`augment_with_past_shadows`](../crates/mununu-core/src/adapter/btor2/shadow.rs) — surface: (CLI+API+UI)

```systemverilog
(push && !pop && cnt_q == 0) |=> (d0_q == $past(din))
```

Each `$past` base becomes a real flop in the model (`next(b__past) = b`), so the
verdict transfers to the concrete design. `$past(x, k)` becomes a **k-stage shift
chain** (`b__past ← b`, `b__past2 ← b__past`, … `b__past{k}`); the common
`$past(x)` is the 1-stage case. Each stage is a **history variable** — its next
value is a function of the present, nothing in the design reads it, so the
augmented system is a conservative extension of the original: it can neither
create nor destroy a counterexample (the argument composes stage by stage). The
base may be a register or a primary **input**; both produce the same chain.

Only the initial cycles need care, because a history variable has no value before
the first transition. A state cell's stages mirror its `init`, so before the chain
fills (cycles `< j` for stage `j`) `$past(b, j)` reads `b`'s reset value. An input
has no `init` to mirror, so **every stage is pinned to an explicit zero** rather
than left free — an emitted `init` line, not an implicit convention, which is why
every engine reads the same value for it.

That explicitness became load-bearing in 2026-09 (mununu#498 sibling). An
init-*less* BTOR2 cell used to read as 0 to the cube and exact engines while
staying free for the reachability portfolio, and that split was a verdict
disagreement rather than a nuance. The exact engine now follows the BTOR2 format —
no `init` line means the initial value is unconstrained — so it agrees with the
portfolio, and only the cube path still applies the zero default. A `$past` stage
is unaffected either way precisely because its `init` is written down.

That invented value is read only in the first few cycles after reset. The lift
settles it structurally: `|=>` places the atom under a `[]`, so it is evaluated
only at states that have a predecessor — for depth 1 that fully hides the invented
value, while `|->` evaluates it at the initial state too. So a depth-1
data-integrity property (`|=>` by construction) is unaffected; a `|->` property
over `$past` of an input reads an invented cycle-0 history and its verdict there
does not transfer. For a **depth-k** `$past` of an input the chain takes k cycles
to fill, so even under a `[]` the first k-1 post-reset cycles read the invented
zero — an over-approximation bounded to those cycles (a register base reads its
reset value there, which is the SVA convention, not an approximation).

Two caveats that used to be about `$past` under must-edge inference. Both are now
fixed at the lift (2026-08-28): the abstraction enforces the KMTS invariant
`R_must ⊆ R_may` where must-edges are created — it no longer fabricates a must-edge
out of an unsatisfiable predicate cube, and a per-lift check rejects any residual
containment violation before it reaches an engine. So `must_edge_inference` no
longer reports a spurious `violated` for a correct `$past` design, and
`--engine symbolic` no longer aborts on one. (Default is still must-edge inference
off, which was already sound for `holds`.)
[`docs/design/past-shadow-soundness.md`](design/past-shadow-soundness.md) carries
the full argument, the per-engine ledger, the §6 fix note, and why no engine may
ever assume stutter equivalence here.

Some designs hit the abstraction ceiling and return
`unknown`. Crucially, **a `holds` or `violated` verdict is sound** (Bruns–Godefroid
3-valued preservation for the abstraction; k-induction / IC3 / BDD for the exact and
portfolio engines) — an agent can trust a definite verdict and treat `unknown` /
`skipped` as "not decided here," not as "safe."

---

## Preflight: `sv lint` — structural faults refused at write time

> Source of truth: [`sv_lint_registers`](../crates/mununu-core/src/adapter/sv_verify.rs#L575) — surface: (CLI+API+UI)

`sv lint` runs a set of **purely structural** checks over the lifted netlist — no
bit-blast, no properties, no environment, ~lift cost. Each finding carries a
`rule` tag:

| `rule` | Catches |
|---|---|
| `undriven-partial-write` | a register whose partial-write lift reaches a free input, so a state predicate over it would be *refused* by the verifier |
| `registered-array-read-moving-address` | a registered array read whose address register can change in the same cycle its data is consumed ([below](#registered-array-reads-against-a-moving-address)) |

Some SystemVerilog is **not lifted faithfully**, and the verifier is honest about
it: a plain-vector partial register assignment (`q[hi:lo] <= d`) leaves `q`'s other
bits undriven, so the yosys-slang front end models them as **free inputs** (havoc)
and aliases the register name to the `concat` that mixes them. A state predicate
over `q` would then read those free inputs, so the engine **refuses** (skips) such a
property rather than emit an unsound verdict (the mununu#469 soundness guard —
see [`recoverability-vs-sva.md`](design/recoverability-vs-sva.md)). The packed-2-D
`q[idx] <= d` split (anonymous *sub-registers*, no free inputs) is kept and decides;
a fully-written register is faithful.

`sv lint` surfaces exactly those refusable registers **at CI time** — it lifts the
design and scans it (~lift cost, **no** model checking, cap-immune, ~0.1 s) so an
unfaithful lift is caught *before* the minutes-long formal gate runs. It **changes
no verdict**; it is a read-only preflight.

```bash
mununu --quiet sv lint rtl/mod.sv        # exit 2 ⇒ a register can't be kept
```

```jsonc
// POST /api/v1/sv/lint  →
{ "signals_flagged": 2, "registers_flagged": 1,
  "findings": [ { "signal": "a_q", "kind": "register", "rule": "undriven-partial-write" },
                { "signal": "o_partsel", "kind": "output", "rule": "undriven-partial-write" } ] }
```

`kind` is `"register"` (the root — the register whose bits are undriven) or
`"output"` (a combinational output that reads one; a property over it is refused for
the same reason). A finding maps to the shared CI gate's `violated` verdict, so the
default `--fail-on violated` fails the build; `--fail-on none` makes it advisory. A
clean design reports zero findings and exits `0`.

### Registered array reads against a moving address

> Source of truth: [`lint_registered_array_read_moving_address`](../crates/mununu-core/src/adapter/sv_verify.rs) — surface: (CLI+API+UI)

```systemverilog
always_ff @(posedge clk) begin
    if (advance) a_q <= a_q + 1;   // the address register moves
    q <= mem[a_q];                 // registered read against it
end
```

`q` holds the word at the address `a_q` held **last** cycle, but a consumer that
reads `q` alongside the live `a_q` sees a pair that never coexisted. Nothing in
the design records the correspondence, so the mismatch is silent and survives
every property that compares the design to itself.

This is not hypothetical: monono hit it **twice in the same block**, the second
time with a prose rule against it in force, shipping a 2 KB sprite bank shifted
by one halfword. Eleven properties, a contrast twin, a CTXDSL model and a frame
CRC all passed; what found it was rebuilding the memory image from the fetcher's
own returns and diffing against the source. Prose did not prevent the
recurrence, which is why the rule is now structural and refused at write time
(mununu#496).

**The satisfying form** registers the address alongside the data, so some
register captures `a_q` in the very cycle the read is issued:

```systemverilog
always_ff @(posedge clk) begin
    if (advance) a_q <= a_q + 1;
    q   <= mem[a_q];
    a_d <= a_q;        // <-- records which address `q` corresponds to
end
```

Like the other lift-form checks, the rule is **satisfiable by writing the
supported form** — here, by naming the tracking signal. Two shapes are never
flagged: an address that is not a register (no moving register to mis-pair
with), and a register held constant (`a_q <= a_q`, or no `next` at all — it can
never disagree with `q`).

**One correct form is still reported** (mununu#1171): a valid-gated head, such as
a registered-output FIFO whose valid bit is low in every cycle after the address
moves and whose data is read only under that bit. The data is never consumed
stale there, but the rule looks for a register that tracks the address and does
not read how the data is consumed. Every finding of the rule ends its `detail`
with this exception, so a consumer can waive the finding for that signal on the
tool's word. `sv lint` has no flag to waive a finding.

**Aliases are resolved** (mununu#506). A register's identity rarely survives on
its raw `state` line: `async2sync` lifts an async reset into a mux, so what the
read actually indexes is `ite(rst_n, state, RESET)`, and the register's *name*
lands on a `uext` alias of that mux. The rule resolves the address — and the
tracking register, and the reported name — back through the identity-preserving
wrappers (`uext` / `sext` / `slice` / a reset-shaped `ite`). Before that it
required a bare `state`, which meant it fired **only on registers with no
reset** — close to none in real RTL, and the reason it reported nothing on the
design that motivated it.

**Arithmetic addresses are in scope** (mununu#506 Tier 1/2). The rule analyses
the address's **cone** rather than demanding a bare register: the address *moves*
when any register in its cone moves, which covers `mem[base + 1]`,
`mem[{tag, a_q}]`, `mem[a_q[hi:lo]]`, `mem[a_q ^ mask]` — the shape class, not a
list of cases. An address driven **only by inputs** stays out of scope: that is
how every block-RAM wrapper is written (`sprite_bank`'s `addr` port), and
maintaining the correspondence there is the caller's obligation, not the
module's. Inputs *alongside* a moving register still flag.

The satisfying form generalises in step — a register capturing the whole address
**expression** (`a_d <= a_q + 1`) counts as tracking it. That symmetry is
load-bearing: widening what counts as a moving address without widening what
counts as recording it would fire on correct RTL. When the two expressions are
semantically equal but structurally different (CSE did not merge them), an SMT
check confirms it. **The solver runs only on the reporting path and can only
withdraw a finding, never create one** — so a clean design never pays for it, and
an encode failure or a solver `Unknown` leaves the structural verdict standing.

Because the lift **flattens**, this also covers the cross-module form — the array
and destination register in a child, the address register in the parent — which
no per-module reading of the RTL would catch.

```jsonc
// POST /api/v1/sv/lint  →
{ "signals_flagged": 1, "registers_flagged": 1,
  "findings": [ { "signal": "q", "kind": "register",
                  "rule": "registered-array-read-moving-address",
                  "detail": "`q` is a registered array read addressed by `a_q`, which can \
                             change in the same cycle `q` is consumed, and no register \
                             captures `a_q` alongside it ..." } ] }
```

**Exit codes** (2026-08, mununu#475 item 5). `sv lint --fail-on violated` (the
default) exits `0` on a clean design, `2` when a bad register is found — a
gate-friendly default that plugs directly into CI. A LIFT FAILURE (front-end
error, missing file, etc.) exits `1` — distinct from "found something". A batch
scanner that wants to distinguish "found a bad register" from "could not lift"
should pass `--fail-on none` and inspect the JSON/text output for findings.

**Flattened hierarchy is no longer suppressed** (2026-09, mununu#506/#507). The
function-argument filter below skipped *every* dotted Op symbol — but on a
flattened integrator every hierarchical alias is dotted (`u_ld_bank.addr`), so
the filter suppressed the whole design. That is why `sv lint` could report zero
findings on an integrator while `verify-auto` refused a property on the same
file: they were not disagreeing, the lint was not looking. The filter now skips a
dotted symbol only when **no prefix of it names an instance scope**, and the
discriminator is self-contained — *a function has no registers*, so a prefix that
appears on a `state` symbol names an instance. Residual: an instance containing no
state at all is still skipped.

**`function automatic` arguments are no longer false-positives** (2026-08,
mununu#475 item 1). Yosys/slang mangle SV function arguments as
`<function>.<arg>` (e.g. monono's `ctrl_code.c`, `ones8.v` in
`tmds_encoder.sv`). Their combinational cone reaches a function-scope anonymous
input, so the raw filter used to flag them as partial-write registers.
`sv lint` now skips any Op-node symbol containing a `.` — a targeted filter
that leaves the intended catches (register aliases like `a_q` from
`q[hi:lo] <= d`, hierarchical State names, etc.) reported as before.

**`--exclude <NAME>` on `--design-dir`** (2026-08, mununu#475 item 2). The
hardcoded skip set (`mutations` / `buggy` / `buggy_artifacts` / `tb` /
`testbench` / `sim` / `figures`) is now extensible per-invocation. Match is
case-insensitive against a single path component — `--exclude faulty` skips
every `.../faulty/...` subtree but leaves `.../faulty_variant/...` alone.
Repeatable. Not a full glob syntax (a richer form is a future extension when a
case demands it). The reporter's whole-tree workflow —
`mununu sv lint --design-dir <root> --exclude faulty` — is now reachable
without adding to the hardcoded list.

**`--search-path <DIR>` for single-file cross-directory submodules** (2026-08,
mununu#475 item 3). A single-file input that instantiates a submodule from a
sibling directory (`mem_sched.sv` → `slot_arbiter` from a peer dir — 53/109
unliftable files in monono's tree) previously errored with `unknown module`.
`--search-path <DIR>` recursively discovers every `.v` / `.sv` under DIR and
stages them alongside the primary input, so cross-directory instantiations
resolve without hand-listing every `--source`. Deduplicates against the
primary file and any explicit `--source` entries by canonical path, and
suppresses short-name collisions (a search-path file with the same filename
as the primary or a staged source is silently skipped rather than emit two
modules of the same name to yosys). The same `--exclude` list filters the
scan. Repeatable. Composable with `--design-dir` — a primary block plus
sibling libraries — for a design + peer-utility layout.

## Are the properties adequate? `sv mutate`

> Source of truth: [`mutate_and_compare`](../crates/mununu-core/src/planner/entry.rs#L69) — surface: (CLI+API+UI)

A `holds` verdict is only as strong as the property that produced it — a **vacuous**
property `holds` no matter what the design does. `sv mutate` measures that: it applies
a **named structural mutation** to the design, re-verifies, and reports whether each
property's verdict **flips**. A flip (`holds` → `violated`) confirms the property
genuinely constrains the mutated behaviour; a property that does **not** flip is the
finding — the spec is *vacuous with respect to that fault*.

This is a statement about the **properties**, never a bug report about the design
(see [`policies/claims-integrity.md`](policies/claims-integrity.md) §2) — a mutation is
a deliberately-injected fault, not a discovered one.

The mutation catalog — two **structural** (no targeting) and two **targeted** (a
named-signal + structural-cone resolution, never a source line):

- **`stick:<reg>`** — freeze a register at its reset value (`next(reg) := reg`).
  Universal; flips any property that depends on the register progressing.
- **`drop-reset:<reg>`** — remove a register's reset arm (rewrite its reset mux
  `ite(rst, RESET, d)` to the data branch `d`). Flips a reset-dependent property;
  needs the reset **free** (no `--reset` for it) to have effect.
- **`off-by-one:<reg>[@<const_nid>][:±1]`** — perturb by ±1 the constant a register
  is compared against (`cnt < 8` → `cnt < 9`); the classic boundary fault. The bound
  is found by walking the comparison cone in the register's fanout; when the register
  is compared against more than one constant the error lists the candidates and
  `@<const_nid>` disambiguates. Default delta `+1`.
- **`invert-cond:<sig>`** — invert a named **1-bit** condition at every use site
  (flip the polarity of every operand referencing it, via BTOR2's `-N` bit-not
  shorthand). Flips a property whose truth depends on the guard's polarity.

`sv mutate --list` enumerates all four target classes (`stick` / `drop_reset` /
`off_by_one` / `invert_cond`).

```bash
mununu sv mutate counter.sv --mutation stick:cnt --engine exact-symbolic   # exit 2 ⇒ no property caught it
mununu sv mutate counter.sv --list                                         # discover the targets
```
```jsonc
// POST /api/v1/sv/mutate  { "source": …, "mutation": "stick:cnt", "engine": "exact-symbolic" } →
{ "mutation": "stick:cnt", "targets": null, "flipped": 1, "unflipped": 0,
  "properties": [ { "name": "recoverable", "baseline": "holds", "mutant": "violated", "flipped": true } ] }
```

A mutation caught by **no** property maps to the CI gate's `violated` (a coverage gap),
so default `--fail-on violated` fails the build; `--fail-on none` is advisory. `--list`
always exits `0`. A mutation that names a missing register — or does not apply (e.g.
`drop-reset` on a register with no reset mux) — is a hard **error**, never a silent
no-op (which would masquerade as an unflipped/adequacy finding).

**`--param NAME=VALUE` parity with `sv verify-auto`** (2026-08, mununu#475 item 4).
`sv mutate` now accepts `--param`, plumbed through to the same yosys `chparam` /
slang `-G` path `verify-auto` uses. Blocks whose adequacy measurement had to shrink
a parameterised timing interval (`--param ROW_BITS=2` and similar are load-bearing
in monono's tree) can now be mutated end-to-end without a wrapper module. Same
semantics as `verify-auto`'s `--param`: a malformed value is a HARD error; yosys
errors downstream on a parameter it cannot apply — never a silent drop.

## Using mununu in CI (GitHub Actions and friends)

> Source of truth: [`FailOn` / `ci_exit_code`](../crates/mununu-cli/src/main.rs) — surface: CLI

Every verify verb (and `sv verify-auto`) is a **CI gate**: it maps the verdict to a
process **exit code** so a workflow step fails on a real violation without parsing
JSON.

| Exit code | Meaning |
|-----------|---------|
| `0` | property holds (or all properties hold) — the step passes |
| `2` | a property is **violated** — the step fails |
| `3` | a property is **unknown** *and* `--fail-on unknown` was set |
| `4` | **an expectation was not met** (mununu#537) — the run worked and disagreed with a `--expect-*` claim. Distinct from `1` (the run failed) on purpose, and it SUPERSEDES `--fail-on`: under `--expect-violated`, `2` would fire on the very violation you asked for. |
| `1` | tool error (bad file, unparseable atom, missing toolchain) |
| `64` | **usage error** — the command line itself was rejected (an unknown flag, a missing argument, a bad value), `EX_USAGE`. Until 0.5 this was clap's `2`, the same code as VIOLATED. |
| `141` | **the output was closed before it was complete** (`mununu … \| head`) — the code a shell gives a program ended by `SIGPIPE`, with no message. The report was cut, so this is never a pass: under `set -o pipefail` the step fails. An output that cannot be written for another reason (a full disk) is a tool error, `1`. |

- `--fail-on <violated\|unknown\|none>` picks the gate policy. Default `violated`:
  an undecided `unknown` does **not** fail the build (it is "not decided," not
  "broken"). Use `--fail-on unknown` for a strict gate, or `--fail-on none` to
  report-only (always exit `0`).
- `--quiet` (global) suppresses the `logs/mununu.log` workspace file and the startup
  banner — errors only to stderr, so the workspace stays clean and stdout is the JSON.

```yaml
# .github/workflows/verify.yml — fail the build if the FSM can't recover to idle
jobs:
  recoverability:
    runs-on: ubuntu-latest
    container: ghcr.io/mumunu-team/mununu-sva:latest   # bundles slang + yosys (read_slang)
    steps:
      - uses: actions/checkout@v4
      - run: |
          mununu --quiet sv verify-recoverability rtl/fsm.sv --reset rst_ni=low \
            --target "state_q == 0"   # exit 2 ⇒ step fails
```

For a whole module's assertions in one gate, `mununu --quiet sv verify-auto rtl/mod.sv
--reset rst_ni=low --json` exits non-zero iff any property is violated; the JSON on
stdout carries the per-property detail for a summary step. `verify-auto` also
**auto-escalates** a *safety* property the cube abstraction leaves `⊥` to the
multi-engine reachability portfolio (`--no-rescue` opts out), recording a
`portfolio-rescue` note if the portfolio decides it.

The full CI recipe (a complete GitHub Actions workflow) and the agent-over-HTTP
recipe live in
[`wiki/CI-and-Agent-Integration.md`](../wiki/CI-and-Agent-Integration.md).

---

## See also

- [`../wiki/CI-and-Agent-Integration.md`](../wiki/CI-and-Agent-Integration.md) — the
  full CI (GitHub Actions) + agent-over-HTTP integration guide.
- [`design/recoverability-vs-sva.md`](design/recoverability-vs-sva.md) — why `AG EF`
  recoverability is outside SVA, with the OpenTitan `csrng` worked example.
- [`cli-cookbook.md`](cli-cookbook.md) — common `mununu` CLI invocations.
- [`external-tools.md`](external-tools.md) — installing slang / Yosys (yosys-slang) and the
  discovery env vars.
- [`../wiki/Verify-Project-Flow.md`](../wiki/Verify-Project-Flow.md) — the N-source
  `verify.toml` framework for composing multiple sources.

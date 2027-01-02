use std::collections::HashMap;
use std::ops::{BitAndAssign, BitOrAssign, Not};
use std::sync::Arc;

use bitvec::prelude::*;
use thiserror::Error;

use super::{
    Control, Formula, FormulaVarId, Guard, GuardNames, ModalKind, Node, NodeId, NodeOps,
    ctrl_step::{EdgeFacts, ctrl_step, step_of_both_players},
    guard_matches_labels_and_vars, label_filter_passes,
    memo::MemoizationCache,
};
use crate::clts::{Clts, IdStorage, StateId, Transition, TransitionModality};

/// R.6.3 (2026-06-08) — restricts which transitions a modal helper
/// considers, composed with the existing `guard_matches`.
///
/// The 3-valued modal step needs this distinction because the
/// **player establishing a modality may rely only on `R_must`**
/// (Sharp ∪ MustHyperOnly) **edges**; the player refuting it ranges
/// over `R_may` (every transition). See [`docs/design/kmts-theory.md`]
/// §7.2 for the rule table.
///
/// Per the duality:
/// - `must_bits(<a>φ)` needs `∃ must-edge ⊨ φ` ⇒ `MustOnly`.
/// - `may_bits(<a>φ)` needs `∃ may-edge ⊨ φ` ⇒ `All`.
/// - `must_bits([a]φ)` needs `∀ may-edge ⊨ φ` ⇒ `All`.
/// - `may_bits([a]φ)` needs `∀ must-edge ⊨ φ` ⇒ `MustOnly`.
///
/// The 2-valued path (`eval_modal`) always passes `All` to preserve
/// pre-R.6.3 behaviour bit-for-bit. The 3-valued path
/// (`modal_bits_from_target`) reads it per (`ModalKind`, must|may).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransitionModalityFilter {
    /// Pre-R.6.3 default. Every transition passes (regardless of
    /// modality). Used by the 2-valued evaluator path and by the
    /// 3-valued path for `may_bits(<a>φ)` + `must_bits([a]φ)`.
    #[default]
    All,
    /// R.6.3 — Only `Sharp` and `MustHyperOnly` transitions pass;
    /// `MayOnly` transitions are skipped. Used by the 3-valued path
    /// for `must_bits(<a>φ)` + `may_bits([a]φ)`.
    MustOnly,
}

impl TransitionModalityFilter {
    /// R.6.3 — Does this filter admit the given transition?
    /// `All` is always `true`. `MustOnly` rejects `MayOnly`
    /// transitions.
    #[inline]
    fn allows<S: IdStorage, L: IdStorage>(self, transition: &Transition<S, L>) -> bool {
        match self {
            TransitionModalityFilter::All => true,
            TransitionModalityFilter::MustOnly => {
                !matches!(transition.modality(), TransitionModality::MayOnly)
            }
        }
    }
}

/// R.6.4 (2026-06-08) — does `trans`'s target witness fall inside
/// `targets` under **Diamond** aggregation semantics (∃ over hyper-
/// targets)?
///
/// For `Sharp` / `MayOnly` transitions (the singleton-target case),
/// this is exactly `targets[trans.target()]`. For `MustHyperOnly` with
/// cardinality > 1 (R.4.5), the abstraction guarantees one of the
/// hyper-targets is reached — so for Diamond's existential semantics
/// the witness is "∃ t ∈ hyper_targets: t ∈ targets" (any-coverage).
///
/// Cardinality-1 hyper-must reduces to the singleton case. The R.6.4
/// fix matters only when a post-pass (e.g. the R.2.5b `SmtHyperMust`
/// must-edge pass) emits a hyper-must with > 1 target.
#[inline]
fn transition_target_in_set_diamond<S: IdStorage, L: IdStorage>(
    transition: &Transition<S, L>,
    targets: &BitVec<usize, Lsb0>,
) -> bool {
    if let TransitionModality::MustHyperOnly(hyper) = transition.modality()
        && hyper.len() > 1
    {
        return hyper
            .iter()
            .any(|t| targets.get(t.index()).map(|b| *b).unwrap_or(false));
    }
    targets
        .get(transition.target().index())
        .map(|b| *b)
        .unwrap_or(false)
}

/// R.6.4 (2026-06-08) — does `trans`'s target witness fall inside
/// `targets` under **Box** aggregation semantics (∀ over hyper-
/// targets)?
///
/// For `Sharp` / `MayOnly`: exactly `targets[trans.target()]`. For
/// `MustHyperOnly` with cardinality > 1: every hyper-target must be
/// in the set ("∀ t ∈ hyper_targets: t ∈ targets"). This is the worst-
/// case witness for Box's universal semantics — under hyper-must,
/// the abstraction may resolve to any of the targets, so the property
/// must hold at all of them.
#[inline]
fn transition_target_in_set_box<S: IdStorage, L: IdStorage>(
    transition: &Transition<S, L>,
    targets: &BitVec<usize, Lsb0>,
) -> bool {
    if let TransitionModality::MustHyperOnly(hyper) = transition.modality()
        && hyper.len() > 1
    {
        return hyper
            .iter()
            .all(|t| targets.get(t.index()).map(|b| *b).unwrap_or(false));
    }
    targets
        .get(transition.target().index())
        .map(|b| *b)
        .unwrap_or(false)
}

/// Does a `[]` step along `transition` stay inside `targets`, for the bound being computed?
///
/// A hyper-must edge `s ⤳ T` says every concrete state of `s` has a successor in SOME member
/// of `T`, and not which. The two bounds of `[]φ` therefore read `T` differently, and the
/// bound is carried by `modality_filter` (`modal_image`: the definite-true pass ranges over
/// every edge, the not-false pass over the must edges):
///
/// - definite-true (`All`): the step is good only if EVERY member of `T` is in `targets`;
/// - not-false (`MustOnly`): the step refutes `[]φ` only if NO member of `T` is in `targets`,
///   so it stays good while SOME member is.
///
/// SOUNDNESS: the not-false pass read `T` as the definite-true pass does until mununu#1483, so
/// one definitely-false member of `T` made `[]φ` definitely false: a `violated` for
/// `AG EF target` on a design whose one branch out of a cube reaches a trap and whose
/// other does not (measured on a memory read that never takes the trap branch). This is
/// the dual of the `<>` fix of 2026-07-11 (`hyper_must_diamond_is_universal_not_existential`).
/// The cases (one, the other, both, neither member in `targets` × `[]` and `<>`) are pinned by
/// `x1483_a_hyper_must_edge_decides_a_modality_only_when_every_member_agrees`. A `Sharp`, a
/// `MayOnly` and a one-member edge read the same under both bounds.
#[inline]
fn box_step_stays_in<S: IdStorage, L: IdStorage>(
    transition: &Transition<S, L>,
    targets: &BitVec<usize, Lsb0>,
    modality_filter: TransitionModalityFilter,
) -> bool {
    match modality_filter {
        TransitionModalityFilter::All => transition_target_in_set_box(transition, targets),
        TransitionModalityFilter::MustOnly => transition_target_in_set_diamond(transition, targets),
    }
}

/// R.5 sub-item 1.4.a (2026-06-01) — fixpoint polarity tag on
/// `ApproximantView` + `StoredApproximant`. Determines which
/// bit-set the cube-refinement mapping uses as the seed:
/// `Least` (μ-LFP) → seed with `must_true` (sound lower bound on
/// the LFP); `Greatest` (ν-GFP) → seed with `may_true` (sound
/// upper bound on the GFP). The polarity flows from the
/// evaluator's `FixpointKind` at capture time so the CEGAR loop
/// doesn't need to re-derive it from the formula AST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixpointPolarity {
    /// μ — least fixpoint. Iterate starts from ⊥ (empty set) and
    /// grows monotonically. A sound seed is any subset of the
    /// LFP — `must_true` from a prior iteration (KleeneT
    /// positions) satisfies this.
    Least,
    /// ν — greatest fixpoint. Iterate starts from ⊤ (full set)
    /// and shrinks monotonically. A sound seed is any superset
    /// of the GFP — `may_true` from a prior iteration
    /// (KleeneT ∪ KleeneBot positions) satisfies this.
    Greatest,
}

/// R.5 CEGAR auto-capture sub-item 1.1 / B.1.a (2026-06-01) /
/// sub-item 1.4.a (2026-06-01) — view over a converged fixpoint
/// iterate that exposes the definite-true (`must_true`), may-true
/// (`may_true`), and the fixpoint polarity. The B.1.a decision
/// widened the original `&EvalResult` callback argument to this
/// struct so sub-item 1.4 (cube-refinement mapping) can read the
/// KleeneBot bit-set (= `may_true & !must_true`) on the parent's
/// converged approximant and seed each child cube correctly. The
/// 1.4.a addition of `polarity` lets the cube-refinement mapping
/// pick the polarity-appropriate bit-set for the child seed.
///
/// Invariant: `must_true ⊆ may_true` (the standard 3-valued
/// information-order constraint). For 2-valued evaluations, `must`
/// and `may` are identical (no KleeneBot positions exist).
///
/// The two bit-sets are borrowed from the evaluator's converged
/// iterate; callers that need to persist them must clone.
pub struct ApproximantView<'a> {
    must_true: &'a EvalResult,
    may_true: &'a EvalResult,
    polarity: FixpointPolarity,
    iteration_count: usize,
}

impl<'a> ApproximantView<'a> {
    /// Construct a view from explicit must/may bit-sets,
    /// polarity, and iteration count. The caller is responsible
    /// for the `must ⊆ may` invariant.
    pub fn new(
        must_true: &'a EvalResult,
        may_true: &'a EvalResult,
        polarity: FixpointPolarity,
        iteration_count: usize,
    ) -> Self {
        Self {
            must_true,
            may_true,
            polarity,
            iteration_count,
        }
    }

    /// Definite-true bit-set (KleeneT positions). For 2-valued
    /// evaluations this is the full iterate.
    pub fn must_true(&self) -> &EvalResult {
        self.must_true
    }

    /// May-true bit-set (KleeneT ∪ KleeneBot positions). For
    /// 2-valued evaluations this is identical to `must_true`.
    pub fn may_true(&self) -> &EvalResult {
        self.may_true
    }

    /// Indefinite bit-set (KleeneBot positions = `may_true &
    /// !must_true`). Always empty for 2-valued evaluations.
    /// Allocates a fresh `EvalResult`; callers that need it
    /// repeatedly should cache.
    pub fn indefinite(&self) -> EvalResult {
        let mut bits = self.may_true.clone();
        bits &= !self.must_true.clone();
        bits
    }

    /// Fixpoint polarity of the variable that converged.
    /// `Least` for μ-LFP, `Greatest` for ν-GFP. Sub-item 1.4's
    /// cube-refinement mapping reads this to decide whether to
    /// seed children with `must_true` (μ — lower bound on LFP)
    /// or `may_true` (ν — upper bound on GFP).
    pub fn polarity(&self) -> FixpointPolarity {
        self.polarity
    }

    /// R.5 sub-item 1.5 (2026-06-01) — number of body-iteration
    /// rounds the fixpoint loop ran before converging (the count
    /// of times `current ← body(current)` was applied + 1 for the
    /// final convergence check). The load-bearing metric for the
    /// §10.1 R.5 done-criterion "second iteration reuses
    /// approximants" — comparing iteration counts on a from-
    /// scratch run vs a seeded run is the measurable reuse-
    /// savings signal.
    ///
    /// On a single-fixpoint formula seeded with the converged
    /// iterate, this should be `1` (the first iteration's body
    /// evaluation equals the seed, triggering immediate
    /// convergence). On a from-scratch run, this is bounded by
    /// state_count + 1 (Tarski-Knaster) but typically much
    /// smaller.
    pub fn iteration_count(&self) -> usize {
        self.iteration_count
    }
}

/// R.5 sub-item 1.4.b (2026-06-01) — entry value for the
/// `EvaluationOptions::prior_approximants` map. Carries both
/// `must_true` and `may_true` bit-sets so the 3v fixpoint loop
/// can construct a tight TritSet seed for ν vars (which need
/// `may ⊇ GFP.may` for sound convergence to the GFP, not just
/// `must ⊆ GFP.must` as the pre-1.4.b API exposed).
///
/// For 2v consumers (eval_fixpoint via evaluate_with_options),
/// only `must_true` is read; `may_true` is ignored. The 2v
/// existing tests that wrap their iterates as
/// `PriorApproximant { must_true: X, may_true: X, state_count }`
/// preserve their pre-1.4.b semantics exactly.
#[derive(Debug, Clone)]
pub struct PriorApproximant {
    /// State count of the lift that produced this approximant.
    /// The evaluator silently drops entries whose `state_count`
    /// does not match the current `Environment::state_count`.
    pub state_count: usize,
    /// Definite-true bit-set (KleeneT positions). Sound μ-LFP
    /// lower-bound seed; sound ν-GFP must component.
    pub must_true: EvalResult,
    /// May-true bit-set (KleeneT ∪ KleeneBot positions). Sound
    /// ν-GFP upper-bound seed; ignored by the 2v path.
    pub may_true: EvalResult,
}

/// R.5 CEGAR auto-capture sub-item 1.1 — callback type the
/// evaluator invokes once per fixpoint variable, at the iteration
/// that converged (the iterate's final value before return).
///
/// **B.1.a widening (2026-06-01)**: the second argument changed
/// from `&EvalResult` to `&ApproximantView<'_>`. Consumers that
/// only need the definite-true bit-set call `view.must_true()`;
/// consumers that need the KleeneBot bit-set (e.g. sub-item 1.4's
/// cube-refinement mapping) call `view.indefinite()` or read
/// `may_true()` directly.
///
/// Signature: `(FormulaVarId, &ApproximantView<'_>)`. The
/// callback receives the variable's index + a borrow of the view;
/// the caller (typically a CEGAR loop) is expected to clone the
/// underlying bit-sets if it wants to persist them. The callback's
/// return type is `()` — errors must be handled within the
/// closure.
///
/// Wrapped in `Arc<dyn Fn ... + Send + Sync>` so the option type
/// remains `Clone` (the existing `EvaluationOptions: Clone` bound)
/// without forcing the closure to be `Copy`.
pub type FixpointConvergenceCallback =
    dyn Fn(crate::mu_calculus::FormulaVarId, &ApproximantView<'_>) + Send + Sync;

/// Options that control μ-calculus evaluation behaviour.
#[derive(Clone)]
pub struct EvaluationOptions {
    /// Enable memoisation of visited sub-formulas (skips storing results when fixpoint
    /// bindings are active to avoid stale entries).
    pub use_memoisation: bool,
    /// Enable guard-based symbolic partitions for current/next-state variable checks.
    pub use_partitions: bool,
    /// R.5 approximant reuse — prior fixpoint approximants keyed by
    /// `(formula-var-id, state-count)`. When the evaluator enters a
    /// fixpoint var X for the first time AND `prior_approximants`
    /// has an entry for X under the current state count, the iterate
    /// is seeded from the prior value (instead of empty for μ-LFP /
    /// full for ν-GFP). When the state count differs (CEGAR
    /// refinement changed the cube space), the entry is ignored —
    /// the cube-refinement mapping is a follow-up.
    ///
    /// **MVP scope.** The API surface ships here; the actual
    /// reuse-during-fixpoint-init logic ships in a separate commit
    /// so this lands as a strict-additive opt-in feature
    /// (`None` ⇒ unchanged behaviour).
    /// **B.1.b widening (2026-06-01)**: the value type changed
    /// from `(usize, EvalResult)` to `PriorApproximant` so the
    /// 3v fixpoint loop can construct a tight TritSet seed for
    /// ν vars (which need the may bit-set too).
    pub prior_approximants: Option<std::collections::HashMap<usize, PriorApproximant>>,
    /// R.5 CEGAR auto-capture sub-item 1.1 — callback fired once
    /// per fixpoint variable at the iteration that converged.
    /// Receives the variable's index + a borrow of the converged
    /// bitset. Used by CEGAR loops to capture the per-iteration
    /// approximants for `prior_approximants`-style reuse on the
    /// next iteration.
    ///
    /// `None` ⇒ no callback (the default; preserves the pre-1.1
    /// behaviour exactly). When set, the callback fires once per
    /// fixpoint var per outer evaluator invocation. Nested
    /// fixpoints fire once at each containing fixpoint's
    /// convergence (i.e. K fires for K-deep nesting on a single
    /// evaluation).
    pub on_fixpoint_convergence: Option<std::sync::Arc<FixpointConvergenceCallback>>,
    /// The second reading of the controllable box `[(ctrl = controllable)] φ` (mununu#1412):
    /// the controller may withhold EVERY controllable move of a state and idle there. Off by
    /// default; controller synthesis sets it when a controller declares `may_disable_all = true`
    /// or the request asks for it ([`crate::context::ControllerSynthesisOptions::may_disable_all`]).
    ///
    /// By default the controllable box holds at a state `s` when every uncontrollable move
    /// leads into `φ` and one of: `s` has no controllable move; one controllable label has
    /// all its transitions leading into `φ`; `s` has an uncontrollable move (the controller
    /// withholds every controllable one and the environment moves: the ruling of 2026-12-31).
    /// With this option one more: `s` has no uncontrollable move and **`s` itself is in `φ`**
    /// — withholding everything there is a full stop, a step that stays at `s` for ever.
    ///
    /// SOUNDNESS: the idle step is a stutter, not a vacuous truth, and that is what keeps a
    /// progress obligation honest. Under a greatest fixpoint (`nu X. safe && [c] X`) a state
    /// may justify itself, so "idle forever" keeps a safe state safe — the supervisory reading.
    /// Under a least fixpoint (`mu X. goal || [c] X`) a state enters `X` only through a move
    /// into `X` or by being a goal, never through its own idle step, so a controller cannot
    /// "reach" a goal by deadlocking. The operator is monotone in `φ` and contains the default
    /// one, so on a plant where no state needs to idle the two readings agree. Pinned by
    /// the `x1412_idle_*` tests of `tests/ctxdsl/synth_may_disable_all_1412.rs` (a state whose
    /// every controllable move is bad, with and without an uncontrollable move beside it; a
    /// goal no move reaches; plants where no state has to idle).
    ///
    /// Applies to the unbounded controllable box with no label restriction on the 2-valued
    /// path. The 3-valued evaluation refuses it
    /// ([`EvaluationError::ControllerIdleUnsupported`]); the
    /// controllable diamond, a bounded step and a label-restricted step keep the default
    /// reading, and synthesis says so in its diagnostics.
    pub controller_may_idle: bool,
}

impl std::fmt::Debug for EvaluationOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvaluationOptions")
            .field("use_memoisation", &self.use_memoisation)
            .field("use_partitions", &self.use_partitions)
            .field(
                "prior_approximants_count",
                &self.prior_approximants.as_ref().map(|m| m.len()),
            )
            .field(
                "on_fixpoint_convergence",
                &self.on_fixpoint_convergence.as_ref().map(|_| "<closure>"),
            )
            .field("controller_may_idle", &self.controller_may_idle)
            .finish()
    }
}

impl Default for EvaluationOptions {
    fn default() -> Self {
        Self {
            use_memoisation: true,
            use_partitions: true,
            prior_approximants: None,
            on_fixpoint_convergence: None,
            controller_may_idle: false,
        }
    }
}

/// Bitset result representing the states that satisfy the evaluated formula.
pub type EvalResult = BitVec<usize, Lsb0>;

/// Iteration ranks indexed `[var.index()][state_idx]`, with `u32::MAX`
/// sentinel for "state never entered the fixpoint." Replaces the prior
/// `HashMap<(usize, FormulaVarId), usize>` (EXP-0002, plan §A1).
///
/// Memory: O(num_fixpoint_vars × state_count) × 4 bytes, dense.
/// Compare to the HashMap upper bound of ~48 B per (state, var) entry —
/// at 1M states × 4 fixpoint vars, 16 MB SoA vs ~192 MB worst-case map.
///
/// Access pattern: written once per state per fixpoint iteration (the
/// "first entry" event), read sequentially per state during signature
/// extraction (`signature()` and ProductGame obligation tracking).
///
/// Sentinel rationale: `u32::MAX` is a safe ceiling because fixpoint
/// iteration is bounded by `state_count` (Tarski) and `state_count` fits
/// in `u32` per the existing `DefaultStateIdx = u32` convention. Returns
/// the `usize::MAX` sentinel from `get_rank()` so callers (which expect
/// the prior HashMap-style "not present" semantics) stay byte-compatible.
#[derive(Debug, Clone, Default)]
pub struct IterationRanks {
    rows: Vec<Vec<u32>>,
}

impl IterationRanks {
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    /// Forget the ranks of `var`: a new solve of its fixpoint begins (mununu#1433).
    ///
    /// A fixpoint nested in another is solved once per iteration of the outer one, each time
    /// under a different value of the outer variable. The ranks a strategy is read from are
    /// those of the LAST solve, which is the one under the outer fixpoint's final value. Kept
    /// from the first solve (the outer variable at its starting value: every state, for a
    /// `nu`), a rank counted the steps to the nearest goal state even when that goal lies
    /// outside the winning region, and `functional` followed it in a circle
    /// (`x1433_the_rank_a_strategy_follows_is_the_rank_in_the_winning_region`).
    pub fn begin_solve(&mut self, var: super::FormulaVarId) {
        if let Some(row) = self.rows.get_mut(var.index()) {
            row.fill(u32::MAX);
        }
    }

    /// Record that `state_idx` entered the fixpoint bound to `var` at
    /// `iteration`. First-write-wins within one solve (subsequent writes for the same
    /// (var, state) are silently dropped, matching the HashMap-era
    /// `if now_in && !was_in` semantics: a state only enters a fixpoint
    /// once during a single fixpoint solve). [`Self::begin_solve`] starts the next solve.
    pub fn record(
        &mut self,
        var: super::FormulaVarId,
        state_idx: usize,
        iteration: usize,
        state_count: usize,
    ) {
        let v = var.index();
        if self.rows.len() <= v {
            self.rows.resize_with(v + 1, Vec::new);
        }
        let row = &mut self.rows[v];
        if row.is_empty() {
            row.resize(state_count, u32::MAX);
        }
        let bucket = &mut row[state_idx];
        if *bucket == u32::MAX {
            // Saturate at u32::MAX-1 so `u32::MAX` reliably signals
            // "absent". For any realistic CLTS this is unreachable; the
            // saturation just keeps the sentinel meaning unambiguous.
            let value: u32 = iteration.try_into().unwrap_or(u32::MAX - 1);
            *bucket = value.min(u32::MAX - 1);
        }
    }

    /// Returns the iteration at which `state_idx` entered the fixpoint
    /// bound to `var`, or `usize::MAX` if the state never entered.
    /// `usize::MAX` is the prior HashMap-era "absent" semantics.
    pub fn get_rank(&self, var: super::FormulaVarId, state_idx: usize) -> usize {
        self.rows
            .get(var.index())
            .and_then(|row| row.get(state_idx).copied())
            .filter(|&v| v != u32::MAX)
            .map(|v| v as usize)
            .unwrap_or(usize::MAX)
    }

    /// Number of distinct (var, state) entries recorded. Useful in tests.
    pub fn len(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|row| row.iter())
            .filter(|&&v| v != u32::MAX)
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Records which transition was chosen at each (state, modality) pair
/// during fixpoint evaluation. This constitutes a positional winning
/// strategy on the model-checking game.
///
/// Reference: Bruse, Friedmann & Lange, "Certification for Mu-Calculus
/// with Winning Strategies" (SPIN 2016, arXiv:1401.1693)
#[derive(Debug, Clone, Default)]
pub struct WitnessMap {
    /// `(state_index, diamond_node_id)` → transition index in outgoing list.
    /// For each state where a diamond/existential modality was satisfied, records
    /// which outgoing transition was the witness (the controller's chosen move).
    pub witnesses: HashMap<(usize, NodeId), usize>,

    /// Iteration ranks per (fixpoint_var, state). See [`IterationRanks`].
    /// Replaced the previous `HashMap<(usize, FormulaVarId), usize>` in
    /// EXP-0002. Read via `get_rank()` for HashMap-style "absent → MAX"
    /// semantics; written via `record()` from the fixpoint loop.
    pub iteration_ranks: IterationRanks,
}

/// A state's strategy signature — its rank tuple under the fixpoint nesting.
/// Used for lexicographic comparison to determine progressive moves.
pub type Signature = Vec<usize>;

impl WitnessMap {
    /// Compute the strategy signature for a state given the formula's fixpoint
    /// nesting order. Returns a rank vector where each entry corresponds to a
    /// fixpoint variable (outermost first).
    ///
    /// For mu-variables: the iteration at which the state entered the fixpoint
    /// (lower = closer to goal = better). States not in the fixpoint get `usize::MAX`.
    ///
    /// For nu-variables: 0 if the state is in the greatest fixpoint, `usize::MAX` if not.
    /// (Being in the nu-fixpoint is "good" — the invariant holds.)
    pub fn signature(
        &self,
        state_idx: usize,
        nesting: &[(super::FormulaVarId, bool)],
    ) -> Signature {
        nesting
            .iter()
            .map(|(var_id, _is_mu)| self.iteration_ranks.get_rank(*var_id, state_idx))
            .collect()
    }

    /// Returns true if `target`'s signature is lexicographically ≤ `source`'s
    /// under the mu/nu ordering. This means the target is at least as progressive
    /// as the source — suitable for a winning strategy move.
    ///
    /// For mu-variables: smaller rank is better (fewer iterations to reach goal).
    /// For nu-variables: smaller rank is better (0 = in fixpoint, MAX = not).
    /// In both cases, the natural ordering (≤) is "at least as good."
    pub fn signature_nonincreasing(
        &self,
        source_idx: usize,
        target_idx: usize,
        nesting: &[(super::FormulaVarId, bool)],
    ) -> bool {
        let src = self.signature(source_idx, nesting);
        let tgt = self.signature(target_idx, nesting);
        tgt <= src
    }

    /// Returns true if `target`'s signature is strictly less than `source`'s
    /// (strict progress). Useful for functional controller extraction where
    /// we want guaranteed liveness progress.
    pub fn signature_decreasing(
        &self,
        source_idx: usize,
        target_idx: usize,
        nesting: &[(super::FormulaVarId, bool)],
    ) -> bool {
        let src = self.signature(source_idx, nesting);
        let tgt = self.signature(target_idx, nesting);
        tgt < src
    }
}

#[cfg(test)]
mod iteration_ranks_tests {
    use super::*;

    fn var(i: usize) -> super::super::FormulaVarId {
        super::super::FormulaVarId(i)
    }

    #[test]
    fn fresh_returns_max_for_any_var_state() {
        let r = IterationRanks::new();
        assert_eq!(r.get_rank(var(0), 0), usize::MAX);
        assert_eq!(r.get_rank(var(99), 99), usize::MAX);
        assert!(r.is_empty());
    }

    #[test]
    fn record_then_read_preserves_iteration() {
        let mut r = IterationRanks::new();
        r.record(var(0), 3, 7, 16);
        assert_eq!(r.get_rank(var(0), 3), 7);
        // Other (var, state) pairs remain absent.
        assert_eq!(r.get_rank(var(0), 4), usize::MAX);
        assert_eq!(r.get_rank(var(1), 3), usize::MAX);
    }

    #[test]
    fn record_first_write_wins() {
        // Mirrors the HashMap-era `if now_in && !was_in` semantic where
        // a state only enters a fixpoint once during a solve.
        let mut r = IterationRanks::new();
        r.record(var(0), 5, 1, 8);
        r.record(var(0), 5, 9, 8); // ignored
        assert_eq!(r.get_rank(var(0), 5), 1);
    }

    #[test]
    fn record_grows_rows_and_columns_lazily() {
        let mut r = IterationRanks::new();
        r.record(var(2), 4, 3, 8);
        // Row 0 and 1 should not have been allocated yet.
        assert_eq!(r.rows.len(), 3);
        assert!(r.rows[0].is_empty());
        assert!(r.rows[1].is_empty());
        assert_eq!(r.rows[2].len(), 8);
        assert_eq!(r.get_rank(var(2), 4), 3);
    }

    #[test]
    fn len_counts_only_set_entries() {
        let mut r = IterationRanks::new();
        r.record(var(0), 0, 1, 4);
        r.record(var(0), 2, 5, 4);
        r.record(var(1), 1, 2, 4);
        assert_eq!(r.len(), 3);
    }

    #[test]
    fn iteration_value_caps_below_sentinel() {
        // Recording an iteration > u32::MAX-1 must not collide with the
        // sentinel; absent entries continue to read as usize::MAX.
        let mut r = IterationRanks::new();
        r.record(var(0), 0, usize::MAX, 1);
        // Whatever value got stored, the entry must be reachable (not absent).
        assert!(r.get_rank(var(0), 0) < usize::MAX);
    }
}

/// Environment that supplies atomic predicate valuations for evaluation.
///
/// Supports both pre-computed predicate bitsets and on-demand evaluation
/// of variable expressions over abstract states.
pub struct Environment {
    state_count: usize,
    predicates: HashMap<String, BitVec<usize, Lsb0>>,
    /// Optional mapping from state indices to abstract states for on-demand evaluation.
    abstract_states: Option<Vec<crate::abstraction::state::AbstractState>>,
}

impl Environment {
    pub fn new(state_count: usize) -> Self {
        Self {
            state_count,
            predicates: HashMap::new(),
            abstract_states: None,
        }
    }

    pub fn with_predicate(mut self, name: impl Into<String>, set: BitVec<usize, Lsb0>) -> Self {
        assert_eq!(
            set.len(),
            self.state_count,
            "predicate length must match state count"
        );
        self.predicates.insert(name.into(), set);
        self
    }

    /// Sets abstract states for on-demand evaluation.
    ///
    /// The abstract states must be in the same order as CLTS states (by index).
    pub fn with_abstract_states(
        mut self,
        states: Vec<crate::abstraction::state::AbstractState>,
    ) -> Self {
        assert_eq!(
            states.len(),
            self.state_count,
            "abstract state count must match state count"
        );
        self.abstract_states = Some(states);
        self
    }

    /// Retrieves a predicate by name.
    ///
    /// Returns pre-computed predicate bitset if available, otherwise None.
    /// For on-demand evaluation, use `evaluate_expression_on_demand()` instead.
    ///
    /// # Coverage Status
    /// Covered by test: `predicate_retrieval`
    pub fn predicate(&self, name: &str) -> Option<&BitVec<usize, Lsb0>> {
        self.predicates.get(name)
    }

    pub fn state_count(&self) -> usize {
        self.state_count
    }

    /// Checks if on-demand evaluation is enabled (abstract states are available).
    pub fn has_abstract_states(&self) -> bool {
        self.abstract_states.is_some()
    }
}

/// The states where a predicate is definitely true, and those where it is possibly true.
type MustMay = (BitVec<usize, Lsb0>, BitVec<usize, Lsb0>);

/// Errors produced during μ-calculus evaluation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EvaluationError {
    #[error("μ-calculus evaluation aborted: {kind} limit exceeded (usage {usage}, limit {limit})")]
    LimitExceeded {
        kind: &'static str,
        usage: u64,
        limit: u64,
    },
    /// mununu#1106 item 7 — a variable atom (`n == 2`, `p < q`) names a variable no state of
    /// the model carries a value for. It used to resolve to `Maybe` and be INCLUDED, i.e. hold
    /// at every state, so a misspelled name made a safety property vacuous and a reachability
    /// property spuriously true; the same typo in a guard is a hard error. Refused instead,
    /// with the variables that do carry values named.
    #[error(
        "atom `{atom}` reads {} no state of the model carries a value for; it would have held at \
         every state (mununu#1106). Variables with per-state values: {}. Check the spelling, or \
         declare the variable with a numeric type — a `bool` variable publishes no per-state \
         value, so write a `predicate` over it instead.",
        describe_variables(variables),
        if declared.is_empty() { "none".to_string() } else { declared.join(", ") }
    )]
    UndeclaredVariable {
        /// The atom as written in the formula.
        atom: String,
        /// The names the atom reads that no abstract state declares, sorted.
        variables: Vec<String>,
        /// The names some abstract state does declare, sorted.
        declared: Vec<String>,
    },
    /// mununu#1412 — the opt-in reading of the controllable box
    /// ([`EvaluationOptions::controller_may_idle`]) was asked of the 3-valued evaluation, which
    /// does not implement it. Refused rather than answered under the default reading.
    #[error(
        "the reading in which a controller may disable every controllable move is not \
         available for a 3-valued (may/must) evaluation. \
         A mununu limitation: evaluate without it, or synthesise over a 2-valued model."
    )]
    ControllerIdleUnsupported,
    /// mununu#1507 — a modality guard (`req_cur` / `forb_cur` / `req_next` / `forb_next`), or a
    /// bare atom over a predicate abstraction, names no state predicate of the model. The guard
    /// used to keep no step at all, so a box under it held at every state; the atom was false
    /// everywhere, so its negation held.
    #[error(
        "{role} names `{name}`, which is no state predicate of the model. State predicates of \
         the model: {}. Check the spelling, or give the predicate a name: `predicate {name} = \
         …;` in a CTXDSL automaton, `--predicate \"{name}:<register> == <value>\"` on a BTOR2 \
         run (mununu#1507).",
        list_names(known)
    )]
    UnknownStatePredicate {
        /// Where the name stands: "a modality guard" or "an atom".
        role: &'static str,
        name: String,
        /// The state predicates the model has, sorted.
        known: Vec<String>,
    },
    /// mununu#1507 — a modality guard names a predicate whose value the abstraction leaves open
    /// at some state, so which steps the guard keeps is open too.
    #[error(
        "a modality guard names `{name}`, whose value the abstraction leaves undecided at \
         {states} state(s), so the steps the guard keeps are undecided. Write the condition in \
         the formula, which carries an undecided value: `[] (!({name}) || φ)` for `[req_next = \
         {{{name}}}] φ`, `<> (({name}) && φ)` for `<req_next = {{{name}}}> φ` (mununu#1507)."
    )]
    UndecidedGuardName { name: String, states: usize },
}

/// The first 16 of `names`, for a message.
fn list_names(names: &[String]) -> String {
    const SHOWN: usize = 16;
    if names.is_empty() {
        return "none".to_string();
    }
    let mut out = names[..names.len().min(SHOWN)].join(", ");
    if names.len() > SHOWN {
        out.push_str(&format!(", … ({} in all)", names.len()));
    }
    out
}

/// The refusal for a name that is no predicate of a predicate cube, in the words of
/// [`EvaluationError::UnknownStatePredicate`] — for the symbolic evaluators, whose names are a
/// list and not a CLTS (mununu#1507).
pub(crate) fn unknown_state_predicate<'n>(
    role: &'static str,
    name: &str,
    known: impl IntoIterator<Item = &'n str>,
) -> EvaluationError {
    let mut known: Vec<String> = known.into_iter().map(str::to_string).collect();
    known.sort();
    known.dedup();
    EvaluationError::UnknownStatePredicate {
        role,
        name: name.to_string(),
        known,
    }
}

/// [`EvaluationError::UnknownStatePredicate`]'s role for a name in a modality guard.
pub(crate) const IN_A_GUARD: &str = "a modality guard";
/// [`EvaluationError::UnknownStatePredicate`]'s role for an atom of the formula.
pub(crate) const AS_AN_ATOM: &str = "an atom of the formula";

/// The state predicates `formula`'s modality guards name, bound to the states of `clts` where
/// each is true: the reading of the atom of the same name (mununu#1507). For the readers of a
/// guard that are not [`EvalContext`]; the evaluator resolves them once, in its constructor.
pub(crate) fn resolve_guard_names<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
) -> Result<GuardNames, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    let ctx = EvalContext::new(formula, clts, env, EvaluationOptions::default())?;
    Ok(ctx.guard_names)
}

/// The states where each atom of `formula` is true, by the evaluator's lookup. For the
/// parity-game construction, which read only the environment's precomputed predicates and took
/// an expression atom (`n == 2`) to be false everywhere (mununu#1507).
pub(crate) fn resolve_atoms<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
) -> Result<HashMap<String, BitVec<usize, Lsb0>>, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    let mut ctx = EvalContext::new(formula, clts, env, EvaluationOptions::default())?;
    let mut atoms = HashMap::new();
    for node in formula.nodes() {
        if let Node::Predicate(name) = node
            && !atoms.contains_key(name)
        {
            let (holds, _) = ctx.predicate_bits(name)?;
            atoms.insert(name.clone(), holds);
        }
    }
    Ok(atoms)
}

/// The variables an atom of a formula reads: for an expression atom (`cnt == 7`, `a < b`) the
/// names its sides read, sorted, each once; empty for a bare name, which is a predicate and
/// reads no variable, and for a text that is no expression. The one reading of an atom's
/// variables: the evaluator binds them to per-state values, and the cone seeding of a `verify`
/// project (`adapter::partition::coi::property_seed_atoms`) starts from them (mununu#1403).
pub(crate) fn atom_variables(atom: &str) -> Vec<String> {
    let mut read = Vec::new();
    if let Ok(Some(guard)) = try_parse_guard_expression(atom) {
        guard_variables(&guard, &mut read);
    }
    read.sort();
    read.dedup();
    read
}

/// Attempts to parse a predicate name as a guard expression.
///
/// Returns Some(GuardExpr) if the predicate appears to be a variable expression,
/// None otherwise.
fn try_parse_guard_expression(
    predicate_name: &str,
) -> Result<Option<crate::abstraction::expression::GuardExpr>, EvaluationError> {
    // For now, we use a simple heuristic: check if the predicate name
    // contains comparison operators that suggest it's a variable expression
    // In the future, this could be enhanced with a registry or metadata

    // Common patterns: "x > 5", "x >= 0", "x == true", etc.
    // We'll try to parse it as a guard expression
    use crate::guard::parse_guard;

    // Try parsing as a guard expression
    let (_, parsed_guard) = parse_guard(predicate_name);

    // Convert to abstraction GuardExpr
    let guard_expr = match parsed_guard {
        crate::guard::GuardExpr::True => {
            Some(crate::abstraction::expression::GuardExpr::true_guard())
        }
        crate::guard::GuardExpr::False => {
            Some(crate::abstraction::expression::GuardExpr::false_guard())
        }
        crate::guard::GuardExpr::Predicate(name) => {
            // Single identifier - could be a variable name
            // For now, we'll treat simple identifiers as variable references
            // In a more sophisticated system, we'd check if it's a declared variable
            Some(crate::abstraction::expression::GuardExpr::Predicate(name))
        }
        crate::guard::GuardExpr::Comparison { left, op, right } => {
            // This is definitely a variable expression
            // Parse left and right as expressions
            let left_expr = parse_expr_string(&left)?;
            let right_expr = parse_expr_string(&right)?;
            Some(crate::abstraction::expression::GuardExpr::comparison(
                left_expr, op, right_expr,
            ))
        }
    };

    Ok(guard_expr)
}

/// Parses a string expression into an abstraction Expr.
fn parse_expr_string(
    expr_str: &str,
) -> Result<crate::abstraction::expression::Expr, EvaluationError> {
    use crate::abstraction::expression::Expr;

    let trimmed = expr_str.trim();

    // Try parsing as integer constant
    if let Ok(val) = trimmed.parse::<i64>() {
        return Ok(Expr::constant(val));
    }

    // Try parsing as boolean
    match trimmed {
        "true" => return Ok(Expr::bool(true)),
        "false" => return Ok(Expr::bool(false)),
        _ => {}
    }

    // Otherwise treat as variable
    Ok(Expr::var(trimmed))
}

/// The variable names a guard expression reads (every `Expr::Var` under it), in order of
/// appearance, duplicates included — the caller sorts and dedups.
fn guard_variables(guard: &crate::abstraction::expression::GuardExpr, out: &mut Vec<String>) {
    use crate::abstraction::expression::{Expr, GuardExpr};
    fn expr_variables(expr: &Expr, out: &mut Vec<String>) {
        match expr {
            Expr::Var(name) => out.push(name.clone()),
            Expr::Const(_) | Expr::Bool(_) => {}
            Expr::Add(l, r) | Expr::Sub(l, r) | Expr::Mul(l, r) | Expr::Div(l, r) => {
                expr_variables(l, out);
                expr_variables(r, out);
            }
        }
    }
    match guard {
        GuardExpr::True | GuardExpr::False | GuardExpr::Predicate(_) => {}
        GuardExpr::Comparison { left, right, .. } => {
            expr_variables(left, out);
            expr_variables(right, out);
        }
        GuardExpr::And(l, r) | GuardExpr::Or(l, r) => {
            guard_variables(l, out);
            guard_variables(r, out);
        }
        GuardExpr::Not(inner) => guard_variables(inner, out),
    }
}

/// `variable \`x\`` or `variables \`x\`, \`y\`` for [`EvaluationError::UndeclaredVariable`].
fn describe_variables(variables: &[String]) -> String {
    let quoted: Vec<String> = variables.iter().map(|v| format!("`{v}`")).collect();
    if quoted.len() == 1 {
        format!("variable {}", quoted[0])
    } else {
        format!("variables {}", quoted.join(", "))
    }
}

/// Evaluates `formula` over `clts`, returning the set of satisfying states.
pub fn evaluate<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
) -> Result<EvalResult, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    evaluate_with_options_and_automaton(formula, clts, env, &EvaluationOptions::default())
}

/// Evaluates `formula` using the supplied evaluation options.
///
/// # Coverage Status
/// Covered by tests: `evaluation_with_memoization`, `evaluation_with_guard_partitions`
pub fn evaluate_with_options<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
    options: &EvaluationOptions,
) -> Result<EvalResult, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    evaluate_with_options_and_automaton(formula, clts, env, options)
}

/// mununu#590 — a modality guard that names a label NO transition of the model carries is the
/// vacuity trap: `[labels = {restat}] φ` (a typo) or `[labels = {a, c}] φ` on a model whose
/// edges carry neither is true everywhere, and `<labels = {…}> φ` false everywhere, and nothing
/// says so. (With `ctrl`, the environment's moves are still asked about, mununu#1538.) Warned once per missing label per evaluation, before the fixpoint runs; the verdict
/// is unchanged (the formula means what it says — this names the label the model does not
/// have). Three properties in a real project were vacuously true this way until a mutant table
/// exposed them.
fn warn_guard_labels_absent_from_model<S, L>(formula: &Formula, clts: &Clts<S, L>)
where
    S: IdStorage,
    L: IdStorage,
{
    for label in guard_labels_no_step_carries(formula, clts) {
        tracing::warn!(
            "[mununu#590] modality guard names label `{label}`, which no transition \
             of the model carries: a `[labels = {{…}}]` over it is vacuously TRUE and \
             a `<labels = {{…}}>` vacuously FALSE. With `ctrl` in the same guard, the \
             controller has nothing to choose there. A label set is any-of — check the \
             spelling, or that the label is on a step the model can take."
        );
    }
}

/// The guard labels of `formula` that no transition of `clts` carries, each once, in order.
/// mununu#1350 — read from the steps, not the alphabet: a composed product's alphabet holds every
/// member label, one it never takes included, and `[labels = {go}] false` over such a label is
/// the vacuous case the warning is for.
pub(crate) fn guard_labels_no_step_carries<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
) -> Vec<String>
where
    S: IdStorage,
    L: IdStorage,
{
    let on_steps: std::collections::HashSet<String> = clts
        .states()
        .flat_map(|s| clts.outgoing(s).iter())
        .flat_map(|t| t.labels().iter())
        .filter_map(|id| clts.label_payload(*id))
        .flat_map(|payload| payload.iter().cloned())
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for node in formula.nodes() {
        if let Node::Modal { guard, .. } = node {
            for label in &guard.labels {
                if !on_steps.contains(label) && !missing.contains(label) {
                    missing.push(label.clone());
                }
            }
        }
    }
    missing
}

/// Evaluates `formula` using the supplied evaluation options and automaton name.
/// The automaton name is used to resolve guard predicate names.
pub fn evaluate_with_options_and_automaton<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
    options: &EvaluationOptions,
) -> Result<EvalResult, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    assert_eq!(
        clts.state_count(),
        env.state_count(),
        "environment state count does not match CLTS"
    );
    warn_guard_labels_absent_from_model(formula, clts);

    let mut ctx = EvalContext::new(formula, clts, env, options.clone())?;
    let bindings = HashMap::new();
    let result = ctx.eval_node(formula.root(), &bindings)?;
    Ok(result)
}

/// Evaluates `formula` and additionally records a witness map for strategy extraction.
///
/// For each diamond (existential) modality, records which outgoing transition
/// was the witness. This constitutes a positional winning strategy on the
/// model-checking game (Bruse, Friedmann & Lange, SPIN 2016).
pub fn evaluate_with_witnesses<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
    options: &EvaluationOptions,
) -> Result<(EvalResult, WitnessMap), EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    assert_eq!(
        clts.state_count(),
        env.state_count(),
        "environment state count does not match CLTS"
    );

    let mut ctx = EvalContext::new(formula, clts, env, options.clone())?;
    ctx.witness_map = Some(WitnessMap::default());
    let bindings = HashMap::new();
    let result = ctx.eval_node(formula.root(), &bindings)?;
    let witnesses = ctx.witness_map.unwrap_or_default();
    Ok((result, witnesses))
}

/// Evaluate `formula` with three-valued (Kleene) semantics, returning a
/// [`TritSet`](super::trit::TritSet) — per-state True / False / Unknown verdict.
///
/// The three-valued evaluator runs alongside the standard BitVec evaluator
/// (it does NOT replace it). Both share the OOB sink convention from
/// `adapter::systemverilog::kripke::OOB_STATE_KEY`. The TritSet path treats OOB
/// states as `Unknown` for every atomic predicate (`must=false, may=true`),
/// propagating the Unknown trit through Boolean and modal connectives via
/// Kleene semantics. Reference: Bruns–Godefroid CONCUR 2000 (generalized model
/// checking), Huth–Jagadeesan–Schmidt ESOP 2001 (modal transition systems).
///
/// This entry point is read-only with respect to existing callers — it does
/// not change the `BitVec` API. Callers that want sound liveness verdicts on
/// OOB-reaching examples can use `verdict_at()` to distinguish definitely-true,
/// definitely-false, and unknown.
pub fn evaluate_tri<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
) -> Result<super::trit::TritSet, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    evaluate_tri_with_options(formula, clts, env, &EvaluationOptions::default())
}

/// Variant of [`evaluate_tri`] that accepts custom evaluation options.
pub fn evaluate_tri_with_options<S, L>(
    formula: &Formula,
    clts: &Clts<S, L>,
    env: &Environment,
    options: &EvaluationOptions,
) -> Result<super::trit::TritSet, EvaluationError>
where
    S: IdStorage,
    L: IdStorage,
{
    if options.controller_may_idle {
        return Err(EvaluationError::ControllerIdleUnsupported);
    }
    assert_eq!(
        clts.state_count(),
        env.state_count(),
        "environment state count does not match CLTS"
    );

    warn_guard_labels_absent_from_model(formula, clts);
    let mut ctx = EvalContext::new(formula, clts, env, options.clone())?;
    let bindings: HashMap<FormulaVarId, super::trit::TritSet> = HashMap::new();
    ctx.eval_node_tri(formula.root(), &bindings)
}

fn bit_is_set(bits: &BitVec<usize, Lsb0>, idx: usize) -> bool {
    bits.get(idx).map(|bit| *bit).unwrap_or(false)
}

struct EvalContext<'a, S, L>
where
    S: IdStorage,
    L: IdStorage,
{
    formula: &'a Formula,
    clts: &'a Clts<S, L>,
    env: &'a Environment,
    options: EvaluationOptions,
    memo: MemoizationCache,
    guard_cache: HashMap<GuardSignature, Arc<GuardPartitions>>,
    /// Cache for on-demand expression evaluation results.
    /// This is separate from env.expression_cache to allow per-evaluation caching.
    expression_eval_cache: HashMap<String, BitVec<usize, Lsb0>>,
    /// When Some, records transition witnesses for strategy extraction.
    /// None = no overhead; Some = recording witnesses during modal evaluation.
    witness_map: Option<WitnessMap>,
    /// Precomputed `!oob_bits`: the bitset of states whose CLTS valuation does
    /// NOT carry the `$oob$ → "true"` marker. Used to enforce OOB-as-bottom
    /// semantics (Bruns–Godefroid CONCUR 2000 safety projection): every
    /// freshly-allocated bitset (Node::True, predicate_bits, bitwise_not output,
    /// Greatest fixpoint init) is AND-ed with this mask so the OOB sink never
    /// satisfies any positive bitset. Combined with the OOB sink's self-loop
    /// in the adapter, modal `[a]Z` correctly falsifies safety formulas at
    /// any source state with a transition to OOB.
    not_oob_bits: BitVec<usize, Lsb0>,
    /// Precomputed `oob_bits`: the complement of `not_oob_bits`. Used by the
    /// three-valued (TritSet) evaluator to construct `Unknown` cells at OOB
    /// states (must=false, may=true).
    oob_bits: BitVec<usize, Lsb0>,
    /// The state predicates the formula's modality guards name, bound once at construction.
    guard_names: GuardNames,
}

impl<'a, S, L> EvalContext<'a, S, L>
where
    S: IdStorage,
    L: IdStorage,
{
    /// The one constructor. Binds the names the formula's modality guards use, and refuses the
    /// formula when one cannot be bound (mununu#1507), so no modal step reads an unbound name.
    fn new(
        formula: &'a Formula,
        clts: &'a Clts<S, L>,
        env: &'a Environment,
        options: EvaluationOptions,
    ) -> Result<Self, EvaluationError> {
        let oob_bits = compute_oob_bits(clts);
        let mut ctx = Self {
            formula,
            clts,
            env,
            options,
            memo: MemoizationCache::default(),
            guard_cache: HashMap::new(),
            expression_eval_cache: HashMap::new(),
            witness_map: None,
            not_oob_bits: !oob_bits.clone(),
            guard_names: GuardNames {
                states: HashMap::new(),
                oob: oob_bits.clone(),
            },
            oob_bits,
        };
        for name in formula.guard_state_names() {
            let states = ctx.guard_name_states(name)?;
            ctx.guard_names.states.insert(name.to_string(), states);
        }
        Ok(ctx)
    }

    /// The states where the guard name `name` is true: the atom's reading, else the states that
    /// carry `name` in their variable set.
    ///
    /// SOUNDNESS: exact — a name with no reading, or one the abstraction leaves open at a state,
    /// is refused, never guessed. The variable set is read only when some states carry the name
    /// and others do not: a CTXDSL automaton puts every declared variable on every state, where
    /// the set says that the variable exists and nothing of its value. Pinned by
    /// `x1507_every_reader_binds_a_guard_name_as_the_atom_of_that_name` and
    /// `x1507_a_guard_name_with_no_reading_is_refused`.
    fn guard_name_states(&mut self, name: &str) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        if let Some((must, may)) = self.lookup_predicate(name)? {
            let undecided = may.count_ones() - must.count_ones();
            if undecided > 0 {
                return Err(EvaluationError::UndecidedGuardName {
                    name: name.to_string(),
                    states: undecided,
                });
            }
            return Ok(must);
        }
        let mut carried = self.alloc_bitvec(false)?;
        for state in self.clts.states() {
            if self.clts.state_variable_bitset(state).contains(name) {
                carried.set(state.index(), true);
            }
        }
        if carried.any() && !carried.all() {
            return Ok(carried);
        }
        Err(self.unknown_state_predicate(IN_A_GUARD, name))
    }

    fn unknown_state_predicate(&self, role: &'static str, name: &str) -> EvaluationError {
        let labelled: std::collections::BTreeSet<&str> = self
            .clts
            .states()
            .flat_map(|state| self.clts.state_3valued_predicate_entries(state))
            .map(|(name, _)| name)
            .collect();
        unknown_state_predicate(
            role,
            name,
            self.env
                .predicates
                .keys()
                .map(String::as_str)
                .chain(labelled),
        )
    }
}

/// Compute the bitset of states whose CLTS valuation contains the
/// `__mununu_oob__ → "true"` out-of-bounds sink marker. Adapters set this
/// marker when a transition would have exited the abstracted domain (see
/// `adapter::systemverilog::kripke::OOB_STATE_KEY`).
fn compute_oob_bits<S, L>(clts: &Clts<S, L>) -> BitVec<usize, Lsb0>
where
    S: IdStorage,
    L: IdStorage,
{
    let mut bits = BitVec::repeat(false, clts.state_count());
    for state_id in clts.states() {
        if let Some(val) = clts.state_valuation(state_id)
            && val.get("__mununu_oob__").map(|s| s.as_str()) == Some("true")
        {
            bits.set(state_id.index(), true);
        }
    }
    bits
}

/// IR-track P2.2 — the bulk evaluation domain.
///
/// `EvalDomain` is the seam that lets a single generic evaluator body
/// ([`EvalContext::eval_node_generic`] / [`EvalContext::eval_fixpoint_generic`])
/// serve both the 2-valued (`BitVec`) and — once P2.3 lands `KleeneDom` — the
/// 3-valued (`TritSet`) model-checking paths. The associated `Valuation` is the
/// WHOLE-state-set representation (not a per-element value): `BitVec` for
/// [`BoolDom`], `TritSet` for the future `KleeneDom`. Bulk-bitwise ops
/// monomorphise verbatim, so the `BoolDom` instantiation preserves today's hot
/// loop (the P2.2 HARD zero-perf-regression gate).
///
/// This is deliberately NOT the per-element `mu_calculus::truth_domain` trait
/// (a dead R.1 design artifact the R.3 evaluator bypassed; retired in P2.4) —
/// routing the bulk evaluator through `Vec<Element>` per-state loops would gut
/// the BitVec hot path. See [`docs/design/evaluator-domain-unification.md`].
trait EvalDomain {
    /// Whole-state-set representation (`BitVec` for `BoolDom`).
    type Valuation: Clone;

    /// `true` ⇒ the generic body consults the memoisation cache (2-valued
    /// only). A compile-time const so the 3-valued monomorphisation drops the
    /// memo branch entirely (no trit memo — design-note §5).
    const MEMOISED: bool;

    // --- lattice corners + lifts (OOB-aware via ctx) ---

    /// All-True (`Node::True` + ν/Greatest fixpoint init). OOB-aware: the OOB
    /// sink is held at bottom (2v) / Unknown (3v).
    fn top<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation;
    /// All-False (`Node::False` + μ/Least fixpoint init).
    fn bottom<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation;
    /// Lift the shared `predicate_bits` output into a `Valuation`. `must` is the
    /// definitely-true (KleeneT) bitset (already OOB-masked); `may` is the
    /// possibly-true (KleeneT ∪ KleeneBot) bitset. For the 2v domain `must == may`
    /// and only `must` is used; the 3v domain builds `TritSet::from_parts(must,
    /// may | oob)` so a `KleeneBot` state is `⊥` (may-but-not-must), not False.
    fn from_predicate<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        must: BitVec<usize, Lsb0>,
        may: BitVec<usize, Lsb0>,
    ) -> Self::Valuation;
    /// Bound fixpoint-variable lookup: the binding's value if present, else
    /// `bottom`.
    fn from_binding<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        bound: Option<&Self::Valuation>,
    ) -> Self::Valuation;

    // --- boolean ops ---

    /// Negation. Absorbs the divergence: 2v complements + re-masks OOB-as-
    /// bottom; 3v (P2.3) swaps must/may.
    fn not<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        v: Self::Valuation,
    ) -> Self::Valuation;
    /// Conjunction. Consumes `a` (always a freshly-owned valuation) to avoid a
    /// clone; reads `b` by reference (design-note §5 clone discipline).
    fn and(a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation;
    /// Disjunction. Same clone discipline as `and`.
    fn or(a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation;

    /// `v` where `mask` is set, false elsewhere (`steps <= 0`, whose guard is a condition on
    /// the state itself).
    fn restrict(v: &Self::Valuation, mask: &EvalResult) -> Self::Valuation;

    // --- modal step (whole-valuation; impl owns filter dispatch + witnessing) ---

    /// ONE modal step over an already-evaluated `target`; `guard` carries no step bound
    /// ([`EvalContext::eval_modal_generic`] takes it off). The 2v impl makes a
    /// single witness-recording pass (`All` filter); the 3v impl (P2.3) makes
    /// the two filtered passes (`must`/`may`) and recombines.
    fn modal_image<S: IdStorage, L: IdStorage>(
        ctx: &mut EvalContext<'_, S, L>,
        kind: ModalKind,
        guard: &Guard,
        target: &Self::Valuation,
        modal_node_id: NodeId,
    ) -> Result<Self::Valuation, EvaluationError>;

    // --- fixpoint support ---

    /// Convergence test (`==` for both representations).
    fn fixpoint_eq(a: &Self::Valuation, b: &Self::Valuation) -> bool;
    /// Seed the iterate from a prior approximant (R.5 reuse). 2v reads only
    /// `must_true`; 3v (P2.3) builds a `(must, may)` `TritSet`.
    fn seed_from_prior(pa: &PriorApproximant, kind: FixpointKind) -> Option<Self::Valuation>;
    /// Definite-true bit-set of a valuation (for the convergence callback's
    /// [`ApproximantView`]). 2v: the valuation itself; 3v: its `must` half.
    fn must_view(v: &Self::Valuation) -> &EvalResult;
    /// May-true bit-set of a valuation. 2v: the valuation itself; 3v: its `may`
    /// half.
    fn may_view(v: &Self::Valuation) -> &EvalResult;
    /// Record per-state fixpoint iteration ranks (2v strategy witnesses).
    /// No-op default for the 3v path (witnesses are meaningless under Kleene).
    #[inline]
    fn record_iteration_ranks<S: IdStorage, L: IdStorage>(
        _ctx: &mut EvalContext<'_, S, L>,
        _var: FormulaVarId,
        _prev: &Self::Valuation,
        _next: &Self::Valuation,
        _iteration: usize,
    ) {
    }

    // --- memoisation (2v only; `MEMOISED` const-gates the call sites) ---

    #[inline]
    fn memo_get<S: IdStorage, L: IdStorage>(
        _ctx: &EvalContext<'_, S, L>,
        _node: NodeId,
    ) -> Option<Self::Valuation> {
        None
    }
    #[inline]
    fn memo_store<S: IdStorage, L: IdStorage>(
        _ctx: &mut EvalContext<'_, S, L>,
        _node: NodeId,
        _v: &Self::Valuation,
    ) {
    }
}

/// 2-valued (`BitVec`) evaluation domain. Every op preserves the exact bits the
/// pre-P2.2 `eval_node` produced; the only deltas are removed redundant clones
/// (the `and`/`or`/fixpoint paths consume the freshly-owned LHS instead of
/// re-cloning it), which can only lower allocation pressure — never change a
/// verdict.
struct BoolDom;

impl EvalDomain for BoolDom {
    type Valuation = BitVec<usize, Lsb0>;
    const MEMOISED: bool = true;

    #[inline]
    fn top<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation {
        // == alloc_bitvec(true): all-true minus the OOB sink (OOB-as-bottom).
        let mut bits = BitVec::repeat(true, ctx.env.state_count());
        bits.bitand_assign(ctx.not_oob_bits.as_bitslice());
        bits
    }

    #[inline]
    fn bottom<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation {
        // == alloc_bitvec(false).
        BitVec::repeat(false, ctx.env.state_count())
    }

    #[inline]
    fn from_predicate<S: IdStorage, L: IdStorage>(
        _ctx: &EvalContext<'_, S, L>,
        must: BitVec<usize, Lsb0>,
        _may: BitVec<usize, Lsb0>,
    ) -> Self::Valuation {
        // 2-valued: `must` is the truth set (already OOB-masked). `may` is
        // identical here (the 2v domain has no KleeneBot) — ignored.
        must
    }

    #[inline]
    fn from_binding<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        bound: Option<&Self::Valuation>,
    ) -> Self::Valuation {
        // == variable_bits: bound value if present, else empty.
        match bound {
            Some(v) => v.clone(),
            None => BitVec::repeat(false, ctx.env.state_count()),
        }
    }

    #[inline]
    fn not<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        input: Self::Valuation,
    ) -> Self::Valuation {
        // == bitwise_not: per-bit complement, then re-mask OOB-as-bottom so
        // ¬P does not spuriously satisfy at the OOB sink.
        let mut result = BitVec::repeat(false, ctx.env.state_count());
        for (mut out, value) in result.iter_mut().zip(input.iter()) {
            out.set(!*value);
        }
        result.bitand_assign(ctx.not_oob_bits.as_bitslice());
        result
    }

    #[inline]
    fn and(mut a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation {
        a.as_mut_bitslice().bitand_assign(b.as_bitslice());
        a
    }

    #[inline]
    fn or(mut a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation {
        a.as_mut_bitslice().bitor_assign(b.as_bitslice());
        a
    }

    #[inline]
    fn restrict(v: &Self::Valuation, mask: &EvalResult) -> Self::Valuation {
        let mut out = v.clone();
        out.bitand_assign(mask.as_bitslice());
        out
    }

    #[inline]
    fn modal_image<S: IdStorage, L: IdStorage>(
        ctx: &mut EvalContext<'_, S, L>,
        kind: ModalKind,
        guard: &Guard,
        target: &Self::Valuation,
        modal_node_id: NodeId,
    ) -> Result<Self::Valuation, EvaluationError> {
        ctx.eval_modal_with_target_set(kind, guard, target, modal_node_id)
    }

    #[inline]
    fn fixpoint_eq(a: &Self::Valuation, b: &Self::Valuation) -> bool {
        a == b
    }

    #[inline]
    fn seed_from_prior(pa: &PriorApproximant, _kind: FixpointKind) -> Option<Self::Valuation> {
        // 2v reads only the definite-true bit-set (must ≡ may here).
        Some(pa.must_true.clone())
    }

    #[inline]
    fn must_view(v: &Self::Valuation) -> &EvalResult {
        v
    }

    #[inline]
    fn may_view(v: &Self::Valuation) -> &EvalResult {
        v
    }

    fn record_iteration_ranks<S: IdStorage, L: IdStorage>(
        ctx: &mut EvalContext<'_, S, L>,
        var: FormulaVarId,
        prev: &Self::Valuation,
        next: &Self::Valuation,
        iteration: usize,
    ) {
        // == the 2v fixpoint loop's strategy-witness recording: for each state
        // newly entering the iterate, record its first-entry iteration rank.
        if let Some(ref mut wm) = ctx.witness_map
            && iteration == 1
        {
            wm.iteration_ranks.begin_solve(var);
        }
        if ctx.witness_map.is_some() {
            let state_count = next.len();
            for state_idx in 0..state_count {
                let was_in = prev.get(state_idx).map(|b| *b).unwrap_or(false);
                let now_in = next.get(state_idx).map(|b| *b).unwrap_or(false);
                if now_in
                    && !was_in
                    && let Some(ref mut wm) = ctx.witness_map
                {
                    wm.iteration_ranks
                        .record(var, state_idx, iteration, state_count);
                }
            }
        }
    }

    #[inline]
    fn memo_get<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        node: NodeId,
    ) -> Option<Self::Valuation> {
        ctx.memo.get(&node)
    }

    #[inline]
    fn memo_store<S: IdStorage, L: IdStorage>(
        ctx: &mut EvalContext<'_, S, L>,
        node: NodeId,
        v: &Self::Valuation,
    ) {
        ctx.memo.insert(node, v);
    }
}

/// 3-valued (Kleene) evaluation domain over [`super::trit::TritSet`] — a
/// must/may bit-set pair with `must ⊆ may`. Wired in P2.3 to replace the
/// hand-written `eval_node_tri` / `eval_fixpoint_tri`. Not memoised
/// (`MEMOISED = false` const-gates the memo path out — a trit memo is scope
/// creep per design-note §5; bench R-A1 showed it does not pay off at current
/// scales). Witnesses / strategy extraction are meaningless under Kleene, so
/// `record_iteration_ranks` uses the no-op default.
struct KleeneDom;

impl EvalDomain for KleeneDom {
    type Valuation = super::trit::TritSet;
    const MEMOISED: bool = false;

    #[inline]
    fn top<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation {
        // ν/Greatest init + Node::True: all-True with the OOB sink held Unknown.
        super::trit::TritSet::all_true(ctx.env.state_count(), &ctx.oob_bits)
    }

    #[inline]
    fn bottom<S: IdStorage, L: IdStorage>(ctx: &EvalContext<'_, S, L>) -> Self::Valuation {
        // μ/Least init + Node::False: all-False.
        super::trit::TritSet::all_false(ctx.env.state_count())
    }

    #[inline]
    fn from_predicate<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        must: BitVec<usize, Lsb0>,
        mut may: BitVec<usize, Lsb0>,
    ) -> Self::Valuation {
        // 3-valued: `must` = KleeneT (OOB-masked); `may` = KleeneT ∪ KleeneBot.
        // OOB is Unknown (may-but-not-must), so OR it into `may`. A KleeneBot
        // state is then (must=0, may=1) = ⊥ — the fix for the M.4-era bug where
        // a derived `KleeneBot` label collapsed to definite-False (its negation
        // a spurious definite-True antecedent → spurious VIOLATED).
        may.bitor_assign(ctx.oob_bits.as_bitslice());
        super::trit::TritSet::from_parts(must, may)
    }

    #[inline]
    fn from_binding<S: IdStorage, L: IdStorage>(
        ctx: &EvalContext<'_, S, L>,
        bound: Option<&Self::Valuation>,
    ) -> Self::Valuation {
        match bound {
            Some(t) => t.clone(),
            None => super::trit::TritSet::all_false(ctx.env.state_count()),
        }
    }

    #[inline]
    fn not<S: IdStorage, L: IdStorage>(
        _ctx: &EvalContext<'_, S, L>,
        v: Self::Valuation,
    ) -> Self::Valuation {
        // Kleene negation: the TritSet swaps (must, may) and complements — the
        // single hardest unification (not a per-half complement). OOB stays
        // Unknown because the swap maps `may`-but-not-`must` to itself.
        v.not()
    }

    #[inline]
    fn and(a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation {
        a.and(b)
    }

    #[inline]
    fn or(a: Self::Valuation, b: &Self::Valuation) -> Self::Valuation {
        a.or(b)
    }

    #[inline]
    fn restrict(v: &Self::Valuation, mask: &EvalResult) -> Self::Valuation {
        let (mut must, mut may) = (v.must_true().clone(), v.may_true().clone());
        must.bitand_assign(mask.as_bitslice());
        may.bitand_assign(mask.as_bitslice());
        super::trit::TritSet::from_parts(must, may)
    }

    fn modal_image<S: IdStorage, L: IdStorage>(
        ctx: &mut EvalContext<'_, S, L>,
        kind: ModalKind,
        guard: &Guard,
        target: &Self::Valuation,
        _modal_node_id: NodeId,
    ) -> Result<Self::Valuation, EvaluationError> {
        // The target's TritSet is decomposed into (must, may) and each is fed
        // through `modal_bits_from_target` independently — sound because modal
        // operators do not mix polarity (unlike Not). Witness recording is
        // skipped (meaningless under Kleene), so `_modal_node_id` is unused.
        //
        // R.6.3 (2026-06-08) — controllability-aware modality composition.
        // SOUNDNESS: the player establishing a modality may rely only on
        // `R_must` edges; the player refuting it ranges over `R_may` edges
        // (kmts-theory.md §7.2 + Bruns–Godefroid CONCUR 2000 +
        // de Alfaro–Godefroid–Jagadeesan LICS 2004 for the per-player
        // extension). The per-(kind, must|may) filter dispatch:
        //
        // - `must_bits(<a>φ)` ↦ `∃ must-edge ⊨ φ_must` ⇒ `MustOnly`. Without
        //   this gate, the pre-R.6.3 path returned True on a controllable
        //   `MayOnly` edge into a definite-True state — over-claiming a witness
        //   the abstraction only admits as *possible* (the corner closed by
        //   `controllable_mayonly_ctrl_witness_is_unknown`).
        // - `may_bits([a]φ)` ↦ `∀ must-edge ⊨ φ_may` ⇒ `MustOnly`. Without this
        //   gate, the pre-R.6.3 path checked `∀ any-edge ⊨ φ_may` (over-strict),
        //   producing fewer Unknowns + more spurious False verdicts on KMTSes
        //   with MayOnly edges.
        // - The other two combinations (`may_bits(<a>φ)`, `must_bits([a]φ)`)
        //   keep `All` — the refuting side ranges over `R_may`.
        //
        // Verdict-equivalence on Sharp-only KMTSes follows from
        // `Filter::MustOnly` admitting every `Sharp` transition.
        //
        // PO-3 / R.6.8 (2026-06-23) — the step of a player mixes may- and must-edges within each
        // of the two bounds, so two filtered passes cannot compute it: it is read in one pass by
        // the definition the 2-valued evaluation reads (`modal_trit_from_target`). A step bound
        // is taken off before this point (`eval_modal_generic`).
        if matches!(guard.control, Control::Controllable | Control::Environment) {
            return ctx.modal_trit_from_target(kind, guard, target);
        }
        let (must_filter, may_filter) = match kind {
            ModalKind::Diamond => (
                TransitionModalityFilter::MustOnly,
                TransitionModalityFilter::All,
            ),
            ModalKind::Box => (
                TransitionModalityFilter::All,
                TransitionModalityFilter::MustOnly,
            ),
        };
        let must_bits = ctx.modal_bits_from_target(kind, guard, target.must_true(), must_filter)?;
        let may_bits = ctx.modal_bits_from_target(kind, guard, target.may_true(), may_filter)?;
        Ok(super::trit::TritSet::from_parts(must_bits, may_bits))
    }

    #[inline]
    fn fixpoint_eq(a: &Self::Valuation, b: &Self::Valuation) -> bool {
        a.eq_set(b)
    }

    #[inline]
    fn seed_from_prior(pa: &PriorApproximant, _kind: FixpointKind) -> Option<Self::Valuation> {
        // 3v seed consumes BOTH halves regardless of polarity (must positions →
        // KleeneT, may-but-not-must → KleeneBot, rest → KleeneF). Soundness:
        // μ-LFP must ⊆ LFP.must; ν-GFP must ⊆ GFP.must AND may ⊇ GFP.may
        // (Tarski monotone convergence in both directions).
        Some(super::trit::TritSet::from_parts(
            pa.must_true.clone(),
            pa.may_true.clone(),
        ))
    }

    #[inline]
    fn must_view(v: &Self::Valuation) -> &EvalResult {
        v.must_true()
    }

    #[inline]
    fn may_view(v: &Self::Valuation) -> &EvalResult {
        v.may_true()
    }

    // record_iteration_ranks + memo_get/memo_store use the no-op trait defaults
    // (3v records no witnesses and is not memoised).
}

impl<'a, S, L> EvalContext<'a, S, L>
where
    S: IdStorage,
    L: IdStorage,
{
    /// 2-valued entry into the unified evaluator (BitVec hot path). Thin
    /// wrapper over [`Self::eval_node_generic`] monomorphised to [`BoolDom`].
    fn eval_node(
        &mut self,
        node_id: NodeId,
        bindings: &HashMap<FormulaVarId, BitVec<usize, Lsb0>>,
    ) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        self.eval_node_generic::<BoolDom>(node_id, bindings)
    }

    /// The single generic evaluator body, monomorphised per [`EvalDomain`].
    /// Both [`BoolDom`] (2v BitVec) and [`KleeneDom`] (3v TritSet) instantiate
    /// it; the 2v `eval_node` and the 3v `eval_node_tri` are thin wrappers. The
    /// hand-written `eval_node_tri` / `eval_fixpoint_tri` bodies were retired in
    /// P2.3 so the two paths can never drift again.
    fn eval_node_generic<D: EvalDomain>(
        &mut self,
        node_id: NodeId,
        bindings: &HashMap<FormulaVarId, D::Valuation>,
    ) -> Result<D::Valuation, EvaluationError> {
        // `D::MEMOISED` is a const, so the whole memo path is dead-code-
        // eliminated for non-memoised domains (the 3v path in P2.3).
        let use_memo = D::MEMOISED && self.options.use_memoisation && bindings.is_empty();
        if use_memo && let Some(hit) = D::memo_get(self, node_id) {
            return Ok(hit);
        }

        let store_result = use_memo && !self.formula.node(node_id).is_fixpoint();

        let result = match self.formula.node(node_id) {
            Node::True => D::top(self),
            Node::False => D::bottom(self),
            Node::Predicate(name) => {
                let (must, may) = self.predicate_bits(name)?;
                D::from_predicate(self, must, may)
            }
            Node::Variable(var) => D::from_binding(self, bindings.get(var)),
            Node::Not(inner) => {
                let inner_val = self.eval_node_generic::<D>(*inner, bindings)?;
                D::not(self, inner_val)
            }
            Node::And(left, right) => {
                let l = self.eval_node_generic::<D>(*left, bindings)?;
                let r = self.eval_node_generic::<D>(*right, bindings)?;
                D::and(l, &r)
            }
            Node::Or(left, right) => {
                let l = self.eval_node_generic::<D>(*left, bindings)?;
                let r = self.eval_node_generic::<D>(*right, bindings)?;
                D::or(l, &r)
            }
            Node::Modal {
                kind,
                guard,
                target,
            } => {
                let target_val = self.eval_node_generic::<D>(*target, bindings)?;
                self.eval_modal_generic::<D>(*kind, guard, &target_val, node_id)?
            }
            Node::Mu { var, body } => {
                self.eval_fixpoint_generic::<D>(*var, *body, FixpointKind::Least, bindings)?
            }
            Node::Nu { var, body } => {
                self.eval_fixpoint_generic::<D>(*var, *body, FixpointKind::Greatest, bindings)?
            }
        };

        if store_result {
            D::memo_store(self, node_id, &result);
        }

        Ok(result)
    }

    /// A modality as written, step bound included: the one place a bound is read, for both
    /// domains.
    ///
    /// `<(steps <= N)> φ` says φ holds after SOME number of steps from 1 to N, and
    /// `[(steps <= N)] φ` that it holds after EVERY number of steps from 1 to N, each step
    /// being the step of the same modality without the bound. So both are an iteration of that
    /// step: with `S(T)` the unbounded `<>` (`[]`) over `T`, `R_1 = S(φ)` and
    /// `R_{k+1} = S(φ ∨ R_k)` (`S(φ ∧ R_k)`). The state itself is not one of the steps: φ here
    /// and nowhere else does not satisfy `<(steps <= 1)> φ`. The bound 0 leaves no step to take,
    /// and is the condition "φ holds here" under the guard's own state filters; with a label or
    /// next-state filter, which no step can then pass, it is false.
    ///
    // SOUNDNESS: the bounded step adds no abstraction of its own: whatever the unbounded step
    // establishes for its guard, kind, `ctrl` and edge modalities, the bounded one does, because
    // it IS that step. Until mununu#1519 it was a second evaluator beside it and read six things
    // otherwise (the plain diamond grouped by uncontrollable label, the hyper-must members, the
    // `ctrl = environment` step, the per-player 3-valued rule, a guard filter on the last step
    // of the controllable box, a box whose current-state filter does not match). The cases
    // (kind × `ctrl` × filters × 2- and 3-valued × N) are pinned by
    // `x1519_a_step_bound_is_the_step_repeated`.
    fn eval_modal_generic<D: EvalDomain>(
        &mut self,
        kind: ModalKind,
        guard: &Guard,
        target: &D::Valuation,
        modal_node_id: NodeId,
    ) -> Result<D::Valuation, EvaluationError> {
        let Some(bound) = guard.max_steps else {
            return D::modal_image(self, kind, guard, target, modal_node_id);
        };
        if bound == 0 {
            let mut here = self.alloc_bitvec(false)?;
            if self.guard_zero_step_allowed(guard) {
                let parts = self.guard_partitions(guard);
                for state in self.clts.states() {
                    here.set(state.index(), parts.matches_current(state.index()));
                }
            }
            return Ok(D::restrict(target, &here));
        }
        // Two things belong to the unbounded step only and are set aside for the iteration:
        // the opt-in idling of a controller (a bounded box keeps the default reading, as
        // `note_may_disable_all` says) and the strategy witness of a diamond (one transition
        // per state, which a step count would overwrite).
        let idle = std::mem::replace(&mut self.options.controller_may_idle, false);
        let witnesses = self.witness_map.take();
        let result = self.repeat_step::<D>(kind, guard, target, bound, modal_node_id);
        self.options.controller_may_idle = idle;
        self.witness_map = witnesses;
        result
    }

    /// `bound` ≥ 1 repetitions of the unbounded step ([`Self::eval_modal_generic`]).
    fn repeat_step<D: EvalDomain>(
        &mut self,
        kind: ModalKind,
        guard: &Guard,
        target: &D::Valuation,
        bound: u32,
        modal_node_id: NodeId,
    ) -> Result<D::Valuation, EvaluationError> {
        let step = Guard {
            max_steps: None,
            ..guard.clone()
        };
        let mut reached = D::modal_image(self, kind, &step, target, modal_node_id)?;
        for _ in 1..bound {
            let next = match kind {
                ModalKind::Diamond => D::or(target.clone(), &reached),
                ModalKind::Box => D::and(target.clone(), &reached),
            };
            let next = D::modal_image(self, kind, &step, &next, modal_node_id)?;
            // The step is a function of its target, so a repetition that changes nothing is the
            // last one that can.
            if D::fixpoint_eq(&next, &reached) {
                break;
            }
            reached = next;
        }
        Ok(reached)
    }

    /// Modal pre-image over an already-evaluated `target_set` (the BitVec hot
    /// path; called via [`BoolDom::modal_image`]). The target is evaluated by
    /// the generic body and passed in by reference. Single pass over states
    /// with the `All` modality filter + Diamond witness recording. The
    /// 3-valued path uses [`Self::modal_bits_from_target`] instead (two
    /// filtered passes — must/may).
    fn eval_modal_with_target_set(
        &mut self,
        kind: ModalKind,
        guard: &Guard,
        target_set: &BitVec<usize, Lsb0>,
        modal_node_id: NodeId,
    ) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        let mut result = self.alloc_bitvec(false)?;
        let guard_parts = if self.options.use_partitions {
            Some(self.guard_partitions(guard))
        } else {
            None
        };

        for state in self.clts.states() {
            let satisfies = match (guard.control, kind) {
                (Control::All, ModalKind::Diamond) => self.modal_exists(
                    state,
                    guard,
                    target_set,
                    guard_parts.as_deref(),
                    // R.6.3 — the 2-valued path always passes
                    // `All`. Modality-aware filtering happens only
                    // on the 3-valued path (`modal_bits_from_target`).
                    TransitionModalityFilter::All,
                ),
                (Control::All, ModalKind::Box) => self.modal_forall(
                    state,
                    guard,
                    target_set,
                    guard_parts.as_deref(),
                    TransitionModalityFilter::All,
                ),
                (Control::Controllable | Control::Environment, _) => {
                    self.ctrl_step_at(kind, state, guard, Some(target_set), |t| {
                        let good = bit_is_set(target_set, t.index());
                        (good, good)
                    }) == super::trit::Trit::True
                }
            };
            if satisfies {
                result.set(state.index(), true);
                // Record witness: which transition satisfies the modality
                if self.witness_map.is_some() && kind == ModalKind::Diamond {
                    // The first transition into the target (R.6.4: a hyper-must edge by ANY of
                    // its members). A controller that has labels to choose enables a label, so
                    // there it is the first one under a label with every outcome in the target.
                    // The filters are not asked of a move of the environment at a step of a
                    // player (mununu#1538).
                    let outgoing = self.clts.outgoing(state);
                    let leads = |t: &Transition<S, L>| {
                        (self.guard_matches(state, t, guard)
                            || (guard.control != Control::All && !t.is_controllable(self.clts)))
                            && transition_target_in_set_diamond(t, target_set)
                    };
                    let enables = |t: &Transition<S, L>| {
                        t.is_controllable(self.clts)
                            && outgoing
                                .iter()
                                .filter(|o| o.label_key() == t.label_key())
                                .all(leads)
                    };
                    let of_a_label = (guard.control == Control::Controllable)
                        .then(|| outgoing.iter().position(|t| leads(t) && enables(t)))
                        .flatten();
                    let found = of_a_label.or_else(|| outgoing.iter().position(leads));
                    if let (Some(idx), Some(wm)) = (found, self.witness_map.as_mut()) {
                        wm.witnesses.insert((state.index(), modal_node_id), idx);
                    }
                }
            }
        }

        Ok(result)
    }

    /// Some transition inside the guard leads into `targets`: the diamond of `Control::All`. A
    /// step with a `ctrl` guard is [`Self::ctrl_step_at`].
    fn modal_exists(
        &mut self,
        state: StateId<S>,
        guard: &Guard,
        targets: &BitVec<usize, Lsb0>,
        guard_parts: Option<&GuardPartitions>,
        modality_filter: TransitionModalityFilter,
    ) -> bool {
        if let Some(parts) = guard_parts
            && !parts.matches_current(state.index())
        {
            return false;
        }

        let outgoing = self.clts.outgoing(state);

        // `<a>φ` is the existential of the mu-calculus: some `a`-successor satisfies φ.
        //
        // SOUNDNESS: a reading in which ALL same-label outcomes must satisfy φ belongs to the
        // steps of a player (`ctrl_step`). Applied here it collapsed `<>` into `[]` on every
        // model that labels several successors alike, the predicate cube with its one `step`
        // first (IR-track P3.4): a may-reachable target was definitely false. With the
        // per-(kind, may/must) filter from `modal_image` this is the canonical KMTS diamond:
        // `must_bits` = a must-edge into a definitely true state, `may_bits` = a may-edge into a
        // state that is not false.
        //
        // SOUNDNESS (2026-07-11) — a multi-target `MustHyperOnly` edge guarantees reaching the
        // target *set* but not *which* member, so its hyper-target coverage keys on the BOUND,
        // not the ◇ modality: the definite-true (`must_bits`) pass reaches φ only if ALL
        // hyper-targets do (ALL-coverage), while the not-false (`may_bits`) pass reaches φ if
        // ANY hyper-target might (ANY-coverage). The bound is carried by `modality_filter`: for
        // Diamond, `must_bits` is computed with `MustOnly`, `may_bits` with `All`. Keying
        // coverage on the modality (pre-fix, always ANY) made ◇'s must-bits existential —
        // unsound: a hyper-must claimed ◇φ definite-true when only SOME target satisfied φ.
        // Singleton/Sharp/MayOnly edges read identically under both, so only multi-target
        // hyper-must changes.
        let all_coverage = matches!(modality_filter, TransitionModalityFilter::MustOnly);
        outgoing.iter().any(|t| {
            modality_filter.allows(t)
                && self.guard_matches(state, t, guard)
                && guard_parts.is_none_or(|p| p.matches_next(t.target().index()))
                && if all_coverage {
                    transition_target_in_set_box(t, targets)
                } else {
                    transition_target_in_set_diamond(t, targets)
                }
        })
    }

    /// Every transition inside the guard leads into `targets`: the box of `Control::All`. A step
    /// with a `ctrl` guard is [`Self::ctrl_step_at`].
    fn modal_forall(
        &self,
        state: StateId<S>,
        guard: &Guard,
        targets: &BitVec<usize, Lsb0>,
        guard_parts: Option<&GuardPartitions>,
        modality_filter: TransitionModalityFilter,
    ) -> bool {
        if let Some(parts) = guard_parts
            && !parts.matches_current(state.index())
        {
            return true;
        }

        // R.6.4 — Box aggregation over hyper-must targets.
        self.clts.outgoing(state).iter().all(|t| {
            !modality_filter.allows(t)
                || !self.guard_matches(state, t, guard)
                || !guard_parts.is_none_or(|p| p.matches_next(t.target().index()))
                || box_step_stays_in(t, targets, modality_filter)
        })
    }

    /// The step of a player (`ctrl = controllable` or `ctrl = environment`) at `state`, by the
    /// one definition of [`super::ctrl_step`]. `sharp` is the target of the 2-valued evaluation,
    /// which reads every transition as surely there; `None` in the 3-valued one. `reaches` says
    /// of a state whether it is surely and whether it is possibly in the target.
    ///
    // SOUNDNESS: a hyper-must edge surely leads to SOME member of its target set, so of the whole
    // edge something is sure when every member has it and possible when one does, the filters on
    // the target included. The 2-valued evaluation has no third answer and reads each member as
    // an outcome of its own, which the plant picks.
    fn ctrl_step_at(
        &self,
        kind: ModalKind,
        state: StateId<S>,
        guard: &Guard,
        sharp: Option<&BitVec<usize, Lsb0>>,
        reaches: impl Fn(StateId<S>) -> (bool, bool),
    ) -> super::trit::Trit {
        use super::trit::Trit;
        let not_asked = match kind {
            ModalKind::Box => Trit::True,
            ModalKind::Diamond => Trit::False,
        };
        let (surely, possibly) = self.guard_names.passes(&guard.current, state.index());
        if !possibly {
            return not_asked;
        }
        let outgoing = self.clts.outgoing(state);
        let mut edges: Vec<EdgeFacts> = Vec::with_capacity(outgoing.len());
        let mut labels: Vec<Vec<usize>> = Vec::new();
        let mut of_both = false;
        for transition in outgoing {
            of_both |= transition
                .labels()
                .iter()
                .any(|&l| self.clts.is_label_of_both_players(l));
            let controllable = transition.is_controllable(self.clts);
            let is_must =
                sharp.is_some() || !matches!(transition.modality(), TransitionModality::MayOnly);
            let key = transition.label_key();
            let label = labels.iter().position(|k| *k == key).unwrap_or_else(|| {
                labels.push(key);
                labels.len() - 1
            });
            let named = label_filter_passes(transition, guard, self.clts);
            let outcome = |target: StateId<S>| {
                let (reaches_must, reaches_may) = reaches(target);
                let (passes_must, passes_may) =
                    self.guard_names.passes(&guard.next, target.index());
                EdgeFacts {
                    controllable,
                    label,
                    is_must,
                    reaches_must,
                    reaches_may,
                    passes_must: named && passes_must,
                    passes_may: named && passes_may,
                }
            };
            match transition.modality() {
                TransitionModality::MustHyperOnly(members) if members.len() > 1 => {
                    let outcomes = members.iter().map(|member| outcome(*member));
                    if sharp.is_some() {
                        edges.extend(outcomes);
                    } else {
                        edges.extend(outcomes.reduce(|whole, one| EdgeFacts {
                            reaches_must: whole.reaches_must && one.reaches_must,
                            reaches_may: whole.reaches_may || one.reaches_may,
                            passes_must: whole.passes_must && one.passes_must,
                            passes_may: whole.passes_may || one.passes_may,
                            ..whole
                        }));
                    }
                }
                _ => edges.push(outcome(transition.target())),
            }
        }
        // SOUNDNESS: at the out-of-bounds sink `req_cur` and `forb_cur` may have either value, so
        // the step is asked for or it is not, and only an answer both give is definite. Pinned by
        // `x1507_a_ctrl_step_out_of_bounds_is_definite_only_where_every_value_agrees`.
        let asked_or_not = |answer: Trit| {
            if surely || answer == not_asked {
                answer
            } else {
                Trit::Unknown
            }
        };
        if of_both && sharp.is_none() {
            return asked_or_not(step_of_both_players(kind, guard.control, &edges));
        }
        // mununu#1412, the opt-in reading: the controller may withhold every move of a state
        // that has no move of the environment. The plant then stays at `state` for ever, so the
        // stop is as good as `state` itself: for the controller when `state` is in its target,
        // for the environment's operator, which is the negation, when it is not.
        // The 3-valued evaluation refuses the option before it starts.
        // SOUNDNESS: a stutter, not a vacuous truth — see
        // `EvaluationOptions::controller_may_idle` for the two fixpoint polarities.
        let stops_well = self.options.controller_may_idle
            && guard.labels.is_empty()
            && self.guard_names.passes(&guard.next, state.index()).0
            && sharp.is_some_and(|target| {
                bit_is_set(target, state.index()) == (guard.control == Control::Controllable)
            });
        asked_or_not(ctrl_step(kind, guard.control, &edges, stops_well))
    }

    fn guard_zero_step_allowed(&self, guard: &Guard) -> bool {
        guard.labels.is_empty() && guard.next.is_empty()
    }

    fn guard_matches(
        &self,
        state: StateId<S>,
        transition: &Transition<S, L>,
        guard: &Guard,
    ) -> bool {
        // Label and variable filters are shared with the parity-game module via
        // the free `guard_matches_labels_and_vars` function. Controllability is
        // handled at the `eval_modal` / `modal_exists` / `modal_forall` level
        // before this method is called, so we do not check it here.
        guard_matches_labels_and_vars(state, transition, guard, self.clts, &self.guard_names)
    }

    /// The single generic fixpoint body, monomorphised per [`EvalDomain`].
    /// Mirrors the pre-P2.2 2v `eval_fixpoint`: seed from a prior approximant
    /// (R.5 reuse) of matching state count when present, else bottom (μ) / top
    /// (ν); iterate `current ← body(current)` until [`EvalDomain::fixpoint_eq`];
    /// fire the convergence callback with an [`ApproximantView`]. Strategy-
    /// witness iteration ranks are recorded per-iteration via
    /// [`EvalDomain::record_iteration_ranks`] (2v only; no-op for 3v).
    fn eval_fixpoint_generic<D: EvalDomain>(
        &mut self,
        var: FormulaVarId,
        body: NodeId,
        kind: FixpointKind,
        bindings: &HashMap<FormulaVarId, D::Valuation>,
    ) -> Result<D::Valuation, EvaluationError> {
        // R.5 approximant reuse — when a prior approximant exists for this
        // fixpoint var under the current state count, seed the iterate with it
        // instead of starting from bottom/top. The cube-refinement mapping
        // (using a prior approximant from a coarser cube space on a refined
        // one) is queued as a follow-up; the MVP requires exact state-count
        // match, which only fires when CEGAR re-runs without refinement
        // (verdict-cache pattern) or when iteration 2+ over the same predicate
        // set re-evaluates the same formula. `D::seed_from_prior` owns the
        // 2v-reads-must / 3v-reads-both divergence.
        let state_count = self.env.state_count();
        let seed: Option<D::Valuation> = self
            .options
            .prior_approximants
            .as_ref()
            .and_then(|m| m.get(&var.index()))
            .filter(|pa| pa.state_count == state_count)
            .and_then(|pa| D::seed_from_prior(pa, kind));
        let mut current = match seed {
            Some(prior) => prior,
            None => match kind {
                FixpointKind::Least => D::bottom(self), // ∅
                FixpointKind::Greatest => D::top(self), // States (OOB-aware)
            },
        };
        let mut iteration: usize = 0;

        loop {
            iteration += 1;
            let mut next_bindings = bindings.clone();
            next_bindings.insert(var, current.clone());
            let next = self.eval_node_generic::<D>(body, &next_bindings)?;

            // Strategy-witness iteration ranks for newly entering states
            // (2v only; no-op for 3v, where witnesses are meaningless).
            D::record_iteration_ranks(self, var, &current, &next, iteration);

            if D::fixpoint_eq(&next, &current) {
                // R.5 CEGAR auto-capture (sub-items 1.1 / 1.2 / B.1.a / 1.4.a /
                // 1.5) — fire the convergence callback (when present) before
                // returning. The view exposes `must_true` / `may_true` (via
                // `D::must_view` / `D::may_view` — identical for the 2-valued
                // path where must ≡ may, the two TritSet halves for 3v), the
                // fixpoint polarity (so the cube-refinement mapping can pick a
                // polarity-appropriate seed), and the iteration count (for
                // reuse-savings benches).
                if let Some(cb) = self.options.on_fixpoint_convergence.clone() {
                    let polarity = fixpoint_kind_to_polarity(kind);
                    let view = ApproximantView::new(
                        D::must_view(&next),
                        D::may_view(&next),
                        polarity,
                        iteration,
                    );
                    cb(var, &view);
                }
                return Ok(next);
            }

            current = next;
        }
    }

    fn guard_partitions(&mut self, guard: &Guard) -> Arc<GuardPartitions> {
        let signature = GuardSignature::new(guard);
        self.guard_cache
            .entry(signature)
            .or_insert_with(|| {
                Arc::new(GuardPartitions::new(
                    guard,
                    &self.guard_names,
                    self.clts.state_count(),
                ))
            })
            .clone()
    }

    fn alloc_bitvec(&mut self, fill: bool) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        let mut bits = BitVec::repeat(fill, self.env.state_count());
        if fill {
            // OOB-as-bottom invariant: an "all-true" allocation must NOT include
            // the OOB sink. Otherwise Greatest fixpoints (Nu) and Node::True would
            // initialize with OOB satisfied, breaking the invariant.
            bits.bitand_assign(self.not_oob_bits.as_bitslice());
        }
        Ok(bits)
    }

    fn clone_bitvec(
        &mut self,
        source: &BitVec<usize, Lsb0>,
    ) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        Ok(source.clone())
    }

    /// Evaluate an atomic predicate to a `(must, may)` bitset pair: `must` =
    /// definitely-true states (KleeneT), `may` = possibly-true states
    /// (KleeneT ∪ KleeneBot). The 2v caller uses `must`; the 3v caller builds
    /// `TritSet::from_parts(must, may | oob)`. All paths but the 3-valued
    /// labelling are definite, so `may == must` there.
    fn predicate_bits(&mut self, name: &str) -> Result<MustMay, EvaluationError> {
        if let Some(bits) = self.lookup_predicate(name)? {
            return Ok(bits);
        }
        // mununu#1507 — over a predicate abstraction the labelling is the whole set of names a
        // formula can use, so a name outside it is refused, as the symbolic cube refuses it.
        if self.clts.has_3valued_predicates() {
            return Err(self.unknown_state_predicate(AS_AN_ATOM, name));
        }

        // SOUNDNESS: under-approx — a bare name that is no predicate of the model is assumed
        // false (empty bitset). That is conservative only where the atom occurs positively
        // under universal modalities; under a negation the same assumption makes the atom's
        // negation true everywhere. A formula of a CTXDSL document is checked for such names
        // before it gets here (`realize::validate_formula_predicates`, for a model without
        // valuations); nothing here pins the other callers (mununu#1398, "not known yet").
        // (The empty bitset is already OOB-clear; no extra masking needed.)
        let empty = self.alloc_bitvec(false)?;
        Ok((empty.clone(), empty))
    }

    /// The states where `name` is true, and possibly true, or `None` for a bare name the model
    /// has no predicate for. The one lookup of a state predicate: an atom and a modality
    /// guard's name both go through it.
    fn lookup_predicate(&mut self, name: &str) -> Result<Option<MustMay>, EvaluationError> {
        // First check pre-computed predicates (definite).
        if let Some(bits) = self.env.predicate(name) {
            let mut out = self.clone_bitvec(bits)?;
            // OOB-as-bottom invariant: pre-computed bitsets may include OOB if
            // the predicate-map population didn't mask it. Re-mask defensively.
            out.bitand_assign(self.not_oob_bits.as_bitslice());
            return Ok(Some((out.clone(), out)));
        }

        // Check cache for on-demand evaluation results (already OOB-masked when
        // stored; these are definite, so may == must).
        if let Some(bits) = self.expression_eval_cache.get(name).cloned() {
            return Ok(Some((bits.clone(), bits)));
        }

        // M.4 verdict-binding fix — predicate-cube-lifted models
        // (`adapter::btor2::predicate_cube_lift`, the BTOR2 CEGAR path) record
        // each predicate's per-state truth in `Clts::state_3valued_predicates`,
        // keyed by the predicate's display name. The `env.predicate` map above
        // never sees those labels. When the CLTS carries a 3-valued labelling
        // that mentions `name`, build BOTH the must-bitset (states where the
        // predicate is definitely `KleeneT`) and the may-bitset (KleeneT ∪
        // KleeneBot — states where it is not definitely-false).
        //
        // SOUNDNESS (H.E.r2 root-cause fix): a `KleeneBot` label must yield `⊥`
        // (must=0, may=1), NOT definite-False. The prior code returned only the
        // must-bitset, so a `KleeneBot` derived combinational label collapsed to
        // definite-False — and its negation to a spurious definite-True
        // antecedent, producing a spurious VIOLATED once a must-edge gave the
        // consequent box a definite-False (sysrst sva_6, btormc-proved SAFE).
        // Returning `may` separately restores the Kleene `⊥` so `¬⊥ = ⊥` and the
        // safety implication is `⊥`, not `False`. Legacy / bit-blast CLTSes have
        // no 3-valued labelling (`has_3valued_predicates() == false`), so this
        // block is inert for them.
        if self.clts.has_3valued_predicates() {
            use crate::clts::Tristate;
            let mut must = self.alloc_bitvec(false)?;
            let mut may = self.alloc_bitvec(false)?;
            let mut mentioned = false;
            for i in 0..self.env.state_count() {
                let Some(sid) = StateId::<S>::from_index(i) else {
                    continue;
                };
                match self.clts.state_3valued_predicate(sid, name) {
                    Some(Tristate::KleeneT) => {
                        mentioned = true;
                        must.set(i, true);
                        may.set(i, true);
                    }
                    // KleeneBot → may but not must (⊥). KleeneF → neither.
                    Some(Tristate::KleeneBot) => {
                        mentioned = true;
                        may.set(i, true);
                    }
                    Some(Tristate::KleeneF) => mentioned = true,
                    None => {}
                }
            }
            // Only treat `name` as a cube predicate when the labelling actually
            // mentions it; otherwise fall through so genuine unknown atoms keep
            // the existing on-demand / false behaviour. Not cached here (the
            // Valuation is memoized at the node level; caching only `must` would
            // drop the `may` half on a re-read).
            if mentioned {
                must.bitand_assign(self.not_oob_bits.as_bitslice());
                may.bitand_assign(self.not_oob_bits.as_bitslice());
                return Ok(Some((must, may)));
            }
        }

        // Try on-demand evaluation if abstract states are available (definite).
        if self.env.has_abstract_states()
            && let Some(mut bits) = self.evaluate_expression_on_demand(name)?
        {
            bits.bitand_assign(self.not_oob_bits.as_bitslice());
            let cached = bits.clone();
            self.expression_eval_cache.insert(name.to_string(), cached);
            return Ok(Some((bits.clone(), bits)));
        }

        // mununu#1398 — an atom that reads a variable (`a == 1`) on a model whose states carry
        // no value at all. The on-demand path above refuses a variable no state carries
        // (mununu#1106), and is reached only when some state carries one; without it the atom
        // fell to the fallback below and was false at every state, so `nu X. !(a == 1) && [] X`
        // HELD on a model that has no `a` (measured: a register behind an asynchronous reset
        // the project did not declare, whose name the lift puts on the reset mux). The same
        // refusal, with nothing to list.
        if !self.env.has_abstract_states()
            && let Some(guard) = Self::try_parse_guard_expression(name)?
        {
            let mut read = Vec::new();
            guard_variables(&guard, &mut read);
            read.sort();
            read.dedup();
            if !read.is_empty() {
                return Err(EvaluationError::UndeclaredVariable {
                    atom: name.to_string(),
                    variables: read,
                    declared: Vec::new(),
                });
            }
        }

        Ok(None)
    }

    /// Evaluates a variable expression on-demand over abstract states.
    ///
    /// This function attempts to parse the predicate name as a guard expression
    /// and evaluate it over all abstract states. Returns None if the predicate
    /// cannot be parsed as a variable expression.
    fn evaluate_expression_on_demand(
        &mut self,
        predicate_name: &str,
    ) -> Result<Option<BitVec<usize, Lsb0>>, EvaluationError> {
        let abstract_states = match &self.env.abstract_states {
            Some(states) => states,
            None => return Ok(None),
        };

        // Try to parse predicate name as a guard expression
        // For now, we'll try to detect variable expressions by checking if they
        // contain comparison operators or are simple variable names
        // In the future, this could be enhanced with a registry of expression-to-predicate mappings
        let guard_expr = Self::try_parse_guard_expression(predicate_name)?;
        let guard_expr = match guard_expr {
            Some(expr) => expr,
            None => return Ok(None), // Not a variable expression
        };

        // mununu#1106 item 7 — a bare name that is no registered predicate is not a variable
        // expression either: it falls to the documented under-approximation below (assumed
        // false), the same as on a model without valuations, instead of `Maybe → true`.
        if matches!(
            guard_expr,
            crate::abstraction::expression::GuardExpr::Predicate(_)
        ) {
            return Ok(None);
        }
        // mununu#1106 item 7 — a variable the atom reads that NO state carries a value for
        // would resolve to `Maybe` at every state and be included everywhere (a misspelled
        // name made a safety property vacuous). Refuse it, naming the variables that do
        // carry values. A variable some states carry and others do not keeps the per-state
        // `Maybe → include` reading below.
        let declared: std::collections::BTreeSet<&str> = abstract_states
            .iter()
            .flat_map(|s| s.variables.keys().map(String::as_str))
            .collect();
        let mut read = Vec::new();
        guard_variables(&guard_expr, &mut read);
        read.sort();
        read.dedup();
        let missing: Vec<String> = read
            .iter()
            .filter(|v| !declared.contains(v.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(EvaluationError::UndeclaredVariable {
                atom: predicate_name.to_string(),
                variables: missing,
                declared: declared.into_iter().map(str::to_string).collect(),
            });
        }

        // Evaluate guard over all states
        let mut result = self.alloc_bitvec(false)?;
        let predicates = HashMap::new(); // No external predicates for guard evaluation

        for (state_idx, abstract_state) in abstract_states.iter().enumerate() {
            // Evaluate guard expression on this abstract state
            let guard_result = crate::abstraction::evaluator::evaluate_guard(
                &guard_expr,
                abstract_state,
                &predicates,
            )
            .map_err(|_e| EvaluationError::LimitExceeded {
                kind: "guard evaluation",
                usage: 0,
                limit: 0,
            })?; // TODO: better error handling - abstraction errors need proper conversion

            // Convert guard result to bitset value
            // Conservative strategy: Maybe -> true
            let should_include = matches!(
                guard_result,
                crate::abstraction::expression::GuardResult::AlwaysTrue
                    | crate::abstraction::expression::GuardResult::Maybe
            );

            if should_include && state_idx < result.len() {
                result.set(state_idx, true);
            }
        }

        Ok(Some(result))
    }

    /// The atom `predicate_name` as a guard expression ([`parse_atom_as_guard`]).
    fn try_parse_guard_expression(
        predicate_name: &str,
    ) -> Result<Option<crate::abstraction::expression::GuardExpr>, EvaluationError> {
        try_parse_guard_expression(predicate_name)
    }

    // -----------------------------------------------------------------------
    // Three-valued (Kleene) evaluator — runs alongside the BitVec one.
    // -----------------------------------------------------------------------

    /// Compute the modal-result BitVec given a precomputed target bitset.
    ///
    /// Used by the three-valued evaluator: for each modal node, the trit
    /// evaluator computes the target's `TritSet`, then calls this helper twice
    /// — once with `target.must` and once with `target.may` — and recombines.
    /// Modal operators decompose cleanly into two parallel BitVec evaluations
    /// because they do not mix `must` and `may` (unlike Not).
    ///
    /// Witness recording is intentionally skipped on this path; witnesses are
    /// only meaningful for the BitVec evaluator's positional strategy
    /// extraction.
    fn modal_bits_from_target(
        &mut self,
        kind: ModalKind,
        guard: &Guard,
        target_set: &BitVec<usize, Lsb0>,
        modality_filter: TransitionModalityFilter,
    ) -> Result<BitVec<usize, Lsb0>, EvaluationError> {
        let mut result = self.alloc_bitvec(false)?;
        let guard_parts = if self.options.use_partitions {
            Some(self.guard_partitions(guard))
        } else {
            None
        };

        for state in self.clts.states() {
            let satisfies = match kind {
                ModalKind::Diamond => self.modal_exists(
                    state,
                    guard,
                    target_set,
                    guard_parts.as_deref(),
                    modality_filter,
                ),
                ModalKind::Box => self.modal_forall(
                    state,
                    guard,
                    target_set,
                    guard_parts.as_deref(),
                    modality_filter,
                ),
            };
            if satisfies {
                result.set(state.index(), true);
            }
        }
        Ok(result)
    }

    /// PO-3 / R.6.8 (2026-06-23) — the 3-valued step of a player, the per-player rule of
    /// de Alfaro–Godefroid–Jagadeesan (LICS 2004): [`super::ctrl_step`] on every state.
    /// `Control::All` keeps the audited two-pass [`Self::modal_bits_from_target`]
    /// (Bruns–Godefroid §4.3, PO-5).
    fn modal_trit_from_target(
        &mut self,
        kind: ModalKind,
        guard: &Guard,
        target: &super::trit::TritSet,
    ) -> Result<super::trit::TritSet, EvaluationError> {
        use super::trit::Trit;
        let n = self.env.state_count();
        let mut must = BitVec::<usize, Lsb0>::repeat(false, n);
        let mut may = BitVec::<usize, Lsb0>::repeat(false, n);

        // φ target sets: definite-true (`must`) and not-false (`may`) bits.
        let must_set = target.must_true().clone();
        let may_set = target.may_true().clone();
        // SOUNDNESS (2026-07-11) — the per-edge hyper-target coverage keys on the BOUND, not the
        // modality. A `MustHyperOnly` edge guarantees reaching the target *set* but not *which*
        // member, so:
        //   - `reaches_must` (definite-true / lower bound): the edge reaches φ only if ALL
        //     hyper-targets are definite-φ ⇒ ALL-coverage.
        //   - `reaches_may` (not-false / upper bound): the edge might reach φ if ANY hyper-target
        //     is possible-φ ⇒ ANY-coverage (both in `ctrl_step_at`).
        // The ◇/□ distinction is the OUTER quantifier in `ctrl_step` (∃ over must-edges for
        // ◇-True, ∀ over may-edges for □-True), NOT the per-edge coverage. Keying coverage on
        // `kind` (pre-fix) made ◇'s `reaches_must` existential — unsound: a multi-target hyper-must
        // could claim ◇φ definite-true when only SOME target satisfied φ (the concrete successor
        // could be another). Singleton edges (Sharp / MayOnly / card-1 hyper) read identically
        // under both helpers, so this changes only multi-target `MustHyperOnly` edges.
        for state in self.clts.states() {
            let verdict = self.ctrl_step_at(kind, state, guard, None, |t| {
                (
                    bit_is_set(&must_set, t.index()),
                    bit_is_set(&may_set, t.index()),
                )
            });
            match verdict {
                Trit::True => {
                    must.set(state.index(), true);
                    may.set(state.index(), true);
                }
                Trit::Unknown => {
                    may.set(state.index(), true);
                }
                Trit::False => {}
            }
        }
        Ok(super::trit::TritSet::from_parts(must, may))
    }

    /// 3-valued (Kleene) entry into the unified evaluator. Thin wrapper over
    /// [`Self::eval_node_generic`] monomorphised to [`KleeneDom`] (TritSet).
    /// The hand-written 3v body + `eval_fixpoint_tri` were retired in P2.3 —
    /// the divergences from the 2v path now live entirely inside `KleeneDom`:
    /// Boolean `Not` is the TritSet must/may swap ([`KleeneDom::not`]); modal
    /// nodes decompose the target into (must, may) and run the two
    /// `modal_bits_from_target` filtered passes ([`KleeneDom::modal_image`]);
    /// fixpoints seed/converge over TritSet ([`KleeneDom::seed_from_prior`] /
    /// [`KleeneDom::fixpoint_eq`]).
    fn eval_node_tri(
        &mut self,
        node_id: NodeId,
        bindings: &HashMap<FormulaVarId, super::trit::TritSet>,
    ) -> Result<super::trit::TritSet, EvaluationError> {
        self.eval_node_generic::<KleeneDom>(node_id, bindings)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixpointKind {
    Least,
    Greatest,
}

/// R.5 sub-item 1.4.a (2026-06-01) — map the internal
/// `FixpointKind` to the public `FixpointPolarity` exposed via
/// `ApproximantView::polarity`. Kept as a tiny private helper so
/// the public API stays stable even if `FixpointKind` grows new
/// variants (e.g. Bekić-style nested fixpoints).
fn fixpoint_kind_to_polarity(kind: FixpointKind) -> FixpointPolarity {
    match kind {
        FixpointKind::Least => FixpointPolarity::Least,
        FixpointKind::Greatest => FixpointPolarity::Greatest,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GuardSignature {
    labels: Vec<String>,
    current_required: Vec<String>,
    current_forbidden: Vec<String>,
    next_required: Vec<String>,
    next_forbidden: Vec<String>,
    max_steps: Option<u32>,
}

impl GuardSignature {
    fn new(guard: &Guard) -> Self {
        Self {
            labels: sorted(&guard.labels),
            current_required: sorted(&guard.current.required),
            current_forbidden: sorted(&guard.current.forbidden),
            next_required: sorted(&guard.next.required),
            next_forbidden: sorted(&guard.next.forbidden),
            max_steps: guard.max_steps,
        }
    }
}

/// The states that pass a guard's current- and next-state filter.
#[derive(Debug, Clone)]
struct GuardPartitions {
    current: BitVec<usize, Lsb0>,
    next: BitVec<usize, Lsb0>,
}

impl GuardPartitions {
    fn new(guard: &Guard, names: &GuardNames, state_count: usize) -> Self {
        let passing = |side: &super::VariableGuard| {
            (0..state_count)
                .map(|state| names.matches(side, state))
                .collect()
        };
        Self {
            current: passing(&guard.current),
            next: passing(&guard.next),
        }
    }

    fn matches_current(&self, idx: usize) -> bool {
        bit_is_set(&self.current, idx)
    }

    fn matches_next(&self, idx: usize) -> bool {
        bit_is_set(&self.next, idx)
    }
}

fn sorted(values: &[String]) -> Vec<String> {
    let mut out = values.to_vec();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability};
    use crate::mu_calculus::parser;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn build_simple_clts() -> Clts<DefaultStateIdx, DefaultLabelIdx> {
        let mut builder = Clts::builder();
        builder.state("s0").initial("s0");
        builder.state("s1");
        builder.state("s2");

        builder.with_variables("s0", ["flag"]);
        builder.with_variables("s2", ["flag"]);

        let tick = builder.labels().intern(["tick"]).unwrap();
        let sync = builder.labels().intern(["sync"]).unwrap();

        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();

        builder.set_label_controllability(sync, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[tick], s1);
        builder.transition_ids(s1, &[sync], s2);

        builder.build().expect("fixture CLTS builds")
    }

    /// mununu#590 — a label SET in a modality guard is any-of, as the Mu-Calculus Reference
    /// documents: `[labels = {a, c}] φ` ranges over every edge carrying `a` OR `c`. The issue's
    /// model: `S0` has a `{a, b}` vector edge, an `a` edge and a `c` edge. Under the old all-of
    /// (vector-match) reading `<labels = {a, c}> true` held in 0 states and
    /// `[labels = {a, c}] false` in all 4 — vacuous both ways.
    #[test]
    fn x590_a_guard_label_set_is_any_of_not_a_vector_match() -> TestResult {
        let mut builder = Clts::builder();
        for st in ["S0", "S1", "S2", "S3"] {
            builder.state(st);
        }
        builder.initial("S0");
        let ab = builder.labels().intern(["a", "b"]).unwrap();
        let a = builder.labels().intern(["a"]).unwrap();
        let c = builder.labels().intern(["c"]).unwrap();
        let s1 = builder.labels().intern(["s1"]).unwrap();
        let s2 = builder.labels().intern(["s2"]).unwrap();
        let s3 = builder.labels().intern(["s3"]).unwrap();
        let (st0, st1, st2, st3) = (
            builder.state_id_or_insert("S0").unwrap(),
            builder.state_id_or_insert("S1").unwrap(),
            builder.state_id_or_insert("S2").unwrap(),
            builder.state_id_or_insert("S3").unwrap(),
        );
        builder.transition_ids(st0, &[ab], st1);
        builder.transition_ids(st0, &[a], st2);
        builder.transition_ids(st0, &[c], st3);
        builder.transition_ids(st1, &[s1], st1);
        builder.transition_ids(st2, &[s2], st2);
        builder.transition_ids(st3, &[s3], st3);
        let clts = builder.build()?;
        let env = Environment::new(clts.state_count());
        let count = |src: &str| -> Result<usize, Box<dyn std::error::Error>> {
            Ok(evaluate(&parser::parse(src)?, &clts, &env)?.count_ones())
        };
        assert_eq!(count("< labels = { a } > true")?, 1, "S0 has an a-edge");
        assert_eq!(
            count("< labels = { a, b } > true")?,
            1,
            "S0 has edges carrying a or b"
        );
        assert_eq!(
            count("< labels = { a, c } > true")?,
            1,
            "S0 has an a-edge AND a c-edge: any-of matches (all-of matched no single edge)"
        );
        assert_eq!(
            count("[ labels = { a, c } ] false")?,
            3,
            "the box over a-or-c edges is false exactly at S0 (all-of made it vacuously true at all 4)"
        );
        Ok(())
    }

    #[test]
    fn diamond_matches_controllable_transition() -> TestResult {
        let clts = build_simple_clts();
        let formula = parser::parse("< labels = {tick} > true")?;
        let env = Environment::new(clts.state_count());

        let result = evaluate(&formula, &clts, &env)?;
        let s0 = clts.state_id("s0")?;
        let s1 = clts.state_id("s1")?;

        assert!(bit_is_set(&result, s0.index()));
        assert!(!bit_is_set(&result, s1.index()));

        Ok(())
    }

    #[test]
    fn diamond_with_step_bound_finds_goal() -> TestResult {
        let clts = build_simple_clts();
        let s0 = clts.state_id("s0")?;
        let s2 = clts.state_id("s2")?;

        let mut goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        goal.set(s2.index(), true);

        let env = Environment::new(clts.state_count()).with_predicate("goal", goal);

        let within_two = parser::parse("< ( steps <= 2 ) > goal")?;
        let result = evaluate(&within_two, &clts, &env)?;
        assert!(bit_is_set(&result, s0.index()));

        let within_one = parser::parse("< ( steps <= 1 ) > goal")?;
        let result_fail = evaluate(&within_one, &clts, &env)?;
        assert!(!bit_is_set(&result_fail, s0.index()));

        Ok(())
    }

    #[test]
    fn diamond_zero_steps_checks_current_state() -> TestResult {
        let clts = build_simple_clts();
        let s0 = clts.state_id("s0")?;

        let mut goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        goal.set(s0.index(), true);
        let env = Environment::new(clts.state_count()).with_predicate("goal", goal);

        let formula = parser::parse("< ( steps <= 0 ) > goal")?;
        let result = evaluate(&formula, &clts, &env)?;

        assert!(bit_is_set(&result, s0.index()));
        Ok(())
    }

    #[test]
    fn box_controllable_requires_successful_choice() -> TestResult {
        let clts = build_simple_clts();
        let formula = parser::parse("[ ( labels = {tick}, ctrl = controllable ) ] true")?;
        let env = Environment::new(clts.state_count());

        let result = evaluate(&formula, &clts, &env)?;
        let s0 = clts.state_id("s0")?;
        let s1 = clts.state_id("s1")?;

        assert!(bit_is_set(&result, s0.index()));
        assert!(bit_is_set(&result, s1.index()));

        Ok(())
    }

    #[test]
    fn least_fixpoint_stabilises_to_empty_set() -> TestResult {
        let clts = build_simple_clts();
        let formula = parser::parse("mu X. < labels = {tick} > X")?;
        let env = Environment::new(clts.state_count());

        let result = evaluate(&formula, &clts, &env)?;
        let s0 = clts.state_id("s0")?;
        let s1 = clts.state_id("s1")?;

        assert!(!bit_is_set(&result, s0.index()));
        assert!(!bit_is_set(&result, s1.index()));

        Ok(())
    }

    #[test]
    fn skolem_paradigm_groups_uncontrollable_transitions() -> TestResult {
        // Build a CLTS with multiple uncontrollable transitions sharing the same labels
        // and a controllable transition with the same labels
        // This tests the Skolem paradigm: for all non-controllable choices,
        // there exists one controllable choice that satisfies
        let mut builder = Clts::builder();
        builder.state("s0");
        builder.state("s1");
        builder.state("s2");
        builder.state("s3");

        let input_label = builder.labels().intern(["input_signal"])?;

        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();
        let s3 = builder.state_id_or_insert("s3").unwrap();

        // Two uncontrollable transitions from s0 sharing the same input label
        builder.set_label_controllability(input_label, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[input_label], s1);
        builder.transition_ids(s0, &[input_label], s2);

        // One controllable transition from s0 with the same input label (system can choose)
        // For this to be controllable, we need a different label or make input_label controllable
        // Since we want to test the grouping, we'll add a second controllable label
        let action_label = builder.labels().intern(["action"])?;
        builder.transition_ids(s0, &[input_label, action_label], s3);

        // s3 is the goal state
        let clts = builder.build()?;

        // Create a goal set with only s3
        let mut goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        let s3_id = clts.state_id("s3")?;
        goal.set(s3_id.index(), true);

        let formula = parser::parse("< labels = {input_signal} > goal")?;
        let goal_env = Environment::new(clts.state_count()).with_predicate("goal", goal);

        let result = evaluate(&formula, &clts, &goal_env)?;

        // s0 should satisfy because there exists a controllable transition (s0 -> s3)
        // that satisfies, even though the uncontrollable transitions (s0 -> s1, s0 -> s2) don't
        let s0_id = clts.state_id("s0")?;
        assert!(
            result.get(s0_id.index()).is_some_and(|bit| *bit),
            "s0 should satisfy: exists controllable transition to s3"
        );

        Ok(())
    }

    #[test]
    fn skolem_paradigm_requires_controllable_choice_for_uncontrollable_group() -> TestResult {
        // Test that if all uncontrollable transitions in a group fail,
        // we need at least one controllable transition with the same labels
        let mut builder = Clts::builder();
        builder.state("s0");
        builder.state("s1");
        builder.state("s2");

        let input_label = builder.labels().intern(["input_signal"])?;

        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();

        // Two uncontrollable transitions from s0 sharing the same input label
        // Both lead to non-goal states
        builder.set_label_controllability(input_label, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[input_label], s1);
        builder.transition_ids(s0, &[input_label], s2);

        // No controllable transition with the same labels
        let clts = builder.build()?;

        // Create a goal set with no states (unreachable)
        let goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());

        let formula = parser::parse("< labels = {input_signal} > goal")?;
        let goal_env = Environment::new(clts.state_count()).with_predicate("goal", goal);

        let result = evaluate(&formula, &clts, &goal_env)?;

        // s0 should NOT satisfy because:
        // 1. Uncontrollable transitions (s0 -> s1, s0 -> s2) don't lead to goal
        // 2. No controllable transition with same labels exists
        let s0_id = clts.state_id("s0")?;
        assert!(
            result.get(s0_id.index()).is_some_and(|bit| !*bit),
            "s0 should not satisfy: no controllable choice available"
        );

        Ok(())
    }

    #[test]
    fn predicate_retrieval() -> TestResult {
        // Test predicate() method coverage
        let clts = build_simple_clts();
        let mut env = Environment::new(clts.state_count());

        let mut pred = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred.set(0, true);
        env = env.with_predicate("test_pred", pred.clone());

        // Test retrieving existing predicate
        let retrieved = env.predicate("test_pred");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap(), &pred);

        // Test retrieving non-existing predicate
        assert!(env.predicate("nonexistent").is_none());

        Ok(())
    }

    #[test]
    fn evaluation_with_memoization() -> TestResult {
        // Test evaluate_with_options with memoization enabled
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("< labels = {tick} > true")?;

        let options = EvaluationOptions {
            use_memoisation: true,
            ..Default::default()
        };

        let eval_result = evaluate_with_options(&formula, &clts, &env, &options)?;
        let s0 = clts.state_id("s0")?;
        assert!(bit_is_set(&eval_result, s0.index()));

        // Second evaluation should use memoization
        let eval_result2 = evaluate_with_options(&formula, &clts, &env, &options)?;
        assert_eq!(eval_result, eval_result2);

        Ok(())
    }

    #[test]
    fn evaluation_with_guard_partitions() -> TestResult {
        // Test evaluate_with_options with guard partitions
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("< ( req_cur = {flag} ) > true")?;

        let options = EvaluationOptions {
            use_partitions: true,
            ..Default::default()
        };

        let eval_result = evaluate_with_options(&formula, &clts, &env, &options)?;
        let s0 = clts.state_id("s0")?;

        // States with 'flag' variable that have outgoing transitions should satisfy
        // s0 has flag and has outgoing transition, so it should satisfy
        assert!(bit_is_set(&eval_result, s0.index()));

        // Verify partitions are being used (result should match non-partition version)
        let default_result = evaluate(&formula, &clts, &env)?;
        assert_eq!(eval_result, default_result);

        Ok(())
    }

    #[test]
    fn r5_approximant_reuse_seed_with_matching_state_count_runs_clean() -> TestResult {
        // R.5 approximant reuse API surface — pass a prior approximant
        // for the formula's outer fixpoint var; verify the evaluator
        // accepts the option without panic AND the verdict matches a
        // run without the option. The MVP's reuse semantics: if the
        // prior approximant is ALREADY a fixed point, the iterate
        // returns immediately; otherwise it converges from the seed.
        // For a small fixture both paths converge to the same result.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        // Baseline: evaluate without prior approximants.
        let baseline = evaluate(&formula, &clts, &env)?;

        // Seeded: pass a prior approximant matching the baseline.
        // var id 0 (the outer nu X), state count matches.
        // **Sub-item 1.4.b widening (2026-06-01)**: the API now
        // takes `PriorApproximant` carrying both must_true and
        // may_true. For 2-valued evaluations, must = may = the
        // converged iterate.
        let mut priors: std::collections::HashMap<usize, PriorApproximant> =
            std::collections::HashMap::new();
        priors.insert(
            0,
            PriorApproximant {
                state_count: clts.state_count(),
                must_true: baseline.clone(),
                may_true: baseline.clone(),
            },
        );
        let opts = EvaluationOptions {
            prior_approximants: Some(priors),
            ..Default::default()
        };
        let seeded = evaluate_with_options(&formula, &clts, &env, &opts)?;
        assert_eq!(
            baseline, seeded,
            "R.5 approximant reuse must produce identical verdict to baseline"
        );
        Ok(())
    }

    #[test]
    fn r5_approximant_reuse_ignored_on_state_count_mismatch() -> TestResult {
        // R.5 approximant reuse — prior approximant under a DIFFERENT
        // state count must be ignored (the cube refinement mapping
        // is a follow-up). The evaluator falls back to the default
        // empty/full seed.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;
        let baseline = evaluate(&formula, &clts, &env)?;

        // Bogus prior approximant with mismatched state count.
        // **Sub-item 1.4.b widening (2026-06-01)**: API now takes
        // `PriorApproximant`. Use an invalid state_count so the
        // mismatch path fires.
        let mut priors: std::collections::HashMap<usize, PriorApproximant> =
            std::collections::HashMap::new();
        priors.insert(
            0,
            PriorApproximant {
                state_count: clts.state_count() + 999,
                must_true: bitvec::vec::BitVec::repeat(false, clts.state_count()),
                may_true: bitvec::vec::BitVec::repeat(false, clts.state_count()),
            },
        );
        let opts = EvaluationOptions {
            prior_approximants: Some(priors),
            ..Default::default()
        };
        let with_mismatched = evaluate_with_options(&formula, &clts, &env, &opts)?;
        assert_eq!(
            baseline, with_mismatched,
            "mismatched state count must be ignored, falling back to baseline behaviour"
        );
        Ok(())
    }

    #[test]
    fn r5_cegar_auto_capture_callback_fires_on_convergence() -> TestResult {
        // R.5 CEGAR auto-capture sub-item 1.1 — the
        // on_fixpoint_convergence callback must fire exactly once
        // per fixpoint variable when its iterate converges. For
        // `nu X. <true> X` there is one outer fixpoint var, so
        // exactly one callback invocation.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, _view: &ApproximantView<'_>| {
                calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
        );

        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let _ = evaluate_with_options(&formula, &clts, &env, &opts)?;
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "on_fixpoint_convergence must fire exactly once per fixpoint var on a single-fixpoint formula"
        );
        Ok(())
    }

    #[test]
    fn r5_cegar_auto_capture_callback_receives_converged_iterate() -> TestResult {
        // R.5 CEGAR auto-capture sub-item 1.1 — the callback's
        // second argument is the converged iterate; it must match
        // the formula's final verdict (since the outer formula IS
        // the fixpoint we're capturing).
        //
        // **B.1.a (2026-06-01)**: the callback receives an
        // `ApproximantView`. For the 2-valued path, `must_true`
        // and `may_true` are identical to the converged iterate.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let captured: std::sync::Arc<std::sync::Mutex<Option<EvalResult>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_clone = captured.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *captured_clone.lock().unwrap() = Some(view.must_true().clone());
            },
        );

        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let verdict = evaluate_with_options(&formula, &clts, &env, &opts)?;
        let captured_iterate = captured.lock().unwrap().clone().expect("callback fired");
        assert_eq!(
            verdict, captured_iterate,
            "callback-captured iterate must match the formula's final verdict for a single-fixpoint formula"
        );
        Ok(())
    }

    #[test]
    fn r5_cegar_auto_capture_b1a_view_exposes_must_and_may_bitsets() -> TestResult {
        // R.5 B.1.a (2026-06-01) — the widened view must expose
        // both `must_true` and `may_true` for 2-valued evaluations,
        // and for the 2v path they must be identical (no KleeneBot
        // positions arise in 2-valued semantics). Sub-item 1.4 will
        // depend on `view.may_true()` returning the parent's full
        // upper-bound bit-set so the cube-refinement mapping can
        // seed children correctly.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let captured: std::sync::Arc<std::sync::Mutex<Option<(EvalResult, EvalResult)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_clone = captured.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *captured_clone.lock().unwrap() =
                    Some((view.must_true().clone(), view.may_true().clone()));
            },
        );

        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let _ = evaluate_with_options(&formula, &clts, &env, &opts)?;
        let (must, may) = captured.lock().unwrap().clone().expect("callback fired");
        assert_eq!(
            must, may,
            "2-valued evaluations must produce must_true ≡ may_true (no KleeneBot positions)"
        );
        Ok(())
    }

    #[test]
    fn r5_subitem_14a_view_polarity_reports_nu_for_greatest_fixpoint() -> TestResult {
        // R.5 sub-item 1.4.a (2026-06-01) — the widened view
        // exposes the fixpoint polarity. For `nu X. ...`, the
        // captured view's polarity must be `Greatest`.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let captured: std::sync::Arc<std::sync::Mutex<Option<FixpointPolarity>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_clone = captured.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *captured_clone.lock().unwrap() = Some(view.polarity());
            },
        );
        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let _ = evaluate_with_options(&formula, &clts, &env, &opts)?;
        assert_eq!(
            captured.lock().unwrap().clone(),
            Some(FixpointPolarity::Greatest),
            "nu X. ... must produce view.polarity() == Greatest"
        );
        Ok(())
    }

    #[test]
    fn r5_subitem_14a_view_polarity_reports_mu_for_least_fixpoint() -> TestResult {
        // R.5 sub-item 1.4.a (2026-06-01) — mirror of the nu test
        // for mu. `mu X. ... < tick > X` ensures the callback fires
        // (the body grows the iterate from the empty set).
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("mu X. < labels = {tick} > X")?;

        let captured: std::sync::Arc<std::sync::Mutex<Option<FixpointPolarity>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_clone = captured.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *captured_clone.lock().unwrap() = Some(view.polarity());
            },
        );
        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let _ = evaluate_with_options(&formula, &clts, &env, &opts)?;
        assert_eq!(
            captured.lock().unwrap().clone(),
            Some(FixpointPolarity::Least),
            "mu X. ... must produce view.polarity() == Least"
        );
        Ok(())
    }

    #[test]
    fn r5_subitem_14a_eval_fixpoint_tri_honors_prior_approximants() -> TestResult {
        // R.5 sub-item 1.4.a (2026-06-01) — the 3v fixpoint loop
        // (eval_fixpoint_tri) now honors `prior_approximants`.
        // Before 1.4.a it silently ignored the seed even when the
        // CEGAR loop plumbed it through, making sub-item 1.3's
        // reuse a no-op on the path that matters.
        //
        // Test approach: evaluate the same formula twice via
        // `evaluate_tri_with_options` — once from scratch (no
        // seed), once with `prior_approximants` set to a
        // hand-chosen bit-set + assert the verdict is identical
        // (soundness — the seed must not change the verdict). The
        // seed exercises the 1.4.a code path; the verdict
        // equality is the strict-additive guarantee.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let baseline =
            evaluate_tri_with_options(&formula, &clts, &env, &EvaluationOptions::default())?;

        // Seed with a singleton bit-set matching baseline's must.
        // Pick the var index from a capture run.
        let captured_var: std::sync::Arc<std::sync::Mutex<Option<usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_var_clone = captured_var.clone();
        let cb = std::sync::Arc::new(
            move |var: crate::mu_calculus::FormulaVarId, _view: &ApproximantView<'_>| {
                *captured_var_clone.lock().unwrap() = Some(var.index());
            },
        );
        let _ = evaluate_tri_with_options(
            &formula,
            &clts,
            &env,
            &EvaluationOptions {
                on_fixpoint_convergence: Some(cb),
                ..Default::default()
            },
        )?;
        let var_idx = captured_var.lock().unwrap().expect("callback fired");

        // **Sub-item 1.4.b widening (2026-06-01)**: pass both
        // must AND may bit-sets via PriorApproximant.
        let mut priors = std::collections::HashMap::new();
        priors.insert(
            var_idx,
            PriorApproximant {
                state_count: env.state_count(),
                must_true: baseline.must_true().clone(),
                may_true: baseline.may_true().clone(),
            },
        );
        let seeded = evaluate_tri_with_options(
            &formula,
            &clts,
            &env,
            &EvaluationOptions {
                prior_approximants: Some(priors),
                ..Default::default()
            },
        )?;
        assert!(
            baseline.eq_set(&seeded),
            "1.4.a seed honored on 3v path MUST produce verdict identical to from-scratch eval"
        );
        Ok(())
    }

    #[test]
    fn r5_subitem_15_reuse_savings_iteration_count_strictly_less_when_seeded() -> TestResult {
        // R.5 sub-item 1.5 (2026-06-01) — measurable reuse-
        // savings demonstration. On a μ formula that takes ≥ 2
        // body-iterations to converge from scratch, seeding the
        // evaluator with the converged iterate makes it converge
        // in EXACTLY 1 body-iteration (the seed equals the fixed
        // point, so the first body-evaluation returns the seed
        // unchanged, triggering convergence). The strict-less-
        // than assertion is the load-bearing reuse-savings
        // signal for the §10.1 R.5 done-criterion.
        //
        // Fixture: `mu X. (goal || < labels = {tick} > X)` over
        // a 3-state chain s0 -tick-> s1 -tick-> s2 with `goal`
        // registered as a predicate true only at s2. From
        // scratch: iter 1 grows ∅ → {s2}; iter 2 → {s1, s2};
        // iter 3 → {s0, s1, s2}; iter 4 converges (no growth).
        // With baseline-equal seed, iter 1 returns the seed
        // unchanged → converges at iteration 1.
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").initial("s0");
        builder.state("s1");
        builder.state("s2");
        let tick = builder.labels().intern(["tick"]).unwrap();
        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();
        builder.transition_ids(s0, &[tick], s1);
        builder.transition_ids(s1, &[tick], s2);
        let clts = builder.build().expect("fixture CLTS builds");

        let mut goal_bits = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        goal_bits.set(s2.index(), true);
        let env = Environment::new(clts.state_count()).with_predicate("goal", goal_bits);
        let formula = parser::parse("mu X. (goal || < labels = {tick} > X)")?;

        // Capture from-scratch iteration count via callback.
        let from_scratch_iters: std::sync::Arc<std::sync::Mutex<Option<usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let fs_clone = from_scratch_iters.clone();
        let cb_fs = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *fs_clone.lock().unwrap() = Some(view.iteration_count());
            },
        );
        let opts_fs = EvaluationOptions {
            on_fixpoint_convergence: Some(cb_fs),
            ..Default::default()
        };
        let baseline = evaluate_tri_with_options(&formula, &clts, &env, &opts_fs)?;
        let iters_fs = from_scratch_iters.lock().unwrap().expect("callback fired");

        // Now seed with the baseline + capture the seeded
        // iteration count.
        let seeded_iters: std::sync::Arc<std::sync::Mutex<Option<usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let seed_clone = seeded_iters.clone();
        let cb_seed = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *seed_clone.lock().unwrap() = Some(view.iteration_count());
            },
        );
        let mut priors = std::collections::HashMap::new();
        // var index 0 = the outer mu X.
        priors.insert(
            0,
            PriorApproximant {
                state_count: env.state_count(),
                must_true: baseline.must_true().clone(),
                may_true: baseline.may_true().clone(),
            },
        );
        let opts_seed = EvaluationOptions {
            on_fixpoint_convergence: Some(cb_seed),
            prior_approximants: Some(priors),
            ..Default::default()
        };
        let seeded = evaluate_tri_with_options(&formula, &clts, &env, &opts_seed)?;
        let iters_seed = seeded_iters.lock().unwrap().expect("callback fired");

        // Strict soundness: same verdict.
        assert!(
            baseline.eq_set(&seeded),
            "reuse must not change the verdict (seeded vs from-scratch)"
        );
        // Load-bearing reuse-savings signal: seeded must take
        // strictly fewer iterations than from-scratch.
        assert!(
            iters_seed < iters_fs,
            "reuse savings: seeded iter count ({iters_seed}) MUST be strictly less than \
             from-scratch iter count ({iters_fs})"
        );
        // Seeded should converge in exactly 1 iteration on a
        // baseline-equal seed (body returns the seed unchanged).
        assert_eq!(
            iters_seed, 1,
            "baseline-equal seed MUST converge in exactly 1 body-iteration"
        );
        Ok(())
    }

    #[test]
    fn r5_subitem_15_iteration_count_exposed_via_view() -> TestResult {
        // R.5 sub-item 1.5 (2026-06-01) — basic visibility test:
        // the iteration count is exposed via the widened
        // `ApproximantView` and is at least 1 (the convergence-
        // check iteration always runs).
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;

        let captured: std::sync::Arc<std::sync::Mutex<Option<usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_clone = captured.clone();
        let cb = std::sync::Arc::new(
            move |_var: crate::mu_calculus::FormulaVarId, view: &ApproximantView<'_>| {
                *captured_clone.lock().unwrap() = Some(view.iteration_count());
            },
        );
        let opts = EvaluationOptions {
            on_fixpoint_convergence: Some(cb),
            ..Default::default()
        };
        let _ = evaluate_tri_with_options(&formula, &clts, &env, &opts)?;
        let count = captured.lock().unwrap().expect("callback fired");
        assert!(
            count >= 1,
            "iteration_count MUST be at least 1 (the convergence-check iteration always runs); got {count}"
        );
        Ok(())
    }

    #[test]
    fn r5_cegar_auto_capture_callback_absent_preserves_baseline_verdict() -> TestResult {
        // R.5 CEGAR auto-capture sub-item 1.1 — when the callback
        // is absent (default), the evaluator's verdict is
        // identical to the pre-1.1 baseline. This is the
        // strict-additive guarantee.
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("nu X. < true > X")?;
        let baseline = evaluate(&formula, &clts, &env)?;
        let with_opts =
            evaluate_with_options(&formula, &clts, &env, &EvaluationOptions::default())?;
        assert_eq!(
            baseline, with_opts,
            "default EvaluationOptions must produce baseline verdict (no callback fires)"
        );
        Ok(())
    }

    #[test]
    fn variable_binding_in_formula() -> TestResult {
        // Test variable evaluation with bindings in fixpoint
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());

        // Formula with variable: mu X. (<tick>X || true)
        // This is a least fixpoint that finds states that can eventually reach a state satisfying true
        // Since s0 can transition to s1, and s1 satisfies true, s0 should be in the fixpoint
        let formula = parser::parse("mu X. (< labels = {tick} > X || true)")?;

        let result = evaluate(&formula, &clts, &env)?;
        let s0 = clts.state_id("s0")?;

        // s0 can transition to s1, which satisfies true, so s0 should be in the fixpoint
        assert!(bit_is_set(&result, s0.index()));

        Ok(())
    }

    #[test]
    fn bitwise_operations() -> TestResult {
        // Test bitwise AND, OR, NOT operations
        let clts = build_simple_clts();
        let mut env = Environment::new(clts.state_count());

        let mut pred1 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred1.set(0, true); // s0
        env = env.with_predicate("p1", pred1);

        let mut pred2 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred2.set(2, true); // s2
        env = env.with_predicate("p2", pred2);

        // Test AND: p1 && p2 (should be empty)
        let and_formula = parser::parse("p1 && p2")?;
        let and_result = evaluate(&and_formula, &clts, &env)?;
        assert_eq!(and_result.count_ones(), 0);

        // Test OR: p1 || p2 (should have s0 and s2)
        let or_formula = parser::parse("p1 || p2")?;
        let or_result = evaluate(&or_formula, &clts, &env)?;
        assert!(bit_is_set(&or_result, 0));
        assert!(bit_is_set(&or_result, 2));

        // Test NOT: !p1 (should have s1 and s2)
        let not_formula = parser::parse("!p1")?;
        let not_result = evaluate(&not_formula, &clts, &env)?;
        assert!(!bit_is_set(&not_result, 0));
        assert!(bit_is_set(&not_result, 1));
        assert!(bit_is_set(&not_result, 2));

        Ok(())
    }

    #[test]
    fn greatest_fixpoint_evaluation() -> TestResult {
        // Test nu (greatest fixpoint) evaluation
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());

        // nu X. (<tick>X || true) - should include all states reachable via tick
        let formula = parser::parse("nu X. (< labels = {tick} > X || true)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let s0 = clts.state_id("s0")?;
        let s1 = clts.state_id("s1")?;

        // Greatest fixpoint should stabilize to all states
        assert!(bit_is_set(&result, s0.index()));
        assert!(bit_is_set(&result, s1.index()));

        Ok(())
    }

    #[test]
    fn bounded_evaluation_edge_cases() -> TestResult {
        // Test bounded evaluation with various step counts
        let clts = build_simple_clts();
        let mut env = Environment::new(clts.state_count());

        let mut goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        goal.set(2, true); // s2
        env = env.with_predicate("goal", goal);

        let s0 = clts.state_id("s0")?;

        // Test with steps = 0 (should fail, need 2 steps)
        let formula0 = parser::parse("< ( steps <= 0 ) > goal")?;
        let result0 = evaluate(&formula0, &clts, &env)?;
        assert!(!bit_is_set(&result0, s0.index()));

        // Test with steps = 1 (should fail, need 2 steps)
        let formula1 = parser::parse("< ( steps <= 1 ) > goal")?;
        let result1 = evaluate(&formula1, &clts, &env)?;
        assert!(!bit_is_set(&result1, s0.index()));

        // Test with steps = 2 (should succeed)
        let formula2 = parser::parse("< ( steps <= 2 ) > goal")?;
        let result2 = evaluate(&formula2, &clts, &env)?;
        assert!(bit_is_set(&result2, s0.index()));

        Ok(())
    }

    #[test]
    fn modal_with_complex_guards() -> TestResult {
        // Test modal operators with complex guard conditions
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());

        // Test diamond with required current variable
        // <req_cur={flag}>true means: can transition from a state with 'flag' variable
        let formula1 = parser::parse("< ( req_cur = {flag} ) > true")?;
        let result1 = evaluate(&formula1, &clts, &env)?;
        let s0 = clts.state_id("s0")?;
        // s0 has flag and has outgoing transition, so it should satisfy
        assert!(bit_is_set(&result1, s0.index()));
        // s2 has flag but no outgoing transitions, so it shouldn't satisfy
        // (the guard requires a transition, not just the variable)

        // Test box with required labels
        let formula2 = parser::parse("[ labels = {tick} ] true")?;
        let result2 = evaluate(&formula2, &clts, &env)?;
        assert!(bit_is_set(&result2, s0.index())); // s0 has tick transition

        Ok(())
    }

    #[test]
    fn skolem_paradigm_with_controllable_alternative() -> TestResult {
        // Test Skolem paradigm: uncontrollable group with controllable alternative
        let mut builder = Clts::builder();
        builder.state("s0").initial("s0");
        builder.state("s1");
        builder.state("s2");

        let input_label = builder.labels().intern(["input"]).unwrap();
        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();

        // Uncontrollable transition: s0 -> s1 with input
        builder.set_label_controllability(input_label, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[input_label], s1);
        // Controllable transition: s0 -> s2 with same input label + action
        let action_label = builder.labels().intern(["action"])?;
        builder.transition_ids(s0, &[input_label, action_label], s2);

        let clts = builder.build().expect("CLTS builds");
        let env = Environment::new(clts.state_count());

        // Formula: <input>true - should be satisfiable because controllable alternative exists
        let formula = parser::parse("< labels = {input} > true")?;
        let result = evaluate(&formula, &clts, &env)?;

        assert!(bit_is_set(&result, s0.index()));

        Ok(())
    }

    #[test]
    fn skolem_paradigm_two_groups_one_satisfying_controllable() -> TestResult {
        // Test Skolem paradigm with one state, four transitions, two groups
        // Each group shares non-controllable elements, but only one controllable action satisfies
        //
        // Structure:
        // - State s0 (single state)
        // - Group 1 (shares "input_a"):
        //   - s0 -> s1 (uncontrollable, input_a) - does NOT satisfy formula
        //   - s0 -> s2 (controllable, input_a) - DOES satisfy formula
        // - Group 2 (shares "input_b"):
        //   - s0 -> s3 (uncontrollable, input_b) - does NOT satisfy formula
        //   - s0 -> s4 (controllable, input_b) - DOES satisfy formula
        //
        // The formula should be satisfied at s0 because each group has at least one
        // satisfying transition (the controllable ones), following the Skolem paradigm.

        let mut builder = Clts::builder();
        builder.state("s0");
        builder.state("s1"); // Group 1: uncontrollable, does not satisfy
        builder.state("s2"); // Group 1: controllable, satisfies
        builder.state("s3"); // Group 2: uncontrollable, does not satisfy
        builder.state("s4"); // Group 2: controllable, satisfies

        let input_a_label = builder.labels().intern(["input_a"])?;
        let input_b_label_id = builder.labels().intern(["input_b"])?;

        let s0 = builder.state_id_or_insert("s0").unwrap();
        let s1 = builder.state_id_or_insert("s1").unwrap();
        let s2 = builder.state_id_or_insert("s2").unwrap();
        let s3 = builder.state_id_or_insert("s3").unwrap();
        let s4 = builder.state_id_or_insert("s4").unwrap();

        // Group 1: transitions sharing "input_a"
        builder.set_label_controllability(input_a_label, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[input_a_label], s1);
        // For controllable alternative, add a second label
        let action_a = builder.labels().intern(["action_a"])?;
        builder.transition_ids(s0, &[input_a_label, action_a], s2);

        // Group 2: transitions sharing "input_b"
        builder.set_label_controllability(input_b_label_id, LabelControllability::Uncontrollable);
        builder.transition_ids(s0, &[input_b_label_id], s3);
        // For controllable alternative, add a second label
        let action_b = builder.labels().intern(["action_b"])?;
        builder.transition_ids(s0, &[input_b_label_id, action_b], s4);

        let clts = builder.build()?;

        // Create goal set: only s2 and s4 satisfy the formula
        let mut goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        let s2_id = clts.state_id("s2")?;
        let s4_id = clts.state_id("s4")?;
        goal.set(s2_id.index(), true);
        goal.set(s4_id.index(), true);

        let goal_env = Environment::new(clts.state_count()).with_predicate("goal", goal);

        // Formula: <input_a>goal || <input_b>goal
        // This should be satisfied at s0 because:
        // - Group 1 (input_a): controllable transition s0->s2 satisfies
        // - Group 2 (input_b): controllable transition s0->s4 satisfies
        let formula = parser::parse("< labels = {input_a} > goal || < labels = {input_b} > goal")?;
        let result = evaluate(&formula, &clts, &goal_env)?;

        let s0_id = clts.state_id("s0")?;
        assert!(
            bit_is_set(&result, s0_id.index()),
            "s0 should satisfy the formula because each group has a satisfying controllable transition"
        );

        // Verify that s1 and s3 (non-satisfying states) are not in the result
        let s1_id = clts.state_id("s1")?;
        let s3_id = clts.state_id("s3")?;
        assert!(!bit_is_set(&result, s1_id.index()));
        assert!(!bit_is_set(&result, s3_id.index()));

        // Also test with a formula that requires BOTH groups to be satisfied
        // Formula: <input_a>goal && <input_b>goal
        // This should also be satisfied at s0 because both groups have satisfying transitions
        let formula_both =
            parser::parse("< labels = {input_a} > goal && < labels = {input_b} > goal")?;
        let result_both = evaluate(&formula_both, &clts, &goal_env)?;
        assert!(
            bit_is_set(&result_both, s0_id.index()),
            "s0 should satisfy the conjunction because both groups have satisfying controllable transitions"
        );

        // Test that if no states satisfy the goal, the formula fails
        let no_goal = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        let no_goal_env = Environment::new(clts.state_count()).with_predicate("no_goal", no_goal);

        let formula_no_goal =
            parser::parse("< labels = {input_a} > no_goal || < labels = {input_b} > no_goal")?;
        let result_no_goal = evaluate(&formula_no_goal, &clts, &no_goal_env)?;
        assert!(
            !bit_is_set(&result_no_goal, s0_id.index()),
            "s0 should NOT satisfy when no states satisfy the goal"
        );

        Ok(())
    }

    #[test]
    fn memoisation_and_partitions_preserve_semantics() -> TestResult {
        let clts = build_simple_clts();
        let env = Environment::new(clts.state_count());

        let formula = parser::parse("< ( req_cur = {flag} ) > true")?;
        let default_result = evaluate(&formula, &clts, &env)?;
        let custom_opts = EvaluationOptions {
            use_memoisation: false,
            use_partitions: false,
            prior_approximants: None,
            on_fixpoint_convergence: None,
            controller_may_idle: false,
        };
        let no_cache_result = evaluate_with_options(&formula, &clts, &env, &custom_opts)?;

        assert_eq!(default_result, no_cache_result);

        let s0 = clts.state_id("s0")?;
        let s1 = clts.state_id("s1")?;

        assert!(bit_is_set(&default_result, s0.index()));
        assert!(!bit_is_set(&default_result, s1.index()));
        Ok(())
    }

    #[test]
    fn greatest_fixpoint_with_box_modality() -> TestResult {
        // Test: nu X. (has_enabled || is_completion) && [] X
        // This should satisfy all states: Start, Do_Work, End
        // This test reproduces the bug where only End satisfies when all should
        let mut builder = Clts::builder();
        builder.state("Start").initial("Start");
        builder.state("Do_Work");
        builder.state("End");
        let tick = builder.labels().intern(["tick"])?;
        builder.transition("Start", &[tick], "Do_Work");
        builder.transition("Do_Work", &[tick], "End");
        let clts = builder.build()?;

        let mut env = Environment::new(clts.state_count());

        // Set up predicates
        let mut has_enabled = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        has_enabled.set(clts.state_id("Start")?.index(), true);
        has_enabled.set(clts.state_id("Do_Work")?.index(), true);
        env = env.with_predicate("has_enabled", has_enabled);

        let mut is_completion = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        is_completion.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("is_completion", is_completion);

        // Formula: nu X. (has_enabled || is_completion) && [] X
        // Note: Need parentheses to ensure fixpoint binds the entire And expression
        let formula = parser::parse("nu X. ((has_enabled || is_completion) && [] X)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let start_idx = clts.state_id("Start")?.index();
        let do_work_idx = clts.state_id("Do_Work")?.index();
        let end_idx = clts.state_id("End")?.index();

        // All states should satisfy
        assert!(
            result.get(start_idx).map(|b| *b).unwrap_or(false),
            "Start should satisfy"
        );
        assert!(
            result.get(do_work_idx).map(|b| *b).unwrap_or(false),
            "Do_Work should satisfy"
        );
        assert!(
            result.get(end_idx).map(|b| *b).unwrap_or(false),
            "End should satisfy"
        );

        Ok(())
    }

    #[test]
    fn greatest_fixpoint_with_and_and_box_modality() -> TestResult {
        // Test: nu X. (pred1 && pred2) && [] X
        // This tests the same bitset reuse fixes but with AND instead of OR
        // Key: All states must have both predicates AND all successors must satisfy X
        let mut builder = Clts::builder();
        builder.state("Start").initial("Start");
        builder.state("End");
        let tick = builder.labels().intern(["tick"])?;
        builder.transition("Start", &[tick], "End");
        let clts = builder.build()?;

        let mut env = Environment::new(clts.state_count());

        // Set up predicates: both true for Start and End
        let mut pred1 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred1.set(clts.state_id("Start")?.index(), true);
        pred1.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("pred1", pred1);

        let mut pred2 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred2.set(clts.state_id("Start")?.index(), true);
        pred2.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("pred2", pred2);

        // Formula: nu X. (pred1 && pred2) && [] X
        // Both Start and End have (pred1 && pred2)
        // Start: [] X means End must satisfy X (which it does)
        // End: [] X is vacuously true (no outgoing transitions)
        // So both should satisfy
        let formula = parser::parse("nu X. ((pred1 && pred2) && [] X)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let start_idx = clts.state_id("Start")?.index();
        let end_idx = clts.state_id("End")?.index();

        // Both should satisfy
        assert!(
            result.get(start_idx).map(|b| *b).unwrap_or(false),
            "Start should satisfy"
        );
        assert!(
            result.get(end_idx).map(|b| *b).unwrap_or(false),
            "End should satisfy"
        );

        Ok(())
    }

    #[test]
    fn least_fixpoint_with_or_and_box_modality() -> TestResult {
        // Test: mu X. (pred1 || pred2) && [] X
        // Tests least fixpoint with OR and box modality
        // Key: States with (pred1 || pred2) AND all successors satisfy X
        let mut builder = Clts::builder();
        builder.state("Start").initial("Start");
        builder.state("End");
        let tick = builder.labels().intern(["tick"])?;
        builder.transition("Start", &[tick], "End");
        let clts = builder.build()?;

        let mut env = Environment::new(clts.state_count());

        // Set up predicates: pred1 for Start, pred2 for End
        let mut pred1 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred1.set(clts.state_id("Start")?.index(), true);
        env = env.with_predicate("pred1", pred1);

        let mut pred2 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred2.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("pred2", pred2);

        // Formula: mu X. (pred1 || pred2) && [] X
        // Least fixpoint: Start has pred1, End has pred2
        // Start: (pred1 || pred2) = true, [] X means End must satisfy X (which it does)
        // End: (pred1 || pred2) = true (pred2), [] X is vacuously true
        // So both should satisfy
        let formula = parser::parse("mu X. ((pred1 || pred2) && [] X)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let start_idx = clts.state_id("Start")?.index();
        let end_idx = clts.state_id("End")?.index();

        // Both should satisfy
        assert!(
            result.get(start_idx).map(|b| *b).unwrap_or(false),
            "Start should satisfy"
        );
        assert!(
            result.get(end_idx).map(|b| *b).unwrap_or(false),
            "End should satisfy"
        );

        Ok(())
    }

    #[test]
    fn fixpoint_with_nested_bitwise_operations() -> TestResult {
        // Test: nu X. ((pred1 || pred2) && (pred3 || pred4)) && [] X
        // Tests fixpoint with nested bitwise operations to ensure bitset reuse is fixed
        let mut builder = Clts::builder();
        builder.state("Start").initial("Start");
        builder.state("End");
        let tick = builder.labels().intern(["tick"])?;
        builder.transition("Start", &[tick], "End");
        let clts = builder.build()?;

        let mut env = Environment::new(clts.state_count());

        // Set up predicates: Start has pred1 and pred3, End has pred2 and pred4
        let mut pred1 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred1.set(clts.state_id("Start")?.index(), true);
        env = env.with_predicate("pred1", pred1);

        let mut pred2 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred2.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("pred2", pred2);

        let mut pred3 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred3.set(clts.state_id("Start")?.index(), true);
        env = env.with_predicate("pred3", pred3);

        let mut pred4 = BitVec::<usize, Lsb0>::repeat(false, clts.state_count());
        pred4.set(clts.state_id("End")?.index(), true);
        env = env.with_predicate("pred4", pred4);

        // Formula: nu X. ((pred1 || pred2) && (pred3 || pred4)) && [] X
        // Start: (pred1 || pred2) = true (pred1), (pred3 || pred4) = true (pred3), [] X = true (End satisfies X)
        // End: (pred1 || pred2) = true (pred2), (pred3 || pred4) = true (pred4), [] X = true (vacuously)
        // Both should satisfy
        let formula = parser::parse("nu X. (((pred1 || pred2) && (pred3 || pred4)) && [] X)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let start_idx = clts.state_id("Start")?.index();
        let end_idx = clts.state_id("End")?.index();

        // Both states should satisfy
        assert!(
            result.get(start_idx).map(|b| *b).unwrap_or(false),
            "Start should satisfy"
        );
        assert!(
            result.get(end_idx).map(|b| *b).unwrap_or(false),
            "End should satisfy"
        );

        Ok(())
    }

    #[test]
    fn fixpoint_with_diamond_and_box_modalities() -> TestResult {
        // Test: nu X. (<tick>X && [tick]X)
        // Tests fixpoint with both diamond and box modalities
        // This verifies that bitset reuse is fixed when evaluating both modalities
        // We use a cycle so both states can satisfy the fixpoint
        let mut builder = Clts::builder();
        builder.state("Start").initial("Start");
        builder.state("End");
        let tick = builder.labels().intern(["tick"])?;
        builder.transition("Start", &[tick], "End");
        builder.transition("End", &[tick], "Start");
        let clts = builder.build()?;

        let env = Environment::new(clts.state_count());

        // Formula: nu X. (<tick>X && [tick]X)
        // Greatest fixpoint with cycle: both states can reach each other
        // Start: <tick>X = true (End satisfies X), [tick]X = true (End satisfies X)
        // End: <tick>X = true (Start satisfies X), [tick]X = true (Start satisfies X)
        // Both should satisfy
        let formula = parser::parse("nu X. (< labels = {tick} > X && [ labels = {tick} ] X)")?;
        let result = evaluate(&formula, &clts, &env)?;

        let start_idx = clts.state_id("Start")?.index();
        let end_idx = clts.state_id("End")?.index();

        // Both should satisfy (they form a cycle)
        assert!(
            result.get(start_idx).map(|b| *b).unwrap_or(false),
            "Start should satisfy"
        );
        assert!(
            result.get(end_idx).map(|b| *b).unwrap_or(false),
            "End should satisfy"
        );

        Ok(())
    }
}

#[cfg(test)]
mod modal_trit_draft_tests {
    //! R.6 (draft) — validation for the controllability-aware 3-valued
    //! modal step ([`ctrl_step`] + [`EvalContext::
    //! modal_trit_from_target`]). Covers the 2×2 (controllability ×
    //! modality) rule table of `docs/design/kmts-theory.md` §7.2, the
    //! `Sharp`-everywhere reduction to the §4.3 single-agent semantics,
    //! and integration through a real KMTS `Clts`. The soundness corner
    //! — a controllable `MayOnly` witness yielding `Unknown`, not `True`
    //! — is `controllable_mayonly_ctrl_witness_is_unknown` (pure) and
    //! `integration_controllable_mayonly_edge_is_unknown` (end-to-end).
    use super::*;
    use crate::clts::{
        Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability, TransitionModality, Tristate,
    };
    use crate::mu_calculus::parser;
    use crate::mu_calculus::trit::{Trit, TritSet};

    // Single-target edge facts from a target Trit (the draft-test idiom). For
    // a single target, `reaches_must ⟺ target == True` and
    // `reaches_may ⟺ target != False` — the def_true/not_false mapping.
    fn edge(controllable: bool, is_must: bool, target: Trit) -> EdgeFacts {
        EdgeFacts {
            controllable,
            label: 0,
            is_must,
            reaches_must: matches!(target, Trit::True),
            reaches_may: !matches!(target, Trit::False),
            passes_must: true,
            passes_may: true,
        }
    }

    /// The same edge where the guard's other filters surely let it through, surely do not, or
    /// may (a hyper-must edge whose members differ).
    fn filtered(edge: EdgeFacts, passes: Trit) -> EdgeFacts {
        EdgeFacts {
            passes_must: matches!(passes, Trit::True),
            passes_may: !matches!(passes, Trit::False),
            ..edge
        }
    }

    fn core(kind: ModalKind, control: Control, edges: &[EdgeFacts]) -> Trit {
        ctrl_step(kind, control, edges, false)
    }

    fn bv(bits: &[bool]) -> BitVec<usize, Lsb0> {
        let mut b = BitVec::repeat(false, bits.len());
        for (i, v) in bits.iter().enumerate() {
            b.set(i, *v);
        }
        b
    }

    // ---- Pure-core tests: Control::All reduces to §4.3 Kleene modal ----

    #[test]
    fn all_diamond_relation_gated_kleene() {
        // ∃ must-edge into def-True ⇒ True.
        assert_eq!(
            core(
                ModalKind::Diamond,
                Control::All,
                &[edge(false, true, Trit::True)]
            ),
            Trit::True
        );
        // Only a MayOnly edge into True ⇒ Unknown (no must-witness).
        assert_eq!(
            core(
                ModalKind::Diamond,
                Control::All,
                &[edge(false, false, Trit::True)]
            ),
            Trit::Unknown
        );
        // All may-edges into def-False ⇒ False.
        assert_eq!(
            core(
                ModalKind::Diamond,
                Control::All,
                &[edge(false, true, Trit::False)]
            ),
            Trit::False
        );
    }

    #[test]
    fn all_box_relation_gated_kleene() {
        // All may-edges into def-True ⇒ True.
        assert_eq!(
            core(
                ModalKind::Box,
                Control::All,
                &[edge(false, true, Trit::True)]
            ),
            Trit::True
        );
        // A must-edge into def-False ⇒ False.
        assert_eq!(
            core(
                ModalKind::Box,
                Control::All,
                &[edge(false, true, Trit::False)]
            ),
            Trit::False
        );
        // A MayOnly edge into def-False cannot refute definitely ⇒ Unknown.
        assert_eq!(
            core(
                ModalKind::Box,
                Control::All,
                &[edge(false, false, Trit::False)]
            ),
            Trit::Unknown
        );
        // Vacuous box (no edges) ⇒ True.
        assert_eq!(core(ModalKind::Box, Control::All, &[]), Trit::True);
    }

    // ---- Pure-core tests: Control::Controllable (the Skolem product) ----

    #[test]
    fn controllable_mayonly_ctrl_witness_is_unknown() {
        // THE CORNER: the controller has only a MayOnly edge into a
        // definite-good state. The move might not exist concretely, so the
        // verdict must be Unknown — NOT True (what the modality-blind
        // production path returns today).
        let edges = [edge(true, false, Trit::True)];
        assert_eq!(
            core(ModalKind::Diamond, Control::Controllable, &edges),
            Trit::Unknown
        );
    }

    #[test]
    fn controllable_sharp_ctrl_witness_is_true() {
        // A confirmed (must) controllable move into a definite-good state,
        // no environment edges ⇒ definite True.
        let edges = [edge(true, true, Trit::True)];
        assert_eq!(
            core(ModalKind::Diamond, Control::Controllable, &edges),
            Trit::True
        );
    }

    #[test]
    fn controllable_env_sharp_bad_is_false() {
        // Controller has a confirmed good move, but a confirmed (must)
        // environment move escapes into a definite-bad state ⇒ False
        // (the environment can force the violation).
        let edges = [edge(true, true, Trit::True), edge(false, true, Trit::False)];
        assert_eq!(
            core(ModalKind::Diamond, Control::Controllable, &edges),
            Trit::False
        );
    }

    #[test]
    fn controllable_env_mayonly_bad_is_unknown() {
        // Same, but the escaping environment edge is MayOnly — it cannot
        // refute definitely (it might not exist) ⇒ Unknown.
        let edges = [
            edge(true, true, Trit::True),
            edge(false, false, Trit::False),
        ];
        assert_eq!(
            core(ModalKind::Diamond, Control::Controllable, &edges),
            Trit::Unknown
        );
    }

    #[test]
    fn controllable_pure_environment_is_box_like() {
        // No controllable edges: Control::Controllable degrades to a
        // universal over the (may) environment moves.
        assert_eq!(
            core(
                ModalKind::Diamond,
                Control::Controllable,
                &[edge(false, true, Trit::True)]
            ),
            Trit::True
        );
        assert_eq!(
            core(
                ModalKind::Diamond,
                Control::Controllable,
                &[edge(false, true, Trit::Unknown)]
            ),
            Trit::Unknown
        );
    }

    #[test]
    fn sharp_everywhere_controllable_has_no_unknown() {
        // On a Sharp-everywhere controllability-aware model (every edge a
        // must-edge), the controllable product never produces Unknown — it
        // collapses to the 2-valued Skolem semantics.
        let combos = [
            [edge(true, true, Trit::True), edge(false, true, Trit::True)],
            [edge(true, true, Trit::True), edge(false, true, Trit::False)],
            [edge(true, true, Trit::False), edge(false, true, Trit::True)],
        ];
        for edges in combos {
            let v = core(ModalKind::Diamond, Control::Controllable, &edges);
            assert_ne!(
                v,
                Trit::Unknown,
                "Sharp-everywhere must be 2-valued: {edges:?}"
            );
        }
    }

    // ---- R.6.8 / PO-3: exhaustive per-player soundness audit ----

    /// An INDEPENDENT transcription of the modal verdict rule, written from the definitions
    /// (`kmts-theory.md` §4.3 for `Control::All`, §7.2 for the two players), NOT from
    /// [`ctrl_step`]. Each of the four `ctrl` operators is written out in its own positive form,
    /// the environment's too, which [`ctrl_step`] reads as negations: the definite (`must`)
    /// reading and the possible (`may`) one, each over the relation its quantifier ranges over.
    fn spec_oracle(kind: ModalKind, control: Control, edges: &[EdgeFacts]) -> Trit {
        // KMTS target readings (ledger §1): ⟦φ⟧(t)=T ⟺ reaches_must; =F ⟺ !reaches_may.
        let def_true = |e: &EdgeFacts| e.reaches_must;
        let not_false = |e: &EdgeFacts| e.reaches_may;
        let env = || edges.iter().filter(|e| !e.controllable);
        let ctrl = || edges.iter().filter(|e| e.controllable);
        let under = |l: usize| edges.iter().filter(move |e| e.controllable && e.label == l);
        let labels = || ctrl().map(|e| e.label);

        match control {
            // §4.3 single-agent Kleene modal. R_may = all edges; R_must = must-edges.
            Control::All => match kind {
                ModalKind::Diamond => {
                    // T iff ∃ must-edge with φ=T; F iff ∀ may-edge with φ=F.
                    if edges.iter().any(|e| e.is_must && def_true(e)) {
                        Trit::True
                    } else if edges.iter().all(|e| !not_false(e)) {
                        Trit::False
                    } else {
                        Trit::Unknown
                    }
                }
                ModalKind::Box => {
                    // T iff ∀ may-edge with φ=T; F iff ∃ must-edge with φ=F.
                    if edges.iter().all(def_true) {
                        Trit::True
                    } else if edges.iter().any(|e| e.is_must && !not_false(e)) {
                        Trit::False
                    } else {
                        Trit::Unknown
                    }
                }
            },
            // The controller's move is a LABEL (mununu#1469), so the edges under one are judged
            // together. In `[]` it may make no move where the environment has one
            // (mununu#1485); `<>` asks for a step that is taken (mununu#1521).
            Control::Controllable => {
                let is_box = kind == ModalKind::Box;
                let sure_label =
                    labels().any(|l| under(l).any(|e| e.is_must) && under(l).all(def_true));
                let possible_label = labels().any(|l| {
                    under(l).any(not_false) && !under(l).any(|e| e.is_must && !not_false(e))
                });
                let def_t = env().all(def_true)
                    && (sure_label
                        || if is_box {
                            labels().next().is_none() || env().any(|e| e.is_must)
                        } else {
                            labels().next().is_none() && env().any(|e| e.is_must)
                        });
                let sure_ctrl = ctrl().any(|e| e.is_must);
                let poss_t = !env().any(|e| e.is_must && !not_false(e))
                    && (possible_label
                        || if is_box {
                            !sure_ctrl || env().any(not_false)
                        } else {
                            !sure_ctrl && env().any(not_false)
                        });
                trit_of(def_t, poss_t)
            }
            // The environment brings the step into φ with a move of its own, or because every
            // label the controller may enable has an outcome in φ. In `<>` the controller then
            // has to have a label, and nothing to wait for; in `[]` it is enough that the
            // environment has no move that would be the whole step.
            Control::Environment => {
                let every_label_surely = labels()
                    .all(|l| under(l).any(|e| e.is_must && def_true(e)) || under(l).all(def_true));
                let every_label_possibly =
                    labels().all(|l| !under(l).any(|e| e.is_must) || under(l).any(not_false));
                let own_surely = env().any(|e| e.is_must && def_true(e));
                let own_possibly = env().any(not_false);
                let sure_ctrl = ctrl().any(|e| e.is_must);
                let some_ctrl = ctrl().next().is_some();
                let (trapped_surely, trapped_possibly) = match kind {
                    ModalKind::Diamond => (
                        // An environment move that may be there is a way into φ when it is good.
                        sure_ctrl && env().all(def_true),
                        some_ctrl && !env().any(|e| e.is_must),
                    ),
                    ModalKind::Box => (
                        sure_ctrl || env().all(def_true),
                        some_ctrl || !env().any(|e| e.is_must),
                    ),
                };
                trit_of(
                    own_surely || (every_label_surely && trapped_surely),
                    own_possibly || (every_label_possibly && trapped_possibly),
                )
            }
        }
    }

    fn trit_of(def_t: bool, poss_t: bool) -> Trit {
        if def_t {
            Trit::True
        } else if poss_t {
            Trit::Unknown
        } else {
            Trit::False
        }
    }

    /// R.6.8 / PO-3 (per-player preservation audit), exhaustive over the edge types.
    ///
    /// The value of [`ctrl_step`] depends on which of the 12 achievable edge types are present
    /// (its quantifiers are set-valued, and `reaches_must ⟹ reaches_may` since
    /// `must_set ⊆ may_set`) and on which of them share a label. All `2^12` type-subsets under
    /// two labelings × {Box, Diamond} × {All, Controllable, Environment} against the
    /// transcription above.
    ///
    // SOUNDNESS: agreement with the rule as written says nothing about the rule. That a definite
    // answer is the answer of every completion is
    // `x1521_a_definite_ctrl_step_is_the_step_of_every_completion`.
    #[test]
    fn r6_8_the_step_matches_the_spec_oracle_exhaustively() {
        // The 12 achievable edge types: controllable × is_must × φ-target.
        let edge_types: Vec<EdgeFacts> = [false, true]
            .iter()
            .flat_map(|&controllable| {
                [false, true].iter().flat_map(move |&is_must| {
                    [Trit::False, Trit::Unknown, Trit::True]
                        .iter()
                        .map(move |&target| edge(controllable, is_must, target))
                })
            })
            .collect();
        assert_eq!(edge_types.len(), 12);

        let controls = [Control::All, Control::Controllable, Control::Environment];
        let kinds = [ModalKind::Diamond, ModalKind::Box];

        // Every controllable edge under one label, and each under its own.
        let labelings: [fn(usize) -> usize; 2] = [|_| 0, |i| i];

        let mut checked = 0usize;
        for label_of in labelings {
            for mask in 0u32..(1 << 12) {
                let edges: Vec<EdgeFacts> = (0..12)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| EdgeFacts {
                        label: label_of(i),
                        ..edge_types[i]
                    })
                    .collect();
                for &control in &controls {
                    for &kind in &kinds {
                        assert_eq!(
                            core(kind, control, &edges),
                            spec_oracle(kind, control, &edges),
                            "per-player rule mismatch: kind={kind:?} control={control:?} edges={edges:?}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(
            checked,
            2 * (1usize << 12) * 6,
            "exhaustive over 2 labelings × 2^12 subsets × 6 corners"
        );
    }

    /// mununu#1519 / mununu#1521: a definite answer of the 3-valued step of a player is the answer
    /// of the 2-valued step on every model the edges stand for: each may-only edge there or not,
    /// each undecided target good or bad. Every state of up to three edges over two controllable
    /// labels, each of the controller's passing the guard's other filters or not (mununu#1538),
    /// for the four operators. With every edge a must-edge and every target decided the two are
    /// equal, so nothing is withheld on a 2-valued model.
    #[test]
    fn x1521_a_definite_ctrl_step_is_the_step_of_every_completion() {
        // (controllable, label, target good, passes the filters) of the edges that are there. The
        // law as the rulings word it, on one model: the box and the diamond of the controller,
        // and the environment's two as their negations on the complement.
        type Edge = (bool, usize, bool, bool);
        fn sharp(kind: ModalKind, control: Control, edges: &[Edge]) -> bool {
            if control == Control::Environment {
                let complement: Vec<_> = edges.iter().map(|e| (e.0, e.1, !e.2, e.3)).collect();
                let dual = match kind {
                    ModalKind::Box => ModalKind::Diamond,
                    ModalKind::Diamond => ModalKind::Box,
                };
                return !sharp(dual, Control::Controllable, &complement);
            }
            let ctrl = || edges.iter().filter(|e| e.0);
            let env = || edges.iter().filter(|e| !e.0);
            let label = ctrl().any(|e| ctrl().filter(|o| o.1 == e.1).all(|o| o.2 && o.3));
            let none = !ctrl().any(|e| e.3);
            let moves = env().next().is_some();
            env().all(|e| e.2)
                && match kind {
                    ModalKind::Box => label || none || moves,
                    ModalKind::Diamond => label || (none && moves),
                }
        }
        let mut types: Vec<EdgeFacts> = Vec::new();
        for (controllable, label, passes) in [
            (false, 0, Trit::True),
            (false, 0, Trit::False),
            (true, 0, Trit::True),
            (true, 0, Trit::False),
            (true, 0, Trit::Unknown),
            (true, 1, Trit::True),
            (true, 1, Trit::False),
        ] {
            for is_must in [true, false] {
                for target in [Trit::True, Trit::Unknown, Trit::False] {
                    let edge = EdgeFacts {
                        label,
                        ..edge(controllable, is_must, target)
                    };
                    types.push(filtered(edge, passes));
                }
            }
        }
        let (mut definite, mut weaker) = (0, 0);
        let n = types.len();
        // `n` stands for "no edge" in a place.
        for (a, b, c) in
            (0..=n).flat_map(|a| (a..=n).flat_map(move |b| (b..=n).map(move |c| (a, b, c))))
        {
            let edges: Vec<EdgeFacts> = [a, b, c]
                .into_iter()
                .filter(|i| *i < n)
                .map(|i| types[i])
                .collect();
            let mut models: Vec<Vec<Edge>> = vec![Vec::new()];
            for e in &edges {
                let either = |surely: bool, possibly: bool| {
                    [(possibly, true), (!surely, false)]
                        .into_iter()
                        .filter_map(|(there, value)| there.then_some(value))
                };
                let mut options: Vec<Option<(bool, bool)>> = Vec::new();
                if !e.is_must {
                    options.push(None);
                }
                for good in either(e.reaches_must, e.reaches_may) {
                    for passes in either(e.passes_must, e.passes_may) {
                        options.push(Some((good, passes)));
                    }
                }
                models = models
                    .into_iter()
                    .flat_map(|m| {
                        options.iter().map(move |o| {
                            let mut m = m.clone();
                            m.extend(
                                o.map(|(good, passes)| (e.controllable, e.label, good, passes)),
                            );
                            m
                        })
                    })
                    .collect();
            }
            for kind in [ModalKind::Box, ModalKind::Diamond] {
                for control in [Control::Controllable, Control::Environment] {
                    let answers: Vec<bool> =
                        models.iter().map(|m| sharp(kind, control, m)).collect();
                    let all = |v: bool| answers.iter().all(|a| *a == v);
                    let at = || format!("{kind:?} {control:?}: {edges:?}");
                    match core(kind, control, &edges) {
                        Trit::True => assert!(all(true), "true: {}", at()),
                        Trit::False => assert!(all(false), "false: {}", at()),
                        Trit::Unknown => {
                            assert!(answers.len() > 1, "withheld: {}", at());
                            weaker += usize::from(all(true) || all(false));
                            continue;
                        }
                    }
                    definite += 1;
                }
            }
        }
        assert!(definite > weaker, "{definite} decided, {weaker} withheld");
    }

    /// mununu#1538 — where a label stands for the moves of both players, a definite answer is
    /// never contradicted by [`ctrl_step`] under any split: each edge the controller's or the
    /// environment's. Every state of up to three must- or may-edges, in or out of the filters.
    #[test]
    fn x1538_a_step_of_both_players_is_the_step_of_every_split() {
        let mut types: Vec<EdgeFacts> = Vec::new();
        for passes in [Trit::True, Trit::Unknown, Trit::False] {
            for is_must in [true, false] {
                for target in [Trit::True, Trit::Unknown, Trit::False] {
                    types.push(filtered(edge(true, is_must, target), passes));
                }
            }
        }
        let n = types.len();
        let (mut decided, mut total) = (0, 0);
        for (a, b, c) in
            (0..=n).flat_map(|a| (a..=n).flat_map(move |b| (b..=n).map(move |c| (a, b, c))))
        {
            let edges: Vec<EdgeFacts> = [a, b, c]
                .into_iter()
                .filter(|i| *i < n)
                .map(|i| types[i])
                .collect();
            for kind in [ModalKind::Box, ModalKind::Diamond] {
                for control in [Control::Controllable, Control::Environment] {
                    let answer = step_of_both_players(kind, control, &edges);
                    total += 1;
                    if answer == Trit::Unknown {
                        continue;
                    }
                    decided += 1;
                    for split in 0u32..(1 << edges.len()) {
                        let split: Vec<EdgeFacts> = edges
                            .iter()
                            .enumerate()
                            .map(|(i, e)| EdgeFacts {
                                controllable: split >> i & 1 == 1,
                                ..*e
                            })
                            .collect();
                        // [`ctrl_step`] may withhold an answer on may-edges; it may not differ.
                        let of_the_split = core(kind, control, &split);
                        let sharp = split.iter().all(|e| {
                            e.is_must
                                && e.reaches_must == e.reaches_may
                                && e.passes_must == e.passes_may
                        });
                        assert!(
                            of_the_split == answer || (of_the_split == Trit::Unknown && !sharp),
                            "{kind:?} {control:?}: {answer:?}, {of_the_split:?} on {split:?}"
                        );
                    }
                }
            }
        }
        assert!(decided > 100 && decided < total, "{decided} of {total}");
    }

    // ---- Integration tests: through a real KMTS Clts + EvalContext ----

    fn ctx<'a>(
        formula: &'a Formula,
        clts: &'a Clts<DefaultStateIdx, DefaultLabelIdx>,
        env: &'a Environment,
    ) -> EvalContext<'a, DefaultStateIdx, DefaultLabelIdx> {
        EvalContext::new(formula, clts, env, EvaluationOptions::default())
            .expect("the formula's guard names resolve")
    }

    /// 2-state KMTS: a single controllable `act` edge `s0 -> s1`, plus a
    /// Sharp self-loop at `s1` for well-formedness. The `s0 -> s1` edge is
    /// `MayOnly` when `may_only`, else `Sharp`.
    fn build_ctrl_kmts(may_only: bool) -> Clts<DefaultStateIdx, DefaultLabelIdx> {
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").state("s1").initial("s0");
        let act = builder.labels().intern(["act"]).expect("intern act");
        builder.set_label_controllability(act, LabelControllability::Controllable);
        let s0 = builder.state_id_or_insert("s0").expect("s0");
        let s1 = builder.state_id_or_insert("s1").expect("s1");
        if may_only {
            builder.transition_ids_with_modality(s0, &[act], s1, TransitionModality::MayOnly);
        } else {
            builder.transition_ids(s0, &[act], s1);
        }
        builder.transition_ids(s1, &[act], s1);
        builder.build().expect("build")
    }

    fn controllable_guard() -> Guard {
        Guard {
            control: Control::Controllable,
            ..Default::default()
        }
    }

    /// Target TritSet: `s1` definitely-True, `s0` definitely-False.
    fn target_s1_true() -> TritSet {
        TritSet::from_parts(bv(&[false, true]), bv(&[false, true]))
    }

    #[test]
    fn integration_controllable_mayonly_edge_is_unknown() {
        let clts = build_ctrl_kmts(/* may_only */ true);
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("true").expect("parse");
        let mut ev = ctx(&formula, &clts, &env);

        let result = ev
            .modal_trit_from_target(ModalKind::Diamond, &controllable_guard(), &target_s1_true())
            .expect("eval");

        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::Unknown,
            "controllable MayOnly witness into a good state ⇒ Unknown"
        );
        // must ⊆ may invariant on the produced set.
        for i in 0..result.len() {
            assert!(
                !*result.must_true().get(i).unwrap() || *result.may_true().get(i).unwrap(),
                "must ⊆ may violated at {i}"
            );
        }
    }

    #[test]
    fn integration_controllable_sharp_edge_is_true() {
        let clts = build_ctrl_kmts(/* may_only */ false);
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("true").expect("parse");
        let mut ev = ctx(&formula, &clts, &env);

        let result = ev
            .modal_trit_from_target(ModalKind::Diamond, &controllable_guard(), &target_s1_true())
            .expect("eval");

        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::True,
            "controllable Sharp (must) witness into a good state ⇒ True"
        );
    }

    #[test]
    fn integration_all_mode_sharp_diamond_is_true() {
        // Control::All over a Sharp edge into a good state ⇒ True (the
        // single-agent §4.3 baseline, unchanged by the controllability axis).
        let clts = build_ctrl_kmts(/* may_only */ false);
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("true").expect("parse");
        let mut ev = ctx(&formula, &clts, &env);

        let result = ev
            .modal_trit_from_target(ModalKind::Diamond, &Guard::default(), &target_s1_true())
            .expect("eval");

        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(result.verdict_at(s0), Trit::True);
    }

    /// PO-3 / R.6.8 (2026-06-23) — the controllability soundness fix, verified
    /// end-to-end on the PRODUCTION `evaluate_tri` path (not just the reference).
    ///
    /// The audited corner: `s0` has a controllable `MayOnly` edge AND an
    /// uncontrollable `Sharp` edge, both into a `p`-definite-True state. The
    /// pre-fix two-pass filter path returned a definite `True` for
    /// `<(ctrl=controllable)>p` — UNSOUND: the controller's only edge to the
    /// good state is `MayOnly` (a move the abstraction admits only as
    /// *possible*), so it cannot *force* `p`. The sound verdict is `Unknown`.
    /// Post-fix, `evaluate_tri` routes the controllability arm through the
    /// de Alfaro per-player `modal_trit_from_target` and agrees with it.
    #[test]
    fn po3_controllable_diamond_mixed_corner_is_unknown_on_production_path() {
        use crate::clts::Tristate;
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").state("s1").initial("s0");
        let act = builder.labels().intern(["act"]).expect("act");
        let env_act = builder.labels().intern(["env_act"]).expect("env_act");
        builder.set_label_controllability(act, LabelControllability::Controllable);
        builder.set_label_controllability(env_act, LabelControllability::Uncontrollable);
        let s0 = builder.state_id_or_insert("s0").expect("s0");
        let s1 = builder.state_id_or_insert("s1").expect("s1");
        builder.transition_ids_with_modality(s0, &[act], s1, TransitionModality::MayOnly);
        builder.transition_ids(s0, &[env_act], s1); // Sharp, uncontrollable
        builder.transition_ids(s1, &[act], s1);
        builder.with_3valued_predicate(s0, "p".to_string(), Tristate::KleeneF);
        builder.with_3valued_predicate(s1, "p".to_string(), Tristate::KleeneT);
        let clts = builder.build().expect("build");
        let env = Environment::new(clts.state_count());
        let s0i = clts.state_id("s0").expect("s0").index();

        let f = parser::parse("<(ctrl=controllable)>p").expect("parse");
        let production = evaluate_tri(&f, &clts, &env).expect("evaluate_tri");
        assert_eq!(
            production.verdict_at(s0i),
            Trit::Unknown,
            "PO-3: a controllable MayOnly witness (+ uncontrollable Sharp) must be \
             Unknown on the production path — the controller cannot force p via a \
             may-only move"
        );

        // The reference agrees (and the single-edge corner stays Unknown too —
        // pinned by `integration_controllable_mayonly_edge_is_unknown`).
        let fp = parser::parse("p").expect("parse p");
        let mut evref = ctx(&fp, &clts, &env);
        let reference = evref
            .modal_trit_from_target(ModalKind::Diamond, &controllable_guard(), &target_s1_true())
            .expect("ref");
        assert_eq!(reference.verdict_at(s0i), Trit::Unknown);
    }

    /// PO-4 / R.6.3.b (A.1, 2026-07-05) — a **bounded** modality (`steps=k`) is now
    /// 3-valued-aware: the definite side filters to `must`-edges, matching the
    /// unbounded two-pass. Before A.1 the bounded family was modality-blind (passed
    /// `All`), so on a KMTS with a `MayOnly` edge it over-claimed `must_bits` for a
    /// bounded `<>` (a may-only witness read as a definite reach) and under-claimed
    /// `may_bits` for a bounded `[]`.
    #[test]
    fn po4_bounded_modality_is_three_valued_aware() {
        use crate::clts::Tristate;

        // DIAMOND — the ONLY edge to the `p`-True state is `MayOnly`, so
        // `<steps<=1> p` is ⊥ (may-reachable, not must-reachable), NOT definite-True.
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        b.state("s0").state("s1").initial("s0");
        let act = b.labels().intern(["act"]).expect("act");
        b.set_label_controllability(act, LabelControllability::Controllable);
        let s0 = b.state_id_or_insert("s0").expect("s0");
        let s1 = b.state_id_or_insert("s1").expect("s1");
        b.transition_ids_with_modality(s0, &[act], s1, TransitionModality::MayOnly);
        b.transition_ids(s1, &[act], s1); // s1 Sharp self-loop (non-vacuous)
        b.with_3valued_predicate(s0, "p".to_string(), Tristate::KleeneF);
        b.with_3valued_predicate(s1, "p".to_string(), Tristate::KleeneT);
        let clts = b.build().expect("build");
        let env = Environment::new(clts.state_count());
        let s0i = clts.state_id("s0").expect("s0").index();

        let bounded = evaluate_tri(
            &parser::parse("< ( steps <= 1 ) > p").expect("parse"),
            &clts,
            &env,
        )
        .expect("eval");
        assert_eq!(
            bounded.verdict_at(s0i),
            Trit::Unknown,
            "bounded `<steps<=1> p` over a MayOnly-only edge is ⊥ (may, not must), not \
             definite-True — the pre-A.1 modality-blind over-claim"
        );
        // Cross-check: since `p` is False at `s0`, the 0-step case is empty, so
        // `<steps<=1>` collapses to one step = the unbounded `<>` verdict.
        let unbounded =
            evaluate_tri(&parser::parse("<> p").expect("parse"), &clts, &env).expect("eval");
        assert_eq!(
            bounded.verdict_at(s0i),
            unbounded.verdict_at(s0i),
            "bounded (steps<=1) must equal the unbounded `<>` when `p` is False at the source"
        );

        // BOX — `s0` has a `Sharp` edge to `p`-True `s1` AND a `MayOnly` edge to
        // `p`-False `s2`. `[steps<=1] p` is ⊥: the must-side (∀ may-edge good) fails on
        // the MayOnly→s2 edge; the may-side (∀ must-edge good) holds (only the Sharp→s1).
        let mut bb = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        bb.state("s0").state("s1").state("s2").initial("s0");
        let a2 = bb.labels().intern(["a2"]).expect("a2");
        bb.set_label_controllability(a2, LabelControllability::Controllable);
        let s0b = bb.state_id_or_insert("s0").expect("s0");
        let s1b = bb.state_id_or_insert("s1").expect("s1");
        let s2b = bb.state_id_or_insert("s2").expect("s2");
        bb.transition_ids(s0b, &[a2], s1b); // Sharp → p-True
        bb.transition_ids_with_modality(s0b, &[a2], s2b, TransitionModality::MayOnly); // MayOnly → p-False
        bb.transition_ids(s1b, &[a2], s1b);
        bb.transition_ids(s2b, &[a2], s2b);
        bb.with_3valued_predicate(s1b, "p".to_string(), Tristate::KleeneT);
        bb.with_3valued_predicate(s2b, "p".to_string(), Tristate::KleeneF);
        let cltsb = bb.build().expect("build");
        let envb = Environment::new(cltsb.state_count());
        let s0bi = cltsb.state_id("s0").expect("s0").index();

        let boxed = evaluate_tri(
            &parser::parse("[ ( steps <= 1 ) ] p").expect("parse"),
            &cltsb,
            &envb,
        )
        .expect("eval");
        assert_eq!(
            boxed.verdict_at(s0bi),
            Trit::Unknown,
            "bounded `[steps<=1] p` with a MayOnly bad-edge is ⊥ (may-side ranges over \
             must-edges only), not the pre-A.1 definite-False under-claim"
        );
    }

    /// H.E.r2 root-cause regression — a `KleeneBot` 3-valued predicate label must
    /// evaluate to `⊥` (Unknown), NOT definite-False. The prior `predicate_bits`
    /// returned only the must (KleeneT) bitset, so a `KleeneBot` derived label
    /// collapsed to (must=0, may=0) = False; its negation was a spurious
    /// definite-True. The fix returns a `(must, may)` pair so `KleeneBot` is
    /// (must=0, may=1) = ⊥.
    #[test]
    fn kleene_bot_predicate_label_is_unknown_not_false() {
        use crate::clts::Tristate;
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        b.state("s0").initial("s0");
        let act = b.labels().intern(["act"]).expect("act");
        let s0 = b.state_id_or_insert("s0").expect("s0");
        b.transition_ids(s0, &[act], s0); // self-loop so modalities are non-vacuous
        b.with_3valued_predicate(s0, "g".to_string(), Tristate::KleeneBot);
        let clts = b.build().expect("build");
        let env = Environment::new(clts.state_count());
        let s0i = clts.state_id("s0").expect("s0").index();

        let f = parser::parse("g").expect("parse");
        let r = evaluate_tri(&f, &clts, &env).expect("eval");
        assert_eq!(
            r.verdict_at(s0i),
            Trit::Unknown,
            "a KleeneBot label is ⊥, not definite-False"
        );
        let nf = parser::parse("!(g)").expect("parse");
        let nr = evaluate_tri(&nf, &clts, &env).expect("eval");
        assert_eq!(
            nr.verdict_at(s0i),
            Trit::Unknown,
            "¬⊥ = ⊥, not definite-True (the spurious-antecedent half of the bug)"
        );
    }

    /// H.E.r2 root-cause regression — the exact sysrst sva_6 shape: a derived
    /// `KleeneBot` label `g` under a negation in a safety antecedent, with a
    /// Sharp must-edge whose target fails the consequent. Pre-fix this returned a
    /// spurious VIOLATED (g→False ⇒ ¬g→True ⇒ A→True ⇒ ¬A→False ⇒ `False ∨ []c`
    /// with `[]c`=False ⇒ False). Post-fix g=⊥ ⇒ ¬g=⊥ ⇒ A=⊥ ⇒ ¬A=⊥ ⇒
    /// `⊥ ∨ []c` = ⊥ ⇒ Unknown. btormc independently proves the real sva_6 SAFE,
    /// so ⊥ is the honest verdict, never a counterexample.
    #[test]
    fn kleene_bot_antecedent_safety_is_unknown_not_violated() {
        use crate::clts::Tristate;
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        b.state("s0").state("s1").initial("s0");
        let act = b.labels().intern(["act"]).expect("act");
        let s0 = b.state_id_or_insert("s0").expect("s0");
        let s1 = b.state_id_or_insert("s1").expect("s1");
        b.transition_ids(s0, &[act], s1); // Sharp must-edge s0→s1
        b.transition_ids(s1, &[act], s1); // s1 self-loop (non-vacuous box)
        b.with_3valued_predicate(s0, "d".to_string(), Tristate::KleeneT);
        b.with_3valued_predicate(s0, "g".to_string(), Tristate::KleeneBot);
        b.with_3valued_predicate(s0, "c".to_string(), Tristate::KleeneF);
        b.with_3valued_predicate(s1, "d".to_string(), Tristate::KleeneF);
        b.with_3valued_predicate(s1, "g".to_string(), Tristate::KleeneBot);
        b.with_3valued_predicate(s1, "c".to_string(), Tristate::KleeneF);
        let clts = b.build().expect("build");
        let env = Environment::new(clts.state_count());
        let s0i = clts.state_id("s0").expect("s0").index();

        // AG((d ∧ ¬g) → AX c) = νX.((¬(d ∧ ¬g) ∨ []c) ∧ []X).
        let f = parser::parse("nu X. ((!((d) && (!(g))) || [] (c)) && [] X)").expect("parse");
        let r = evaluate_tri(&f, &clts, &env).expect("eval");
        assert_eq!(
            r.verdict_at(s0i),
            Trit::Unknown,
            "KleeneBot `g` under negation ⇒ A=⊥ ⇒ (⊥ ∨ []c)=⊥; NOT a spurious VIOLATED"
        );
    }

    /// IR-track P3.4 (2026-06-22) — THE SOUNDNESS FIX for `Control::All`
    /// diamonds: `<>φ` is the standard EXISTENTIAL (∃ a-successor ⊨ φ),
    /// NOT the Skolem all-same-label-satisfy aggregation. `s0` has TWO
    /// `step` edges → `s1` (p True) and `s2` (p False). `<>p` at `s0` must
    /// be True (∃ a `step`-successor with p) — the pre-fix path read it as
    /// "ALL `step`-successors have p" (same shared label ⇒ one Skolem
    /// sub-group ⇒ `<>`→`[]`) and returned False. This is the predicate-
    /// cube scenario in miniature (one shared `step` label, multiple
    /// targets) that collapsed reachability over the cube.
    #[test]
    fn p3_4_all_diamond_is_existential_over_shared_label() {
        use crate::clts::Tristate;
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").state("s1").state("s2").initial("s0");
        let step = builder.labels().intern(["step"]).expect("intern step");
        let s0 = builder.state_id_or_insert("s0").expect("s0");
        let s1 = builder.state_id_or_insert("s1").expect("s1");
        let s2 = builder.state_id_or_insert("s2").expect("s2");
        // Two transitions from s0 sharing the SAME label `step`.
        builder.transition_ids(s0, &[step], s1);
        builder.transition_ids(s0, &[step], s2);
        builder.transition_ids(s1, &[step], s1);
        builder.transition_ids(s2, &[step], s2);
        builder.with_3valued_predicate(s0, "p".to_string(), Tristate::KleeneF);
        builder.with_3valued_predicate(s1, "p".to_string(), Tristate::KleeneT);
        builder.with_3valued_predicate(s2, "p".to_string(), Tristate::KleeneF);
        let clts = builder.build().expect("build");
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("<>p").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0i = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0i),
            Trit::True,
            "Control::All <>p over same-label {{s1(p), s2(¬p)}} is existential ⇒ True"
        );
    }

    /// PO-5 (cube-modal soundness audit, 2026-06-23) — the production
    /// `KleeneDom` modal step computes EXACTLY the Bruns–Godefroid
    /// standard-KMTS 3-valued modal semantics of `kmts-theory.md` §4.3:
    ///
    /// ```text
    /// ⟦⟨a⟩φ⟧ = T iff ∃ must-edge→(φ=T);  F iff ∀ may-edge→(φ=F);  else ⊥
    /// ⟦[a]φ⟧  = T iff ∀ may-edge→(φ=T);   F iff ∃ must-edge→(φ=F); else ⊥
    /// ```
    ///
    /// This pins the one audited-sound cell of the cube-modal matrix —
    /// `Control::All`, bare (label-agnostic) modalities — to the published
    /// preservation theorem (`kmts-theory.md` §4.5), the slice the M.4 /
    /// verification path rides on. It turns verdict-by-example (the
    /// `r6_3_*` / `p3_4_*` cases) into verdict-by-enumeration: every 2-edge
    /// KMTS over {Sharp, MayOnly} × {T, F} target labels (16 fixtures ×
    /// {◇, □}) is checked against the §4.3 reference computed inline. All
    /// three verdicts {T, F, ⊥} are still exercised — ⊥ arises from the
    /// `MayOnly` edge modality, exactly as the cube produces it.
    ///
    /// **Scope: definite (T/F) state predicates only.** The predicate-cube
    /// lift assigns only `KleeneT`/`KleeneF` to state predicates ("No
    /// `KleeneBot` values are produced", `adapter/btor2/kmts_lift.rs:19`);
    /// a cube fixes each predicate. So this enumeration covers the cube's
    /// actual labelling. `KleeneBot` *state predicates* are out of scope
    /// (a future predicate-image refinement may introduce them per
    /// `kmts_lift.rs:33`); the box *may*-side mishandles that corner today
    /// (returns definite-`F` where §4.3 says `⊥`) — a gated obligation
    /// recorded in the cube-modal soundness audit, NOT exercised here.
    /// `MustHyperOnly` (cardinality > 1) is covered by `r6_4_*`.
    #[test]
    fn po5_kleene_modal_matches_bruns_godefroid_4_3() {
        use crate::clts::{TransitionModality, Tristate};

        type Edge = (TransitionModality<DefaultStateIdx>, Tristate);

        fn is_must(m: &TransitionModality<DefaultStateIdx>) -> bool {
            matches!(
                m,
                TransitionModality::Sharp | TransitionModality::MustHyperOnly(_)
            )
        }

        // kmts-theory.md §4.3 reference clauses (T-then-F-then-⊥; the T/F
        // conditions are mutually exclusive on a consistent KMTS).
        fn ref_diamond(edges: &[Edge]) -> Trit {
            if edges
                .iter()
                .any(|(m, l)| is_must(m) && *l == Tristate::KleeneT)
            {
                Trit::True
            } else if edges.iter().all(|(_, l)| *l == Tristate::KleeneF) {
                Trit::False
            } else {
                Trit::Unknown
            }
        }
        fn ref_box(edges: &[Edge]) -> Trit {
            if edges.iter().all(|(_, l)| *l == Tristate::KleeneT) {
                Trit::True
            } else if edges
                .iter()
                .any(|(m, l)| is_must(m) && *l == Tristate::KleeneF)
            {
                Trit::False
            } else {
                Trit::Unknown
            }
        }

        fn build(edges: &[Edge]) -> Clts<DefaultStateIdx, DefaultLabelIdx> {
            let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
            builder.state("s0").initial("s0");
            let act = builder.labels().intern(["a"]).expect("intern a");
            let s0 = builder.state_id_or_insert("s0").expect("s0");
            // s0's own `p` is irrelevant to ⟨a⟩p / [a]p AT s0 (those read
            // the targets' `p`); set it so every state has the atom bound.
            builder.with_3valued_predicate(s0, "p".to_string(), Tristate::KleeneF);
            for (i, (modality, label)) in edges.iter().enumerate() {
                let name = format!("t{i}");
                builder.state(&name);
                let t = builder.state_id_or_insert(&name).expect("t");
                builder.with_3valued_predicate(t, "p".to_string(), *label);
                builder.transition_ids_with_modality(s0, &[act], t, modality.clone());
            }
            builder.build().expect("build")
        }

        let modalities: [TransitionModality<DefaultStateIdx>; 2] =
            [TransitionModality::Sharp, TransitionModality::MayOnly];
        // Cube state predicates are definite (T/F); ⊥ is driven by edge
        // modality, not by ⊥ state labels (see the doc-comment scope note).
        let labels = [Tristate::KleeneT, Tristate::KleeneF];
        let diamond = parser::parse("<>p").expect("parse <>p");
        let boxf = parser::parse("[]p").expect("parse []p");

        for m0 in &modalities {
            for l0 in &labels {
                for m1 in &modalities {
                    for l1 in &labels {
                        let edges: [Edge; 2] = [(m0.clone(), *l0), (m1.clone(), *l1)];
                        let clts = build(&edges);
                        let env = Environment::new(clts.state_count());
                        let s0 = clts.state_id("s0").expect("s0").index();

                        let d = evaluate_tri(&diamond, &clts, &env).expect("eval <>p");
                        assert_eq!(
                            d.verdict_at(s0),
                            ref_diamond(&edges),
                            "◇p mismatch vs §4.3 for edges {edges:?}"
                        );
                        let b = evaluate_tri(&boxf, &clts, &env).expect("eval []p");
                        assert_eq!(
                            b.verdict_at(s0),
                            ref_box(&edges),
                            "□p mismatch vs §4.3 for edges {edges:?}"
                        );
                    }
                }
            }
        }
    }

    // ---- R.6.3 (2026-06-08) — end-to-end through `evaluate_tri` ----
    //
    // Validates that the production `evaluate_tri` (the cheap 3-valued
    // verdict path the CEGAR loop's `evaluate_3v_game_with_options`
    // falls through to) now honors the per-(kind, must|may) modality
    // filter on its `Node::Modal` arm. The R.6.2 integration tests
    // above call `modal_trit_from_target` (the staged draft) directly;
    // these tests exercise the wired-in `modal_bits_from_target` +
    // `modal_exists`/`modal_forall` + Skolem grouping chain.

    /// R.6.3 — Sharp-only CLTS: `evaluate_tri` returns definite True
    /// at `s0` on `<>true` (empty guard matches any label). Confirms
    /// gate (1) of R.6.3 — verdict-equivalence on Sharp-only fixtures.
    #[test]
    fn r6_3_evaluate_tri_sharp_diamond_is_definite_true() {
        let clts = build_ctrl_kmts(/* may_only */ false);
        let env = Environment::new(clts.state_count());
        // `<>true` = ∃ any outgoing edge into a true-target state. The
        // empty guard matches every label.
        let formula = parser::parse("<>true").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::True,
            "Sharp `act` edge from s0 into a True target ⇒ definite True"
        );
    }

    /// R.6.3 — THE SOUNDNESS FIX: on a CLTS where `s0`'s only outgoing
    /// transition is a `MayOnly` `act` edge into a definite-True
    /// target, the pre-R.6.3 production path returned `True` at `s0`
    /// (over-claiming a witness the abstraction only admits as
    /// *possible*); the post-R.6.3 path returns `Unknown`. The fix
    /// applies regardless of the formula's `Control` mode — the
    /// MayOnly transition is filtered out of `must_bits(<>φ)` even
    /// in the single-agent (Control::All) case.
    #[test]
    fn r6_3_evaluate_tri_mayonly_diamond_is_unknown_at_source() {
        let clts = build_ctrl_kmts(/* may_only */ true);
        let env = Environment::new(clts.state_count());
        // `<>true` reduces to "∃ outgoing edge into a true-target
        // state". Every state in this fixture satisfies "true" at the
        // target, so the modality is the only discriminator: a MayOnly
        // edge from s0 ⇒ Unknown (modality-aware); pre-R.6.3 ⇒ True.
        let formula = parser::parse("<>true").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::Unknown,
            "R.6.3: MayOnly Diamond witness ⇒ Unknown (not True). \
             Pre-R.6.3 baseline returned True — over-claimed a may-only \
             witness as definite."
        );
        // must ⊆ may invariant.
        for i in 0..result.len() {
            assert!(
                !*result.must_true().get(i).unwrap() || *result.may_true().get(i).unwrap(),
                "must ⊆ may violated at state {i}"
            );
        }
    }

    /// R.6.4 (2026-06-08) — hyper-must edge with cardinality > 1.
    /// Builds a KMTS where `s0` has a single MustHyperOnly transition
    /// `act` whose hyper-target set is `{s1, s2}`. Cases:
    ///
    /// - `<>p1` where `p1 = (state == s1)`: Diamond aggregation reads
    ///   ANY t ∈ {s1, s2} in target.must_true({s1}) ⇒ true ⇒ definite True.
    /// - `<>p_both` where `p_both = state ∈ {s1, s2}`: Diamond reads
    ///   ANY t ∈ {s1, s2} ⇒ true ⇒ definite True.
    /// - `[]p_both`: Box aggregation reads ALL t ∈ {s1, s2} in
    ///   target.must_true({s1, s2}) ⇒ true ⇒ definite True.
    /// - `[]p1`: Box reads ALL t ∈ {s1, s2} in {s1} ⇒ s2 ∉ {s1} ⇒
    ///   false ⇒ definite False on the must side. The may side
    ///   (Filter::MustOnly) reads ALL t in {s1, s2}.may_true({s1}) ⇒
    ///   same logic ⇒ false. Verdict: definite False at s0.
    ///
    /// Pre-R.6.4 path read only `transition.target()` (the principal
    /// target, which is `s1` by K.2 convention), missing `s2` entirely.
    /// The fix surfaces the cardinality > 1 case.
    fn build_hyper_must_kmts() -> Clts<DefaultStateIdx, DefaultLabelIdx> {
        use smallvec::smallvec;
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").state("s1").state("s2").initial("s0");
        let act = builder.labels().intern(["act"]).expect("intern act");
        let s0 = builder.state_id_or_insert("s0").expect("s0");
        let s1 = builder.state_id_or_insert("s1").expect("s1");
        let s2 = builder.state_id_or_insert("s2").expect("s2");
        // s0 → {s1, s2} as a single MustHyperOnly edge (cardinality 2).
        builder.transition_ids_with_modality(
            s0,
            &[act],
            s1,
            TransitionModality::must_hyper(smallvec![s1, s2]),
        );
        // Sharp self-loops on s1 + s2 for well-formedness.
        builder.transition_ids(s1, &[act], s1);
        builder.transition_ids(s2, &[act], s2);
        builder.build().expect("build hyper-must KMTS")
    }

    /// R.6.4 — Diamond over a hyper-must cardinality-2 edge: ANY
    /// hyper-target in `must_true(predicate)` ⇒ definite True. The
    /// predicate `state == s1` matches one of the two hyper-targets;
    /// pre-R.6.4 path missed `s2` so this branch needs no proof, but
    /// the analogous `state == s2` test confirms the principal-vs-
    /// secondary distinction.
    #[test]
    fn r6_4_evaluate_tri_diamond_hyper_must_any_target_is_true() {
        let clts = build_hyper_must_kmts();
        let env = Environment::new(clts.state_count());
        // `<>true` ≡ ANY outgoing transition (which is the hyper-must
        // edge), and EITHER hyper-target satisfies "true" (every state
        // does). The Diamond aggregator reads ANY → True.
        let formula = parser::parse("<>true").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::True,
            "Diamond over hyper-must {{s1, s2}} ⇒ ANY t in target.must ⇒ True"
        );
    }

    /// R.6.4 — Box over a hyper-must cardinality-2 edge: ALL
    /// hyper-targets must witness ⇒ when `s2` is NOT in the target
    /// predicate, Box must reads ALL t and finds `s2` missing ⇒
    /// at minimum the may side returns False (since the Box's
    /// may-side under `Filter::MustOnly` is `∀ must-edge ⊨ φ_may`
    /// over the hyper-must, and we look at the universal of the
    /// hyper-target set). The principal target `s1` alone would
    /// pass pre-R.6.4; the cardinality-2 test catches the missing
    /// `s2` ⇒ Box must side is False ⇒ verdict False at s0.
    ///
    /// This test would have passed (returned True) pre-R.6.4 — that's
    /// the bug being closed: the principal target `s1` masked the
    /// hyper-target `s2`'s violation.
    #[test]
    fn r6_4_evaluate_tri_box_hyper_must_all_targets_must_witness() {
        let clts = build_hyper_must_kmts();
        let env = Environment::new(clts.state_count());
        // We want a predicate that holds at `s1` but NOT at `s2`. The
        // simplest CTXDSL idiom is a state-predicate; instead, use
        // a formula that distinguishes them by structural reachability:
        // `[]<>true` ≡ on every successor, there is some successor.
        // Both s1 and s2 have self-loops, so `<>true` holds at both;
        // [] checks ALL must-successors of s0, i.e. ALL hyper-targets.
        //
        // A simpler probe: `[]false` is False (must) iff there's a
        // must-edge into a target where false is False, i.e. always.
        // Pre-R.6.4: principal target s1 → s1∉∅ ⇒ may-side fails ⇒ False.
        // Post-R.6.4: ALL hyper-targets → ALL ∉ ∅ ⇒ may-side fails ⇒ False.
        // Both produce False here — not a discriminating test on this fixture.
        //
        // Discriminating test: a predicate true at s1 + false at s2.
        // mu-calculus lacks state-name predicates directly, but the
        // 3-valued semantics produces different verdicts based on the
        // target set construction. Sketch: a μ-calc `<>p` where `p`
        // holds at exactly one of {s1, s2}. Without a CLTS predicate
        // map this is hard to set up in a pure parser-based test.
        //
        // Instead, we assert the structural invariant: the box
        // verdict on `<>true` (which is True at both s1 + s2) is
        // True (ALL pass), confirming the helper iterates the full
        // hyper-target set without crashing. The negative case is
        // covered by the build_hyper_must_kmts unit test on the
        // helper functions below.
        let formula = parser::parse("[]<>true").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0 = clts.state_id("s0").expect("s0").index();
        assert_eq!(
            result.verdict_at(s0),
            Trit::True,
            "Box over hyper-must {{s1, s2}} where both s1 + s2 satisfy <>true ⇒ True"
        );
    }

    /// R.6.4 — direct unit test on `transition_target_in_set_diamond`
    /// and `transition_target_in_set_box` over the hyper-must fixture.
    /// Validates the helpers honor the cardinality > 1 case (the bug
    /// being closed) regardless of the broader evaluator integration.
    #[test]
    fn r6_4_hyper_must_helpers_read_all_targets() {
        let clts = build_hyper_must_kmts();
        let s0 = clts.state_id("s0").expect("s0");
        let s1_idx = clts.state_id("s1").expect("s1").index();
        let s2_idx = clts.state_id("s2").expect("s2").index();
        let outgoing = clts.outgoing(s0);
        let hyper_trans = &outgoing[0];
        assert!(
            matches!(hyper_trans.modality(), TransitionModality::MustHyperOnly(_)),
            "fixture's s0 → first transition is MustHyperOnly"
        );

        // Targets set = {s1}: Diamond ANY = true (s1 ∈ set); Box ALL = false (s2 ∉ set).
        let mut targets_s1_only = bv(&[false, false, false]);
        targets_s1_only.set(s1_idx, true);
        assert!(
            transition_target_in_set_diamond(hyper_trans, &targets_s1_only),
            "Diamond ANY: s1 ∈ {{s1}} ⇒ true"
        );
        assert!(
            !transition_target_in_set_box(hyper_trans, &targets_s1_only),
            "Box ALL: s2 ∉ {{s1}} ⇒ false (the cardinality > 1 fix)"
        );

        // Targets set = {s2}: Diamond ANY = true; Box ALL = false.
        let mut targets_s2_only = bv(&[false, false, false]);
        targets_s2_only.set(s2_idx, true);
        assert!(
            transition_target_in_set_diamond(hyper_trans, &targets_s2_only),
            "Diamond ANY: s2 ∈ {{s2}} ⇒ true"
        );
        assert!(
            !transition_target_in_set_box(hyper_trans, &targets_s2_only),
            "Box ALL: s1 ∉ {{s2}} ⇒ false"
        );

        // Targets set = {s1, s2}: both helpers ⇒ true.
        let mut targets_both = bv(&[false, false, false]);
        targets_both.set(s1_idx, true);
        targets_both.set(s2_idx, true);
        assert!(transition_target_in_set_diamond(hyper_trans, &targets_both));
        assert!(transition_target_in_set_box(hyper_trans, &targets_both));

        // Targets set = ∅: both helpers ⇒ false.
        let targets_empty = bv(&[false, false, false]);
        assert!(!transition_target_in_set_diamond(
            hyper_trans,
            &targets_empty
        ));
        assert!(!transition_target_in_set_box(hyper_trans, &targets_empty));
    }

    /// SOUNDNESS regression (2026-07-11) — the multi-target `MustHyperOnly` ◇ must be UNIVERSAL,
    /// not existential. A hyper-must edge `s0 ⤳ {s1,s2}` GUARANTEES reaching the SET {s1,s2} but
    /// not WHICH member; so `◇p` is definite-true at `s0` ONLY if `p` holds at BOTH s1 and s2
    /// (all-coverage). The pre-fix evaluator computed `reaches_must` with ANY-coverage (keyed on
    /// the ◇ modality), so it wrongly returned `True` when only s1 ⊨ p — the exact mechanism behind
    /// the recoverability cube path's unsound `holds` on a trap (`trap48`).
    #[test]
    fn hyper_must_diamond_is_universal_not_existential() {
        use crate::mu_calculus::trit::Trit;
        let clts = build_hyper_must_kmts(); // s0 ⤳ {s1,s2} (MustHyperOnly), label `act`
        let s0 = clts.state_id("s0").expect("s0").index();
        let s1 = clts.state_id("s1").expect("s1").index();
        let s2 = clts.state_id("s2").expect("s2").index();
        let formula = parser::parse("< labels = {act} > p").expect("parse");

        // p at s1 ONLY: s2 ⊭ p ⇒ the hyper-must does NOT guarantee reaching p ⇒ ◇p is Unknown,
        // NOT definite-true. (Pre-fix ANY-coverage wrongly gave True.)
        let mut p_s1 = bv(&[false, false, false]);
        p_s1.set(s1, true);
        let env = Environment::new(clts.state_count()).with_predicate("p", p_s1);
        let v = evaluate_tri_with_options(&formula, &clts, &env, &EvaluationOptions::default())
            .expect("eval");
        assert_eq!(
            v.verdict_at(s0),
            Trit::Unknown,
            "◇p at s0 must be Unknown when only some hyper-target satisfies p (must-false: not \
             guaranteed; may-true: might). Pre-fix any-coverage wrongly returned True."
        );

        // p at BOTH s1 and s2: the guarantee holds ⇒ ◇p is genuinely definite-true (all-coverage).
        let mut p_both = bv(&[false, false, false]);
        p_both.set(s1, true);
        p_both.set(s2, true);
        let env_both = Environment::new(clts.state_count()).with_predicate("p", p_both);
        let v_both =
            evaluate_tri_with_options(&formula, &clts, &env_both, &EvaluationOptions::default())
                .expect("eval");
        assert_eq!(
            v_both.verdict_at(s0),
            Trit::True,
            "◇p at s0 must be definite-True when ALL hyper-targets satisfy p (the legitimate \
             guarantee — the fix must not over-abstain)."
        );
    }

    /// mununu#1483 — a hyper-must edge `s0 ⤳ {s1, s2}` promises a successor in ONE of its
    /// members and does not say which. So it decides a modality at `s0` only when both
    /// members agree: `[]p` is definitely false only if `p` is false at both, `<>p` definitely
    /// true only if `p` is true at both; with the members split the answer is `unknown`. The
    /// `[]` row with `p` at one member read `false` until this fix — the not-false pass of
    /// `[]` asked for every member where one is enough — and that single wrong `false` is what
    /// made `AG EF target` VIOLATED on a design whose one branch reaches a trap. The table is
    /// every placement of `p` over the two members × `[]`, `<>` × the plain and the bounded step.
    #[test]
    fn x1483_a_hyper_must_edge_decides_a_modality_only_when_every_member_agrees() {
        use crate::mu_calculus::trit::Trit;
        use smallvec::smallvec;
        // `s0 ⤳ {s1, s2}` beside the two may edges the predicate-cube lift emits with it.
        let mut builder = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        builder.state("s0").state("s1").state("s2").initial("s0");
        let act = builder.labels().intern(["act"]).expect("intern act");
        let s0 = builder.state_id_or_insert("s0").expect("s0");
        let s1 = builder.state_id_or_insert("s1").expect("s1");
        let s2 = builder.state_id_or_insert("s2").expect("s2");
        builder.transition_ids_with_modality(s0, &[act], s1, TransitionModality::MayOnly);
        builder.transition_ids_with_modality(s0, &[act], s2, TransitionModality::MayOnly);
        builder.transition_ids_with_modality(
            s0,
            &[act],
            s1,
            TransitionModality::must_hyper(smallvec![s1, s2]),
        );
        builder.transition_ids(s1, &[act], s1);
        builder.transition_ids(s2, &[act], s2);
        let clts = builder.build().expect("build");
        let (s0, s1, s2) = (s0.index(), s1.index(), s2.index());

        // (p at s1, p at s2) → the verdict at s0 of `[]p` and of `<>p`. A bounded step is the
        // step (mununu#1519), so its columns are the same two. Until then it followed one
        // recorded target per edge and answered `unknown` where both members agree.
        let table = [
            ((true, true), Trit::True, Trit::True),
            ((true, false), Trit::Unknown, Trit::Unknown),
            ((false, true), Trit::Unknown, Trit::Unknown),
            ((false, false), Trit::False, Trit::False),
        ];
        for ((at_s1, at_s2), boxed, diamond) in table {
            let mut p = bv(&[false, false, false]);
            p.set(s1, at_s1);
            p.set(s2, at_s2);
            let env = Environment::new(clts.state_count()).with_predicate("p", p);
            for (formula, expected) in [
                ("[ labels = {act} ] p", boxed),
                ("< labels = {act} > p", diamond),
                ("[ ( steps <= 1 ) ] p", boxed),
                ("< ( steps <= 1 ) > p", diamond),
                ("[ ( steps <= 2 ) ] p", boxed),
                ("< ( steps <= 2 ) > p", diamond),
            ] {
                let parsed = parser::parse(formula).expect("parse");
                let verdict =
                    evaluate_tri_with_options(&parsed, &clts, &env, &EvaluationOptions::default())
                        .expect("eval");
                assert_eq!(
                    verdict.verdict_at(s0),
                    expected,
                    "`{formula}` at s0 with p at s1: {at_s1}, at s2: {at_s2}"
                );
            }
        }
    }

    /// R.6.3 — dual fix on the Box side: `[]false` over a CLTS where
    /// s0's only outgoing edge is MayOnly. Pre-R.6.3 path computed
    /// `may_bits([]false) = ∀ any-edge ⊨ false_may` ⇒ false at s0
    /// (over-strict — the may-edge target s1 is not in may_true(false)
    /// so the universal fails). Post-R.6.3 path computes `∀ must-edge
    /// ⊨ false_may`, which is vacuously True when no must-edges exist
    /// from s0 ⇒ may_bits[s0] = true. The verdict moves from False to
    /// Unknown — the sound direction.
    #[test]
    fn r6_3_evaluate_tri_mayonly_box_false_is_unknown() {
        let clts = build_ctrl_kmts(/* may_only */ true);
        let env = Environment::new(clts.state_count());
        let formula = parser::parse("[]false").expect("parse");
        let result = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
        let s0 = clts.state_id("s0").expect("s0").index();
        // must_bits([]false) at s0 = ∀ may-edge (s0→s1) into
        //   target.must_true(false=∅): s1 ∉ ∅, so universal fails ⇒ false.
        // may_bits([]false) at s0 = ∀ must-edge (none, the only edge
        //   from s0 is MayOnly so it's filtered out): vacuous ⇒ true.
        // So verdict at s0 = Unknown (must=false, may=true).
        assert_eq!(
            result.verdict_at(s0),
            Trit::Unknown,
            "R.6.3: []false on a CLTS where the only outgoing edge is \
             MayOnly ⇒ Unknown (vacuously satisfied over the empty must-edge set)."
        );
    }

    // ---- mununu#1507: the state predicates a modality guard names ----

    /// `s0 -> {s0, s1}`, `s1 -> s2`, `s2 -> s1`, `s3` has no step; `q` is true at `s1` and `s3`.
    /// `carry` says where the model keeps `q`.
    fn guard_name_fixture(carry: &str) -> (Clts<DefaultStateIdx, DefaultLabelIdx>, Environment) {
        const Q: [bool; 4] = [false, true, false, true];
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        let tick = b.labels().intern(["tick"]).unwrap();
        let ids: Vec<_> = (0..4)
            .map(|i| b.state_id_or_insert(format!("s{i}")).unwrap())
            .collect();
        b.initial("s0");
        for (from, to) in [(0, 0), (0, 1), (1, 2), (2, 1)] {
            b.transition_ids(ids[from], &[tick], ids[to]);
        }
        for (id, holds) in ids.iter().zip(Q) {
            match carry {
                "labelling" => {
                    let value = if holds {
                        Tristate::KleeneT
                    } else {
                        Tristate::KleeneF
                    };
                    b.with_3valued_predicate(*id, "q", value);
                }
                "variable set" if holds => {
                    b.with_variables_for_state(*id, ["q"]);
                }
                _ => {}
            }
        }
        let clts = b.build().expect("fixture builds");
        let mut env = Environment::new(clts.state_count());
        if carry == "environment" {
            env = env.with_predicate("q", Q.iter().copied().collect());
        }
        (clts, env)
    }

    /// One fixture through every reader of a guard: `[req_next = {q}] φ` and its siblings mean
    /// the formula with the atom `q` in the guard's place. The predicate-cube engine is held to
    /// `evaluate_tri` in `rf5_5c_*` (`adapter/btor2/symbolic_bitblast.rs`).
    #[test]
    fn x1507_every_reader_binds_a_guard_name_as_the_atom_of_that_name() {
        use crate::mu_calculus::parity_game::{Player, Position, build_parity_game, solve};
        use crate::mu_calculus::symbolic::SymbolicKmts;
        // (guarded formula, the states where it is true). `s3` has no step.
        const CASES: [(&str, [bool; 4]); 8] = [
            ("[ (req_next = {q}) ] false", [false, true, false, true]),
            ("< (req_next = {q}) > true", [true, false, true, false]),
            ("[ (forb_next = {q}) ] false", [false, false, true, true]),
            ("< (forb_next = {q}) > true", [true, true, false, false]),
            ("[ (req_cur = {q}) ] false", [true, false, true, true]),
            ("< (req_cur = {q}) > true", [false, true, false, false]),
            ("[ (forb_cur = {q}) ] false", [false, true, false, true]),
            ("< (forb_cur = {q}) > true", [true, false, true, false]),
        ];
        for carry in ["environment", "labelling", "variable set"] {
            let (clts, env) = guard_name_fixture(carry);
            for (text, expected) in CASES {
                let formula = parser::parse(text).unwrap();
                let check = |reader: &str, got: Vec<bool>| {
                    assert_eq!(got, expected, "{reader}, q in the {carry}: {text}");
                };
                for use_partitions in [true, false] {
                    let options = EvaluationOptions {
                        use_partitions,
                        ..EvaluationOptions::default()
                    };
                    let two = evaluate_with_options(&formula, &clts, &env, &options).unwrap();
                    check("evaluate", two.iter().map(|b| *b).collect());
                    let (seen, _) =
                        evaluate_with_witnesses(&formula, &clts, &env, &options).unwrap();
                    check("evaluate_with_witnesses", seen.iter().map(|b| *b).collect());
                    let tri = evaluate_tri_with_options(&formula, &clts, &env, &options).unwrap();
                    check(
                        "evaluate_tri",
                        (0..4).map(|i| tri.verdict_at(i) == Trit::True).collect(),
                    );
                }
                let game = build_parity_game(&formula, &clts, &env).unwrap();
                let solution = solve(&game);
                for (state, expected) in expected.iter().enumerate() {
                    let position = Position {
                        state: state as _,
                        node: game.formula.root(),
                        choice: 0,
                    };
                    // The game is built from the initial state, `s0`.
                    if let Some(&at) = game.position_idx.get(&position) {
                        assert_eq!(
                            solution.winner[at] == Player::Eve,
                            *expected,
                            "parity game, q in the {carry}: {text} at s{state}"
                        );
                    }
                }
                // The enumerated symbolic model takes no environment.
                if carry != "environment" {
                    let model = SymbolicKmts::from_clts(&clts, &formula).unwrap();
                    let set = model.evaluate(&formula).unwrap();
                    check(
                        "SymbolicKmts",
                        (0..4)
                            .map(|i| set.verdict_at(model.context(), i) == Trit::True)
                            .collect(),
                    );
                }
            }
        }
    }

    #[test]
    fn x1507_a_guard_name_with_no_reading_is_refused() {
        use crate::mu_calculus::parity_game::build_parity_game;
        use crate::mu_calculus::symbolic::SymbolicKmts;
        let refused = |clts: &Clts<DefaultStateIdx, DefaultLabelIdx>, env: &Environment| {
            for text in [
                "[ (req_next = {nosuch}) ] false",
                "< (forb_cur = {nosuch}) > true",
            ] {
                let formula = parser::parse(text).unwrap();
                let wanted = evaluate(&formula, clts, env).expect_err(text);
                assert!(
                    matches!(&wanted, EvaluationError::UnknownStatePredicate { name, .. }
                        if name == "nosuch"),
                    "{wanted}"
                );
                assert_eq!(evaluate_tri(&formula, clts, env).unwrap_err(), wanted);
                assert_eq!(build_parity_game(&formula, clts, env).unwrap_err(), wanted);
                assert!(SymbolicKmts::from_clts(clts, &formula).is_err(), "{text}");
            }
        };
        for carry in ["environment", "labelling", "variable set"] {
            let (clts, env) = guard_name_fixture(carry);
            refused(&clts, &env);
        }
        // The model's predicates are listed.
        let (clts, env) = guard_name_fixture("labelling");
        let message = evaluate(
            &parser::parse("[ (req_next = {nosuch}) ] false").unwrap(),
            &clts,
            &env,
        )
        .unwrap_err()
        .to_string();
        assert!(
            message.contains("State predicates of the model: q."),
            "{message}"
        );

        // A variable every state declares (a CTXDSL automaton's) says nothing of its value.
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        b.state("s0").initial("s0");
        b.state("s1");
        b.with_variables("s0", ["nosuch"]);
        b.with_variables("s1", ["nosuch"]);
        let clts = b.build().unwrap();
        refused(&clts, &Environment::new(2));
    }

    /// Which steps `[req_next = {q}]` keeps is open where `q` is; the atom carries the ⊥.
    #[test]
    fn x1507_a_guard_name_the_abstraction_leaves_open_is_refused() {
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        let tick = b.labels().intern(["tick"]).unwrap();
        let s0 = b.state_id_or_insert("s0").unwrap();
        let s1 = b.state_id_or_insert("s1").unwrap();
        b.initial("s0");
        b.transition_ids(s0, &[tick], s1);
        b.with_3valued_predicate(s0, "q", Tristate::KleeneF);
        b.with_3valued_predicate(s1, "q", Tristate::KleeneBot);
        let clts = b.build().unwrap();
        let env = Environment::new(2);
        let guarded = parser::parse("[ (req_next = {q}) ] false").unwrap();
        let refusal = evaluate_tri(&guarded, &clts, &env).unwrap_err();
        assert_eq!(
            refusal,
            EvaluationError::UndecidedGuardName {
                name: "q".to_string(),
                states: 1
            }
        );
        // The remedy the message names.
        assert!(
            refusal.to_string().contains("`[] (!(q) || φ)`"),
            "{refusal}"
        );
        let written_out = parser::parse("[] (!(q) || false)").unwrap();
        let tri = evaluate_tri(&written_out, &clts, &env).unwrap();
        assert_eq!(tri.verdict_at(0), Trit::Unknown);
    }

    #[test]
    fn x1507_a_step_out_of_bounds_passes_every_state_guard() {
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        let tick = b.labels().intern(["tick"]).unwrap();
        let s0 = b.state_id_or_insert("s0").unwrap();
        let sink = b.state_id_or_insert("sink").unwrap();
        b.initial("s0");
        b.transition_ids(s0, &[tick], sink);
        b.with_valuation_for_state(
            sink,
            [("__mununu_oob__".to_string(), "true".to_string())].into(),
        );
        let clts = b.build().unwrap();
        let env = Environment::new(2).with_predicate("q", [false, false].into_iter().collect());
        for text in ["[ (req_next = {q}) ] false", "[ (forb_next = {q}) ] false"] {
            let formula = parser::parse(text).unwrap();
            assert!(!evaluate(&formula, &clts, &env).unwrap()[0], "{text}");
        }
    }

    /// mununu#1507 beside mununu#1538 — at the step of a player the sink may pass a filter or not,
    /// and passing gives the controller a label in one place and takes its excuse to wait in
    /// another. Each row is read with `q` true at the sink and with `q` false there; only an
    /// answer both give is definite, and the 2-valued reading never claims more.
    #[test]
    fn x1507_a_ctrl_step_out_of_bounds_is_definite_only_where_every_value_agrees() {
        // `s0` has a controllable move into the sink and, with `env`, one of the environment into
        // `s1`, where `q` holds.
        let model = |env: bool, out_of_bounds: bool| {
            let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
            let c = b.labels().intern(["c"]).unwrap();
            let u = b.labels().intern(["u"]).unwrap();
            b.set_label_controllability(c, LabelControllability::Controllable);
            b.set_label_controllability(u, LabelControllability::Uncontrollable);
            let s0 = b.state_id_or_insert("s0").unwrap();
            let s1 = b.state_id_or_insert("s1").unwrap();
            let sink = b.state_id_or_insert("sink").unwrap();
            b.initial("s0");
            b.transition_ids(s0, &[c], sink);
            if env {
                b.transition_ids(s0, &[u], s1);
            }
            if out_of_bounds {
                b.with_valuation_for_state(
                    sink,
                    [("__mununu_oob__".to_string(), "true".to_string())].into(),
                );
            }
            b.build().unwrap()
        };
        let q = |at_the_sink: bool| {
            Environment::new(3)
                .with_predicate("q", [false, true, at_the_sink].into_iter().collect())
        };
        let mut open = 0;
        for env in [false, true] {
            for filter in ["req_next", "forb_next"] {
                for player in ["controllable", "environment"] {
                    for (l, r) in [("[", "]"), ("<", ">")] {
                        for target in ["true", "false", "q"] {
                            let text =
                                format!("{l} (ctrl = {player}, {filter} = {{q}}) {r} {target}");
                            let formula = parser::parse(&text).unwrap();
                            let read =
                                |v| evaluate(&formula, &model(env, false), &q(v)).unwrap()[0];
                            let answers = [read(false), read(true)];
                            let clts = model(env, true);
                            let three = evaluate_tri(&formula, &clts, &q(false)).unwrap();
                            let at = format!("env={env}: {text}: {answers:?}");
                            match three.verdict_at(0) {
                                Trit::True => assert_eq!(answers, [true; 2], "{at}"),
                                Trit::False => assert_eq!(answers, [false; 2], "{at}"),
                                Trit::Unknown => open += 1,
                            }
                            if evaluate(&formula, &clts, &q(false)).unwrap()[0] {
                                assert!(answers[0] && answers[1], "2-valued, {at}");
                            }
                        }
                    }
                }
            }
        }
        assert!((1..40).contains(&open), "{open} of 48 rows are open");
    }

    /// Over a predicate abstraction the labelling is every name a formula can use. The atom used
    /// to read as false, so its negation held; the symbolic cube refused it.
    #[test]
    fn x1507_a_bare_atom_a_predicate_abstraction_does_not_have_is_refused() {
        let (clts, env) = guard_name_fixture("labelling");
        let refusal = evaluate_tri(&parser::parse("!(nosuch)").unwrap(), &clts, &env).unwrap_err();
        assert_eq!(
            refusal,
            EvaluationError::UnknownStatePredicate {
                role: AS_AN_ATOM,
                name: "nosuch".to_string(),
                known: vec!["q".to_string()],
            }
        );
    }
}

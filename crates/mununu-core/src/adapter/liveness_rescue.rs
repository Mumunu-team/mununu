//! P2 liveness-to-safety — reduce the **response** liveness property
//! `AG(a → AF b)` to a BTOR2 `bad` monitor and decide it with the reachability
//! portfolio at scale.
//!
//! # The property and why it reduces
//!
//! `AG(a → AF b)` — "whenever `a` holds, `b` is eventually reached on *every*
//! path" — is the canonical request/response (request/grant) liveness property.
//! In the modal-μ calculus it is
//!
//! ```text
//!   ν Z. ((¬a ∨ μ Y. (b ∨ [] Y)) ∧ [] Z)
//! ```
//!
//! a νμ alternation (`PropertyClass::Liveness`). The **exact** 3-valued KMTS engine
//! decides it directly but only within its enumeration cap; this module reduces it
//! to a single `bad`-reachability query the scalable portfolio (native ⊕ interpolation ⊕
//! btormc ⊕ Pono ⊕ rIC3) decides symbolically on wide designs, and the exact engine
//! cross-checks the small cases.
//!
//! # Liveness-to-safety (Biere–Artho–Schuppan)
//!
//! `AG(a → AF b)` **fails** iff the design has a *reachable* infinite path on which
//! some `a` is never followed by `b` — equivalently, a **reachable lasso** (a
//! reachable cycle) that contains a state where `a` holds and contains **no** state
//! where `b` holds (on the cycle the outstanding request is never granted). The l2s
//! construction ([`crate::adapter::btor2::l2s_monitor::emit_response_l2s_monitor`])
//! makes "a reachable `b`-free cycle containing an `a`" a `bad` state via a
//! nondeterministically-snapshotted shadow copy of the state, so:
//!
//! - `bad` **reachable** ⇒ such a lasso exists ⇒ `AG(a → AF b)` **VIOLATED**;
//! - `bad` **unreachable** (a portfolio safety proof) ⇒ no such lasso ⇒ **HOLDS**.
//!
//! # A note on `F` in mununu's LTL front-end
//!
//! mununu's LTL translator lowers `G(a → F b)` with the **diamond** reading of `F`
//! (`μ Y. (b ∨ <> Y)` = `EF`), giving `AG(a → EF b)` — the weaker *recoverability*
//! response ("`b` is reachable"), a νμ property that does **not** collapse to a
//! single safety query. This module targets the **box** reading `AF b`
//! (`μ Y. (b ∨ [] Y)` — "`b` on every path"), the true "always eventually granted"
//! liveness that l2s reduces. Author the property as the μ-calculus formula above
//! (box recursion in the inner `μ`), not via the LTL `F`.
//!
//! # Conservative by construction (soundness-critical)
//!
//! [`reduce_response_af`] returns `Some` ONLY for the exact single-atom shape above
//! with **unconstrained** boxes and both `a`, `b` single register-comparison atoms.
//! Every other shape returns `None` — a sound abstention (the caller leaves the
//! property to the exact engine), never a mis-reduction.
//!
//! # Status — validated + user-surfaced (2026-07-08)
//!
//! [`response_liveness_rescue`] is proven correct end-to-end by the differential
//! tests below: on both a responder (HOLDS) and a staller (VIOLATED) the
//! l2s → portfolio verdict **matches** the exact 3-valued engine
//! ([`crate::adapter::btor2::symbolic_bitblast::exact_symbolic_verdict`]) — the
//! roadmap's "every reduced verdict is cross-checked by the exact engine".
//!
//! The reduction is user-invocable via [`response_liveness_rescue_atoms`] +
//! [`parse_response_atom`] across all three surfaces: CLI `mununu btor2
//! verify-liveness --request … --grant …`, API `POST /api/v1/btor2/verify-liveness`,
//! and the UI `runBtor2VerifyLiveness` client. Auto-routing `verify_auto` to *try*
//! this reduction when a translated SVA liveness property escapes the exact engine's
//! cap is a further follow-up (it needs a real SVA liveness target to validate under
//! the mununu-sva toolchain, per the [`crate::adapter::reach_rescue`] no-target
//! lesson).

use crate::adapter::btor2::kliveness_monitor::{KlivenessLadder, emit_response_kliveness_monitor};
use crate::adapter::btor2::l2s_monitor::{
    emit_l2s_monitor_from_formula, emit_response_l2s_monitor,
    emit_response_l2s_monitor_under_fairness,
};
use crate::adapter::btor2::parser;
use crate::adapter::btor2::predicate_expr::{
    CmpOp, PredicateExpr, parse_predicate_atom_bool, parse_predicate_expr,
};
use crate::adapter::reach_portfolio::{ReachOutcome, ReachVerdict, decide_reach_portfolio};
use crate::mu_calculus::{Formula, FormulaVarId, Guard, ModalKind, Node, NodeId};

/// A single register-comparison atom `signal ⋈ value` (the `a` / `b` of the
/// response property).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Atom {
    /// The register (or input) the atom compares.
    pub signal: String,
    /// The comparison operator.
    pub op: CmpOp,
    /// The literal right-hand side.
    pub value: u128,
}

impl Atom {
    /// The complement `signal ⋈̄ value` (`==` ↔ `!=`, `<` ↔ `>=`, `<=` ↔ `>`) — exact on a
    /// bitvector, so `¬(s ⋈ v)` and `s ⋈̄ v` hold on the same states.
    pub fn negated(&self) -> Atom {
        let op = match self.op {
            CmpOp::Eq => CmpOp::Ne,
            CmpOp::Ne => CmpOp::Eq,
            CmpOp::Lt => CmpOp::Ge,
            CmpOp::Ge => CmpOp::Lt,
            CmpOp::Le => CmpOp::Gt,
            CmpOp::Gt => CmpOp::Le,
        };
        Atom {
            signal: self.signal.clone(),
            op,
            value: self.value,
        }
    }
}

/// A reducible response-liveness property `AG(a → AF b)` over two single atoms, or the
/// antecedent-free `AG AF b` (`ante: None` — every cycle is a request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseAf {
    /// The antecedent `a` — the request. `None` for `AG AF b` (`assert property (s_eventually
    /// b)`), where the l2s monitor's request is the constant `1`.
    pub ante: Option<Atom>,
    /// The consequent `b` — the grant that must eventually follow on every path.
    pub cons: Atom,
    /// `m` in `AG(a → AXᵐ AF b)` — the boxes between the implication and the eventuality, as
    /// `a |=> s_eventually b` (m = 1) and `a |-> ##[m:$] b` translate. `0` for the plain response.
    /// The monitor reads the request through an m-cycle delay line (`a_d`), and
    /// `AG(a → AXᵐ AF b)` ≡ `AG(a_d → AF b)` on the product (see `emit_l2s_monitor`).
    pub delay: u32,
}

/// The response-liveness shape `ν Z. ((¬a ∨ []ᵐ μ Y. (b ∨ [] Y)) ∧ [] Z)` — or `AG AXᵐ AF b` with
/// no antecedent — with `a` and `b` any BOOLEAN subtrees over register comparisons (`And` / `Or` /
/// `Not` / constants), as node ids of the formula. The SVA translator's `(req && st == IDLE) |->
/// s_eventually done` lands here; the single-atom [`ResponseAf`] is the special case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseShape {
    /// The request subtree (`a`, not `¬a`); `None` for `AG AF b`.
    pub ante: Option<NodeId>,
    /// The grant subtree `b`.
    pub cons: NodeId,
    /// `m` in `AG(a → AXᵐ AF b)`.
    pub delay: u32,
}

/// Conservatively recognise [`ResponseShape`]. Returns `None` for every other shape — in
/// particular a guarded box, a diamond inner recursion (`EF`, recoverability), and a leaf the
/// boolean compiler cannot bind (relational / addend / select atoms) — so the reduction never
/// mis-reduces a property it does not fully recognise.
pub fn reduce_response_shape(formula: &Formula) -> Option<ResponseShape> {
    use crate::adapter::reach_rescue::is_compilable_boolean_body;
    // Root must be `ν Z. BODY` (the outer `AG`).
    let Node::Nu { var: z, body } = formula.node(formula.root()) else {
        return None;
    };
    // BODY = `core ∧ [] Z`.
    let Node::And(l, r) = formula.node(*body) else {
        return None;
    };
    let (core_id, _boxz_id) = split_and_box_to_var(formula, *l, *r, *z)?;
    // core = `¬a ∨ []ᵐ (μ Y. (b ∨ [] Y))`, or the antecedent-free `[]ᵐ μ Y. (b ∨ [] Y)`.
    let (ante, boxed_af_id) = match formula.node(core_id) {
        Node::Or(cl, cr) => {
            let (neg_ante_id, af_id) = classify_or_notpred_boxed_mu(formula, *cl, *cr)?;
            let Node::Not(a_id) = formula.node(neg_ante_id) else {
                return None;
            };
            if !is_compilable_boolean_body(formula, *a_id) {
                return None;
            }
            (Some(*a_id), af_id)
        }
        _ => (None, core_id),
    };
    let (delay, af_id) = strip_unconstrained_boxes(formula, boxed_af_id);
    // AF b = `μ Y. (b ∨ [] Y)`.
    let Node::Mu {
        var: y,
        body: mbody,
    } = formula.node(af_id)
    else {
        return None;
    };
    let Node::Or(ml, mr) = formula.node(*mbody) else {
        return None;
    };
    let (cons_id, _boxy_id) = split_and_box_to_var(formula, *ml, *mr, *y)?;
    if !is_compilable_boolean_body(formula, cons_id) {
        return None;
    }
    Some(ResponseShape {
        ante,
        cons: cons_id,
        delay,
    })
}

/// Conservatively classify `formula` as the response-liveness shape
/// `ν Z. ((¬a ∨ []ᵐ μ Y. (b ∨ [] Y)) ∧ [] Z)` with SINGLE-ATOM `a`, `b` (or no `a`) — the
/// [`ResponseShape`] whose request and grant are each one register comparison, as the
/// `verify-liveness` surface takes them. Returns `None` for every other shape.
pub fn reduce_response_af(formula: &Formula) -> Option<ResponseAf> {
    let shape = reduce_response_shape(formula)?;
    let ante = match shape.ante {
        Some(id) => Some(predicate_atom(formula, id)?),
        None => None,
    };
    Some(ResponseAf {
        ante,
        cons: predicate_atom(formula, shape.cons)?,
        delay: shape.delay,
    })
}

/// Decide `formula` if it is a [`ResponseShape`] — compound request / grant included — under an
/// optional conjunctive fairness assumption. The entry `verify_auto`'s ⊥ escalation uses.
pub fn response_liveness_rescue_formula(
    design_btor2: &str,
    formula: &Formula,
    fairness_atoms: &[Atom],
    reset_pinned: bool,
) -> Option<(LivenessVerdict, ReachOutcome)> {
    let shape = reduce_response_shape(formula)?;
    let fair_tuples: Vec<(&str, CmpOp, u128)> = fairness_atoms
        .iter()
        .map(|a| (a.signal.as_str(), a.op, a.value))
        .collect();
    let monitored = emit_l2s_monitor_from_formula(
        design_btor2,
        formula,
        shape.ante,
        shape.delay,
        shape.cons,
        &fair_tuples,
        reset_pinned,
    )
    .ok()?;
    let file = parser::parse(&monitored).ok()?;
    let outcome = decide_reach_portfolio(&file);
    let verdict = match outcome.verdict {
        ReachVerdict::Unreachable => LivenessVerdict::Holds,
        ReachVerdict::Reachable => LivenessVerdict::Violated,
        ReachVerdict::Unknown | ReachVerdict::Contradiction => LivenessVerdict::Inconclusive,
    };
    Some((verdict, outcome))
}

/// mununu#1391 — why the monitor [`response_liveness_rescue_formula`] needs could not be built
/// for a response-shaped `formula` (an atom that binds no signal, typically), in the emitter's
/// words. `None` when the formula is not a response shape, or when the monitor builds.
pub fn response_monitor_refusal(
    design_btor2: &str,
    formula: &Formula,
    fairness_atoms: &[Atom],
    reset_pinned: bool,
) -> Option<String> {
    let shape = reduce_response_shape(formula)?;
    let fair_tuples: Vec<(&str, CmpOp, u128)> = fairness_atoms
        .iter()
        .map(|a| (a.signal.as_str(), a.op, a.value))
        .collect();
    match emit_l2s_monitor_from_formula(
        design_btor2,
        formula,
        shape.ante,
        shape.delay,
        shape.cons,
        &fair_tuples,
        reset_pinned,
    ) {
        Err(e) => Some(e.message),
        Ok(monitored) => parser::parse(&monitored)
            .err()
            .map(|e| format!("the emitted monitor did not re-parse: {}", e.message)),
    }
}

/// Return `(other, box_to_var)` iff exactly one of `l` / `r` is an unconstrained
/// `[] var` box and the other is not — the unambiguous "`X ∧ [] var`" /
/// "`X ∨ [] var`" split. `None` if neither or both look like the box recursion.
fn split_and_box_to_var(
    formula: &Formula,
    l: NodeId,
    r: NodeId,
    var: FormulaVarId,
) -> Option<(NodeId, NodeId)> {
    match (
        is_unconstrained_box_to_var(formula, l, var),
        is_unconstrained_box_to_var(formula, r, var),
    ) {
        (true, false) => Some((r, l)),
        (false, true) => Some((l, r)),
        _ => None,
    }
}

/// Peel unconstrained `[]` modalities (`[]ᵐ φ`) and return `(m, φ)`. A guarded box is not
/// peeled: it is a stronger property than the delay line encodes.
fn strip_unconstrained_boxes(formula: &Formula, mut id: NodeId) -> (u32, NodeId) {
    let mut m = 0;
    while let Node::Modal {
        kind: ModalKind::Box,
        guard,
        target,
    } = formula.node(id)
    {
        if *guard != Guard::default() {
            break;
        }
        m += 1;
        id = *target;
    }
    (m, id)
}

/// Return `(not_pred, boxed_mu)` iff exactly one of `l` / `r` is a `Not` node and the other is a
/// `Mu` fixpoint behind zero or more unconstrained boxes — the `¬a ∨ []ᵐ AF b` split.
fn classify_or_notpred_boxed_mu(
    formula: &Formula,
    l: NodeId,
    r: NodeId,
) -> Option<(NodeId, NodeId)> {
    let is_not = |id: NodeId| matches!(formula.node(id), Node::Not(_));
    let is_mu = |id: NodeId| {
        let (_, inner) = strip_unconstrained_boxes(formula, id);
        matches!(formula.node(inner), Node::Mu { .. })
    };
    match (is_not(l) && is_mu(r), is_not(r) && is_mu(l)) {
        (true, false) => Some((l, r)),
        (false, true) => Some((r, l)),
        _ => None,
    }
}

/// A `[] var` box whose target is exactly `var` and whose guard is unconstrained
/// (a guarded box is a stronger property than the monitor checks).
fn is_unconstrained_box_to_var(formula: &Formula, id: NodeId, var: FormulaVarId) -> bool {
    matches!(
        formula.node(id),
        Node::Modal { kind: ModalKind::Box, guard, target }
            if *guard == Guard::default()
                && matches!(formula.node(*target), Node::Variable(v) if *v == var)
    )
}

/// A `<> var` diamond whose target is exactly `var` and whose guard is unconstrained —
/// the inner recursion of the `EF` in `AG EF good`, the branching content that
/// distinguishes νμ recoverability from the box-AF response.
fn is_unconstrained_diamond_to_var(formula: &Formula, id: NodeId, var: FormulaVarId) -> bool {
    matches!(
        formula.node(id),
        Node::Modal { kind: ModalKind::Diamond, guard, target }
            if *guard == Guard::default()
                && matches!(formula.node(*target), Node::Variable(v) if *v == var)
    )
}

/// Conservatively recognize the recoverability shape `AG EF good` =
/// `ν Y. ((μ X. (good ∨ <> X)) ∧ [] Y)` with a single-atom `good`, returning that atom.
/// Returns `None` for every other shape — in particular the box-AF response (whose
/// inner recursion is `[] Y`, not `<> X`) — so a caller can route a νμ recoverability ⊥
/// to the cube + `smt-hyper-must` path while leaving box-AF to l2s. The mirror of
/// [`reduce_response_af`] for the diamond (`EF`) inner fixpoint.
pub fn reduce_ag_ef_target(formula: &Formula) -> Option<Atom> {
    // ν Y. BODY
    let Node::Nu { var: y, body } = formula.node(formula.root()) else {
        return None;
    };
    // BODY = core ∧ [] Y
    let Node::And(l, r) = formula.node(*body) else {
        return None;
    };
    let (core_id, _box_y) = split_and_box_to_var(formula, *l, *r, *y)?;
    // core = μ X. (good ∨ <> X)
    let Node::Mu {
        var: x,
        body: mbody,
    } = formula.node(core_id)
    else {
        return None;
    };
    let Node::Or(ml, mr) = formula.node(*mbody) else {
        return None;
    };
    // Exactly one side is `<> X`; the other is the `good` predicate.
    let good_id = match (
        is_unconstrained_diamond_to_var(formula, *ml, *x),
        is_unconstrained_diamond_to_var(formula, *mr, *x),
    ) {
        (true, false) => *mr,
        (false, true) => *ml,
        _ => return None,
    };
    predicate_atom(formula, good_id)
}

/// Recognize the **terminal-state** idiom `AG (T → AG T)` =
/// `ν X. ((¬T ∨ ν Y. (T ∧ [] Y)) ∧ [] X)` with `T` a single `reg == value` atom, returning `T`.
///
/// A row of this shape that HOLDS says the set `T` is closed under every transition from every
/// reachable `T`-state — exactly the closure half of a trap certificate for an `AG EF p` row over
/// the same register ([`crate::adapter::trap_certificate`]). The trap search uses such rows only to
/// ORDER its candidates; it re-checks the closure itself, so a stale sibling verdict cannot become a
/// certificate. `None` for every other shape: a guarded box, two different atoms, a relational or
/// compound atom, or an operator other than `==`.
pub fn reduce_terminal_state(formula: &Formula) -> Option<Atom> {
    // ν X. (core ∧ [] X)
    let Node::Nu { var: x, body } = formula.node(formula.root()) else {
        return None;
    };
    let Node::And(l, r) = formula.node(*body) else {
        return None;
    };
    let (core_id, _box_x) = split_and_box_to_var(formula, *l, *r, *x)?;
    // core = ¬T ∨ ν Y. (T ∧ [] Y)
    let Node::Or(a, b) = formula.node(core_id) else {
        return None;
    };
    let is_not = |id: NodeId| matches!(formula.node(id), Node::Not(_));
    let is_nu = |id: NodeId| matches!(formula.node(id), Node::Nu { .. });
    let (not_id, nu_id) = match (is_not(*a) && is_nu(*b), is_not(*b) && is_nu(*a)) {
        (true, false) => (*a, *b),
        (false, true) => (*b, *a),
        _ => return None,
    };
    let Node::Not(guard_id) = formula.node(not_id) else {
        return None;
    };
    let entry = predicate_atom(formula, *guard_id)?;
    let Node::Nu {
        var: y,
        body: nbody,
    } = formula.node(nu_id)
    else {
        return None;
    };
    let Node::And(nl, nr) = formula.node(*nbody) else {
        return None;
    };
    let (stay_id, _box_y) = split_and_box_to_var(formula, *nl, *nr, *y)?;
    let stay = predicate_atom(formula, stay_id)?;
    (entry == stay && entry.op == CmpOp::Eq).then_some(entry)
}

/// Parse a `Predicate` node as a single register-comparison atom. `None` for a
/// relational (`reg ⋈ reg`), compound, or unparseable atom.
///
/// A bare identifier (`grant`) is the 1-bit atom `grant != 0` — the shape the SVA translator
/// emits for a 1-bit signal (`a |-> s_eventually b` → `(!(a) || mu Y. (b || [] Y))`). Before
/// 2026-10-15 the strict parser refused it, so the most common SVA liveness spelling never
/// reached this reduction.
fn predicate_atom(formula: &Formula, id: NodeId) -> Option<Atom> {
    let Node::Predicate(atom) = formula.node(id) else {
        return None;
    };
    match parse_predicate_atom_bool(atom) {
        Ok(PredicateExpr::Cmp {
            register,
            op,
            value,
        }) => Some(Atom {
            signal: register,
            op,
            value: value as u128,
        }),
        _ => None,
    }
}

/// The response-liveness verdict, from the reachability portfolio's verdict on the
/// l2s `bad` monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivenessVerdict {
    /// `bad` proven unreachable ⇒ no `b`-free request-pending lasso ⇒ the response
    /// property holds.
    Holds,
    /// `bad` reachable ⇒ a reachable lasso leaves a request forever ungranted.
    Violated,
    /// Undecided by every portfolio member, or a soundness contradiction alarm —
    /// never a silently-picked side.
    Inconclusive,
}

/// Reduce a response-liveness property `AG(a → AF b)` to an l2s `bad` monitor over
/// `design_btor2` and decide it with the reachability portfolio.
///
/// Returns `None` when the property is not the reducible response shape (the caller
/// leaves it to the exact engine) or the monitor cannot be built (an atom binds no
/// signal). `design_btor2` MUST be the same reset/config-pinned BTOR2 the exact
/// engine reasoned over, so the reachable-state set matches; `reset_pinned` mirrors
/// that reset-gating so the atoms resolve through the async-reset mux consistently.
///
/// On `Some`, the second component is the raw [`ReachOutcome`] (which engines decided
/// each side) for diagnostics / a witness note.
pub fn response_liveness_rescue(
    design_btor2: &str,
    formula: &Formula,
    reset_pinned: bool,
) -> Option<(LivenessVerdict, ReachOutcome)> {
    response_liveness_rescue_formula(design_btor2, formula, &[], reset_pinned)
}

/// Like [`response_liveness_rescue`] but with the request / grant atoms given
/// directly (the caller asserts the `AG(ante → AF cons)` shape) — the entry point
/// for the `verify-liveness` surface, where the user names the two atoms rather than
/// authoring the full μ-calculus formula.
///
/// Returns `None` only when the l2s monitor cannot be built (an atom binds no
/// signal). See [`response_liveness_rescue`] for the `design_btor2` / `reset_pinned`
/// contract and the returned [`ReachOutcome`].
pub fn response_liveness_rescue_atoms(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    reset_pinned: bool,
) -> Option<(LivenessVerdict, ReachOutcome)> {
    let monitored = emit_response_l2s_monitor(
        design_btor2,
        (&ante.signal, ante.op, ante.value),
        (&cons.signal, cons.op, cons.value),
        reset_pinned,
    )
    .ok()?;
    let file = parser::parse(&monitored).ok()?;
    let early = kliveness_before_l2s(design_btor2, ante, cons, &[], reset_pinned);
    if let Some(proved) = early.proved {
        return Some((LivenessVerdict::Holds, proved));
    }
    let outcome = decide_reach_portfolio(&file);
    Some(kliveness_after_l2s(
        design_btor2,
        ante,
        cons,
        &[],
        reset_pinned,
        outcome,
        &early,
    ))
}

/// The bounds the early step tries: the first three of the ladder (`k = 1, 3, 15`).
const EARLY_KLIVENESS_WIDTHS: usize = 3;

/// The early step's own limit, in milliseconds. A limit of mununu's, not a setting: with rIC3
/// the three bounds take under a second either way, and without it the step must not hold l2s
/// back for long.
const EARLY_KLIVENESS_MS: u64 = 3_000;

/// What the early step ([`kliveness_before_l2s`]) left for the rest of the row.
#[derive(Default)]
struct EarlyLadder {
    /// A proved bound: the row HOLDS, reported as the fallback reports it.
    proved: Option<ReachOutcome>,
    /// How many leading bounds were found reachable; the ladder after l2s starts past them.
    reachable: usize,
    /// Why the step proved nothing, when that is not "every bound it tried is reachable".
    note: Option<String>,
}

/// mununu#1211 — the first three bounds of the k-liveness ladder (`k = 1, 3, 15`) BEFORE l2s,
/// under [`EARLY_KLIVENESS_MS`]. A proved bound is HOLDS and l2s does not run.
///
/// Why first: where the request reads a wide datapath register, l2s runs every member to its
/// 60 s budget before the fallback proves the row in a second or two. Measured 2026-12-31 in
/// `mununu-sva` on the timed-handshake rows of `tests/wall_class_matrix.rs`
/// (`response_early_ladder_cost_1211`): the gated row answers in 1.7 s where l2s alone is
/// undecided at 60 s; the holding rows l2s decides take 0.7–1.0 s here against 0.5–1.2 s; a
/// violated row pays 0.6–0.7 s before l2s finds its lasso in 0.3 s.
///
/// engine: proof-directed reach portfolio (rIC3 in its own portfolio mode, Pono `ic3bits`,
/// native k-induction) on the commit-and-count monitor of `¬φ`, widths 1, 2 and 4 bits, under a
/// 3 s budget of its own inside the run's — role: decider on proofs, before l2s.
///
/// SOUNDNESS: as [`kliveness_after_l2s`] — HOLDS only, from an `Unreachable` on the concrete
/// design's monitor. A reachable bound is never a violation; it only tells the later ladder
/// where to start. Pinned by `x1211_a_proved_early_bound_is_holds_and_a_reachable_one_is_not_a_verdict`.
fn kliveness_before_l2s(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fair: &[(&str, CmpOp, u128)],
    reset_pinned: bool,
) -> EarlyLadder {
    use crate::adapter::btor2::kliveness_monitor::KLIVENESS_WIDTHS;
    use crate::adapter::run_budget::{self, Budget, SetBy};
    let budget = Budget::child(
        &run_budget::current(),
        Some(EARLY_KLIVENESS_MS),
        SetBy::Mununu,
    );
    let _guard = run_budget::enter(&budget);
    let ladder = response_kliveness_over(
        design_btor2,
        ante,
        cons,
        fair,
        reset_pinned,
        None,
        &KLIVENESS_WIDTHS[..EARLY_KLIVENESS_WIDTHS],
    );
    match ladder {
        KlivenessLadder::Holds { bound, members } => {
            let mut unreachable_by = vec!["kliveness", bound];
            unreachable_by.extend(members);
            EarlyLadder {
                proved: Some(ReachOutcome {
                    verdict: ReachVerdict::Unreachable,
                    unreachable_by,
                    ..ReachOutcome::default()
                }),
                ..EarlyLadder::default()
            }
        }
        KlivenessLadder::Undecided { tried, .. } => EarlyLadder {
            reachable: tried.iter().filter(|t| t.ends_with(" reachable")).count(),
            ..EarlyLadder::default()
        },
        KlivenessLadder::Failed(note) => EarlyLadder {
            note: Some(note),
            ..EarlyLadder::default()
        },
    }
}

/// Track V, V2 — the response verbs' proof fallback. When the l2s portfolio left the monitor
/// undecided (`Unknown`; a `Contradiction` is an alarm and is left as is), try the k-liveness width
/// ladder on [`emit_response_kliveness_monitor`]: a proved bound is HOLDS, reported as
/// `unreachable_by = ["kliveness", "k=<k>", <members>…]`; anything else leaves the l2s verdict
/// (Inconclusive) and records why under `abstained` as `("kliveness", <note>)`, so the reason
/// reaches the report. A decided l2s row never reaches the ladder — its time is unchanged.
///
/// engine: proof-directed reach portfolio (rIC3 in its own portfolio mode, Pono `ic3bits`, native
/// k-induction) on the commit-and-count monitor of `¬φ`, widths 1…16 bits, each member under
/// `btormc::DEFAULT_TIMEOUT` or the time left in the current run budget; the ladder stops at the
/// first width no member decides — role: decider on proofs, after l2s (the complete method).
///
/// SOUNDNESS: HOLDS only, from an `Unreachable` on the monitor, which is sound on the concrete
/// design (no abstraction): no path completes 2^w − 1 fair rounds of a never-granted committed
/// request, so no fair violating path exists. A reachable bound is a long-pending request, not a
/// violation; this function never turns it into VIOLATED.
fn kliveness_after_l2s(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fair: &[(&str, CmpOp, u128)],
    reset_pinned: bool,
    mut outcome: ReachOutcome,
    early: &EarlyLadder,
) -> (LivenessVerdict, ReachOutcome) {
    // mununu#1211 — the early step's failure (a monitor that does not build, members that
    // contradict each other on a bound) reaches the report whatever l2s then says.
    if let Some(note) = &early.note {
        outcome.abstained.push(("kliveness", note.clone()));
    }
    let verdict = match outcome.verdict {
        ReachVerdict::Unreachable => return (LivenessVerdict::Holds, outcome),
        ReachVerdict::Reachable => return (LivenessVerdict::Violated, outcome),
        ReachVerdict::Contradiction => return (LivenessVerdict::Inconclusive, outcome),
        ReachVerdict::Unknown => LivenessVerdict::Inconclusive,
    };
    // The bounds the early step found reachable are not tried again: the ladder starts past
    // them, and its note still names them.
    use crate::adapter::btor2::kliveness_monitor::KLIVENESS_WIDTHS;
    let skipped = early.reachable.min(KLIVENESS_WIDTHS.len());
    let ladder = match response_kliveness_over(
        design_btor2,
        ante,
        cons,
        fair,
        reset_pinned,
        None,
        &KLIVENESS_WIDTHS[skipped..],
    ) {
        KlivenessLadder::Undecided {
            tried,
            member_notes,
        } => KlivenessLadder::Undecided {
            tried: KLIVENESS_WIDTHS[..skipped]
                .iter()
                .map(|(_, label)| format!("{label} reachable"))
                .chain(tried)
                .collect(),
            member_notes,
        },
        other => other,
    };
    match ladder {
        KlivenessLadder::Holds { bound, members } => {
            outcome.verdict = ReachVerdict::Unreachable;
            outcome.unreachable_by = vec!["kliveness", bound];
            outcome.unreachable_by.extend(members);
            (LivenessVerdict::Holds, outcome)
        }
        KlivenessLadder::Failed(note) => {
            outcome.abstained.push(("kliveness", note));
            (verdict, outcome)
        }
        KlivenessLadder::Undecided {
            tried,
            member_notes,
        } => {
            let mut note = format!(
                "kliveness: no bound on a never-granted request proved at the members' default \
                 budgets ({}); a reachable bound is not a violation — l2s decides the lasso side",
                if tried.is_empty() {
                    "no width attempted".to_string()
                } else {
                    tried.join(", ")
                }
            );
            for m in member_notes {
                note.push_str("; ");
                note.push_str(&m);
            }
            outcome.abstained.push(("kliveness", note));
            (verdict, outcome)
        }
    }
}

/// What the portfolio's members say beside a response row's verdict, for the report.
///
/// Track V, V2 — on an UNDECIDED row, why: every member's refusal (`"<member> refused: <why>"`),
/// stated abstention (`"<member>: <why>"`, the k-liveness fallback's note among them) and how far
/// each member that searched to its bound got. Failure Paths: the response verbs used to report
/// only `decided_by`, so an undecided row read the same whether every member refused the design or
/// all searched to their bound.
///
/// mununu#1175 — on ANY row, every member whose lasso the concrete simulator did not confirm
/// ([`ReachOutcome::unconfirmed_notes`]): a `violated` that rests on such a path used to read like
/// a replayed one. A row decided on confirmed paths, or proved, still has no note.
pub fn member_notes(outcome: &ReachOutcome) -> Vec<String> {
    let mut notes = outcome.unconfirmed_notes();
    if matches!(
        outcome.verdict,
        ReachVerdict::Unreachable | ReachVerdict::Reachable
    ) {
        return notes;
    }
    notes.extend(
        outcome
            .refused
            .iter()
            .map(|(m, why)| format!("{m} refused: {why}"))
            .chain(
                outcome
                    .abstained
                    .iter()
                    .map(|(m, why)| format!("{m}: {why}")),
            )
            // mununu#1022 — and how far each member that searched to its bound got.
            .chain(
                outcome
                    .undecided
                    .iter()
                    .map(|(m, how_far)| format!("{m} undecided: {how_far}")),
            ),
    );
    notes
}

/// Track V, V2 — the k-liveness width ladder alone on `(⋀_j GF fair_j) → AG(ante → AF cons)`
/// (the commit-and-count monitor of
/// [`emit_response_kliveness_monitor`](crate::adapter::btor2::kliveness_monitor::emit_response_kliveness_monitor)).
/// [`KlivenessLadder::Holds`] is a proof; nothing else is a verdict. The response verbs run its
/// first three bounds before l2s ([`kliveness_before_l2s`], mununu#1211) and the rest after l2s
/// leaves the row undecided; V3's recoverability pre-check calls it on the
/// strengthening `AG(¬good → AF good)`.
///
/// engine: proof-directed reach portfolio (rIC3 in its own portfolio mode, Pono `ic3bits`, native
/// k-induction), widths 1…16 bits, each member under `btormc::DEFAULT_TIMEOUT` or the time left in
/// the current run budget — role: decider on proofs.
pub fn response_kliveness(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fair: &[(&str, CmpOp, u128)],
    reset_pinned: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> KlivenessLadder {
    response_kliveness_over(
        design_btor2,
        ante,
        cons,
        fair,
        reset_pinned,
        cancel,
        crate::adapter::btor2::kliveness_monitor::KLIVENESS_WIDTHS,
    )
}

/// [`response_kliveness`] over the given widths only.
pub fn response_kliveness_over(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fair: &[(&str, CmpOp, u128)],
    reset_pinned: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    widths: &[(u32, &'static str)],
) -> KlivenessLadder {
    crate::adapter::btor2::kliveness_monitor::kliveness_ladder_over(
        &|w| {
            emit_response_kliveness_monitor(
                design_btor2,
                (&ante.signal, ante.op, ante.value),
                (&cons.signal, cons.op, cons.value),
                fair,
                reset_pinned,
                w,
            )
        },
        cancel,
        crate::adapter::reach_portfolio::ReachMembers::PROOF_DIRECTED,
        widths,
    )
}

/// mununu#477 Option B — decide `(⋀_j GF fair_j) → AG(ante → AF cons)` via the
/// fair-cycle l2s (Emerson–Lei extension of Biere–Artho–Schuppan). Same contract
/// as [`response_liveness_rescue_atoms`] plus a slice of primary-input / state
/// fairness atoms; an empty `fairness_atoms` slice recovers
/// [`response_liveness_rescue_atoms`] exactly.
///
/// The construction — one `fair_j_seen` latch per fairness atom, mirroring the
/// existing `b_seen`; `bad = looped ∧ ¬b_seen ∧ ⋀_j fair_j_seen` — is documented
/// in [`emit_response_l2s_monitor_under_fairness`] with the soundness /
/// completeness argument.
///
/// Returns `None` only when the l2s monitor cannot be built (an atom binds no
/// signal). On `Some`, the second component is the raw [`ReachOutcome`] (which
/// engines decided) for diagnostics / a witness note.
pub fn response_liveness_rescue_under_fairness(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fairness_atoms: &[Atom],
    reset_pinned: bool,
) -> Option<(LivenessVerdict, ReachOutcome)> {
    let fair: Vec<(&str, CmpOp, u128)> = fairness_atoms
        .iter()
        .map(|a| (a.signal.as_str(), a.op, a.value))
        .collect();
    // The l2s monitor is built first: an atom that binds no signal is `None`, as before.
    emit_response_l2s_monitor_under_fairness(
        design_btor2,
        (&ante.signal, ante.op, ante.value),
        (&cons.signal, cons.op, cons.value),
        &fair,
        reset_pinned,
    )
    .ok()?;
    let early = kliveness_before_l2s(design_btor2, ante, cons, &fair, reset_pinned);
    if let Some(proved) = early.proved {
        return Some((LivenessVerdict::Holds, proved));
    }
    let (_, outcome) = response_liveness_rescue_under_fairness_cancellable(
        design_btor2,
        ante,
        cons,
        fairness_atoms,
        reset_pinned,
        None,
        crate::adapter::reach_portfolio::ReachMembers::ALL,
    )?;
    Some(kliveness_after_l2s(
        design_btor2,
        ante,
        cons,
        &fair,
        reset_pinned,
        outcome,
        &early,
    ))
}

/// [`response_liveness_rescue_under_fairness`] with an external cancellation flag threaded into
/// the reachability portfolio ([`crate::adapter::reach_portfolio::decide_reach_portfolio_cancellable`]).
/// A cancelled run reports `Inconclusive`. `members` picks the portfolio's members
/// ([`ReachMembers::shipped`](crate::adapter::reach_portfolio::ReachMembers::shipped) is the shipped one;
/// a caller that races and joins this passes `ReachMembers::cancellable()`).
pub fn response_liveness_rescue_under_fairness_cancellable(
    design_btor2: &str,
    ante: &Atom,
    cons: &Atom,
    fairness_atoms: &[Atom],
    reset_pinned: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    members: crate::adapter::reach_portfolio::ReachMembers,
) -> Option<(LivenessVerdict, ReachOutcome)> {
    let fair_tuples: Vec<(&str, CmpOp, u128)> = fairness_atoms
        .iter()
        .map(|a| (a.signal.as_str(), a.op, a.value))
        .collect();
    let monitored = emit_response_l2s_monitor_under_fairness(
        design_btor2,
        (&ante.signal, ante.op, ante.value),
        (&cons.signal, cons.op, cons.value),
        &fair_tuples,
        reset_pinned,
    )
    .ok()?;
    let file = parser::parse(&monitored).ok()?;
    let outcome = crate::adapter::reach_portfolio::decide_reach_portfolio_with_members(
        &file,
        crate::adapter::btormc::DEFAULT_TIMEOUT,
        cancel,
        members,
    );
    let verdict = match outcome.verdict {
        ReachVerdict::Unreachable => LivenessVerdict::Holds,
        ReachVerdict::Reachable => LivenessVerdict::Violated,
        ReachVerdict::Unknown | ReachVerdict::Contradiction => LivenessVerdict::Inconclusive,
    };
    Some((verdict, outcome))
}

/// Parse repeatable `"REG op VALUE"` fairness-atom strings (the
/// `verify-liveness --fairness` surface) into [`Atom`]s. Reuses
/// [`parse_response_atom`] so the grammar matches the request / grant atoms
/// exactly; each entry must be a single register-comparison.
pub fn parse_fairness_atoms(specs: &[String]) -> Result<Vec<Atom>, String> {
    specs.iter().map(|s| parse_response_atom(s)).collect()
}

/// Decide a **conjunction** of response-liveness properties `⋀_i AG(a_i → AF b_i)`
/// over one `design_btor2`, by deciding each response independently via
/// [`response_liveness_rescue_atoms`] and combining the verdicts:
///
/// - **any `Violated` ⇒ `Violated`** — a real `b_i`-free lasso through a pending `a_i`
///   is a genuine path violating the conjunction (the counterexample to conjunct `i`
///   is a counterexample to `⋀`), so `Violated` dominates.
/// - else **any `Inconclusive` ⇒ `Inconclusive`** — that conjunct might yet be
///   violated, so the conjunction cannot be declared to hold.
/// - else **all `Holds` ⇒ `Holds`**.
///
/// This is **correct by composition**: each single-response query is a sound + complete
/// l2s reduction (see [`response_liveness_rescue`]), a conjunction violation is exactly
/// *some* conjunct's violation (which its query finds), and each query still scales via
/// the reachability portfolio. It is the closed-system shape — verifying a
/// multi-guarantee controller (e.g. an arbiter's per-client no-starvation) in place,
/// where the environment is concrete and any GR(1) assumptions are already discharged.
/// The open-system Streett shape `(⋀ GF a_i) → (⋀ GF b_j)` — where live assumptions
/// couple the guarantees, so this N-query decomposition does NOT hold — is a separate
/// follow-up (the Emerson–Lei fair-cycle l2s).
///
/// Returns `None` (matching [`response_liveness_rescue_atoms`]) if `pairs` is empty or
/// any monitor cannot be built (an atom binds no signal). On `Some`, the second
/// component is the per-response [`ReachOutcome`] (same order as `pairs`) for diagnostics.
pub fn response_liveness_rescue_conjunction(
    design_btor2: &str,
    pairs: &[(Atom, Atom)],
    reset_pinned: bool,
) -> Option<(LivenessVerdict, Vec<ReachOutcome>)> {
    if pairs.is_empty() {
        return None;
    }
    let mut outcomes = Vec::with_capacity(pairs.len());
    let mut any_violated = false;
    let mut any_inconclusive = false;
    for (ante, cons) in pairs {
        let (verdict, outcome) =
            response_liveness_rescue_atoms(design_btor2, ante, cons, reset_pinned)?;
        match verdict {
            LivenessVerdict::Violated => any_violated = true,
            LivenessVerdict::Inconclusive => any_inconclusive = true,
            LivenessVerdict::Holds => {}
        }
        outcomes.push(outcome);
    }
    // Violated dominates Inconclusive dominates Holds (conjunction semantics).
    let verdict = if any_violated {
        LivenessVerdict::Violated
    } else if any_inconclusive {
        LivenessVerdict::Inconclusive
    } else {
        LivenessVerdict::Holds
    };
    Some((verdict, outcomes))
}

/// An atom of a liveness request with the part of the request it came from, for
/// [`unbuilt_monitor_message`] and [`atom_range_notes`].
pub type RoledAtom<'a> = (&'static str, &'a Atom);

/// The atoms of a `--request` / `--grant` / `--fairness` request, each with its role.
pub fn request_grant_roles<'a>(
    request: &'a Atom,
    grant: &'a Atom,
    fairness: &'a [Atom],
) -> Vec<RoledAtom<'a>> {
    let mut atoms = vec![("request atom", request), ("grant atom", grant)];
    atoms.extend(fairness.iter().map(|f| ("fairness atom", f)));
    atoms
}

/// The atoms of a `--response "ANTE => CONS"` request, each with its role.
pub fn response_roles(pairs: &[(Atom, Atom)]) -> Vec<RoledAtom<'_>> {
    pairs
        .iter()
        .flat_map(|(a, c)| [("response antecedent", a), ("response consequent", c)])
        .collect()
}

fn atom_text(atom: &Atom) -> String {
    format!("{} {} {}", atom.signal, atom.op.symbol(), atom.value)
}

/// mununu#1413 — why a liveness verb's monitor could not be built, for the error every
/// liveness surface returns when a rescue function gives `None`. It names the atom the monitor
/// cannot bind and what it could have been: the verbs said "an atom likely binds no signal",
/// naming neither the atom nor a candidate.
///
/// The atom is found by the monitor itself: each one is given alone to
/// [`emit_response_l2s_monitor`], so the atom named is one the monitor refuses, not one this
/// function guesses at.
pub fn unbuilt_monitor_message(design_btor2: &str, atoms: &[RoledAtom<'_>]) -> String {
    if atoms.is_empty() {
        return "no response was given: a liveness request names at least one request and \
                grant (`--request` and `--grant`, or `--response \"REQ => GRANT\"`; API \
                `request` and `grant`, or `responses`)"
            .to_string();
    }
    let file = match crate::adapter::btor2::parser::parse(design_btor2) {
        Ok(file) => file,
        Err(e) => return format!("the model could not be read as BTOR2: {}", e.message),
    };
    for (role, atom) in atoms {
        let one = (atom.signal.as_str(), atom.op, atom.value);
        if emit_response_l2s_monitor(design_btor2, one, one, false).is_err() {
            return crate::adapter::btor2::atom_names::monitor_name_error(
                &file,
                role,
                &atom_text(atom),
                &atom.signal,
            );
        }
    }
    "the liveness monitor could not be built, and every atom of the request names a \
     register, an input or an output of the design. A mununu defect: please report it with \
     the model. Nothing was run."
        .to_string()
}

/// The notes a response-liveness report owes its reader about the request and the model it was
/// decided on: the storage that starts at any value (`free-start-values`, mununu#1285), the
/// part of it the property reads (`property-reads-free-start`: the strict reading of a
/// `violated` beside it is `unknown`, mununu#1410, as on the recoverability verbs), then
/// [`atom_range_notes`]. Every form of `sv verify-liveness` and of `btor2 verify-liveness`
/// that takes atoms calls this, on the CLI and the API.
// SOUNDNESS: notes only; `run_verdict::strict_reading` turns a `violated` beside
// `property-reads-free-start` into a strict `unknown` and nothing else. The cone is the one of
// every atom of the request, the fairness ones included: a register outside it cannot be what
// a counterexample starts from. Cases: `x1410_a_liveness_report_says_what_starts_at_any_value`.
pub fn request_notes(
    design_btor2: &str,
    atoms: &[RoledAtom<'_>],
) -> Vec<crate::adapter::slang::verify_auto::VerificationNote> {
    use crate::adapter::btor2::reset_init::{free_start, property_start_note};
    let read: Vec<String> = atoms.iter().map(|(_, atom)| atom.signal.clone()).collect();
    let mut notes: Vec<_> = crate::adapter::lift_decisions::free_start_note(
        crate::adapter::lift_decisions::LiftReader::ResponseLiveness,
        &free_start(design_btor2),
        &[],
    )
    .into_iter()
    .chain(property_start_note(design_btor2, &read, None))
    .collect();
    notes.extend(atom_range_notes(design_btor2, atoms));
    notes
}

/// mununu#1413 — one `constant-out-of-range` note per atom of a liveness request whose
/// constant the signal's width cannot hold
/// ([`crate::adapter::btor2::atom_names::comparison_range_notes`]). The verdict is the
/// monitor's, unchanged: it reads such a comparison as the constant it is (mununu#1012).
pub fn atom_range_notes(
    design_btor2: &str,
    atoms: &[RoledAtom<'_>],
) -> Vec<crate::adapter::slang::verify_auto::VerificationNote> {
    let Ok(file) = crate::adapter::btor2::parser::parse(design_btor2) else {
        return Vec::new();
    };
    atoms
        .iter()
        .flat_map(|(role, atom)| {
            crate::adapter::btor2::atom_names::comparison_range_notes(
                &file,
                role,
                &atom_text(atom),
                &[(atom.signal.clone(), atom.op, atom.value)],
            )
        })
        .collect()
}

/// Parse a request/grant atom string (`"REG op VALUE"`, e.g. `"st == 2"`) into an
/// [`Atom`], for the CLI / API `verify-liveness` surface. Reuses the same predicate
/// grammar as the classifier, so a relational (`reg ⋈ reg`) or malformed atom is
/// rejected identically.
pub fn parse_response_atom(s: &str) -> Result<Atom, String> {
    match parse_predicate_expr(s) {
        Ok(PredicateExpr::Cmp {
            register,
            op,
            value,
        }) => Ok(Atom {
            signal: register,
            op,
            value: value as u128,
        }),
        Ok(_) => Err(format!(
            "`{s}` is not a single register-comparison atom (`REG op VALUE`); relational or \
             compound atoms are out of the response fragment"
        )),
        Err(e) => Err(format!("cannot parse response atom `{s}`: {e}")),
    }
}

/// Parse repeatable `"ANTE => CONS"` response strings (the `verify-liveness --response`
/// surface) into `(ante, cons)` [`Atom`] pairs for
/// [`response_liveness_rescue_conjunction`]. Each string is split on the first literal
/// `=>`; both sides are trimmed and parsed with [`parse_response_atom`]. Errors if a
/// string lacks `=>`, or either side is not a single register-comparison atom.
///
/// Reused by the CLI, HTTP API, and SV-direct surfaces so the `--response` grammar is
/// identical everywhere.
pub fn parse_response_pairs(responses: &[String]) -> Result<Vec<(Atom, Atom)>, String> {
    responses
        .iter()
        .map(|r| {
            let (ante, cons) = r.split_once("=>").ok_or_else(|| {
                format!(
                    "response `{r}` must contain `=>` separating the antecedent and consequent \
                     (e.g. `\"req == 1 => grant == 1\"`)"
                )
            })?;
            Ok((
                parse_response_atom(ante.trim())?,
                parse_response_atom(cons.trim())?,
            ))
        })
        .collect()
}

/// Render a list of `"ANTE => CONS"` response strings as the display property
/// `AG((a) -> AF (b)) && AG((c) -> AF (d))`, echoed for provenance across the
/// `verify-liveness --response` surfaces. Splits each string on the first `=>` (falling back
/// to the raw trimmed text when absent — a malformed entry is caught by
/// [`parse_response_pairs`], so this is display-only).
pub fn response_conjunction_property(responses: &[String]) -> String {
    responses
        .iter()
        .map(|r| match r.split_once("=>") {
            Some((ante, cons)) => format!("AG(({}) -> AF ({}))", ante.trim(), cons.trim()),
            None => r.trim().to_string(),
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

// The surface verdict label comes from the canonical
// [`crate::verdict::PropertyVerdict`] (`From<LivenessVerdict>`), so
// `btor2 verify-liveness` reports the same `holds`/`violated`/`unknown` vocabulary as
// every other verify surface (`Inconclusive` folds to `unknown`).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mu_calculus::parser as mu_parser;

    /// mununu#1175 — the response verbs' notes name a member whose lasso the simulator did not
    /// confirm on a DECIDED row too (the notes used to be empty on every decided row); a row
    /// decided on confirmed paths, or proved, still has none, and an undecided row keeps its
    /// refusal lines after the unconfirmed one.
    #[test]
    fn x1175_a_decided_response_row_names_a_member_whose_lasso_was_not_confirmed() {
        let violated = ReachOutcome {
            verdict: ReachVerdict::Reachable,
            reachable_by: vec!["ic3"],
            trace_replay_failed: vec![("ic3", "a 130-bit cell".to_string())],
            ..Default::default()
        };
        let notes = member_notes(&violated);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with("ic3: ") && notes[0].contains("rests on it alone"),
            "{notes:?}"
        );

        let confirmed = ReachOutcome {
            verdict: ReachVerdict::Reachable,
            reachable_by: vec!["native"],
            ..Default::default()
        };
        assert!(member_notes(&confirmed).is_empty());
        let proved = ReachOutcome {
            verdict: ReachVerdict::Unreachable,
            unreachable_by: vec!["native"],
            refused: vec![("pono", "absent".to_string())],
            ..Default::default()
        };
        assert!(member_notes(&proved).is_empty(), "a proved row has no note");

        // A contradiction is not a decided row: both the unconfirmed path and the refusal show.
        let contradiction = ReachOutcome {
            verdict: ReachVerdict::Contradiction,
            reachable_by: vec!["ic3"],
            unreachable_by: vec!["native"],
            refused: vec![("pono", "absent".to_string())],
            trace_replay_failed: vec![("ic3", "a 130-bit cell".to_string())],
            ..Default::default()
        };
        let notes = member_notes(&contradiction);
        assert!(notes[0].starts_with("ic3: "), "{notes:?}");
        assert!(
            !notes[0].contains("rests on it alone")
                && notes[0].contains("native proved there is none"),
            "an undecided row has no result to rest on a path: {notes:?}"
        );
        assert!(
            notes.iter().any(|n| n == "pono refused: absent"),
            "{notes:?}"
        );
    }

    fn parse(s: &str) -> Formula {
        mu_parser::parse(s).unwrap_or_else(|e| panic!("parse `{s}`: {e:?}"))
    }

    /// The terminal-state idiom the OpenTitan system properties use (`edn_main_sm_error_is_terminal`),
    /// with the flattened dotted / `$`-generate names the lift produces.
    #[test]
    fn terminal_state_idiom_yields_its_atom() {
        let f = parse(
            "nu X. ((!(u_edn_core.gen_ep_blk$0.u_edn_ack_sm_ep.state_q == 465) || nu Y. \
             ((u_edn_core.gen_ep_blk$0.u_edn_ack_sm_ep.state_q == 465) && [] Y)) && [] X)",
        );
        let t = reduce_terminal_state(&f).expect("the terminal idiom");
        assert_eq!(t.signal, "u_edn_core.gen_ep_blk$0.u_edn_ack_sm_ep.state_q");
        assert_eq!(t.op, CmpOp::Eq);
        assert_eq!(t.value, 465);
        // operand order inside the disjunction and the conjunctions does not matter
        let g = parse("nu X. ([] X && ((nu Y. ([] Y && (st == 3))) || !(st == 3)))");
        assert_eq!(reduce_terminal_state(&g).map(|a| a.value), Some(3));
    }

    #[test]
    fn terminal_state_declines_every_other_shape() {
        for s in [
            // two different atoms: entry into 3, stay in 2 — not a closure statement about one set
            "nu X. ((!(st == 3) || nu Y. ((st == 2) && [] Y)) && [] X)",
            // not an equality
            "nu X. ((!(st != 3) || nu Y. ((st != 3) && [] Y)) && [] X)",
            // a least fixpoint inside (`AF`-shaped), not the `AG` of the idiom
            "nu X. ((!(st == 3) || mu Y. ((st == 3) || [] Y)) && [] X)",
            // a plain implies-next (`|=>`), which states one step only
            "nu X. ((!(st == 3) || [] (st == 3)) && [] X)",
            // a recoverability row
            "nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)",
        ] {
            assert!(reduce_terminal_state(&parse(s)).is_none(), "{s}");
        }
    }

    // The canonical response shape, both atom orders inside the inner Or.
    #[test]
    fn reduces_response_af() {
        let f = parse("nu Z. ((!(req == 1) || mu Y. ((grant == 1) || [] Y)) && [] Z)");
        let r = reduce_response_af(&f).expect("reducible");
        let ante = r.ante.as_ref().expect("has an antecedent");
        assert_eq!(ante.signal, "req");
        assert_eq!(ante.op, CmpOp::Eq);
        assert_eq!(ante.value, 1);
        assert_eq!(r.cons.signal, "grant");
        assert_eq!(r.cons.op, CmpOp::Eq);
        assert_eq!(r.cons.value, 1);
    }

    // Order independence: `[] Z && core`, `[] Y || b`, `AF b || !a`.
    #[test]
    fn reduces_response_af_reordered() {
        let f = parse("nu Z. (([] Z) && ((mu Y. (([] Y) || (b != 0))) || !(a == 3)))");
        let r = reduce_response_af(&f).expect("reducible under reordering");
        let ante = r.ante.as_ref().expect("has an antecedent");
        assert_eq!(ante.signal, "a");
        assert_eq!(ante.value, 3);
        assert_eq!(r.cons.signal, "b");
        assert_eq!(r.cons.op, CmpOp::Ne);
    }

    /// The SVA translator writes a 1-bit signal as a BARE atom (`a |-> s_eventually b` →
    /// `(!(a) || mu Y. (b || [] Y))`); the reducer reads it as `sig != 0`, as the exact engine
    /// does. It used the strict parser before 2026-10-15 and returned `None` here.
    #[test]
    fn reduce_response_af_accepts_bare_boolean_atoms() {
        let f = parse("nu X. (((!(req) || (mu Y. (grant || [] Y)))) && [] X)");
        let r = reduce_response_af(&f).expect("bare 1-bit atoms reduce");
        let ante = r.ante.expect("has an antecedent");
        assert_eq!(
            (ante.signal.as_str(), ante.op, ante.value),
            ("req", CmpOp::Ne, 0)
        );
        assert_eq!(
            (r.cons.signal.as_str(), r.cons.op, r.cons.value),
            ("grant", CmpOp::Ne, 0)
        );
    }

    /// `assert property (s_eventually b)` translates to `AG AF b` — no antecedent. It reduces
    /// with `ante: None` (every cycle is a request).
    #[test]
    fn reduce_response_af_accepts_antecedent_free_af() {
        let f = parse("nu X. (((mu Y. ((st == 2) || [] Y))) && [] X)");
        let r = reduce_response_af(&f).expect("AG AF b reduces");
        assert!(r.ante.is_none());
        assert_eq!((r.cons.signal.as_str(), r.cons.value), ("st", 2));
        // The diamond (recoverability, AG EF) is still not this shape.
        let ef = parse("nu X. (((mu Y. ((st == 2) || <> Y))) && [] X)");
        assert!(reduce_response_af(&ef).is_none());
    }

    /// `AG AF b` through l2s agrees with the exact engine both ways on the responder: `st == 0`
    /// recurs on every path (HOLDS), but `st == 2` does not — the environment can keep `go` low
    /// and idle forever (VIOLATED). The second is the case an antecedent-ful monitor could not
    /// express: no request ever has to occur.
    #[test]
    fn antecedent_free_af_l2s_matches_exact_both_ways() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        for (target, want_exact, want_l2s) in [
            ("st == 0", ExactVerdict::Holds, LivenessVerdict::Holds),
            ("st == 2", ExactVerdict::Violated, LivenessVerdict::Violated),
        ] {
            let f = parse(&format!("nu X. (((mu Y. (({target}) || [] Y))) && [] X)"));
            let exact = exact_symbolic_verdict(RESPONDER, &f).expect("exact decides");
            assert_eq!(exact, want_exact, "exact on AG AF ({target})");
            let (v, out) = response_liveness_rescue(RESPONDER, &f, false).expect("reducible");
            assert_eq!(v, want_l2s, "l2s on AG AF ({target}): {out:?}");
        }
    }

    /// `AG(a → AXᵐ AF b)` through the request delay line agrees with the exact engine. On the
    /// responder, `st == 2 → AF (st == 2)` holds trivially (b is now), but `st == 2 → AX AF
    /// (st == 2)` is VIOLATED (grant → idle, and the environment may idle forever); the
    /// one-cycle delay is what tells the two apart. `st == 1 → AX AF (st == 2)` holds.
    #[test]
    fn delayed_response_l2s_matches_exact() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        for (formula, want_delay, want_exact, want_l2s) in [
            (
                "nu X. ((!(st == 2) || mu Y. ((st == 2) || [] Y)) && [] X)",
                0,
                ExactVerdict::Holds,
                LivenessVerdict::Holds,
            ),
            (
                "nu X. ((!(st == 2) || [] (mu Y. ((st == 2) || [] Y))) && [] X)",
                1,
                ExactVerdict::Violated,
                LivenessVerdict::Violated,
            ),
            (
                "nu X. ((!(st == 1) || [] (mu Y. ((st == 2) || [] Y))) && [] X)",
                1,
                ExactVerdict::Holds,
                LivenessVerdict::Holds,
            ),
            (
                "nu X. ((!(st == 1) || [] [] (mu Y. ((st == 0) || [] Y))) && [] X)",
                2,
                ExactVerdict::Holds,
                LivenessVerdict::Holds,
            ),
        ] {
            let f = parse(formula);
            let r = reduce_response_af(&f).unwrap_or_else(|| panic!("{formula} reduces"));
            assert_eq!(r.delay, want_delay, "{formula}");
            let exact = exact_symbolic_verdict(RESPONDER, &f).expect("exact decides");
            assert_eq!(exact, want_exact, "exact on {formula}");
            let (v, out) = response_liveness_rescue(RESPONDER, &f, false).expect("reducible");
            assert_eq!(v, want_l2s, "l2s on {formula}: {out:?}");
        }
        // A GUARDED box is not peeled — it is not a plain delay.
        let guarded = parse(
            "nu X. ((!(st == 1) || [(ctrl = controllable)] (mu Y. ((st == 2) || [] Y))) && [] X)",
        );
        assert!(reduce_response_af(&guarded).is_none());
    }

    /// A COMPOUND request and grant (`(req && st == IDLE) |-> s_eventually done`, the usual SVA
    /// antecedent) reduce through `reduce_response_shape` and the boolean compiler, and agree with
    /// the exact engine. State-only atoms, so the exact engine is the oracle.
    #[test]
    fn compound_response_l2s_matches_exact() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        for (formula, want_exact, want_l2s) in [
            // (st==0 || st==1) → AF st==2: idle can idle forever → VIOLATED.
            (
                "nu X. ((!((st == 0) || (st == 1)) || mu Y. ((st == 2) || [] Y)) && [] X)",
                ExactVerdict::Violated,
                LivenessVerdict::Violated,
            ),
            // (st==1 && !(st==0)) → AX AF (st==0 || st==2): holds.
            (
                "nu X. ((!((st == 1) && (!(st == 0))) || [] (mu Y. (((st == 0) || (st == 2)) || [] Y))) && [] X)",
                ExactVerdict::Holds,
                LivenessVerdict::Holds,
            ),
        ] {
            let f = parse(formula);
            let shape = reduce_response_shape(&f).unwrap_or_else(|| panic!("{formula} reduces"));
            assert!(shape.ante.is_some());
            assert!(
                reduce_response_af(&f).is_none(),
                "not single-atom: the atom reducer abstains"
            );
            let exact = exact_symbolic_verdict(RESPONDER, &f).expect("exact decides");
            assert_eq!(exact, want_exact, "exact on {formula}");
            let (v, out) =
                response_liveness_rescue_formula(RESPONDER, &f, &[], false).expect("reducible");
            assert_eq!(v, want_l2s, "l2s on {formula}: {out:?}");
        }
        // A relational leaf compiles into the monitor since plan C (2026-10-21), so the shape
        // reduces; an addend leaf still has no encoding and still abstains.
        let rel = parse("nu X. ((!(st == 1) || mu Y. ((x == y) || [] Y)) && [] X)");
        assert!(reduce_response_shape(&rel).is_some());
        let add = parse("nu X. ((!(st == 1) || mu Y. ((x == y + 1) || [] Y)) && [] X)");
        assert!(reduce_response_shape(&add).is_none());
    }

    /// A primary input in the request — what the exact engine refuses on this path — is a leaf
    /// the boolean compiler binds. On the responder `(go && st == 0) → AX AF (st == 2)` holds:
    /// `go` in idle moves to 1, and 1 always moves to 2.
    #[test]
    fn input_in_the_request_reduces_and_decides() {
        let f =
            parse("nu X. ((!((go == 1) && (st == 0)) || [] (mu Y. ((st == 2) || [] Y))) && [] X)");
        let (v, out) =
            response_liveness_rescue_formula(RESPONDER, &f, &[], false).expect("reducible");
        assert_eq!(v, LivenessVerdict::Holds, "{out:?}");
        let g =
            parse("nu X. ((!((go == 1) && (st == 0)) || [] (mu Y. ((st == 0) || [] Y))) && [] X)");
        let (v, _) =
            response_liveness_rescue_formula(RESPONDER, &g, &[], false).expect("reducible");
        assert_eq!(v, LivenessVerdict::Holds, "1 → 2 → 0: idle recurs");
    }

    // The DIAMOND response (mununu's LTL `G(a->F b)` = AG(a->EF b)) is NOT this
    // shape — the inner recursion is `<> Y`, not `[] Y`. Must abstain.
    #[test]
    fn rejects_diamond_ef_response() {
        let f = parse("nu Z. ((!(req == 1) || mu Y. ((grant == 1) || <> Y)) && [] Z)");
        assert!(reduce_response_af(&f).is_none());
    }

    // A bare AG invariant (no inner Mu) is not a response.
    #[test]
    fn rejects_ag_invariant() {
        let f = parse("nu Z. ((cnt == 3) && [] Z)");
        assert!(reduce_response_af(&f).is_none());
    }

    // A guarded outer box is a stronger property than the monitor checks.
    #[test]
    fn rejects_guarded_box() {
        let f = parse(
            "nu Z. ((!(req == 1) || mu Y. ((grant == 1) || [] Y)) && [(ctrl = controllable)] Z)",
        );
        assert!(reduce_response_af(&f).is_none());
    }

    // A relational consequent (`reg ⋈ reg`) is not a single literal atom.
    #[test]
    fn rejects_relational_atom() {
        let f = parse("nu Z. ((!(req == 1) || mu Y. ((x == y) || [] Y)) && [] Z)");
        assert!(reduce_response_af(&f).is_none());
    }

    // --- Differential correctness: l2s + portfolio vs the exact 3-valued engine ---
    //
    // Both atoms are STATE predicates (`st == k`) so the state-based exact engine can
    // serve as the ground-truth oracle. `go` is a free input (nondeterministic
    // idle→req choice) — allowed; it is not an atom.

    // 3-state responder: st 0=idle, 1=req, 2=grant. idle -go-> req; req -> grant
    // (deterministic); grant -> idle. AG((st==1) → AF (st==2)) HOLDS.
    const RESPONDER: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 state 1 st
4 zero 1
5 init 1 3 4
6 input 2 go
7 one 1
8 constd 1 2
9 eq 2 3 4
10 eq 2 3 7
11 ite 1 6 7 4
12 ite 1 10 8 4
13 ite 1 9 11 12
14 next 1 3 13
";

    // 4-state staller: st 0=idle, 1=req, 3=stuck; 2=grant is UNREACHABLE. idle -go->
    // req; req -> stuck; stuck -> stuck. AG((st==1) → AF (st==2)) VIOLATED — a req
    // enters the stuck cycle and grant never comes.
    const STALLER: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 state 1 st
4 zero 1
5 init 1 3 4
6 input 2 go
7 one 1
8 constd 1 2
9 constd 1 3
10 eq 2 3 4
11 eq 2 3 7
12 ite 1 6 7 4
13 ite 1 11 9 3
14 ite 1 10 12 13
15 next 1 3 14
";

    fn response_formula() -> Formula {
        parse("nu Z. ((!(st == 1) || mu Y. ((st == 2) || [] Y)) && [] Z)")
    }

    #[test]
    fn l2s_holds_matches_exact_on_responder() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        let f = response_formula();
        // Exact 3-valued engine — the ground-truth oracle.
        let exact = exact_symbolic_verdict(RESPONDER, &f).expect("exact decides");
        assert_eq!(
            exact,
            ExactVerdict::Holds,
            "responder: AG(req→AF grant) holds"
        );
        // l2s → portfolio must agree.
        let (v, out) = response_liveness_rescue(RESPONDER, &f, false).expect("reducible");
        assert_eq!(v, LivenessVerdict::Holds, "l2s outcome: {out:?}");
    }

    #[test]
    fn l2s_violated_matches_exact_on_staller() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        let f = response_formula();
        let exact = exact_symbolic_verdict(STALLER, &f).expect("exact decides");
        assert_eq!(
            exact,
            ExactVerdict::Violated,
            "staller: AG(req→AF grant) violated"
        );
        let (v, out) = response_liveness_rescue(STALLER, &f, false).expect("reducible");
        assert_eq!(v, LivenessVerdict::Violated, "l2s outcome: {out:?}");
    }

    // The atoms-based surface entry (the CLI / API path) agrees with the formula path.
    #[test]
    fn atoms_entry_matches_formula_entry() {
        let ante = parse_response_atom("st == 1").expect("atom parses");
        let cons = parse_response_atom("st == 2").expect("atom parses");
        assert_eq!(ante.op, CmpOp::Eq);
        assert_eq!(cons.value, 2);
        let (v_r, _) = response_liveness_rescue_atoms(RESPONDER, &ante, &cons, false).expect("ok");
        assert_eq!(v_r, LivenessVerdict::Holds);
        let (v_s, _) = response_liveness_rescue_atoms(STALLER, &ante, &cons, false).expect("ok");
        assert_eq!(v_s, LivenessVerdict::Violated);
    }

    // --- Multi-response conjunction (correct by composition) ---

    /// mununu#1513, mununu#1511 — a `bad` line of the file is another question: the answer to a
    /// response is the same with and without it, reachable or not. What varies: the file's
    /// `bad`, how many cycles after the choice of `x` its `constraint` breaks (`x` delayed by
    /// `d` registers, must stay low; none), what a high `x` does to the pending request, and
    /// the form of the request.
    ///
    /// `st`: 0 → 1 on `go`; from 1, `x` leads to 3 for ever (`trap`) or back to 0 (`way`, and a
    /// low `x` stays in 1).
    ///
    /// | | `trap` | `way` |
    /// |---|---|---|
    /// | a constraint at any distance | holds: a run that starves breaks it | violated: `x` stays low |
    /// | none | violated | violated |
    #[test]
    fn x1513_x1511_a_bad_line_of_the_file_changes_no_liveness_answer() {
        let model = |trap: bool, delay: Option<usize>, bad: &str| {
            let mut t = String::from(
                "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 go\n4 input 1 x\n5 zero 1\n\
                 6 zero 2\n7 one 2\n8 ones 2\n9 state 2 st\n10 init 2 9 6\n11 eq 1 9 6\n\
                 12 eq 1 9 7\n13 eq 1 9 8\n14 ite 2 3 7 6\n",
            );
            let (high, low) = if trap { (8, 6) } else { (6, 7) };
            t.push_str(&format!(
                "15 ite 2 4 {high} {low}\n16 ite 2 12 15 8\n17 ite 2 11 14 16\n18 next 2 9 17\n"
            ));
            let mut n = 19;
            if let Some(delay) = delay {
                let mut last = 4;
                for _ in 0..delay {
                    t.push_str(&format!(
                        "{n} state 1\n{} init 1 {n} 5\n{} next 1 {n} {last}\n",
                        n + 1,
                        n + 2
                    ));
                    last = n;
                    n += 3;
                }
                t.push_str(&format!("{n} not 1 {last}\n{} constraint {n}\n", n + 1));
                n += 2;
            }
            match bad {
                "" => {}
                "reachable" => t.push_str(&format!("{n} bad 12\n")),
                "the trap" => t.push_str(&format!("{n} bad 13\n")),
                _ => t.push_str(&format!("{n} bad 5\n")),
            }
            t
        };
        let atom = |t: &str| parse_response_atom(t).expect("an atom");
        let (request, grant) = (atom("st == 1"), atom("st == 0"));
        for trap in [true, false] {
            for delay in [None, Some(0), Some(1), Some(2), Some(3), Some(5)] {
                let want = if trap && delay.is_some() {
                    LivenessVerdict::Holds
                } else {
                    LivenessVerdict::Violated
                };
                for bad in ["", "reachable", "the trap", "never"] {
                    let text = model(trap, delay, bad);
                    let case = format!("trap {trap}, constraint {delay:?}, bad `{bad}`");
                    let agreed = |outcome: &ReachOutcome| {
                        let (yes, no) = (&outcome.reachable_by, &outcome.unreachable_by);
                        assert!(
                            yes.is_empty() != no.is_empty(),
                            "{case}: {yes:?} against {no:?}"
                        );
                    };
                    let (verdict, outcome) =
                        response_liveness_rescue_atoms(&text, &request, &grant, false)
                            .expect("the monitor");
                    assert_eq!(verdict, want, "{case}, request and grant");
                    agreed(&outcome);
                    let pairs = vec![(request.clone(), grant.clone())];
                    let (verdict, outcomes) =
                        response_liveness_rescue_conjunction(&text, &pairs, false)
                            .expect("the monitor");
                    assert_eq!(verdict, want, "{case}, a response pair");
                    agreed(&outcomes[0]);
                    // A run of `trap` that starves has `x` high once: `GF !x` removes none.
                    let (verdict, outcome) = response_liveness_rescue_under_fairness(
                        &text,
                        &request,
                        &grant,
                        &[atom("x == 0")],
                        false,
                    )
                    .expect("the monitor");
                    assert_eq!(verdict, want, "{case}, under fairness");
                    agreed(&outcome);
                }
            }
        }
    }

    // Two responses on RESPONDER, each individually Holds — req→grant and grant→idle —
    // so the conjunction Holds, and the conjunction verdict matches the composition of
    // the individual single-response verdicts.
    #[test]
    fn conjunction_all_hold_is_holds() {
        let p1 = (
            parse_response_atom("st == 1").unwrap(),
            parse_response_atom("st == 2").unwrap(),
        );
        let p2 = (
            parse_response_atom("st == 2").unwrap(),
            parse_response_atom("st == 0").unwrap(),
        );
        let (v1, _) = response_liveness_rescue_atoms(RESPONDER, &p1.0, &p1.1, false).unwrap();
        let (v2, _) = response_liveness_rescue_atoms(RESPONDER, &p2.0, &p2.1, false).unwrap();
        assert_eq!(v1, LivenessVerdict::Holds, "req→grant holds");
        assert_eq!(v2, LivenessVerdict::Holds, "grant→idle holds");
        let (v, outs) =
            response_liveness_rescue_conjunction(RESPONDER, &[p1, p2], false).expect("decides");
        assert_eq!(v, LivenessVerdict::Holds, "both hold ⇒ conjunction holds");
        assert_eq!(outs.len(), 2, "one outcome per response");
    }

    // On STALLER the req→grant response is Violated; conjoined with a trivially-holding
    // response, the conjunction is Violated (Violated dominates).
    #[test]
    fn conjunction_one_violated_is_violated() {
        let p_bad = (
            parse_response_atom("st == 1").unwrap(),
            parse_response_atom("st == 2").unwrap(),
        );
        let p_ok = (
            parse_response_atom("st == 0").unwrap(),
            parse_response_atom("st == 0").unwrap(),
        );
        let (vb, _) = response_liveness_rescue_atoms(STALLER, &p_bad.0, &p_bad.1, false).unwrap();
        assert_eq!(
            vb,
            LivenessVerdict::Violated,
            "req→grant violated on staller"
        );
        let (v, _) =
            response_liveness_rescue_conjunction(STALLER, &[p_ok, p_bad], false).expect("decides");
        assert_eq!(
            v,
            LivenessVerdict::Violated,
            "one violated conjunct ⇒ conjunction violated"
        );
    }

    #[test]
    fn conjunction_empty_is_none() {
        assert!(response_liveness_rescue_conjunction(RESPONDER, &[], false).is_none());
    }

    #[test]
    fn parse_response_atom_rejects_relational() {
        assert!(
            parse_response_atom("x == y").is_err(),
            "relational atom rejected"
        );
        assert!(
            parse_response_atom("not an atom !!").is_err(),
            "garbage rejected"
        );
    }

    // The surface label comes from the canonical PropertyVerdict — Inconclusive folds
    // to the shared `unknown`, not a bespoke `inconclusive`.
    #[test]
    fn liveness_verdict_maps_to_canonical_vocabulary() {
        use crate::verdict::PropertyVerdict;
        assert_eq!(
            PropertyVerdict::from(LivenessVerdict::Holds).as_str(),
            "holds"
        );
        assert_eq!(
            PropertyVerdict::from(LivenessVerdict::Violated).as_str(),
            "violated"
        );
        assert_eq!(
            PropertyVerdict::from(LivenessVerdict::Inconclusive).as_str(),
            "unknown"
        );
    }

    /// mununu#1410 on the response verbs — what varies is which registers start at any value:
    /// none, one the property reads, one it does not. The first note names every one, the
    /// second only what the property reads, and neither names a flag these verbs do not take.
    #[test]
    fn x1410_a_liveness_report_says_what_starts_at_any_value() {
        // `st` leaves 1 for 0 when `go`; `other` toggles beside it.
        let model = |st_starts: bool, other_starts: bool| {
            let mut m = String::from(
                "1 sort bitvec 1\n2 input 1 go\n3 state 1 st\n4 zero 1\n5 ite 1 2 4 3\n\
                 6 next 1 3 5\n7 state 1 other\n8 not 1 7\n9 next 1 7 8\n",
            );
            if st_starts {
                m += "10 init 1 3 4\n";
            }
            if other_starts {
                m += "11 init 1 7 4\n";
            }
            m
        };
        let (ante, cons) = (
            parse_response_atom("st == 1").expect("an atom"),
            parse_response_atom("st == 0").expect("an atom"),
        );
        for (st_starts, other_starts, want) in [
            (true, true, vec![]),
            (true, false, vec!["free-start-values"]),
            (
                false,
                true,
                vec!["free-start-values", "property-reads-free-start"],
            ),
            (
                false,
                false,
                vec!["free-start-values", "property-reads-free-start"],
            ),
        ] {
            let notes = request_notes(
                &model(st_starts, other_starts),
                &request_grant_roles(&ante, &cons, &[]),
            );
            let kinds: Vec<&str> = notes.iter().map(|n| n.kind.as_str()).collect();
            assert_eq!(kinds, want, "{st_starts} {other_starts}");
            for note in &notes {
                assert!(!note.detail.contains("--reset"), "{}", note.detail);
                assert!(!note.detail.contains("--pin"), "{}", note.detail);
                assert!(note.detail.contains("initializer"), "{}", note.detail);
            }
            if let Some(reads) = notes.get(1) {
                assert_eq!(reads.items, ["st"]);
            }
        }
    }

    /// mununu#1211 — the early step, on the three things a bound can be. A proved bound is
    /// HOLDS, named as the fallback names it, on both response entries. A design that stalls
    /// has every early bound reachable: the step gives no verdict, counts them so the later
    /// ladder starts past them, and the row is VIOLATED by l2s. An atom that binds no signal
    /// leaves a reason and no verdict.
    #[test]
    fn x1211_a_proved_early_bound_is_holds_and_a_reachable_one_is_not_a_verdict() {
        let ante = parse_response_atom("st == 1").expect("atom parses");
        let cons = parse_response_atom("st == 2").expect("atom parses");

        // Which member proves a bound depends on the host: rIC3 and Pono do (the image has
        // them), native k-induction alone does not prove `k = 3` here. With them the step
        // proves it and both entries name it; without, the step leaves no verdict and l2s
        // decides. HOLDS either way.
        let early = kliveness_before_l2s(RESPONDER, &ante, &cons, &[], false);
        assert!(early.note.is_none(), "{:?}", early.note);
        let proved_early = crate::adapter::require_tool(
            "rIC3 or Pono (the early k-liveness proof)",
            early.proved.is_some(),
        );
        if let Some(proved) = &early.proved {
            assert_eq!(proved.verdict, ReachVerdict::Unreachable);
            assert_eq!(proved.unreachable_by.first(), Some(&"kliveness"));
            assert!(
                proved
                    .unreachable_by
                    .get(1)
                    .is_some_and(|b| b.starts_with("k=")),
                "{:?}",
                proved.unreachable_by
            );
        } else {
            assert!(
                early.reachable >= 1,
                "`k = 1` is reachable on the responder"
            );
        }
        for (verdict, outcome) in [
            response_liveness_rescue_atoms(RESPONDER, &ante, &cons, false).expect("ok"),
            response_liveness_rescue_under_fairness(RESPONDER, &ante, &cons, &[], false)
                .expect("ok"),
        ] {
            assert_eq!(verdict, LivenessVerdict::Holds);
            assert_eq!(
                outcome.unreachable_by.first() == Some(&"kliveness"),
                proved_early,
                "{outcome:?}"
            );
        }

        let early = kliveness_before_l2s(STALLER, &ante, &cons, &[], false);
        assert!(early.proved.is_none(), "a reachable bound is not a verdict");
        assert!(early.reachable <= EARLY_KLIVENESS_WIDTHS);
        assert!(early.note.is_none(), "{:?}", early.note);
        for (verdict, outcome) in [
            response_liveness_rescue_atoms(STALLER, &ante, &cons, false).expect("ok"),
            response_liveness_rescue_under_fairness(STALLER, &ante, &cons, &[], false).expect("ok"),
        ] {
            assert_eq!(verdict, LivenessVerdict::Violated, "{outcome:?}");
            assert!(!outcome.reachable_by.contains(&"kliveness"), "{outcome:?}");
        }

        let nowhere = parse_response_atom("no_such == 1").expect("atom parses");
        let early = kliveness_before_l2s(RESPONDER, &nowhere, &cons, &[], false);
        assert!(early.proved.is_none());
        assert!(early.note.is_some(), "the step says why it proved nothing");
        assert!(response_liveness_rescue_atoms(RESPONDER, &nowhere, &cons, false).is_none());
        assert!(
            response_liveness_rescue_under_fairness(RESPONDER, &nowhere, &cons, &[], false)
                .is_none()
        );
    }
}

//! R-F5.3a (2026-07-02) — a **BDD bit-blaster** for the BTOR2 transition
//! function, the first concrete slice of R-F5.3 (symbolic edge construction).
//!
//! # Why this exists
//!
//! The predicate-cube CEGAR path builds its may/must transition relation with
//! `O(2^2|P|)` Z3 queries (`kmts_lift` → `smt_must_edge`), which is the H.H.c
//! "29 min, no output" wall at `|P| ≈ 12`. R-F5's thesis (see
//! [`.claude/plans/r-f5-symbolic-bdd-track.md`]) is that the relation should be
//! built **symbolically** — as a BDD over the register/input bits — by
//! bit-blasting the BTOR2 transition function once, rather than sampled pair by
//! pair with SMT.
//!
//! This module is the foundation for that: it lifts each BTOR2 node to a
//! **bit-vector of BDDs** (`Vec<BDDFunction>`, LSB-first) over one BDD variable
//! per register bit + per input bit, using the same generic
//! [`BvTermBackend`] / [`walk_design`] seam the concrete evaluator and the Z3
//! encoder already share. The per-op BDD gadgets (ripple-carry adder, unsigned
//! comparator, mux, sign/zero extension, …) mirror the concrete
//! [`eval_op`](super::bit_blast) semantics bit-for-bit.
//!
//! # Correctness gate
//!
//! The bit-blaster is validated **cell-for-cell against the concrete
//! simulator** [`simulate_one_step`](super::bit_blast::simulate_one_step): for
//! every reachable (register, input) assignment, restricting the symbolic
//! next-state BDDs to that assignment must equal the concrete next state. The
//! differential is exhaustive on the small hand-built fixtures below, so a
//! semantic drift in any gadget is caught immediately — the oracle is the
//! same one the explicit path trusts.
//!
//! # Scope (R-F5.3a)
//!
//! Covers the FSM + counter core op set: `not/and/or/xor/nand/nor/xnor`,
//! `inc/dec/neg`, `add/sub`, `eq/neq/iff/implies`, unsigned compares
//! (`ult/ulte/ugt/ugte`), reductions (`redor/redand/redxor`),
//! `concat/slice/uext/sext`, and `ite`. Multiplication, division, variable
//! shifts, signed compares, and array ops are rejected with a clear error —
//! they are later R-F5.3 slices (the FSM+counter residual the H.H.c ceiling
//! needs does not use them).
//!
//! # R-F5.3b — predicate BDDs
//!
//! [`BddBitBlaster::predicate_bdd`] compiles a
//! [`PredicateExpr`](crate::adapter::btor2::predicate_expr::PredicateExpr) into
//! a single BDD over the register-bit variables — the characteristic function
//! of the register valuations that satisfy the predicate. Comparisons reuse the
//! R-F5.3a `eq_bits` / `uge` gadgets at a common (zero-extended) width, so the
//! BDD matches `PredicateExpr::eval` bit-for-bit — the differential oracle.
//! This is the bridge to predicate cubes: each `P_i` is one BDD, so a cube is
//! the conjunction of the `⟦P_i⟧` / `¬⟦P_i⟧`.
//!
//! # R-F5.3c — the abstract may relation (the H.H.c unblock)
//!
//! [`BddBitBlaster::abstract_may_relation`] builds the abstract **may**
//! transition relation over predicate cubes as one BDD over `2k` predicate
//! variables — `p_i` (present) and `p'_i` (next):
//!
//! ```text
//! A(x, p)      = ⋀_i (p_i  ⟺ ⟦P_i⟧(x))
//! A'(x, i, p') = ⋀_i (p'_i ⟺ ⟦P_i⟧(next(x, i)))
//! R_may(p, p') = ∃ (x ∪ i). A(x, p) ∧ A'(x, i, p')
//! ```
//!
//! `⟦P_i⟧(next(x, i))` is the R-F5.3b predicate BDD with every register bit
//! `substitute`d by that register's bit-blasted next-state function (held
//! registers keep their present var; inputs stay free and are quantified out
//! by the `apply_exists`). This is one `substitute` + one `apply_exists` per
//! predicate — **construction cost, not the `O(2^2|P|)` per-cube-pair SMT** the
//! explicit path pays. Validated cell-for-cell against a brute-force concrete
//! may-relation (`simulate_one_step` over every register + input assignment).
//!
//! # R-F5.3d — the must relation
//!
//! [`BddBitBlaster::abstract_relation`] additionally computes `R_must` under a
//! [`MustSemantics`]: `∀x. (A(x,p) → ∃i. A'(x,i,p'))` (the canonical KMTS
//! `∀∃` must-edge — every concrete state in the source cube has *some* input
//! landing in the target) or the stricter `∀(x∪i). (A → A')` (`∀∀`,
//! deterministic-into-target). Built with OxiDD `exists` / `forall` over the
//! input / register cubes — again no per-cube-pair SMT. Must-edges are
//! restricted to **feasible** source cubes (`∧ ∃x. A(x,p)`) so `R_must ⊆ R_may`
//! holds globally over the whole `2^k` cube space (an infeasible cube is
//! vacuously a ∀-must-edge to everything but has no may-edge; the lift never
//! materialises it). Validated cell-for-cell against the brute-force concrete
//! must-relation + the `R_must ⊆ R_may` invariant.
//!
//! # R-F5.4.1 — the symbolic mu-calculus evaluator
//!
//! [`AbstractRelation::evaluate`] runs the mu-calculus directly over
//! `R_may` / `R_must` by BDD image/preimage (box/diamond via
//! `apply_exists(And,…)` on the predicate-var frame) + μ/ν Kleene fixpoint over
//! the `(must, may)` [`TritBdd`], never materialising cube states. It is the
//! `SymbolicKmts` counterpart sourced from the BTOR2-derived relation rather
//! than a `Clts`; an atomic proposition `P_i`'s characteristic set is simply the
//! present predicate var `p_i`. Supports the audited-sound fragment
//! (`True`/`False`, predicates, `!`/`&&`/`||`, `mu`/`nu`, bare `[]`/`<>`, and —
//! R-F5.5c — `req_cur`/`forb_cur`/`req_next`/`forb_next` state-predicate-guarded
//! modalities); label / controllability / step-bounded guards remain an honest
//! error (out-of-fragment over a predicate cube per
//! [`crate::mu_calculus::cube_modality_soundness_warnings`]). Validated
//! cell-for-cell against `evaluate_tri` on the equivalent explicit cube-KMTS
//! (nested νμ + guarded modalities included). R-F5.4.2 then wires this behind
//! `--engine symbolic`.

// docs/policies/failure-paths.md Rule 2 — an engine never panics where it could abstain. A new
// `.unwrap()` does not compile anywhere outside the tests; every OxiDD apply that can exhaust the
// arena goes through `oom(..)?` (the `OutOfMemory` → abstention mapping), and the witness / strategy
// extractors report an exhaustion as a reason at their boundary (the verdict stands, the path is
// omitted) instead of panicking inside `catch_unwind`.
#![deny(clippy::unwrap_used)]
use std::collections::{BTreeMap, HashMap};

use oxidd::bdd::{self, BDDFunction, BDDManagerRef};
use oxidd::{BooleanFunction, FunctionSubst, Manager, ManagerRef, Subst, VarNo};

use crate::adapter::btor2::ast::{Btor2File, ConstValue, Nid, Node, Op, Operand};
use crate::adapter::btor2::bit_blast::eval_const_value;
use crate::adapter::btor2::predicate_expr::{CmpOp, PredicateExpr, parse_predicate_atom_bool};
use crate::adapter::btor2::term_backend::{BvTermBackend, WalkError, walk_design};
// R-F5.4.1 — the symbolic mu-calculus evaluator reuses the (must, may) `TritBdd`
// pair + the crate `Trit` verdict; the mu-calculus `Node` is aliased to avoid a
// clash with the BTOR2 `Node` above.
use crate::mu_calculus::symbolic::TritBdd;
use crate::mu_calculus::trit::Trit;
use crate::mu_calculus::{Control, Formula, FormulaVarId, Guard, ModalKind, Node as MuNode};

/// DEFAULT bit-count cap for the shared [`BddBitBlaster`]: a cheap pre-filter on cone width.
/// Bit count is only a crude upper bound on BDD cost — a ROBDD shares structure, so a
/// wide-but-structured *control* cone (correlated bits) can have a small BDD while a narrow
/// multiplier is exponential. The real robustness gate is now the mid-build **node-budget
/// guard** ([`BddBitBlaster::node_budget`], checked in `eval_op` via `approx_num_inner_nodes`)
/// plus `catch_unwind` in [`exact_symbolic_verdict_with_witness`] — together they turn a BDD
/// blowup into a clean `Skipped` instead of an OoM panic (the 2026-07-06 `prim_esc_receiver`
/// failure). Those make it SAFE to raise the cap.
///
/// The conservative default bit cap when `MUNUNU_BDD_MAX_BITS` is unset — the *floor* the
/// auto-cap never goes below. The common control cone fits well under it, and the tiered arena
/// (below) keeps the ≤ 40-bit path allocation-identical. A concrete cone that modestly exceeds
/// it is admitted automatically up to [`AUTO_CAP_CEILING`]; see [`effective_bitblast_cap`].
const MAX_BITBLAST_BITS: u32 = 40;

/// Auto-cap-management ceiling (verification-execution-planner Phase 4.6 / P2.5-A). With NO explicit
/// `MUNUNU_BDD_MAX_BITS`, a concrete cone up to this width is admitted even though it exceeds the
/// conservative [`MAX_BITBLAST_BITS`] default, so exact decides the CONCRETE model directly (no
/// abstraction) instead of Skipping to the cube.
///
/// **Raised 64 → 192 (2026-07-27, P2.5-A).** The bit COUNT is a poor proxy for BDD tractability —
/// measured, i2c's 173-bit recovery cone bit-blasts to an 11 135-node BDD and exact decides
/// `AG EF (scl_padoen_o==1)` in 242 ms, but the old 64-bit ceiling Skipped it, leaving a ledger `⊥`
/// (a cap ARTIFACT, not intractability). The size gates catch a large *BDD*: the mid-build
/// node-budget guard ([`BddBitBlaster::node_budget`]) bounds node count and — since #813f505 — an
/// arena exhaustion abstains GRACEFULLY (caught, not a crash); the fixpoint-iteration budget
/// ([`fixpoint_iter_budget`], #369) bounds the `2^W`-diameter counter fixpoint.
///
/// **Why 192, and why the cap alone is NOT the safety guard.** Those two size/count gates do NOT
/// bound wall-clock TIME. A deep FREE COUNTER (`twocount32` — two 32-bit counters, 2^32 fixpoint
/// diameter) has a TINY BDD (never trips the node budget) but its EF fixpoint grinds ~1M cheap
/// preimages ≈ 132 min before the iteration budget bails it. And the bit COUNT cannot exclude it:
/// `twocount32`'s cone is 65 bits < i2c's 173, so ANY cap that admits the control cap-artifacts
/// admits the counter too. (Admission is on the cone-bit SUM, not a sort width: the raw-228-bit
/// `ponylink-slaveTXlen-sat` sums to 2870 cone bits and is excluded at EVERY cap — it is never the
/// boundary; the actual hanger is the 65-bit counter.) So the cap can NOT be the tractability gate
/// — the [`ExactModel::deadline`] wall-clock backstop is. 192 is chosen only to admit the measured
/// control cap-artifacts (i2c's 173-bit cone) with modest headroom while keeping the auto-allocated
/// arena bounded; a cone > 192 still needs an explicit `MUNUNU_BDD_MAX_BITS` opt-in (clamped to
/// [`HARD_BITBLAST_CEILING`] = 1024). The residual — a single pathological in-op `apply_exists`
/// (uninterruptible in-process; the BDD-blowup form is caught by the node budget) — needs a thread
/// + `recv_timeout` to bound (P2.5-A-follow).
const AUTO_CAP_CEILING: u32 = 192;

/// Absolute ceiling the `MUNUNU_BDD_MAX_BITS` override is clamped to — bounds the largest
/// arena we will allocate regardless of the env value. Raised 256 → 1024 (2026-07-27): measured
/// that wide-but-STRUCTURED control cones (e.g. i2c's 173-bit cone → an 11k-node BDD) are exact-
/// decidable, and the bit COUNT is a poor proxy for BDD size; the real gates are the node-budget
/// guard and the fixpoint-iteration budget, which now abstain GRACEFULLY on a genuine blow-up
/// (the arena-exhaustion panic is caught in [`BddBitBlaster::build_with_keep`]).
const HARD_BITBLAST_CEILING: u32 = 1024;

/// The default cap for a cone of `cone_bits` KEPT bits when no env override is present: the
/// The BDD variable order the bit-blaster builds (`MUNUNU_BDD_VAR_ORDER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarOrder {
    /// Bit-position-major (the default since 2026-09-15), cells in file order within a position.
    Interleaved,
    /// Every bit of one cell contiguous (the opt-out for a shift-dense cone).
    CellMajor,
    /// Plan P6 lever C — bit-position-major, cells by their DFS visit rank from the property
    /// roots through the next-state functions ([`circuit_visit_rank`]). Opt-in for measurement.
    Circuit,
}

/// Plan P6 lever C — the visit rank of every state / input leaf in a depth-first traversal
/// from the property roots (every `justice`, `bad`, `constraint`, `fair` and `output` line, in
/// file order) through the operands; a state cell, once visited, continues into its `next`
/// function, so the traversal follows the logic the property observes. Leaves the roots never
/// reach are absent (the caller orders them after, in file order).
pub(crate) fn circuit_visit_rank(file: &Btor2File) -> HashMap<Nid, usize> {
    use crate::adapter::btor2::ast::Node;
    let mut next_of: HashMap<Nid, Nid> = HashMap::new();
    let mut roots: Vec<Nid> = Vec::new();
    for line in &file.lines {
        match &line.node {
            Node::Next { state, value, .. } => {
                next_of.insert(*state, value.nid());
            }
            Node::Justice { signals } => roots.extend(signals.iter().map(|o| o.nid())),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => roots.push(signal.nid()),
            _ => {}
        }
    }
    let mut rank: HashMap<Nid, usize> = HashMap::new();
    let mut seen: std::collections::HashSet<Nid> = std::collections::HashSet::new();
    let mut stack: Vec<Nid> = roots.into_iter().rev().collect();
    while let Some(nid) = stack.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::State { .. } => {
                let r = rank.len();
                rank.insert(nid, r);
                if let Some(v) = next_of.get(&nid) {
                    stack.push(*v);
                }
            }
            Node::Input { .. } => {
                let r = rank.len();
                rank.insert(nid, r);
            }
            Node::Op { args, .. } => {
                for a in args.iter().rev() {
                    stack.push(a.nid());
                }
            }
            Node::Init { value, .. } | Node::Next { value, .. } => stack.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => stack.push(signal.nid()),
            Node::Justice { signals } => {
                for o in signals.iter().rev() {
                    stack.push(o.nid());
                }
            }
            Node::Sort { .. } | Node::Const { .. } => {}
        }
    }
    rank
}

/// [`MAX_BITBLAST_BITS`] floor, auto-raised to fit the concrete cone up to [`AUTO_CAP_CEILING`]
/// (never lowered below the floor). Pure — no env read — so the auto-raise thresholds are
/// unit-testable without touching process-global state.
fn default_cap_for_cone(cone_bits: u32) -> u32 {
    MAX_BITBLAST_BITS.max(cone_bits.min(AUTO_CAP_CEILING))
}

/// The effective bit cap for a cone of `cone_bits` KEPT register+input bits. An explicit
/// `MUNUNU_BDD_MAX_BITS` is respected exactly (clamped to [`HARD_BITBLAST_CEILING`]) — the user
/// asked for a specific limit, so we neither raise nor lower it. With NO override, the cap is
/// [`default_cap_for_cone`]: the conservative default auto-raised to admit a modestly-wide
/// concrete cone.
/// [`effective_bitblast_cap`] with a per-request override (plan P3 `CapLadder`): an explicit cap
/// wins over the auto-cap and the environment, clamped to [`HARD_BITBLAST_CEILING`].
pub(crate) fn effective_bitblast_cap_with(cone_bits: u32, cap_override: Option<u32>) -> u32 {
    match cap_override {
        Some(v) => v.min(HARD_BITBLAST_CEILING),
        None => effective_bitblast_cap(cone_bits),
    }
}

/// `std::env::var(name)` parsed as `T`: an unset variable is `None` silently; a SET but
/// unparseable one is `None` with a warning — `MUNUNU_BDD_MAX_BITS=4O` used to take the default
/// without a word (mununu#803, LOW).
fn env_parsed<T: std::str::FromStr>(name: &str) -> Option<T> {
    let raw = crate::adapter::env_var::read(name)?;
    match raw.parse::<T>() {
        Ok(v) => Some(v),
        Err(_) => {
            tracing::warn!(var = name, value = %raw, "ignored: not a valid number; the default applies");
            None
        }
    }
}

pub(crate) fn effective_bitblast_cap(cone_bits: u32) -> u32 {
    match env_parsed::<u32>("MUNUNU_BDD_MAX_BITS") {
        Some(v) => v.min(HARD_BITBLAST_CEILING),
        None => default_cap_for_cone(cone_bits),
    }
}

/// A bit-vector of BDDs, LSB-first: index `b` is the BDD for bit `b`. Every
/// node's value carries exactly `width` bits.
type BitVec = Vec<BDDFunction>;

/// A register or input cell: its symbol, whether it is a `state` (vs `input`),
/// the fresh BDD variables standing for its bits (LSB-first), and their
/// variable numbers. The bit-blaster restricts these to concrete values for
/// the differential; R-F5.3c substitutes register vars with next-state
/// functions via the [`VarNo`]s.
struct Cell {
    symbol: String,
    is_state: bool,
    vars: BitVec,
    varnos: Vec<VarNo>,
    /// Lever plan P6 (2026-10-12) — the cell's visit rank in the DFS from the property roots
    /// through the next-state functions ([`circuit_visit_rank`]), when it was computed: under
    /// `MUNUNU_BDD_VAR_ORDER=circuit`, and for every design whose state cells are all 1 bit
    /// wide (AIGER), where it orders the [`Squarer`]'s relation. `None` otherwise.
    circuit_rank: Option<usize>,
}

/// A BDD bit-blaster over one BTOR2 file. Owns one OxiDD manager; every node's
/// value is a `Vec<BDDFunction>` over the register-bit + input-bit variables.
pub struct BddBitBlaster {
    _manager: BDDManagerRef,
    tt: BDDFunction,
    ff: BDDFunction,
    /// `Nid → value` binding store, filled by [`walk_design`].
    env: HashMap<Nid, BitVec>,
    /// Register + input cells, in file order (drives the restriction minterm).
    cells: Vec<Cell>,
    /// State symbol → its next-state BDD vector, from the `Node::Next` lines.
    next_funcs: HashMap<String, BitVec>,
    /// Named COMBINATIONAL signal (module output / named wire) → its BDD vector over the
    /// leaf vars, from `walk_design`. Lets a predicate bind to a combinational output
    /// (`depth_o`, `gnt_o`, …) that is not a state register — the atom's cone still seeds
    /// correctly (`resolve_atom_to_terminals` walks the output to its state/input terminals).
    named_signals: HashMap<String, BitVec>,
    /// The conjunction of every `constraint` line's 1-bit signal (a BDD over the
    /// state + input vars); `tt` when the design has no `constraint`. The exact
    /// model injects it into the modal pre-image so `◇`/`□` range only over
    /// constraint-respecting transitions — modelling BTOR2 `constraint` (assume)
    /// soundly instead of over-approximating.
    constraint_bdd: BDDFunction,
    /// mununu#543 — the variable count this build DECLARED, i.e. the single `add_vars` call's
    /// width. Load-bearing as an INVARIANT, not a statistic.
    ///
    /// OxiDD's `apply_bin` descends strictly by level (cofactors only at `min(flevel, glevel)`),
    /// so one recursive frame per level and depth is bounded by the manager's level count. The
    /// bit cap refuses any build over `AUTO_CAP_CEILING` (192) BEFORE the manager is created, and
    /// this is the only `add_vars` on it — so the level count can never exceed 192 and a single
    /// apply can never nest deeper than that.
    ///
    /// A consumer measured a 74,598-frame `apply_bin` recursion inside ONE `xor`, ~388x that
    /// ceiling. Both cannot be true. [`Self::check_node_budget`] therefore re-reads the manager's
    /// live variable count and FAILS on drift, which distinguishes the two candidate causes:
    /// variables appearing after build (caught here) versus a malformed diagram whose children do
    /// not sit at a deeper level, breaking the invariant `apply_bin` relies on (not caught here —
    /// the level count would still read ≤ 192 while the recursion runs away).
    declared_vars: std::sync::atomic::AtomicU32,
    /// mununu#543 — both diagnostics' flags, read ONCE at build.
    ///
    /// They were read per BIT via `std::env::var`, from `check_node_budget` and the validator
    /// hook inside `add_bits`' loop. When the variable IS set that allocates a `String` on every
    /// call; when unset it still scans the environment. Either way it is work in the hottest loop
    /// in the bit-blaster, and the suspected selector for the malformed-diagram defect is
    /// allocation order — so the instrument was disturbing what it measures, worst in exactly the
    /// arm where it was switched on.
    report_levels: bool,
    validate_levels_flag: bool,
    /// Node-budget guard: if the manager's live inner-node count exceeds this while
    /// building the transition BDDs (`walk_design`, `eval_op`), the build bails with a
    /// clean error (→ `Skipped`) instead of overflowing the fixed OxiDD arena and
    /// panicking. Sized below the arena capacity so the per-op check fires with margin;
    /// `catch_unwind` in [`exact_symbolic_verdict_with_witness`] is the backstop for a
    /// single op that jumps past the budget in one apply.
    node_budget: usize,
    /// mununu#553 — the OxiDD arena size this blaster was built with. Held so
    /// [`Self::exact_model_partitioned`] can cap the fixpoint's node budget at a safe fraction of
    /// the ARENA. Capping it at [`node_budget`](Self::node_budget) instead would be wrong on the
    /// small tier, where that budget is deliberately a quarter of the arena: the measured
    /// raster-wrap cone peaks at 98% of it and would be cut with 2% to spare.
    arena_nodes: usize,
}

impl BddBitBlaster {
    /// Bit-blast `file`: allocate one BDD variable per register/input bit,
    /// bind the leaves, walk every `Const`/`Op` node into a BDD vector, and
    /// collect the per-register next-state functions.
    pub fn build(file: &Btor2File) -> Result<Self, String> {
        Self::build_with_keep(file, None)
    }

    /// R-F5.6 — build the exact bit-blaster, optionally restricted to a cone-of-influence
    /// KEEP-SET of leaf NIDs. A leaf (register/input) whose NID is NOT in `keep` is PINNED to
    /// a constant 0: it uses ZERO BDD variables, never appears in the state/input frame, and
    /// (for a register) never transitions — so `total_bits` (the bit cap) counts only the
    /// property's cone. `keep = None` bit-blasts the full design (the pre-R-F5.6 behaviour).
    ///
    /// SOUNDNESS: an out-of-cone leaf cannot influence any atom (the cone is closed under the
    /// data-flow dependency relation AND `constraint`/`fair`/`justice` coupling — see
    /// [`crate::adapter::btor2::dep_graph::cone_leaf_nids`]), so pinning it to any fixed value
    /// is verdict-preserving for the FULL mu-calculus over the atoms — an EXACT reduction, not
    /// an over/under-approximation. The dep graph over-approximates influence (spurious edges
    /// keep MORE), so the cone is a superset of the true cone: it can never drop a relevant
    /// leaf. `keep = None` is unchanged from before.
    pub fn build_with_keep(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
    ) -> Result<Self, String> {
        Self::build_with_keep_and_bit_index(file, keep, None)
    }

    /// [`Self::build_with_keep`] with the ORIGINAL bit index of every narrowed leaf's kept bits
    /// (mununu#642 — from `narrow_leaves`): the interleaved order places a narrowed cell's bit
    /// `k` beside the other cells' bits of the same original index, not beside their bit `k`.
    /// `None` = no narrowed leaves (every cell's bit `k` is its original bit `k`).
    pub fn build_with_keep_and_bit_index(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
        bit_index: Option<&std::collections::HashMap<Nid, Vec<u32>>>,
    ) -> Result<Self, String> {
        Self::build_with_keep_bit_index_and_cap(file, keep, bit_index, None)
    }

    /// [`Self::build_with_keep_and_bit_index`] with a per-request bit cap (plan P3 `CapLadder`).
    pub fn build_with_keep_bit_index_and_cap(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
        bit_index: Option<&std::collections::HashMap<Nid, Vec<u32>>>,
        cap_override: Option<u32>,
    ) -> Result<Self, String> {
        let (order, warning) = Self::resolve_var_order(
            &crate::adapter::env_var::read("MUNUNU_BDD_VAR_ORDER").unwrap_or_default(),
        );
        if let Some(w) = warning {
            eprintln!("{w}");
        }
        Self::build_inner(file, keep, order, bit_index, cap_override)
    }

    /// Decide the BDD variable order from the raw `MUNUNU_BDD_VAR_ORDER` value.
    ///
    /// Pure and total so the config semantics are unit-testable without an env var, a BTOR2
    /// fixture, or a BDD arena — the dispatch above is a two-line shell over this.
    ///
    /// Returns `(interleave, warning)`. **`interleave = true` is the DEFAULT** since the consumer
    /// sweep of 2026-09-15, measured in APPLY CALLS (load- and host-independent — they reproduced
    /// byte-identically at load 1.7 and at load 4–6): interleaved is cheaper by 63.6× / 94.9× /
    /// 3,653× on three consumer blocks and costlier by 13.4× on one (`sdram_burst`, shift-dense),
    /// with every synthetic shape and the whole lib suite (123.8 s → 48.2 s) agreeing. Cell-major's
    /// worst case on a real block is UNBOUNDED: `sprite_render` measured 195.4 s on one run and was
    /// censored past 1583 s on the next at identical settings.
    ///
    /// **Why an unrecognised value WARNS rather than falling through silently.** A consumer baking
    /// this into a lane config who mistypes the spelling would otherwise get `interleaved`, and on a
    /// shift-dense cone that is 46 s → 710 s — which inside a `timeout`-gated lane surfaces as a
    /// TIMEOUT that reads as a finding about the engine. Same shape as a mistyped CTXDSL atom
    /// evaluating vacuously TRUE: the input is invalid and the system does something reasonable
    /// instead of complaining. **A config error must be loud precisely BECAUSE the fallback is
    /// sensible.** (Articulation is a consumer agent's, 2026-09-15.)
    fn resolve_var_order(raw: &str) -> (VarOrder, Option<String>) {
        let v = raw.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("interleaved") {
            return (VarOrder::Interleaved, None);
        }
        if v.eq_ignore_ascii_case("cell-major")
            || v.eq_ignore_ascii_case("cell_major")
            || v.eq_ignore_ascii_case("cellmajor")
        {
            return (VarOrder::CellMajor, None);
        }
        // Plan P6 lever C (2026-10-12) — opt-in for measurement: the interleaved scheme keyed by
        // the cells' VISIT RANK in a DFS from the property roots (justice / bad / output lines)
        // through the next-state functions, instead of by file order. On a 1-bit-latch design
        // (AIGER) the two schemes differ only in that key, so this is the whole lever there.
        if v.eq_ignore_ascii_case("circuit") {
            return (VarOrder::Circuit, None);
        }
        // RETIRED 2026-09-15. A no-op rather than an error so existing consumer invocations keep
        // working. The chooser was 2 of 4 on the consumer sweep and its failure was ARCHITECTURAL,
        // not calibration: it built the incumbent in FULL before racing, so a wrong pick cost
        // 1.0 × the wrong build before any measurement existed — and a CORRECT pick still did
        // (`affine_sampler`: 10.3 s against the 0.63 s order it chose). The pick itself was decided
        // by a wall clock that FLAPPED: challenger abandoned, abandoned, then 240 ms on three
        // identical runs.
        if v.eq_ignore_ascii_case("auto") {
            return (
                VarOrder::Interleaved,
                Some(
                    "[mununu#553] MUNUNU_BDD_VAR_ORDER=auto was RETIRED on 2026-09-15 and is now a \
                     no-op — using the default (interleaved). It picked correctly on only 2 of 4 \
                     consumer blocks; see docs/design/bdd-variable-ordering.md. Set \
                     MUNUNU_BDD_VAR_ORDER=cell-major explicitly for a shift-dense cone."
                        .to_string(),
                ),
            );
        }
        (
            VarOrder::Interleaved,
            Some(format!(
                "[mununu] MUNUNU_BDD_VAR_ORDER={v:?} is not a recognised variable order — using \
                 the default (interleaved). Valid: `interleaved` (default), `cell-major` or \
                 `circuit`. This \
                 is a CONFIG ERROR, not a fallback: if you meant cell-major you are now running \
                 the order that is 15× slower on a shift-dense cone."
            )),
        )
    }

    /// Live node count, GC'd first.
    ///
    /// ⚠️ **NOT `approx_num_inner_nodes`.** That counter is allocated-INCLUDING-DEAD, so on a cone
    /// at GC equilibrium it reports the ARENA rather than the diagram — measured 84-90% occupancy
    /// across 33 M / 67 M / 134 M arenas on the same block (the defect behind mununu#557). Any
    /// size comparison must collect first, and `num_inner_nodes` then sums the unique tables.
    ///
    /// This is the instrument a sifting heuristic would need thousands of times per pass, which is
    /// why Stage 1 is not merely "write the loop": a GC per measurement may be too expensive, and
    /// that is an open question rather than a solved one.
    pub fn live_node_count(&self) -> usize {
        self._manager.with_manager_shared(|m| {
            m.gc();
            m.num_inner_nodes()
        })
    }

    /// mununu#553 — build with the variable order given EXPLICITLY rather than read from the
    /// environment.
    ///
    /// Kept after the automatic chooser was RETIRED (2026-09-15) because tests and callers still
    /// need to pin an order without a process-global env var.
    ///
    /// The history is worth keeping: the deciding quantity is a RUNTIME one. SEVEN static
    /// predictors died — wall clock, iteration cap, node cap, a 2-D rule, Weighted Event Span,
    /// selector fraction, and finally the chooser's own bit-count gate. Profiling showed the order
    /// changes how many distinct sub-problems the apply recursion visits (63.6x/94.9x/3,653x fewer
    /// where interleaving wins, 13.4x more where it loses) while the cache hit rate moves the OTHER
    /// way. That quantity does not exist until the recursion runs, so it cannot be read off the
    /// model — and measuring it by racing two builds did not work either, because the incumbent had
    /// to be built in FULL first. See docs/design/bdd-variable-ordering.md.
    pub fn build_with_keep_and_order(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
        interleave: bool,
    ) -> Result<Self, String> {
        let order = if interleave {
            VarOrder::Interleaved
        } else {
            VarOrder::CellMajor
        };
        Self::build_inner(file, keep, order, None, None)
    }

    fn build_inner(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
        order: VarOrder,
        bit_index: Option<&std::collections::HashMap<Nid, Vec<u32>>>,
        cap_override: Option<u32>,
    ) -> Result<Self, String> {
        // M4 instrument (engine-performance roadmap): one debug line per build — kept bits,
        // kept leaves, elapsed — so `RUST_LOG=mununu_core::adapter::btor2::symbolic_bitblast=debug`
        // splits a property's cost into bit-blast versus fixpoint (the fixpoint's own line is
        // printed by `ExactModel::evaluate`). What a build cache across properties would save.
        let t0 = std::time::Instant::now();
        let built = Self::build_passes(file, keep, order, bit_index, cap_override);
        if let Ok(bb) = &built {
            tracing::debug!(
                kept_bits = bb.declared_vars.load(std::sync::atomic::Ordering::Relaxed),
                kept_leaves = bb.cells.iter().filter(|c| !c.vars.is_empty()).count(),
                elapsed_ms = t0.elapsed().as_millis() as u64,
                "exact bit-blast build"
            );
        }
        built
    }

    fn build_passes(
        file: &Btor2File,
        keep: Option<&std::collections::HashSet<Nid>>,
        order: VarOrder,
        bit_index: Option<&std::collections::HashMap<Nid, Vec<u32>>>,
        cap_override: Option<u32>,
    ) -> Result<Self, String> {
        // AR-S1 / D1.4 — the ONE canonical leaf enumeration + naming lives on the
        // STS-IR seam (`BtorSts::leaf_cells`). It resolves each state/input to its
        // user-visible name via `collect_symbols` (walking Yosys's `uext _ NID 0 NAME`
        // alias ops back to the underlying, often unnamed, state cell) through the
        // single `parser::resolve_leaf_symbol`. Without this the flattened yosys BTOR2
        // leaves registers unnamed (`state_<nid>`), so a predicate over a real register
        // name (`bit_cnt_q`) never binds; for a directly-named cell the resolved name
        // equals the raw symbol, so it is a no-op there. The bit-blaster no longer
        // re-walks `file.lines` or re-implements naming — its enumeration and the
        // seam's cannot drift (the #242 class), and Pass 3's `next_funcs` keying below
        // reuses these same names.
        let leaf_cells = crate::adapter::sts_ir::BtorSts::new(file).leaf_cells()?;
        // Pass 1 — register + input cells with their widths, in file order.
        let leaf_specs: Vec<(Nid, String, bool, u32)> = leaf_cells
            .iter()
            .map(|c| (c.nid, c.name.clone(), c.is_state, c.width))
            .collect();

        // R-F5.6 — a leaf is KEPT (a BDD variable) iff no keep-set is given, or its NID is in
        // the property cone. Out-of-cone leaves are pinned to constant 0 (zero variables).
        let is_kept = |nid: Nid| keep.is_none_or(|k| k.contains(&nid));

        // The bit cap now counts only the KEPT (cone) bits.
        let total_bits: u32 = leaf_specs
            .iter()
            .filter(|(nid, _, _, _)| is_kept(*nid))
            .map(|(_, _, _, w)| *w)
            .sum();

        // R-F5.6 guard — the bit-blaster builds BDDs over every KEPT register+input bit. The
        // bit COUNT is only a crude upper bound on cost (a ROBDD shares structure), so the real
        // robustness gate is the node-budget guard below; this cap just avoids allocating a
        // large arena for an absurdly wide cone. The cap is `MUNUNU_BDD_MAX_BITS` (clamped) or,
        // with no override, the default auto-raised to fit a modestly-wide concrete cone up to
        // `AUTO_CAP_CEILING` — see [`effective_bitblast_cap`].
        let cap = effective_bitblast_cap_with(total_bits, cap_override);
        if total_bits > cap {
            return Err(format!(
                "symbolic bit-blaster: design has {total_bits} register+input bits \
                 (> {cap}) after cone-of-influence restriction — abstained on the BIT CAP; \
                 the property's cone is too wide to bit-blast; raise MUNUNU_BDD_MAX_BITS, \
                 {OTHER_ENGINE_REMEDY}"
            ));
        }

        // Arena sizing, TIERED. The HARD arena size (the memory limit) and the node BUDGET (the
        // decidability threshold: a build whose BDD passes the budget ABSTAINS → `--engine
        // explicit`) are DECOUPLED so the arena sits WELL ABOVE the budget. That headroom is
        // load-bearing: a single wide op (e.g. an `Ite` over a wide word) can grow the BDD past
        // the budget in ONE apply, before the between-op guard runs — if that one apply also
        // overran the ARENA, OxiDD returns `OutOfMemory`, the `.unwrap()` panics, and unwinding
        // then drops the EXHAUSTED manager, which ABORTS the process (SIGABRT — `catch_unwind`
        // cannot save it). With the arena above the budget, that one over-budget apply still fits,
        // so the guard sees `live > budget` and returns a clean `Err` (graceful abstain) instead.
        // Small tier: 2M budget in an 8M arena (6M headroom, ~128 MB). Wide tier: env-tunable
        // arena, 80 % budget (already ~20 % = several-M headroom). Combined with the start-of-op
        // guard in `eval_op`, no single op can reach the arena limit. Manager is per-blaster.
        // mununu#553 — `MUNUNU_BDD_ARENA_NODES` is honoured in BOTH tiers. It used to be read only
        // on the wide tier, so a ≤40-bit cone whose fixpoint outgrew the fixed 8M arena had NO
        // escape hatch at all — it could only abstain or abort. A small bit COUNT does not imply a
        // small BDD: the measured raster-wrap cone is 20 bits and peaks at 2.06M nodes.
        //
        // Defaults raised (small 1<<23→1<<24, wide 1<<25→1<<26) on consumer measurement: real
        // DECIDING cones were found at 31.0M nodes against a 33.5M wide arena — 92.5% occupancy,
        // where the headroom below the arena is what absorbs a single wide op's allocation after
        // the last between-op check. At that occupancy the next slightly-wider cone does not
        // abstain, it exhausts the arena inside one apply and takes the uncatchable SIGABRT path.
        // Measured cost of the raise: ~160 MB of baseline RSS (190 → 350 MB on a real lift).
        let arena_nodes: usize = arena_nodes_override()
            .or_else(|| env_parsed::<usize>("MUNUNU_BDD_ARENA_NODES"))
            .unwrap_or(if total_bits <= 40 {
                1 << 24 // 16M nodes — the raster-wrap cone (20 bits, 2.06M) sits at 15% of its budget
            } else {
                1 << 26 // 64M nodes; the 31.0M consumer deciders sit at 58% rather than 92.5%
            });
        // The BIT-BLASTING op guard. Unchanged in shape: the small tier keeps a deliberately low
        // 2M so a single wide op has the whole rest of the arena as headroom. This is a DIFFERENT
        // budget from the fixpoint's — the two phases are disjoint, the relation is built under
        // this one and then explored under `ExactModel::fixpoint_node_budget`.
        let node_budget = if total_bits <= 40 {
            1 << 21 // 2M — the 16M arena now leaves 14M single-op headroom
        } else {
            arena_nodes * 8 / 10
        };
        // Apply cache at arena/4 (`MUNUNU_BDD_CACHE_DIV`). Measured 2026-10-06 (M3): arena/2 left
        // the And / Ite / Substitute hit rates unchanged to the third decimal — the misses are
        // compulsory — at +340 MB RSS. Measured 2026-10-08 (Roadmap 3, item 2): SMALLER is
        // shape-dependent in BOTH directions, and no automatic choice survived measurement; see
        // `bdd_cache_div` for the numbers and why the size is a knob and not a policy.
        let manager = bdd::new_manager(arena_nodes, arena_nodes / bdd_cache_div(), bdd_threads());
        let (all_vars, var_base, tt, ff, built_vars, built_levels) = manager
            .with_manager_exclusive(|m| -> Result<_, String> {
                let range = m.add_vars(total_bits as VarNo);
                let vars = (0..total_bits)
                    .map(|i| oom(BDDFunction::var(m, range.start + i as VarNo)))
                    .collect::<Result<Vec<BDDFunction>, String>>()?;
                Ok((
                    vars,
                    range.start,
                    BDDFunction::t(m),
                    BDDFunction::f(m),
                    m.num_vars(),
                    m.num_levels(),
                ))
            })?;
        // mununu#543 — the manager's own count, not ours. If these ever disagree, the level
        // ceiling `apply_bin`'s depth bound rests on is not what we think it is.
        if built_vars != total_bits || built_levels != total_bits {
            return Err(format!(
                "symbolic bit-blaster: declared {total_bits} variables but the manager reports \
                 {built_vars} vars / {built_levels} levels — the BDD level ceiling is not what \
                 the bit cap enforces, so no depth bound on a single apply can be trusted \
                 (mununu#543)"
            ));
        }
        if crate::adapter::env_var::read("MUNUNU_REPORT_BDD_LEVELS").is_some() {
            eprintln!(
                "[mununu-bdd] build: total_bits={total_bits} cap={cap} vars={built_vars} \
                 levels={built_levels} arena={arena_nodes} budget={node_budget}"
            );
        }

        // Slice the flat variable pool out per KEPT cell (LSB-first); PIN each out-of-cone
        // leaf to a constant-0 BitVec (env only — never a `Cell`, so it is invisible to the
        // init BDD, the input cube, and the next-state substitution).
        let mut env: HashMap<Nid, BitVec> = HashMap::new();
        let mut cells: Vec<Cell> = Vec::new();
        // THE VARIABLE ORDER. `interleaved` is bit-position-major (a0 b0 c0, a1 b1 c1, …) and is
        // the DEFAULT since 2026-09-15; CELL-MAJOR (every bit of one cell contiguous) is the
        // opt-out. See `docs/design/bdd-variable-ordering.md`.
        //
        // Why interleaved: cell-major is the textbook bad order for RELATIONAL structure — `a == b`
        // is Θ(2^n) cell-major (the diagram must remember all of `a` before it sees any of `b`)
        // and O(n) interleaved. A barrel shifter (SYMBOLIC shift amount) is worse still: 65 537
        // nodes cell-major at 12 bits versus 1 interleaved, and it does not finish at 16. A
        // CONSTANT shift amount is free under either order — it is wiring.
        //
        // Why it became the default (2026-09-15 consumer sweep, measured in APPLY CALLS, which are
        // load- and host-independent): interleaved cheaper by 63.6x / 94.9x / 3,653x on three
        // consumer blocks, costlier by 13.4x on one. Cell-major's worst case on a real block is
        // UNBOUNDED — `sprite_render` measured 195.4 s then censored past 1583 s at identical
        // settings. The wins are two orders of magnitude larger than the loss.
        //
        // WHEN TO SET cell-major: a SHIFT-DENSE cone. `sdram_burst` (52 symbolic-amount shifts at
        // 33 bits) is the known case — 46 s cell-major against 710 s interleaved. Note the diagrams
        // there are near-equal in size while the WORK differs 13.4x, so size does not explain it
        // and no static predictor has ever called it correctly (seven have tried).
        //
        // A dependency-aware `deps` mode and an orthogonal `MUNUNU_BDD_INPUTS_LAST` were built,
        // measured and REMOVED. `deps` clustered cells that some expression reads together; on
        // every real lift it produced ONE cluster of all cells (so it WAS interleaving), and on the
        // single block where it genuinely split (17 cells into 15+1+1) it still regressed 9.6×.
        // `inputs-last` had no measured win in the form that does not break a coupled group. The
        // evidence and the reasoning are in the design note so neither is re-derived.
        let kept_specs: Vec<(Nid, usize)> = leaf_specs
            .iter()
            .filter(|(nid, _, _, _)| is_kept(*nid))
            .map(|(nid, _, _, w)| (*nid, *w as usize))
            .collect();
        let kept_widths: Vec<usize> = kept_specs.iter().map(|(_, w)| *w).collect();
        // mununu#642 — the interleaving KEY of a cell's bit `k` is its ORIGINAL index: `k`
        // itself, or `bit_index[nid][k]` for a leaf the bit-level cone narrowed (its kept bits
        // were re-indexed from 0 by `narrow_leaves`). Before this, a slice kept at `[7:4]` had
        // its bit 0 placed beside the other registers' bit 0 — the aligned `a_i — b_i` structure
        // the interleaved order exploits (compares, shifts) was broken exactly for narrowed cells,
        // which is how the bit-level cone (#602) made each BDD op ~6× slower on `sdram_burst`.
        // Plan P6 lever C — `circuit`: the secondary key is the cell's visit rank in a DFS from
        // the property roots through the next-state functions, so cells that drive each other
        // sit together whatever their file order.
        // Lever plan P6 — the rank is also computed for an all-1-bit-state design (AIGER), where
        // it orders the Squarer's relation: an AIG writer lays latches out in no significance
        // order, and the squaring closure of a 128-bit counter read in that order grew to 16.8 M
        // nodes by its 24th step while the same closure in carry-chain order stays under 0.4 M
        // through all 128 (`cucnt128ro`, measured 2026-10-12). The engine's own order is not
        // changed by this (lever C measured as a per-shape trade on the LIVE set).
        let one_bit_states = leaf_specs
            .iter()
            .filter(|(nid, _, is_state, _)| *is_state && is_kept(*nid))
            .all(|(_, _, _, w)| *w == 1);
        let rank: HashMap<Nid, usize> = if order == VarOrder::Circuit || one_bit_states {
            circuit_visit_rank(file)
        } else {
            HashMap::new()
        };
        let slots: Vec<Vec<usize>> = if order != VarOrder::CellMajor {
            let mut keyed: Vec<(u32, usize, usize, usize)> = Vec::new(); // (key, rank, cell, bit)
            for (ci, (nid, w)) in kept_specs.iter().enumerate() {
                let orig = bit_index.and_then(|m| m.get(nid));
                let r = match order {
                    VarOrder::Circuit => rank.get(nid).copied().unwrap_or(usize::MAX / 2 + ci),
                    _ => ci,
                };
                for k in 0..*w {
                    let key = orig.and_then(|v| v.get(k).copied()).unwrap_or(k as u32);
                    keyed.push((key, r, ci, k));
                }
            }
            keyed.sort_by_key(|(key, r, ci, k)| (*key, *r, *ci, *k));
            let mut s: Vec<Vec<usize>> = kept_widths.iter().map(|w| vec![0usize; *w]).collect();
            for (p, (_, _, ci, k)) in keyed.into_iter().enumerate() {
                s[ci][k] = p;
            }
            s
        } else {
            let mut p = 0usize;
            kept_widths
                .iter()
                .map(|w| {
                    let v: Vec<usize> = (p..p + *w).collect();
                    p += *w;
                    v
                })
                .collect()
        };
        // mununu#642 — `MUNUNU_BDD_ORDER_DEBUG`: the variable order as built, one line per kept
        // cell (name, kind, width, the original indices of a narrowed cell's bits, the BDD
        // positions), then the bit-interaction reading of the design. The instrument the #642
        // root cause needed; the earlier documented knob of this name never existed.
        if crate::adapter::env_var::read("MUNUNU_BDD_ORDER_DEBUG").is_some() {
            let mut ki = 0usize;
            for (nid, symbol, is_state, width) in &leaf_specs {
                if !is_kept(*nid) {
                    continue;
                }
                let orig = match bit_index.and_then(|m| m.get(nid)) {
                    Some(v) => format!("orig_bits={v:?}"),
                    None => format!("orig_bits=0..{width}"),
                };
                eprintln!(
                    "[mununu#642] order: cell `{symbol}` {} width={width} {orig} positions={:?}",
                    if *is_state { "state" } else { "input" },
                    slots[ki]
                );
                ki += 1;
            }
            let v = crate::adapter::btor2::bit_interaction::order_verdict(file);
            eprintln!(
                "[mununu#642] order: {} ({} bits, {} edges, mean_degree={:.2}, aligned={:.2}, \
                 cross_cell={:.2}, selector={:.2}; {} kept cells)",
                v.recommends(),
                v.bits,
                v.edges,
                v.mean_degree,
                v.aligned_fraction,
                v.cross_cell_fraction,
                v.selector_fraction,
                kept_specs.len()
            );
        }
        let mut kept_ix = 0usize;
        for (nid, symbol, is_state, width) in leaf_specs {
            if is_kept(nid) {
                let pos = &slots[kept_ix];
                kept_ix += 1;
                let vars: BitVec = pos.iter().map(|&i| all_vars[i].clone()).collect();
                let varnos: Vec<VarNo> = pos.iter().map(|&i| var_base + i as VarNo).collect();
                debug_assert_eq!(vars.len(), width as usize);
                env.insert(nid, vars.clone());
                cells.push(Cell {
                    symbol,
                    is_state,
                    vars,
                    varnos,
                    circuit_rank: rank.get(&nid).copied(),
                });
            } else {
                // Pinned: constant 0, zero BDD variables. `walk_design` resolves the leaf to
                // this constant; downstream ops over it fold to constants (kept BDDs stay in
                // the cone frame). Not pushed to `cells`.
                env.insert(nid, vec![ff.clone(); width as usize]);
            }
        }

        let mut blaster = BddBitBlaster {
            _manager: manager,
            declared_vars: std::sync::atomic::AtomicU32::new(total_bits),
            report_levels: crate::adapter::env_var::read("MUNUNU_REPORT_BDD_LEVELS").is_some(),
            validate_levels_flag: crate::adapter::env_var::read("MUNUNU_VALIDATE_BDD_LEVELS")
                .is_some(),
            constraint_bdd: tt.clone(), // real value computed after walk_design (Pass 5)
            tt,
            ff,
            env,
            cells,
            next_funcs: HashMap::new(),
            named_signals: HashMap::new(),
            node_budget,
            arena_nodes,
        };

        // Passes 2–5 do all the BDD allocation. A cone that does not compress can EXHAUST the fixed
        // OxiDD arena inside a SINGLE wide op — before the between-op node-budget guard runs — which
        // OxiDD surfaces as an allocation `.unwrap()` panic. Catch it and abstain GRACEFULLY (→ cube
        // / `--engine explicit`) instead of crashing the process: this half-built blaster owns its
        // manager and is dropped on the unwind (single-threaded apply, so the RAII lock guard is
        // released during unwinding), so there is no shared/global state to corrupt.
        // mununu#698 — the model reaching this point has been through in-memory rewrites (enum
        // re-encode, bit-cone narrowing, input lifting) that build a `Btor2File` without the
        // parser. A width disagreement between an operator and its operands used to surface as an
        // index-out-of-bounds panic inside a bitwise arm, which the `catch_unwind` below reports
        // as ARENA exhaustion — the wrong budget, and a knob that cannot help. Check first and
        // abstain with the real reason; a malformed model is never something a retry fixes.
        if let Err(e) = crate::adapter::btor2::parser::check_sorts(file) {
            return Err(crate::adapter::owner::mununu_defect(&format!(
                "exact bit-blaster: the prepared model is ill-sorted ({e}), an internal rewrite \
                 defect and not a property of the design, so the engine abstained"
            )));
        }
        let build_passes =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
                // Pass 2 — walk the node DAG, evaluating every Const/Op into a BitVec.
                walk_design(file, &mut blaster).map_err(|e| match e {
                    WalkError::NonBitvecSort(nid) => {
                        format!("NID {nid}: non-bitvec sort in the transition cone")
                    }
                    WalkError::Unevaluated(nid) => format!("NID {nid}: operand unevaluated"),
                    WalkError::Backend(msg) => msg,
                })?;

                // Pass 3 — collect the per-register next-state functions, keyed by the state's
                // symbol. AR-S1 / #242 drift guard: these names come from the SAME `leaf_cells`
                // enumeration as Pass 1, so `next_funcs.get(&cell.symbol)` in `exact_model()`
                // cannot miss and silently freeze a register at its init value (the #242
                // soundness bug: a false `EF`-VIOLATED / vacuous `AG AF`-HOLDS). Pinned
                // (out-of-cone) registers are SKIPPED — they are constants and must not transition.
                let nid_symbol: HashMap<Nid, String> = leaf_cells
                    .iter()
                    .filter(|c| c.is_state)
                    .map(|c| (c.nid, c.name.clone()))
                    .collect();
                for line in &file.lines {
                    if let Node::Next { state, value, .. } = &line.node {
                        if !is_kept(*state) {
                            continue; // pinned register — stays constant, no next-state function
                        }
                        let Some(sym) = nid_symbol.get(state) else {
                            continue;
                        };
                        let next = blaster.resolve(*value)?;
                        blaster.next_funcs.insert(sym.clone(), next);
                    }
                }

                // Pass 4 — named combinational signals (module outputs / named wires), so a predicate
                // can bind to a non-register signal (`depth_o`, `gnt_o`). Its BDD is already in `env`
                // (walk_design); the atom's cone still seeds via the output's terminal fan-in.
                for line in &file.lines {
                    match &line.node {
                        Node::Output {
                            symbol: Some(s),
                            signal,
                        } => {
                            if let Some(bits) = blaster.env.get(&signal.nid()) {
                                blaster
                                    .named_signals
                                    .entry(s.clone())
                                    .or_insert_with(|| bits.clone());
                            }
                        }
                        Node::Op {
                            symbol: Some(s), ..
                        } => {
                            if let Some(bits) = blaster.env.get(&line.nid) {
                                blaster
                                    .named_signals
                                    .entry(s.clone())
                                    .or_insert_with(|| bits.clone());
                            }
                        }
                        _ => {}
                    }
                }

                // Pass 5 — the `constraint` (assume) conjunction: AND every `constraint`
                // line's 1-bit signal into `constraint_bdd` (a function of the state +
                // input vars). The exact model injects it into the modal pre-image so a
                // `constraint` design is checked over constraint-respecting runs, not
                // over-approximated. An out-of-cone (pinned) constraint signal folds to a
                // constant, which is correct (the cone keeps every constraint-coupled leaf).
                for line in &file.lines {
                    if let Node::Constraint { signal } = &line.node {
                        let bits = blaster.resolve(*signal)?;
                        let c = bits.into_iter().next().ok_or_else(|| {
                            "exact bit-blaster: a `constraint` signal has zero width".to_string()
                        })?;
                        blaster.constraint_bdd = oom(blaster.constraint_bdd.and(&c))?;
                    }
                }
                Ok(())
            }));
        match build_passes {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                return Err(format!(
                    "exact bit-blaster: BDD arena exhausted during build (a wide op overran \
                     the node budget in one apply) — abstained on the NODE budget; the cone \
                     does not compress to a tractable BDD; raise MUNUNU_BDD_ARENA_NODES, \
                     {OTHER_ENGINE_REMEDY}"
                ));
            }
        }

        Ok(blaster)
    }

    /// The BDD bit-vector for a predicate operand: a state/input register ([`register_bits`])
    /// or, failing that, a named combinational signal (module output / wire). `None` if neither
    /// names it.
    fn signal_bits(&self, name: &str) -> Option<&BitVec> {
        self.register_bits(name)
            .or_else(|| self.named_signals.get(name))
    }

    /// Symbolically compute one clock step and restrict it to a concrete
    /// assignment: the BDD counterpart of
    /// [`simulate_one_step`](super::bit_blast::simulate_one_step). Returns each
    /// register symbol (that has a `Next` line) mapped to its next value.
    ///
    /// `assignment` maps every register + input symbol to its current value.
    /// Symbols absent from the map default to `0` (the `setundef -zero`
    /// discipline the concrete oracle also follows).
    pub fn eval_step(
        &self,
        assignment: &HashMap<String, u128>,
    ) -> Result<HashMap<String, u128>, String> {
        let minterm = self.minterm_for(assignment)?;
        self.next_funcs
            .iter()
            .map(|(sym, bits)| Ok((sym.clone(), self.value_of(bits, &minterm)?)))
            .collect()
    }

    /// The full-assignment minterm over every register + input bit.
    fn minterm_for(&self, assignment: &HashMap<String, u128>) -> Result<BDDFunction, String> {
        let mut mt = self.tt.clone();
        for cell in &self.cells {
            let v = assignment.get(&cell.symbol).copied().unwrap_or(0);
            for (b, var) in cell.vars.iter().enumerate() {
                let lit = if (v >> b) & 1 == 1 {
                    var.clone()
                } else {
                    oom(var.not())?
                };
                mt = oom(mt.and(&lit))?;
            }
        }
        Ok(mt)
    }

    /// Read a bit-vector of BDDs at a full assignment: bit `b` is set iff the
    /// minterm implies `bits[b]` (`mt ⊑ f ⟺ mt ∧ f == mt`).
    fn value_of(&self, bits: &[BDDFunction], minterm: &BDDFunction) -> Result<u128, String> {
        let mut val = 0u128;
        for (b, f) in bits.iter().enumerate() {
            if oom(minterm.and(f))? == *minterm {
                val |= 1u128 << b;
            }
        }
        Ok(val)
    }

    /// Resolve an operand to its BDD vector, applying the BTOR2 negative-NID
    /// bitwise-NOT shorthand (mirrors the concrete `read_operand`).
    fn resolve(&self, op: Operand) -> Result<BitVec, String> {
        let v = self
            .env
            .get(&op.nid())
            .ok_or_else(|| format!("operand {} unevaluated", op.nid()))?;
        if op.is_negated() {
            v.iter()
                .map(|b| oom(b.not()))
                .collect::<Result<BitVec, String>>()
        } else {
            Ok(v.clone())
        }
    }

    // ---- Boolean gadgets (each mirrors a concrete `eval_op` arm) ----

    fn xor(&self, a: &BDDFunction, b: &BDDFunction) -> Result<BDDFunction, String> {
        // mununu#543 — validate the OPERANDS, before the apply that may not return.
        //
        // The first version of this check ran on each op's RESULT. A consumer then armed it and
        // still got a stack overflow with ZERO violations reported, which is exactly what that
        // placement predicts: the measured crash is inside this function, so `xor` never returns
        // and a result check is unreachable on the only iteration that matters. An instrument
        // placed after the constructor can only ever observe the ops that succeeded.
        //
        // Operands are the right precondition. `apply_bin` descends by `min(flevel, glevel)`, so
        // if BOTH operands have strictly-increasing levels the descent is bounded by the level
        // count and terminates. Therefore:
        //   * a violation here means we built a malformed node in an EARLIER op — this names the
        //     op that received it, and the producer is one step back;
        //   * operands that validate and STILL overflow means the malformation is created inside
        //     OxiDD's own `reduce`, which is a dependency defect and a far larger finding.
        // So this is both the detector and the discriminator between those two.
        if self.validate_levels_flag {
            self.validate_levels(a, "xor operand a")?;
            self.validate_levels(b, "xor operand b")?;
        }
        // (a ∧ ¬b) ∨ (¬a ∧ b) — kept crate-portable (oxidd exposes `.and/.or/.not`).
        // Every apply is `oom(...)?` so an arena-exhausting op ABSTAINS (Err) rather
        // than `.unwrap()`-panicking / SIGABRT-ing on the exhausted-manager drop.
        let lhs = oom(a.and(&oom(b.not())?))?;
        let rhs = oom(oom(a.not())?.and(b))?;
        oom(lhs.or(&rhs))
    }

    /// Build a `width`-bit result one bit at a time, checking the node budget after
    /// each bit so a wide per-bit op (bitwise AND/OR/…) ABSTAINS at the budget with
    /// arena headroom intact (mununu#462) instead of growing the shared BDD arena to
    /// exhaustion mid-collect — where the exhausted-manager drop would SIGABRT.
    fn map_bits_checked(
        &self,
        width: u32,
        mut f: impl FnMut(usize) -> Result<BDDFunction, String>,
    ) -> Result<BitVec, String> {
        let mut out = BitVec::with_capacity(width as usize);
        for i in 0..width as usize {
            out.push(f(i)?);
            self.check_node_budget()?;
        }
        Ok(out)
    }

    /// Ripple-carry adder over `width` bits: returns `(sum, carry_out)`.
    /// Missing high bits of either operand read as `0`. Each bit checks the node
    /// budget (mirrors `Op::Ite`): the whole width builds inside one `eval_op`, so
    /// the between-op guard cannot fire mid-loop; the per-bit check bounds growth to
    /// a single adder stage, so a wide add ABSTAINS at the budget with arena
    /// headroom intact instead of exhausting the manager (mununu#462).
    fn add_bits(
        &self,
        a: &[BDDFunction],
        b: &[BDDFunction],
        cin: BDDFunction,
        width: u32,
    ) -> Result<(BitVec, BDDFunction), String> {
        let mut carry = cin;
        let mut sum = Vec::with_capacity(width as usize);
        for i in 0..width as usize {
            let ai = a.get(i).cloned().unwrap_or_else(|| self.ff.clone());
            let bi = b.get(i).cloned().unwrap_or_else(|| self.ff.clone());
            // mununu#543 — operands BEFORE the applies. `xor` validates its own two operands;
            // the carry chain below uses raw oxidd calls, so its operands are checked here.
            if self.validate_levels_flag {
                self.validate_levels(&ai, "add_bits operand a")?;
                self.validate_levels(&bi, "add_bits operand b")?;
                self.validate_levels(&carry, "add_bits carry-in")?;
            }
            let axb = self.xor(&ai, &bi)?;
            // mununu#543 — `axb` and the carry chain's two intermediates are operands of applies
            // that do NOT go through `xor`'s own operand check, because the carry line uses raw
            // oxidd calls. The consumer spotted that gap in the previous version: operands were
            // only PARTLY validated, so an overflow with zero violations stayed ambiguous between
            // "malformed node entering an unchecked apply" and "malformation created inside
            // OxiDD's reduce". The chain is split here so EVERY apply has all of its operands
            // validated immediately before it, which makes the next capture decisive either way.
            if self.validate_levels_flag {
                self.validate_levels(&axb, "add_bits axb (carry-chain operand)")?;
            }
            let s = self.xor(&axb, &carry)?;
            // carry' = (ai ∧ bi) ∨ (carry ∧ (ai ⊕ bi))
            let ab = oom(ai.and(&bi))?;
            let c_axb = oom(carry.and(&axb))?;
            if self.validate_levels_flag {
                self.validate_levels(&ab, "add_bits ai&bi (or operand)")?;
                self.validate_levels(&c_axb, "add_bits carry&axb (or operand)")?;
            }
            let c = oom(ab.or(&c_axb))?;
            // The results are checked too, so the LAST bit's outputs — which never become another
            // op's operands — are covered as well.
            if self.validate_levels_flag {
                self.validate_levels(&s, "add_bits sum bit")?;
                self.validate_levels(&c, "add_bits carry")?;
            }
            sum.push(s);
            carry = c;
            self.check_node_budget()?;
        }
        Ok((sum, carry))
    }

    /// Barrel shifter: shift `a` by the VARIABLE amount `s` (a `width`-bit BitVec).
    /// `left` ⇒ shift left (fill 0); else shift right, filling with 0 (logical) or the sign bit
    /// `a[width-1]` (`arith`). log-depth: stage `k` conditionally shifts by `2^k` on `s[k]`.
    /// A shift ≥ width falls out to the fill (the `sh < w`/`j+sh` bounds handle it).
    fn barrel_shift(
        &self,
        a: &[BDDFunction],
        s: &[BDDFunction],
        width: u32,
        left: bool,
        arith: bool,
    ) -> Result<BitVec, String> {
        let w = width as usize;
        let sign = if arith {
            a.get(w.wrapping_sub(1))
                .cloned()
                .unwrap_or_else(|| self.ff.clone())
        } else {
            self.ff.clone()
        };
        let mut cur: BitVec = (0..w)
            .map(|i| a.get(i).cloned().unwrap_or_else(|| self.ff.clone()))
            .collect();
        for (k, sk) in s.iter().enumerate() {
            let sh = 1usize.checked_shl(k as u32).unwrap_or(usize::MAX); // 2^k, saturating
            let nsk = oom(sk.not())?;
            cur = (0..w)
                .map(|j| -> Result<BDDFunction, String> {
                    // The bit selected when s[k] is set (shift by 2^k this stage).
                    let shifted = if left {
                        // left: result[j] = (j ≥ 2^k) ? cur[j − 2^k] : 0
                        if sh <= j {
                            cur[j - sh].clone()
                        } else {
                            self.ff.clone()
                        }
                    } else {
                        // right: result[j] = (j + 2^k < w) ? cur[j + 2^k] : fill
                        if sh < w && j + sh < w {
                            cur[j + sh].clone()
                        } else {
                            sign.clone()
                        }
                    };
                    // result[j] = s[k] ? shifted : cur[j]
                    oom(oom(sk.and(&shifted))?.or(&oom(nsk.and(&cur[j]))?))
                })
                .collect::<Result<BitVec, String>>()?;
            self.check_node_budget()?;
        }
        Ok(cur)
    }

    /// OR-reduce a bit-vector to a single BDD (`|x`). Budget-checked per bit so a
    /// wide reduction ABSTAINS at the budget rather than exhausting the arena.
    fn or_reduce(&self, bits: &[BDDFunction]) -> Result<BDDFunction, String> {
        let mut acc = self.ff.clone();
        for b in bits {
            acc = oom(acc.or(b))?;
            self.check_node_budget()?;
        }
        Ok(acc)
    }

    /// AND-reduce a bit-vector to a single BDD (`&x`). Budget-checked per bit.
    fn and_reduce(&self, bits: &[BDDFunction]) -> Result<BDDFunction, String> {
        let mut acc = self.tt.clone();
        for b in bits {
            acc = oom(acc.and(b))?;
            self.check_node_budget()?;
        }
        Ok(acc)
    }

    /// XOR-reduce a bit-vector to a single BDD (`^x`). Budget-checked per bit.
    fn xor_reduce(&self, bits: &[BDDFunction]) -> Result<BDDFunction, String> {
        let mut acc = self.ff.clone();
        for b in bits {
            acc = self.xor(&acc, b)?;
            self.check_node_budget()?;
        }
        Ok(acc)
    }

    /// Structural bit-equality: AND of per-bit XNOR. Returns a 1-bit vector.
    /// Budget-checked per bit (mununu#462): a wide equality over a large state cone
    /// is the AND-reduction that blows the arena, so it ABSTAINS at the budget with
    /// arena headroom intact instead of `.unwrap()`-panicking on OxiDD OutOfMemory.
    fn eq_bits(&self, a: &[BDDFunction], b: &[BDDFunction]) -> Result<BitVec, String> {
        let n = a.len().max(b.len());
        let mut acc = self.tt.clone();
        for i in 0..n {
            let ai = a.get(i).cloned().unwrap_or_else(|| self.ff.clone());
            let bi = b.get(i).cloned().unwrap_or_else(|| self.ff.clone());
            let xnor = oom(self.xor(&ai, &bi)?.not())?;
            acc = oom(acc.and(&xnor))?;
            self.check_node_budget()?;
        }
        Ok(vec![acc])
    }

    /// Unsigned `a >= b`: the carry-out of `a + ¬b + 1` (borrow-free subtract).
    fn uge(&self, a: &[BDDFunction], b: &[BDDFunction], width: u32) -> Result<BDDFunction, String> {
        let not_b: BitVec = (0..width as usize)
            .map(|i| oom(b.get(i).cloned().unwrap_or_else(|| self.ff.clone()).not()))
            .collect::<Result<BitVec, String>>()?;
        let (_, cout) = self.add_bits(a, &not_b, self.tt.clone(), width)?;
        Ok(cout)
    }

    /// Signed (two's-complement) `a < b`: if the signs differ, the negative operand (MSB set)
    /// is the smaller; if the signs match, unsigned `<` decides. `slt = (a_msb ⊕ b_msb) ? a_msb
    /// : (a <u b)`, with `a <u b = ¬(a ≥u b)`.
    fn slt(&self, a: &[BDDFunction], b: &[BDDFunction], width: u32) -> Result<BDDFunction, String> {
        let w = width as usize;
        let amsb = a.get(w - 1).cloned().unwrap_or_else(|| self.ff.clone());
        let bmsb = b.get(w - 1).cloned().unwrap_or_else(|| self.ff.clone());
        let signs_differ = self.xor(&amsb, &bmsb)?;
        let ult = oom(self.uge(a, b, width)?.not())?; // a <u b
        // signs_differ ? amsb : ult
        oom(oom(signs_differ.and(&amsb))?.or(&oom(oom(signs_differ.not())?.and(&ult))?))
    }

    // ---- R-F5.3b: predicate BDDs over the register-bit variables ----

    /// The BDD variable vector for a register/input symbol, LSB-first, or
    /// `None` if the symbol names no cell.
    pub fn register_bits(&self, name: &str) -> Option<&BitVec> {
        self.cells
            .iter()
            .find(|c| c.symbol == name)
            .map(|c| &c.vars)
    }

    /// Zero-extend a bit-vector to `width` bits (high bits become `⊥`).
    fn zero_extend(&self, bits: &[BDDFunction], width: usize) -> BitVec {
        (0..width)
            .map(|i| bits.get(i).cloned().unwrap_or_else(|| self.ff.clone()))
            .collect()
    }

    /// A constant bit-vector of `value` at `width` bits, LSB-first.
    fn const_bits(&self, value: u128, width: usize) -> BitVec {
        (0..width)
            .map(|b| {
                if b < 128 && (value >> b) & 1 == 1 {
                    self.tt.clone()
                } else {
                    self.ff.clone()
                }
            })
            .collect()
    }

    /// An unsigned comparison of two equal-width bit-vectors, as a 1-bit BDD.
    /// Mirrors [`crate::adapter::btor2::predicate_expr`]'s `cmp_apply` (unsigned).
    fn cmp_bits(
        &self,
        a: &[BDDFunction],
        op: CmpOp,
        b: &[BDDFunction],
        width: u32,
    ) -> Result<BDDFunction, String> {
        Ok(match op {
            CmpOp::Eq => self.eq_bits(a, b)?.swap_remove(0),
            CmpOp::Ne => oom(self.eq_bits(a, b)?.swap_remove(0).not())?,
            CmpOp::Ge => self.uge(a, b, width)?,
            CmpOp::Lt => oom(self.uge(a, b, width)?.not())?,
            CmpOp::Le => self.uge(b, a, width)?, // a ≤ b ⟺ b ≥ a
            CmpOp::Gt => oom(self.uge(b, a, width)?.not())?, // a > b ⟺ ¬(b ≥ a)
        })
    }

    /// R-F5.3b — compile a [`PredicateExpr`] into a single BDD over the
    /// present-state register-bit variables: the characteristic function of the
    /// set of concrete register valuations that satisfy the predicate.
    ///
    /// This is the bridge from the register-bit BDDs (R-F5.3a) to predicate
    /// cubes: each predicate `P_i` becomes one BDD `⟦P_i⟧(x)` over the leaf
    /// vars, so a cube (an assignment to the `|P|` predicates) is the
    /// conjunction of the `⟦P_i⟧` / `¬⟦P_i⟧`. R-F5.3c then builds the abstract
    /// may/must relation from these + the bit-blasted next-state functions.
    ///
    /// Comparisons are **unsigned** and evaluated at a common width (operands
    /// zero-extended), so the BDD matches [`PredicateExpr::eval`]'s `u128`
    /// semantics bit-for-bit — including when a literal exceeds the register
    /// width. `And`/`Or`/`Not` map to the BDD boolean ops.
    pub fn predicate_bdd(&self, expr: &PredicateExpr) -> Result<BDDFunction, String> {
        // mununu#1121 — name what the predicate may bind to: the register and input cells and
        // the named combinational signals (every one when few, the nearest when many).
        let unknown = |r: &str| {
            format!(
                "predicate references unknown register/signal `{r}` (the design's registers and named signals: {})",
                crate::adapter::candidate_list(
                    r,
                    self.cells
                        .iter()
                        .map(|c| c.symbol.as_str())
                        .chain(self.named_signals.keys().map(String::as_str)),
                )
            )
        };
        match expr {
            PredicateExpr::Cmp {
                register,
                op,
                value,
            } => {
                let reg = self
                    .signal_bits(register)
                    .ok_or_else(|| unknown(register))?;
                // Compare at max(reg width, 64) so a u64 literal wider than the
                // register keeps its high bits (reg's zero-extend to those bits
                // is `0`, matching `eval`'s unmasked u128 comparison).
                let w = reg.len().max(64);
                let a = self.zero_extend(reg, w);
                let b = self.const_bits(*value as u128, w);
                self.cmp_bits(&a, *op, &b, w as u32)
            }
            PredicateExpr::CmpReg { lhs, op, rhs } => {
                let l = self.signal_bits(lhs).ok_or_else(|| unknown(lhs))?;
                let r = self.signal_bits(rhs).ok_or_else(|| unknown(rhs))?;
                let w = l.len().max(r.len());
                let a = self.zero_extend(l, w);
                let b = self.zero_extend(r, w);
                self.cmp_bits(&a, *op, &b, w as u32)
            }
            PredicateExpr::CmpRegAddend {
                lhs,
                op,
                rhs,
                addend,
                width: _,
            } => {
                let l = self.signal_bits(lhs).ok_or_else(|| unknown(lhs))?;
                let r = self.signal_bits(rhs).ok_or_else(|| unknown(rhs))?;
                // sum = (rhs + addend) mod 2^(rhs width) — wraps exactly as the
                // RTL `+` (the `bvadd` in `build_constraint`; the `width` field
                // is `eval`'s modulus and equals the rhs register width here).
                let rw = r.len();
                let addend_bits = self.const_bits(*addend as u128, rw);
                let (sum, _) = self.add_bits(r, &addend_bits, self.ff.clone(), rw as u32)?;
                let w = l.len().max(rw);
                let a = self.zero_extend(l, w);
                let b = self.zero_extend(&sum, w);
                self.cmp_bits(&a, *op, &b, w as u32)
            }
            PredicateExpr::And(a, b) => oom(self.predicate_bdd(a)?.and(&self.predicate_bdd(b)?)),
            PredicateExpr::Or(a, b) => oom(self.predicate_bdd(a)?.or(&self.predicate_bdd(b)?)),
            PredicateExpr::Not(a) => oom(self.predicate_bdd(a)?.not()),
            PredicateExpr::Select { .. } => Err(crate::adapter::owner::mununu_limitation(
                "exact-symbolic ROBDD cannot bit-blast an array-content (Select) predicate, so the \
                 exact engine abstains on it",
                Some(
                    "the predicate-cube engine decides array-content atoms through SMT \
                     (`--engine symbolic` on `sv verify-auto` or `sv cegar`)",
                ),
            )),
        }
    }

    /// Evaluate a predicate BDD (over the register vars) at a concrete register
    /// assignment: `true` iff the assignment's minterm implies the BDD. The
    /// differential counterpart of [`PredicateExpr::eval`].
    pub fn eval_predicate_at(
        &self,
        bdd: &BDDFunction,
        assignment: &HashMap<String, u128>,
    ) -> Result<bool, String> {
        let mt = self.minterm_for(assignment)?;
        Ok(oom(mt.and(bdd))? == mt)
    }

    // ---- R-F5.3c: the abstract may relation over predicate cubes ----

    /// R-F5.3c — build the abstract **may** transition relation over predicate
    /// cubes, symbolically, without the `O(2^2|P|)` SMT the explicit path uses.
    ///
    /// Given predicates `P_0..P_{k-1}`, this returns an [`AbstractRelation`]
    /// whose `R_may` is a BDD over `2k` fresh predicate variables — `p_i`
    /// (present cube) and `p'_i` (next cube) — such that cube `c → c'` is a
    /// may-edge iff *some* concrete state in `c` can, under *some* input, step
    /// to a concrete state in `c'`:
    ///
    /// ```text
    /// A(x, p)      = ⋀_i (p_i  ⟺ ⟦P_i⟧(x))
    /// A'(x, i, p') = ⋀_i (p'_i ⟺ ⟦P_i⟧(next(x, i)))
    /// R_may(p, p') = ∃ (x ∪ i). A(x, p) ∧ A'(x, i, p')
    /// ```
    ///
    /// `⟦P_i⟧(next(x, i))` is the R-F5.3b predicate BDD with every register bit
    /// substituted by that register's bit-blasted next-state function (held
    /// registers keep their present var; inputs stay free and are quantified
    /// out). The whole relation is one `substitute` + one `apply_exists` per
    /// predicate — construction cost, not per-cube-pair SMT.
    pub fn abstract_may_relation(
        &self,
        predicates: &[PredicateExpr],
    ) -> Result<AbstractRelation, String> {
        self.abstract_relation(predicates, None)
    }

    /// R-F5.3c/d — build the abstract may (and optionally must) transition
    /// relation over predicate cubes, symbolically. `R_may` is always computed;
    /// `R_must` is computed iff `must` is `Some`.
    ///
    /// With `A(x,p) = ⋀_i (p_i ⟺ ⟦P_i⟧(x))` and
    /// `A'(x,i,p') = ⋀_i (p'_i ⟺ ⟦P_i⟧(next(x,i)))`:
    ///
    /// ```text
    /// R_may(p, p')  = ∃ (x ∪ i). A ∧ A'                         (some x, some i)
    /// R_must_∀∃     = ∀ x. ( A(x,p) → ∃ i. A'(x,i,p') )         (every x, some i)
    /// R_must_∀∀     = ∀ (x ∪ i). ( A(x,p) → A'(x,i,p') )        (every x, every i)
    /// ```
    ///
    /// The `∀∃` form is the canonical KMTS must-edge (Bruns–Godefroid; the
    /// explicit path's [`MustEdgeInference::SmtPerTargetStandard`]); `∀∀` is
    /// the stricter deterministic-into-target form ([`MustEdgeInference::SmtPerTarget`]).
    /// `⟦P_i⟧(next(x,i))` is the R-F5.3b predicate BDD with every register bit
    /// substituted by that register's bit-blasted next-state function.
    ///
    /// [`MustEdgeInference::SmtPerTargetStandard`]: super::kmts_lift::MustEdgeInference::SmtPerTargetStandard
    /// [`MustEdgeInference::SmtPerTarget`]: super::kmts_lift::MustEdgeInference::SmtPerTarget
    pub fn abstract_relation(
        &self,
        predicates: &[PredicateExpr],
        must: Option<MustSemantics>,
    ) -> Result<AbstractRelation, String> {
        let pred_bdds = predicates
            .iter()
            .map(|e| self.predicate_bdd(e))
            .collect::<Result<Vec<_>, _>>()?;
        self.abstract_relation_impl(&pred_bdds, must, None)
    }

    /// P2.5-F — build the abstract relation as a TWO-PLAYER game: `controllable` names the controller's
    /// input signals (the rest are the environment's). The result additionally carries the concrete
    /// game pieces ([`GamePieces`]) so [`AbstractRelation::cpre_controllable`] can solve the 3-valued
    /// game. `Control::All` modalities still use `r_may`/`r_must`; `Control::{Controllable, Environment}`
    /// use the controllable predecessor. Requires a [`MustSemantics`] (the 3-valued steps need `r_must`).
    pub fn abstract_game(
        &self,
        predicates: &[PredicateExpr],
        must: MustSemantics,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<AbstractRelation, String> {
        let pred_bdds = predicates
            .iter()
            .map(|e| self.predicate_bdd(e))
            .collect::<Result<Vec<_>, _>>()?;
        self.abstract_relation_impl(&pred_bdds, Some(must), Some(controllable))
    }

    /// P2.5-F (game-CEGAR) — build the two-player game from PRE-BUILT predicate BDDs (over the present
    /// register vars) rather than [`PredicateExpr`]s. CEGAR's refinement predicates are the pre-image
    /// regions of existing predicates — arbitrary BDDs, not `REG op VALUE` atoms — so the loop supplies
    /// them directly here.
    pub fn abstract_game_bdd(
        &self,
        pred_bdds: &[BDDFunction],
        must: MustSemantics,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<AbstractRelation, String> {
        self.abstract_relation_impl(pred_bdds, Some(must), Some(controllable))
    }

    fn abstract_relation_impl(
        &self,
        pred_bdds: &[BDDFunction],
        must: Option<MustSemantics>,
        controllable: Option<&std::collections::HashSet<String>>,
    ) -> Result<AbstractRelation, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};

        let k = pred_bdds.len();

        // Allocate 2k fresh predicate vars at the bottom of the order: p_i then p'_i.
        //
        // mununu#542 — the two `BDDFunction::var(..).unwrap()` below are the only `unwrap`s left
        // in this function. Each allocates ONE node for a fresh variable: O(1), independent of the
        // cone, and done at entry before any wide operation has grown the arena. They also sit
        // inside `with_manager_exclusive`, whose closure returns a tuple rather than a `Result`, so
        // propagating would mean restructuring the allocation for a case that cannot realistically
        // arise. Every cone-sized operation below propagates via `oom`.
        // mununu#543 — these `2k` predicate variables are a DELIBERATE post-build addition, so
        // account for them. `check_node_budget`'s drift check then catches only UNACCOUNTED growth,
        // which is the case that would invalidate `apply_bin`'s per-level depth bound. Without
        // this the check fires on legitimate refinement (measured: 3 → 7 vars with 2 predicates).
        self.declared_vars
            .fetch_add(2 * k as u32, std::sync::atomic::Ordering::Relaxed);
        let (present, next, present_varnos) =
            self._manager
                .with_manager_exclusive(|m| -> Result<_, String> {
                    let range = m.add_vars(2 * k as VarNo);
                    let present = (0..k)
                        .map(|i| oom(BDDFunction::var(m, range.start + i as VarNo)))
                        .collect::<Result<Vec<BDDFunction>, String>>()?;
                    let next = (0..k)
                        .map(|i| oom(BDDFunction::var(m, range.start + (k + i) as VarNo)))
                        .collect::<Result<Vec<BDDFunction>, String>>()?;
                    let present_varnos: Vec<VarNo> =
                        (0..k as VarNo).map(|i| range.start + i).collect();
                    Ok((present, next, present_varnos))
                })?;
        // The cube of next predicate vars (to quantify out in a preimage).
        let mut next_cube = self.tt.clone();
        for v in &next {
            next_cube = oom(next_cube.and(v))?;
        }

        // The present→next substitution: each register bit var ↦ its
        // bit-blasted next-state function. Registers without a `Next` line
        // (held) and inputs are absent ⇒ left free (identity), which is the
        // correct next value for a held register and keeps inputs quantifiable.
        let mut sub_vars: Vec<VarNo> = Vec::new();
        let mut sub_repl: Vec<BDDFunction> = Vec::new();
        for cell in &self.cells {
            if !cell.is_state {
                continue;
            }
            if let Some(next_fn) = self.next_funcs.get(&cell.symbol) {
                for (vn, f) in cell.varnos.iter().zip(next_fn.iter()) {
                    sub_vars.push(*vn);
                    sub_repl.push(f.clone());
                }
            }
        }

        // Cubes: register vars, input vars (split controllable / environment for the two-player game),
        // and their union.
        let mut reg_cube = self.tt.clone();
        let mut input_cube = self.tt.clone();
        let mut ctrl_cube = self.tt.clone();
        let mut env_cube = self.tt.clone();
        for cell in &self.cells {
            let is_ctrl = !cell.is_state && controllable.is_some_and(|c| c.contains(&cell.symbol));
            for v in &cell.vars {
                if cell.is_state {
                    reg_cube = oom(reg_cube.and(v))?;
                } else {
                    input_cube = oom(input_cube.and(v))?;
                    if is_ctrl {
                        ctrl_cube = oom(ctrl_cube.and(v))?;
                    } else {
                        env_cube = oom(env_cube.and(v))?;
                    }
                }
            }
        }
        let xi_cube = oom(reg_cube.and(&input_cube))?;

        // A(x, p) and A'(x, i, p').
        let mut a = self.tt.clone();
        let mut a_prime = self.tt.clone();
        for (i, pred) in pred_bdds.iter().enumerate() {
            let pred = pred.clone(); // ⟦P_i⟧(x) — a pre-built predicate BDD
            let pred_next = if sub_vars.is_empty() {
                pred.clone()
            } else {
                oom(pred.substitute(&Subst::new(sub_vars.clone(), sub_repl.clone())))?
            };
            // p_i ⟺ pred  and  p'_i ⟺ pred_next  (via XNOR).
            let iff_present = oom(self.xor(&present[i], &pred)?.not())?;
            let iff_next = oom(self.xor(&next[i], &pred_next)?.not())?;
            a = oom(a.and(&iff_present))?;
            a_prime = oom(a_prime.and(&iff_next))?;
        }

        // R_may = ∃(x ∪ i). A ∧ A'   (fused relational product).
        // The widest operation in this function — the fused relational product over the whole
        // (register ∪ input) cube. mununu#542: exhausting the arena here must ABSTAIN, not panic.
        let r_may = oom(a.apply_exists(BooleanOperator::And, &a_prime, &xi_cube))?;

        // The FEASIBLE present cubes `∃x. A(x,p)` — the cubes some concrete
        // register state inhabits. Used to restrict `R_must` (below) and to scope
        // the verdict tally (R-F5.4.2) to materialisable abstract states. Kept as
        // `reg_cube` (unchanged) — the two-player GAME relation depends on this
        // exact value; the input-predicate hazard is handled by disabling `R_must`
        // on the standard path (below), not by re-scoping `feasible_present`.
        let feasible_present = oom(a.exists(&reg_cube))?;

        // SOUNDNESS (must ⊆ may fix, symbolic engine) — must-edges are DISABLED
        // (may-only, `r_must = None`) when a predicate is over an INPUT.
        //
        // An input is both a present *observable* (the predicate reads it) and the
        // transition *nondeterminism* (the ∃-input in the ∀∃ must-edge) — the same
        // conflation that makes the exact ROBDD engine refuse an input atom. Here
        // it leaves the constructed `raw` must-relation with input vars in its
        // support, so `R_must ⊄ R_may` and `box.must ⊄ box.may` trips
        // `TritBdd::from_parts` (a debug panic; a wrong verdict in release). Rather
        // than fabricate a must-edge whose semantics are ill-defined, fall back to
        // the may-only KMTS: definite HOLDS still transfers (may over-approximation
        // + safety), and a refutation lands on ⊥ — the honest "abstraction can't
        // decide", never a spurious VIOLATED. `A` depends on an input iff
        // quantifying inputs changes feasibility.
        //
        // This applies ONLY to the standard (`Control::All`) relation, where inputs
        // are demonic transition nondeterminism and box_pre trips on the dirty
        // support. The TWO-PLAYER GAME relation (`controllable.is_some()`) models
        // inputs explicitly as env/ctrl moves and *requires* `r_must` for the
        // controllable predecessor (`AbstractRelation::evaluate`); it does not go
        // through the box_pre panic, so it keeps its must-relation unchanged.
        let inputs_in_predicates = feasible_present != oom(a.exists(&xi_cube))?;
        let r_must = if inputs_in_predicates && controllable.is_none() {
            None
        } else {
            must.map(|sem| -> Result<BDDFunction, String> {
                let raw = match sem {
                    MustSemantics::ForallExists => {
                        // ∀x. ( A(x,p) → ∃i. A'(x,i,p') )
                        //
                        // mununu#542 was reported here: the `∃i` exhausted the arena and
                        // `.unwrap()` panicked, which aborts on the unwind of the exhausted
                        // manager (see `oom`) — exit 101/134 and NO report, where the engine
                        // owes an abstention.
                        let exists_i = oom(a_prime.exists(&input_cube))?;
                        let not_a = oom(a.not())?;
                        let implies = oom(not_a.or(&exists_i))?;
                        oom(implies.forall(&reg_cube))?
                    }
                    MustSemantics::ForallForall => {
                        // ∀(x ∪ i). ( A(x,p) → A'(x,i,p') )
                        let not_a = oom(a.not())?;
                        let implies = oom(not_a.or(&a_prime))?;
                        oom(implies.forall(&xi_cube))?
                    }
                };
                // A vacuously-empty (unsatisfiable) source cube yields `¬A ≡ ⊤`
                // there, so the ∀ would make it a must-edge to *every* cube —
                // breaking `R_must ⊆ R_may` (an empty cube has no may-edge).
                // Intersecting with `feasible_present` keeps must-edges leaving
                // only inhabited cubes, so `R_must ⊆ R_may` holds globally over
                // the `2^k` cube space (the R-F5.4.1 evaluator relies on it).
                oom(raw.and(&feasible_present))
            })
            .transpose()?
        };

        // P2.5-F — retain the concrete game pieces when a controllable partition was requested.
        let game = match controllable {
            Some(_) => Some(GamePieces {
                a: a.clone(),
                a_prime: a_prime.clone(),
                reg_cube: reg_cube.clone(),
                constraint: self.constraint_bdd.clone(),
                legal: oom(self.constraint_bdd.exists(&ctrl_cube))?,
                ctrl_cube,
                env_cube,
            }),
            None => None,
        };

        Ok(AbstractRelation {
            num_predicates: k,
            feasible_present,
            present,
            next,
            present_varnos,
            next_cube,
            r_may,
            r_must,
            game,
            tt: self.tt.clone(),
            ff: self.ff.clone(),
        })
    }
}

/// R-F5.3d — which under-approximating must-edge semantics to compute for the
/// abstract relation. Mirrors the explicit path's must-edge options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MustSemantics {
    /// `∀x∈c. ∃i. next(x,i)∈c'` — the canonical KMTS must-edge (every concrete
    /// state in the source cube has *some* input that lands in the target).
    /// The more permissive of the two; the sound `[]`/`<>` under-approximation.
    ForallExists,
    /// `∀x∈c. ∀i. next(x,i)∈c'` — stricter: *every* input lands in the target
    /// (deterministic into the target cube). Every `∀∀` must-edge is also a
    /// `∀∃` must-edge.
    ForallForall,
}

/// R-F5.3c/d — the abstract may + must transition relation over predicate
/// cubes, as BDDs over `2k` predicate variables. A cube is an index in
/// `0..2^k`; bit `i` of the index is the truth of predicate `P_i`.
pub struct AbstractRelation {
    num_predicates: usize,
    /// The feasible present cubes `∃x. A(x,p)` — a BDD over the present
    /// predicate vars marking the cubes inhabited by some concrete state.
    feasible_present: BDDFunction,
    /// Present-cube predicate variables `p_0..p_{k-1}`.
    present: Vec<BDDFunction>,
    /// Next-cube predicate variables `p'_0..p'_{k-1}`.
    next: Vec<BDDFunction>,
    /// Variable numbers of the present predicate vars (for the present→next
    /// rename in a preimage).
    present_varnos: Vec<VarNo>,
    /// The cube of next-cube predicate vars, to quantify out in a preimage.
    next_cube: BDDFunction,
    /// The may relation as a BDD over `(p, p')`.
    r_may: BDDFunction,
    /// The must relation over `(p, p')`, when a [`MustSemantics`] was requested.
    r_must: Option<BDDFunction>,
    /// P2.5-F — the TWO-PLAYER game pieces, present only when the relation was built for a game
    /// ([`BddBitBlaster::abstract_game`]). They carry the CONCRETE `A(x,p)` / `A'(x,i,p')` predicates
    /// and the controllable/environment input split, which the single-agent `r_may`/`r_must` (having
    /// quantified all inputs away) cannot express. The 3-valued controllable predecessor
    /// ([`Self::cpre_controllable`]) reads them.
    game: Option<GamePieces>,
    tt: BDDFunction,
    ff: BDDFunction,
}

/// P2.5-F — the concrete predicates + input partition a two-player [`AbstractRelation`] retains so the
/// controllable predecessor can quantify `∀env ∃ctrl` (which the input-quantified `r_may`/`r_must`
/// cannot). All BDDs are over the bit-blaster's concrete register + input vars and the cube vars.
struct GamePieces {
    /// `A(x, p)` — concrete state `x` is in cube `p`.
    a: BDDFunction,
    /// `A'(x, i, p')` — the successor of `x` under input `i` is in cube `p'`.
    a_prime: BDDFunction,
    /// Cube of the concrete register-bit vars (quantified for the ∀x/∃x cube abstraction).
    reg_cube: BDDFunction,
    /// Cube of the CONTROLLABLE input bits.
    ctrl_cube: BDDFunction,
    /// Cube of the ENVIRONMENT (uncontrolled) input bits.
    env_cube: BDDFunction,
    /// The `constraint` conjunction over `(x, i)`, and the environment moves the controller can
    /// answer within it, `∃ctrl. constraint`: the rule of [`ExactModel::legal_environment_moves`].
    constraint: BDDFunction,
    legal: BDDFunction,
}

impl AbstractRelation {
    /// Number of predicates `k` (so `2^k` cubes).
    pub fn num_predicates(&self) -> usize {
        self.num_predicates
    }

    /// Is cube `cube` feasible — inhabited by at least one concrete state?
    /// Infeasible cubes are never materialised as abstract states.
    pub fn is_feasible(&self, cube: usize) -> Result<bool, String> {
        let mt = self.cube_minterm(cube, &self.present)?;
        Ok(oom(mt.and(&self.feasible_present))? == mt)
    }

    /// The feasible cube indices, ascending.
    pub fn feasible_cubes(&self) -> Result<Vec<usize>, String> {
        let mut out = Vec::new();
        for c in 0..(1usize << self.num_predicates) {
            if self.is_feasible(c)? {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// The may relation BDD over the present + next predicate variables.
    pub fn may(&self) -> &BDDFunction {
        &self.r_may
    }

    /// The must relation BDD, or `None` if no [`MustSemantics`] was requested.
    pub fn must(&self) -> Option<&BDDFunction> {
        self.r_must.as_ref()
    }

    /// The complete-assignment minterm for a cube index over the given
    /// predicate variables (`vars[i]` true iff bit `i` of `cube` is set).
    fn cube_minterm(&self, cube: usize, vars: &[BDDFunction]) -> Result<BDDFunction, String> {
        let mut m = self.tt.clone();
        for (i, v) in vars.iter().enumerate() {
            let lit = if (cube >> i) & 1 == 1 {
                v.clone()
            } else {
                oom(v.not())?
            };
            m = oom(m.and(&lit))?;
        }
        Ok(m)
    }

    /// Is `present_cube → next_cube` a may-edge? (its full `(p, p')` minterm
    /// implies `R_may`).
    pub fn may_holds(&self, present_cube: usize, next_cube: usize) -> Result<bool, String> {
        self.holds(&self.r_may, present_cube, next_cube)
    }

    /// Roadmap 2, step 5 — the may-successor cubes of `present_cube`, ascending: every `c'`
    /// with `present_cube → c'` in `R_may`. Output-sensitive: `R_may` is restricted to the
    /// present cube's minterm, then the next predicate variables are split one at a time and a
    /// branch ends the moment nothing lies under it — `O(k · #targets)` applies on a BDD over
    /// `2k` variables, against the `2^k` point checks of [`Self::may_holds`] per source.
    pub fn may_targets(&self, present_cube: usize) -> Result<Vec<usize>, String> {
        let restricted = oom(self
            .cube_minterm(present_cube, &self.present)?
            .and(&self.r_may))?;
        let mut out = Vec::new();
        self.split_next(&restricted, 0, 0, &mut out)?;
        out.sort_unstable();
        Ok(out)
    }

    /// The split behind [`Self::may_targets`]: `f` is `R_may` restricted to one present cube
    /// and to the first `i` next literals of `acc`; a non-`⊥` `f` with all `k` next literals
    /// fixed is one target cube.
    fn split_next(
        &self,
        f: &BDDFunction,
        i: usize,
        acc: usize,
        out: &mut Vec<usize>,
    ) -> Result<(), String> {
        if *f == self.ff {
            return Ok(());
        }
        if i == self.num_predicates {
            out.push(acc);
            return Ok(());
        }
        let v = &self.next[i];
        self.split_next(&oom(f.and(v))?, i + 1, acc | (1 << i), out)?;
        self.split_next(&oom(f.and(&oom(v.not())?))?, i + 1, acc, out)
    }

    /// Is `present_cube → next_cube` a must-edge? Panics if no [`MustSemantics`]
    /// was requested when the relation was built.
    pub fn must_holds(&self, present_cube: usize, next_cube: usize) -> Result<bool, String> {
        let r_must = self
            .r_must
            .as_ref()
            .expect("must_holds called on a relation built without a MustSemantics");
        self.holds(r_must, present_cube, next_cube)
    }

    /// Does the `(present_cube, next_cube)` pair belong to relation `r`?
    fn holds(
        &self,
        r: &BDDFunction,
        present_cube: usize,
        next_cube: usize,
    ) -> Result<bool, String> {
        let mt = oom(self
            .cube_minterm(present_cube, &self.present)?
            .and(&self.cube_minterm(next_cube, &self.next)?))?;
        Ok(oom(mt.and(r))? == mt)
    }

    // ---- R-F5.4.1: the symbolic mu-calculus evaluator over the relation ----

    /// `⊤` / `⊥` as `TritBdd`s over the present predicate vars (built directly
    /// from the manager's constants, since we have no `SymbolicContext`).
    fn tb_top(&self) -> TritBdd {
        TritBdd::from_parts(self.tt.clone(), self.tt.clone())
    }
    fn tb_bot(&self) -> TritBdd {
        TritBdd::from_parts(self.ff.clone(), self.ff.clone())
    }

    /// Rename a present-var function to the next-var frame (for a preimage).
    fn to_next(&self, f: &BDDFunction) -> Result<BDDFunction, String> {
        oom(f.substitute(&Subst::new(self.present_varnos.clone(), self.next.clone())))
    }

    /// 3-valued box preimage of `phi` (Bruns–Godefroid): `box.must` uses
    /// `R_may`, `box.may` uses `R_must`. Mirrors [`crate::mu_calculus::symbolic`]'s
    /// `SymbolicKmts::box_pre` on this relation's own predicate-var frame.
    ///
    /// `r_may` / `r_must` are passed explicitly (rather than reading
    /// `self.r_may`) so a guarded modality can supply the guard-restricted
    /// relations from [`Self::guarded_relations`] (R-F5.5c). A bare modality
    /// passes `&self.r_may` and the relation's own `r_must`.
    fn box_pre(
        &self,
        phi: &TritBdd,
        r_may: &BDDFunction,
        r_must: &BDDFunction,
    ) -> Result<TritBdd, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        let must_next = self.to_next(phi.must())?;
        let box_must = oom(oom(r_may.apply_exists(
            BooleanOperator::And,
            &oom(must_next.not())?,
            &self.next_cube,
        ))?
        .not())?;
        let may_next = self.to_next(phi.may())?;
        let box_may = oom(oom(r_must.apply_exists(
            BooleanOperator::And,
            &oom(may_next.not())?,
            &self.next_cube,
        ))?
        .not())?;
        Ok(TritBdd::from_parts(box_must, box_may))
    }

    /// 3-valued diamond preimage of `phi`: `dia.must` uses `R_must`, `dia.may`
    /// uses `R_may`. `r_may` / `r_must` are passed explicitly for the same
    /// guard-restriction reason as [`Self::box_pre`] (R-F5.5c).
    fn diamond_pre(
        &self,
        phi: &TritBdd,
        r_may: &BDDFunction,
        r_must: &BDDFunction,
    ) -> Result<TritBdd, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        let must_next = self.to_next(phi.must())?;
        let dia_must = oom(r_must.apply_exists(BooleanOperator::And, &must_next, &self.next_cube))?;
        let may_next = self.to_next(phi.may())?;
        let dia_may = oom(r_may.apply_exists(BooleanOperator::And, &may_next, &self.next_cube))?;
        Ok(TritBdd::from_parts(dia_must, dia_may))
    }

    /// P2.5-F — the 3-valued CONTROLLABLE PREDECESSOR over the abstract game: the cubes from which the
    /// controller can force `phi`. It plays the EXACT concrete one-step game (`∀env ∃ctrl`) within each
    /// concrete state, then lifts to the cube by the may/must abstraction — the `must` (definite) region
    /// requires EVERY concrete state in the cube to be controller-winning (`∀x∈p`), the `may` (possible)
    /// region requires SOME (`∃x∈p`). When the predicates pin each concrete state (one cube per state)
    /// this reduces to the exact [`ExactModel::cpre_controllable`], so the exact engine is the
    /// differential oracle; with coarser predicates a cube where some states win and others do not is
    /// `⊥`. Sound: definite (`must`/`¬may`) verdicts transfer (Bruns–Godefroid). Requires the relation
    /// to carry [`GamePieces`] (built via [`BddBitBlaster::abstract_game`]).
    fn cpre_controllable(&self, phi: &TritBdd) -> Result<TritBdd, String> {
        let g = self
            .game
            .as_ref()
            .expect("cpre_controllable requires a game relation (abstract_game)");
        // The concrete controller-win region toward next-set `r_next` (over concrete x):
        // `∀env. legal → ∃ctrl. constraint ∧ ∃p'. A'(x, ctrl, env, p') ∧ r_next(p')` = "the
        // controller can step into r" (mununu#1537).
        let win = |r_next: &BDDFunction| -> Result<BDDFunction, String> {
            use oxidd::{BooleanFunctionQuant, BooleanOperator};
            let step = oom(g
                .a_prime
                .apply_exists(BooleanOperator::And, r_next, &self.next_cube))?;
            let reach = oom(oom(step.and(&g.constraint))?.exists(&g.ctrl_cube))?;
            oom(oom(reach.or(&oom(g.legal.not())?))?.forall(&g.env_cube))
        };
        self.lift_game_win(
            g,
            &win(&self.to_next(phi.must())?)?,
            &win(&self.to_next(phi.may())?)?,
        )
    }

    /// P2.5-F — the 3-valued ENVIRONMENT PREDECESSOR (dual of [`Self::cpre_controllable`]): the cubes
    /// from which the ENVIRONMENT can force `phi` — concrete `∃env ∀ctrl` per state, lifted by the
    /// same `∀x`/`∃x` cube abstraction.
    fn cpre_environment(&self, phi: &TritBdd) -> Result<TritBdd, String> {
        let g = self
            .game
            .as_ref()
            .expect("cpre_environment requires a game relation (abstract_game)");
        // `∃env. legal ∧ ∀ctrl. constraint → ∃p'. A'(x, ctrl, env, p') ∧ r_next(p')`.
        let win = |r_next: &BDDFunction| -> Result<BDDFunction, String> {
            use oxidd::{BooleanFunctionQuant, BooleanOperator};
            let step = oom(g
                .a_prime
                .apply_exists(BooleanOperator::And, r_next, &self.next_cube))?;
            let answered = oom(step.or(&oom(g.constraint.not())?))?;
            let forced = oom(oom(answered.forall(&g.ctrl_cube))?.and(&g.legal))?;
            oom(forced.exists(&g.env_cube))
        };
        self.lift_game_win(
            g,
            &win(&self.to_next(phi.must())?)?,
            &win(&self.to_next(phi.may())?)?,
        )
    }

    /// Lift a concrete per-state win region to the cube: `must = ∀x∈p. win_must`, `may = ∃x∈p. win_may`,
    /// both restricted to feasible cubes. Shared by both predecessors.
    fn lift_game_win(
        &self,
        g: &GamePieces,
        win_must: &BDDFunction,
        win_may: &BDDFunction,
    ) -> Result<TritBdd, String> {
        use oxidd::BooleanFunctionQuant;
        let cpre_must = oom(oom(oom(oom(g.a.not())?.or(win_must))?.forall(&g.reg_cube))?
            .and(&self.feasible_present))?;
        let cpre_may =
            oom(oom(oom(g.a.and(win_may))?.exists(&g.reg_cube))?.and(&self.feasible_present))?;
        Ok(TritBdd::from_parts(cpre_must, cpre_may))
    }

    /// R-F5.5c — the may/must relations RESTRICTED to a guard's matching
    /// transitions: `R ∧ cur_ok(x) ∧ next_ok(x')`, where `cur_ok` / `next_ok`
    /// are the `req_*` / `forb_*` state-predicate filters over the present /
    /// next predicate vars. Each guard predicate names a `P_i` in `names`; its
    /// characteristic set is the present var `present[i]` (current) or its
    /// `to_next` image (next). Mirrors [`crate::mu_calculus::symbolic`]'s
    /// `SymbolicKmts::guarded_relations` on this relation's cube frame.
    ///
    /// A required predicate absent from `names` (not part of the cube's
    /// abstraction) contributes `⊥` (no cube matches → the modal is vacuous
    /// there), exactly as the explicit `guard_matches` filter; a forbidden
    /// absent predicate is vacuously satisfied (no constraint, since `¬⊥ = ⊤`).
    ///
    /// Label / controllability / step-bounded guards are NOT handled here —
    /// they are rejected up front in [`Self::eval_node`] as out-of-fragment
    /// over a predicate cube (see
    /// [`crate::mu_calculus::cube_modality_soundness_warnings`]).
    fn guarded_relations(
        &self,
        guard: &Guard,
        names: &HashMap<&str, usize>,
        r_must: &BDDFunction,
    ) -> Result<(BDDFunction, BDDFunction), String> {
        // `present[i]` if the predicate is in the cube's set; `ff` otherwise
        // (a required-but-absent predicate makes the guard vacuous; a
        // forbidden-but-absent one is vacuously satisfied since `¬ff = tt`).
        let pred_set = |name: &str| -> BDDFunction {
            match names.get(name) {
                Some(&i) => self.present[i].clone(),
                None => self.ff.clone(),
            }
        };
        let mut c = self.tt.clone();
        for v in &guard.current.required {
            c = oom(c.and(&pred_set(v)))?;
        }
        for v in &guard.current.forbidden {
            c = oom(c.and(&oom(pred_set(v).not())?))?;
        }
        for v in &guard.next.required {
            c = oom(c.and(&self.to_next(&pred_set(v))?))?;
        }
        for v in &guard.next.forbidden {
            c = oom(c.and(&self.to_next(&oom(pred_set(v).not())?)?))?;
        }
        Ok((oom(self.r_may.and(&c))?, oom(r_must.and(&c))?))
    }

    /// R-F5.4.1 — evaluate a mu-calculus `formula` symbolically over this
    /// abstract relation, returning a `(must, may)` verdict over the present
    /// predicate cubes. `pred_names[i]` names predicate `P_i` (the atomic
    /// proposition `P_i` holds exactly on the cubes where bit `i` is set —
    /// i.e. its characteristic set is the present var `p_i`).
    ///
    /// Supports the **audited-sound fragment** the cube path evaluates:
    /// `True`/`False`, predicates, `!`/`&&`/`||`, `mu`/`nu`, bare `[]`/`<>`, and
    /// (R-F5.5c) modalities guarded by `req_cur`/`forb_cur`/`req_next`/`forb_next`
    /// state predicates (each names a `P_i` in `pred_names`; see
    /// [`Self::guarded_relations`]). A label / controllability / step-bounded
    /// modality remains an honest error — out-of-fragment over a predicate cube
    /// (see [`crate::mu_calculus::cube_modality_soundness_warnings`]). Requires a
    /// relation built *with* a [`MustSemantics`] (the modal steps read
    /// `R_must`).
    pub fn evaluate(&self, formula: &Formula, pred_names: &[String]) -> Result<TritBdd, String> {
        let r_must = self.r_must.as_ref().ok_or_else(|| {
            crate::adapter::owner::mununu_defect(
                "the symbolic cube evaluator was asked to evaluate a formula over an abstract \
                 relation built without its must relation",
            )
        })?;
        let name_to_idx: HashMap<&str, usize> = pred_names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        let mut bindings: HashMap<FormulaVarId, TritBdd> = HashMap::new();
        self.eval_node(formula, formula.root(), &name_to_idx, r_must, &mut bindings)
    }

    fn eval_node(
        &self,
        f: &Formula,
        id: crate::mu_calculus::NodeId,
        names: &HashMap<&str, usize>,
        r_must: &BDDFunction,
        bindings: &mut HashMap<FormulaVarId, TritBdd>,
    ) -> Result<TritBdd, String> {
        Ok(match f.node(id) {
            MuNode::True => self.tb_top(),
            MuNode::False => self.tb_bot(),
            MuNode::Predicate(name) => match names.get(name.as_str()) {
                // The AP's characteristic set is the present predicate var; the
                // cube valuation is definite (Sharp), so must = may = p_i.
                Some(&i) => TritBdd::from_parts(self.present[i].clone(), self.present[i].clone()),
                None => self.tb_bot(),
            },
            MuNode::Variable(v) => bindings.get(v).cloned().ok_or_else(|| {
                crate::adapter::owner::mununu_defect(&format!(
                    "formula variable #{} is unbound in the symbolic cube evaluator",
                    v.index()
                ))
            })?,
            MuNode::Not(n) => self.eval_node(f, *n, names, r_must, bindings)?.not(),
            MuNode::And(a, b) => {
                let av = self.eval_node(f, *a, names, r_must, bindings)?;
                let bv = self.eval_node(f, *b, names, r_must, bindings)?;
                av.and(&bv)
            }
            MuNode::Or(a, b) => {
                let av = self.eval_node(f, *a, names, r_must, bindings)?;
                let bv = self.eval_node(f, *b, names, r_must, bindings)?;
                av.or(&bv)
            }
            MuNode::Modal {
                kind,
                guard,
                target,
            } => {
                // P2.5-F — TWO-PLAYER: a controllability guard is dispatched to the 3-valued
                // controllable predecessor when the relation carries a game partition
                // (`abstract_game`). It must be a CONTROL-ONLY guard (no label / state-predicate /
                // step axis, which the game CPre does not yet combine with). Without a game partition
                // it stays an honest error (the plain verification cube has no player partition).
                if guard.control != Control::All {
                    let control_only = *guard
                        == Guard {
                            control: guard.control,
                            ..Guard::default()
                        };
                    if self.game.is_none() {
                        return Err(
                            "symbolic cube evaluator: controllability guards (`ctrl`) require a \
                             two-player game relation — build with `abstract_game`"
                                .into(),
                        );
                    }
                    if !control_only {
                        return Err(
                            "symbolic cube evaluator: a controllability (`ctrl`) modality must be \
                             control-only — labels / state-predicate / step guards are not yet \
                             combined with the game predecessor"
                                .into(),
                        );
                    }
                    let phi = self.eval_node(f, *target, names, r_must, bindings)?;
                    return Ok(match guard.control {
                        Control::Controllable => self.cpre_controllable(&phi)?,
                        Control::Environment => self.cpre_environment(&phi)?,
                        Control::All => unreachable!("handled by the outer branch"),
                    });
                }
                if guard.max_steps.is_some() {
                    return Err(crate::adapter::owner::mununu_limitation(
                        "symbolic cube evaluator: step-bounded modalities (`steps`) are not \
                         carried over a predicate cube",
                        Some(
                            "`--engine explicit` on `sv verify-auto` or `sv cegar` evaluates them",
                        ),
                    ));
                }
                if !guard.labels.is_empty() {
                    return Err(
                        "symbolic cube evaluator: label guards unsupported over a predicate cube \
                         (the cube carries no label structure — use `req_cur`/`req_next` state \
                         guards, or a bare `[]`/`<>`)"
                            .into(),
                    );
                }
                // R-F5.5c — the sound in-fragment guards over a cube are the
                // `req_cur`/`forb_cur`/`req_next`/`forb_next` state-predicate
                // filters. `guarded_relations` returns `(r_may, r_must)`
                // unchanged for a bare (all-empty) guard, so this path is a
                // no-op for `[]`/`<>`.
                let (gr_may, gr_must) = self.guarded_relations(guard, names, r_must)?;
                let phi = self.eval_node(f, *target, names, r_must, bindings)?;
                match kind {
                    ModalKind::Box => self.box_pre(&phi, &gr_may, &gr_must)?,
                    ModalKind::Diamond => self.diamond_pre(&phi, &gr_may, &gr_must)?,
                }
            }
            MuNode::Mu { var, body } => {
                self.fixpoint(f, *var, *body, names, r_must, bindings, false)?
            }
            MuNode::Nu { var, body } => {
                self.fixpoint(f, *var, *body, names, r_must, bindings, true)?
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fixpoint(
        &self,
        f: &Formula,
        var: FormulaVarId,
        body: crate::mu_calculus::NodeId,
        names: &HashMap<&str, usize>,
        r_must: &BDDFunction,
        bindings: &mut HashMap<FormulaVarId, TritBdd>,
        greatest: bool,
    ) -> Result<TritBdd, String> {
        let mut x = if greatest {
            self.tb_top()
        } else {
            self.tb_bot()
        };
        loop {
            bindings.insert(var, x.clone());
            let next = self.eval_node(f, body, names, r_must, bindings)?;
            if next.eq_set(&x) {
                bindings.remove(&var);
                return Ok(next);
            }
            x = next;
        }
    }

    /// The trit verdict of an evaluated formula at cube `cube`.
    pub fn verdict_at(&self, verdict: &TritBdd, cube: usize) -> Result<Trit, String> {
        let mt = self.cube_minterm(cube, &self.present)?;
        Ok(if oom(mt.and(verdict.must()))? == mt {
            Trit::True
        } else if oom(mt.and(verdict.may()))? == mt {
            Trit::Unknown
        } else {
            Trit::False
        })
    }

    /// P2.5-F — the trit verdict at the INITIAL cube(s): the abstract cubes containing a concrete
    /// initial state (`∃x. init(x) ∧ A(x,p)`). `True` iff every such cube is definite-true
    /// (`init ⊆ must`), `False` iff none is even possibly-true (`init ∩ may = ∅`), else `⊥`. Requires a
    /// game relation (which carries `A(x,p)`).
    pub fn verdict_at_init(
        &self,
        verdict: &TritBdd,
        init_state: &BDDFunction,
    ) -> Result<Trit, String> {
        use oxidd::BooleanFunctionQuant;
        let g = self
            .game
            .as_ref()
            .expect("verdict_at_init requires a game relation (abstract_game)");
        let init_cubes = oom(oom(init_state.and(&g.a))?.exists(&g.reg_cube))?;
        if init_cubes == self.ff {
            // No feasible initial cube (should not happen for a real reset).
            return Ok(Trit::Unknown);
        }
        Ok(
            if oom(init_cubes.and(&oom(verdict.must().not())?))? == self.ff {
                Trit::True
            } else if oom(init_cubes.and(verdict.may()))? == self.ff {
                Trit::False
            } else {
                Trit::Unknown
            },
        )
    }
}

// Test-only: overrides `MUNUNU_BDD_ARENA_NODES` on the current thread. The env var is
// process-global, so a test setting it would race every other test in the binary; the
// mununu#730 reproducer needs an arena a single apply can exhaust.
#[cfg(test)]
thread_local! {
    pub(crate) static ARENA_NODES_OVERRIDE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

fn arena_nodes_override() -> Option<usize> {
    #[cfg(test)]
    {
        ARENA_NODES_OVERRIDE.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Map an OxiDD apply result (arena-full ⇒ `OutOfMemory`) to the engine's `String` error, so a wide
/// BDD op ABSTAINS (`Err` → the caller routes to `--engine explicit`) instead of `.unwrap()`-panicking.
/// A panic here aborts the process (SIGABRT) on the unwind of the exhausted manager — `catch_unwind`
/// cannot save it — so a hot-path op that can exhaust the arena must propagate, never `unwrap`.
/// mununu#1121 (U2.2) — the closing clause of every exact-engine abstention: after the knob, the
/// other engines by the verbs that reach them. The exact engine runs under the `btor2 verify`
/// verbs and `sv verify-*`, which take no `--engine explicit` (the SAT members run beside it
/// there), as well as under `sv verify-auto` and `sv mutate`, which do (the cegar verbs refuse
/// `--engine exact-symbolic` and never reach it); "or use `--engine explicit`" alone was a flag
/// of another verb for most of its readers.
pub(crate) const OTHER_ENGINE_REMEDY: &str = "or decide the property with another engine: the \
     predicate-cube engine (`--engine explicit` on `sv verify-auto` and `sv mutate`; `--engine \
     cube` on `btor2 verify`), or, for a safety property, the SAT members (BMC, k-induction, \
     IC3) of the `btor2 verify` portfolio and of `sv verify-auto`'s re-plan, which run beside \
     this one — there this is one member's abstention, not the row's verdict";

/// mununu#1121 (U2.3) — what the user can do about an atom over a primary input this engine
/// refused, by the cause. The antecedent shadow register the old text offered was retired by
/// inputs-in-the-state (mununu#677); with that lift on, a named uncontrollable input is sampled
/// and the refusal does not fire, so the remaining causes are the opt-out, a controllable input
/// on the game verbs, or a defect.
fn input_atom_remedy(input_state_opted_out: bool, controllable_input: bool) -> String {
    if input_state_opted_out {
        "Inputs-in-the-state — which samples the input into the state, so the atom is a state \
         predicate — is OFF for this run: drop `--no-input-state` on `sv verify-auto` (API \
         `input_state: false`; MUNUNU_NO_INPUT_STATE on any verb) and the atom is decided."
            .to_string()
    } else if controllable_input {
        "A controllable input is not sampled on the game verbs (folded into the state it would \
         be fixed before the controller moves, which changes who wins): write the atom over the \
         register the input drives, or decide the property with the predicate-cube engine \
         (`--engine explicit` on `sv verify-auto`; the game verbs have no such switch)."
            .to_string()
    } else {
        "Inputs-in-the-state is on and the input is not controllable, so this refusal should \
         not have fired: a mununu defect — please report it with the BTOR2 and the formula \
         (mununu#1121)."
            .to_string()
    }
}

#[inline]
fn oom<T, E: std::fmt::Debug>(r: Result<T, E>) -> Result<T, String> {
    r.map_err(|_e| {
        format!(
            "symbolic bit-blaster: BDD arena exhausted (OxiDD OutOfMemory) — abstained on the \
             NODE budget; the cone does not compress to a tractable BDD; raise \
             MUNUNU_BDD_ARENA_NODES, {OTHER_ENGINE_REMEDY}"
        )
    })
}

/// `map[v] ∨= m` (M1 PR 3 — the `BTreeMap::and_modify` closure cannot carry `?`).
fn union_into(
    map: &mut BTreeMap<u128, BDDFunction>,
    v: u128,
    m: BDDFunction,
) -> Result<(), String> {
    match map.get_mut(&v) {
        Some(acc) => *acc = oom(acc.or(&m))?,
        None => {
            map.insert(v, m);
        }
    }
    Ok(())
}

/// The minimum rank per `reg_name` value over the ranked states (its fastest progress).
fn min_rank_by_value(
    reached: &[(BTreeMap<String, u128>, u32)],
    reg_name: &str,
) -> BTreeMap<u128, u32> {
    let mut min_rank: BTreeMap<u128, u32> = BTreeMap::new();
    for (s, k) in reached {
        let v = *s.get(reg_name).unwrap_or(&0);
        min_rank
            .entry(v)
            .and_modify(|r| *r = (*r).min(*k))
            .or_insert(*k);
    }
    min_rank
}

impl BvTermBackend for BddBitBlaster {
    type Value = BitVec;
    type Error = String;

    fn eval_const(&mut self, value: &ConstValue, width: u32) -> Result<Self::Value, Self::Error> {
        // Wide binary literals (> 128 bits) are built DIRECTLY from the bit string, bypassing the
        // u128 `eval_const_value` (which ERRORS on a > 128-bit `Bin` — u128 overflow). Such consts
        // occur out of the property cone (verdict-irrelevant, cone widths ≤ the bit cap), but a
        // hard error would fail the whole exact MC; representing them per-bit keeps the build
        // going. `s` is the btor2 MSB-first bit string; bit `b` (LSB-first) is `s[len-1-b]`,
        // zero-extended past the string. Found: keymgr_ctrl's 256-bit key-state constants.
        if let ConstValue::Bin(s) = value {
            let bytes = s.as_bytes();
            let n = bytes.len();
            return Ok((0..width as usize)
                .map(|b| {
                    if b < n && bytes[n - 1 - b] == b'1' {
                        self.tt.clone()
                    } else {
                        self.ff.clone()
                    }
                })
                .collect());
        }
        // AR-S2 — `eval_const_value` now returns an arbitrary-width `Bv`, so
        // `bv.bit(b)` is exact for every bit (wide `Ones` / `Dec` constants
        // included), not truncated at 128.
        let bv = eval_const_value(value, width)?;
        Ok((0..width as usize)
            .map(|b| {
                if bv.bit(b as u64) {
                    self.tt.clone()
                } else {
                    self.ff.clone()
                }
            })
            .collect())
    }

    fn eval_op(
        &mut self,
        _nid: Nid,
        op: Op,
        immediates: &[u32],
        args: &[Operand],
        width: u32,
    ) -> Result<Self::Value, Self::Error> {
        // START-of-op guard — if a PRIOR op already pushed the BDD past the budget, bail BEFORE
        // running this one. Load-bearing: the op we skip could be the wide one whose single apply
        // would overrun the arena (→ OxiDD `OutOfMemory` → `.unwrap()` panic → SIGABRT on the
        // unwind of the exhausted manager). The arena headroom (see `build_with_keep`) covers the
        // one over-budget op that trips the end-of-op guard below; this start guard stops the NEXT.
        self.check_node_budget()?;
        let read = |i: usize| -> Result<BitVec, String> { self.resolve(args[i]) };

        let result: BitVec = match op {
            // ---- Bitwise (result + operands all `width` bits) ----
            Op::Not => {
                let a = read(0)?;
                self.map_bits_checked(width, |i| oom(a[i].not()))?
            }
            Op::And => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| oom(a[i].and(&b[i])))?
            }
            Op::Or => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| oom(a[i].or(&b[i])))?
            }
            Op::Xor => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| self.xor(&a[i], &b[i]))?
            }
            Op::Nand => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| oom(oom(a[i].and(&b[i]))?.not()))?
            }
            Op::Nor => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| oom(oom(a[i].or(&b[i]))?.not()))?
            }
            Op::Xnor => {
                let (a, b) = (read(0)?, read(1)?);
                self.map_bits_checked(width, |i| oom(self.xor(&a[i], &b[i])?.not()))?
            }

            // ---- Arithmetic (two's-complement, wrap to `width`) ----
            Op::Add => {
                let (a, b) = (read(0)?, read(1)?);
                self.add_bits(&a, &b, self.ff.clone(), width)?.0
            }
            Op::Sub => {
                // a − b = a + ¬b + 1
                let (a, b) = (read(0)?, read(1)?);
                let not_b: BitVec = (0..width as usize)
                    .map(|i| oom(b[i].not()))
                    .collect::<Result<BitVec, String>>()?;
                self.add_bits(&a, &not_b, self.tt.clone(), width)?.0
            }
            Op::Inc => {
                let a = read(0)?;
                self.add_bits(&a, &[], self.tt.clone(), width)?.0
            }
            Op::Dec => {
                // a − 1 = a + (all ones) + 0
                let a = read(0)?;
                let ones: BitVec = (0..width as usize).map(|_| self.tt.clone()).collect();
                self.add_bits(&a, &ones, self.ff.clone(), width)?.0
            }
            Op::Neg => {
                // −a = ¬a + 1
                let a = read(0)?;
                let not_a: BitVec = (0..width as usize)
                    .map(|i| oom(a[i].not()))
                    .collect::<Result<BitVec, String>>()?;
                self.add_bits(&not_a, &[], self.tt.clone(), width)?.0
            }
            Op::Mul => {
                // Schoolbook shift-and-add: Σ_i (b[i] ? (a << i) : 0), truncated to `width`.
                // O(width²) BDD adds — fine at the ≤ MAX_BITBLAST_BITS cone widths. Both
                // operands + the result are `width` bits; the product wraps mod 2^width.
                // Each partial + each `add_bits` is budget-checked, so a wide multiply
                // ABSTAINS at the budget rather than exhausting the arena (mununu#462).
                let (a, b) = (read(0)?, read(1)?);
                let w = width as usize;
                let mut acc: BitVec = vec![self.ff.clone(); w];
                for i in 0..w {
                    let bi = b.get(i).cloned().unwrap_or_else(|| self.ff.clone());
                    // Partial product: (a << i) masked by b[i]. Bit j = (j ≥ i) ? a[j−i] ∧ b[i] : 0.
                    let partial: BitVec = self.map_bits_checked(width, |j| {
                        if j >= i {
                            oom(a
                                .get(j - i)
                                .cloned()
                                .unwrap_or_else(|| self.ff.clone())
                                .and(&bi))
                        } else {
                            Ok(self.ff.clone())
                        }
                    })?;
                    acc = self.add_bits(&acc, &partial, self.ff.clone(), width)?.0;
                }
                acc
            }

            // ---- Variable shifts (barrel shifter, result + operands all `width` bits) ----
            Op::Sll => {
                let (a, s) = (read(0)?, read(1)?);
                self.barrel_shift(&a, &s, width, true, false)?
            }
            Op::Srl => {
                let (a, s) = (read(0)?, read(1)?);
                self.barrel_shift(&a, &s, width, false, false)?
            }
            Op::Sra => {
                let (a, s) = (read(0)?, read(1)?);
                self.barrel_shift(&a, &s, width, false, true)?
            }

            // ---- Equality / implication (1-bit result) ----
            Op::Eq | Op::Iff => {
                let (a, b) = (read(0)?, read(1)?);
                self.eq_bits(&a, &b)?
            }
            Op::Neq => {
                let (a, b) = (read(0)?, read(1)?);
                vec![oom(self.eq_bits(&a, &b)?[0].not())?]
            }
            Op::Implies => {
                // ¬(|a) ∨ (|b)
                let (a, b) = (read(0)?, read(1)?);
                let a_bool = self.or_reduce(&a)?;
                let b_bool = self.or_reduce(&b)?;
                vec![oom(oom(a_bool.not())?.or(&b_bool))?]
            }

            // ---- Unsigned comparisons (1-bit result) ----
            Op::Ugte => {
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![self.uge(&a, &b, w)?]
            }
            Op::Ult => {
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![oom(self.uge(&a, &b, w)?.not())?]
            }
            Op::Ugt => {
                // a > b ⟺ b < a ⟺ ¬(b ≥ a)
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![oom(self.uge(&b, &a, w)?.not())?]
            }
            Op::Ulte => {
                // a ≤ b ⟺ b ≥ a
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![self.uge(&b, &a, w)?]
            }

            // ---- Signed comparisons (two's-complement, 1-bit result) ----
            Op::Slt => {
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![self.slt(&a, &b, w)?]
            }
            Op::Sgt => {
                // a > b ⟺ b < a
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![self.slt(&b, &a, w)?]
            }
            Op::Sgte => {
                // a ≥ b ⟺ ¬(a < b)
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![oom(self.slt(&a, &b, w)?.not())?]
            }
            Op::Slte => {
                // a ≤ b ⟺ ¬(b < a)
                let (a, b) = (read(0)?, read(1)?);
                let w = a.len().max(b.len()) as u32;
                vec![oom(self.slt(&b, &a, w)?.not())?]
            }

            // ---- Reductions (1-bit result) ----
            Op::Redor => vec![self.or_reduce(&read(0)?)?],
            Op::Redand => vec![self.and_reduce(&read(0)?)?],
            Op::Redxor => vec![self.xor_reduce(&read(0)?)?],

            // ---- Structural rearrangement ----
            Op::Concat => {
                // {a, b}: b occupies the low bits, a the high bits.
                let (a, b) = (read(0)?, read(1)?);
                let mut out = b;
                out.extend(a);
                out.truncate(width as usize);
                out
            }
            Op::Slice => {
                // immediates = [upper, lower]; out bit i = a[lower + i].
                let a = read(0)?;
                let lower = *immediates.get(1).ok_or("slice missing lower")? as usize;
                (0..width as usize)
                    .map(|i| a.get(lower + i).cloned().unwrap_or_else(|| self.ff.clone()))
                    .collect()
            }
            Op::Uext => {
                // zero-extend to `width`.
                let a = read(0)?;
                (0..width as usize)
                    .map(|i| a.get(i).cloned().unwrap_or_else(|| self.ff.clone()))
                    .collect()
            }
            Op::Sext => {
                // sign-extend to `width` (replicate the MSB of `a`).
                let a = read(0)?;
                let msb = a.last().cloned().unwrap_or_else(|| self.ff.clone());
                (0..width as usize)
                    .map(|i| a.get(i).cloned().unwrap_or_else(|| msb.clone()))
                    .collect()
            }

            // ---- Conditional ----
            Op::Ite => {
                // c ? t : e — c is 1-bit.
                let c = read(0)?;
                let (t, e) = (read(1)?, read(2)?);
                let cond = c[0].clone();
                let ncond = oom(cond.not())?;
                // Per-bit budget check + Err-propagation. A wide `Ite` (a mux over a wide word) is
                // the heaviest arm — the whole width builds in ONE `eval_op` call, so the between-op
                // guard cannot fire mid-collect. Checking after each output bit bounds the growth
                // between checks to a single 2-input mux, so we bail (Err) at the budget with the
                // arena headroom still intact — OxiDD never actually exhausts, so it never panics.
                let mut out: BitVec = BitVec::with_capacity(width as usize);
                for i in 0..width as usize {
                    let then_i = oom(cond.and(&t[i]))?;
                    let else_i = oom(ncond.and(&e[i]))?;
                    out.push(oom(then_i.or(&else_i))?);
                    self.check_node_budget()?;
                }
                out
            }

            // Out of R-F5.3a scope — later slices / never in the FSM+counter core.
            other => {
                return Err(crate::adapter::owner::mununu_limitation(
                    &format!(
                        "operator {} is not carried by the exact engine's BDD bit-blaster",
                        other.keyword()
                    ),
                    Some(
                        "the other engines take it (`--engine symbolic` on `sv verify-auto` or \
                         `sv cegar`; the SAT and SMT members of the `btor2 verify` portfolio)",
                    ),
                ));
            }
        };
        // END-of-op guard — bail cleanly (→ a graceful `Err`) if this op grew the shared BDD arena
        // past the budget. The arena is sized well above the budget, so this op (which crossed it)
        // still fit without hitting OxiDD's `OutOfMemory`; the NEXT op is stopped by the start guard.
        self.check_node_budget()?;
        Ok(result)
    }

    fn bind(&mut self, nid: Nid, value: Self::Value) {
        self.env.insert(nid, value);
    }

    fn honor_init(&self) -> bool {
        // Register bits stand for their present-state variables, not init
        // values — the walk computes the transition function symbolically.
        false
    }

    fn read_operand(&self, op: Operand) -> Option<Self::Value> {
        self.resolve(op).ok()
    }

    fn uf_substitute(&mut self, _nid: Nid, _width: u32) -> Option<Self::Value> {
        // No uninterpreted-function abstraction in R-F5.3a.
        None
    }
}

/// D1 — the EXACT (full-state, 2-valued) transition model for symbolic
/// μ-calculus model checking, with NO predicate abstraction. The state is the
/// register-bit valuation itself; inputs are free (nondeterminism). A formula's
/// satisfying set is a single [`BDDFunction`] over the register-bit vars, and the
/// modal pre-image substitutes each state bit by its next-state function then
/// quantifies the input bits (`∃` for `⟨⟩`, `∀` for `[]`). Because there is no
/// abstraction the verdict is 2-valued and definite (no `⊥`); the cost is bounded
/// by BDD size, not by the `2^|Registers|` explicit-state cap. Reuses the exact
/// same substitution [`BddBitBlaster::abstract_relation`] builds, applied to the
/// Per-`evaluate` state for the M2 fixpoint optimisations of [`ExactModel`]: which formula nodes
/// are CLOSED (no free fixpoint variable, so their value is binding-independent and memoised), the
/// memo itself, the last approximant of every non-closed fixpoint node (the Long et al. 1997
/// restart rule), and for each fixpoint node the nested fixpoint nodes to forget when it produces
/// a new approximant (those on the far side of a polarity alternation).
struct EvalCtx {
    closed: Vec<bool>,
    memo: HashMap<crate::mu_calculus::NodeId, BDDFunction>,
    approx: HashMap<crate::mu_calculus::NodeId, BDDFunction>,
    reset_sets: HashMap<crate::mu_calculus::NodeId, Vec<crate::mu_calculus::NodeId>>,
    /// `MUNUNU_BDD_FIXPOINT_REUSE=0` restores the legacy evaluation (no memo, no restart rule).
    reuse: bool,
    /// Lever B — the root fixpoint node (the root with its `Not`s stripped), if the root is one.
    early_exit_node: Option<crate::mu_calculus::NodeId>,
    /// Plan P6 (inner-EU squaring) — the free fixpoint variables of every node: a squaring seed
    /// need not be closed, only free of the fixpoint's OWN variable.
    free_vars: Vec<std::collections::HashSet<FormulaVarId>>,
}

impl EvalCtx {
    fn new(f: &Formula, reuse: bool) -> Self {
        use crate::mu_calculus::NodeId;
        let n = f.nodes().len();
        // Free fixpoint variables per node, bottom-up through the arena.
        let mut free: Vec<Option<std::collections::HashSet<FormulaVarId>>> = vec![None; n];
        fn free_of(
            f: &Formula,
            id: NodeId,
            free: &mut Vec<Option<std::collections::HashSet<FormulaVarId>>>,
        ) -> std::collections::HashSet<FormulaVarId> {
            if let Some(s) = &free[id.0] {
                return s.clone();
            }
            let set = match f.node(id) {
                MuNode::True | MuNode::False | MuNode::Predicate(_) => Default::default(),
                MuNode::Variable(v) => std::iter::once(*v).collect(),
                MuNode::Not(a) | MuNode::Modal { target: a, .. } => free_of(f, *a, free),
                MuNode::And(a, b) | MuNode::Or(a, b) => {
                    let mut s = free_of(f, *a, free);
                    s.extend(free_of(f, *b, free));
                    s
                }
                MuNode::Mu { var, body } | MuNode::Nu { var, body } => {
                    let mut s = free_of(f, *body, free);
                    s.remove(var);
                    s
                }
            };
            free[id.0] = Some(set.clone());
            set
        }
        let closed: Vec<bool> = (0..n)
            .map(|i| free_of(f, NodeId(i), &mut free).is_empty())
            .collect();
        let free_vars: Vec<std::collections::HashSet<FormulaVarId>> = (0..n)
            .map(|i| free[i].clone().unwrap_or_default())
            .collect();
        // Reset sets: for fixpoint node N of polarity p, the nested fixpoint nodes reached through
        // a fixpoint of polarity ≠ p (that node included). Nested same-polarity chains keep their
        // approximants; closed nodes never need one (they are memoised whole).
        let mut reset_sets = HashMap::new();
        fn collect(
            f: &Formula,
            id: NodeId,
            outer_greatest: bool,
            crossed: bool,
            out: &mut Vec<NodeId>,
        ) {
            match f.node(id) {
                MuNode::True | MuNode::False | MuNode::Predicate(_) | MuNode::Variable(_) => {}
                MuNode::Not(a) | MuNode::Modal { target: a, .. } => {
                    collect(f, *a, outer_greatest, crossed, out)
                }
                MuNode::And(a, b) | MuNode::Or(a, b) => {
                    collect(f, *a, outer_greatest, crossed, out);
                    collect(f, *b, outer_greatest, crossed, out);
                }
                MuNode::Mu { body, .. } | MuNode::Nu { body, .. } => {
                    let greatest = matches!(f.node(id), MuNode::Nu { .. });
                    let crossed = crossed || greatest != outer_greatest;
                    if crossed {
                        out.push(id);
                    }
                    collect(f, *body, outer_greatest, crossed, out);
                }
            }
        }
        for i in 0..n {
            if let MuNode::Mu { body, .. } | MuNode::Nu { body, .. } = f.node(NodeId(i)) {
                let greatest = matches!(f.node(NodeId(i)), MuNode::Nu { .. });
                let mut out = Vec::new();
                collect(f, *body, greatest, false, &mut out);
                if !out.is_empty() {
                    reset_sets.insert(NodeId(i), out);
                }
            }
        }
        let mut root = f.root();
        while let MuNode::Not(inner) = f.node(root) {
            root = *inner;
        }
        let early_exit_node =
            matches!(f.node(root), MuNode::Mu { .. } | MuNode::Nu { .. }).then_some(root);
        EvalCtx {
            closed,
            memo: HashMap::new(),
            approx: HashMap::new(),
            reset_sets,
            reuse,
            early_exit_node,
            free_vars,
        }
    }
}

/// formula BDD directly rather than to predicate vars.
pub struct ExactModel {
    /// A2 — the state bits (engine variable numbers) and their next-state functions, the
    /// inputs quantified by the single-agent pre-image, in the order `subst` pairs them. What
    /// [`Squarer::build`] transfers into its own manager.
    state_varnos: Vec<VarNo>,
    next_fns: Vec<BDDFunction>,
    input_varnos: Vec<VarNo>,
    /// Lever plan P6 — engine state varno → circuit visit rank, set when every state cell is 1
    /// bit wide (AIGER): [`Squarer::build`] orders its state bits by it instead of the engine's
    /// levels, so the relation reads a counter in carry-chain order whatever the latch layout.
    squarer_rank: Option<HashMap<VarNo, usize>>,
    /// A2 — built on the first pure-reachability fixpoint that outlives
    /// [`SQUARING_AFTER_ITERS`] iterations; `Some(Err)` records a refusal (budget) so the
    /// attempt is not repeated for every later fixpoint of the same model.
    squarer: std::cell::RefCell<Option<Result<Squarer, String>>>,
    squaring: bool,
    squaring_after_iters: usize,
    /// The substitution (state-bit varno ↦ its next-state function), built ONCE. Held registers
    /// (no `Next` line) are omitted (identity ⇒ held value); inputs are never state, never
    /// substituted (they remain free to be quantified). OxiDD keys its substitute apply-cache
    /// entries on the `Subst`'s id (`oxidd_core::util::Subst::new` draws a fresh global id per
    /// call, `oxidd_rules_bdd::simple::apply_rec::substitute` looks the cache up with it), so a
    /// `Subst` rebuilt per pre-image — what `to_next` did until M1 of the engine-performance
    /// roadmap — could never hit an entry written by the previous iteration, although the
    /// substitution is the same and consecutive reach sets share most of their structure.
    /// `None` when there is nothing to substitute (no state bit has a next-state function).
    subst: Option<Subst<BDDFunction>>,
    /// The cube of input-bit vars, quantified in the single-agent (`Control::All`) modal pre-image.
    input_cube: BDDFunction,
    /// P2.5-F — the two-player input partition. `ctrl_cube` is the cube of the CONTROLLABLE input
    /// bits (the controller's), `env_cube` the cube of the remaining (environment/uncontrolled) input
    /// bits; `ctrl_cube ∧ env_cube = input_cube`. With no partition declared (the default),
    /// `ctrl_cube = tt` (no controllable bits) and `env_cube = input_cube` — so the controllable
    /// predecessor degenerates to the box pre-image (the environment owns everything), which is the
    /// correct semantics for "no controllable inputs". Used by [`ExactModel::cpre_controllable`] /
    /// [`ExactModel::cpre_environment`] to solve the two-player game.
    ctrl_cube: BDDFunction,
    env_cube: BDDFunction,
    /// mununu#661 — the cube of the LIFTED environment inputs' next-frame bits (`name$next`, the
    /// free input the inputs-in-the-state rewrite leaves behind for an uncontrollable input the
    /// atoms read). Quantified INSIDE the controller's move in the two-player pre-images —
    /// `∀env ∃ctrl ∀env_next` — so the controller commits before the environment's next-frame
    /// choice, as in the Mealy game; outside it would hand the controller a frame of
    /// look-ahead (`EF (q == req)` would turn realizable). `tt` without a lift; the single-agent
    /// `input_cube` still contains these bits.
    env_next_cube: BDDFunction,
    /// BTOR2 `constraint` (assume) conjunction over the state + input vars — `tt`
    /// when the design is unconstrained. Injected into `diamond_pre` / `box_pre`
    /// so the modal quantifier ranges only over constraint-respecting transitions.
    constraint: BDDFunction,
    /// mununu#656 — `to_next(∃i. constraint(s, i))`: the successor is a LEGAL frame (some input is
    /// admissible there). A frame no input can satisfy starts no valid BTOR2 trace and is not a
    /// successor; `exact_bad_reachable` conjoins the same set into `bad`. Built lazily; `tt`
    /// for an unconstrained design, so the plain modalities are unchanged there.
    legal_next: std::cell::OnceCell<BDDFunction>,
    /// mununu#1537 — states that the two-player steps count as lost for the controller although the
    /// environment has no legal move there. `None`, the rule, everywhere but in the second question
    /// of [`exact_two_player_win_needs_a_stuck_environment`].
    stuck_loses: std::cell::RefCell<Option<BDDFunction>>,
    tt: BDDFunction,
    ff: BDDFunction,
    /// Fixpoint ITERATION budget — the total μ/ν fixpoint iterations across one
    /// [`ExactModel::evaluate`]. A wide FREE COUNTER has a small BDD (so the node-budget
    /// guard never fires) but a `2^W`-step (reachable-diameter) fixpoint; this bails it to
    /// a clean `Err` (→ Skipped) DETERMINISTICALLY (machine-independent). It bounds the
    /// iteration COUNT, not wall-clock TIME: at ~ms per cheap preimage, reaching the ~1M
    /// default takes MINUTES — so [`deadline`](Self::deadline) is the time backstop beside it.
    /// The other blowup mode — a large BDD — is caught by the node-budget guard + catch_unwind.
    iter_budget: usize,
    /// Running total of fixpoint iterations. Interior-mutable because `evaluate` / `fixpoint`
    /// take `&self`; the exact eval is single-threaded per call.
    iters: std::cell::Cell<usize>,
    /// M2 — closed-subformula memo + restart rule; `MUNUNU_BDD_FIXPOINT_REUSE=0` turns it off
    /// for a whole process, [`Self::with_fixpoint_reuse`] per model (what the tests use, since an
    /// environment variable is process-global and the test runner is parallel).
    fixpoint_reuse: bool,
    /// WORK counter — the number of BDD operations this model has issued to OxiDD (substitute,
    /// quantification, binary apply, negation), across the whole `evaluate`. Host-independent and
    /// deterministic for a fixed design + property + configuration, unlike wall clock, and never
    /// reset, unlike OxiDD's own read-and-reset statistics. It is the currency the engine-performance
    /// roadmap compares optimisations in: an iteration-bound cone shows it as calls per iteration, a
    /// representation-bound cone as calls per apply. Reported on the `MUNUNU_BDD_REPORT_PEAK` line
    /// and through [`Self::work_count`].
    work: std::cell::Cell<u64>,
    /// mununu#553 INSTRUMENT — the exact engine's own BDD MANAGER, so [`Self::fixpoint`] can read
    /// the live node count. [`BddBitBlaster::check_node_budget`] guards the BIT-BLASTING ops but is
    /// a `BddBitBlaster` method: the μ-fixpoint has no view of the manager at all, so it cannot see
    /// its own reach-set grow. Measurement only in this commit — nothing reads it as a budget yet.
    manager: BDDManagerRef,
    /// mununu#553 — peak live-node count across this `evaluate`, reported when
    /// `MUNUNU_BDD_REPORT_PEAK` is set. It is both the measurement that sized
    /// [`FIXPOINT_NODE_BUDGET_DEFAULT`] and how a cone this guard cut reports the headroom it
    /// actually needs. Interior-mutable for the same reason as [`iters`](Self::iters).
    peak_nodes: std::cell::Cell<usize>,
    /// mununu#553 — the fixpoint LIVE-NODE budget: bail once the reach-set BDD passes it.
    /// **80 % of the arena** by default; see [`fixpoint_node_budget`] for why there is no
    /// hand-picked constant and for the four candidates a consumer sweep refuted.
    ///
    /// It is a RESOURCE guard. It exists because [`BddBitBlaster::check_node_budget`] is a
    /// `BddBitBlaster` method guarding the BIT-BLASTING ops, and `ExactModel` held no manager
    /// reference at all — so the μ-fixpoint, the phase that actually grows without bound, ran with
    /// no node guard whatsoever and could walk the arena to exhaustion. The 10 s wall clock was
    /// standing in for this.
    ///
    /// Clamped against the ARENA rather than [`BddBitBlaster::node_budget`], because on the small
    /// tier that op budget is deliberately a quarter of the arena: the measured raster-wrap cone
    /// peaks at **98 %** of it and a `min(cap, node_budget)` clamp would cut a deciding property
    /// with 2 % to spare.
    /// HARD arena-safety bound (80 % of the arena). Prevents the fixpoint walking the OxiDD arena
    /// to exhaustion, which panics on the allocation `.unwrap()` while the exhausted manager is
    /// dropped and aborts the process uncatchably. Rarely the one that fires — it is the net, not
    /// the guard.
    arena_safety_budget: usize,
    /// Lever A (HWMCC LIVE, 2026-10-11) — the REACHABLE-STATE RESTRICTION, when installed
    /// ([`Self::install_reachable_restriction`]): every set the evaluator forms is kept inside
    /// the forward reachable set, so the fixpoint iterates never range over the unreachable part
    /// of the space — where, measured on the LIVE band, the νμ iterates of a 41-bit `uns`
    /// instance reached 53.8 M nodes while its reachable set closes in 13 frames. Sound at every
    /// alternation depth: the reachable sub-structure is closed under successors, so a formula's
    /// value at a reachable state is unchanged, and the verdict reads `init ⊆ Reach` only.
    restriction: std::cell::RefCell<Option<BDDFunction>>,
    /// Lever B — how many fixpoints exited early in this model's evaluations (the report line).
    early_exits: std::cell::Cell<usize>,
    /// Lever D — how many collections the arena-safety check ran before judging (the report line).
    collections: std::cell::Cell<usize>,
    /// mununu#816 — the measured duration of the last fixpoint step of the current `evaluate`,
    /// read by [`Self::charge_iteration`]'s step predictor. A step is ONE uninterruptible OxiDD
    /// apply (oxidd 0.13 has no cancellation), so every poll fires only BETWEEN steps; this is
    /// what lets a step be refused BEFORE it starts when the time left could not hold even its
    /// predecessor.
    last_step: std::cell::Cell<Option<std::time::Duration>>,
    /// `MUNUNU_REPORT_BDD_ITERS`: one stderr line per fixpoint step (step index, total steps,
    /// live nodes, step duration) — the instrument that brackets a step-level hang.
    report_iters: bool,
    /// A cancellation flag the planner shares with a concurrent rung: checked each iteration,
    /// an abstention `cancelled by the caller` ([`AbstentionKind::Cancelled`]).
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The process-wide `MUNUNU_BDD_TIME_BUDGET_MS` deadline, kept apart so a per-attempt
    /// deadline ([`Self::set_deadline_opt`]) never loosens it.
    env_deadline: Option<std::time::Instant>,
    /// Lever B — the initial states, for the ROOT fixpoint's early exit ([`Self::fixpoint`]):
    /// a ν whose iterate is already disjoint from `init`, or a μ whose iterate already contains
    /// it, has its init-restricted value fixed by monotonicity, and the verdict reads nothing else.
    init_hint: std::cell::RefCell<Option<BDDFunction>>,
    /// Lever A — the arena the Squarer is built with when the restriction asks for it (the
    /// forward reachable set of a 192-latch design can outgrow [`SQUARING_ARENA`]).
    reach_arena: usize,
    /// Lever A2 — the next-state substitution with every `fⱼ` CONSTRAINED to the care set
    /// `Reach ∧ constraint` (Coudert–Madre generalised cofactor, [`Self::constrain`]): `fⱼ ↓ care`
    /// agrees with `fⱼ` on every reachable frame and is chosen small off it, so a pre-image's
    /// intermediate `φ[s := f(s, i)]` no longer ranges over the unreachable space. Measured
    /// without it: `cucab09`'s RESTRICTED fixpoint still abstained at step 10 after 114 BDD ops
    /// and 259 s — ten pre-images, each enormous. Used by [`Self::to_next`] when installed.
    care_subst: std::cell::RefCell<Option<Subst<BDDFunction>>>,
    /// LATENCY bound, node half (`MUNUNU_BDD_FIXPOINT_NODES`). See [`fixpoint_node_budget`].
    node_soft: usize,
    /// LATENCY bound, iteration half (`MUNUNU_BDD_FIXPOINT_ITERS`). See [`fixpoint_node_budget`].
    iter_soft: usize,
    /// OPT-IN wall-clock backstop (`MUNUNU_BDD_TIME_BUDGET_MS`, **default `0` = OFF** since
    /// mununu#553), sampled every `TIME_CHECK_STRIDE` iterations. It is no longer the default guard
    /// because a wall clock makes the VERDICT host-dependent: the same command on a slower or
    /// busier machine abstains where a faster one decides, and a time-abstention is
    /// indistinguishable in the report from a real ⊥.
    ///
    /// That was not a theoretical cost. Turning this default off across a consumer's 71-check lane
    /// moved three properties, all in the same direction: an ~800-step-diameter `|=>` from ⊥ to
    /// VIOLATED, a block that had been falling through to slower engines after abstaining on time,
    /// and an `AG EF` recoverability guarantee from ⊥ to HOLDS — the last on a card whose contract
    /// had read "TIER 3 IS THEREFORE NOT ESTABLISHED FOR THIS BLOCK" since it shipped. The clock
    /// was not buying speed; it was buying abstentions.
    ///
    /// Kept rather than deleted, because a caller who genuinely wants a hard time ceiling can still
    /// ask for one, and because consumers already pass `MUNUNU_BDD_TIME_BUDGET_MS=0` for
    /// determinism — that setting keeps working and now simply names the default.
    deadline: std::cell::Cell<Option<std::time::Instant>>,
}

/// P2.2c #4 — the outcome of the SOUND diameter pre-pass ([`ExactModel::reach_diameter_to`]).
/// It MEASURES the exact engine's own bounded fixpoint, so it neither over-predicts (a near
/// target saturates fast) nor under-predicts (a wide diameter of ANY counter shape ExceedsBound) —
/// the failure modes of the structural [`ModelFacts::cone_counter_diameter_log2`] proxy.
///
/// [`ModelFacts::cone_counter_diameter_log2`]: crate::adapter::btor2::model_facts::ModelFacts::cone_counter_diameter_log2
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiameterEstimate {
    /// The `EF(target)` preimage fixpoint saturated at this depth (≤ `k_max`) — the exact
    /// distance the farthest state needs to reach `target`. The full exact fixpoint converges
    /// here, so the property is cheap for the exact engine.
    Saturated(usize),
    /// Still growing at `k_max` ⇒ the backward-reach diameter to `target` EXCEEDS `k_max`; the
    /// exact fixpoint needs > `k_max` iterations (the measured diameter signal).
    ExceedsBound(usize),
}

/// Read a `usize` budget from the environment with ONE consistent contract across the family.
///
/// **mununu#553 follow-up / B-1 (2026-09-15).** Before this, `0` meant three different things
/// across four sibling knobs, and the divergence cost a consumer an hour and sent their
/// experiment BACKWARDS:
///
/// | knob | `0` used to mean |
/// |---|---|
/// | `MUNUNU_BDD_ITER_BUDGET` | **ZERO ITERATIONS — abstain immediately** |
/// | `MUNUNU_BDD_FIXPOINT_ITERS` | the default (while its own doc claimed `0` disabled the bound) |
/// | `MUNUNU_BDD_FIXPOINT_NODES` | disabled |
/// | `MUNUNU_BDD_TIME_BUDGET_MS` | disabled |
///
/// `.unwrap_or(default)` fires only on a PARSE FAILURE, so `"0"` parsed fine and became the budget.
/// A consumer set `MUNUNU_BDD_ITER_BUDGET=0` expecting "disabled", got "zero iterations", and their
/// failures went 2 → 4 of 16 with new bottoms at 32 and 2 cells. They reported it charitably as
/// *"`0` is not disabled for that knob, or it is disabled and something else binds"* — the
/// uncharitable reading was the correct one.
///
/// **The contract now, for every budget:** `0` = DISABLED (no bound). An unparseable value WARNS
/// and uses the default rather than being silently absorbed — same principle as
/// [`BddBitBlaster::resolve_var_order`]: an input that cannot mean what the user intended must be
/// loud, precisely BECAUSE the fallback is sensible.
///
/// Note "disabled" is never "unbounded in practice": the arena-safety net still applies, because
/// exceeding the arena is a crash rather than a budget question.
fn budget_from_env(var: &str, default: usize) -> usize {
    let (value, warning) = resolve_budget(crate::adapter::env_var::read(var).as_deref(), default);
    if let Some(w) = warning {
        eprintln!("[mununu] {var}={w}");
    }
    value
}

/// The pure half of [`budget_from_env`], so the contract is unit-testable without setting a
/// process-global environment variable (which races across parallel tests and makes the one
/// property worth pinning — that `0` means DISABLED — untestable in practice).
///
/// Returns `(budget, warning)`. `raw = None` means the variable is unset.
fn resolve_budget(raw: Option<&str>, default: usize) -> (usize, Option<String>) {
    let Some(raw) = raw else {
        return (default, None);
    };
    match raw.trim().parse::<usize>() {
        // `0` = DISABLED, uniformly across the family. See the table above for what it used to
        // mean on each knob.
        Ok(0) => (usize::MAX, None),
        Ok(n) => (n, None),
        Err(_) => (
            default,
            Some(format!(
                "{raw:?} is not a non-negative integer — using the default ({default}). This is a \
                 CONFIG ERROR, not a fallback; `0` means DISABLED."
            )),
        ),
    }
}

/// The exact-engine fixpoint iteration budget: `MUNUNU_BDD_ITER_BUDGET` or a default sized to
/// catch a wide-counter diameter (`2^W`) while admitting any control fixpoint (small diameter).
/// A2 — iterations a pure-reachability fixpoint runs before the squaring rescue is tried.
/// Below it the chain is short and iteration is cheap; at it the iteration has already spent
/// more than a closure costs on the shapes the rescue is for (the raster's relation is ~150
/// nodes and closes in ~25 squarings). Measured 2026-10-07: the engine abstained on the 2^20
/// iteration budget at 800×8000, 1280×720 and 1920×1080 after ~3 s each; the closure decided
/// each in 6–11 ms.
const SQUARING_AFTER_ITERS: usize = 4096;
/// A2 — the squarer's own OxiDD arena, separate from the engine's (the engine's manager cannot
/// grow variables: mununu#543). The closure of an arbitrary relation can be large; 80 % of this
/// is the refusal point, after which the iteration resumes.
const SQUARING_ARENA: usize = 1 << 22;
/// A2 — squarings before giving up, the floor: `Squarer::closure` allows `max(48, state bits)`,
/// because a relation over `n` state bits has diameter below `2^n` and closes within `n`
/// squarings, each one relational product (the loop stops at the first fixed point, so a short
/// chain never pays for the allowance). Lever plan P6 (2026-10-12): `cucnt128ro` — a 128-bit
/// counter the fair-cycle rescue answers in 128 squarings — was refused at the 48th by this
/// floor alone.
const SQUARING_MAX_STEPS: usize = 48;

/// A2 — is `body` the body of a pure reachability fixpoint over `var`: `p ∨ ◇X` (least) or
/// `p ∧ □X` (greatest) with a bare single-agent modality on exactly `X = var` and `p` CLOSED
/// (no fixpoint variable free — `EvalCtx::closed`, the M2 memo's own classification)? Returns
/// `p`'s node and which polarity the shape is. Anything else — game modalities, guards, nested
/// bodies, `p` mentioning an outer variable — keeps iterating.
fn pure_reach_shape(
    f: &Formula,
    body: crate::mu_calculus::NodeId,
    var: FormulaVarId,
    ctx: &EvalCtx,
) -> Option<(crate::mu_calculus::NodeId, bool)> {
    use crate::mu_calculus::{Guard, ModalKind, Node as MuNode};
    let is_step = |n: crate::mu_calculus::NodeId, kind: ModalKind| -> bool {
        matches!(
            f.node(n),
            MuNode::Modal { kind: k, guard, target }
                if *k == kind
                    && *guard == Guard::default()
                    && matches!(f.node(*target), MuNode::Variable(v) if *v == var)
        )
    };
    // Plan P6 (inner-EU squaring, 2026-10-12) — the seed need not be CLOSED, only free of this
    // fixpoint's own variable: `μY. ((Z ∧ l) ∨ ◇Y)` inside the fair-EG ν is `E[true U (Z ∧ l)]`
    // for the CURRENT `Z`, and the closure `R⁺` does not depend on the seed, so one relational
    // product per outer iteration replaces a 2^W-step chain walk (the `cucnt32ro` class).
    let seed_ok =
        |n: crate::mu_calculus::NodeId| ctx.free_vars.get(n.0).is_none_or(|fv| !fv.contains(&var));
    match f.node(body) {
        MuNode::Or(a, b) => {
            if is_step(*b, ModalKind::Diamond) && seed_ok(*a) {
                Some((*a, false))
            } else if is_step(*a, ModalKind::Diamond) && seed_ok(*b) {
                Some((*b, false))
            } else {
                None
            }
        }
        MuNode::And(a, b) => {
            if is_step(*b, ModalKind::Box) && seed_ok(*a) {
                Some((*a, true))
            } else if is_step(*a, ModalKind::Box) && seed_ok(*b) {
                Some((*b, true))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Lever plan P6 (2026-10-12) — the Emerson–Lei fair-EG shape at a ν, `νZ. ⋀ₖ ◇μYₖ.((Z ∧ lₖ) ∨
/// ◇Yₖ)` as [`crate::verify::fairness::fair_eg`] spells `E_C G true` (a `true` conjunct is
/// skipped), returning the literal nodes `lₖ` — each closed, so it is a state predicate.
///
/// This is the fixpoint that walks a counter: on the LIVE `cucnt*ro` class the inner EU converges
/// in two steps and the OUTER ν peels one counter value per iteration (`cucnt10ro`: 3,069
/// iterations ≈ 3 · 2^10), so squaring the inner EU cannot help, and the rescue reads the fair
/// cycle off the closure instead ([`Squarer::fair_cycle`]). `E_C G q` with `q ≠ true` spells the
/// step `(q ∧ ◇Y)` and is not this shape; it iterates.
fn fair_eg_shape(
    f: &Formula,
    body: crate::mu_calculus::NodeId,
    var: FormulaVarId,
    ctx: &EvalCtx,
) -> Option<Vec<crate::mu_calculus::NodeId>> {
    use crate::mu_calculus::{Guard, ModalKind, Node as MuNode, NodeId};
    let is_bare = |n: NodeId, kind: ModalKind| -> Option<NodeId> {
        match f.node(n) {
            MuNode::Modal {
                kind: k,
                guard,
                target,
            } if *k == kind && *guard == Guard::default() => Some(*target),
            _ => None,
        }
    };
    let is_var = |n: NodeId, v: FormulaVarId| matches!(f.node(n), MuNode::Variable(w) if *w == v);
    // `(Z ∧ l)` either way round, `l` closed.
    let seed_literal = |n: NodeId| -> Option<NodeId> {
        let MuNode::And(a, b) = f.node(n) else {
            return None;
        };
        let closed = |m: NodeId| ctx.closed.get(m.0).copied().unwrap_or(false);
        if is_var(*a, var) && closed(*b) {
            Some(*b)
        } else if is_var(*b, var) && closed(*a) {
            Some(*a)
        } else {
            None
        }
    };
    // `◇ μY. ((Z ∧ l) ∨ ◇Y)` → `l`.
    let conjunct_literal = |n: NodeId| -> Option<NodeId> {
        let mu = is_bare(n, ModalKind::Diamond)?;
        let MuNode::Mu { var: y, body: b } = f.node(mu) else {
            return None;
        };
        let MuNode::Or(p, q) = f.node(*b) else {
            return None;
        };
        let step = |m: NodeId| is_bare(m, ModalKind::Diamond).is_some_and(|t| is_var(t, *y));
        if step(*q) {
            seed_literal(*p)
        } else if step(*p) {
            seed_literal(*q)
        } else {
            None
        }
    };
    let mut stack = vec![body];
    let mut literals = Vec::new();
    while let Some(n) = stack.pop() {
        match f.node(n) {
            MuNode::And(a, b) => {
                stack.push(*b);
                stack.push(*a);
            }
            MuNode::True => {}
            _ => literals.push(conjunct_literal(n)?),
        }
    }
    (!literals.is_empty()).then_some(literals)
}

/// A2 (engine-performance roadmap, step 14) — the transition RELATION of an [`ExactModel`] in
/// its own manager, closed by iterative squaring.
///
/// The engine represents the transition functionally — `to_next` substitutes next-state
/// functions, there are no primed variables — which is why its `EF` walks the diameter one
/// pre-image per iteration. The closure needs a relation: three copies of the state bits
/// (`s`, `s'`, `s''`, interleaved per bit in the engine's own level order) and the inputs
/// after them. `R(s, s') = ∃i. constraint(s, i) ∧ ⋀ⱼ s'ⱼ ↔ fⱼ(s, i)` is built by transferring
/// the engine's next-state BDDs ([`Self::transfer`]); then `T₀ = R`,
/// `Tₖ₊₁ = Tₖ ∪ ∃s'. Tₖ(s, s') ∧ Tₖ(s', s'')` until `Tₖ₊₁ = Tₖ` — the transitive closure
/// `R⁺` in ⌈log₂ diameter⌉ steps — and `EF p = p ∨ ∃s'. R⁺(s, s') ∧ p(s')`, the exact least
/// fixpoint the iteration computes (`◇` is the same `∃i. constraint ∧ next`).
///
/// Measured on the raster (two counters, the iteration-bound wall class): the relation is
/// 119–152 nodes, the closure never exceeds 300, and 800×8000 / 1280×720 / 1920×1080 — all
/// abstentions on the 2^20 iteration budget — decide in 6–11 ms. On a relation whose closure
/// does not compress the arena budget refuses and the iteration resumes.
struct Squarer {
    _manager: BDDManagerRef,
    tt: BDDFunction,
    /// Engine varno → index `j` of the state bit, and the three copies per `j`.
    index_of: HashMap<VarNo, usize>,
    s1: Vec<BDDFunction>,
    /// Engine varno of state bit `j` (to transfer results back).
    engine_varno: Vec<VarNo>,
    /// The MONOLITHIC relation `R(s, s') = ∃i. c ∧ legal ∧ ⋀ s'ⱼ ↔ fⱼ`, built LAZILY from the
    /// partitions and only for the squaring closure (a refusal is kept). Measured on the LIVE
    /// band: the monolithic relation of an 81-latch arbiter does not fit a 33 M-node arena.
    rel: std::cell::OnceCell<Result<BDDFunction, String>>,
    /// Lever A — the CONJUNCTIVELY PARTITIONED relation the forward image runs over: `base` is
    /// `c ∧ legal(s')` over `s` / `i`, each part is one `s'ⱼ ↔ fⱼ(s, i)`, and the cube beside it
    /// holds the `s` / `i` variables whose LAST occurrence is that part — eliminated right there
    /// (early quantification), so the image never materialises `R`. `base_quantify` is the cube
    /// eliminated right after `base` (the variables no part reads).
    base: BDDFunction,
    base_quantify: BDDFunction,
    parts: Vec<(BDDFunction, BDDFunction)>,
    input_cube: BDDFunction,
    shift: Subst<BDDFunction>,
    back: Subst<BDDFunction>,
    cube_s1: BDDFunction,
    /// Lever A (HWMCC LIVE, 2026-10-11) — the `s` copy's variables and cube, and the `s' → s`
    /// renaming: what the FORWARD image `(∃s. R(s) ∧ rel(s, s'))[s' := s]` needs.
    s0: Vec<BDDFunction>,
    cube_s0: BDDFunction,
    s1_to_s0: Subst<BDDFunction>,
    closure: std::cell::RefCell<Option<Result<BDDFunction, String>>>,
    steps: std::cell::Cell<usize>,
    budget: usize,
}

impl Squarer {
    fn build(model: &ExactModel, arena: usize) -> Result<Self, String> {
        if model.state_varnos.is_empty() {
            return Err("squaring: no next-state functions".into());
        }
        // State bits in the engine's level order, so the relation's variable order is the one the
        // engine already measured as good (interleaved by bit position).
        let levels: HashMap<VarNo, u32> = model.manager.with_manager_shared(|m| {
            model
                .state_varnos
                .iter()
                .chain(model.input_varnos.iter())
                .map(|&v| (v, m.var_to_level(v)))
                .collect()
        });
        // Lever plan P6 — for an all-1-bit-state design the state bits follow the circuit visit
        // rank (`ExactModel::squarer_rank`) rather than the engine's levels: the engine's default
        // order is file order for 1-bit cells, which an AIG writer does not keep significance-
        // monotone, and the closure's bounded-difference relations are linear only along the
        // carry chain. Measured on `cucnt128ro`: 16.8 M nodes by the 24th squaring in file order,
        // under 0.4 M through all 128 in rank order.
        let mut order: Vec<usize> = (0..model.state_varnos.len()).collect();
        order.sort_by_key(|&j| {
            let v = model.state_varnos[j];
            let rank = model
                .squarer_rank
                .as_ref()
                .and_then(|r| r.get(&v).copied())
                .unwrap_or(usize::MAX);
            (rank, levels[&v])
        });
        let n = order.len();
        let mut inputs: Vec<VarNo> = model.input_varnos.clone();
        inputs.sort_by_key(|v| levels[v]);

        let manager = bdd::new_manager(arena, arena / 4, bdd_threads());
        let vars: Vec<BDDFunction> = manager.with_manager_exclusive(|m| {
            let r = m.add_vars((3 * n + inputs.len()) as VarNo);
            (0..3 * n + inputs.len())
                .map(|i| oom(BDDFunction::var(m, r.start + i as VarNo)))
                .collect::<Result<Vec<BDDFunction>, String>>()
        })?;
        let tt = manager.with_manager_shared(|m| BDDFunction::t(m));
        let budget = arena * 8 / 10;
        // Engine varno → the `s` copy (for transferring next-state functions and `p`).
        let mut to_s0: HashMap<VarNo, BDDFunction> = HashMap::new();
        let mut index_of: HashMap<VarNo, usize> = HashMap::new();
        let mut engine_varno: Vec<VarNo> = vec![0; n];
        for (j, &k) in order.iter().enumerate() {
            let v = model.state_varnos[k];
            to_s0.insert(v, vars[3 * j].clone());
            index_of.insert(v, j);
            engine_varno[j] = v;
        }
        for (i, &v) in inputs.iter().enumerate() {
            to_s0.insert(v, vars[3 * n + i].clone());
        }
        let s0: Vec<BDDFunction> = (0..n).map(|j| vars[3 * j].clone()).collect();
        let s1: Vec<BDDFunction> = (0..n).map(|j| vars[3 * j + 1].clone()).collect();
        let s2: Vec<BDDFunction> = (0..n).map(|j| vars[3 * j + 2].clone()).collect();

        // R(s, s') = ∃i. constraint ∧ legal(s') ∧ ⋀ s'ⱼ ↔ fⱼ(s, i) — `legal(s')` as the
        // iteration's `◇` (mununu#656): a successor no input can satisfy is not a successor.
        // Kept PARTITIONED: `base` and one part per state bit; the conjunction is formed only
        // inside an image (with early quantification) or, lazily, for the squaring closure.
        let mut memo: HashMap<usize, BDDFunction> = HashMap::new();
        let c = Self::transfer(&model.constraint, &model.manager, &to_s0, &tt, &mut memo)?;
        let legal = Self::transfer(model.legal_next()?, &model.manager, &to_s0, &tt, &mut memo)?;
        let base = oom(c.and(&legal))?;
        let mut parts_raw: Vec<BDDFunction> = Vec::with_capacity(n);
        for (j, &k) in order.iter().enumerate() {
            let f = Self::transfer(&model.next_fns[k], &model.manager, &to_s0, &tt, &mut memo)?;
            parts_raw.push(oom(s1[j].equiv(&f))?);
            Self::check(&manager, budget, "building the partitioned relation")?;
        }
        let input_cube = inputs
            .iter()
            .try_fold(tt.clone(), |acc, v| oom(acc.and(&to_s0[v])))?;
        // Early-quantification schedule: a quantifiable variable (an `s` copy or an input) is
        // eliminated right after the LAST part that reads it (index 0 = `base`, j + 1 = part j).
        let quantifiable: std::collections::HashSet<VarNo> = (0..n)
            .map(|j| 3 * j as VarNo)
            .chain((0..inputs.len()).map(|i| (3 * n + i) as VarNo))
            .collect();
        let mut last_use: HashMap<VarNo, usize> = HashMap::new();
        for v in Self::support(&base, &manager) {
            if quantifiable.contains(&v) {
                last_use.insert(v, 0);
            }
        }
        for (j, part) in parts_raw.iter().enumerate() {
            for v in Self::support(part, &manager) {
                if quantifiable.contains(&v) {
                    last_use.insert(v, j + 1);
                }
            }
        }
        let mut cubes: Vec<BDDFunction> = vec![tt.clone(); n + 1];
        for &v in &quantifiable {
            let idx = last_use.get(&v).copied().unwrap_or(0);
            let var = manager.with_manager_shared(|m| oom(BDDFunction::var(m, v)))?;
            cubes[idx] = oom(cubes[idx].and(&var))?;
        }
        let base_quantify = cubes[0].clone();
        let parts: Vec<(BDDFunction, BDDFunction)> = parts_raw
            .into_iter()
            .zip(cubes.into_iter().skip(1))
            .collect();
        let shift = Subst::new(
            (0..n)
                .flat_map(|j| [3 * j as VarNo, 3 * j as VarNo + 1])
                .collect::<Vec<_>>(),
            (0..n)
                .flat_map(|j| [s1[j].clone(), s2[j].clone()])
                .collect::<Vec<_>>(),
        );
        let back = Subst::new(
            (0..n).map(|j| 3 * j as VarNo + 2).collect::<Vec<_>>(),
            s1.clone(),
        );
        let cube_s1 = s1.iter().try_fold(tt.clone(), |acc, v| oom(acc.and(v)))?;
        let cube_s0 = s0.iter().try_fold(tt.clone(), |acc, v| oom(acc.and(v)))?;
        let s1_to_s0 = Subst::new(
            (0..n).map(|j| 3 * j as VarNo + 1).collect::<Vec<_>>(),
            s0.clone(),
        );
        Ok(Squarer {
            _manager: manager,
            tt,
            index_of,
            s1,
            engine_varno,
            rel: std::cell::OnceCell::new(),
            base,
            base_quantify,
            parts,
            input_cube,
            shift,
            back,
            cube_s1,
            s0,
            cube_s0,
            s1_to_s0,
            closure: std::cell::RefCell::new(None),
            steps: std::cell::Cell::new(0),
            budget,
        })
    }

    /// Rebuild `f` (a BDD of `src`) in this manager with every variable mapped through `vars`
    /// (engine varno → this manager's variable). A recursive cofactor walk, memoised per node;
    /// the cost is the size of `f`, which for a next-state function is bounded by the bit-blast.
    fn transfer(
        f: &BDDFunction,
        src: &BDDManagerRef,
        vars: &HashMap<VarNo, BDDFunction>,
        tt: &BDDFunction,
        memo: &mut HashMap<usize, BDDFunction>,
    ) -> Result<BDDFunction, String> {
        use oxidd::{Function, HasLevel, Node};
        // Memo key: the edge's node id — the function's identity in `src` (these BDD edges carry
        // no complement tag, so the node is the function; a `BDDFunction` key would trip clippy's
        // `mutable_key_type`).
        let (key, top): (usize, Option<VarNo>) = src.with_manager_shared(|m| {
            let e = f.as_edge(m);
            let top = match m.get_node(e) {
                Node::Inner(node) => Some(m.level_to_var(node.level())),
                Node::Terminal(_) => None,
            };
            (e.node_id(), top)
        });
        if let Some(done) = memo.get(&key) {
            return Ok(done.clone());
        }
        let out = match top {
            None => {
                if f.satisfiable() {
                    tt.clone()
                } else {
                    oom(tt.not())?
                }
            }
            Some(v) => {
                let (hi, lo) = f
                    .cofactors()
                    .ok_or("squaring: cofactors of an inner node")?;
                let var = vars
                    .get(&v)
                    .ok_or_else(|| format!("squaring: engine variable {v} has no copy"))?
                    .clone();
                let hi_t = Self::transfer(&hi, src, vars, tt, memo)?;
                let lo_t = Self::transfer(&lo, src, vars, tt, memo)?;
                oom(var.ite(&hi_t, &lo_t))?
            }
        };
        memo.insert(key, out.clone());
        Ok(out)
    }

    /// The variables a BDD of this manager depends on — a memoised cofactor walk (OxiDD 0.13
    /// has no support query).
    fn support(f: &BDDFunction, mgr: &BDDManagerRef) -> std::collections::HashSet<VarNo> {
        use oxidd::{Function, HasLevel, Node};
        fn walk(
            f: &BDDFunction,
            mgr: &BDDManagerRef,
            seen: &mut std::collections::HashSet<usize>,
            out: &mut std::collections::HashSet<VarNo>,
        ) {
            let (key, top) = mgr.with_manager_shared(|m| {
                let e = f.as_edge(m);
                let top = match m.get_node(e) {
                    Node::Inner(node) => Some(m.level_to_var(node.level())),
                    Node::Terminal(_) => None,
                };
                (e.node_id(), top)
            });
            let Some(v) = top else { return };
            if !seen.insert(key) {
                return;
            }
            out.insert(v);
            if let Some((hi, lo)) = f.cofactors() {
                walk(&hi, mgr, seen, out);
                walk(&lo, mgr, seen, out);
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut out = std::collections::HashSet::new();
        walk(f, mgr, &mut seen, &mut out);
        out
    }

    /// Lever A — the forward image `∃s, i. R(s) ∧ c ∧ legal ∧ ⋀ s'ⱼ ↔ fⱼ(s, i)`, renamed onto
    /// `s`, by the partitioned schedule: one conjunction and one early quantification per part.
    fn image(&self, r: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        let mut t = oom(r.apply_exists(BooleanOperator::And, &self.base, &self.base_quantify))?;
        for (part, quantify) in &self.parts {
            t = oom(t.apply_exists(BooleanOperator::And, part, quantify))?;
        }
        oom(t.substitute(&self.s1_to_s0))
    }

    /// The monolithic relation for the squaring closure, conjoined from the partitions on first
    /// use (the forward image never needs it); a refusal is kept.
    fn rel(&self) -> Result<BDDFunction, String> {
        self.rel
            .get_or_init(|| {
                use oxidd::BooleanFunctionQuant;
                let mut rel = self.base.clone();
                for (part, _) in &self.parts {
                    rel = oom(rel.and(part))?;
                    Self::check(&self._manager, self.budget, "building the relation")?;
                }
                oom(rel.exists(&self.input_cube))
            })
            .clone()
    }

    fn check(manager: &BDDManagerRef, budget: usize, what: &str) -> Result<(), String> {
        // mununu#816 — the relation build and every squaring step poll the caller's run budget
        // here too: the squaring loop's own poll runs once per step, AFTER `rel()` has been
        // built conjunct by conjunct.
        if crate::adapter::run_budget::expired() {
            return Err(format!(
                "squaring: declined on the caller's RUN budget while {what}"
            ));
        }
        let mut live = manager.with_manager_shared(|m| m.approx_num_inner_nodes());
        if live > budget {
            // Allocated-including-dead; collect once before refusing. Every image step and every
            // squaring step leaves its predecessor as garbage, so the count here is mostly dead:
            // `cuhanoi10ro`'s forward reach was refused at 27.2 M allocated and installs in 50
            // steps once collected. Bounded by construction (at most one collection per step).
            live = manager.with_manager_shared(|m| {
                m.gc();
                m.num_inner_nodes()
            });
        }
        if live > budget {
            return Err(format!(
                "squaring: refused while {what} — {live} nodes past the {budget} budget; the \
                 relation does not compress"
            ));
        }
        Ok(())
    }

    /// The transitive closure `R⁺`, computed once and kept (a refusal is kept too). The handle
    /// returned is a clone: an OxiDD function is a reference-counted edge.
    fn closure(&self) -> Result<BDDFunction, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        if self.closure.borrow().is_none() {
            let result = (|| -> Result<BDDFunction, String> {
                let t_rel = std::time::Instant::now();
                let mut t = self.rel()?;
                tracing::debug!(
                    state_bits = self.s0.len(),
                    elapsed_ms = t_rel.elapsed().as_millis() as u64,
                    "squaring: relation built"
                );
                // `n` state bits: diameter < 2^n, so `T_n` (paths of length ≤ 2^n) is the closure
                // and the loop SEES the fixed point one step later, at `T_{n+1} == T_n`.
                let max_steps = SQUARING_MAX_STEPS.max(self.s0.len() + 1);
                for step in 1..=max_steps {
                    // mununu#804 — the caller's run budget declines the squaring as the node
                    // budget does; the fixpoint iteration behind it polls the same budget.
                    if crate::adapter::run_budget::expired() {
                        return Err(format!(
                            "squaring: declined on the caller's RUN budget after {step} steps"
                        ));
                    }
                    let t_step = std::time::Instant::now();
                    let shifted = oom(t.substitute(&self.shift))?;
                    let composed =
                        oom(
                            oom(t.apply_exists(BooleanOperator::And, &shifted, &self.cube_s1))?
                                .substitute(&self.back),
                        )?;
                    let next = oom(t.or(&composed))?;
                    self.steps.set(step);
                    Self::check(&self._manager, self.budget, "squaring")?;
                    tracing::debug!(
                        step,
                        nodes = self
                            ._manager
                            .with_manager_shared(|m| m.approx_num_inner_nodes()),
                        elapsed_ms = t_step.elapsed().as_millis() as u64,
                        "squaring step"
                    );
                    if next == t {
                        return Ok(t);
                    }
                    t = next;
                }
                Err(format!("squaring: no fixpoint after {max_steps} squarings"))
            })();
            *self.closure.borrow_mut() = Some(result);
        }
        self.closure
            .borrow()
            .as_ref()
            .expect("the closure slot is filled just above")
            .clone()
    }

    /// `p ∨ ∃s'. R⁺(s, s') ∧ p(s')`, with `p` (an engine BDD over the state bits) transferred
    /// onto the `s'` copy and the result transferred back onto the engine's variables.
    fn reach_from(
        &self,
        closure: &BDDFunction,
        p: &BDDFunction,
        model: &ExactModel,
    ) -> Result<BDDFunction, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        // `p` over the s' copy for the product; the `p ∨` term uses the engine's own `p`.
        let p_s1 = self.onto_s1(p, model)?;
        let reach = oom(closure.apply_exists(BooleanOperator::And, &p_s1, &self.cube_s1))?;
        Self::check(&self._manager, self.budget, "reading EF off the closure")?;
        let reach_engine = self.onto_engine(&reach, model)?;
        oom(p.or(&reach_engine))
    }

    /// An engine BDD over the state bits, rebuilt on this manager's `s'` copy.
    fn onto_s1(&self, p: &BDDFunction, model: &ExactModel) -> Result<BDDFunction, String> {
        let to_s1: HashMap<VarNo, BDDFunction> = self
            .index_of
            .iter()
            .map(|(&v, &j)| (v, self.s1[j].clone()))
            .collect();
        let mut memo: HashMap<usize, BDDFunction> = HashMap::new();
        Self::transfer(p, &model.manager, &to_s1, &self.tt, &mut memo)
    }

    /// A set over this manager's `s` copy (vars `3j`), rebuilt on the engine's variables.
    fn onto_engine(&self, set: &BDDFunction, model: &ExactModel) -> Result<BDDFunction, String> {
        let engine_vars: HashMap<VarNo, BDDFunction> = model.manager.with_manager_shared(|m| {
            self.engine_varno
                .iter()
                .enumerate()
                .map(|(j, &v)| oom(BDDFunction::var(m, v)).map(|f| (3 * j as VarNo, f)))
                .collect::<Result<HashMap<VarNo, BDDFunction>, String>>()
        })?;
        let mut memo: HashMap<usize, BDDFunction> = HashMap::new();
        Self::transfer(set, &self._manager, &engine_vars, &model.tt, &mut memo)
    }

    /// Lever plan P6 (2026-10-12) — the fair cycles off the closure, after Touati, Brayton and
    /// Kurshan (CAV 1991, who closed the relation by iterative squaring for exactly this).
    /// `Core(s) = ⋀ₖ ∃t. R⁺(s, t) ∧ R⁺(t, s) ∧ lₖ(t)`: `s` shares a cycle with a witness of
    /// every literal — mutual reachability puts them in one SCC, and `R⁺` is the TRANSITIVE
    /// closure, so `t = s` needs a real cycle — and `E_C G true = Core ∨ ∃s'. R⁺(s, s') ∧
    /// Core(s')` off the same closure. A state has a path visiting every `lₖ` infinitely often
    /// iff it reaches an SCC holding a witness of each, which is the set the Emerson–Lei ν
    /// computes one peel per iteration. The literals are engine BDDs over the state bits; the
    /// result is over the engine's variables.
    fn fair_cycle(
        &self,
        closure: &BDDFunction,
        literals: &[BDDFunction],
        model: &ExactModel,
    ) -> Result<BDDFunction, String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        let n = self.s0.len();
        // `R⁺ᵀ(s, s') = R⁺(s', s)`: the two copies swapped, simultaneously.
        let swap = Subst::new(
            (0..n)
                .flat_map(|j| [3 * j as VarNo, 3 * j as VarNo + 1])
                .collect::<Vec<_>>(),
            (0..n)
                .flat_map(|j| [self.s1[j].clone(), self.s0[j].clone()])
                .collect::<Vec<_>>(),
        );
        let transposed = oom(closure.substitute(&swap))?;
        let mutual = oom(closure.and(&transposed))?;
        Self::check(&self._manager, self.budget, "transposing the closure")?;
        let mut core = self.tt.clone();
        for l in literals {
            let l_s1 = self.onto_s1(l, model)?;
            let hit = oom(mutual.apply_exists(BooleanOperator::And, &l_s1, &self.cube_s1))?;
            core = oom(core.and(&hit))?;
            Self::check(
                &self._manager,
                self.budget,
                "reading the fair core off the closure",
            )?;
        }
        let s0_to_s1 = Subst::new(
            (0..n).map(|j| 3 * j as VarNo).collect::<Vec<_>>(),
            self.s1.clone(),
        );
        let core_s1 = oom(core.substitute(&s0_to_s1))?;
        let reach = oom(closure.apply_exists(BooleanOperator::And, &core_s1, &self.cube_s1))?;
        let sat = oom(core.or(&reach))?;
        Self::check(&self._manager, self.budget, "reading E_C G off the closure")?;
        self.onto_engine(&sat, model)
    }

    /// Lever A (HWMCC LIVE, 2026-10-11) — the FORWARD reachable set `μR. init ∨ Img(R)` with
    /// `Img(R)(s') = ∃s. R(s) ∧ rel(s, s')`, in this manager; `init` is an engine BDD over the
    /// state bits and the result is transferred back onto the engine's variables. The image is
    /// `closure()`'s step applied to a SET instead of the relation (one `apply_exists`, one
    /// renaming). A chain still open after `after_iters` steps tries the closure route —
    /// `init ∨ ∃s. init(s) ∧ R⁺(s, s')`, one relational product — and iterates on when that is
    /// refused, up to `max_steps`. Returns the set and the number of image steps it took.
    fn forward_reach(
        &self,
        init: &BDDFunction,
        model: &ExactModel,
        after_iters: usize,
        max_steps: usize,
        deadline: Option<std::time::Instant>,
    ) -> Result<(BDDFunction, usize), String> {
        use oxidd::{BooleanFunctionQuant, BooleanOperator};
        let to_s0: HashMap<VarNo, BDDFunction> = self
            .index_of
            .iter()
            .map(|(&v, &j)| (v, self.s0[j].clone()))
            .collect();
        let mut memo: HashMap<usize, BDDFunction> = HashMap::new();
        let init_s0 = Self::transfer(init, &model.manager, &to_s0, &self.tt, &mut memo)?;
        let mut r = init_s0.clone();
        let mut steps = 0usize;
        let mut closure_tried = false;
        loop {
            if steps >= max_steps {
                return Err(format!(
                    "reach: no fixpoint after {max_steps} forward image steps — the restriction is declined"
                ));
            }
            // The reach phase has its own clock: on the LIVE DME ring it ran past 200 s without
            // closing, overran the exact rung's whole time slice (only the fixpoint read the
            // deadline) and starved the l2s rung — while the UNRESTRICTED fixpoint decided the same
            // instance in 3 s. A decline here is the baseline behaviour, not an abstention.
            // mununu#804 — the caller's run budget declines the probe the same way.
            if deadline.is_some_and(|dl| std::time::Instant::now() > dl)
                || crate::adapter::run_budget::expired()
            {
                return Err(format!(
                    "reach: declined on its time budget after {steps} forward image steps — \
                     evaluation proceeds unrestricted"
                ));
            }
            if !closure_tried && steps >= after_iters {
                closure_tried = true;
                match self.closure() {
                    Ok(closure) => {
                        // `∃s. init(s) ∧ R⁺(s, s')` lands on the s' copy; rename it onto s.
                        let hop = oom(init_s0.apply_exists(
                            BooleanOperator::And,
                            &closure,
                            &self.cube_s0,
                        ))?;
                        let hop_s0 = oom(hop.substitute(&self.s1_to_s0))?;
                        Self::check(&self._manager, self.budget, "reading Reach off the closure")?;
                        r = oom(init_s0.or(&hop_s0))?;
                        break;
                    }
                    Err(why) => tracing::debug!(why, "reach: closure route declined; iterating on"),
                }
            }
            let img_s0 = self.image(&r)?;
            let next = oom(r.or(&img_s0))?;
            steps += 1;
            Self::check(
                &self._manager,
                self.budget,
                "computing the forward reachable set",
            )?;
            if next == r {
                break;
            }
            r = next;
        }
        // Back to the engine: `r` is over the `s` copy (vars 3j); map 3j → engine varno j.
        let engine_vars: HashMap<VarNo, BDDFunction> = model.manager.with_manager_shared(|m| {
            self.engine_varno
                .iter()
                .enumerate()
                .map(|(j, &v)| oom(BDDFunction::var(m, v)).map(|f| (3 * j as VarNo, f)))
                .collect::<Result<HashMap<VarNo, BDDFunction>, String>>()
        })?;
        let mut memo_back: HashMap<usize, BDDFunction> = HashMap::new();
        let reach = Self::transfer(&r, &self._manager, &engine_vars, &model.tt, &mut memo_back)?;
        Ok((reach, steps))
    }
}

/// Roadmap 2, step 1 — the OxiDD worker threads each manager is created with (`new_manager`'s
/// third argument). With OxiDD's default `multi-threading` feature, `BDDFunction` is the
/// `BDDFunctionMT` type and every apply above a split depth of `log2(4096 · threads)` forks on a
/// rayon pool of that size; at `1` the split depth is 0 and the recursion runs on the calling
/// thread. `MUNUNU_BDD_THREADS` overrides the default.
///
/// **The default stays 1, measured.** Four threads bought 19 % of wall on the multiplier case
/// (mult-12, 1.22 → 0.98 s, p < 0.01) for 1.67× the CPU; 5 % on the representation-bound
/// relational case (not significant) for 3.2× the CPU; and cost 19 % on the raster case
/// (small sets per iteration — the forks are overhead). Under the reach portfolio the exact
/// member shares the host with five other members, so a 2–3× CPU multiplier for ≤ 19 % of
/// wall is a net loss there; the knob is for a dedicated host on a multiplier-shaped cone.
/// Verdicts and the engine's work counter are independent of it (ROBDDs are canonical; all
/// three cases reported identical BDD-op and iteration counts at 1 and 4).
///
/// ⚠️ Two instruments read lower under workers. `approx_num_inner_nodes` — the number behind
/// `MUNUNU_BDD_REPORT_PEAK`/`REPORT_WORK`'s `peak`, the bit-blast node guard and the fixpoint
/// node budget — is OxiDD's SHARED allocation counter, and each thread flushes its own count
/// into it only when it takes a new 64 Ki-node chunk (that is why a one-thread peak reads
/// exactly 65537 on a small cone). Under `t` workers the reading lags by up to `t × 64 Ki`
/// nodes, so the budgets fire that much late and a peak reading is that much low. Small
/// against the 10 M+ budgets, but it is why the budget bail point is not promised to be
/// identical across thread counts.
fn bdd_threads() -> u32 {
    parse_bdd_threads(crate::adapter::env_var::read("MUNUNU_BDD_THREADS").as_deref())
}

/// The knob's parse, separated from the env read so it can be tested without touching the
/// process environment: a positive integer, anything else (unset, `0`, garbage) is the default.
fn parse_bdd_threads(raw: Option<&str>) -> u32 {
    raw.and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&t| t >= 1)
        .unwrap_or(BDD_THREADS_DEFAULT)
}

/// Step 1's default, kept at the pre-roadmap-2 value by the measurement above.
const BDD_THREADS_DEFAULT: u32 = 1;

/// Roadmap 3, item 2 — the apply cache's size as a fraction of the arena (`arena / div`);
/// `MUNUNU_BDD_CACHE_DIV` overrides the default of 4.
///
/// The cache is what a manager costs to CREATE: OxiDD allocates and initialises every entry up
/// front, and at the wide tier's `arena / 4` that is 2^24 entries — 156 ms per manager
/// (measured; 9.8 ms at 2^20) — which was 80 % of the i2c RTL exact verdict (0.21 s) and 65 %
/// of the cube lift's self time after #617. Measured at `arena / 64` against `/ 4`, same binary:
///
/// ```text
/// raster-8000 (6.5 M iterations, tiny sets)   20.2 → 19.0 s   −6 %
/// mult-12 (multiplier bit-blast)                2.0 → 1.6 s    −21 %
/// twocount 2^21                                0.77 → 0.56 s   −27 %
/// i2c RTL, exact verdict, default arena        0.21 → 0.04 s   −80 %
/// cube lift, i2c |P| = 8                       0.29 → 0.11 s   −62 %
/// relational-11, cell-major (representation)   11.2 → 43.9 s   +291 %   (/16: +86 %, /8: +4 % n.s.)
/// ```
///
/// A smaller cache wins everywhere the diagram is small and loses 2–4× where one apply's
/// working set is large — the representation-bound class the consumer blocks (`sdram_burst`,
/// `sprite_render`) fall in. **No automatic policy survived measurement**: the need is not
/// predictable from the cone (the variable-order lesson), and a staged start on a small cache
/// with a restart on a node-count signal was built and measured in three forms — on the
/// allocated total (restarts the raster, +9 %), on the live set after a collection (never
/// restarts relational-11, whose residual is 12 k nodes), on one step's allocation (restarts
/// relational-11 only after its first wide op has run under the small cache: +141 %). A
/// between-op trigger cannot bound the cost of ONE slow apply, and the shape that needs the
/// full cache is the one whose cost sits inside one op; a wall-clock trigger has the same hole,
/// and a small ARENA first is not an option (exhaustion inside an apply is the uncatchable
/// abort). So the size is a knob: a lane whose properties are shallow (small FSMs, cube lifts)
/// can set `/64` and take the 60–80 %; the default stays at the size that never loses.
fn bdd_cache_div() -> usize {
    parse_bdd_cache_div(crate::adapter::env_var::read("MUNUNU_BDD_CACHE_DIV").as_deref())
}

/// The knob's parse, separated from the env read so it is testable without the process
/// environment: a positive integer, anything else is the default.
fn parse_bdd_cache_div(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&d| d >= 1)
        .unwrap_or(BDD_CACHE_DIV_DEFAULT)
}

/// `4`: the size M3 measured as sufficient (a bigger cache changed no hit rate) and item 2
/// measured as necessary on representation-bound cones.
const BDD_CACHE_DIV_DEFAULT: usize = 4;

/// Lever A — the Squarer arena when the reachable-state restriction is installed
/// (`MUNUNU_BDD_REACH_ARENA`, default `1 << 25`; the squaring rescue alone keeps [`SQUARING_ARENA`]).
/// Measured: the monolithic relation of the 41–91-bit LIVE arbiters refused at 14.7–16.2 M
/// allocated nodes against the `1 << 24` arena's 13.4 M budget.
fn reach_arena() -> usize {
    crate::adapter::env_var::read("MUNUNU_BDD_REACH_ARENA")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1 << 25)
}

/// Lever A — the forward-reach phase's wall-clock budget in ms (`MUNUNU_BDD_REACH_BUDGET_MS`,
/// default 30 000). Past it the restriction is DECLINED and evaluation proceeds unrestricted (the
/// baseline path), so the clock changes which path runs, never a verdict.
fn reach_budget_ms() -> u64 {
    crate::adapter::env_var::read("MUNUNU_BDD_REACH_BUDGET_MS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30_000)
}

fn fixpoint_iter_budget() -> usize {
    // ~1M iterations; a counter's steps are cheap (small BDD) so this is fast to reach.
    // `0` = DISABLED since B-1; it used to mean ZERO iterations, i.e. abstain immediately.
    budget_from_env("MUNUNU_BDD_ITER_BUDGET", 1 << 20)
}

/// Default for the LATENCY bound's node half. Calibrated against every cone measured to DECIDE:
/// a consumer's 26-block sweep tops out at 31.0 M, but those reach their peak in 1-36 iterations;
/// the deepest decider (818 626 iterations) peaks at 7.98 M. So 10 M sits ABOVE every deep decider
/// and BELOW the shallow-wide ones, which the iteration half then spares.
///
/// **Calibrated against DESIGNS *and* CONTRAST TWINS — both populations, measured.** A consumer's
/// 26-block lane gives twin max **31 014 613** against design max **31 048 833**: the ceiling is the
/// same, so 10 M clears both (the shallow-wide cones are spared by the iteration half, not this one).
///
/// Twins had to be measured rather than assumed, because twin and design peaks are **uncorrelated**:
/// ratios run from **0.0×** (`affine_sampler`: a 22.9 M design, a 4 941 twin — a mutation that breaks
/// a datapath prunes the cone the property depended on) to **1 100×** (`video_timing`: a 7 250 design,
/// a 7 980 029 twin — and it is that twin, not any design, that sets the deepest-decider bound this
/// constant sits above). A calibration set of designs alone is not conservative; it is uncorrelated.
///
/// The iteration half was validated the same way: the two twins above 10 M converge in **12** and
/// **36** iterations, and `max iters seen` across 9 and 26 readings equals the iteration count AT the
/// peak — so no shallower-but-deeper evaluation hides under the maximum. Iteration counts are NOT
/// assumed to track a design's; `video_timing` goes from 1 iteration to 818 626 under mutation.
const FIXPOINT_NODE_SOFT_DEFAULT: usize = 10_000_000;

/// Default for the LATENCY bound's iteration half. Every measured WIDE decider converges in ≤ 36
/// iterations, so 5 000 spares them by two orders of magnitude while a non-converging counter is
/// still climbing at 8 190.
const FIXPOINT_ITER_SOFT_DEFAULT: usize = 5_000;

/// The LATENCY bound's iteration half: `MUNUNU_BDD_FIXPOINT_ITERS`, else
/// [`FIXPOINT_ITER_SOFT_DEFAULT`]. `0` disables the latency bound entirely (the arena-safety net
/// still applies).
fn fixpoint_iter_soft() -> usize {
    // B-1: `0` now DISABLES, as this function's doc comment has always claimed. The code
    // previously returned the DEFAULT for `0`, so the documentation was wrong about its own knob.
    match crate::adapter::env_var::read("MUNUNU_BDD_FIXPOINT_ITERS")
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(0) => usize::MAX,
        None => FIXPOINT_ITER_SOFT_DEFAULT,
        Some(n) => n,
    }
}

/// The LATENCY bound's node half: `MUNUNU_BDD_FIXPOINT_NODES`, else [`FIXPOINT_NODE_SOFT_DEFAULT`],
/// clamped to the arena-safety ceiling. Fires only in CONJUNCTION with the iteration half.
///
/// **Why a conjunction, and why not a single number.** mununu#553 tried four single scalars and a
/// consumer's 26-block / 536-reading sweep refuted every one on the same property — a 640x480
/// raster wrap, reproduced in-repo by `probe_553_raster_wrap_is_deep_and_wide` to within 0.1 %.
/// Deciders and non-deciders OVERLAP 6.2x in node count (a 31.0 M cone decides; a 5.0 M one never
/// does), so no node threshold orders them, and no iteration threshold does either (818 626
/// iterations decides; ~2^32 does not).
///
/// What DOES separate them is being large *and still growing*. A cone that reaches 31 M in 13
/// iterations has converged; one still climbing at 8 190 has not.
///
/// **This bound is about LATENCY, not decidability.** Deciding whether a fixpoint converges from a
/// prefix of it is not available to us. What is available is noticing that a run has passed the
/// envelope of every cone ever observed to converge, and stopping — deterministically, at the same
/// step on every machine. Measured on `twocount32`: bail at step 8 190 on three consecutive runs,
/// durations 291 / 283 / 262 s.
///
/// **Why it must exist at all.** Without it the exact engine grinds to the arena-safety ceiling —
/// ~44 000 iterations, hours — and `sv verify-auto` calls the engine DIRECTLY (verify_auto.rs:3158,
/// :4103), with no portfolio early-return to absorb it. The 15-minute per-property and 1-hour
/// whole-run wall budgets then fire instead, producing a host-dependent `unknown`: mununu#553's own
/// defect, one layer up. A generous bound does not merely cost time here, it reintroduces the bug.
fn fixpoint_node_budget() -> usize {
    match crate::adapter::env_var::read("MUNUNU_BDD_FIXPOINT_NODES")
        .and_then(|s| s.parse::<usize>().ok())
    {
        // `0` disables the latency bound's node half (⇒ it never fires); the arena-safety net
        // still applies, because exceeding the arena is not a budget question but a crash.
        Some(0) => usize::MAX,
        None => FIXPOINT_NODE_SOFT_DEFAULT,
        Some(n) => n,
    }
}

/// The exact-engine OPT-IN wall-clock backstop: `MUNUNU_BDD_TIME_BUDGET_MS`, **default `0` =
/// disabled** since mununu#553. It used to default to 10 s, which made the verdict depend on how
/// fast the host was: the same command could decide on one machine and report ⊥ on another, and the
/// report could not tell that ⊥ from a real one. Measured on a consumer's 71-check lane, turning it
/// off moved three properties and every one of them toward DECIDED — including an `AG EF`
/// recoverability guarantee on a block whose contract had read "TIER 3 IS THEREFORE NOT ESTABLISHED
/// FOR THIS BLOCK" since the card shipped. The clock was not buying speed, it was buying
/// abstentions. This remains for a caller who wants a hard time ceiling anyway — and says so in its
/// abstention message, because such a verdict is not reproducible.
fn exact_time_budget() -> Option<std::time::Duration> {
    let ms = crate::adapter::env_var::read("MUNUNU_BDD_TIME_BUDGET_MS")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    (ms != 0).then(|| std::time::Duration::from_millis(ms))
}

impl BddBitBlaster {
    /// Bail (→ `Err`, a graceful abstain that routes the caller to `--engine explicit`) once the
    /// live BDD node count passes the budget. `approx_num_inner_nodes` is O(1). Called at BOTH the
    /// start and end of every `eval_op`: the end guard catches the op that crossed the budget (the
    /// arena headroom absorbs it), the start guard stops the following op from running while over
    /// budget — together they keep the arena from ever actually filling, so OxiDD never returns
    /// `OutOfMemory` (whose `.unwrap()` panic would abort the process on the unwind of the
    /// exhausted manager, uncatchable by `catch_unwind`).
    /// mununu#543 — validate the BDD level invariant on one diagram: every child of a node sits
    /// at a STRICTLY GREATER level.
    ///
    /// This is the invariant OxiDD's `apply_bin` depends on and does not check. It takes cofactors
    /// only at `min(flevel, glevel)` and passes the other operand through unchanged, so the level
    /// strictly increases per step — and `SequentialRecursor::binary` is `#[inline(always)]`, so it
    /// is one stack frame per level. Depth is therefore bounded by the manager's level count, which
    /// the bit cap holds at ≤ `AUTO_CAP_CEILING` (192).
    ///
    /// A consumer measured 74,612 frames at an 8 MB stack and 598,904 at 64 MB — a ratio of 8.0269
    /// against a stack ratio of 8.0000, i.e. depth is a pure function of available stack. That is an
    /// UNBOUNDED descent, which 192 levels cannot produce, so the invariant is being violated
    /// somewhere. Reordering is excluded (no call site in this repo, and `Manager::reorder` needs
    /// `&mut` while the failing apply holds a shared borrow), and the level COUNT is measured
    /// correct (144/144 on their lift, no drift). A malformed diagram is what remains.
    ///
    /// **Deliberately ITERATIVE.** A recursive validator would overflow on exactly the diagram it
    /// exists to catch, and the visited set makes it terminate even on a cycle — the two failure
    /// shapes we cannot yet distinguish.
    ///
    /// Costs O(nodes) per call, so it is opt-in via `MUNUNU_VALIDATE_BDD_LEVELS=1`. Running it on
    /// each of OUR op results names the CONSTRUCTION site; validating inside the apply would only
    /// report that something upstream had already gone wrong.
    ///
    /// **UNPROVEN IN THE FIRING DIRECTION, and that is not fixable here.** The accept case is
    /// tested (`level_validation_accepts_a_well_formed_diagram`, on a genuine two-level diagram so
    /// the walk descends rather than bailing at a terminal). The REJECT case has no test, because a
    /// malformed node cannot be constructed through OxiDD's public API — `reduce` is what maintains
    /// the invariant, and nothing we can call bypasses it. A hand-rolled "test" comparing level
    /// numbers would assert arithmetic about its own fixture, not this walk; one was written and
    /// deleted rather than kept as coverage. So this validator is justified by the measured
    /// unbounded descent and by reading, and its detection is confirmed only when it fires on a
    /// real run.
    fn validate_levels(&self, f: &BDDFunction, what: &str) -> Result<(), String> {
        // mununu#543 — the production predicate: a child must be STRICTLY deeper.
        self.walk_levels(f, what, |parent, child| child <= parent)
    }

    /// The walk behind [`Self::validate_levels`], with the violation predicate INJECTED.
    ///
    /// Parameterised for one reason: it makes a **positive control** possible. A malformed
    /// diagram cannot be built through OxiDD's public API, so the reject direction has no data-side
    /// test — which left "operands are well-formed" and "this walk cannot detect the malformation"
    /// producing identical output. A consumer refused to read the first from a silent instrument
    /// with no demonstrated firing capability, correctly.
    ///
    /// Inverting the PREDICATE tests the instrument without needing malformed data: demand that
    /// children be strictly shallower, run on any well-formed diagram, and it must fire on the
    /// first inner node with children. If it stayed silent, the walk never visits children at all
    /// — a `Node::Inner` match that does not hold, a visited-set bug, an empty worklist — and every
    /// "no violation" result would mean nothing. See
    /// `level_validation_fires_when_the_predicate_is_inverted`.
    fn walk_levels(
        &self,
        f: &BDDFunction,
        what: &str,
        violates: impl Fn(oxidd::LevelNo, oxidd::LevelNo) -> bool,
    ) -> Result<(), String> {
        use oxidd::{Function, HasLevel, InnerNode, Manager, Node};
        // mununu#543 — oxidd's OWN node count for this diagram, taken BEFORE the shared borrow
        // below (`node_count` acquires the manager lock itself, so calling it inside would
        // re-enter). Compared against what the walk actually visits, to close the one assumption
        // the positive control cannot reach: an inverted predicate fires on the FIRST inner node
        // with children, so it proves the walk STARTS and reads levels — not that it is
        // EXHAUSTIVE. If a subgraph were being skipped, both predicates would behave exactly as
        // observed and a silent instrument could still be hiding the malformation. The consumer
        // named that gap; this measures it instead of believing it.
        //
        // `node_count` counts terminals too, so the walk records every visited node, terminals
        // included, and the two are directly comparable.
        let expected_nodes = f.node_count();
        self._manager.with_manager_shared(|m| {
            let root = f.as_edge(m);
            let mut seen: std::collections::HashSet<oxidd::NodeID> =
                std::collections::HashSet::new();
            // The explicit worklist that keeps this validator safe on a malformed diagram.
            let mut work: Vec<(oxidd::LevelNo, _)> = Vec::new();
            work.push((0, root));
            while let Some((_, edge)) = work.pop() {
                if !seen.insert(edge.node_id()) {
                    continue;
                }
                let Node::Inner(node) = m.get_node(edge) else {
                    continue; // a terminal ends the descent, but it is COUNTED above
                };
                let level = node.level();
                for child in node.children() {
                    let Node::Inner(cn) = m.get_node(child) else {
                        // A terminal child still has to be counted, or the exhaustiveness
                        // comparison below would under-count against `node_count`.
                        seen.insert(child.node_id());
                        continue;
                    };
                    let clevel = cn.level();
                    if violates(level, clevel) {
                        return Err(format!(
                            "symbolic bit-blaster: MALFORMED BDD while building {what} — a node at \
                             level {level} has a child at level {clevel}, which is not strictly \
                             deeper. `apply_bin` descends one frame per level and assumes this \
                             invariant, so it would recurse until the stack ends rather than \
                             terminate (mununu#543)"
                        ));
                    }
                    work.push((clevel, child));
                }
            }
            if seen.len() != expected_nodes {
                return Err(format!(
                    "symbolic bit-blaster: level validation visited {} of {expected_nodes} nodes \
                     while building {what} — the walk is NOT exhaustive, so its silence proves \
                     nothing about the unvisited part of the diagram (mununu#543)",
                    seen.len()
                ));
            }
            Ok(())
        })
    }

    fn check_node_budget(&self) -> Result<(), String> {
        // ORDERING HAZARD (found 2026-10-06, B2 of the engine-performance roadmap). `live` below
        // is `approx_num_inner_nodes`: ALLOCATED nodes, dead ones included, and OxiDD collects on
        // its own only at 95% of the arena. So a blaster op that runs AFTER a fixpoint judges the
        // fixpoint's garbage against ITS budget: `exact_bad_reachable` built the initial-state BDD
        // after `evaluate` and abstained with "2,752,513 of 2,097,152" while the arena was a
        // sixth full — in production, on `main`; it decided only when `MUNUNU_BDD_REPORT_PEAK`
        // was set, because that report's end-of-evaluation `gc()` happened to run first. The
        // guard keeps its allocation-volume semantics (collecting here turns a fast abstention
        // on a wide build into minutes of per-bit collections, measured); the rule is that every
        // blaster-side BDD a verdict needs is built BEFORE the fixpoint runs.
        // mununu#543 — read the LEVEL count alongside the node count. `add_bits` calls this once
        // per bit, so this runs inside the operation sequence that was measured overflowing, and
        // it is the cheapest place to catch variables appearing after build.
        // mununu#816 — the bit-blast BUILD polls the caller's run budget too (#804 left it
        // "bounded by the bit cap, not by time"): this guard runs at the start of every op and
        // once per bit of a wide op, so a build that outlives the budget stops at the next op
        // instead of at its end. A thread-local read is nothing next to an apply; unbounded
        // (the default) ⇒ never fires.
        if crate::adapter::run_budget::expired() {
            return Err(
                "symbolic bit-blaster: abstained on the caller's RUN budget (the per-property / \
                 per-run wall-clock budget installed by the caller) while building the BDD"
                    .to_string(),
            );
        }
        let (live, vars, levels) = self
            ._manager
            .with_manager_shared(|m| (m.approx_num_inner_nodes(), m.num_vars(), m.num_levels()));
        let accounted = self
            .declared_vars
            .load(std::sync::atomic::Ordering::Relaxed);
        if vars != accounted || levels != accounted {
            return Err(format!(
                "symbolic bit-blaster: the manager holds {vars} vars / {levels} levels but only \
                 {accounted} are accounted for — `apply_bin` recurses once per level, so its depth \
                 bound is no longer the bit cap and a single apply can overflow the stack \
                 (mununu#543)"
            ));
        }
        if self.report_levels {
            eprintln!("[mununu-bdd] op: live={live} vars={vars} levels={levels}");
        }
        if live > self.node_budget {
            return Err(format!(
                "abstained on the NODE budget ({live} of {} live BDD nodes) — the property's cone \
                 does not compress to a tractable BDD; raise MUNUNU_BDD_ARENA_NODES (which scales \
                 the node budget), {OTHER_ENGINE_REMEDY}",
                self.node_budget
            ));
        }
        Ok(())
    }

    /// Build the [`ExactModel`] for full-state 2-valued μ-calculus MC (D1). Pinned
    /// inputs (config concretization / reset-gating) are already constants in the
    /// bit-blasted design, so the `∃`/`∀` over the *remaining* free inputs is exact
    /// for the pinned model.
    pub fn exact_model(&self) -> Result<ExactModel, String> {
        self.exact_model_partitioned(&std::collections::HashSet::new())
    }

    /// P2.5-F — build the [`ExactModel`] with a TWO-PLAYER input partition: input cells whose symbol is
    /// in `controllable` become the controller's (`ctrl_cube`), the rest the environment's (`env_cube`).
    /// An empty set reproduces [`Self::exact_model`] (all inputs environment / single-agent). The
    /// partition drives [`ExactModel::cpre_controllable`] / [`ExactModel::cpre_environment`]; the
    /// single-agent `Control::All` pre-image still quantifies the whole `input_cube` and is unaffected.
    pub fn exact_model_partitioned(
        &self,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<ExactModel, String> {
        self.exact_model_partitioned_with_lift(controllable, &std::collections::HashSet::new())
    }

    /// [`Self::exact_model_partitioned`] with the inputs-in-the-state lift's next-frame inputs
    /// (mununu#661): an input cell named in `lifted_env_next` (`name$next`) goes to
    /// [`ExactModel::env_next_cube`] instead of the per-step environment cube.
    pub fn exact_model_partitioned_with_lift(
        &self,
        controllable: &std::collections::HashSet<String>,
        lifted_env_next: &std::collections::HashSet<String>,
    ) -> Result<ExactModel, String> {
        // State bit → next-state function (the same sub the abstract relation uses).
        let mut sub_vars: Vec<VarNo> = Vec::new();
        let mut sub_repl: Vec<BDDFunction> = Vec::new();
        for cell in &self.cells {
            if !cell.is_state {
                continue;
            }
            if let Some(next_fn) = self.next_funcs.get(&cell.symbol) {
                for (vn, f) in cell.varnos.iter().zip(next_fn.iter()) {
                    sub_vars.push(*vn);
                    sub_repl.push(f.clone());
                }
            }
        }
        // The input-bit cubes to quantify in the modal pre-image. `input_cube` is every input bit
        // (single-agent); `ctrl_cube` / `env_cube` split it by the two-player partition.
        let mut input_cube = self.tt.clone();
        let mut ctrl_cube = self.tt.clone();
        let mut env_cube = self.tt.clone();
        let mut env_next_cube = self.tt.clone();
        let mut input_varnos: Vec<VarNo> = Vec::new();
        for cell in &self.cells {
            if !cell.is_state {
                let is_ctrl = controllable.contains(&cell.symbol);
                let is_env_next = !is_ctrl && lifted_env_next.contains(&cell.symbol);
                input_varnos.extend(cell.varnos.iter().copied());
                for v in &cell.vars {
                    input_cube = oom(input_cube.and(v))?;
                    if is_ctrl {
                        ctrl_cube = oom(ctrl_cube.and(v))?;
                    } else if is_env_next {
                        env_next_cube = oom(env_next_cube.and(v))?;
                    } else {
                        env_cube = oom(env_cube.and(v))?;
                    }
                }
            }
        }
        let subst = if sub_vars.is_empty() {
            None
        } else {
            Some(Subst::new(sub_vars.clone(), sub_repl.clone()))
        };
        // Lever plan P6 — the Squarer's order for an all-1-bit-state design (the rank exists
        // for every state cell exactly then, or under the `circuit` engine order, which for 1-bit
        // cells is the same order).
        let state_cells = || self.cells.iter().filter(|c| c.is_state);
        let squarer_rank = (state_cells().all(|c| c.vars.len() == 1 && c.circuit_rank.is_some())
            && state_cells().next().is_some())
        .then(|| {
            state_cells()
                .flat_map(|c| {
                    c.varnos
                        .iter()
                        .map(move |&v| (v, c.circuit_rank.unwrap_or(0)))
                })
                .collect::<HashMap<VarNo, usize>>()
        });
        Ok(ExactModel {
            subst,
            state_varnos: sub_vars,
            next_fns: sub_repl,
            input_varnos,
            squarer_rank,
            squarer: std::cell::RefCell::new(None),
            squaring: crate::adapter::env_var::read("MUNUNU_BDD_SQUARING")
                .map(|v| v != "0")
                .unwrap_or(true),
            squaring_after_iters: SQUARING_AFTER_ITERS,
            input_cube,
            ctrl_cube,
            env_cube,
            env_next_cube,
            constraint: self.constraint_bdd.clone(),
            legal_next: std::cell::OnceCell::new(),
            stuck_loses: std::cell::RefCell::new(None),
            tt: self.tt.clone(),
            ff: self.ff.clone(),
            iter_budget: fixpoint_iter_budget(),
            iters: std::cell::Cell::new(0),
            work: std::cell::Cell::new(0),
            fixpoint_reuse: crate::adapter::env_var::read("MUNUNU_BDD_FIXPOINT_REUSE")
                .map(|v| v != "0")
                .unwrap_or(true),
            manager: self._manager.clone(),
            arena_safety_budget: self.arena_nodes * 8 / 10,
            node_soft: fixpoint_node_budget().min(self.arena_nodes * 8 / 10),
            iter_soft: fixpoint_iter_soft(),
            peak_nodes: std::cell::Cell::new(0),
            deadline: std::cell::Cell::new(
                exact_time_budget().map(|d| std::time::Instant::now() + d),
            ),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            env_deadline: exact_time_budget().map(|d| std::time::Instant::now() + d),
            restriction: std::cell::RefCell::new(None),
            early_exits: std::cell::Cell::new(0),
            collections: std::cell::Cell::new(0),
            last_step: std::cell::Cell::new(None),
            report_iters: crate::adapter::env_var::read("MUNUNU_REPORT_BDD_ITERS").is_some(),
            init_hint: std::cell::RefCell::new(None),
            reach_arena: reach_arena(),
            care_subst: std::cell::RefCell::new(None),
        })
    }

    /// The conjunction of the BDD variables of the STATE cells named in `symbols` (the sampled
    /// cells of the inputs-in-the-state lift); `None` when no such cell is in the cone.
    fn state_cube_of(
        &self,
        symbols: &std::collections::HashSet<String>,
    ) -> Result<Option<BDDFunction>, String> {
        let mut cube: Option<BDDFunction> = None;
        for cell in self
            .cells
            .iter()
            .filter(|c| c.is_state && symbols.contains(&c.symbol))
        {
            for v in &cell.vars {
                cube = Some(match cube {
                    Some(c) => oom(c.and(v))?,
                    None => v.clone(),
                });
            }
        }
        Ok(cube)
    }

    /// D1.3/D1.5 — the BDD of the design's **initial states**, per the BTOR2 format:
    /// a state with an `init <state> <value>` line is pinned to that value; a state
    /// with **no `init` line is left FREE**, because the format leaves its initial
    /// value unconstrained.
    ///
    /// **mununu#498 (sibling).** This used to pin an un-`init`ed state to all-zero
    /// (the `setundef -zero` convention). That made the modelled initial set a strict
    /// SUBSET of the design's, which is an UNDER-approximation: `Violated` stayed
    /// sound (the pinned state is a genuine initial state) but `Holds` did not — φ
    /// holding at one initial state says nothing about the others. mununu therefore
    /// disagreed with `btormc` / Pono, which follow the format (the btor2tools
    /// `noninitstate.btor2` case), and `exact_bad_reachable` had to *abstain* to stay
    /// honest. Modelling the initial set exactly removes the approximation, so BOTH
    /// directions are sound and no guard is needed.
    ///
    /// The SV path is unaffected: `reset_init::inject_reset_init` injects an `init`
    /// line for EVERY state cell of a reset-gated design before the model is built
    /// (all-or-nothing), so a lifted RTL design has no free-init state. With no
    /// reset declared the design is *documented* to choose its own power-up, which
    /// is what this now models.
    ///
    /// `Holds` iff EVERY initial state satisfies the property.
    pub fn initial_state_bdd(&self, file: &Btor2File) -> Result<BDDFunction, String> {
        // State-line nid → the value OPERAND of its `init` line (if any) — the operand, not
        // its bare nid: `init s -N` is BTOR2's bit-not shorthand (PR A5 — read by its absolute
        // id, `init s = ¬0` pinned `s` to 0 and a violated design was proved safe).
        let mut init_value: HashMap<Nid, Operand> = HashMap::new();
        for line in &file.lines {
            if let Node::Init { state, value, .. } = &line.node {
                init_value.insert(*state, *value);
            }
        }
        // State-line nid → the symbol `build()` assigned it. AR-S1 / #242 drift
        // guard: names go through the SAME `parser::resolve_leaf_symbol` the seam's
        // `leaf_cells` enumeration (and hence `build()`) uses, else the cell lookup
        // below misses on flattened yosys output (cell = `bit_cnt_d`, raw State
        // symbol = none → `state_<nid>`) and the register is left unconstrained — a
        // silently over-broad init.
        let symbols = crate::adapter::btor2::parser::collect_symbols(file);
        let mut sym_of_nid: HashMap<Nid, String> = HashMap::new();
        for line in &file.lines {
            if let Node::State { symbol, .. } = &line.node {
                let sym = crate::adapter::btor2::parser::resolve_leaf_symbol(
                    &symbols, line.nid, symbol, "state",
                );
                sym_of_nid.insert(line.nid, sym);
            }
        }
        let cell_of_sym: HashMap<&str, &Cell> = self
            .cells
            .iter()
            .filter(|c| c.is_state)
            .map(|c| (c.symbol.as_str(), c))
            .collect();

        let mut init = self.tt.clone();
        for line in &file.lines {
            if !matches!(line.node, Node::State { .. }) {
                continue;
            }
            let Some(sym) = sym_of_nid.get(&line.nid) else {
                continue;
            };
            let Some(cell) = cell_of_sym.get(sym.as_str()) else {
                continue;
            };
            // No `init` line ⇒ the format leaves this state's initial value
            // unconstrained, so contribute NO conjunct and leave its bits free.
            // (Pinning them to all-zero here was the mununu#498 sibling
            // under-approximation — see this method's doc comment.)
            let Some(op) = init_value.get(&line.nid) else {
                continue;
            };
            if !self.env.contains_key(&op.nid()) {
                continue; // the value node is outside the kept cone — leave the bits free
            }
            let value_bits = self.resolve(*op)?;
            for (var, val) in cell.vars.iter().zip(value_bits.iter()) {
                // state_bit ⟺ value_bit  =  ¬(state_bit XOR value_bit)
                let iff = oom(self.xor(var, val)?.not())?;
                init = oom(init.and(&iff))?;
                self.check_node_budget()?;
            }
        }
        Ok(init)
    }
}

impl ExactModel {
    /// `⊤` / `⊥` over the state-var frame (for fixpoint seeds + tests).
    pub fn tt(&self) -> &BDDFunction {
        &self.tt
    }
    pub fn ff(&self) -> &BDDFunction {
        &self.ff
    }

    /// `φ` pushed one step forward: each state bit ↦ its next-state function ⇒ a
    /// BDD over `(state, input)` = "the successor of this state under this input
    /// satisfies `φ`". Simultaneous substitution ⇒ the concrete next-state
    /// relation. `pub` so the D1.8 lasso extractor can pick a `φ`-preserving input.
    ///
    /// mununu#543 — fallible because the substitution is a **cone-sized** OxiDD operation on the
    /// μ-fixpoint's hot path, run once per iteration, and it can exhaust the arena. It used to
    /// `.unwrap()`. A consumer's RTL comment named this exact site (`symbolic_bitblast.rs:2305`,
    /// `OutOfMemory`) months before we looked, and mununu#542's sweep covered
    /// `abstract_relation_impl` and never reached it. An `Err` routes through
    /// `classify_engine_error` to `ResourceBudgetExceeded` ⇒ `unknown` — the honest verdict for
    /// "could not finish". A panic while the manager is exhausted aborts on the unwind instead,
    /// taking every other property in the process with it.
    pub fn to_next(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        // Lever A2 — under the reachable-state restriction the care-constrained functions give
        // the same successor on every reachable frame with a far smaller intermediate.
        if let Some(care) = self.care_subst.borrow().as_ref() {
            self.tick(1);
            return oom(phi.substitute(care));
        }
        match &self.subst {
            None => Ok(phi.clone()),
            Some(subst) => {
                self.tick(1);
                oom(phi.substitute(subst))
            }
        }
    }

    /// The ITERATION budget per model (tests; production reads `MUNUNU_BDD_ITER_BUDGET`).
    pub fn with_iteration_budget(mut self, n: usize) -> Self {
        self.iter_budget = n;
        self
    }

    /// M2 switch per model: memo + restart rule on (default) or the legacy evaluation.
    pub fn with_fixpoint_reuse(mut self, on: bool) -> Self {
        self.fixpoint_reuse = on;
        self
    }

    /// A2 switch per model: the squaring rescue on (default) or pure iteration.
    pub fn with_squaring(mut self, on: bool) -> Self {
        self.squaring = on;
        self
    }

    /// A2 — the iteration count a pure-reachability fixpoint must reach before the squaring
    /// rescue is tried (default [`SQUARING_AFTER_ITERS`]); `0` tries it first.
    pub fn with_squaring_after_iters(mut self, n: usize) -> Self {
        self.squaring_after_iters = n;
        self
    }

    /// Count `n` BDD operations issued to OxiDD (see [`Self::work_count`]).
    #[inline]
    fn tick(&self, n: u64) {
        self.work.set(self.work.get() + n);
    }

    /// The BDD operations issued so far by this model — the host-independent work measure
    /// (see the `work` field). Read it after [`Self::evaluate`].
    pub fn work_count(&self) -> u64 {
        self.work.get()
    }

    /// The fixpoint iterations run so far by this model, across every nested fixpoint of the
    /// evaluations it has performed.
    pub fn iteration_count(&self) -> usize {
        self.iters.get()
    }

    /// The states where the `constraint` is satisfiable by *some* input:
    /// `∃i. constraint(s,i)`. A valid constraint-respecting run only ever visits
    /// such states (a state with no admissible input is a dead end), so callers
    /// conjoin this into a *target* set (e.g. `bad`) to require the target itself
    /// be constraint-consistent. `tt` when unconstrained.
    pub fn constraint_satisfiable(&self) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        oom(self.constraint.exists(&self.input_cube))
    }

    /// mununu#852 — project a target predicate (`bad` / `good`) that may read a primary input down
    /// to a pure STATE set: `∃i. (phi(s,i) ∧ constraint(s,i))`. A target reads its inputs AT the
    /// target cycle, which must be INDEPENDENT of the transition inputs the modal pre-image
    /// ([`Self::diamond_pre`]) quantifies. Left free and fed to the `EF` fixpoint, the target's
    /// input bits are the same BDD variables [`Self::to_next`] carries through unsubstituted (it
    /// substitutes state vars only), so the pre-image's single `∃i` ties "the input the target
    /// reads" to "the input that drove the step into the target" — a false UNREACHABLE when the two
    /// cycles need different input values. Projecting here keeps them independent. The per-cycle
    /// `constraint` is conjoined BEFORE the projection so the witnessing input also respects the
    /// assume at the target cycle (btormc checks the constraint at the `bad` step too). A target
    /// with no input bits is unchanged up to the pre-existing `∧ constraint_satisfiable` filter,
    /// since `∃i.(phi ∧ constraint) = phi ∧ ∃i.constraint` when `phi` has no `i`.
    pub fn target_state_set(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        let with_constraint = oom(phi.and(&self.constraint))?;
        oom(with_constraint.exists(&self.input_cube))
    }

    /// `⟨⟩φ` — some **constraint-respecting** successor satisfies `φ`:
    /// `∃i. constraint(s,i) ∧ to_next(φ)`. `constraint = tt` (unconstrained) makes
    /// this the plain `∃i. to_next(φ)`, so an unconstrained design is unchanged.
    pub fn diamond_pre(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        self.tick(2);
        let target = oom(self.to_next(phi)?.and(self.legal_next()?))?;
        oom(oom(target.and(&self.constraint))?.exists(&self.input_cube))
    }

    /// mununu#656 — the successor-frame legality `to_next(∃i. constraint)` (see the field). With
    /// inputs in the state a `constraint` over an input is a predicate on the sampled cell, so
    /// the step that picks the next input must land on a frame that admits it: `□φ` over
    /// `(…, req = 1)` when `constraint !req` would otherwise read a frame the design forbids.
    fn legal_next(&self) -> Result<&BDDFunction, String> {
        if let Some(l) = self.legal_next.get() {
            return Ok(l);
        }
        let l = if self.constraint == self.tt {
            self.tt.clone()
        } else {
            self.to_next(&self.constraint_satisfiable()?)?
        };
        Ok(self.legal_next.get_or_init(|| l))
    }

    /// `[]φ` — **every constraint-respecting** successor satisfies `φ`:
    /// `∀i. constraint(s,i) ⟹ to_next(φ)` = `∀i. ¬constraint(s,i) ∨ to_next(φ)`.
    /// The dual of the constrained diamond; `constraint = tt` gives the plain
    /// `∀i. to_next(φ)`.
    pub fn box_pre(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        self.tick(3);
        let not_c = oom(self.constraint.not())?;
        // An illegal successor frame is not a successor: `¬legal(s') ∨ φ(s')`.
        let not_legal_next = oom(self.legal_next()?.not())?;
        let target = oom(not_legal_next.or(&self.to_next(phi)?))?;
        let implies = oom(not_c.or(&target))?;
        oom(implies.forall(&self.input_cube))
    }

    /// The environment moves that are legal: `{ (s, env) : ∃ ctrl. constraint(s, env, ctrl) }`.
    ///
    /// The rule for a `constraint` in a game (the maintainer's ruling of mununu#1537): whoever
    /// breaks a constraint loses. The environment moves first, so an input of its own that the
    /// controller cannot answer within the constraints is the environment's break, and it may not
    /// be played. To a legal one the controller has to answer within the constraints. A
    /// constraint over the inputs of both players needs no case of its own.
    fn legal_environment_moves(&self) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        oom(self.constraint.exists(&self.ctrl_cube))
    }

    /// The states where the environment has a legal move ([`Self::legal_environment_moves`]).
    /// At any other state every input breaks a constraint, whatever the controller does: by the
    /// rule the environment loses there, whatever the objective is.
    fn environment_can_move(&self) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        oom(self.legal_environment_moves()?.exists(&self.env_cube))
    }

    /// P2.5-F — the CONTROLLABLE PREDECESSOR `CPre_ctrl(φ)`: the states from which the controller can
    /// force the next state into `φ` against every legal environment move —
    /// `{ s : ∀ env, legal(s, env) → ∃ ctrl, constraint(s, env, ctrl) ∧ next(s, env, ctrl) ∈ φ }`.
    /// This is the two-player (synchronous, Mealy: environment moves, controller responds) analogue of
    /// [`Self::diamond_pre`], and the modal step of a controller-side game fixpoint. `Control::All`
    /// still uses `diamond_pre`; with no controllable inputs (`ctrl_cube = tt`) this degenerates to
    /// `box_pre` (the environment owns everything), the correct "controller cannot influence" reading.
    ///
    /// The controller responds AFTER seeing the environment move (`∃ctrl` inner, `∀env` outer).
    ///
    /// **Against `mu_calculus::ctrl_step`, the meaning of a `ctrl` guard on labelled transitions.**
    /// There the two players own different transitions of a state and one of them is taken; here
    /// both have a part in every step: an input of the environment, then one of the controller.
    /// Where the environment has a legal move the two ask the same question, "does the
    /// controller bring the next state into `φ`": the state has a step, and nobody can
    /// decline it, so what tells `[(ctrl = controllable)]` from `<(ctrl = controllable)>` there
    /// (waiting for the environment, a state with no move) does not occur. Both kinds are then
    /// this operator, and both kinds of `ctrl = environment` are [`Self::cpre_environment`], its
    /// negation dual, as the rulings on mununu#1521 ask. Pinned by
    /// `x1521_a_step_of_a_design_is_the_environments_move_then_the_controllers` (`tests/engine`).
    ///
    /// Where the environment has no legal move this operator is true for either kind: the
    /// environment has lost. That differs from `<(ctrl = controllable)>` at a state with no
    /// move, which nobody has broken a rule to reach.
    ///
    // SOUNDNESS: exact for the game of the rule in [`Self::legal_environment_moves`]. Against an
    // enumeration of the game, for constraints over the environment's inputs, the controller's,
    // both and the state, one and two of them, reach and recurrence:
    // `x1537_whoever_breaks_a_constraint_loses`.
    pub fn cpre_controllable(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        self.tick(3);
        // ∃ctrl: a constraint-respecting transition into φ (per state + environment move).
        let step = oom(self.to_next(phi)?.and(&self.constraint))?;
        // mununu#661 — ∀env_next INSIDE ∃ctrl: the controller commits before the environment's
        // next-frame choice for a lifted input (no look-ahead).
        let committed = oom(step.forall(&self.env_next_cube))?;
        let reachable = oom(committed.exists(&self.ctrl_cube))?;
        // ∀env: the controller has such a response to every legal environment move.
        let answered = oom(reachable.or(&oom(self.legal_environment_moves()?.not())?))?;
        let forced = oom(answered.forall(&self.env_cube))?;
        match self.stuck_loses.borrow().as_ref() {
            Some(stuck) => oom(forced.and(&oom(stuck.not())?)),
            None => Ok(forced),
        }
    }

    /// P2.5-F — the ENVIRONMENT PREDECESSOR `CPre_env(φ)`, the De Morgan dual of
    /// [`Self::cpre_controllable`]: the states from which the ENVIRONMENT can force `φ` against every
    /// legal answer — `{ s : ∃ env, legal(s, env) ∧ ∀ ctrl, constraint ⟹ next ∈ φ }`. Used for the
    /// environment side of the game (e.g. extracting the counterstrategy region when the controller
    /// loses).
    pub fn cpre_environment(&self, phi: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        self.tick(4);
        // ∃env: some legal environment move imposes that.
        let forced = oom(self.env_forcing_moves(phi)?.exists(&self.env_cube))?;
        match self.stuck_loses.borrow().as_ref() {
            Some(stuck) => oom(forced.or(stuck)),
            None => Ok(forced),
        }
    }

    /// P2.5-F (strategy extraction) — the `(state, ctrl-input)` pairs from which, WHATEVER legal move
    /// the environment makes, the controller's move is legal and lands the successor in `keep`:
    /// `∀env. legal → constraint ∧ next ∈ keep`. A single state's slice, projected onto the
    /// controllable inputs, is the controller's forced move there (env-oblivious / positional; with
    /// no environment inputs it is the whole move).
    pub fn ctrl_forcing_moves(&self, keep: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        let step = oom(self.to_next(keep)?.and(&self.constraint))?;
        // mununu#661 — robust to the environment's next-frame choice for a lifted input too.
        let committed = oom(step.forall(&self.env_next_cube))?;
        let answers = oom(committed.or(&oom(self.legal_environment_moves()?.not())?))?;
        oom(answers.forall(&self.env_cube))
    }

    /// Dual — the `(state, env-input)` pairs that are legal and from which, WHATEVER the controller
    /// answers within the constraints, the successor is in `keep`: `legal ∧ ∀ctrl. constraint ⟹
    /// next ∈ keep`. The environment's forcing moves, for the counterstrategy when the controller
    /// loses.
    pub fn env_forcing_moves(&self, keep: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        // mununu#661 — the environment picks a lifted input's next-frame value AFTER seeing the
        // controller's move (`∃env ∀ctrl ∃env_next`).
        let after_ctrl = oom(self.to_next(keep)?.exists(&self.env_next_cube))?;
        let not_c = oom(self.constraint.not())?;
        let forced = oom(oom(not_c.or(&after_ctrl))?.forall(&self.ctrl_cube))?;
        oom(forced.and(&self.legal_environment_moves()?))
    }

    // ---- Phase 2b: symbolic environment-strategy synthesis ----------------------------------------
    // `AG EF good` under an environment strategy. The environment OWNS the inputs, so `◇` = ∃input
    // (`diamond_pre`) is exactly Eve's controllable move; there is no adversary among the inputs (the
    // design is deterministic given inputs). The synthesis is a 1-player (control) game:
    //   R = EF(good)              — recoverable region (good reachable via SOME input path)
    //   S = νX. R ∧ ◇X            — the env can STAY in R forever (a safety game inside R)
    // `init ⊆ S` ⟺ the environment has a (positional) strategy maintaining `AG EF good` — from every
    // state on the strategy's path `good` stays reachable. This finds recovery disciplines that no
    // constant input-hold (Phase-2a slice 1) expresses: the safe move may differ per state.

    /// `EF good = μX. good ∨ ◇X` — the RECOVERABLE region (states from which `good` is reachable under
    /// some input path). Least fixpoint from ⊥. Mirrors [`BddBitBlaster::not_ef_p`] without the final
    /// negation.
    pub fn ef_region(&self, good: &BDDFunction) -> Result<BDDFunction, String> {
        let mut ef = self.ff.clone();
        loop {
            self.charge_iteration()?;
            let next = oom(good.or(&self.diamond_pre(&ef)?))?;
            if next == ef {
                return Ok(ef);
            }
            ef = next;
        }
    }

    /// `νX. r ∧ ◇X` — the ENV-MAINTAINABLE region within `r`: states from which the environment can
    /// pick inputs to STAY in `r` forever (Eve owns all inputs, `◇` = ∃input is her move). With
    /// `r = ef_region(good)` this is the set from which an environment strategy keeps `AG EF good`.
    /// Greatest fixpoint from ⊤.
    pub fn env_maintain_region(&self, r: &BDDFunction) -> Result<BDDFunction, String> {
        let mut s = self.tt.clone();
        loop {
            self.charge_iteration()?;
            let next = oom(r.and(&self.diamond_pre(&s)?))?;
            if next == s {
                return Ok(s);
            }
            s = next;
        }
    }

    /// The `(state, input)` pairs whose constraint-respecting successor lies in `keep`:
    /// `to_next(keep) ∧ constraint`. Conjoined with a state set, it is the strategy's admissible
    /// moves from those states — the raw material for extracting a concrete strategy witness.
    pub fn move_into(&self, keep: &BDDFunction) -> Result<BDDFunction, String> {
        oom(self.to_next(keep)?.and(&self.constraint))
    }

    /// `μX. (region ∧ target) ∨ (region ∧ ◇X)` — states in `region` from which `target` is reachable
    /// WITHOUT leaving `region`. Least fixpoint from the region-restricted seed. Used to gate an
    /// environment strategy's non-vacuity: from `init` inside the maintainable region `S`, can the
    /// environment reach a `¬good` state while staying in `S` (i.e. does the strategy genuinely LEAVE
    /// `good`, or does it vacuously sit on `good` forever)?
    pub fn ef_within(
        &self,
        region: &BDDFunction,
        target: &BDDFunction,
    ) -> Result<BDDFunction, String> {
        let seed = oom(target.and(region))?;
        let mut ef = seed.clone();
        loop {
            self.charge_iteration()?;
            let step = oom(region.and(&self.diamond_pre(&ef)?))?;
            let next = oom(seed.or(&step))?;
            if next == ef {
                return Ok(ef);
            }
            ef = next;
        }
    }

    /// D1.2 — evaluate a **2-valued** μ-calculus `formula` over the exact model,
    /// returning the BDD of states that satisfy it. No abstraction ⇒ the answer is
    /// definite (no `⊥`); the whole modal-μ fragment is decided exactly, bounded
    /// only by BDD size. `atoms` maps each predicate-atom name to its full-state
    /// BDD (the caller builds these via [`BddBitBlaster::predicate_bdd`]); an
    /// unresolved atom is `⊥` (empty set), never silently true.
    ///
    /// Modalities are **bare** `[]`/`<>` in D1.2 (the fragment the liveness
    /// showcase uses). Guarded / controllability / step-bounded modalities are an
    /// honest error — state-predicate guards over the exact relation are a D1.2b
    /// follow-up (they mirror [`AbstractRelation::guarded_relations`], 2-valued).
    /// Lever A — compute the forward reachable set from `init` ([`Squarer::forward_reach`]) and
    /// restrict every later [`Self::evaluate`] to it. `Err` is a refusal (no next-state functions,
    /// the relation or the set outgrew the Squarer's arena, the chain did not close): nothing is
    /// installed and evaluation proceeds unrestricted — the lever declines, it never guesses.
    pub fn install_reachable_restriction(&self, init: &BDDFunction) -> Result<usize, String> {
        self.install_reachable_restriction_within(init, reach_budget_ms())
    }

    /// [`Self::install_reachable_restriction`] with an explicit wall-clock budget for the
    /// forward-reach phase (a ladder's probe budget); the model's own deadline still caps it at a
    /// quarter of what is left.
    pub fn install_reachable_restriction_within(
        &self,
        init: &BDDFunction,
        budget_ms: u64,
    ) -> Result<usize, String> {
        // P5 — the Squarer carries three copies of every state bit plus the inputs; give it the
        // engine's ceiling rather than no cap at all.
        let squarer_vars = 3 * self.state_varnos.len() + self.input_varnos.len();
        if squarer_vars > 3 * HARD_BITBLAST_CEILING as usize + HARD_BITBLAST_CEILING as usize {
            return Err(format!(
                "reach: declined — the Squarer would need {squarer_vars} variables (3 copies of \
                 {} state bits + {} inputs), past the engine's ceiling",
                self.state_varnos.len(),
                self.input_varnos.len()
            ));
        }
        let mut slot = self.squarer.borrow_mut();
        if slot.is_none() {
            *slot = Some(Squarer::build(self, self.reach_arena.max(SQUARING_ARENA)));
        }
        let sq = slot
            .as_ref()
            .expect("the squarer slot is filled just above")
            .as_ref()
            .map_err(|e| e.clone())?;
        // The reach phase's clock: `MUNUNU_BDD_REACH_BUDGET_MS` (default 30 s), and never more
        // than a quarter of what is left on the model's own deadline.
        let now = std::time::Instant::now();
        let mut reach_deadline = now + std::time::Duration::from_millis(budget_ms);
        if let Some(model_dl) = self.deadline.get() {
            let quarter = now + model_dl.saturating_duration_since(now) / 4;
            reach_deadline = reach_deadline.min(quarter);
        }
        let (reach, steps) = sq.forward_reach(
            init,
            self,
            self.squaring_after_iters,
            self.iter_budget,
            Some(reach_deadline),
        )?;
        self.tick(steps as u64);
        // Lever A2 — constrain every next-state function to the care set `Reach ∧ constraint`.
        if !self.state_varnos.is_empty() {
            let care = oom(reach.and(&self.constraint))?;
            let mut memo: HashMap<(usize, usize), BDDFunction> = HashMap::new();
            let mut constrained = Vec::with_capacity(self.next_fns.len());
            for f in &self.next_fns {
                constrained.push(self.constrain(f, &care, &mut memo)?);
            }
            *self.care_subst.borrow_mut() =
                Some(Subst::new(self.state_varnos.clone(), constrained));
        }
        *self.restriction.borrow_mut() = Some(reach);
        Ok(steps)
    }

    /// The node id and level of a BDD's top node (`None` for a terminal).
    fn node_level(&self, f: &BDDFunction) -> (usize, Option<oxidd::LevelNo>) {
        use oxidd::{Function, HasLevel, Node};
        self.manager.with_manager_shared(|m| {
            let e = f.as_edge(m);
            match m.get_node(e) {
                Node::Inner(node) => (e.node_id(), Some(node.level())),
                Node::Terminal(_) => (e.node_id(), None),
            }
        })
    }

    /// Lever A2 — Coudert–Madre `constrain` (the generalised cofactor) `f ↓ c`: equal to `f`
    /// wherever `c` holds, and off `c` the value of the nearest care point along the variable
    /// order — the classic care-set simplification of a transition function. Memoised on the
    /// (f, c) node pair; `c = ⊥` leaves `f` as it is (an empty care set constrains nothing).
    fn constrain(
        &self,
        f: &BDDFunction,
        c: &BDDFunction,
        memo: &mut HashMap<(usize, usize), BDDFunction>,
    ) -> Result<BDDFunction, String> {
        if *c == self.tt || *c == self.ff {
            return Ok(f.clone());
        }
        let (fk, f_lvl) = self.node_level(f);
        let Some(f_lvl) = f_lvl else {
            return Ok(f.clone());
        };
        let (ck, c_lvl) = self.node_level(c);
        if let Some(done) = memo.get(&(fk, ck)) {
            return Ok(done.clone());
        }
        let lvl = match c_lvl {
            Some(l) => f_lvl.min(l),
            None => f_lvl,
        };
        let split = |g: &BDDFunction,
                     g_lvl: Option<oxidd::LevelNo>|
         -> Result<(BDDFunction, BDDFunction), String> {
            if g_lvl == Some(lvl) {
                g.cofactors()
                    .ok_or_else(|| "constrain: cofactors of an inner node".to_string())
            } else {
                Ok((g.clone(), g.clone()))
            }
        };
        let (f1, f0) = split(f, Some(f_lvl))?;
        let (c1, c0) = split(c, c_lvl)?;
        let out = if c0 == self.ff {
            self.constrain(&f1, &c1, memo)?
        } else if c1 == self.ff {
            self.constrain(&f0, &c0, memo)?
        } else {
            let hi = self.constrain(&f1, &c1, memo)?;
            let lo = self.constrain(&f0, &c0, memo)?;
            let x = self.manager.with_manager_shared(|m| {
                let v = m.level_to_var(lvl);
                oom(BDDFunction::var(m, v))
            })?;
            oom(x.ite(&hi, &lo))?
        };
        memo.insert((fk, ck), out.clone());
        Ok(out)
    }

    /// Lever B — give the evaluator the initial states so the root fixpoint can exit early.
    pub fn set_init_hint(&self, init: &BDDFunction) {
        *self.init_hint.borrow_mut() = Some(init.clone());
    }

    /// A per-request wall-clock deadline for this model's fixpoints (the justice verb's exact-rung
    /// time slice). Like `MUNUNU_BDD_TIME_BUDGET_MS`, it makes the ABSTENTION host-dependent; the
    /// verdicts it does reach are exact.
    pub fn set_deadline(&self, deadline: std::time::Instant) {
        self.deadline.set(Some(deadline));
    }

    /// Set (or clear) the per-attempt deadline; the process-wide one, if any, stays as a floor.
    pub fn set_deadline_opt(&self, deadline: Option<std::time::Instant>) {
        self.deadline.set(match (deadline, self.env_deadline) {
            (Some(a), Some(e)) => Some(a.min(e)),
            (a, e) => a.or(e),
        });
    }

    /// The cancellation handle for a concurrent rung ([`AbstentionKind::Cancelled`]).
    pub fn cancel_handle(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.cancel.clone()
    }

    /// Share a cancellation flag with this model.
    pub fn set_cancel(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.cancel = flag;
    }

    /// Collect the manager's garbage: the ladder's stages leave their iterates dead in the shared
    /// arena, and a witness extraction after them starts with the headroom a one-shot call had.
    pub fn collect_garbage(&self) {
        self.manager.with_manager_shared(|m| {
            m.gc();
        });
    }

    /// Lever A — drop an installed restriction (the next attempt runs unrestricted).
    pub fn clear_restriction(&self) {
        *self.restriction.borrow_mut() = None;
        *self.care_subst.borrow_mut() = None;
    }

    /// Lever B — drop the early-exit hint (the next attempt converges the root fixpoint).
    pub fn clear_init_hint(&self) {
        *self.init_hint.borrow_mut() = None;
    }

    /// Start a fresh attempt on the same model: the iteration and work counters restart so the
    /// budgets judge THIS attempt, not the sum of the ladder's stages.
    pub fn reset_counters(&self) {
        self.iters.set(0);
        self.work.set(0);
        self.early_exits.set(0);
        self.collections.set(0);
    }

    /// The installed restriction, if any (a cheap handle clone).
    fn restriction(&self) -> Option<BDDFunction> {
        self.restriction.borrow().clone()
    }

    /// Lever A — the installed restriction, for callers that inspect it (tests, reports).
    pub fn reachable_restriction(&self) -> Option<BDDFunction> {
        self.restriction()
    }

    /// `x ∧ Reach` when the restriction is installed, else `x`. Fallible (mununu#730): the
    /// conjunction is an OxiDD apply that can exhaust the arena — an `Err` is the NODE-budget
    /// abstention, never a panic.
    fn restrict(&self, x: BDDFunction) -> Result<BDDFunction, String> {
        match self.restriction() {
            Some(r) => oom(x.and(&r)),
            None => Ok(x),
        }
    }

    pub fn evaluate(
        &self,
        formula: &Formula,
        atoms: &HashMap<&str, BDDFunction>,
    ) -> Result<BDDFunction, String> {
        let mut bindings: HashMap<FormulaVarId, BDDFunction> = HashMap::new();
        let mut ctx = EvalCtx::new(formula, self.fixpoint_reuse);
        let t_eval = std::time::Instant::now();
        // mununu#816 — the step predictor starts fresh: the gap since the last `evaluate` is
        // not a step.
        self.last_step.set(None);
        let r = self.eval_node(formula, formula.root(), atoms, &mut bindings, &mut ctx);
        // M4 instrument (engine-performance roadmap) — the fixpoint half of a property's cost,
        // next to the bit-blast half printed by `BddBitBlaster::build_inner`.
        tracing::debug!(
            iterations = self.iters.get(),
            work = self.work.get(),
            elapsed_ms = t_eval.elapsed().as_millis() as u64,
            "exact fixpoint evaluate"
        );
        // mununu#553 INSTRUMENT — the PEAK live-node count this evaluation reached. This is the
        // measurement that has to size any node-based budget: our own corpus spans 82 k (fixtures)
        // to 590 k (a real `uart_msg_handler` lift), and a default calibrated on the fixtures alone
        // would silently kill the real verdict. One line per `evaluate`, off unless asked.
        //
        // ⚠️ VALID ONLY WHEN THE ARENA IS LARGER THAN THE CONE NEEDS. `approx_num_inner_nodes`
        // counts allocated-including-dead, so a too-small arena forces GC, GC reclaims dead nodes,
        // and the high-water mark comes out LOW — non-monotonically, so it cannot be corrected for.
        // Measured on one design at a fixed property, varying only the arena:
        //     arena 1,048,576 -> peak   801,404      arena 1,638,400 -> peak 1,245,185
        //     arena 1,310,720 -> peak   526,547      arena 2,097,152+ -> peak 1,638,401 (stable)
        // So a peak at or near the arena is a LOWER BOUND on the cone, not a measurement of it.
        // Raise `MUNUNU_BDD_ARENA_NODES` until the reading stops moving; only then read it as size.
        //
        // Reproducibility, stated with its limit. For a fixed (design, property, config) the peak
        // reproduces across runs — but NOT always byte-exactly: a consumer measured one property at
        // 7,980,029 / 7,979,366 / 7,979,343 across three runs (a 686-node spread, 0.009%) while a
        // second property in the same runs was byte-identical and the ITERATION counts were
        // identical in every case. So treat the peak as reproducible to ~0.01%, not to the byte,
        // and do not build anything on exact equality of node counts.
        // mununu#553 W-3'' — dump OxiDD's per-operation apply-cache counters. Built only under the
        // `oxidd-statistics` feature because the counters are atomics on the hot path: they perturb
        // the timings they exist to explain, so this is a diagnostic build, never a shipped one.
        //
        // The question it answers: a consumer block costs 10.9x the WORK under a different variable
        // order at 1.08x the node count. A cache that stops hitting is what that looks like, and
        // the hit RATE is the only one of the candidate explanations that measures the recursion's
        // behaviour rather than the diagram's shape.
        #[cfg(feature = "oxidd-statistics")]
        if crate::adapter::env_var::read("MUNUNU_BDD_STATS").is_some() {
            eprintln!("[mununu#553] --- OxiDD apply-cache counters ---");
            oxidd::bdd::print_stats();
        }
        if crate::adapter::env_var::read("MUNUNU_BDD_REPORT_PEAK").is_some() {
            // mununu#557 residue — the peak is ALLOCATED-INCLUDING-DEAD, so on a cone at GC
            // equilibrium it tracks the ARENA rather than the diagram (measured 84-90% occupancy
            // across 33 M / 67 M / 134 M arenas on one block).
            //
            // ⚠️ READ WHAT THIS SECOND NUMBER IS, because an earlier version of this comment got it
            // wrong. It is collected AFTER the fixpoint returns, so it counts what SURVIVES — the
            // transition relation and the persistent structures — NOT the property's cone, whose
            // working set is transient and already collected by the time we look.
            //
            // Demonstrated: two DIFFERENT properties on one design (`bank_open_q == 0`, 4
            // iterations; `wr_wait_q == 0`, 6 iterations) report BYTE-IDENTICAL live counts of
            // 1,037,805 cell-major / 4,831,066 interleaved. Two properties cannot share a diagram;
            // what they share is the relation.
            //
            // So the gap between the two numbers is NOT "the garbage". It is the transient
            // fixpoint working set, which was legitimately live AT the peak and is dead only now.
            // Measuring the true peak-live would require collecting AT the peak, which is exactly
            // what mununu#557's three abandoned attempts foundered on (live-lock).
            //
            // What it IS good for: the relation's size under the current variable order, which is
            // the structure every fixpoint operates over and is strongly order-dependent — 4.66x
            // smaller cell-major on the block above, at 5.17 s against 40.92 s.
            let live = self.manager.with_manager_shared(|m| {
                m.gc();
                m.num_inner_nodes()
            });
            eprintln!(
                "[mununu#553] exact fixpoint: peak {} ALLOCATED BDD nodes (incl. any awaiting \
                 collection — an UPPER BOUND on the cone, not a measurement of it); {live} live \
                 AFTER the fixpoint (this is the RESIDUAL — relation + persistent structures, NOT \
                 this property's cone, whose working set is already collected); in {} \
                 iteration(s), budget {}; work {} BDD ops",
                self.peak_nodes.get(),
                self.iters.get(),
                self.node_soft,
                self.work.get()
            );
        } else if crate::adapter::env_var::read("MUNUNU_BDD_REPORT_WORK").is_some() {
            // B2 (engine-performance roadmap) — the same counters WITHOUT the collection the peak
            // report runs to measure the residual. That `gc()` sweeps the whole arena table once
            // per evaluation; on the heat-check corpus it read as 16–25% of self time and
            // coloured every map. This line is what the measurement scripts turn on.
            eprintln!(
                "[mununu#553] exact fixpoint: peak {} ALLOCATED BDD nodes (no collection ran for \
                 this report — MUNUNU_BDD_REPORT_WORK); in {} iteration(s), budget {}; work {} BDD ops; \
                 reach-restricted {}; early exits {}; collections at the bound {}",
                self.peak_nodes.get(),
                self.iters.get(),
                self.node_soft,
                self.work.get(),
                self.restriction.borrow().is_some(),
                self.early_exits.get(),
                self.collections.get()
            );
        }
        r
    }

    /// Evaluate a specific sub-node `id` of `formula` to its state-set BDD (fresh
    /// bindings). D1.8b uses it to get the target-predicate BDD of a detected `AF p`.
    /// Sound only when `id` has no free fixpoint variables (the `AF` target doesn't).
    pub fn eval_at(
        &self,
        formula: &Formula,
        id: crate::mu_calculus::NodeId,
        atoms: &HashMap<&str, BDDFunction>,
    ) -> Result<BDDFunction, String> {
        let mut bindings: HashMap<FormulaVarId, BDDFunction> = HashMap::new();
        let mut ctx = EvalCtx::new(formula, self.fixpoint_reuse);
        self.eval_node(formula, id, atoms, &mut bindings, &mut ctx)
    }

    fn eval_node(
        &self,
        f: &Formula,
        id: crate::mu_calculus::NodeId,
        atoms: &HashMap<&str, BDDFunction>,
        bindings: &mut HashMap<FormulaVarId, BDDFunction>,
        ctx: &mut EvalCtx,
    ) -> Result<BDDFunction, String> {
        // M2 — a CLOSED subformula (no free fixpoint variable) has one value regardless of the
        // bindings in force, so it is computed once per `evaluate`. The case this exists for: the
        // inner `EF good` of `AG EF good` used to be re-run from ⊥ on EVERY outer iteration,
        // making the shared iteration budget pay the product of the two diameters, not their sum.
        let memoise = ctx.reuse && ctx.closed[id.0];
        if memoise && let Some(v) = ctx.memo.get(&id) {
            return Ok(v.clone());
        }
        let v = self.eval_node_uncached(f, id, atoms, bindings, ctx)?;
        if memoise {
            ctx.memo.insert(id, v.clone());
        }
        Ok(v)
    }

    fn eval_node_uncached(
        &self,
        f: &Formula,
        id: crate::mu_calculus::NodeId,
        atoms: &HashMap<&str, BDDFunction>,
        bindings: &mut HashMap<FormulaVarId, BDDFunction>,
        ctx: &mut EvalCtx,
    ) -> Result<BDDFunction, String> {
        // Lever A — with a restriction installed every set stays inside `Reach`: the leaves
        // (`true`, atoms), the complement and the modal results are conjoined with it; `∧`, `∨`
        // and the fixpoints are closed under `⊆ Reach` on their own.
        Ok(match f.node(id) {
            MuNode::True => self.restrict(self.tt.clone())?,
            MuNode::False => self.ff.clone(),
            MuNode::Predicate(name) => self.restrict(
                atoms
                    .get(name.as_str())
                    .cloned()
                    .unwrap_or_else(|| self.ff.clone()),
            )?,
            MuNode::Variable(v) => bindings.get(v).cloned().ok_or_else(|| {
                crate::adapter::owner::mununu_defect(&format!(
                    "formula variable #{} is unbound in the exact engine's evaluator",
                    v.index()
                ))
            })?,
            MuNode::Not(n) => {
                self.tick(1);
                // mununu#730 — `not` copies the operand's DAG (no complement edges), so it can
                // exhaust the arena like any apply: `oom` turns that into the NODE-budget
                // abstention the classifier attributes (`arena-overflow`); an `unwrap` here
                // panicked on a reach-portfolio member thread twice in the OpenTitan census.
                let inner = self.eval_node(f, *n, atoms, bindings, ctx)?;
                self.restrict(oom(inner.not())?)?
            }
            MuNode::And(a, b) => {
                let av = self.eval_node(f, *a, atoms, bindings, ctx)?;
                let bv = self.eval_node(f, *b, atoms, bindings, ctx)?;
                self.tick(1);
                oom(av.and(&bv))?
            }
            MuNode::Or(a, b) => {
                let av = self.eval_node(f, *a, atoms, bindings, ctx)?;
                let bv = self.eval_node(f, *b, atoms, bindings, ctx)?;
                self.tick(1);
                oom(av.or(&bv))?
            }
            MuNode::Modal {
                kind,
                guard,
                target,
            } => {
                // The exact engine supports bare `[]`/`<>` (single-agent) and the CONTROLLABILITY axis
                // (`Control::{Controllable, Environment}`, the two-player game — P2.5-F). Other guard
                // axes (labels / current / next / step-bounded) remain a follow-up.
                let control_only = *guard
                    == Guard {
                        control: guard.control,
                        ..Guard::default()
                    };
                if !control_only {
                    return Err(
                        "exact μ-calculus MC: only bare `[]`/`<>` and controllability (`ctrl`) \
                         modalities are supported — labels / state-predicate / step-bounded guards \
                         are a follow-up"
                            .into(),
                    );
                }
                let phi = self.eval_node(f, *target, atoms, bindings, ctx)?;
                let pre = match guard.control {
                    // Single-agent: box = ∀input, diamond = ∃input.
                    Control::All => match kind {
                        ModalKind::Box => self.box_pre(&phi)?,
                        ModalKind::Diamond => self.diamond_pre(&phi)?,
                    },
                    // Two-player: the controllability structure subsumes the box/diamond kind (matching
                    // the explicit reference `mu_calculus::ctrl_step`).
                    Control::Controllable => self.cpre_controllable(&phi)?,
                    Control::Environment => self.cpre_environment(&phi)?,
                };
                self.restrict(pre)?
            }
            MuNode::Mu { var, body } => {
                self.fixpoint(f, id, *var, *body, atoms, bindings, ctx, false)?
            }
            MuNode::Nu { var, body } => {
                self.fixpoint(f, id, *var, *body, atoms, bindings, ctx, true)?
            }
        })
    }

    /// Kleene iteration for a least (`greatest=false`, from `⊥`) or greatest
    /// (`greatest=true`, from `⊤`) fixpoint. Convergence is exact set equality —
    /// ROBDDs are canonical, so `==` is the fixpoint test, and over a finite state
    /// space it converges in ≤ |states| steps (the iteration *is* the ranking).
    /// B1 (engine-performance roadmap) — ONE iteration of ANY reachability loop on this model:
    /// count it and apply every guard — the deterministic ITERATION budget, the ARENA-SAFETY net,
    /// the LATENCY bound, the opt-in wall clock — with the same messages whichever loop charges it.
    /// Until B1 only [`Self::fixpoint`] was guarded; `ef_region`, `env_maintain_region`,
    /// `ef_within`, the `not_ef_p` / `eg_not_p` witness regions and the four witness reach-layer
    /// loops iterated with no budget at all.
    /// mununu#816 — record a fixpoint step's duration for [`Self::charge_iteration`]'s step
    /// predictor, and print it under `MUNUNU_REPORT_BDD_ITERS`.
    fn note_step(&self, step: usize, took: std::time::Duration) {
        self.last_step.set(Some(took));
        if self.report_iters {
            let live = self
                .manager
                .with_manager_shared(|m| m.approx_num_inner_nodes());
            eprintln!(
                "[mununu-bdd] step={step} total={} live={live} step_ms={}",
                self.iters.get(),
                took.as_millis()
            );
        }
    }

    fn charge_iteration(&self) -> Result<(), String> {
        {
            // Iteration budget — bail deterministically before a wide-counter diameter (`2^W`)
            // fixpoint hangs. Counted across ALL fixpoints in this `evaluate` (nested νμ share
            // the running total), so a bounded total work regardless of nesting.
            let n = self.iters.get() + 1;
            self.iters.set(n);
            if n > self.iter_budget {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the ITERATION budget ({n} > {}) — the \
                     property's reachable diameter is too large to bit-blast; raise \
                     MUNUNU_BDD_ITER_BUDGET, {OTHER_ENGINE_REMEDY}",
                    self.iter_budget
                ));
            }
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                // The flag says THAT the caller stopped this model, never why: a peer rung's
                // verdict raises it (the parallel policy), and so does the run budget once the
                // ladder is abandoned (`exact_ladder_within_run_budget`). The text names no
                // cause (mununu#1186); the caller knows it.
                return Err("symbolic bit-blaster: cancelled by the caller".into());
            }
            // mununu#804 — the caller's run budget (`run_budget`: the planner's per-property
            // budget, the HWMCC harness's per-instance budget, a rescue slice) is polled HERE,
            // every iteration, beside the opt-in deadline below. A budget that is installed and
            // not honoured is the silence class: bufferAlloc ran four hours under a 300 s budget,
            // one OxiDD collection every ~50 s, and reported `Unknown` without saying the budget
            // had passed. The thread-local read plus one `Instant::now()` is nothing next to a
            // pre-image. Unbounded (the default) ⇒ never fires.
            if crate::adapter::run_budget::expired() {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the caller's RUN budget (the per-property / \
                     per-run wall-clock budget installed by the caller) with the fixpoint still \
                     iterating at {n} steps"
                ));
            }
            // mununu#553 — the DETERMINISTIC work guard, and the one that now actually fires. The
            // iteration budget above bounds DEPTH; this bounds the SIZE of the set being iterated,
            // which is what distinguishes a deep-but-tractable cone (~3 nodes/iteration, converges)
            // from a reach-set that does not compress (~1220 nodes/iteration, unbounded).
            // `approx_num_inner_nodes` is an O(1) read — the bit-blasting guard already calls it
            // twice per op — so unlike the clock it is sampled EVERY iteration, which also makes
            // the abstention point exact rather than stride-quantised.
            let mut live = self
                .manager
                .with_manager_shared(|m| m.approx_num_inner_nodes());
            if live > self.peak_nodes.get() {
                self.peak_nodes.set(live);
            }
            // Lever D (HWMCC LIVE, 2026-10-11) — the count is ALLOCATED-INCLUDING-DEAD, so a run
            // near the bound may be carrying garbage, not iterates: measured, `cuhanoi10ro`'s
            // restricted fixpoint abstained at the SAME 15,736,332 as the unrestricted one. Between
            // ops (here) a collection is safe — the report line already runs one — so collect ONCE
            // before abstaining and judge the LIVE count. Rare by construction: it runs only when
            // the allocated count has crossed the bound.
            // Lever D — derived, not a switch: with a deadline the grind it can cause is bounded.
            if self.deadline.get().is_some() && live > self.arena_safety_budget {
                live = self.manager.with_manager_shared(|m| {
                    m.gc();
                    m.num_inner_nodes()
                });
                self.collections.set(self.collections.get() + 1);
            }
            // HARD arena-safety net. Exceeding the arena is not a budget question but a crash.
            if live > self.arena_safety_budget {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the ARENA-SAFETY bound ({live} of {} \
                     ALLOCATED BDD nodes — including any awaiting collection — at fixpoint step \
                     {n}) — continuing risks exhausting the OxiDD arena inside a single apply, \
                     which aborts the process uncatchably. This bound is about the RESOURCE, not \
                     the property: it says the run is near the arena, not that the cone is \
                     irreducible. Raise MUNUNU_BDD_ARENA_NODES",
                    self.arena_safety_budget
                ));
            }
            // LATENCY bound — WIDE *and* DEEP. Neither half alone separates the measured cases:
            // a 31 M-node cone DECIDES in 13 iterations, and an 818 626-iteration cone DECIDES at
            // 7.98 M. Only their conjunction picks out the shape that is both large and still
            // growing, which is the one that never converges.
            if live > self.node_soft && n > self.iter_soft {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the fixpoint LATENCY bound ({live} \
                     ALLOCATED BDD nodes past {}, at fixpoint step {n} past {}) — the reachable set is \
                     large and still growing, so it is not converging within budget. READ THE \
                     COUNT CAREFULLY: it is ALLOCATED nodes and INCLUDES nodes awaiting garbage \
                     collection, so it is an UPPER BOUND on the cone, not a measurement of it — \
                     measured, one cone read 1638401 allocated against 58415 live, 28x. This is \
                     therefore NOT a claim that the property's cone is irreducible; it is a claim \
                     that this run allocated past its budget. A cone at a collection equilibrium \
                     sits at 85-90% of whatever arena it is given, in which case the figure tracks \
                     the ARENA rather than the design. The bail POINT is DETERMINISTIC (same step \
                     on any machine); only its duration varies. Raise MUNUNU_BDD_FIXPOINT_NODES / \
                     MUNUNU_BDD_FIXPOINT_ITERS (and MUNUNU_BDD_ARENA_NODES past the arena-derived \
                     ceiling), {OTHER_ENGINE_REMEDY}",
                    self.node_soft, self.iter_soft
                ));
            }
            // OPT-IN wall-clock backstop (`MUNUNU_BDD_TIME_BUDGET_MS`, default OFF since #553 — it
            // made the verdict host-dependent). Still sampled on a STRIDE rather than every
            // iteration, because `Instant::now()` is not free the way the node read is.
            // Checked EVERY iteration since the HWMCC LIVE levers: an iteration of a wide νμ takes
            // seconds, so a 256-stride read the clock minutes late; `Instant::now()` is nothing
            // next to a pre-image.
            if let Some(dl) = self.deadline.get()
                && std::time::Instant::now() > dl
            {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the OPT-IN WALL-CLOCK budget (fixpoint \
                     still iterating at {n} steps). This budget is OFF by default and was enabled \
                     explicitly via MUNUNU_BDD_TIME_BUDGET_MS, so this abstention is \
                     NON-DETERMINISTIC — a faster or less busy machine may DECIDE the same \
                     property from the same command, and this ⊥ is not distinguishable in the \
                     report from a real one. Unset MUNUNU_BDD_TIME_BUDGET_MS for the deterministic \
                     fixpoint NODE budget instead, {OTHER_ENGINE_REMEDY}"
                ));
            }
            // mununu#816 — a fixpoint step is ONE uninterruptible OxiDD apply (oxidd 0.13 has no
            // cancellation), so the polls above fire only BETWEEN steps, and a step that starts
            // with less time left than it needs overruns the clock by its whole duration:
            // `vis_arrays_bufferAlloc` abstained at 60 s under a 60-s harness budget and ran
            // 27 min under a 300-s one — the bit-blast build took 12 s, every later minute was
            // inside one step, and the steps grow with the frontier. The frontier never shrinks,
            // so a step is refused BEFORE it starts when the caller's run budget could not hold
            // even the previous step. The overshoot is then bounded by one step's growth over its
            // predecessor instead of the next step's whole duration, and the abstention names
            // the step that would not fit. Only the RUN budget is predicted: the model's own
            // `deadline` (the ladder's rung slice, the opt-in `MUNUNU_BDD_TIME_BUDGET_MS`) keeps
            // its between-step poll so default ladder verdicts stay identical (the #804 choice).
            // No run budget installed, or no step measured yet in this `evaluate` ⇒ never fires.
            if let Some(last) = self.last_step.get()
                && let Some(left_ms) = crate::adapter::run_budget::current().remaining_ms()
                && std::time::Duration::from_millis(left_ms) < last
            {
                return Err(format!(
                    "symbolic bit-blaster: abstained on the caller's RUN budget before fixpoint \
                     step {n}: the previous step took {} ms and {left_ms} ms remain — a step is \
                     one uninterruptible BDD apply, so starting it would overrun the budget",
                    last.as_millis()
                ));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn fixpoint(
        &self,
        f: &Formula,
        node: crate::mu_calculus::NodeId,
        var: FormulaVarId,
        body: crate::mu_calculus::NodeId,
        atoms: &HashMap<&str, BDDFunction>,
        bindings: &mut HashMap<FormulaVarId, BDDFunction>,
        ctx: &mut EvalCtx,
        greatest: bool,
    ) -> Result<BDDFunction, String> {
        // M2 — the restart rule (Long, Browne, Clarke, Jha, Marrero 1997). A nested fixpoint that
        // mentions an outer variable is re-evaluated each time that variable moves. When the outer
        // and inner fixpoints have the SAME polarity the inner's previous value is a valid start:
        // the outer moves monotonically (ν descends, μ ascends), so the inner's function changes in
        // the same direction and its old fixpoint is a pre-fixpoint (ν) / post-fixpoint (μ) of the
        // new one, from which Kleene iteration converges to the new fixpoint. When the polarities
        // ALTERNATE the old value lies on the wrong side and the inner restarts from its seed;
        // `EvalCtx::reset_sets` names, per fixpoint node, the nested nodes to forget whenever it
        // produces a new approximant. Opt out with `MUNUNU_BDD_FIXPOINT_REUSE=0` (legacy evaluation).
        // Lever A — a ν starts from `Reach`, not `⊤`, when the restriction is installed.
        let seed = if greatest {
            self.restrict(self.tt.clone())?
        } else {
            self.ff.clone()
        };
        // Lever B — the ROOT fixpoint (Nots stripped) may exit once its init-restricted value is
        // fixed: a ν iterate disjoint from `init` only shrinks, a μ iterate containing `init` only
        // grows, and the verdict reads `init ∧ ¬sat` alone. The approximant returned agrees with
        // the fixpoint on `init`, which is all the caller looks at.
        let early_exit_init = if ctx.early_exit_node == Some(node) {
            self.init_hint.borrow().clone()
        } else {
            None
        };
        let mut x = match ctx.approx.get(&node) {
            Some(prev) if ctx.reuse => prev.clone(),
            _ => seed,
        };
        // NOT a frontier iteration — measured and reverted 2026-10-06 (A1 of the engine-performance
        // roadmap). `μX.(φ ∨ ◇X)` can be iterated as `X ∪ ◇(X_k \ X_{k-1})` and `νX.(φ ∧ □X)` as
        // `X \ ◇(X_{k-1} \ X_k)`, same sets, same iteration count — but AFTER M1 (one `Subst`, so
        // OxiDD's substitute cache serves the shared subgraphs of the full set) the frontier's premise
        // is gone, and computing the delta costs two full-set operations per step: raster 800 lines
        // 3.27 M → 4.91 M BDD ops and 5.4 → 6.3 s, twocount 2^17 4.4 → 6.5 s, forward 2^16
        // 2.5 → 2.8 s; the heat moved from `apply_ite` to the delta's `apply_bin`. Re-measure
        // before trying it again; the equivalence tests it needs are in the roadmap document.
        let mut local_iters = 0usize;
        let mut squaring_tried = false;
        loop {
            self.charge_iteration()?;
            // A2 — the squaring rescue. A pure-reachability fixpoint (`μX. p ∨ ◇X`, `νX. p ∧ □X`,
            // `p` closed) that is still iterating past the threshold is traversing a long chain
            // one step per iteration; its value is a transitive closure, which iterative squaring
            // reaches in O(log diameter) relational products. Tried once per fixpoint, under its
            // own budget; a refusal leaves the iteration exactly where it was.
            local_iters += 1;
            if self.squaring
                && !squaring_tried
                && local_iters > self.squaring_after_iters
                && let Some((p_node, greatest_shape)) = pure_reach_shape(f, body, var, ctx)
                && greatest_shape == greatest
            {
                squaring_tried = true;
                let p = self.eval_node(f, p_node, atoms, bindings, ctx)?;
                match self
                    .squared_reach(&p, greatest)
                    .and_then(|c| self.restrict(c))
                {
                    Ok(closed) => {
                        bindings.remove(&var);
                        if ctx.reuse {
                            ctx.approx.insert(node, closed.clone());
                        }
                        return Ok(closed);
                    }
                    Err(why) => tracing::debug!(why, "squaring rescue declined; iterating on"),
                }
            }
            // Lever plan P6 — the fair-EG ν past the threshold is peeling a counter one value per
            // iteration (its inner EU converges in two steps); the fair cycle is read off the
            // closure instead ([`Squarer::fair_cycle`]). Same budget and refusal rule as above.
            if self.squaring
                && !squaring_tried
                && greatest
                && local_iters > self.squaring_after_iters
                && let Some(lits) = fair_eg_shape(f, body, var, ctx)
            {
                squaring_tried = true;
                let literals = lits
                    .iter()
                    .map(|&l| self.eval_node(f, l, atoms, bindings, ctx))
                    .collect::<Result<Vec<_>, _>>()?;
                tracing::debug!(
                    literals = literals.len(),
                    iterations = local_iters,
                    "fair-EG rescue: attempting the closure"
                );
                match self
                    .fair_cycle_by_closure(&literals)
                    .and_then(|c| self.restrict(c))
                {
                    Ok(sat) => {
                        tracing::debug!(
                            literals = literals.len(),
                            iterations = local_iters,
                            "fair-EG rescue: the fair cycle read off the closure"
                        );
                        bindings.remove(&var);
                        if ctx.reuse {
                            ctx.approx.insert(node, sat.clone());
                        }
                        return Ok(sat);
                    }
                    Err(why) => tracing::debug!(why, "fair-EG rescue declined; iterating on"),
                }
            }
            bindings.insert(var, x.clone());
            let t_step = std::time::Instant::now();
            let next = self.eval_node(f, body, atoms, bindings, ctx)?;
            self.note_step(local_iters, t_step.elapsed());
            if next == x {
                bindings.remove(&var);
                if ctx.reuse {
                    ctx.approx.insert(node, next.clone());
                }
                return Ok(next);
            }
            if let Some(init) = &early_exit_init {
                self.tick(1);
                let fixed_on_init = if greatest {
                    oom(next.and(init))? == self.ff
                } else {
                    oom(init.and(&oom(next.not())?))? == self.ff
                };
                if fixed_on_init {
                    self.early_exits.set(self.early_exits.get() + 1);
                    bindings.remove(&var);
                    return Ok(next);
                }
            }
            x = next;
            // A new approximant of THIS fixpoint: every nested fixpoint on the far side of an
            // alternation is now starting from a value on the wrong side — forget it.
            if ctx.reuse
                && let Some(reset) = ctx.reset_sets.get(&node)
            {
                for m in reset {
                    ctx.approx.remove(m);
                }
            }
        }
    }

    /// A2 — `EF p` (`greatest = false`) or `AG p` (`greatest = true`) by iterative squaring of the
    /// transition relation, in the [`Squarer`]'s own manager. `AG p = ¬EF ¬p` under the same
    /// constrained diamond the iteration uses, so both come from one closure. `Err` is a refusal
    /// (the relation or its closure outgrew [`SQUARING_ARENA`]'s budget, or there is nothing to
    /// square); the caller iterates on. The first refusal is remembered on the model.
    fn squared_reach(&self, p: &BDDFunction, greatest: bool) -> Result<BDDFunction, String> {
        let mut slot = self.squarer.borrow_mut();
        if slot.is_none() {
            *slot = Some(Squarer::build(self, self.reach_arena.max(SQUARING_ARENA)));
        }
        let sq = slot
            .as_ref()
            .expect("the squarer slot is filled just above")
            .as_ref()
            .map_err(|e| e.clone())?;
        let closure = sq.closure()?;
        self.tick(sq.steps.get() as u64);
        if greatest {
            let not_p = oom(p.not())?;
            let ef = sq.reach_from(&closure, &not_p, self)?;
            oom(ef.not())
        } else {
            sq.reach_from(&closure, p, self)
        }
    }

    /// Lever plan P6 — `E_C G true` for the literal BDDs by [`Squarer::fair_cycle`]. `Err` is a
    /// refusal (as for [`Self::squared_reach`]); the caller iterates on.
    fn fair_cycle_by_closure(&self, literals: &[BDDFunction]) -> Result<BDDFunction, String> {
        let mut slot = self.squarer.borrow_mut();
        if slot.is_none() {
            *slot = Some(Squarer::build(self, self.reach_arena.max(SQUARING_ARENA)));
        }
        let sq = slot
            .as_ref()
            .expect("the squarer slot is filled just above")
            .as_ref()
            .map_err(|e| e.clone())?;
        let closure = sq.closure()?;
        self.tick(sq.steps.get() as u64);
        sq.fair_cycle(&closure, literals, self)
    }

    /// P2.2c #4 — the SOUND diameter PRE-PASS. Iterate the `EF(target)` least fixpoint
    /// (`μX.(target ∨ ◇X)`) from `⊥` for up to `k_max` diamond-preimage steps and report where it
    /// saturates. This runs the exact engine's OWN inner reachability fixpoint, bounded — so it
    /// *measures* the backward-reach diameter to `target` rather than guessing it from structure.
    ///
    /// It is the sound superset of [`ModelFacts::cone_counter_diameter_log2`]: a near target
    /// saturates in a few steps (`Saturated(small)`), and a wide-diameter recovery of ANY shape —
    /// an up-counter, a down-drain, a deep sequential chain — `ExceedsBound(k_max)`, with no
    /// over- or under-prediction (the counter proxy misses a diameter that is not a
    /// self-stepping register and over-fires on a counter-in-cone whose property does not traverse it; this cannot, because it evaluates the
    /// real transitions). Cheap: `k_max` preimages on the already-built relation, `k_max` small.
    ///
    /// USE: routing on the result is still a heuristic *cutoff* — `ExceedsBound(k_max)` soundly
    /// means the diameter > `k_max`, but concluding "the exact engine will not decide" requires
    /// `k_max` above the largest *decidable* diameter (empirically small; grinds run to the
    /// `1<<20` budget). So it is a sound estimator + a deadline/early-abort input, and — because
    /// `Saturated` means the `EF(target)` reach-set is now known — a decision short-cut on the
    /// cheap path. Not memoized (varies per target).
    ///
    /// [`ModelFacts::cone_counter_diameter_log2`]: crate::adapter::btor2::model_facts::ModelFacts::cone_counter_diameter_log2
    pub fn reach_diameter_to(
        &self,
        target: &BDDFunction,
        k_max: usize,
    ) -> Result<DiameterEstimate, String> {
        let mut x = self.ff.clone();
        for depth in 0..k_max {
            // ◇x under the exact modal preimage (∃ inputs, constraint-respecting), then
            // `target ∨ ◇x` — the monotone `EF(target)` step. Saturation `next == x` is exact
            // (ROBDDs are canonical), and the depth at saturation IS the reach diameter.
            let pre = self.diamond_pre(&x)?;
            let next = oom(target.or(&pre))?;
            if next == x {
                return Ok(DiameterEstimate::Saturated(depth));
            }
            x = next;
        }
        Ok(DiameterEstimate::ExceedsBound(k_max))
    }
}

/// D1.3 — the definite verdict of exact symbolic model checking: a property
/// `Holds` iff every initial state satisfies it, else it is `Violated` (there is a
/// reachable-from-init counterexample class). 2-valued — the exact engine never
/// returns `⊥`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExactVerdict {
    Holds,
    Violated,
}

/// D1.4 — rewrite every register name in a [`PredicateExpr`] through `resolve`
/// (the `BtorSts::resolve_register` alias→canonical map), so an atom over a
/// user-visible name binds against the bit-blasted state cell.
fn resolve_predicate_expr_registers(
    expr: &PredicateExpr,
    resolve: &impl Fn(&str) -> String,
) -> PredicateExpr {
    match expr {
        PredicateExpr::Cmp {
            register,
            op,
            value,
        } => PredicateExpr::Cmp {
            register: resolve(register),
            op: *op,
            value: *value,
        },
        PredicateExpr::CmpReg { lhs, op, rhs } => PredicateExpr::CmpReg {
            lhs: resolve(lhs),
            op: *op,
            rhs: resolve(rhs),
        },
        PredicateExpr::CmpRegAddend {
            lhs,
            op,
            rhs,
            addend,
            width,
        } => PredicateExpr::CmpRegAddend {
            lhs: resolve(lhs),
            op: *op,
            rhs: resolve(rhs),
            addend: *addend,
            width: *width,
        },
        PredicateExpr::And(a, b) => PredicateExpr::And(
            Box::new(resolve_predicate_expr_registers(a, resolve)),
            Box::new(resolve_predicate_expr_registers(b, resolve)),
        ),
        PredicateExpr::Or(a, b) => PredicateExpr::Or(
            Box::new(resolve_predicate_expr_registers(a, resolve)),
            Box::new(resolve_predicate_expr_registers(b, resolve)),
        ),
        PredicateExpr::Select {
            array,
            index,
            op,
            value,
        } => PredicateExpr::Select {
            array: resolve(array),
            index: resolve(index),
            op: *op,
            value: *value,
        },
        PredicateExpr::Not(a) => {
            PredicateExpr::Not(Box::new(resolve_predicate_expr_registers(a, resolve)))
        }
    }
}

/// R-F5.6 — collect every register name a [`PredicateExpr`] references (already resolved to
/// canonical cell names). These are the seed atoms for the cone-of-influence keep-set that
/// restricts the bit-blaster to the property's cone (used by both the exact engine and, via
/// `symbolic_engine`, the symbolic cube-BDD engine).
pub(crate) fn collect_predicate_registers(
    expr: &PredicateExpr,
    out: &mut std::collections::HashSet<String>,
) {
    match expr {
        PredicateExpr::Cmp { register, .. } => {
            out.insert(register.clone());
        }
        PredicateExpr::CmpReg { lhs, rhs, .. } | PredicateExpr::CmpRegAddend { lhs, rhs, .. } => {
            out.insert(lhs.clone());
            out.insert(rhs.clone());
        }
        PredicateExpr::And(a, b) | PredicateExpr::Or(a, b) => {
            collect_predicate_registers(a, out);
            collect_predicate_registers(b, out);
        }
        PredicateExpr::Select { array, index, .. } => {
            // Both the array cell AND the index register must be kept in-cone.
            out.insert(array.clone());
            out.insert(index.clone());
        }
        PredicateExpr::Not(a) => collect_predicate_registers(a, out),
    }
}

/// The exact engine's cone SEED ATOMS for a formula — the register names its predicate atoms
/// reference (via [`collect_predicate_registers`]). These seed the cone-of-influence keep-set
/// that sets how many register+input bits the exact engine must bit-blast; the planner reads
/// them (with `ModelFacts::cone_bits`) to predict a cone-over-cap Skip and pick pinnable
/// inputs (P2.2). This is the UNRESOLVED extraction (no alias canonicalization) —
/// diagnostic-grade for the planner's cost estimate; the exact engine additionally resolves
/// aliases for its authoritative keep-set. An atom-free formula yields no seeds ⇒ the caller
/// treats the whole design as the cone.
pub(crate) fn formula_seed_atoms(formula: &Formula) -> Vec<String> {
    let mut regs: std::collections::HashSet<String> = std::collections::HashSet::new();
    for node in formula.nodes() {
        if let MuNode::Predicate(name) = node
            && let Ok(expr) = parse_predicate_atom_bool(name)
        {
            collect_predicate_registers(&expr, &mut regs);
        }
    }
    let mut v: Vec<String> = regs.into_iter().collect();
    v.sort();
    v
}

/// Directly decide whether ANY `bad` property of a BTOR2 design is REACHABLE from the reset
/// state — the native HWMCC safety question (a reachable `bad` = the safety property is VIOLATED,
/// "SAT" in competition terms; unreachable = "UNSAT" / safe). This bridges an ARBITRARY `bad`
/// circuit (not just a register-value predicate, which [`exact_symbolic_verdict`] requires) to the
/// exact engine: it ORs the `bad` nodes' 1-bit BDDs and evaluates `EF(bad) = μY. (bad ∨ ◇Y)` over
/// the full bit-blasted transition relation, then tests whether the modelled reset state lies in
/// it. The exact analogue of btormc's bad-reachability — the oracle the reachability differential
/// + the portfolio coverage study compare against.
///
/// Returns `Ok(true)` (reachable / SAT / unsafe), `Ok(false)` (unreachable / UNSAT / safe), or an
/// `Err` (undecided) when the design is over the bit cap, carries an unsupported op, or has
/// `constraint`/`fair` lines. **The constraint guard is a soundness requirement:** this engine
/// does not restrict reachability to constraint-satisfying runs, so on a constrained design it
/// would OVER-approximate (report a spuriously-reachable `bad` that btormc, honouring the
/// constraint, calls safe). Refusing to decide there keeps every verdict it DOES emit sound.
pub fn exact_bad_reachable(btor2_content: &str) -> Result<bool, String> {
    use crate::mu_calculus::parser as mu_parser;
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("exact bad-reachability: parse: {}", e.message))?;

    // `constraint` (assume) is now modelled soundly: the bit-blaster folds every
    // constraint into `ExactModel`'s pre-image (`diamond_pre` / `box_pre`), so the
    // `EF(bad)` fixpoint below ranges only over constraint-respecting runs — no
    // over-approximation, no refusal. `fair` is irrelevant to a finite safety
    // reachability query (it constrains infinite justice runs) and is ignored.
    let bad_ops: Vec<Operand> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Bad { signal } => Some(*signal),
            _ => None,
        })
        .collect();
    if bad_ops.is_empty() {
        return Err("exact bad-reachability: the design has no `bad` property".into());
    }

    let bb = BddBitBlaster::build(&file)?; // cap-guarded: a wide design ⇒ Err ⇒ undecided
    // OR the `bad` nodes' 1-bit BDDs into a single "some bad holds" state set.
    let mut bad = bb.ff.clone();
    for op in &bad_ops {
        let bits = bb.resolve(*op)?;
        let b = bits
            .into_iter()
            .next()
            .ok_or_else(|| "exact bad-reachability: a `bad` signal has zero width".to_string())?;
        bad = oom(bad.or(&b))?;
    }

    let model = bb.exact_model()?;
    // mununu#852 — project the `bad` target to a pure STATE set BEFORE the `EF` fixpoint:
    // `∃i. (bad(s,i) ∧ constraint(s,i))`. `bad` may read a primary input combinationally; left
    // free, its input bits are the SAME BDD variables the modal pre-image ([`diamond_pre`])
    // quantifies for the transition, so the one-step `∃i` would tie "the input `bad` reads at its
    // cycle" to "the input that drove the step into that state" — a false UNREACHABLE when the
    // counterexample needs different input values at the two cycles (the shrunk 18-line design in
    // the mununu#852 regression test). The joint
    // conjunction with the per-cycle `constraint` keeps the old consistency guarantee: the `bad`
    // target is itself constraint-consistent (btormc checks the assume at the `bad` step too), and
    // an unconstrained, input-free `bad` is unchanged since `∃i.(bad ∧ tt) = bad`.
    let bad = model.target_state_set(&bad)?;
    let formula = mu_parser::parse("mu Y. (BAD or <> Y)").expect("EF(bad) formula parses");
    let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
    atoms.insert("BAD", bad);
    // Built BEFORE the fixpoint: see the ordering hazard on `check_node_budget`.
    let init = bb.initial_state_bdd(&file)?;
    let reach = model.evaluate(&formula, &atoms)?;
    let reachable = oom(init.and(&reach))? != bb.ff;

    // BOTH directions are sound since mununu#498's sibling fix: `initial_state_bdd`
    // models the design's initial set EXACTLY (a state with no `init` line is left
    // free, per the BTOR2 format) rather than pinning un-`init`ed registers to 0.
    // The engine therefore no longer has to refuse an UNREACHABLE verdict on a
    // free-init design — the case that used to abstain (btor2tools `noninitstate`,
    // where btormc reaches `bad` from a non-zero initial value the pinned model
    // could not see) is now DECIDED, and decided the same way btormc decides it.
    Ok(reachable)
}

/// D1.3 — exact full-state symbolic μ-calculus model checking end-to-end: parse the
/// BTOR2, bit-blast it, evaluate `formula` over the exact model (2-valued, no
/// abstraction), and return the initial-state verdict. Atoms in `formula` are
/// register-comparison predicates (`(reg op val)`) resolved via
/// [`parse_predicate_expr`] → [`BddBitBlaster::predicate_bdd`]; an atom that does
/// not parse is an error (never silently `⊥`). Bounded by BDD size, not by the
/// explicit-state cap: decides the whole modal-μ fragment (safety, `AG EF`,
/// `AF`-liveness, GR(1)) exactly, where predicate abstraction may return `⊥`.
pub fn exact_symbolic_verdict(
    btor2_content: &str,
    formula: &Formula,
) -> Result<ExactVerdict, String> {
    exact_symbolic_verdict_with_witness(btor2_content, formula).map(|(v, _)| v)
}

/// D1.8b — like [`exact_symbolic_verdict`], but on a `Violated` verdict for a bare
/// `AF p`-shaped property (`μX. (p ∨ [] X)`) it also returns a concrete
/// [`StallLasso`] counterexample: the reachable `¬p` stall witnessing that liveness
/// fails from the reset state. The witness is `None` when the verdict is `Holds`,
/// when `formula` is not that shape, or when the stall is not reachable *at* the
/// initial state (a reachable-but-not-initial stall — the `AG AF` case — is a future
/// extension of [`BddBitBlaster::exact_stall_lasso`]).
pub fn exact_symbolic_verdict_with_witness(
    btor2_content: &str,
    formula: &Formula,
) -> Result<(ExactVerdict, Option<StallLasso>), String> {
    verdict_with_witness_catching(
        btor2_content,
        formula,
        &std::collections::HashSet::new(),
        &ExactSymbolicOptions::default(),
    )
}

/// Options for the exact-symbolic engine — thread-safe per-invocation overrides
/// for behaviours that were previously env-var-only (introduced 2026-08 for the
/// antecedent shadow opt-out, which is gone; the shape stayed for the knobs since).
#[derive(Debug, Clone, Copy)]
pub struct ExactSymbolicOptions {
    /// Read by nothing since mununu#677 — the mununu#476 antecedent shadow synthesis it
    /// switched was removed (it checked a `|=>` consequent one cycle late; the
    /// inputs-in-the-state lift, [`Self::input_state_enabled`], supersedes it). Kept so that
    /// `--no-antecedent-shadow` / `no_antecedent_shadow` / `MUNUNU_NO_ANTECEDENT_SHADOW` are
    /// still accepted; the refusal those used to restore is `input_state_enabled: false`.
    pub antecedent_shadow_enabled: bool,
    /// mununu#602 — use the whole-register (signal-level) cone of influence instead of the
    /// bit-level default. The differential switch; the default reads `MUNUNU_COI=signal`.
    pub signal_level_coi: bool,
    /// mununu#629 — propagate a same-cycle antecedent's constant through the consequent's cone
    /// (`AG(sig == K -> C(sig))` ≡ `AG(sig == K -> C[sig := K])`), so a field read through an
    /// address mux is bit-blasted as the selected arm. Default `true`; `false` (or the
    /// process-global `MUNUNU_NO_ANTECEDENT_PROPAGATE=1`) leaves the formula as lifted — the
    /// differential switch. See [`crate::adapter::btor2::antecedent_propagation`].
    pub antecedent_propagate_enabled: bool,
    /// mununu#656 — inputs in the state: a property that reads a primary input (or a signal
    /// combinationally driven by one) is evaluated over the product `(s, i)` — the registers with
    /// the input sampled in that cycle — instead of being refused. `false` restores the refusal
    /// (the differential switch; `--no-input-state`, `no_input_state: true`,
    /// `MUNUNU_NO_INPUT_STATE=1`). On the two-player path (mununu#661) only the UNCONTROLLABLE
    /// inputs the atoms reach are lifted, and their next-frame values are quantified AFTER the
    /// controller's move (`∀env ∃ctrl ∀env_next`), so the controller gains no look-ahead; a
    /// controllable input folded into the state would be fixed before the controller moves, so
    /// an atom reaching one stays refused by name.
    pub input_state_enabled: bool,
    /// Lever A (HWMCC LIVE) — restrict the fixpoint evaluation to the forward reachable set
    /// ([`ExactModel::install_reachable_restriction`]) on the ONE attempt a one-shot call makes.
    /// Default `false`: the planner applies it as a stage of [`exact_ladder`] (after a short
    /// unrestricted attempt), never as a global, because its cost is per property and its payoff is
    /// shape-dependent (measured: every instance it helped closed its reachable set in ≤ 3.3 s).
    pub reach_restrict: bool,
    /// Lever B — the root fixpoint exits once its init-restricted value is fixed
    /// ([`ExactModel::set_init_hint`]). Default `true`: a verdict path reads `init ∧ ¬sat` only.
    /// `false` for a caller that needs the CONVERGED set (a strategy extraction).
    pub early_exit: bool,
    /// A wall-clock budget for THIS request's fixpoints ([`ExactModel::set_deadline`]); `None` =
    /// only the process-wide `MUNUNU_BDD_TIME_BUDGET_MS`, if any. The justice verb's `--rung both`
    /// uses it so the exact rung leaves the l2s rung its share.
    pub time_budget_ms: Option<u64>,
    /// Plan P3 `CapLadder` — an explicit bit cap for this request (clamped to the 1024-bit
    /// ceiling), overriding the auto-cap and `MUNUNU_BDD_MAX_BITS`. `None` = the default cap.
    pub max_bits: Option<u32>,
    /// Plan P3 `CapLadder` — when `prepare` abstains on the BIT CAP, retry once at the 1024-bit
    /// ceiling under a bounded budget ([`CAP_LADDER_MS`]). Off by default: a raised cone costs a
    /// wide arena, so the retry is for the ⊥ re-plan's rescue passes, where the alternative is ⊥.
    pub cap_ladder: bool,
}

impl Default for ExactSymbolicOptions {
    fn default() -> Self {
        Self {
            antecedent_shadow_enabled: true,
            signal_level_coi: signal_level_coi_from_env(),
            antecedent_propagate_enabled: true,
            input_state_enabled: true,
            reach_restrict: false,
            early_exit: true,
            time_budget_ms: None,
            max_bits: None,
            cap_ladder: false,
        }
    }
}

/// P0 — the typed reading of an exact-engine abstention / refusal message. The engine's
/// messages are the user-facing record and stay as they are; this is the planner's key for a
/// reactive operator (retry restricted, raise the cap, hand the property to another rung),
/// so every abstention site is pinned to one variant by `every_abstention_message_classifies`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbstentionKind {
    /// The cone is wider than the bit cap — a prepare-time refusal; only a cap raise helps.
    BitCap,
    /// The fixpoint allocated past the arena-safety bound — the shape the reachable-state
    /// restriction targets.
    ArenaSafety,
    /// The iteration budget — a long chain; the ranking engine or squaring, not the restriction.
    IterationBudget,
    /// The node-and-iteration latency bound.
    Latency,
    /// The wall clock (process-wide or per-request) — host-dependent; the attempt was cut, not refuted.
    Deadline,
    /// The caller cancelled: another rung decided first, or the run budget abandoned the ladder.
    /// The message does not say which (mununu#1186).
    Cancelled,
    /// An atom pins or reaches a primary input — a soundness refusal; another engine, not a retry.
    RefusedInputAtom,
    /// The reachable-state restriction declined (budget, arena, chain) — evaluation proceeds unrestricted.
    ReachDeclined,
    /// The arena overflowed while building (OxiDD out of memory) — the cone does not compress.
    ArenaOverflow,
    /// Anything else (a parse error, an unsupported construct).
    Other,
}

/// P0 — classify an abstention message (see [`AbstentionKind`]).
pub fn abstention_kind(message: &str) -> AbstentionKind {
    let m = message;
    if m.contains("abstained on the BIT CAP") {
        AbstentionKind::BitCap
    } else if m.contains("ARENA-SAFETY bound") {
        AbstentionKind::ArenaSafety
    } else if m.contains("abstained on the ITERATION budget") {
        AbstentionKind::IterationBudget
    } else if m.contains("fixpoint LATENCY bound") {
        AbstentionKind::Latency
    } else if m.contains("WALL-CLOCK budget")
        || m.contains("per-request deadline")
        || m.contains("RUN budget")
    {
        AbstentionKind::Deadline
    } else if m.contains("cancelled by the caller") {
        AbstentionKind::Cancelled
    } else if m.contains("combinationally driven by primary input")
        || m.contains("references primary input")
        || m.contains("unwritten bits the RTL front-end left undriven")
    {
        AbstentionKind::RefusedInputAtom
    } else if m.starts_with("reach:") || m.starts_with("squaring:") {
        AbstentionKind::ReachDeclined
    } else if m.contains("arena overflow") || m.contains("OutOfMemory") || m.contains("NODE budget")
    {
        AbstentionKind::ArenaOverflow
    } else {
        AbstentionKind::Other
    }
}

/// Whether a retry on the same session can still change the answer: a refusal and a cap are
/// final for this model; a budget, the arena or a cut deadline are not.
impl AbstentionKind {
    pub fn is_retryable(self) -> bool {
        !matches!(
            self,
            Self::BitCap | Self::RefusedInputAtom | Self::Cancelled | Self::Other
        )
    }

    /// The kebab-case label a report carries (`exact_abstention` on the recoverability verbs,
    /// both surfaces): one string per variant, pinned distinct by
    /// `abstention_kind_labels_are_distinct` so a consumer can key on it.
    pub fn label(self) -> &'static str {
        match self {
            Self::BitCap => "bit-cap",
            Self::ArenaSafety => "arena-safety",
            Self::IterationBudget => "iteration-budget",
            Self::Latency => "latency",
            Self::Deadline => "deadline",
            Self::Cancelled => "cancelled",
            Self::RefusedInputAtom => "refused-input-atom",
            Self::ReachDeclined => "reach-declined",
            Self::ArenaOverflow => "arena-overflow",
            Self::Other => "other",
        }
    }
}

/// mununu#602 — `MUNUNU_COI=signal` selects the whole-register cone (the pre-#602 granularity).
pub(crate) fn signal_level_coi_from_env() -> bool {
    crate::adapter::env_var::read("MUNUNU_COI").is_some_and(|v| v.eq_ignore_ascii_case("signal"))
}

/// Opts-accepting variant of [`exact_symbolic_verdict`]. Same semantics; the
/// only per-call knob today is [`ExactSymbolicOptions::antecedent_shadow_enabled`].
pub fn exact_symbolic_verdict_with_options(
    btor2_content: &str,
    formula: &Formula,
    opts: &ExactSymbolicOptions,
) -> Result<ExactVerdict, String> {
    verdict_with_witness_catching(
        btor2_content,
        formula,
        &std::collections::HashSet::new(),
        opts,
    )
    .map(|(v, _)| v)
}

/// Opts-accepting variant of [`exact_symbolic_verdict_with_witness`].
pub fn exact_symbolic_verdict_with_witness_and_options(
    btor2_content: &str,
    formula: &Formula,
    opts: &ExactSymbolicOptions,
) -> Result<(ExactVerdict, Option<StallLasso>), String> {
    verdict_with_witness_catching(
        btor2_content,
        formula,
        &std::collections::HashSet::new(),
        opts,
    )
}

/// P2.5-F — the SOUND-POSTURE two-player game model: exclude the CLOCK and RESET from the adversary.
/// The raw lifted BTOR2 carries `clk`/`rst` as free primary inputs, so a two-player game treats them as
/// ADVERSARIAL — the environment can FREEZE THE CLOCK (hold `clk` constant → the design never advances)
/// or HOLD RESET (→ the FSM sticks in reset), making the reachability game spuriously unrealizable for a
/// MODELING reason, not a functional one. In real synchronous verification the clock ticks and reset is a
/// controlled posture. This transform models that: hold the DECLARED reset(s) (`resets`, `--reset
/// SIGNAL=low|high` / API `resets`: the post-reset `init` written in, each reset tied inactive —
/// [`crate::adapter::btor2::reset_init::hold_declared_resets`]) and PIN the clock(s) to a constant — so
/// the game is over the FUNCTIONAL inputs only. With no reset declared none is held and nothing is
/// inferred (mununu#1342: the reset used to be the input the design's structure suggested, and a
/// functional input named like one was taken from the adversary): the reset stays the environment's.
/// Returns the content unchanged when nothing is declared and no clock is found.
///
/// **Soundness:** reset-released + reset-init IS the design's normal operational start (the same
/// operational model the recoverability path uses); the clock is near-dangling in an `async2sync`-lifted
/// design, so pinning it is a no-op on the transition. The resulting verdict/strategy is the genuine
/// FUNCTIONAL game, free of the clock-freeze / reset-hold artifacts. Opt-in (the raw model is preserved
/// for callers that want the literal all-inputs-adversarial reading).
pub fn game_sound_posture_model(
    btor2_content: &str,
    resets: &[(String, u64)],
) -> Result<String, String> {
    use crate::adapter::btor2::ast::Node;
    // The declared reset(s), held: post-reset `init` first, so tying the reset inactive does not
    // leave a HAVOC initial state (the reset would otherwise set the start state).
    let m =
        crate::adapter::btor2::reset_init::hold_declared_resets(btor2_content, resets, &[])?.btor2;
    let Ok(file) = crate::adapter::btor2::parser::parse(&m) else {
        return Ok(m);
    };
    let symbols = crate::adapter::btor2::parser::collect_symbols(&file);
    let mut pins: Vec<(String, u64)> = Vec::new();
    // Clock(s): pin to 0 — near-dangling in async2sync, so this excludes any residual clock-gating from
    // the adversary without changing functional behaviour.
    let is_clock = |s: &str| -> bool {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "clk" | "clock" | "ck" | "i_clk" | "clk_i" | "iclk" | "clki"
        )
    };
    for line in &file.lines {
        if let Node::Input { .. } = &line.node
            && let Some(name) = symbols.get(&line.nid)
            && is_clock(name)
        {
            pins.push((name.clone(), 0));
        }
    }
    if pins.is_empty() {
        return Ok(m);
    }
    Ok(crate::adapter::btor2::pin::pin_inputs_to_constants(&m, &pins).0)
}

/// mununu#1342 — the lines a game report owes its reader about the reset posture, one wording for
/// the CLI and the API: the declared resets held, or, when the caller asked for the clock-and-reset
/// posture (`assume_clock_reset`) and declared none, that none was held and how to declare one.
/// Empty when no reset is declared and no posture was asked for.
pub fn game_posture_notes(resets: &[(String, u64)], assume_clock_reset: bool) -> Vec<String> {
    if !resets.is_empty() {
        vec![format!(
            "the declared reset(s) are held inactive from the state they leave: {}",
            crate::adapter::btor2::reset_init::held_reset_labels(resets).join(", ")
        )]
    } else if assume_clock_reset {
        vec![
            "no reset was declared, so none is held: every reset input is the environment's, \
             and it can hold the design in reset. Declare the reset with `--reset \
             SIGNAL=low|high` on `btor2 game` (API `resets`), the level at which it is \
             active; nothing is inferred."
                .to_string(),
        ]
    } else {
        Vec::new()
    }
}

/// P2.5-F — decide a Control-tagged μ-calculus `formula` on the TWO-PLAYER exact game, with
/// `controllable` naming the controller's input signals (the rest are the environment's). The
/// formula's `<(ctrl=controllable)>` / `[(ctrl=controllable)]` modalities are evaluated by the
/// controllable predecessor ([`ExactModel::cpre_controllable`]); `Control::All` modalities remain the
/// single-agent pre-image. `Holds` iff the controller wins from the initial state (the specification is
/// realizable under the partition). Same engine, cone restriction, and soundness posture as
/// [`exact_symbolic_verdict`]; the explicit engine (`gr1.rs` / `evaluator.rs`) is the differential
/// oracle.
pub fn exact_two_player_verdict(
    btor2_content: &str,
    formula: &Formula,
    controllable: &[&str],
) -> Result<ExactVerdict, String> {
    let set: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    verdict_with_witness_catching(
        btor2_content,
        formula,
        &set,
        &ExactSymbolicOptions::default(),
    )
    .map(|(v, _)| v)
}

/// P2.5-F — is the controllable-reachability game to `good` REALIZABLE? Builds the reachability formula
/// `μX. (good ∨ ⟨ctrl⟩X)` and decides it via [`exact_two_player_verdict`]. Unlike
/// [`exact_two_player_strategy`] (which extracts a state-INDEXED strategy and so requires `good` to name a
/// STATE register), this needs only the VERDICT — so `good` may be a combinational OUTPUT or a RELATIONAL
/// atom (`full_o == 1`, `wptr == rptr`), exactly the datapath targets a FIFO-class design uses. `good` is
/// any atom the exact engine's `predicate_bdd` resolves (state cell, named combinational output, or a
/// `REG op REG`/`REG op VALUE` comparison). `Ok(true)` = the controller wins from the initial state.
pub fn exact_two_player_reach_realizable(
    btor2_content: &str,
    good: &str,
    controllable: &[&str],
) -> Result<bool, String> {
    let formula_str = format!("mu X. (({good}) || <(ctrl = controllable)> X)");
    let formula = crate::mu_calculus::parser::parse(&formula_str)
        .map_err(|e| format!("exact two-player reach: parsing `{formula_str}`: {e}"))?;
    Ok(exact_two_player_verdict(btor2_content, &formula, controllable)? == ExactVerdict::Holds)
}

/// mununu#1537 — does a game that the controller wins need a state where the environment has no
/// legal input? There every input breaks a `constraint` of the file, so by the rule (whoever
/// breaks a constraint loses) the environment has lost. Such a win says as much about the
/// constraints as about the design: it is often one constraint that the design cannot keep.
///
/// Asks the game a second time with such states lost for the controller, the initial one
/// included. `false` at once for a file with no `constraint`.
///
/// engine: `exact-symbolic` ROBDD (OxiDD), the fixpoint of the verdict on the same model.
pub fn exact_two_player_win_needs_a_stuck_environment(
    btor2_content: &str,
    good: &str,
    recurrence: bool,
    controllable: &[&str],
) -> Result<bool, String> {
    let ctrl = "<(ctrl = controllable)>";
    // `<ctrl> true` is "the environment can move" in this question, and true in the verdict's.
    let formula = if recurrence {
        format!("nu Z. (mu Y. ((({good}) && {ctrl} Z) || {ctrl} Y))")
    } else {
        format!("mu X. ((({good}) && {ctrl} true) || {ctrl} X)")
    };
    Ok(!game_won_past_a_stuck_environment(
        btor2_content,
        &formula,
        controllable,
    )?)
}

/// Whether the initial state satisfies the game `formula` when a state where the environment has
/// no legal input is lost for the controller.
fn game_won_past_a_stuck_environment(
    btor2_content: &str,
    formula: &str,
    controllable: &[&str],
) -> Result<bool, String> {
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("exact two-player MC: {}", e.message))?;
    let constrained = file
        .lines
        .iter()
        .any(|l| matches!(l.node, crate::adapter::btor2::ast::Node::Constraint { .. }));
    let parsed = crate::mu_calculus::parser::parse(formula)
        .map_err(|e| format!("exact two-player MC: parsing `{formula}`: {e}"))?;
    if !constrained {
        return Ok(
            exact_two_player_verdict(btor2_content, &parsed, controllable)? == ExactVerdict::Holds,
        );
    }
    let set: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    let opts = ExactSymbolicOptions::default();
    catching_an_arena_overflow(|| {
        use oxidd::BooleanFunctionQuant;
        let session = ExactSession::prepare(btor2_content, &parsed, &set, &opts)?;
        if session.init == session.bb.ff {
            return Ok(false);
        }
        let mut can_move = session.exact.environment_can_move()?;
        if let Some(sampled) = &session.game_sampled_cube {
            can_move = oom(can_move.exists(sampled))?;
        }
        *session.exact.stuck_loses.borrow_mut() = Some(oom(can_move.not())?);
        let (verdict, _) = session.attempt(&AttemptOptions::from_options(&opts))?;
        Ok(verdict == ExactVerdict::Holds)
    })
}

/// The note a game report owes when the controller's win needs a state where the environment has no
/// legal input ([`exact_two_player_win_needs_a_stuck_environment`]), one wording for the CLI and
/// the API: an entry of `notes`, and the report's `no_legal_input`, which the strict reading takes
/// its reason from. `None` when the controller does not win or wins without one.
pub fn game_stuck_environment_note(
    btor2_content: &str,
    good: &str,
    recurrence: bool,
    controllable: &[&str],
    realizable: bool,
    under_fault: bool,
) -> Option<String> {
    if !realizable {
        return None;
    }
    let winner = if under_fault {
        "the attack"
    } else {
        "the controller"
    };
    match exact_two_player_win_needs_a_stuck_environment(
        btor2_content,
        good,
        recurrence,
        controllable,
    ) {
        Ok(false) => None,
        Ok(true) => Some(format!(
            "{winner} wins only because the environment is left with no legal input: in some state \
             every input breaks a `constraint` of the file, and who breaks a constraint loses. \
             Check that the constraints can be met in every state of the design"
        )),
        Err(e) => Some(format!(
            "not checked whether {winner} wins only because the constraints leave the environment \
             no legal input in some state: {e}"
        )),
    }
}

/// P2.5-F — is the controllable-RECURRENCE (Büchi) game "visit `good` INFINITELY OFTEN" REALIZABLE?
/// Builds the recurrence formula `νZ. μY. ((good ∧ ⟨ctrl⟩Z) ∨ ⟨ctrl⟩Y)` and decides it via
/// [`exact_two_player_verdict`] — the nested `νμ` is the genuine Büchi winning region (the exact engine
/// evaluates the two-player nested fixpoint soundly; validated by known answer in
/// `tests/exact_two_player_game.rs::controllable_recurrence_holds_iff_environment_cannot_starve`). Like
/// [`exact_two_player_reach_realizable`], `good` may be any atom `predicate_bdd` resolves (state cell,
/// combinational output, or a relation — a FIFO's `full_o == 1`). `Ok(true)` = the controller can force
/// `good` recurrently against every environment strategy from the initial state.
///
/// This is the OBJECTIVE primitive; a fairness ENVIRONMENT assumption `GF a → GF good` (rescuing an
/// unrealizable recurrence game) is a SEPARATE follow-up that requires the transition-relativized CPre
/// (Klein–Pnueli / Bloem GR(1) input-fairness) — a naive νμν with an input-predicate conjunct is UNSOUND
/// because an input is not part of the state.
pub fn exact_two_player_buchi_realizable(
    btor2_content: &str,
    good: &str,
    controllable: &[&str],
) -> Result<bool, String> {
    let formula_str = format!(
        "nu Z. (mu Y. ((({good}) && <(ctrl = controllable)> Z) || <(ctrl = controllable)> Y))"
    );
    let formula = crate::mu_calculus::parser::parse(&formula_str)
        .map_err(|e| format!("exact two-player recurrence: parsing `{formula_str}`: {e}"))?;
    Ok(exact_two_player_verdict(btor2_content, &formula, controllable)? == ExactVerdict::Holds)
}

/// P2.5-F — is the RECURRENCE game `GF good` REALIZABLE UNDER the FAIRNESS environment assumption
/// `GF assume` (the GR(1) 1-pair objective `GF assume → GF good`)?
///
/// **Soundness — why the assumption is LATCHED, not written into the formula.** `assume` is typically a
/// PRIMARY-INPUT predicate (`incr_rptr_i == 0`); an input is not part of the state, so it cannot appear
/// directly in a state-fairness fixpoint (a naive νμν with an input-predicate conjunct would be
/// unsound — the input is ∀/∃-quantified by the surrounding CPre and the fixpoint types are muddled).
/// We latch the assumption event into a fresh 1-bit state `mununu_assume_prev`
/// ([`crate::adapter::btor2::bad_monitor::emit_latched_predicate_state`]) — a pure monitor for which
/// `GF(mununu_assume_prev == 1) ⟺ GF assume` — and decide the STATE-fairness GR(1) 1-pair game
///
/// ```text
/// νZ. μY. νX. ( (good ∧ ⟨ctrl⟩Z) ∨ ⟨ctrl⟩Y ∨ (mununu_assume_prev == 0 ∧ ⟨ctrl⟩X) )
/// ```
///
/// EXACTLY via [`exact_two_player_verdict`] (Piterman–Pnueli–Sa'ar). The νX "stall" branch captures the
/// system winning for free when the assumption is only finitely satisfied; when the environment plays
/// `assume` infinitely often the stall is disabled infinitely often, forcing μ-progress to `good`. A
/// definite verdict is exact and transfers to the concrete game. With a trivially-true assumption the
/// νX branch vanishes and this reduces to [`exact_two_player_buchi_realizable`].
///
/// engine: `exact-symbolic` ROBDD (OxiDD), triple-nested νμν two-player fixpoint over the
/// assumption-latched model. `Ok(true)` = the controller wins `GF assume → GF good`.
pub fn exact_two_player_gr1_realizable(
    btor2_content: &str,
    good: &str,
    assume: &crate::adapter::btor2::concrete_oracle::OracleAtom,
    controllable: &[&str],
) -> Result<bool, String> {
    let latched = crate::adapter::btor2::bad_monitor::emit_latched_predicate_state(
        btor2_content,
        assume,
        false,
    )
    .map_err(|e| format!("exact two-player GR(1): latching the assumption: {e}"))?;
    let latch = crate::adapter::btor2::bad_monitor::ASSUME_PREV_SYMBOL;
    let formula_str = format!(
        "nu Z. (mu Y. (nu X. ((({good}) && <(ctrl = controllable)> Z) || <(ctrl = controllable)> Y \
         || (({latch} == 0) && <(ctrl = controllable)> X))))"
    );
    let formula = crate::mu_calculus::parser::parse(&formula_str)
        .map_err(|e| format!("exact two-player GR(1): parsing `{formula_str}`: {e}"))?;
    Ok(exact_two_player_verdict(&latched, &formula, controllable)? == ExactVerdict::Holds)
}

/// P2.5-F — is `GF good` REALIZABLE under a CONJUNCTION of fairness assumptions
/// `GF a_1 ∧ … ∧ GF a_m` (the multi-pair GR(1) objective `(⋀_i GF a_i) → GF good`)? Used when NO single
/// justice assumption rescues an unrealizable recurrence game but a SET of them does (the fairness analog
/// of [`crate::adapter::recoverability`]'s reach conjunctive slice).
///
/// **Soundness.** Each input assumption `a_i` is LATCHED into its own monitor state
/// `mununu_assume_prev_i` (same pure-monitor argument as [`exact_two_player_gr1_realizable`], one latch
/// per assumption), so `GF(mununu_assume_prev_i == 1) ⟺ GF a_i`. The controller then wins the
/// STATE-fairness MULTI-pair GR(1) game (Piterman–Pnueli–Sa'ar), decided EXACTLY by
/// [`exact_two_player_verdict`]:
///
/// ```text
/// νZ. μY. ⋁_i νX_i. ( (good ∧ ⟨ctrl⟩Z) ∨ ⟨ctrl⟩Y ∨ (mununu_assume_prev_i == 0 ∧ ⟨ctrl⟩X_i) )
/// ```
///
/// The `⋁_i` over per-assumption `νX_i` "stall" branches encodes "the system wins if `good` recurs OR
/// SOME assumption `a_i` is satisfied only finitely often" (`(⋀ GF a_i) → GF good` ≡ `GF good ∨ ⋁_i
/// FG ¬a_i`). For `m = 1` it reduces exactly to [`exact_two_player_gr1_realizable`]; for `m = 0` (no
/// assumption) to [`exact_two_player_buchi_realizable`]. `Ok(true)` = the controller wins under the
/// conjunction. engine: `exact-symbolic` ROBDD (OxiDD) over the `m`-latch model.
pub fn exact_two_player_gr1_conjunction_realizable(
    btor2_content: &str,
    good: &str,
    assumes: &[crate::adapter::btor2::concrete_oracle::OracleAtom],
    controllable: &[&str],
) -> Result<bool, String> {
    if assumes.is_empty() {
        return exact_two_player_buchi_realizable(btor2_content, good, controllable);
    }
    let (content, formula_str, _) = gr1_conjunction_game(btor2_content, good, assumes)?;
    let formula = crate::mu_calculus::parser::parse(&formula_str)
        .map_err(|e| format!("exact two-player GR(1) conjunction: parsing `{formula_str}`: {e}"))?;
    Ok(exact_two_player_verdict(&content, &formula, controllable)? == ExactVerdict::Holds)
}

/// The model with one latch per assumption, the formula of its multi-pair GR(1) game
/// ([`exact_two_player_gr1_conjunction_realizable`]), and the latches' names.
fn gr1_conjunction_game(
    btor2_content: &str,
    good: &str,
    assumes: &[crate::adapter::btor2::concrete_oracle::OracleAtom],
) -> Result<(String, String, Vec<String>), String> {
    use crate::adapter::btor2::bad_monitor::{
        ASSUME_PREV_SYMBOL, emit_latched_predicate_state_named,
    };
    let ctrl = "<(ctrl = controllable)>";
    let mut content = btor2_content.to_string();
    let mut disjuncts: Vec<String> = Vec::with_capacity(assumes.len());
    let mut latches: Vec<String> = Vec::with_capacity(assumes.len());
    for (i, a) in assumes.iter().enumerate() {
        let sym = format!("{ASSUME_PREV_SYMBOL}_{i}");
        content = emit_latched_predicate_state_named(&content, a, &sym, false).map_err(|e| {
            format!("exact two-player GR(1) conjunction: latching assumption {i}: {e}")
        })?;
        // One νX_i stall branch per assumption; X_i is a fresh fixpoint variable.
        disjuncts.push(format!(
            "(nu X{i}. ((({good}) && {ctrl} Z) || {ctrl} Y || (({sym} == 0) && {ctrl} X{i})))"
        ));
        latches.push(sym);
    }
    let formula = format!("nu Z. (mu Y. ({}))", disjuncts.join(" || "));
    Ok((content, formula, latches))
}

/// mununu#1537 — is a fairness assumption that wins a game one that the environment can keep? Under
/// `constraint` lines it need not be: `GF e == 1` under `constraint !e` is met by no run, and every
/// objective follows from it. `true` when the controller also wins with a state that has no legal
/// input lost for it, and some run within the constraints meets every assumption infinitely often.
/// A file with no `constraint` answers `true` at once: an input can then take any value at any
/// time.
///
/// engine: `exact-symbolic` ROBDD (OxiDD): the game's own fixpoint, and the one-player generalised
/// Büchi fixpoint over the same latches.
pub fn exact_two_player_fairness_is_kept_within_the_constraints(
    btor2_content: &str,
    good: &str,
    assumes: &[crate::adapter::btor2::concrete_oracle::OracleAtom],
    controllable: &[&str],
) -> Result<bool, String> {
    let file = crate::adapter::btor2::parser::parse(btor2_content)
        .map_err(|e| format!("exact two-player GR(1): {}", e.message))?;
    if !file
        .lines
        .iter()
        .any(|l| matches!(l.node, crate::adapter::btor2::ast::Node::Constraint { .. }))
    {
        return Ok(true);
    }
    let (content, game, latches) = gr1_conjunction_game(btor2_content, good, assumes)?;
    if !game_won_past_a_stuck_environment(&content, &game, controllable)? {
        return Ok(false);
    }
    let met = latches
        .iter()
        .map(|l| format!("(mu Y. ((({l} == 1) && <> Z) || <> Y))"))
        .collect::<Vec<_>>()
        .join(" && ");
    let some_run = format!("nu Z. ({met})");
    let parsed = crate::mu_calculus::parser::parse(&some_run)
        .map_err(|e| format!("exact two-player GR(1): parsing `{some_run}`: {e}"))?;
    Ok(exact_symbolic_verdict(&content, &parsed)? == ExactVerdict::Holds)
}

/// P2.5-F — decide a Control-tagged μ-calculus `formula` on the TWO-PLAYER KMTS (3-valued predicate
/// cube) game: the scale backend of the unified verifier (past the exact BDD cap). `predicates` is the
/// abstraction (name → atom); `controllable` names the controller's inputs. Returns the 3-valued verdict
/// at the initial cube — `True` (controller wins / spec realizable), `False` (environment wins), or
/// `Unknown` (the abstraction is too coarse; a CEGAR refinement of the predicates is the follow-up).
///
/// **Soundness (Bruns–Godefroid).** Definite (`True`/`False`) verdicts transfer to the concrete game at
/// every alternation depth. The controllable predecessor plays the exact concrete `∀env ∃ctrl` game
/// within each concrete state and lifts by the `∀x`/`∃x` cube abstraction
/// ([`AbstractRelation::cpre_controllable`]); with predicates that pin each state it equals the exact
/// [`exact_two_player_verdict`], which is the differential oracle.
pub fn kmts_two_player_verdict(
    btor2_content: &str,
    formula: &Formula,
    predicates: &[(String, PredicateExpr)],
    controllable: &[&str],
    must_semantics: MustSemantics,
) -> Result<Trit, String> {
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("adapter/btor2/kmts two-player: {}", e.message))?;
    let exprs: Vec<PredicateExpr> = predicates.iter().map(|(_, e)| e.clone()).collect();
    let names: Vec<String> = predicates.iter().map(|(n, _)| n.clone()).collect();
    // R-F5.6 cone restriction from the predicate registers (mirrors the single-agent cube path).
    let mut seed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for e in &exprs {
        collect_predicate_registers(e, &mut seed);
    }
    let seed_atoms: Vec<String> = seed.into_iter().collect();
    let keep = (!seed_atoms.is_empty())
        .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &seed_atoms));
    let bb = BddBitBlaster::build_with_keep(&file, keep.as_ref())?;
    let ctrl: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    let rel = bb.abstract_game(&exprs, must_semantics, &ctrl)?;
    let init = bb.initial_state_bdd(&file)?; // before the fixpoint (ordering hazard, `check_node_budget`)
    let verdict = rel.evaluate(formula, &names)?;
    rel.verdict_at_init(&verdict, &init)
}

/// P2.5-F (game-CEGAR) — decide the two-player game with automatic predicate REFINEMENT: when the
/// abstraction is too coarse (the initial cube is `⊥`), add the controllable/environment PRE-IMAGE
/// (`CPre`) regions of the current predicates and re-evaluate, until the verdict is definite or
/// `max_refinements` is reached. Returns `(verdict, refinements_used)`.
///
/// **Soundness + convergence.** Every refinement predicate is a state region, so adding it only FINES
/// the abstraction (monotone; a definite verdict never flips — Bruns–Godefroid). The pre-image
/// refinement is the game attractor's layers, so for a decidable reachability game the abstraction
/// becomes definite once the layers containing the initial state are represented — the CEGAR converges
/// to the exact verdict ([`exact_two_player_verdict`] is the oracle). When no new predicate is produced
/// the abstraction is pre-image-closed (the game is fully represented) and the current verdict stands.
///
/// **Scope.** The refinement heuristic is WP-layering (sound + convergent but, on a deep attractor, as
/// many predicates as the diameter — no asymptotic win over `exact` yet). Interpolation-based predicate
/// discovery (the RELEVANT predicate, not every layer) is the scaling follow-up.
pub fn kmts_two_player_verdict_cegar(
    btor2_content: &str,
    formula: &Formula,
    predicates: &[(String, PredicateExpr)],
    controllable: &[&str],
    must_semantics: MustSemantics,
    max_refinements: usize,
) -> Result<(Trit, usize), String> {
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("adapter/btor2/kmts two-player CEGAR: {}", e.message))?;
    let exprs: Vec<PredicateExpr> = predicates.iter().map(|(_, e)| e.clone()).collect();
    let names: Vec<String> = predicates.iter().map(|(n, _)| n.clone()).collect();
    let mut seed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for e in &exprs {
        collect_predicate_registers(e, &mut seed);
    }
    let seed_atoms: Vec<String> = seed.into_iter().collect();
    let keep = (!seed_atoms.is_empty())
        .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &seed_atoms));
    let bb = BddBitBlaster::build_with_keep(&file, keep.as_ref())?;
    let ctrl: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    let exact = bb.exact_model_partitioned(&ctrl)?; // the concrete pre-image (WP) operator for refinement
    let init = bb.initial_state_bdd(&file)?;

    // The predicate set: the named formula atoms first (evaluate binds atom name → index by position),
    // then the anonymous CEGAR refinement predicates.
    let mut pred_bdds: Vec<BDDFunction> = exprs
        .iter()
        .map(|e| bb.predicate_bdd(e))
        .collect::<Result<Vec<_>, _>>()?;

    for r in 0..=max_refinements {
        let rel = bb.abstract_game_bdd(&pred_bdds, must_semantics, &ctrl)?;
        let verdict = rel.evaluate(formula, &names)?;
        let v = rel.verdict_at_init(&verdict, &init)?;
        if v != Trit::Unknown {
            return Ok((v, r));
        }
        // Refine: add the controllable pre-image of each current predicate — the game attractor's next
        // layer. (The pre-images form a chain, so at most one new predicate per iteration: no cube
        // blow-up. Refining with the operator matching the formula's control modality — `cpre_environment`
        // for an `<env>` formula — is the general form; the reachability-controllable formulas here use
        // `cpre_controllable`.)
        let mut added = false;
        let current = pred_bdds.clone();
        for p in &current {
            let wp = exact.cpre_controllable(p)?;
            if !pred_bdds.contains(&wp) {
                pred_bdds.push(wp);
                added = true;
            }
        }
        if !added {
            // Pre-image-closed: the game is fully represented; the ⊥ is genuine for this game shape.
            return Ok((Trit::Unknown, r));
        }
    }
    Ok((Trit::Unknown, max_refinements))
}

/// Shared `catch_unwind` BACKSTOP for the node-budget guard. A single BDD op (`Op::Mul`, a wide
/// variable shift) can overflow the fixed OxiDD arena *inside* one `eval_op`, before the per-op
/// node-budget check fires — the `.unwrap()` on OxiDD's `OutOfMemory` then panics. That is a clean
/// unwrap-panic (the op released the manager lock before returning `Err`), and the manager is local to
/// the inner call and dropped on unwind, so catching it and degrading to a Skipped-class error is SOUND
/// (no shared state is poisoned; the verdict is never fabricated — only turned into a clean Err →
/// Skipped). Gradual growth is caught earlier + cheaper by the node-budget guard in `eval_op`.
fn verdict_with_witness_catching(
    btor2_content: &str,
    formula: &Formula,
    controllable: &std::collections::HashSet<String>,
    opts: &ExactSymbolicOptions,
) -> Result<(ExactVerdict, Option<StallLasso>), String> {
    catching_an_arena_overflow(|| {
        exact_symbolic_verdict_with_witness_inner(btor2_content, formula, controllable, opts)
    })
}

/// `question`, with a panic of the BDD library on an exhausted arena turned into the abstention it
/// is.
fn catching_an_arena_overflow<T>(
    question: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(question)).unwrap_or_else(|_| {
        Err(format!(
            "symbolic bit-blaster: BDD arena overflow while building the transition relation \
             — abstained on the NODE budget (the cone does not compress to a tractable BDD); \
             raise MUNUNU_BDD_ARENA_NODES, {OTHER_ENGINE_REMEDY}"
        ))
    })
}

/// mununu#602 — the signal-level keep-set, recomputed on a (possibly rewritten) file.
fn keep_set_signal_level(
    file: &crate::adapter::btor2::ast::Btor2File,
    seed_atoms: &[String],
) -> Option<std::collections::HashSet<Nid>> {
    (!seed_atoms.is_empty())
        .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(file, seed_atoms))
}

/// P2 — the exact engine's per-property SESSION: everything up to the legal initial-state BDD
/// (the shadow / propagation / input-state / enum / havoc rewrites, the cone, the bit-blast, the
/// atoms) built ONCE, then evaluated as many times as the planner's ladder needs with per-attempt
/// options and a deadline. The Squarer and an installed restriction persist across attempts, so
/// three stages on one property pay one bit-blast. One-shot callers go through
/// [`exact_symbolic_verdict_with_witness_and_options`], which is `prepare` + one `attempt`.
pub struct ExactSession {
    file: crate::adapter::btor2::ast::Btor2File,
    formula: Formula,
    bb: BddBitBlaster,
    exact: ExactModel,
    resolved: Vec<(String, BDDFunction)>,
    init: BDDFunction,
    /// mununu#656 follow-up — the BDD variables of the sampled cells the inputs-in-the-state lift
    /// introduced (the cycle-0 input lives in the initial state). `None` when nothing was lifted
    /// and on the two-player path.
    sampled_input_cube: Option<BDDFunction>,
    /// The cells of the environment inputs that a two-player question samples into the state
    /// (mununu#661); `None` when none was.
    game_sampled_cube: Option<BDDFunction>,
    /// Plan P5 — what `prepare` decided about the model (the inputs-in-the-state trade: which
    /// inputs were lifted and the cone width that resulted).
    notes: Vec<String>,
    /// mununu#808 follow-up — why the last [`attempt`](Self::attempt) shipped a VIOLATED verdict
    /// without a lasso (the extraction returned `Err` or panicked). The verdict stands either way;
    /// the ladder lifts this into [`LadderOutcome::witness_miss`] so the report can say why
    /// (`witness-unavailable`), instead of a `warn!` only the log sees.
    witness_miss: std::sync::Mutex<Option<String>>,
}

/// P2 — what one attempt on an [`ExactSession`] does differently from the last.
#[derive(Debug, Clone, Copy)]
pub struct AttemptOptions {
    /// Lever A — install (or keep) the reachable-state restriction for this attempt; `false`
    /// clears an installed one.
    pub reach_restrict: bool,
    /// The forward-reach phase's wall-clock budget (the ladder's probe), else the engine default.
    pub reach_budget_ms: Option<u64>,
    /// Fail the attempt when the restriction declines instead of running unrestricted (a ladder
    /// stage that exists only to try the restriction).
    pub require_restriction: bool,
    /// Lever B — early exit on the root fixpoint.
    pub early_exit: bool,
    /// The attempt's deadline (the process-wide `MUNUNU_BDD_TIME_BUDGET_MS` stays a floor).
    pub deadline: Option<std::time::Instant>,
}

impl AttemptOptions {
    /// The one attempt a one-shot call makes, from its [`ExactSymbolicOptions`].
    pub fn from_options(opts: &ExactSymbolicOptions) -> Self {
        Self {
            reach_restrict: opts.reach_restrict,
            reach_budget_ms: None,
            require_restriction: false,
            early_exit: opts.early_exit,
            deadline: opts
                .time_budget_ms
                .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms)),
        }
    }
}

impl ExactSession {
    /// Build the session (see the type). `Err` is a refusal or a cap — final for this model.
    pub fn prepare(
        btor2_content: &str,
        formula: &Formula,
        controllable: &std::collections::HashSet<String>,
        opts: &ExactSymbolicOptions,
    ) -> Result<Self, String> {
        let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
            .map_err(|e| format!("adapter/btor2/exact MC: {}", e.message))?;

        // mununu#677 — the mununu#476 antecedent shadow synthesis used to run here: for an SVA
        // `|=>` whose antecedent atom was combinational of primary inputs it minted a register
        // sampling the atom and RENAMED the atom to it, keeping the `[] C` — which checks the
        // consequent one cycle late (`A@N → C@N+2`; the design doc's argument is for
        // `AG(S → C)`). Invisible on a sticky consequent, it refuted every one-shot one
        // (monono `dram_preload`: `waddr_q == 0 |=> waddr_q == 1`), and was masked until the
        // inputs-in-the-state lift below (mununu#656) removed the refusal that had routed those
        // properties to the cube engine. The lift gives the same antecedent its same-cycle value
        // as a state predicate, which is the semantics the shadow approximated; the shadow is
        // gone, and `opts.antecedent_shadow_enabled` / `MUNUNU_NO_ANTECEDENT_SHADOW` are read
        // by nothing.

        // mununu#629 — propagate a same-cycle antecedent's constant through the consequent's cone:
        // `AG(sig == K -> C(sig))` is `AG(sig == K -> C[sig := K])`, and the substituted copy of a
        // read mux folds to the selected arm, so the bit cone below sees one field, not the record.
        // An input antecedent is dropped with it when nothing else reads the input (the ∀ over
        // inputs then IS the substitution). Equivalence-preserving per implication; see the module.
        let propagated = {
            let opt_out = !opts.antecedent_propagate_enabled
                || crate::adapter::env_var::read("MUNUNU_NO_ANTECEDENT_PROPAGATE").is_some();
            if opt_out {
                None
            } else {
                crate::adapter::btor2::antecedent_propagation::propagate(&file, formula)
            }
        };
        let (file, propagated_formula) = match propagated {
            Some(p) => {
                tracing::info!(
                    rewrites = ?p.rewrites,
                    "antecedent constant propagation: rewrote {} implication(s)",
                    p.rewrites.len()
                );
                (p.file, Some(p.formula))
            }
            None => (file, None),
        };
        let formula: &Formula = propagated_formula.as_ref().unwrap_or(formula);

        // Register-name resolution: a user-visible name (`bit_cnt_q`) maps to the
        // canonical state-cell name the bit-blast binds against (`bit_cnt_d` after
        // yosys async2sync/flatten aliasing). Use the SOUND (Strict) alias resolution,
        // NOT the Loose "nearest state in the cone" BFS: Strict follows only pure
        // aliases (`Output` / `Uext`-`Sext`-by-0 / reset-mux `Ite`) to a state cell, so
        // a register alias still resolves, but a combinational-FUNCTION output
        // (`done = (state == 2)`, a 1-bit signal over the 2-bit `state`) hits the `==`
        // Op and resolves to `None` — the atom then KEEPS its own name and binds to the
        // 1-bit combinational signal (`named_signals`) via `signal_bits`, NOT the
        // wrong-width driving register. The Loose BFS rewrote `done` → `state`, so
        // `done == K` was evaluated as `state == K` (`EF (done == 2)` spuriously
        // `Holds`) — a soundness bug on ANY combinational-function output atom. The
        // exact engine is the differential oracle and must use the sound resolution.
        let resolve = |name: &str| -> String {
            crate::adapter::btor2::parser::resolve_to_canonical_name(
                &file,
                name,
                crate::adapter::btor2::parser::ResolveStrictness::Strict {
                    allow_reset_mux: true,
                },
            )
            .unwrap_or_else(|| name.to_string())
        };

        // R-F5.6 — resolve each distinct formula atom to a canonical [`PredicateExpr`] BEFORE
        // building the bit-blaster, and collect the register names they reference. Those seed the
        // cone-of-influence keep-set so the bit-blaster bit-blasts only the property's cone
        // (out-of-cone registers/inputs pinned to constants) instead of the whole design — the
        // R-F5.6 scaling fix. An atom-free formula (no seeds) keeps the full-design behaviour.
        let mut exprs: Vec<(String, PredicateExpr)> = Vec::new();
        let mut seed_regs: std::collections::HashSet<String> = std::collections::HashSet::new();
        for node in formula.nodes() {
            if let MuNode::Predicate(name) = node {
                if exprs.iter().any(|(n, _)| n == name) {
                    continue;
                }
                // The exact engine reads mu-calculus atoms directly, so a bare-boolean
                // atom (`sig`, no comparison) is admitted as `sig != 0` — the "signal is
                // true" reading. (The seeder keeps the strict parser; see
                // `parse_predicate_atom_bool`.)
                let expr = parse_predicate_atom_bool(name)
                    .map_err(|e| format!("exact MC: atom `{name}` is not a predicate: {e}"))?;
                let expr = resolve_predicate_expr_registers(&expr, &resolve);
                collect_predicate_registers(&expr, &mut seed_regs);
                exprs.push((name.clone(), expr));
            }
        }

        // R-F5.6 cone + array/$mem lift. Compute the property's cone-of-influence keep-set
        // BEFORE enumerating leaf cells, then auto-havoc any memory whose reads are OUT of that
        // cone so the exact bit-blaster (which cannot bit-blast an array sort) still decides an
        // array-datapath design whose CONTROL cone is array-free — an S-box ROM, a register file
        // the property never reads.
        //
        // SOUNDNESS: an out-of-cone memory does not feed the property, so replacing its reads with
        // free inputs (pinned out-of-cone by the cone restriction) cannot change the verdict. We
        // only havoc when EVERY detected memory is out of cone; an IN-cone memory is left in place
        // (havoc over-approximates the read, which is unsound for liveness on the read contents),
        // so `leaf_cells` errors on its array sort → honest Skip rather than an unsound verdict.
        // `havoc_rewrite_memories` preserves every non-array NID (Reads become same-NID Inputs), so
        // the keep-set computed on the original file stays valid against the rewritten file.
        // mununu#656 — inputs in the state: the named primary inputs the atoms read become sampled
        // state cells, so an atom over `gnt_o = f(mask_q, req_i, ready_i)` is a state predicate and
        // the refusals below do not fire for it. Anonymous inputs stay refused. mununu#661 — on the
        // two-player path only the UNCONTROLLABLE inputs are lifted (the environment's next-frame
        // choice is exactly the free `name$next` the rewrite introduces, so the game is unchanged);
        // a controllable input folded into the state would be fixed before the controller moves,
        // so an atom reaching one is left for the refusal below, which names it.
        // mununu#661 — the lifted inputs' next-frame names, for the two-player cube partition.
        let mut lifted_env_next: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut lifted_sampled: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut prepare_notes: Vec<String> = Vec::new();
        let input_state_opted_out = !opts.input_state_enabled
            || crate::adapter::env_var::read("MUNUNU_NO_INPUT_STATE").is_some();
        let file = {
            let opt_out = input_state_opted_out;
            match (!opt_out)
                .then(|| {
                    crate::adapter::btor2::input_state::lift_atom_inputs_excluding(
                        &file,
                        &seed_regs,
                        controllable,
                    )
                })
                .flatten()
            {
                Some(lift) => {
                    tracing::info!(
                        inputs = ?lift.lifted,
                        "inputs in the state: {} primary input(s) the atoms read are sampled into state cells",
                        lift.lifted.len()
                    );
                    lifted_env_next = lift.lifted.iter().map(|n| format!("{n}$next")).collect();
                    lifted_sampled = lift.lifted.iter().cloned().collect();
                    prepare_notes.push(format!(
                        "inputs in the state: {} primary input(s) the atoms read were sampled \
                         into state cells ({:?}) — the cone is wider by twice their width; \
                         `--no-input-state` on `sv verify-auto` (API `input_state: false`) \
                         refuses the atom instead",
                        lift.lifted.len(),
                        lift.lifted
                    ));
                    lift.file
                }
                None => file,
            }
        };
        let seed_atoms: Vec<String> = seed_regs.iter().cloned().collect();
        let keep_set = (!seed_atoms.is_empty())
            .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &seed_atoms));
        // F1 — enum re-encode (before the array-havoc; both preserve NIDs, so the keep-set
        // computed above stays valid). Compress a state register with a provably small set of
        // reachable CONSTANT values (`W` bits → `⌈log₂K⌉`) so its `2^W`-wide bit-blast fits the
        // `MAX_BITBLAST_BITS` cap; a BIJECTION on the reachable states ⇒ verdict-preserving.
        // One-hot FSMs are the common case; binary-encoded FSMs (`{0, 3, 5}`) compress the same
        // way. SKIP a register a property ATOM reads BY VALUE (`c_state == start_a`) —
        // re-encoding changes its value semantics, which would silently break the atom; leaving
        // that one uncompressed keeps the atom sound. `enum_reencode` additionally abstains on
        // any unhandled use of the register.
        let file = {
            let syms = crate::adapter::btor2::parser::collect_symbols(&file);
            let mut f = file;
            for meta in crate::adapter::btor2::bit_blast::detect_enum_states(&f) {
                if syms.get(&meta.nid).is_some_and(|s| seed_regs.contains(s)) {
                    continue;
                }
                if let Some(reenc) = crate::adapter::btor2::bit_blast::enum_reencode(&f, &meta) {
                    f = reenc;
                }
            }
            f
        };
        let file = {
            let memories = crate::adapter::btor2::bit_blast::detect_btor2_memories(&file);
            let all_out_of_cone = !memories.is_empty()
                && keep_set
                    .as_ref()
                    .is_some_and(|keep| memories.iter().all(|m| !keep.contains(&m.nid)));
            if all_out_of_cone {
                let havoc: std::collections::HashSet<Nid> =
                    memories.iter().map(|m| m.nid).collect();
                crate::adapter::btor2::bit_blast::havoc_rewrite_memories(&file, &havoc)
                    .map_err(|e| format!("exact MC: out-of-cone memory havoc: {e}"))?
            } else {
                file
            }
        };
        // STS-IR seam on the (possibly havoc'd) file — the single canonical leaf enumeration.
        let sts = crate::adapter::sts_ir::BtorSts::new(&file);

        // Input-atom soundness guard. This engine leaves primary inputs FREE (they are
        // quantified out by the modalities — see the module header: "inputs stay free and
        // are quantified out"). A formula atom that *pins* a primary input therefore cannot
        // be evaluated as a state predicate: the input copy read by the atom is decoupled
        // from the input copy driving the adjacent `[]`/`<>` transition. This is exactly the
        // SVA `input |=> next-state` shape — the antecedent input and the transition input
        // are the same physical signal in the same cycle, but the engine treats them as
        // independent, yielding a spurious verdict. Refuse to decide rather than emit an
        // unsound Holds/Violated. Inputs-in-the-state (mununu#677) is the fix in this engine:
        // a named uncontrollable input the atoms read is sampled into the state above, so the
        // guards here fire only with the lift opted out, for a controllable input on the game
        // verbs, or on a defect — `input_atom_remedy` names each (mununu#1121).
        let input_leaf_names: std::collections::HashSet<String> = sts
            .leaf_cells()
            .map_err(|e| {
                format!(
                    "exact MC: {}",
                    crate::adapter::btor2::rom::memory_in_the_way(&file).unwrap_or(e)
                )
            })?
            .into_iter()
            .filter(|c| !c.is_state)
            .map(|c| c.name)
            .collect();
        if let Some(bad) = seed_regs.iter().find(|r| input_leaf_names.contains(*r)) {
            return Err(format!(
                "exact MC: atom references primary input `{bad}`. The exact-symbolic engine \
                 leaves inputs free/quantified, so a temporal property that pins an input \
                 (e.g. an SVA `input |=> next-state` lift) decouples the antecedent from its \
                 consequent and would report an unsound verdict. {}",
                input_atom_remedy(input_state_opted_out, controllable.contains(bad))
            ));
        }

        // mununu#476 — transitive combinational fan-in guard. When the atom name is NOT
        // itself a primary input but its combinational cone REACHES primary inputs (stopping
        // at register boundaries), pinning the atom's value pins a function of those inputs
        // — the same decoupling problem as pinning an input directly. Without this, a
        // combinational-of-input signal like `y = a && (b == K)` used in an SVA `|=>`
        // antecedent yields a definite `Violated (1 cell)` on correct RTL (see monono's
        // `wb_mem_client`: `mem_rvalid_mine = mem_rvalid && (mem_rid == CLIENT_ID)`).
        // Reuses [`crate::adapter::btor2::parser::cone_inputs`], which walks the
        // combinational cone and stops at `Node::State` — so a combinational-of-STATE
        // signal (which the previous refusal comment explicitly permits) is NOT flagged.
        //
        // Name-to-NID resolution has to cover THREE symbol sources:
        //   1. Input / State symbols (via `collect_symbols`, Pass 1)
        //   2. Op-symbol aliases that `collect_symbols` attaches to their driving state
        //      (Pass 2 — Yosys's `uext _ _ 0 NAME` alias pattern)
        //   3. Output-node symbols pointing at a combinational signal — NOT covered by
        //      `collect_symbols` because they carry no state-alias intent. This is exactly
        //      the case the guard needs to catch (a combinational-of-input `Output`).
        let mut name_to_nid: std::collections::HashMap<String, crate::adapter::btor2::ast::Nid> =
            crate::adapter::btor2::parser::collect_symbols(&file)
                .into_iter()
                .map(|(nid, name)| (name, nid))
                .collect();
        for line in &file.lines {
            match &line.node {
                crate::adapter::btor2::ast::Node::Output {
                    symbol: Some(s),
                    signal,
                } => {
                    // An Output symbol refers to the underlying signal, not to the Output line's
                    // own NID. Use it only if there isn't already an Input/State mapping for the
                    // same name (Input/State takes precedence for the same-name edge case).
                    name_to_nid.entry(s.clone()).or_insert(signal.nid());
                }
                // mununu#656 — an internal wire is an Op symbol (`uext … 0 active`), which
                // `collect_symbols` does not record as a signal. Left out, an atom over such a wire
                // was never checked here and read its inputs per step unrefused.
                crate::adapter::btor2::ast::Node::Op {
                    symbol: Some(s), ..
                } => {
                    name_to_nid.entry(s.clone()).or_insert(line.nid);
                }
                _ => {}
            }
        }
        for reg in &seed_regs {
            // Skip atoms already flagged by the exact-name refusal above.
            if input_leaf_names.contains(reg) {
                continue;
            }
            let Some(&nid) = name_to_nid.get(reg) else {
                continue;
            };
            let mut derived_inputs = crate::adapter::btor2::parser::cone_inputs(&file, nid);
            // mununu#1086 — a symbol-less state with no `next` (a cut or black-boxed output
            // nothing names) is an input in all but its keyword; `cone_inputs` reports named
            // cells only. Sampled under `state_<nid>` by the lift above when it is on; here,
            // with the lift opted out, it is refused like the named ones instead of being read
            // once in the atom and again in the step.
            let anonymous_cuts =
                crate::adapter::btor2::input_state::anonymous_free_states_in_cone(&file, nid);
            derived_inputs.extend(anonymous_cuts.iter().cloned());
            if !derived_inputs.is_empty() {
                let inputs = derived_inputs
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                // mununu#661 — on the two-player path the env inputs were lifted above, so what is
                // left here is a CONTROLLABLE input (or an anonymous one): say so.
                let controllable_input = derived_inputs.iter().any(|n| controllable.contains(n));
                let remedy = input_atom_remedy(input_state_opted_out, controllable_input);
                let anon_note = if anonymous_cuts.is_empty() {
                    String::new()
                } else {
                    format!(
                        " `{}`: a symbol-less state cell with no `next` (a cut or a black-boxed \
                         output nothing names), free at every step — an input in all but its \
                         keyword (mununu#1086); with inputs-in-the-state on it is sampled once \
                         per step under that name.",
                        anonymous_cuts.join("`, `")
                    )
                };
                let reset_note = undeclared_reset_note(&file, reg);
                return Err(format!(
                    "exact MC: atom `{reg}` is combinationally driven by primary input(s) {inputs}. \
                     The exact-symbolic engine leaves inputs free/quantified, so a temporal \
                     property whose antecedent depends on inputs decouples the antecedent from \
                     its consequent and would report an unsound verdict. {remedy}{anon_note}\
                     {reset_note}"
                ));
            }
        }

        // mununu#469 — the same soundness posture for an atom that binds to a
        // signal reaching an anonymous free INPUT (without being a bare input itself).
        // The yosys-slang lift of a plain-vector partial register assignment
        // (`q[hi:lo] <= d`) models `q`'s unwritten bits as free inputs (havoc) and
        // aliases its name to the `concat` that mixes them; `q == 0` then reads those
        // free inputs and the fixpoint mis-decides (a spurious `Holds` on a register
        // that is reachably non-zero). Refuse rather than emit an unsound verdict — the
        // verify-auto driver skips such a property up front, and this guards the exact
        // engine's other callers (the differential oracle, `btor2 verify`). An anonymous
        // split sub-register the NID-indexed COI keeps (packed-2-D `q[idx] <= d`) is NOT
        // flagged — it decides.
        if let Some(bad) = seed_regs
            .iter()
            .find(|r| crate::adapter::btor2::parser::signal_reaches_anonymous_input(&file, r))
        {
            return Err(format!(
                "exact MC: atom `{bad}` binds to a signal whose unwritten bits the RTL front-end \
             left undriven (modelled as free inputs) — the yosys-slang lift of a plain-vector \
             partial assignment (`{bad}[hi:lo] <= …`). A state predicate over it reads those \
             havoc inputs and would be unsound, so it is refused; writing the register whole \
             is the route that works."
            ));
        }

        // P2.5-F — validate the two-player partition. Every declared controllable input must be a real
        // primary input of the design. A name matching nothing would otherwise fall back SILENTLY to the
        // environment (a sound but pessimistic all-environment reading, and not the partition the caller
        // asked for) — error instead. On a flattened design the BTOR2 inputs ARE the top module's primary
        // inputs (Yosys `flatten` resolves declared module-to-module wires to internal signals), so a name
        // that is not here is either a typo or an internal signal driven by another module — not a top input.
        if !controllable.is_empty() {
            let mut unknown: Vec<&str> = controllable
                .iter()
                .filter(|c| !input_leaf_names.contains(c.as_str()))
                .map(String::as_str)
                .collect();
            if !unknown.is_empty() {
                unknown.sort_unstable();
                let mut inputs: Vec<&str> = input_leaf_names.iter().map(String::as_str).collect();
                inputs.sort_unstable();
                return Err(format!(
                    "exact two-player MC: declared controllable input(s) {} are not primary \
                 inputs of the design (primary inputs: {}). Declare a real top-level input; \
                 for a multi-module design ensure it is a top input, not one driven by another \
                 module's output (which flatten resolves to an internal signal, not a free input).",
                    unknown.join(", "),
                    inputs.join(", ")
                ));
            }
        }

        // mununu#602 — the cone at BIT granularity. Where the signal-level cone keeps a whole
        // register because one slice of it is read, the bit cone keeps the slice; `narrow_leaves`
        // rewrites every partially-kept leaf to its kept bits (NID- and symbol-preserving, so the
        // atoms, the init lines and a `controllable` match are untouched) and the keep-set becomes
        // the leaves with at least one kept bit. Sound by the bit cone's closure under `next`
        // (`dep_graph::bit_cone`); `MUNUNU_COI=signal` keeps the old granularity for a differential
        // run. A cone that reaches an array stays signal-level (the memory havoc above applies).
        let mut narrowed_bit_index: std::collections::HashMap<Nid, Vec<u32>> =
            std::collections::HashMap::new();
        let (file, keep_set) = match (opts.signal_level_coi, keep_set) {
            (false, Some(_)) => {
                match crate::adapter::btor2::dep_graph::bit_cone(&file, &seed_atoms) {
                    Some(cone) => {
                        let (narrowed, keep, bit_index) =
                            crate::adapter::btor2::bit_blast::narrow_leaves(&file, &cone);
                        tracing::debug!(
                            signal_bits = crate::adapter::btor2::dep_graph::bit_cone_bits(&cone),
                            kept_leaves = keep.len(),
                            narrowed_leaves = bit_index.len(),
                            "exact MC: bit-level cone"
                        );
                        narrowed_bit_index = bit_index;
                        (narrowed, Some(keep))
                    }
                    None => {
                        let keep = keep_set_signal_level(&file, &seed_atoms);
                        (file, keep)
                    }
                }
            }
            (_, keep) => (file, keep),
        };
        // mununu#642 — the narrowed leaves' original bit indices drive the interleaved order.
        let bb = BddBitBlaster::build_with_keep_bit_index_and_cap(
            &file,
            keep_set.as_ref(),
            (!narrowed_bit_index.is_empty()).then_some(&narrowed_bit_index),
            opts.max_bits,
        )?;
        prepare_notes.push(format!(
            "exact cone: {} register+input bits over {} cells",
            bb.cells.iter().map(|c| c.vars.len()).sum::<usize>(),
            bb.cells.len()
        ));
        let exact = if controllable.is_empty() {
            bb.exact_model()?
        } else {
            bb.exact_model_partitioned_with_lift(controllable, &lifted_env_next)?
        };

        // Resolve each atom's full-state BDD against the (cone-restricted) bit-blaster.
        let mut resolved: Vec<(String, BDDFunction)> = Vec::new();
        for (name, expr) in &exprs {
            let bdd = bb.predicate_bdd(expr)?;
            resolved.push((name.clone(), bdd));
        }
        let init = bb.initial_state_bdd(&file)?; // before the fixpoint (ordering hazard, `check_node_budget`)
        // mununu#656 — only the LEGAL initial frames: BTOR2 requires every `constraint` to hold at
        // frame 0 too, so an initial state with no admissible input (`¬∃i. c(s, i)`) starts no valid
        // trace and is not read. With inputs in the state a constraint over an input is a state
        // predicate (`constraint addr != 4` ⇒ the sampled `addr` cell is never 4 at frame 0), and
        // reading the verdict at a frame the design forbids refuted a vacuously-true `AG(addr == 4
        // → …)`. The same filter is right for the register-only model (`exact_bad_reachable`
        // already conjoins it into `bad`); it was unobservable there because `∃i. c(s, i)` is
        // almost always satisfiable at a register valuation.
        let init = oom(init.and(&exact.constraint_satisfiable()?))?;
        // One-player only: on the game verbs the cycle-0 environment input is the ADVERSARY's
        // choice whatever the controller's modality, so the universal reading stands there.
        let sampled = bb.state_cube_of(&lifted_sampled)?;
        let (sampled_input_cube, game_sampled_cube) = if controllable.is_empty() {
            (sampled, None)
        } else {
            (None, sampled)
        };
        Ok(ExactSession {
            file,
            formula: formula.clone(),
            bb,
            exact,
            resolved,
            init,
            sampled_input_cube,
            game_sampled_cube,
            notes: prepare_notes,
            witness_miss: std::sync::Mutex::new(None),
        })
    }

    /// Plan P5 — what `prepare` decided about the model (see the field).
    pub fn prepare_notes(&self) -> &[String] {
        &self.notes
    }

    /// Why the last attempt shipped no lasso beside its VIOLATED verdict, if it did not; cleared
    /// by the call.
    pub fn take_witness_miss(&self) -> Option<String> {
        self.witness_miss
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// The model, for a caller that shares a cancellation flag or reads the report counters.
    pub fn model_mut(&mut self) -> &mut ExactModel {
        &mut self.exact
    }

    /// One attempt: install / clear the levers per `a`, evaluate, read the verdict at `init`,
    /// and attach the liveness witness on a VIOLATED verdict.
    pub fn attempt(
        &self,
        a: &AttemptOptions,
    ) -> Result<(ExactVerdict, Option<StallLasso>), String> {
        let exact = &self.exact;
        let formula = &self.formula;
        let atoms: HashMap<&str, BDDFunction> = self
            .resolved
            .iter()
            .map(|(n, b)| (n.as_str(), b.clone()))
            .collect();
        exact.reset_counters();
        // The attempt's deadline FIRST: the reach probe below caps itself at a quarter of what is
        // left on the model's deadline, and the previous stage's expired one would decline it at
        // step 0 (the ladder's fall-through test caught exactly that).
        exact.set_deadline_opt(a.deadline);
        // Lever A — install (once) or drop the reachable-state restriction. A declined
        // restriction is logged and, unless the stage exists only to try it, never guessed.
        if a.reach_restrict {
            if exact.reachable_restriction().is_none() {
                let t = std::time::Instant::now();
                let budget = a.reach_budget_ms.unwrap_or_else(reach_budget_ms);
                match exact.install_reachable_restriction_within(&self.init, budget) {
                    Ok(steps) => tracing::debug!(
                        steps,
                        elapsed_ms = t.elapsed().as_millis() as u64,
                        "exact: reachable-state restriction installed"
                    ),
                    Err(why) => {
                        tracing::debug!(why, "exact: reachable-state restriction declined");
                        if a.require_restriction {
                            return Err(why);
                        }
                    }
                }
            }
        } else {
            exact.clear_restriction();
        }
        // Lever B — the root fixpoint may stop once `init` is decided.
        if a.early_exit {
            exact.set_init_hint(&self.init);
        } else {
            exact.clear_init_hint();
        }
        let sat = exact.evaluate(formula, &atoms)?;
        // Holds iff init ⊆ sat, i.e. no legal initial state violates φ. With inputs in the state
        // the cycle-0 input is part of the initial state, so `init ⊆ sat` quantifies it
        // UNIVERSALLY — right for a property over every trace, wrong for one that asks for SOME
        // trace (a `cover`, an `EF`): there the environment picks the cycle-0 input too, so an
        // initial register valuation is satisfied when SOME sampled input satisfies φ. Read as
        // `∀`, a cover relativized to an input-reading assumption (`EF (ok ∧ target)`) failed at
        // every initial state whose cycle-0 input broke the assumption, and a reachable target
        // was reported UNREACHABLE.
        let satisfied = match &self.sampled_input_cube {
            Some(cube) if first_modalities_existential(formula) => {
                use oxidd::BooleanFunctionQuant;
                oom(oom(self.init.and(&sat))?.exists(cube))?
            }
            _ => sat,
        };
        let violating = oom(self.init.and(&oom(satisfied.not())?))?;
        if violating == *exact.ff() {
            return Ok((ExactVerdict::Holds, None));
        }
        // Violated — attach a stall lasso when the property is a liveness shape (bare `AF p` or
        // `AG AF p`), else the `AG EF p` recoverability trap path. Best-effort: `None` if neither
        // shape matches or the witness region is unreachable. The extraction runs on the shared
        // manager after the ladder's stages left their iterates dead in it: collect first, and a
        // panic in it (an `unwrap` on an exhausted arena — the wall-class matrix hit one at
        // `state_minterm` after three stages) costs the witness, never the verdict. The restricted
        // stage's care-constrained copy of every next-state function and `Reach` are live here and
        // the witness search needs neither — drop them first, then collect.
        exact.clear_restriction();
        exact.collect_garbage();
        let witness = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<Option<StallLasso>, String> {
                #[cfg(test)]
                if WITNESS_EXTRACTION_FAILS.with(std::cell::Cell::get) {
                    return Err("injected: the witness extraction failed (test hook)".to_string());
                }
                if let Some(p_id) = detect_af_target(formula) {
                    let p_bdd = exact.eval_at(formula, p_id, &atoms)?;
                    return match self.bb.exact_reachable_stall_lasso(&self.file, &p_bdd)? {
                        Some(lasso) => Ok(Some(lasso)),
                        // A refuted `AF` with no reconstructable stall: a recorded miss, not
                        // silence — the verdict stands, the path is its explanation.
                        None => {
                            Err("refuted AF but no reachable stall could be reconstructed"
                                .to_string())
                        }
                    };
                }
                if let Some(p_id) = detect_ag_ef_target(formula) {
                    let p_bdd = exact.eval_at(formula, p_id, &atoms)?;
                    return match self.bb.exact_reachable_trap_path(&self.file, &p_bdd)? {
                        Some(lasso) => Ok(Some(lasso)),
                        // A refuted `AG EF` whose refutation is not a single forward trap path
                        // (the OpenTitan edn endpoint rows, decided on the slang netlist by the
                        // exact ladder where the trap certificate used to carry the path): a
                        // recorded miss, so the row says why it ships no path.
                        None => Err("refuted AG EF but no single reachable trap path could be \
                                     reconstructed (the recoverability refutation need not be one \
                                     forward path)"
                            .to_string()),
                    };
                }
                // No one-path (liveness / recoverability) shape: a safety witness, when one
                // exists, comes from the bounded-safety path, not here.
                Ok(None)
            },
        ))
        .unwrap_or_else(|_| Err("the witness extraction panicked".to_string()))
        .unwrap_or_else(|reason| {
            tracing::warn!(
                %reason,
                "exact: no counterexample extracted after the verdict — the verdict stands, the \
                 counterexample is omitted"
            );
            // mununu#808 follow-up — the reason reaches the report, not only the log.
            *self
                .witness_miss
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
            None
        });
        Ok((ExactVerdict::Violated, witness))
    }
}

fn exact_symbolic_verdict_with_witness_inner(
    btor2_content: &str,
    formula: &Formula,
    controllable: &std::collections::HashSet<String>,
    opts: &ExactSymbolicOptions,
) -> Result<(ExactVerdict, Option<StallLasso>), String> {
    let session = ExactSession::prepare(btor2_content, formula, controllable, opts)?;
    session.attempt(&AttemptOptions::from_options(opts))
}

/// The stage labels of [`exact_ladder`], also the `decided_by` suffixes.
pub const LADDER_STAGE_UNRESTRICTED: &str = "exact-symbolic";
pub const LADDER_STAGE_RESTRICTED: &str = "exact-symbolic (reach-restricted)";

#[cfg(test)]
thread_local! {
    /// Test hook — makes every witness extraction in [`ExactSession::attempt`] on this thread
    /// fail, so the "verdict stands, lasso omitted" path is exercised without exhausting an
    /// arena. Derived from the real call site: the closure returns the same `Err` an OxiDD
    /// failure would, and everything downstream is the production code.
    pub(crate) static WITNESS_EXTRACTION_FAILS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// P3 — the outcome of [`exact_ladder`]: the verdict (or the LAST abstention), the stage that
/// produced it, and every stage's abstention on the way.
#[derive(Debug)]
pub struct LadderOutcome {
    pub result: Result<(ExactVerdict, Option<StallLasso>), String>,
    pub stage: &'static str,
    pub notes: Vec<String>,
    /// mununu#808 follow-up — set when `result` is `Ok((Violated, None))` because the witness
    /// extraction failed (not when the formula simply has no one-path witness shape): the reason,
    /// for a `witness-unavailable` note on the row. The verdict is unaffected.
    pub witness_miss: Option<String>,
}

/// The first stage's wall-clock budget (`MUNUNU_EXACT_LADDER_MS`, default 2 000 ms): the
/// unrestricted attempt that decides the easy cases before any lever is paid for.
fn ladder_stage1_ms() -> u64 {
    crate::adapter::env_var::read("MUNUNU_EXACT_LADDER_MS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000)
}

/// The reach probe's budget inside the ladder (5 s): every LIVE instance the restriction helped
/// closed its reachable set within 3.3 s; every one it did not ran past 30 s.
const LADDER_PROBE_MS: u64 = 5_000;

/// The restricted stage's own cap when the ladder has NO overall budget (30 s): the restricted
/// decisions measured on LIVE took ≤ 12 s, and an unbudgeted first-pass member must not spend
/// longer on a stage that may not help before the unrestricted baseline gets its turn.
const LADDER_UNBUDGETED_STAGE2_MS: u64 = 30_000;

/// Plan P3 `CapLadder` — the budget of a retry at the 1024-bit ceiling (60 s): a raised cone is
/// an arena the planner would not allocate by default, so it never runs unbounded.
pub const CAP_LADDER_MS: u64 = 60_000;

/// P3 — the planner's exact-engine LADDER on one session: (1) unrestricted for a short slice —
/// the easy cases decide here and pay for no lever; (2) on a retryable abstention, the
/// reachable-state restriction with a probe budget, then the restricted fixpoint with what is
/// left; (3) unrestricted again with the remainder (the baseline behaviour, when the restriction
/// declined or did not converge). `budget` is the whole ladder's wall clock (`None` = the engine's
/// own budgets only); `cancel` is shared with a concurrent rung. Verdict-identical to a one-shot
/// call by construction (every stage reads `init ∧ ¬sat` on the same model).
///
/// engine: `exact-symbolic` ROBDD — stages 1 and 3 the Emerson–Lei / modal-μ fixpoints as
/// shipped; stage 2 forward reachability + care-set constrain in the Squarer's arena, then the
/// same fixpoints on the reachable sub-structure.
pub fn exact_ladder(
    btor2_content: &str,
    formula: &Formula,
    controllable: &std::collections::HashSet<String>,
    opts: &ExactSymbolicOptions,
    budget: Option<std::time::Duration>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> LadderOutcome {
    exact_ladder_with(
        btor2_content,
        formula,
        controllable,
        opts,
        budget,
        cancel,
        std::time::Duration::from_millis(ladder_stage1_ms()),
    )
}

/// [`LadderOutcome::stage`] when [`exact_ladder_within_run_budget`] stopped waiting for the
/// ladder: the caller's budget passed inside one uninterruptible BDD apply.
pub const LADDER_STAGE_ABANDONED: &str = "exact-abandoned-on-run-budget";

/// The worker's stack: the BDD apply recursion is deep on a wide cone, and a spawned thread's
/// default stack is smaller than the main thread's.
const LADDER_WORKER_STACK_BYTES: usize = 256 << 20;

/// How long past the deadline the caller still waits, so a ladder that polls its budget between
/// steps (mununu#804) reports its own abstention — with the step count — before it is abandoned.
const LADDER_ABANDON_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// mununu#1063 — [`exact_ladder`] bounded from OUTSIDE by the caller's run budget.
///
/// The ladder polls the budget between fixpoint steps, and a step is one uninterruptible BDD
/// apply: on a wide cone a single `box_pre` substitution outlived both the per-property and the
/// run budget, on the driver thread, and the run printed nothing. Here the ladder runs on a
/// worker ([`run_or_abandon`](crate::adapter::run_budget::run_or_abandon)); when the budget
/// passes the caller gets an `Err` naming it, with `stage ==` [`LADDER_STAGE_ABANDONED`], and
/// goes on to its next member. The worker's cancel flag is raised, so it stops at its next poll.
/// With no deadline in effect this is `exact_ladder`, inline. The verdicts are the ladder's.
///
/// engine: `exact-symbolic` (full-state ROBDD, bit-blast μ-fixpoint), first-pass decider.
pub fn exact_ladder_within_run_budget(
    btor2_content: &str,
    formula: &Formula,
    controllable: &std::collections::HashSet<String>,
    opts: &ExactSymbolicOptions,
) -> LadderOutcome {
    use crate::adapter::run_budget::{Bounded, run_or_abandon};
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (btor2, formula, controllable, opts, worker_cancel) = (
        btor2_content.to_string(),
        formula.clone(),
        controllable.clone(),
        *opts,
        std::sync::Arc::clone(&cancel),
    );
    let refused = |stage: &'static str, why: String| LadderOutcome {
        result: Err(why),
        stage,
        notes: Vec::new(),
        witness_miss: None,
    };
    // The per-thread TEST hooks the engine reads (an env override, the arena size, the injected
    // witness failure) follow the work to its worker, so a test sees one behaviour whichever
    // thread runs the ladder. Production has no such state: the budget is the only thread-local
    // the engine reads, and `run_or_abandon` carries it.
    #[cfg(test)]
    let test_hooks = (
        crate::adapter::env_var::snapshot_overrides(),
        ARENA_NODES_OVERRIDE.with(|c| c.get()),
        WITNESS_EXTRACTION_FAILS.with(|c| c.get()),
    );
    match run_or_abandon(
        "exact-ladder",
        LADDER_WORKER_STACK_BYTES,
        LADDER_ABANDON_GRACE,
        move || {
            #[cfg(test)]
            if std::thread::current().name() == Some("exact-ladder") {
                let (env, arena, witness_fails) = test_hooks;
                crate::adapter::env_var::adopt_overrides(env);
                ARENA_NODES_OVERRIDE.with(|c| c.set(arena));
                WITNESS_EXTRACTION_FAILS.with(|c| c.set(witness_fails));
            }
            exact_ladder(
                &btor2,
                &formula,
                &controllable,
                &opts,
                None,
                Some(worker_cancel),
            )
        },
    ) {
        Bounded::Done(outcome) => outcome,
        Bounded::Abandoned { waited_ms } => {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            refused(
                LADDER_STAGE_ABANDONED,
                format!(
                    "abstained on the caller's RUN budget: the exact engine had not returned \
                     after {waited_ms} ms — it was inside one uninterruptible BDD apply, which \
                     polls no budget. Its worker thread was left behind and stops at its next \
                     poll (mununu#1063)"
                ),
            )
        }
        Bounded::Died => refused(
            "exact-worker-died",
            "the exact engine's worker thread could not be started, or it panicked".to_string(),
        ),
    }
}

/// [`exact_ladder`] with the first stage's budget explicit (the tests force a stage).
pub fn exact_ladder_with(
    btor2_content: &str,
    formula: &Formula,
    controllable: &std::collections::HashSet<String>,
    opts: &ExactSymbolicOptions,
    budget: Option<std::time::Duration>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    stage1: std::time::Duration,
) -> LadderOutcome {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let remaining = |b: Option<Duration>| b.map(|b| b.saturating_sub(start.elapsed()));
    let mut notes: Vec<String> = Vec::new();
    let prepare = |o: &ExactSymbolicOptions| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ExactSession::prepare(btor2_content, formula, controllable, o)
        }))
        .unwrap_or_else(|_| {
            Err(format!(
                "symbolic bit-blaster: BDD arena overflow while building the transition relation \
                 — abstained on the NODE budget (the cone does not compress to a tractable BDD); \
                 raise MUNUNU_BDD_ARENA_NODES, {OTHER_ENGINE_REMEDY}"
            ))
        })
    };
    let mut budget = budget;
    let mut session = match prepare(opts) {
        Ok(s) => s,
        // Plan P3 `CapLadder` — on a BIT CAP abstention, once, at the ceiling, under its own budget.
        Err(e)
            if opts.cap_ladder
                && opts.max_bits.is_none()
                && abstention_kind(&e) == AbstentionKind::BitCap =>
        {
            notes.push(format!(
                "cap ladder: {e} — retried at the {HARD_BITBLAST_CEILING}-bit ceiling under \
                 {CAP_LADDER_MS} ms"
            ));
            let raised = ExactSymbolicOptions {
                max_bits: Some(HARD_BITBLAST_CEILING),
                ..*opts
            };
            budget = Some(budget.map_or(Duration::from_millis(CAP_LADDER_MS), |b| {
                b.min(Duration::from_millis(CAP_LADDER_MS))
            }));
            match prepare(&raised) {
                Ok(s) => s,
                Err(e2) => {
                    return LadderOutcome {
                        result: Err(e2),
                        stage: "prepare",
                        notes,
                        witness_miss: None,
                    };
                }
            }
        }
        Err(e) => {
            return LadderOutcome {
                result: Err(e),
                stage: "prepare",
                notes,
                witness_miss: None,
            };
        }
    };
    notes.extend(session.prepare_notes().iter().cloned());
    if let Some(flag) = cancel {
        session.model_mut().set_cancel(flag);
    }
    let run = |session: &ExactSession, a: &AttemptOptions| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.attempt(a)))
            .unwrap_or_else(|_| {
                Err(
                    "symbolic bit-blaster: BDD arena overflow during the fixpoint — abstained \
                     on the NODE budget; raise MUNUNU_BDD_ARENA_NODES"
                        .to_string(),
                )
            })
    };
    // Stage 1 — unrestricted, short.
    let slice = remaining(budget).map_or(stage1, |r| r.min(stage1));
    let a1 = AttemptOptions {
        reach_restrict: false,
        reach_budget_ms: None,
        require_restriction: false,
        early_exit: opts.early_exit,
        deadline: Some(Instant::now() + slice),
    };
    let r1 = run(&session, &a1);
    let last = match r1 {
        Ok(v) => {
            return LadderOutcome {
                result: Ok(v),
                stage: LADDER_STAGE_UNRESTRICTED,
                notes,
                witness_miss: session.take_witness_miss(),
            };
        }
        Err(e) => {
            let kind = abstention_kind(&e);
            notes.push(format!(
                "stage 1 (unrestricted, {} ms): {e}",
                slice.as_millis()
            ));
            if !kind.is_retryable() {
                return LadderOutcome {
                    result: Err(e),
                    stage: LADDER_STAGE_UNRESTRICTED,
                    notes,
                    witness_miss: session.take_witness_miss(),
                };
            }
            e
        }
    };
    // Stage 2 — the restriction, probed, then the restricted fixpoint.
    let left = remaining(budget);
    if left.is_some_and(|l| l.is_zero()) {
        return LadderOutcome {
            result: Err(last),
            stage: LADDER_STAGE_UNRESTRICTED,
            notes,
            witness_miss: session.take_witness_miss(),
        };
    }
    let probe = left.map_or(LADDER_PROBE_MS, |l| {
        (l.as_millis() as u64).min(LADDER_PROBE_MS)
    });
    let a2 = AttemptOptions {
        reach_restrict: true,
        reach_budget_ms: Some(probe),
        require_restriction: true,
        early_exit: opts.early_exit,
        // Unbudgeted: the restricted stage still gets a cap, so a stage that does not help
        // cannot delay the unrestricted baseline indefinitely.
        deadline: Some(
            Instant::now() + left.unwrap_or(Duration::from_millis(LADDER_UNBUDGETED_STAGE2_MS)),
        ),
    };
    let last = match run(&session, &a2) {
        Ok(v) => {
            return LadderOutcome {
                result: Ok(v),
                stage: LADDER_STAGE_RESTRICTED,
                notes,
                witness_miss: session.take_witness_miss(),
            };
        }
        Err(e) => {
            notes.push(format!("stage 2 (reach-restricted, probe {probe} ms): {e}"));
            e
        }
    };
    // Stage 3 — unrestricted with the remainder.
    let left = remaining(budget);
    if left.is_some_and(|l| l.is_zero()) {
        return LadderOutcome {
            result: Err(last),
            stage: LADDER_STAGE_RESTRICTED,
            notes,
            witness_miss: session.take_witness_miss(),
        };
    }
    let a3 = AttemptOptions {
        reach_restrict: false,
        reach_budget_ms: None,
        require_restriction: false,
        early_exit: opts.early_exit,
        deadline: left.map(|l| Instant::now() + l),
    };
    match run(&session, &a3) {
        Ok(v) => LadderOutcome {
            result: Ok(v),
            stage: LADDER_STAGE_UNRESTRICTED,
            notes,
            witness_miss: session.take_witness_miss(),
        },
        Err(e) => {
            notes.push(format!("stage 3 (unrestricted, remainder): {e}"));
            LadderOutcome {
                result: Err(e),
                stage: LADDER_STAGE_UNRESTRICTED,
                notes,
                witness_miss: session.take_witness_miss(),
            }
        }
    }
}

/// Phase 2b — the outcome of a symbolic environment-strategy synthesis for `AG EF good`.
#[derive(Debug, Clone)]
pub enum EnvStrategyOutcome {
    /// The environment CAN maintain recoverability: every initial state lies in the env-maintainable
    /// region `S = νX. EF(good) ∧ ◇X`, so a positional strategy (pick an input keeping the system in
    /// `S`) keeps `AG EF good` from every reachable state on its path. `first_move` is a concrete
    /// witness of σ: an input choice at an initial state that stays in `S`.
    Maintainable {
        note: String,
        first_move: std::collections::BTreeMap<String, u128>,
    },
    /// No environment strategy suffices — from some initial state the adversary can force a permanent
    /// trap (`init ⊄ S`). This is the NEGATED game's verdict (`EF AG ¬good`); `trap_path` is the forced
    /// counter-strategy witness (reach a state from which `good` is unreachable), when extractable.
    NotMaintainable { trap_path: Option<StallLasso> },
    /// Not applicable / indeterminate: `good` is not a `REG op VALUE` atom, or the model could not be
    /// built (over the exact cap, in-cone array, input-atom, …). The caller falls back / abstains.
    Inapplicable(String),
}

/// Phase 2b — SYMBOLIC environment-strategy synthesis for `AG EF good` over the bit-blasted BDD.
///
/// Reduction (see [`ExactModel::env_maintain_region`]): `R = EF(good)` is the recoverable region; the
/// env can maintain `AG EF good` iff `init ⊆ S = νX. R ∧ ◇X` (it can stay in `R` forever, `◇` = ∃input
/// being the environment's move). `init ⊆ S` ⇒ [`EnvStrategyOutcome::Maintainable`] with a first-move
/// witness; else [`EnvStrategyOutcome::NotMaintainable`] — the DUAL/NEGATED game (`EF AG ¬good`), whose
/// adversary counter-strategy is the reachable-trap path. Finds POSITIONAL strategies that no constant
/// input-hold (Phase-2a slice 1) expresses (the safe move may differ per state).
///
/// **Engine (§16):** `exact-symbolic` full-state ROBDD (OxiDD) — reuses [`ExactModel`]'s symbolic
/// transition relation + `diamond_pre` (∃input CPre) + the `EF`/`ν` fixpoints. Tool-free, sidecar-free,
/// host-runnable. Bounded by the exact engine's cone/bit cap (an over-cap cone ⇒ `Inapplicable`).
pub fn exact_env_strategy(btor2_content: &str, good: &str) -> Result<EnvStrategyOutcome, String> {
    use crate::adapter::btor2::parser;
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("adapter/btor2/env-strategy: {}", e.message))?;
    let resolve = |name: &str| -> String {
        parser::resolve_to_canonical_name(
            &file,
            name,
            parser::ResolveStrictness::Strict {
                allow_reset_mux: true,
            },
        )
        .unwrap_or_else(|| name.to_string())
    };
    // `good` must be a comparison / boolean atom (same admission as the exact verdict path).
    let expr = match parse_predicate_atom_bool(good) {
        Ok(e) => resolve_predicate_expr_registers(&e, &resolve),
        Err(e) => return Ok(EnvStrategyOutcome::Inapplicable(format!("`{good}`: {e}"))),
    };
    // Cone-of-influence keep-set from the atom's registers (mirrors the verdict path's scaling).
    let mut seed: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_predicate_registers(&expr, &mut seed);
    let seed_atoms: Vec<String> = seed.into_iter().collect();
    let keep_set = (!seed_atoms.is_empty())
        .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &seed_atoms));

    let bb = match BddBitBlaster::build_with_keep(&file, keep_set.as_ref()) {
        Ok(bb) => bb,
        Err(e) => return Ok(EnvStrategyOutcome::Inapplicable(e)),
    };
    let exact = bb.exact_model()?;
    let good_bdd = match bb.predicate_bdd(&expr) {
        Ok(b) => b,
        Err(e) => return Ok(EnvStrategyOutcome::Inapplicable(e)),
    };
    // mununu#662 — the LEGAL initial frames only (`init ∧ ∃i. constraint(s, i)`), as the
    // one-player verdict reads them since #659: a BTOR2 constraint holds at frame 0 too, so an
    // initial state no input can satisfy starts no valid trace. Read unfiltered, such a state has
    // no constraint-respecting successor, lies outside every maintained region, and "escapes" —
    // a spurious NotMaintainable on a design the environment maintains from every legal start.
    let init = oom(bb
        .initial_state_bdd(&file)?
        .and(&exact.constraint_satisfiable()?))?;

    let r = exact.ef_region(&good_bdd)?;
    let s = exact.env_maintain_region(&r)?;
    // init ⊆ S ⟺ init ∧ ¬S is empty.
    let escaping = oom(init.and(&oom(s.not())?))?;
    if escaping == *exact.ff() {
        // NON-VACUITY (strategy-intrinsic): the maintained region must let the environment LEAVE
        // `good` — else `S ⊆ good` and the "strategy" vacuously sits on `good` forever (AG EF good is
        // trivially true because you are always AT good). Require `init` to reach a `¬good` state while
        // staying in `S`. (Free-model non-vacuity is not enough: the strategy, not the free design,
        // decides whether `good` is left.)
        let not_good = oom(good_bdd.not())?;
        let can_leave = oom(init.and(&exact.ef_within(&s, &not_good)?))?;
        if can_leave == *exact.ff() {
            return Ok(EnvStrategyOutcome::Inapplicable(format!(
                "an environment strategy would keep the design in `{good}` forever — vacuous, not a \
                 meaningful recovery"
            )));
        }
        // The environment can maintain recoverability. Witness a first move: an initial state in S
        // with an admissible input keeping the successor in S — `init ∧ S ∧ move_into(S)`.
        let move_set = oom(oom(init.and(&s))?.and(&exact.move_into(&s)?))?;
        let first_move = if move_set == *exact.ff() {
            std::collections::BTreeMap::new()
        } else {
            bb.input_assignment(&bb.pick_full_assignment(&move_set)?)
        };
        Ok(EnvStrategyOutcome::Maintainable {
            note: format!(
                "the environment can maintain `AG EF({good})`: from every initial state it can choose \
                 inputs keeping the design in the recoverable region `EF({good})` forever (a positional \
                 strategy, not necessarily a constant hold)"
            ),
            first_move,
        })
    } else {
        // The adversary forces a permanent trap from some initial state — the NEGATED game. Emit the
        // forced-trap counter-strategy witness (reachable state from which `good` is unreachable).
        // The NotMaintainable verdict is decided; a trap path that cannot be extracted (an exhausted
        // arena) is omitted with its reason, never a different verdict.
        let trap_path = bb
            .exact_reachable_trap_path(&file, &good_bdd)
            .unwrap_or_else(|reason| {
                tracing::warn!(%reason, "exact: the trap path could not be extracted — omitted");
                None
            });
        Ok(EnvStrategyOutcome::NotMaintainable { trap_path })
    }
}

/// P2.5-E T1 — env-strategy EXISTENCE for ANY μ-calculus property, over the bit-blasted BDD.
///
/// An environment strategy can enforce `formula` from the initial state iff `init ⊆ W`, where
/// `W = evaluate(env_enforce(formula))` is the winning region of the 1-player control game (the
/// environment owns every transition; the `□→◇` [`env_enforce`] rewrite makes each modality the
/// environment's move). Since `exact_symbolic_verdict` already returns `Holds` exactly when `init ⊆
/// evaluate(φ)`, existence is simply `exact_symbolic_verdict(env_enforce(formula)) == Holds`.
///
/// Returns `Ok(Some(true))` (a strategy exists), `Ok(Some(false))` (the adversary can force `¬formula` —
/// solve `invert(formula)`'s game for the counter-strategy region), or `Ok(None)` when the exact engine
/// cannot decide (over the cone/bit cap, in-cone array, input-atom — the caller abstains). GENERALIZES
/// [`exact_env_strategy`] (recoverability shape), which stays as the differential oracle + the witness/
/// non-vacuity path; strategy-WITNESS extraction for arbitrary `formula` is T2. CONDITIONAL-ONLY: this
/// never changes a canonical verdict.
///
/// **Engine (§16):** `exact-symbolic` full-state ROBDD (OxiDD) — `evaluate(env_enforce(φ))` reuses the
/// existing `diamond_pre` (∃input = the env's move) + Kleene fixpoint; no `Control`-honoring needed in the
/// 1-player case (⟨ctrl⟩ ≡ ◇ when the env owns all inputs). Tool-free, host-runnable.
pub fn exact_env_strategy_exists(
    btor2_content: &str,
    formula: &Formula,
) -> Result<Option<bool>, String> {
    let enforced = crate::mu_calculus::env_enforce::env_enforce(formula);
    match exact_symbolic_verdict(btor2_content, &enforced) {
        Ok(ExactVerdict::Holds) => Ok(Some(true)),
        Ok(ExactVerdict::Violated) => Ok(Some(false)),
        // The exact engine abstained (over-cap / in-cone array / input-atom) — undecided, not a strategy.
        Err(_) => Ok(None),
    }
}

/// Shared setup for the env-strategy witness: parse + resolve `good` to a state-atom BDD (via the sound
/// Strict alias resolution) + build the cone-restricted exact bit-blaster. `Err` says which of the
/// three happened (mununu#1121 U2.10): the BTOR2 or `good` does not parse (the input), the exact model
/// could not be built (the engine's own abstention, with its owner: the bit cap, an array, an
/// input-atom), or the atom does not resolve over the model.
fn build_atom_model(
    btor2_content: &str,
    good: &str,
) -> Result<(BddBitBlaster, Btor2File, BDDFunction), String> {
    use crate::adapter::btor2::parser;
    let file = crate::adapter::btor2::rom::parse_for_bit_blast(btor2_content)
        .map_err(|e| format!("the BTOR2 does not parse: {e}"))?;
    let resolve = |name: &str| -> String {
        parser::resolve_to_canonical_name(
            &file,
            name,
            parser::ResolveStrictness::Strict {
                allow_reset_mux: true,
            },
        )
        .unwrap_or_else(|| name.to_string())
    };
    let atom = parse_predicate_atom_bool(good)
        .map_err(|e| format!("`{good}` is not a `REG op VALUE` state atom: {e}"))?;
    let expr = resolve_predicate_expr_registers(&atom, &resolve);
    let mut seed: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_predicate_registers(&expr, &mut seed);
    let seed_atoms: Vec<String> = seed.into_iter().collect();
    let keep_set = (!seed_atoms.is_empty())
        .then(|| crate::adapter::btor2::dep_graph::cone_leaf_nids(&file, &seed_atoms));
    let bb = BddBitBlaster::build_with_keep(&file, keep_set.as_ref())
        .map_err(|e| format!("the exact model could not be built: {e}"))?;
    let good_bdd = bb
        .predicate_bdd(&expr)
        .map_err(|e| format!("`{good}` does not resolve over the model: {e}"))?;
    Ok((bb, file, good_bdd))
}

/// P2.5-E T2 — extract a concrete env-strategy WITNESS for `AG EF good`: the positional input discipline
/// that drives the design to `good`, as a `(state, input)` winning play ([`BddBitBlaster::reach_good_play`]).
/// The trace exhibits a POSITIONAL strategy directly — the same input at different values in different
/// states (the shape no constant hold can express). `None` when `good` is not a resolvable atom, the
/// model can't be built, or `good` is unreachable from the initial state.
///
/// **Engine (§16):** `exact-symbolic` ROBDD — the `EF(good)` attractor + concrete minterm descent.
pub fn exact_env_strategy_witness(btor2_content: &str, good: &str) -> Option<StallLasso> {
    let (bb, file, good_bdd) = build_atom_model(btor2_content, good).ok()?;
    bb.reach_good_play(&file, &good_bdd)
        .unwrap_or_else(|reason| {
            tracing::warn!(%reason, "exact: the winning play could not be extracted — omitted");
            None
        })
}

/// P2.5-E — a full POSITIONAL environment strategy for `AG EF good`: a memoryless strategy over the
/// design's reachable states. Where [`exact_env_strategy_witness`] returns ONE play (witnessing `EF good`
/// from the initial state), this returns the `AG` part — the driving discipline for *every* reachable
/// state, as a state-indexed map. It is the reusable object: an environment model, a directed-test seed,
/// or the environment half of an assume-guarantee contract.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct PositionalStrategy {
    /// The state register the strategy is indexed by (the register named in the `good` atom).
    pub state_register: String,
    /// One row per reachable value of `state_register`, ordered by rank then value.
    pub entries: Vec<StrategyEntry>,
}

/// One control-state row of a [`PositionalStrategy`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct StrategyEntry {
    /// The value of the strategy's state register in this row.
    pub state_value: u128,
    /// Attractor distance to `good` (`0` = the state already satisfies `good`).
    pub rank: u32,
    /// The inputs the strategy FORCES in this state (name → value). An input that some rank-decreasing
    /// move leaves free is omitted, so a nonempty map is the minimal driving discipline. The SAME input
    /// appearing with DIFFERENT forced values across rows is the positional obligation, made explicit as
    /// a map rather than read off a single trace.
    ///
    /// In the counterstrategy of a game a value is also given where the forced ones are not enough
    /// (`e1 != e2` forces neither), so that the row is a move that wins.
    pub forced_inputs: BTreeMap<String, u128>,
}

/// mununu#1346 — the sentence a refusal of an atom adds when the atom is a register behind the
/// mux of a free input: with a reset not declared, `q` is `rst_n ? q_reg : resetval`, a function
/// of `rst_n`. Empty otherwise. It names the input and what to do with it, and no flag: the
/// verbs that reach these refusals declare a reset under different names.
fn undeclared_reset_note(file: &Btor2File, name: &str) -> String {
    let inputs = crate::adapter::btor2::parser::free_inputs_muxing_a_register(file, name);
    if inputs.is_empty() {
        return String::new();
    }
    let listed = inputs
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        " `{name}` is a register read through a mux on {listed}: if that is a reset of the \
         design, declare it as one for this run. A declared reset is held inactive, and \
         `{name}` is then the register itself."
    )
}

/// mununu#1370 — a reachable state that cannot reach `good` (so `AG EF good` is false there) has
/// no row.
///
/// P2.5-E — synthesize the full positional environment strategy for `AG EF good` (see
/// [`PositionalStrategy`]). `None` when `good` is not a resolvable `REG op VALUE` state atom over a state
/// register, the model can't be built (over-cap / array / input-atom), or `good` is unreachable from the
/// initial state (no strategy exists).
///
/// **Engine (§16):** `exact-symbolic` ROBDD — the `EF(good)` attractor supplies each state's rank;
/// concrete forward reachability from the initial state enumerates the real reachable states (so the free
/// reset does not make every encoding "winning"); each row's forced inputs are projected from the
/// rank-decreasing moves.
pub fn exact_env_positional_strategy(
    btor2_content: &str,
    good: &str,
) -> Option<PositionalStrategy> {
    use crate::adapter::btor2::parser;
    // An `Option` entry point: the model's own reason is logged by the `Result` callers; here a
    // failure is "no strategy" (mununu#1121 — the three causes are named on the strategy verbs).
    let (bb, file, good_bdd) = build_atom_model(btor2_content, good).ok()?;
    let resolve = |name: &str| -> String {
        parser::resolve_to_canonical_name(
            &file,
            name,
            parser::ResolveStrictness::Strict {
                allow_reset_mux: true,
            },
        )
        .unwrap_or_else(|| name.to_string())
    };
    let expr = resolve_predicate_expr_registers(&parse_predicate_atom_bool(good).ok()?, &resolve);
    let mut regs: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_predicate_registers(&expr, &mut regs);
    let reg = regs.into_iter().next()?;
    bb.env_positional_strategy(&file, &good_bdd, &reg)
        .unwrap_or_else(|reason| {
            tracing::warn!(%reason, "exact: the positional strategy could not be extracted — omitted");
            None
        })
}

/// One `(environment-input guard → forced controllable inputs)` move of a Mealy controller
/// ([`MealyStrategy`]). The game is Mealy — the environment moves and the controller RESPONDS
/// ([`ExactModel::cpre_controllable`], `∀env ∃ctrl`) — so the controller's move may depend on the
/// current environment input. `env_inputs` is empty for an env-independent (Moore) move.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct MealyMove {
    /// The environment-input valuation this move responds to; empty = env-independent (holds for every
    /// environment move).
    pub env_inputs: BTreeMap<String, u128>,
    /// The controllable inputs the controller forces in response.
    pub forced_ctrl: BTreeMap<String, u128>,
}

/// One control-state row of a [`MealyStrategy`]: the controller's response(s) at that control value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct MealyEntry {
    /// The value of the strategy's state register.
    pub state_value: u128,
    /// The attractor rank (distance to `good`); 0 = already `good` (no move needed).
    pub rank: u32,
    /// The controller's move(s). A single `env_inputs`-empty move = a Moore (env-independent) response;
    /// several moves = a genuinely reactive response, one per legal environment input valuation.
    /// Empty where none is needed: `good` is reached, or every input breaks a `constraint`.
    pub moves: Vec<MealyMove>,
    /// `false` = `moves` is a partial cover: the enumeration hit its bound, or the states with this
    /// register value need different moves and the row shows one of them. No silent truncation.
    pub complete: bool,
}

/// P2.5-F — a Mealy CONTROLLER strategy for a realizable reachability game: at each control state the
/// controller forces the controllable inputs (possibly reacting to the environment input — the game is
/// `∀env ∃ctrl`) to a rank-decreasing move. Contrast [`PositionalStrategy`], which the ENVIRONMENT
/// counterstrategy uses (the environment is the first-mover, so its winning strategy is positional).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct MealyStrategy {
    /// The state register the strategy is indexed by.
    pub state_register: String,
    /// One row per reachable control-state value, sorted by rank then value.
    pub entries: Vec<MealyEntry>,
}

impl MealyStrategy {
    /// The positional (Moore) projection, when every entry's response is env-independent (a single
    /// `env_inputs`-empty move) — i.e. the controller needs no reaction to the environment. `None` when
    /// any state requires a genuinely reactive (env-dependent) move, since no state-only strategy exists
    /// there. With all inputs controllable (no environment) this always succeeds and equals the 1-player
    /// [`exact_env_positional_strategy`].
    pub fn as_positional(&self) -> Option<PositionalStrategy> {
        let mut entries = Vec::with_capacity(self.entries.len());
        for e in &self.entries {
            let forced = match e.moves.as_slice() {
                [] => BTreeMap::new(),
                [m] if m.env_inputs.is_empty() => m.forced_ctrl.clone(),
                _ => return None, // reactive: no env-independent positional move
            };
            entries.push(StrategyEntry {
                state_value: e.state_value,
                rank: e.rank,
                forced_inputs: forced,
            });
        }
        Some(PositionalStrategy {
            state_register: self.state_register.clone(),
            entries,
        })
    }
}

/// P2.5-F — a synthesized TWO-PLAYER strategy for the controllable-reachability game `μX. (good ∨
/// ⟨ctrl⟩X)`: the CONTROLLER's Mealy strategy when it is realizable, or the ENVIRONMENT's positional
/// COUNTERSTRATEGY when it is not (by determinacy, exactly one holds). The asymmetry is intrinsic to the
/// Mealy game (`∀env ∃ctrl`): the environment is the first-mover, so its winning strategy is positional
/// (state-indexed); the controller responds, so its strategy may depend on the environment input.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TwoPlayerStrategy {
    /// The controller wins from the initial state (spec realizable) — its Mealy strategy. Serializes as
    /// `{"kind": "controller_strategy", "state_register": …, "entries": […]}`.
    ControllerStrategy(MealyStrategy),
    /// The environment wins (unrealizable) — its positional counterstrategy, forcing environment inputs
    /// (robust to every controllable move) to keep the play out of the controller's winning region.
    /// Serializes as `{"kind": "environment_counterstrategy", "state_register": …, "entries": […]}`.
    EnvironmentCounterstrategy(PositionalStrategy),
}

impl TwoPlayerStrategy {
    /// `true` when the controller wins from the initial state (the spec is realizable) and this carries
    /// its strategy; `false` when the environment wins (unrealizable) and this carries the counterstrategy.
    pub fn realizable(&self) -> bool {
        matches!(self, TwoPlayerStrategy::ControllerStrategy(_))
    }
}

/// P2.5-F — synthesize the two-player strategy for the controllable-reachability game to `good` with
/// `controllable` naming the controller's inputs. Returns the CONTROLLER's Mealy strategy when the
/// controller wins from the initial state (== [`exact_two_player_verdict`] holds on `μX. good ∨ ⟨ctrl⟩X`),
/// or the ENVIRONMENT's positional counterstrategy when it does not (`TwoPlayerStrategy::realizable`
/// distinguishes them). The surface entry point behind `mununu btor2 game` / `POST /api/v1/btor2/game`.
///
/// `Err` when `good` is not a resolvable `REG op VALUE` state atom, the model can't be built (over the
/// exact cap / array / input-atom), the atom references no state register, or a declared `controllable`
/// name is not a real primary input — the same partition validation as [`exact_two_player_verdict`], so a
/// typo or an internally-driven signal is rejected rather than silently reinterpreted as environment.
///
/// **Engine (§16):** `exact-symbolic` ROBDD — the controllable attractor (`cpre_controllable`) supplies
/// ranks; concrete forward reachability enumerates the real states. The controller's moves come from
/// [`ExactModel::ctrl_forcing_moves`] (env-independent, Moore fast-path) or, where the controller must
/// react, the per-environment move relation ([`ExactModel::move_into`]); the environment counterstrategy
/// from [`ExactModel::env_forcing_moves`].
pub fn exact_two_player_strategy(
    btor2_content: &str,
    good: &str,
    controllable: &[&str],
) -> Result<TwoPlayerStrategy, String> {
    use crate::adapter::btor2::parser;
    let (bb, file, good_bdd) = build_atom_model(btor2_content, good)
        .map_err(|e| format!("exact two-player strategy: {e}"))?;
    // Validate the partition: every declared controllable input must be a real primary input, else it
    // would fall back SILENTLY to the environment (the same rule + rationale as `exact_two_player_verdict`).
    if !controllable.is_empty() {
        let inputs: std::collections::HashSet<String> = crate::adapter::sts_ir::BtorSts::new(&file)
            .leaf_cells()
            .map_err(|e| format!("exact two-player strategy: {e}"))?
            .into_iter()
            .filter(|c| !c.is_state)
            .map(|c| c.name)
            .collect();
        let mut unknown: Vec<&str> = controllable
            .iter()
            .copied()
            .filter(|c| !inputs.contains(*c))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            let mut names: Vec<&str> = inputs.iter().map(String::as_str).collect();
            names.sort_unstable();
            return Err(format!(
                "exact two-player strategy: declared controllable input(s) {} are not primary \
                 inputs of the design (primary inputs: {})",
                unknown.join(", "),
                names.join(", ")
            ));
        }
    }
    let resolve = |name: &str| -> String {
        parser::resolve_to_canonical_name(
            &file,
            name,
            parser::ResolveStrictness::Strict {
                allow_reset_mux: true,
            },
        )
        .unwrap_or_else(|| name.to_string())
    };
    let expr = resolve_predicate_expr_registers(
        &parse_predicate_atom_bool(good).map_err(|e| format!("exact two-player strategy: {e}"))?,
        &resolve,
    );
    let mut regs: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_predicate_registers(&expr, &mut regs);
    let reg = regs.into_iter().next().ok_or_else(|| {
        format!("exact two-player strategy: `{good}` references no state register")
    })?;
    let ctrl: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    bb.two_player_strategy(&file, &good_bdd, &reg, &ctrl)?
        .ok_or_else(|| {
            format!(
                "exact two-player strategy: `{reg}` is not a state register in the design{}",
                undeclared_reset_note(&file, &reg)
            )
        })
}

/// P2.5-F (b) — the CONTROLLER's Mealy strategy for a REALIZABLE RECURRENCE (Büchi) game `GF good` — how
/// the controller forces `good` infinitely often. Returns `Ok(Some(ControllerStrategy))` when the game is
/// realizable from the initial state, `Ok(None)` when it is unrealizable (the actionable witness is then
/// the environment starvation lasso, [`exact_two_player_recurrence_stall_lasso`]) or the target register
/// is absent, and `Err` when `good` is not a resolvable `REG op VALUE` STATE atom (a combinational-output
/// / relational recurrence target has no state-indexed strategy — the verdict + fairness discovery still
/// apply), the model can't be built, or a declared `controllable` name is not a primary input.
///
/// **Engine (§16):** `exact-symbolic` ROBDD — the Büchi winning region `W = νZ. Attr_ctrl(good ∧ CPre_ctrl
/// Z)` and a memoryless controller strategy that attracts to `R = good ∧ CPre_ctrl W` then re-enters `W`
/// (positional determinacy of Büchi games). The reach analog is [`exact_two_player_strategy`].
pub fn exact_two_player_buchi_strategy(
    btor2_content: &str,
    good: &str,
    controllable: &[&str],
) -> Result<Option<TwoPlayerStrategy>, String> {
    use crate::adapter::btor2::parser;
    let (bb, file, good_bdd) = build_atom_model(btor2_content, good)
        .map_err(|e| format!("exact two-player recurrence strategy: {e}"))?;
    // Validate the partition: every declared controllable input must be a real primary input (same rule +
    // rationale as `exact_two_player_strategy` — else it would fall back SILENTLY to the environment).
    if !controllable.is_empty() {
        let inputs: std::collections::HashSet<String> = crate::adapter::sts_ir::BtorSts::new(&file)
            .leaf_cells()
            .map_err(|e| format!("exact two-player recurrence strategy: {e}"))?
            .into_iter()
            .filter(|c| !c.is_state)
            .map(|c| c.name)
            .collect();
        let mut unknown: Vec<&str> = controllable
            .iter()
            .copied()
            .filter(|c| !inputs.contains(*c))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            let mut names: Vec<&str> = inputs.iter().map(String::as_str).collect();
            names.sort_unstable();
            return Err(format!(
                "exact two-player recurrence strategy: declared controllable input(s) {} are \
                 not primary inputs of the design (primary inputs: {})",
                unknown.join(", "),
                names.join(", ")
            ));
        }
    }
    let resolve = |name: &str| -> String {
        parser::resolve_to_canonical_name(
            &file,
            name,
            parser::ResolveStrictness::Strict {
                allow_reset_mux: true,
            },
        )
        .unwrap_or_else(|| name.to_string())
    };
    let expr = resolve_predicate_expr_registers(
        &parse_predicate_atom_bool(good)
            .map_err(|e| format!("exact two-player recurrence strategy: {e}"))?,
        &resolve,
    );
    let mut regs: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_predicate_registers(&expr, &mut regs);
    let reg = regs.into_iter().next().ok_or_else(|| {
        format!("exact two-player recurrence strategy: `{good}` references no state register")
    })?;
    let ctrl: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    bb.two_player_buchi_strategy(&file, &good_bdd, &reg, &ctrl)
}

/// P2.5-F (b) — the ENVIRONMENT STARVATION LASSO for an **unrealizable** RECURRENCE game `GF good`: a
/// concrete play — `prefix` from reset into a repeating `¬good` `cycle`, with the per-step `inputs` the
/// environment plays — witnessing that the environment can force `good` to be visited only FINITELY
/// often, so `GF good` fails and no controller realizes the Büchi objective. This is the actionable
/// counterpart of the `unrealizable` recurrence verdict ("here is the trace where withholding the ack
/// starves `good` forever"): it is Verilator-replayable (drive `inputs`, observe `good` false on the
/// cycle) and is a **sound proof of unrealizability** on its own — a returned lasso means the game is
/// unrealizable.
///
/// **Witness region:** `stall_env = νZ. (¬good ∧ CPre_env Z)` — the states from which the environment
/// can keep `¬good` FOREVER against every controller move — reached from the initial state under
/// env-forcing (`μY. (stall_env ∨ CPre_env Y)`). Returns `None` when the game is realizable, when the
/// env cannot force a reachable `¬good`-forever region (`stall_env` unreachable), or when
/// unrealizability is a subtler co-Büchi with no such region (the full env co-Büchi strategy is a
/// follow-up). So a `Some` lasso is the common "the FSM is parked in a `¬good` wait state" case; a
/// `None` does not by itself certify realizability — read `exact_two_player_buchi_realizable` for that.
///
/// **Engine (§16):** `exact-symbolic` ROBDD over the input-partitioned model
/// ([`BddBitBlaster::exact_model_partitioned`]): `stall_env` and the reach layers are `cpre_environment`
/// greatest/least fixpoints; the concrete lasso is walked from the initial state, each step picking a
/// `(ctrl, env)` pair whose successor stays in the target layer (the env's forcing response to the
/// walked controller move), reusing [`BddBitBlaster::walk_stall_cycle`]. Same partition validation as
/// [`exact_two_player_strategy`] — a `controllable` name that is not a primary input is rejected.
pub fn exact_two_player_recurrence_stall_lasso(
    btor2_content: &str,
    good: &str,
    controllable: &[&str],
) -> Result<Option<StallLasso>, String> {
    let (bb, file, good_bdd) = build_atom_model(btor2_content, good)
        .map_err(|e| format!("exact recurrence stall lasso: {e}"))?;
    // Validate the partition: every declared controllable input must be a real primary input, else it
    // would fall back SILENTLY to the environment (the same rule + rationale as `exact_two_player_verdict`).
    if !controllable.is_empty() {
        let inputs: std::collections::HashSet<String> = crate::adapter::sts_ir::BtorSts::new(&file)
            .leaf_cells()
            .map_err(|e| format!("exact recurrence stall lasso: {e}"))?
            .into_iter()
            .filter(|c| !c.is_state)
            .map(|c| c.name)
            .collect();
        let mut unknown: Vec<&str> = controllable
            .iter()
            .copied()
            .filter(|c| !inputs.contains(*c))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            let mut names: Vec<&str> = inputs.iter().map(String::as_str).collect();
            names.sort_unstable();
            return Err(format!(
                "exact recurrence stall lasso: declared controllable input(s) {} are not \
                 primary inputs of the design (primary inputs: {})",
                unknown.join(", "),
                names.join(", ")
            ));
        }
    }
    let ctrl: std::collections::HashSet<String> =
        controllable.iter().map(|s| s.to_string()).collect();
    bb.two_player_recurrence_stall_lasso(&file, &good_bdd, &ctrl)
}

/// Whether every modality met first on the way down from the root is existential (`<>` under an
/// even number of negations, `[]` under an odd one): the property asks for SOME trace from the
/// initial state (`EF p`, `EF AG p`, a `cover`), so the environment's cycle-0 choice is
/// existential too. `false` when a first modality is universal, when they disagree
/// (`EF a ∧ AG b`), and for a modality-free formula — those keep the universal reading.
///
/// The first modalities of a fixpoint are its own, the ones outside every fixpoint nested in
/// it: `EF AG p` = `μY. ((νX. (p ∧ [] X)) ∨ <> Y)` steps with `<>`, and the `[]` belongs to the
/// `AG p` it reaches. Read as a disagreement, it took the universal reading, and an `EF AG p`
/// the environment reaches by its cycle-0 choice was reported violated.
// SOUNDNESS: the existential reading of a sampled cycle-0 input is exact for a property whose
// first step is the environment's: with `s` the start valuation, some `(s, i)` satisfies it iff
// `s` does before the lift. Cases (`EF`, `EF AG`, `AG`, `AG EF`, a negation, a conjunction):
// `an_existential_property_reads_the_sampled_cycle0_input_existentially`.
fn first_modalities_existential(formula: &Formula) -> bool {
    /// Whether `id` has a modality outside every fixpoint nested in it.
    fn steps(f: &Formula, id: crate::mu_calculus::NodeId) -> bool {
        match f.node(id) {
            MuNode::Modal { .. } => true,
            MuNode::Not(a) => steps(f, *a),
            MuNode::And(a, b) | MuNode::Or(a, b) => steps(f, *a) || steps(f, *b),
            _ => false,
        }
    }
    /// The modalities met first under `id`; with `own`, those outside every nested fixpoint.
    fn walk(
        f: &Formula,
        id: crate::mu_calculus::NodeId,
        negated: bool,
        own: bool,
        seen: &mut (bool, bool),
    ) {
        match f.node(id) {
            MuNode::Not(a) => walk(f, *a, !negated, own, seen),
            MuNode::And(a, b) | MuNode::Or(a, b) => {
                walk(f, *a, negated, own, seen);
                walk(f, *b, negated, own, seen);
            }
            MuNode::Mu { .. } | MuNode::Nu { .. } if own => {}
            MuNode::Mu { body, .. } | MuNode::Nu { body, .. } => {
                walk(f, *body, negated, steps(f, *body), seen);
            }
            MuNode::Modal { kind, .. } => {
                let existential = (*kind == ModalKind::Diamond) != negated;
                if existential {
                    seen.0 = true;
                } else {
                    seen.1 = true;
                }
            }
            MuNode::True | MuNode::False | MuNode::Predicate(_) | MuNode::Variable(_) => {}
        }
    }
    let mut seen = (false, false);
    walk(formula, formula.root(), false, false, &mut seen);
    seen == (true, false)
}

/// D1.8b/b-2 — detect a liveness shape and return the node id of its target `p`.
/// Recognised (both disjunct/conjunct orders; modalities must be bare `[]`):
/// - bare `AF p` = `μX. (p ∨ [] X)`,
/// - `AG AF p` = `νY. ((μX. (p ∨ [] X)) ∧ [] Y)`.
///
/// `None` for any other shape.
fn detect_af_target(formula: &Formula) -> Option<crate::mu_calculus::NodeId> {
    let root = formula.root();
    // Bare `AF p`.
    if let Some(p) = af_target_at(formula, root) {
        return Some(p);
    }
    // `AG AF p` = `νY. (AF_p ∧ [] Y)`: strip the `AG` wrapper, then match `AF p`.
    let MuNode::Nu { var, body } = formula.node(root) else {
        return None;
    };
    let MuNode::And(a, b) = formula.node(*body) else {
        return None;
    };
    let af = if is_box_over_var(formula, *a, var) {
        *b
    } else if is_box_over_var(formula, *b, var) {
        *a
    } else {
        return None;
    };
    af_target_at(formula, af)
}

/// Match `μX. (p ∨ [] X)` at `node` → the node id of `p` (the non-recursive disjunct).
fn af_target_at(
    formula: &Formula,
    node: crate::mu_calculus::NodeId,
) -> Option<crate::mu_calculus::NodeId> {
    let MuNode::Mu { var, body } = formula.node(node) else {
        return None;
    };
    let MuNode::Or(a, b) = formula.node(*body) else {
        return None;
    };
    if is_box_over_var(formula, *a, var) {
        Some(*b)
    } else if is_box_over_var(formula, *b, var) {
        Some(*a)
    } else {
        None
    }
}

/// Is `node` a bare `[] v` (unguarded box over the fixpoint variable `v`)?
fn is_box_over_var(
    formula: &Formula,
    node: crate::mu_calculus::NodeId,
    v: &crate::mu_calculus::FormulaVarId,
) -> bool {
    matches!(
        formula.node(node),
        MuNode::Modal { kind: ModalKind::Box, guard, target }
            if *guard == Guard::default()
                && matches!(formula.node(*target), MuNode::Variable(w) if w == v)
    )
}

/// Is `node` a bare `<> v` (unguarded diamond over the fixpoint variable `v`)?
fn is_diamond_over_var(
    formula: &Formula,
    node: crate::mu_calculus::NodeId,
    v: &crate::mu_calculus::FormulaVarId,
) -> bool {
    matches!(
        formula.node(node),
        MuNode::Modal { kind: ModalKind::Diamond, guard, target }
            if *guard == Guard::default()
                && matches!(formula.node(*target), MuNode::Variable(w) if w == v)
    )
}

/// P3 — detect `AG EF p = νY. ((μX. (p ∨ <> X)) ∧ [] Y)` (the recoverability shape) and return
/// the node id of its target `p`. Mirrors [`detect_af_target`] but the inner μ uses a bare
/// DIAMOND (`<> X` = `∃input`), not a box. `None` for any other shape.
fn detect_ag_ef_target(formula: &Formula) -> Option<crate::mu_calculus::NodeId> {
    let root = formula.root();
    let MuNode::Nu { var, body } = formula.node(root) else {
        return None;
    };
    let MuNode::And(a, b) = formula.node(*body) else {
        return None;
    };
    let ef = if is_box_over_var(formula, *a, var) {
        *b
    } else if is_box_over_var(formula, *b, var) {
        *a
    } else {
        return None;
    };
    ef_target_at(formula, ef)
}

/// Match `μX. (p ∨ <> X)` (= `EF p`) at `node` → the node id of `p` (the non-recursive
/// disjunct). The diamond twin of [`af_target_at`].
fn ef_target_at(
    formula: &Formula,
    node: crate::mu_calculus::NodeId,
) -> Option<crate::mu_calculus::NodeId> {
    let MuNode::Mu { var, body } = formula.node(node) else {
        return None;
    };
    let MuNode::Or(a, b) = formula.node(*body) else {
        return None;
    };
    if is_diamond_over_var(formula, *a, var) {
        Some(*b)
    } else if is_diamond_over_var(formula, *b, var) {
        Some(*a)
    } else {
        None
    }
}

/// A `Violated` bare `EF p = μX. (p ∨ ◇X)` (reachability) means exactly that the
/// target `p` is **UNREACHABLE** from the reset state — there is no counterexample
/// *trace* (no path reaches `p`), so the actionable witness is the *target itself*:
/// "the design never reaches `p`". Under cut points the model is an over-approximation
/// (freeing a net only ADDS transitions ⇒ MORE reachability), so a `p` that is
/// unreachable even in the over-approximation is unreachable in the concrete RTL too —
/// the unreachability transfers **soundly**.
///
/// If `formula` is that bare-`EF` shape, return the predicate-atom strings that make up
/// its target `p` (naming the unreachable target for a repair witness); `None` for any
/// other shape. Complements the `AF`/`AG AF` stall lasso and the `AG EF` trap path,
/// which witness *liveness/recoverability* failures with a concrete path.
pub(crate) fn ef_target_atoms(formula: &Formula) -> Option<Vec<String>> {
    let p = ef_target_at(formula, formula.root())?;
    let mut atoms = Vec::new();
    collect_target_atoms(formula, p, &mut atoms);
    (!atoms.is_empty()).then_some(atoms)
}

/// Collect the distinct predicate-atom strings under a formula sub-node (the `EF`
/// target `p`), descending through boolean structure only. Modal/fixpoint nodes are
/// not expected inside a reachability target and are ignored.
fn collect_target_atoms(
    formula: &Formula,
    node: crate::mu_calculus::NodeId,
    out: &mut Vec<String>,
) {
    match formula.node(node) {
        MuNode::Predicate(name) if !out.contains(name) => out.push(name.clone()),
        MuNode::And(a, b) | MuNode::Or(a, b) => {
            collect_target_atoms(formula, *a, out);
            collect_target_atoms(formula, *b, out);
        }
        MuNode::Not(a) => collect_target_atoms(formula, *a, out),
        _ => {}
    }
}

/// If `formula` is a recoverability `AG EF good` (`νY. ((μX. (good ∨ ◇X)) ∧ □Y)`),
/// return the predicate atoms of its `good` target — so a caller can route the
/// property to the scalable ranking/recoverability engine (which decides a
/// well-founded datapath descent, e.g. a down-counter to a value, that the cube
/// leaves ⊥). `None` for any other shape. Complements [`ef_target_atoms`] (bare `EF`).
pub(crate) fn ag_ef_good_atoms(formula: &Formula) -> Option<Vec<String>> {
    let p = detect_ag_ef_target(formula)?;
    let mut atoms = Vec::new();
    collect_target_atoms(formula, p, &mut atoms);
    (!atoms.is_empty()).then_some(atoms)
}

/// D1.8c — build the sound μ-calculus formula that verifies the GR(1) response
/// property `GF assume → GF guarantee` over the **exact** engine. `assume` and
/// `guarantee` are predicate expressions (e.g. `"req == 1"`).
///
/// The property FAILS iff the system has a reachable **bad cycle** — a cycle that
/// hits `assume` infinitely often (`GF assume`) yet avoids `guarantee` forever
/// (`FG ¬guarantee`). The generated formula is `¬EF badcycle`, where
///
/// ```text
/// badcycle = νZ. μY. ((assume ∧ ¬guarantee ∧ ◇Z) ∨ (¬guarantee ∧ ◇Y))
/// EF X     = μW. (X ∨ ◇W)
/// ```
///
/// `badcycle` is the Emerson–Lei fair-cycle set — an infinite `¬guarantee` path
/// recurring through `assume` — and `◇` is `∃input` in the exact model, so this reads
/// "∃ a bad input sequence". Fed to [`exact_symbolic_verdict`] (or a
/// `@mununu_guarantee` annotation on the exact-symbolic verify-auto path), the exact
/// engine reports **Holds** iff the reset state cannot reach any bad cycle — i.e. the
/// GR(1) property genuinely holds on all paths (a *definite*, sound liveness verdict
/// where the existential LTL `GF` translation `AG EF` and predicate abstraction do
/// not).
///
/// Scope: a single `assume`/`guarantee` pair (the GR(1) response core). Generalised
/// (Streett) multi-fairness `⋀ GF aᵢ → ⋀ GF bⱼ` is a future extension.
pub fn gr1_response_formula(assume: &str, guarantee: &str) -> String {
    // badcycle = νZ. μY. ((A ∧ ¬B ∧ ◇Z) ∨ (¬B ∧ ◇Y))
    let bad = format!(
        "nu Z. (mu Y. (((({assume}) and (not ({guarantee}))) and <> Z) \
         or ((not ({guarantee})) and <> Y)))"
    );
    // ¬EF badcycle = ¬ μW. (badcycle ∨ ◇W)
    format!("not (mu W. (({bad}) or <> W))")
}

/// D1.8 — a **stall lasso**: the concrete counterexample witness for a `Violated`
/// `AF p` (all-paths-eventually-`p`) property from the exact engine. `AF p` fails
/// exactly when some initial state can avoid `p` forever — reach a `¬p` cycle
/// staying in `¬p` (the "stall"). The lasso is that path: a `prefix` from the
/// initial state to the cycle entry, then the repeating `cycle`. Each state is a
/// concrete valuation of the state registers.
/// The ranked reachable states of a strategy extraction: the `(state, rank)` pairs reachable from the
/// initial state within the winner's region, plus the per-state-register-value minimum rank. Shared
/// between [`BddBitBlaster::reachable_ranked_states`] (which produces it) and
/// [`BddBitBlaster::controller_mealy_from_layers`] (which consumes it).
type RankedStates = (Vec<(BTreeMap<String, u128>, u32)>, BTreeMap<u128, u32>);

#[derive(Debug, Clone)]
pub struct StallLasso {
    /// States from the initial state up to (excluding) the cycle entry. Empty when
    /// the initial state is itself on the cycle.
    pub prefix: Vec<BTreeMap<String, u128>>,
    /// The repeating `¬p` cycle; `cycle[0]` is the state the last one steps back to.
    /// Empty only in the (guarded) non-total-model deadlock case.
    pub cycle: Vec<BTreeMap<String, u128>>,
    /// P3 — the INPUT assignment that drives each transition of the concatenated
    /// `prefix ++ cycle` path (`inputs[i]` is the input at path-state `i`), for RTL replay.
    /// Empty when a builder does not record inputs (e.g. hand-authored test lassos); the
    /// [`StallLasso`] identity ignores it (see the manual `PartialEq`), so equality is over
    /// the state path only.
    pub inputs: Vec<BTreeMap<String, u128>>,
}

// StallLasso identity is the STATE path (prefix ++ cycle); `inputs` is replay metadata that
// does not affect equality (a lasso witnessing the same path is the same witness).
impl PartialEq for StallLasso {
    fn eq(&self, other: &Self) -> bool {
        self.prefix == other.prefix && self.cycle == other.cycle
    }
}
impl Eq for StallLasso {}

/// One register's concrete value in a [`StallLassoView`] state (serialized `{register, value}`,
/// matching the API `CexCellView`). Values fit in `u64` under the exact bit-blast cap.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LassoCell {
    pub register: String,
    pub value: u64,
}

/// The serde-able surface form of a [`StallLasso`] — reset → `prefix` → repeating `cycle`, plus the
/// per-transition `inputs` (the env-forcing move at each step), each state/input an ordered
/// `{register, value}` list. Shared by the CLI `btor2 game` JSON and the API `Btor2GameResponse`
/// so the two surfaces cannot drift. `inputs[i]` drives the transition out of concatenated-path
/// state `i`; it is the ACTIONABLE signal for an environment-starvation witness ("the env holds
/// `ack = 0` forever").
#[derive(Debug, Clone, serde::Serialize)]
pub struct StallLassoView {
    pub prefix: Vec<Vec<LassoCell>>,
    pub cycle: Vec<Vec<LassoCell>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Vec<LassoCell>>,
}

impl StallLasso {
    /// Convert to the serde surface form ([`StallLassoView`]); `u128` register/input values are
    /// narrowed to `u64` (they fit under the exact engine's bit-blast cap), as the recoverability
    /// counterexample surface already does.
    pub fn to_view(&self) -> StallLassoView {
        let states = |rows: &[BTreeMap<String, u128>]| -> Vec<Vec<LassoCell>> {
            rows.iter()
                .map(|st| {
                    st.iter()
                        .map(|(register, value)| LassoCell {
                            register: register.clone(),
                            value: *value as u64,
                        })
                        .collect()
                })
                .collect()
        };
        StallLassoView {
            prefix: states(&self.prefix),
            cycle: states(&self.cycle),
            inputs: states(&self.inputs),
        }
    }
}

impl BddBitBlaster {
    /// D1.8 — extract a [`StallLasso`] witnessing that `AF p` is **Violated** from the
    /// design's initial state, or `None` when `AF p` holds (no reachable stall).
    ///
    /// `p` is the target-predicate BDD (build it with [`predicate_bdd`], over state
    /// registers). The method computes `stall = EG ¬p = νZ. (¬p ∧ ◇Z)` — the states
    /// with an infinite `p`-avoiding path, exactly `¬⟦AF p⟧` — over the exact model.
    /// If the initial state ([`initial_state_bdd`]) lies in `stall`, it walks a
    /// concrete path inside `stall`: at each step it greedily picks (from the BDD) an
    /// input whose successor stays in `stall`, advances with the concrete
    /// [`eval_step`] simulator, and stops when a state repeats — the cycle. Bounded by
    /// the stall's size, so it terminates.
    ///
    /// The witness is **self-validating**: replay it through `eval_step` and confirm
    /// every state is `¬p` and the cycle closes.
    ///
    /// [`predicate_bdd`]: BddBitBlaster::predicate_bdd
    /// [`initial_state_bdd`]: BddBitBlaster::initial_state_bdd
    /// [`eval_step`]: BddBitBlaster::eval_step
    /// The attractor layers from `seed` under the pre-image `pre`: `L_0 = seed`, `L_k = L_{k-1} ∨
    /// pre(L_{k-1})`, to the fixpoint. Every apply goes through `oom` (M1 PR 3): an exhausted arena
    /// is an `Err` the extractor reports, never a panic.
    fn attractor_layers(
        &self,
        exact: &ExactModel,
        seed: &BDDFunction,
        pre: impl Fn(&BDDFunction) -> Result<BDDFunction, String>,
    ) -> Result<Vec<BDDFunction>, String> {
        let mut layers = vec![seed.clone()];
        loop {
            let prev = layers.last().expect("seeded with one layer");
            exact.charge_iteration()?;
            let next = oom(prev.or(&pre(prev)?))?;
            if &next == prev {
                break;
            }
            layers.push(next);
        }
        Ok(layers)
    }

    /// Does the minterm `m` meet `layer`?
    fn in_layer(&self, m: &BDDFunction, layer: &BDDFunction) -> Result<bool, String> {
        Ok(oom(m.and(layer))? != self.ff)
    }

    /// The least attractor layer (index ≥ 1) containing `m0`, else 1 — the descent's starting index.
    fn descend_index(&self, m0: &BDDFunction, layers: &[BDDFunction]) -> Result<usize, String> {
        for (k, layer) in layers.iter().enumerate().skip(1) {
            if self.in_layer(m0, layer)? {
                return Ok(k);
            }
        }
        Ok(1)
    }

    /// `rank(s)`: the least layer containing the concrete state `s`; `0` for a state in no layer.
    fn rank_of(&self, s: &BTreeMap<String, u128>, layers: &[BDDFunction]) -> Result<u32, String> {
        let mt = self.state_minterm(s)?;
        for (k, layer) in layers.iter().enumerate() {
            if self.in_layer(&mt, layer)? {
                return Ok(k as u32);
            }
        }
        Ok(0)
    }

    /// Up to 1024 distinct concrete initial states of `init` (the forward walks' frontier).
    fn initial_states(&self, init: &BDDFunction) -> Result<Vec<BTreeMap<String, u128>>, String> {
        let mut r = init.clone();
        let mut out = Vec::new();
        for _ in 0..1024 {
            if r == self.ff {
                break;
            }
            let s = self.pick_state_assignment(&r)?;
            r = oom(r.and(&oom(self.state_minterm(&s)?.not())?))?;
            out.push(s);
        }
        Ok(out)
    }

    /// One [`StrategyEntry`] per control value: the inputs forced across that value's min-rank moves
    /// (`is_cell` selects the player's input cells), ranks ascending.
    fn positional_entries(
        &self,
        min_rank: &BTreeMap<u128, u32>,
        moves_by_val: &BTreeMap<u128, BDDFunction>,
        is_cell: impl Fn(&Cell) -> bool,
    ) -> Result<Vec<StrategyEntry>, String> {
        let mut entries: Vec<StrategyEntry> = Vec::new();
        for (&v, &rank) in min_rank {
            let mut forced = BTreeMap::new();
            if let Some(mv) = moves_by_val.get(&v)
                && *mv != self.ff
            {
                for cell in self.cells.iter().filter(|c| is_cell(c)) {
                    if let Some(val) = self.forced_cell_value(mv, cell)? {
                        forced.insert(cell.symbol.clone(), val);
                    }
                }
            }
            entries.push(StrategyEntry {
                state_value: v,
                rank,
                forced_inputs: forced,
            });
        }
        entries.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.state_value.cmp(&b.state_value)));
        Ok(entries)
    }

    /// The lasso / trap representation carries a cell's value as `u128`: a state or input cell
    /// wider than that (reachable since the cap ladder bit-blasts cones the 192-bit cap used to
    /// refuse) has no faithful witness here — none, never a wrapped shift into a wrong minterm
    /// (mununu#723: `pick_assignment` shifts `1u128 << b` for every cell). The refusal is an
    /// `Err`, so every caller records it the way it records any other failed extraction — the
    /// ladder lifts it into `witness_miss` and the report's `witness-unavailable` note. It used to
    /// be an `Ok(None)` that reached only the log: the slang-only lift's gate run 2 (2026-11-05)
    /// shipped the edn IP's endpoint `AG EF Idle` rows as VIOLATED with no path and no note.
    fn refuse_wide_cells(&self) -> Result<(), String> {
        match self.cells.iter().find(|c| c.vars.len() > 128) {
            Some(wide) => Err(format!(
                "no witness: cell `{}` is {} bits wide and the lasso carries a cell as `u128` \
                 (mununu#723) — the verdict stands, the path is omitted",
                wide.symbol,
                wide.vars.len()
            )),
            None => Ok(()),
        }
    }

    pub fn exact_stall_lasso(
        &self,
        file: &Btor2File,
        p: &BDDFunction,
    ) -> Result<Option<StallLasso>, String> {
        // Sibling of the two reachable builders below: `pick_state_assignment` shifts by the bit
        // index too, so a wide cell refuses here as well instead of overflowing.
        self.refuse_wide_cells()?;
        let exact = self.exact_model()?;
        let stall = self.eg_not_p(&exact, p)?;
        // A stall state that is also initial ⇒ AF p is violated from reset.
        let init = self.initial_state_bdd(file)?;
        let bad = oom(init.and(&stall))?;
        if bad == self.ff {
            return Ok(None);
        }
        let s = self.pick_state_assignment(&bad)?;
        self.walk_stall_cycle(&exact, &stall, s, Vec::new(), Vec::new())
            .map(Some)
    }

    /// D1.8b-2 — extract a [`StallLasso`] witnessing that `AG AF p` is **Violated**:
    /// a `¬p` stall is *reachable* from the reset state (not necessarily at reset).
    /// Generalises [`exact_stall_lasso`] (which requires the stall *at* reset): the
    /// lasso's `prefix` is now the reset→stall reach path followed by the `¬p` cycle.
    /// `None` when no stall is reachable (`AG AF p` holds).
    ///
    /// Layered reachability: `L_0 = EG¬p`, `L_k = L_{k-1} ∨ ◇L_{k-1}` (states that can
    /// reach a stall in ≤ k steps). `init ∩ L_∞ ≠ ∅` iff a stall is reachable. The
    /// reach phase descends the layers — each step lands one layer closer via a
    /// concrete [`eval_step`] — then the shared cycle walk closes the `¬p` cycle.
    ///
    /// [`exact_stall_lasso`]: BddBitBlaster::exact_stall_lasso
    /// [`eval_step`]: BddBitBlaster::eval_step
    pub fn exact_reachable_stall_lasso(
        &self,
        file: &Btor2File,
        p: &BDDFunction,
    ) -> Result<Option<StallLasso>, String> {
        self.refuse_wide_cells()?;
        let exact = self.exact_model()?;
        let stall = self.eg_not_p(&exact, p)?;
        if stall == self.ff {
            return Ok(None);
        }
        // Reach layers: L_0 = stall, L_k = L_{k-1} ∨ ◇L_{k-1}.
        let layers = self.attractor_layers(&exact, &stall, |x| exact.diamond_pre(x))?;
        let can_reach = layers.last().expect("seeded with one layer").clone();
        let init = self.initial_state_bdd(file)?;
        let bad = oom(init.and(&can_reach))?;
        if bad == self.ff {
            return Ok(None);
        }
        // Reach phase: from an initial state that can reach a stall, descend one layer
        // per step until inside the stall, recording the reset→stall prefix.
        let mut s = self.pick_state_assignment(&bad)?;
        let mut prefix: Vec<BTreeMap<String, u128>> = Vec::new();
        let mut inputs: Vec<BTreeMap<String, u128>> = Vec::new();
        // M8 — nested layers, descending index: tracked and lowered, never rescanned (see
        // `exact_reachable_trap_path`); one minterm per step.
        let m0 = self.state_minterm(&s)?;
        let mut k = self.descend_index(&m0, &layers)?;
        for _ in 0..1_000_000 {
            let m = self.state_minterm(&s)?;
            if self.in_layer(&m, &stall)? {
                break; // reached the stall
            }
            prefix.push(s.clone());
            // s ∈ L_k \ L_{k-1} (k minimal) ⇒ s ∈ ◇L_{k-1}: a successor lands in L_{k-1}.
            while k > 1 && self.in_layer(&m, &layers[k - 1])? {
                k -= 1;
            }
            let good = oom(m.and(&exact.to_next(&layers[k - 1])?))?;
            if good == self.ff {
                return Ok(Some(StallLasso {
                    prefix,
                    cycle: Vec::new(),
                    inputs,
                }));
            }
            let full = self.pick_full_assignment(&good)?;
            inputs.push(self.input_assignment(&full));
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            s = ns;
        }
        self.walk_stall_cycle(&exact, &stall, s, prefix, inputs)
            .map(Some)
    }

    /// P3 — extract a concrete path witnessing that `AG EF p` is **Violated**: a state
    /// reachable from reset from which `p` is UNREACHABLE (the "trap" `¬EF p`), plus the
    /// reset→trap prefix. `¬EF p` is absorbing (if you cannot reach `p`, no successor can
    /// either), so the witness needs no cycle walk — the trap state is a single-state
    /// absorbing `cycle`. `None` when the trap is unreachable (`AG EF p` holds).
    ///
    /// Reuses the layered reachability of [`exact_reachable_stall_lasso`] with `trap = ¬EF p`
    /// in place of `stall = EG¬p`; the reach phase descends one layer per concrete
    /// [`eval_step`] until inside the trap.
    ///
    /// [`exact_reachable_stall_lasso`]: BddBitBlaster::exact_reachable_stall_lasso
    /// [`eval_step`]: BddBitBlaster::eval_step
    pub fn exact_reachable_trap_path(
        &self,
        file: &Btor2File,
        p: &BDDFunction,
    ) -> Result<Option<StallLasso>, String> {
        self.refuse_wide_cells()?;
        let exact = self.exact_model()?;
        let trap = self.not_ef_p(&exact, p)?;
        if trap == self.ff {
            return Ok(None); // EF p holds everywhere ⇒ AG EF p holds
        }
        // Reach layers: L_0 = trap, L_k = L_{k-1} ∨ ◇L_{k-1}.
        let layers = self.attractor_layers(&exact, &trap, |x| exact.diamond_pre(x))?;
        let init = self.initial_state_bdd(file)?;
        let bad = oom(init.and(layers.last().expect("seeded with one layer")))?;
        if bad == self.ff {
            return Ok(None); // the trap is unreachable ⇒ AG EF p holds
        }
        // Reach phase: descend one layer per step until inside the trap, recording the prefix.
        //
        // M8 (engine-performance roadmap) — the layers are NESTED (`L_{k-1} ⊆ L_k`) and the
        // successor is chosen inside `L_{k-1}`, so the current state's layer index only ever
        // DECREASES: it is found once and then lowered while the state sits in a deeper layer,
        // amortised O(L) over the whole descent. The previous form rescanned the layers from 1 on
        // every step and rebuilt `state_minterm(s)` inside the scan — O(L²) minterm constructions,
        // 170 s for a 16k-step path on a 14-bit trap counter, against a sub-second fixpoint. The
        // minterm is also built once per step instead of three times.
        let mut s = self.pick_state_assignment(&bad)?;
        let mut prefix: Vec<BTreeMap<String, u128>> = Vec::new();
        let mut inputs: Vec<BTreeMap<String, u128>> = Vec::new();
        let m0 = self.state_minterm(&s)?;
        let mut k = self.descend_index(&m0, &layers)?;
        for _ in 0..1_000_000 {
            let m = self.state_minterm(&s)?;
            if self.in_layer(&m, &trap)? {
                // Reached the trap: `s` witnesses `¬EF p`; it is absorbing (a 1-state cycle).
                return Ok(Some(StallLasso {
                    prefix,
                    cycle: vec![s],
                    inputs,
                }));
            }
            prefix.push(s.clone());
            // The minimal layer of `s`: never above the previous step's `k - 1`, possibly deeper.
            while k > 1 && self.in_layer(&m, &layers[k - 1])? {
                k -= 1;
            }
            let good = oom(m.and(&exact.to_next(&layers[k - 1])?))?;
            if good == self.ff {
                return Ok(Some(StallLasso {
                    prefix,
                    cycle: Vec::new(),
                    inputs,
                }));
            }
            let full = self.pick_full_assignment(&good)?;
            inputs.push(self.input_assignment(&full));
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            s = ns;
        }
        Ok(None)
    }

    /// P2.5-E T2 — a concrete WINNING PLAY for `AG EF good`: the environment's positional strategy
    /// exhibited as a `(state, input)` trajectory from the initial state that REACHES `p` (`good`). It is
    /// the DUAL of [`Self::exact_reachable_trap_path`] (which descends toward the trap): here we descend
    /// the `EF(good)` attractor toward `good`, and at each state pick an input that strictly decreases the
    /// reachability rank. A POSITIONAL discipline surfaces directly in the trace — the SAME input takes
    /// different values in different states (e.g. `boot_req=1` at Idle, `boot_req=0` at BootDone) — which
    /// no constant hold can express. `prefix`/`inputs` are the play; `cycle` holds the reached `good`
    /// state. `None` if `good` is unreachable from the initial state.
    ///
    /// **Engine (§16):** `exact-symbolic` ROBDD — the `EF` attractor layers (`diamond_pre` = ∃input) +
    /// the concrete minterm descent (`pick_full_assignment`/`eval_step`), reusing the trap-path machinery.
    pub fn reach_good_play(
        &self,
        file: &Btor2File,
        p: &BDDFunction,
    ) -> Result<Option<StallLasso>, String> {
        let exact = self.exact_model()?;
        // EF(good) attractor layers toward `good`: L_0 = good, L_k = L_{k-1} ∨ ◇L_{k-1}.
        let layers = self.attractor_layers(&exact, p, |x| exact.diamond_pre(x))?;
        let init = self.initial_state_bdd(file)?;
        let reachable = oom(init.and(layers.last().expect("seeded with one layer")))?;
        if reachable == self.ff {
            return Ok(None); // good unreachable from init
        }
        let mut s = self.pick_state_assignment(&reachable)?;
        let mut prefix: Vec<BTreeMap<String, u128>> = Vec::new();
        let mut inputs: Vec<BTreeMap<String, u128>> = Vec::new();
        let m0 = self.state_minterm(&s)?;
        let mut k = self.descend_index(&m0, &layers)?;
        for _ in 0..1_000_000 {
            let m = self.state_minterm(&s)?;
            if self.in_layer(&m, p)? {
                return Ok(Some(StallLasso {
                    prefix,
                    cycle: vec![s],
                    inputs,
                }));
            }
            prefix.push(s.clone());
            // Current attractor rank `k`; pick an input stepping into layer `k-1` (rank strictly down).
            // M8 — the rank only decreases along the play: lowered from the previous value, not rescanned.
            while k > 1 && self.in_layer(&m, &layers[k - 1])? {
                k -= 1;
            }
            let good = oom(m.and(&exact.to_next(&layers[k - 1])?))?;
            if good == self.ff {
                return Ok(None); // no rank-decreasing move (should not happen inside the attractor)
            }
            let full = self.pick_full_assignment(&good)?;
            inputs.push(self.input_assignment(&full));
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            s = ns;
        }
        Ok(None)
    }

    /// P2.5-E — the full positional strategy (see [`PositionalStrategy`]). The `EF(good)` attractor gives each
    /// state its rank; concrete forward reachability from the initial state enumerates the real reachable
    /// states; the forced inputs per control state are projected from the rank-decreasing moves.
    fn env_positional_strategy(
        &self,
        file: &Btor2File,
        good: &BDDFunction,
        reg_name: &str,
    ) -> Result<Option<PositionalStrategy>, String> {
        let exact = self.exact_model()?;
        // EF(good) attractor layers: L_0 = good, L_k = L_{k-1} ∨ ◇L_{k-1}. rank(s) = min k: s ∈ L_k.
        let layers = self.attractor_layers(&exact, good, |x| exact.diamond_pre(x))?;
        let winning = layers.last().expect("seeded with one layer").clone();
        let init = self.initial_state_bdd(file)?;
        if oom(init.and(&winning))? == self.ff {
            return Ok(None); // good unreachable from init — no strategy
        }
        // The strategy is indexed by this state register.
        if !self
            .cells
            .iter()
            .any(|c| c.is_state && c.symbol == reg_name)
        {
            return Ok(None);
        }
        // Concrete forward reachability from init (under all inputs) — stays on the design's real states,
        // so the free reset does not make every encoding "winning" (a symbolic winning-region walk would).
        let mut frontier = self.initial_states(&init)?;
        let mut visited: std::collections::HashSet<BTreeMap<String, u128>> =
            std::collections::HashSet::new();
        let mut reached: Vec<(BTreeMap<String, u128>, u32)> = Vec::new();
        let mut guard = 0usize;
        while let Some(s) = frontier.pop() {
            guard += 1;
            if guard > 200_000 {
                break; // reachable-set guard (should never fire for a control FSM)
            }
            if !visited.insert(s.clone()) {
                continue;
            }
            for ns in self.concrete_successors(&exact, &s)? {
                if !visited.contains(&ns) {
                    frontier.push(ns);
                }
            }
            // mununu#1370 — only a state that can reach `good` carries a row. A reachable state
            // in no attractor layer (a trap: an error or locked state, once the reset is held)
            // used to get `rank_of`'s 0 and read as a state already in `good`; through the
            // per-value minimum it also erased the real row of its control state.
            if self.in_layer(&self.state_minterm(&s)?, &winning)? {
                let k = self.rank_of(&s, &layers)?;
                reached.push((s, k));
            }
        }
        // The min rank per state-register value (its shortest distance to `good`).
        let min_rank = min_rank_by_value(&reached, reg_name);
        // The forced-input discipline is projected from the rank-decreasing moves of the MIN-RANK
        // states of each control value (its fastest-progress behaviour). Aggregating over higher-rank
        // states of the same control value — which may branch differently on OTHER registers (e.g. a
        // wipe-round flag) — would cancel the forcing; the min-rank moves are the clean discipline.
        let mut moves_by_val: BTreeMap<u128, BDDFunction> = BTreeMap::new();
        for (s, k) in &reached {
            let v = *s.get(reg_name).unwrap_or(&0);
            if *k == 0 || *k != min_rank[&v] {
                continue;
            }
            let m = oom(self
                .state_minterm(s)?
                .and(&exact.move_into(&layers[(*k - 1) as usize])?))?;
            union_into(&mut moves_by_val, v, m)?;
        }
        let entries = self.positional_entries(&min_rank, &moves_by_val, |c| !c.is_state)?;
        Ok(Some(PositionalStrategy {
            state_register: reg_name.to_string(),
            entries,
        }))
    }

    /// P2.5-F (b) — the ENVIRONMENT STARVATION LASSO for an unrealizable RECURRENCE game `GF good` (see
    /// [`exact_two_player_recurrence_stall_lasso`] for the contract). Mirrors [`Self::exact_reachable_stall_lasso`]
    /// but on the input-partitioned model with `cpre_environment` in place of `diamond_pre`: the stall is
    /// `stall_env = νZ. (¬good ∧ CPre_env Z)` (env forces `¬good` forever), reached under env-forcing.
    /// Returns `None` when the env cannot force a reachable `¬good`-forever region (realizable, or a
    /// subtler co-Büchi). Each concrete step (descent and cycle) plays the environment's `∀ctrl`-robust
    /// move ([`ExactModel::env_forcing_moves`]) with an arbitrary controller response, so the recorded
    /// `inputs` are the FAITHFUL "env forces `¬good` no matter what the controller does" trace — the ack
    /// the environment withholds — not a lazy coincidence, and `¬good` holds on the whole cycle.
    fn two_player_recurrence_stall_lasso(
        &self,
        file: &Btor2File,
        good: &BDDFunction,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<Option<StallLasso>, String> {
        let exact = self.exact_model_partitioned(controllable)?;
        // stall_env = νZ. (¬good ∧ CPre_env Z): the env forces ¬good forever (∀ctrl ∃env), so `good` is
        // never visited again once here — the co-Büchi core.
        let not_good = oom(good.not())?;
        let mut stall = self.tt.clone();
        loop {
            let next = oom(not_good.and(&exact.cpre_environment(&stall)?))?;
            if next == stall {
                break;
            }
            stall = next;
        }
        if stall == self.ff {
            return Ok(None); // the env can force ¬good-forever nowhere → no simple starvation witness.
        }
        // Reach layers under env-forcing: L_0 = stall_env, L_k = L_{k-1} ∨ CPre_env(L_{k-1}).
        let layers = self.attractor_layers(&exact, &stall, |x| exact.cpre_environment(x))?;
        let init = self.initial_state_bdd(file)?;
        let bad = oom(init.and(layers.last().expect("seeded with one layer")))?;
        if bad == self.ff {
            return Ok(None); // the env cannot force the play into the stall from reset.
        }
        // One env-forcing concrete step from `s`: pick the env's `∀ctrl`-robust move into `target`
        // (`env_forcing_moves`), intersected with `move_into(target)` so the chosen `(ctrl, env)` keeps
        // the constraints and lands in `target`, then step via `eval_step`. Non-empty whenever
        // `s ∈ CPre_env(target)`. `Ok(None)` when no such move exists.
        /// `(input, next_state)` of one env-forcing step; `None` when no move lands in the target.
        type EnvStep = Result<Option<(BTreeMap<String, u128>, BTreeMap<String, u128>)>, String>;
        let env_step = |s: &BTreeMap<String, u128>, target: &BDDFunction| -> EnvStep {
            let moves = oom(oom(self
                .state_minterm(s)?
                .and(&exact.env_forcing_moves(target)?))?
            .and(&exact.move_into(target)?))?;
            if moves == self.ff {
                return Ok(None);
            }
            let full = self.pick_full_assignment(&moves)?;
            let input = self.input_assignment(&full);
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            Ok(Some((input, ns)))
        };
        // Reach phase: descend one env-forcing layer per concrete step, recording the reset→stall prefix.
        let mut s = self.pick_state_assignment(&bad)?;
        let mut prefix: Vec<BTreeMap<String, u128>> = Vec::new();
        let mut inputs: Vec<BTreeMap<String, u128>> = Vec::new();
        // M8 — tracked, descending layer index (see `exact_reachable_trap_path`).
        let m0 = self.state_minterm(&s)?;
        let mut k = self.descend_index(&m0, &layers)?;
        for _ in 0..1_000_000 {
            let m = self.state_minterm(&s)?;
            if self.in_layer(&m, &stall)? {
                break; // reached the stall
            }
            prefix.push(s.clone());
            // s ∈ L_k \ L_{k-1} (k minimal) ⇒ s ∈ CPre_env(L_{k-1}): the env can force a successor there.
            while k > 1 && self.in_layer(&m, &layers[k - 1])? {
                k -= 1;
            }
            match env_step(&s, &layers[k - 1])? {
                Some((inp, ns)) => {
                    inputs.push(inp);
                    s = ns;
                }
                None => {
                    return Ok(Some(StallLasso {
                        prefix,
                        cycle: Vec::new(),
                        inputs,
                    }));
                }
            }
        }
        // Cycle phase: stay in the stall under env-forcing until a state repeats — the ¬good cycle.
        let mut cyc: Vec<BTreeMap<String, u128>> = Vec::new();
        for _ in 0..1_000_000 {
            if let Some(j) = cyc.iter().position(|prev| *prev == s) {
                let cycle = cyc.split_off(j);
                prefix.extend(cyc); // pre-cycle stall states → prefix
                return Ok(Some(StallLasso {
                    prefix,
                    cycle,
                    inputs,
                }));
            }
            cyc.push(s.clone());
            match env_step(&s, &stall)? {
                Some((inp, ns)) => {
                    inputs.push(inp);
                    s = ns;
                }
                None => {
                    prefix.extend(cyc);
                    return Ok(Some(StallLasso {
                        prefix,
                        cycle: Vec::new(),
                        inputs,
                    }));
                }
            }
        }
        prefix.extend(cyc);
        Ok(Some(StallLasso {
            prefix,
            cycle: Vec::new(),
            inputs,
        }))
    }

    /// Concrete forward reachability from the initial state, kept to `region`, tagging each reachable
    /// in-region state with its attractor `rank` (the least `k` with the state in `layers[k]`; `0` for a
    /// state in no layer — e.g. the environment's ¬winning region under the controller's attractor
    /// layers). Returns the ranked states plus, per `reg_name` value, its minimum rank (fastest
    /// progress). The FORWARD walk (not a symbolic pre-image) keeps the free reset from making every
    /// encoding reachable. Shared by the reachability and Büchi strategy extractors.
    fn reachable_ranked_states(
        &self,
        file: &Btor2File,
        exact: &ExactModel,
        region: &BDDFunction,
        layers: &[BDDFunction],
        reg_name: &str,
    ) -> Result<RankedStates, String> {
        // M1 PR 3 — an exhausted arena (mununu#462 used to degrade the init to the empty set) is now
        // an `Err` the strategy extractor reports, not an empty ranking read as "no strategy".
        let init = self.initial_state_bdd(file)?;
        let mut frontier = self.initial_states(&init)?;
        let mut visited: std::collections::HashSet<BTreeMap<String, u128>> =
            std::collections::HashSet::new();
        let mut reached: Vec<(BTreeMap<String, u128>, u32)> = Vec::new();
        let mut stuck: Vec<(BTreeMap<String, u128>, u32)> = Vec::new();
        let can_move = exact.environment_can_move()?;
        let mut guard = 0usize;
        while let Some(s) = frontier.pop() {
            guard += 1;
            if guard > 200_000 {
                break;
            }
            if !visited.insert(s.clone()) {
                continue;
            }
            for ns in self.concrete_successors(exact, &s)? {
                if !visited.contains(&ns) {
                    frontier.push(ns);
                }
            }
            // Only states in the winner's region carry a strategy row.
            let m = self.state_minterm(&s)?;
            if self.in_layer(&m, region)? {
                let k = self.rank_of(&s, layers)?;
                if self.in_layer(&m, &can_move)? {
                    reached.push((s, k));
                } else {
                    stuck.push((s, k));
                }
            }
        }
        // mununu#1537 — a state with no legal input asks for no move. It gives the row of its
        // register value only where no other state has that value.
        let value = |s: &BTreeMap<String, u128>| *s.get(reg_name).unwrap_or(&0);
        let moving: std::collections::HashSet<u128> =
            reached.iter().map(|(s, _)| value(s)).collect();
        stuck.retain(|(s, _)| !moving.contains(&value(s)));
        reached.extend(stuck);
        // Min rank per state-register value (its fastest progress, as in the 1-player extractor).
        let min_rank = min_rank_by_value(&reached, reg_name);
        Ok((reached, min_rank))
    }

    /// Build the controller's [`MealyStrategy`] from precomputed attractor `layers`, the ranked reachable
    /// `reached` states and their per-value `min_rank`. `recur_target`: `None` = rank-0 states are
    /// terminal (a REACH goal — no move); `Some(w)` = rank-0 states force a move into `w` (a BÜCHI recur
    /// point — visit `good`, then re-enter the winning region so `good` recurs). At each min-rank control
    /// value force a rank-decreasing (or, at rank 0 with a recur target, region-re-entering) move:
    /// env-independent when one exists (Moore fast-path, [`ExactModel::ctrl_forcing_moves`]), else one
    /// response per environment input ([`ExactModel::move_into`] — a genuinely reactive controller, since
    /// the controller is the `∀env ∃ctrl` responder).
    fn controller_mealy_from_layers(
        &self,
        exact: &ExactModel,
        reg_name: &str,
        controllable: &std::collections::HashSet<String>,
        layers: &[BDDFunction],
        recur_target: Option<&BDDFunction>,
        ranked: &RankedStates,
    ) -> Result<MealyStrategy, String> {
        let (reached, min_rank) = ranked;
        const MAX_REACTIVE_MOVES: usize = 256;
        let (ctrl_cells, env_cells): (Vec<&Cell>, Vec<&Cell>) = self
            .cells
            .iter()
            .filter(|c| !c.is_state)
            .partition(|c| controllable.contains(&c.symbol));
        // Per value: the union of its min-rank state minterms + that value's (uniform) rank.
        let mut states_by_val: BTreeMap<u128, (BDDFunction, u32)> = BTreeMap::new();
        for (s, k) in reached {
            let v = *s.get(reg_name).unwrap_or(&0);
            if *k != min_rank[&v] {
                continue;
            }
            let mt = self.state_minterm(s)?;
            match states_by_val.get_mut(&v) {
                Some((acc, _)) => *acc = oom(acc.or(&mt))?,
                None => {
                    states_by_val.insert(v, (mt, *k));
                }
            }
        }
        let mut entries: Vec<MealyEntry> = Vec::new();
        for (&v, (mt, rank)) in &states_by_val {
            // The set the forced move must land in: the next-lower attractor layer (rank ≥ 1), or — at a
            // rank-0 state with a recur target — the winning region itself (Büchi recur). A rank-0 reach
            // goal (no recur target) needs no move.
            let target = if *rank == 0 {
                match recur_target {
                    None => {
                        entries.push(MealyEntry {
                            state_value: v,
                            rank: 0,
                            moves: Vec::new(),
                            complete: true,
                        });
                        continue;
                    }
                    Some(w) => w,
                }
            } else {
                &layers[(*rank - 1) as usize]
            };
            // No legal environment input: nothing to answer (mununu#1537).
            if oom(mt.and(&exact.environment_can_move()?))? == self.ff {
                entries.push(MealyEntry {
                    state_value: v,
                    rank: *rank,
                    moves: Vec::new(),
                    complete: true,
                });
                continue;
            }
            // Moore fast-path: a single controllable move robust to every environment input.
            let moore = exact.ctrl_forcing_moves(target)?;
            let for_all = self.in_every_state(mt, &moore)?;
            if let Some(forced_ctrl) = self.values_that_suffice(&for_all, &ctrl_cells)? {
                entries.push(MealyEntry {
                    state_value: v,
                    rank: *rank,
                    moves: vec![MealyMove {
                        env_inputs: BTreeMap::new(),
                        forced_ctrl,
                    }],
                    complete: true,
                });
                continue;
            }
            // Reactive: enumerate one controllable response per legal environment-input valuation,
            // one that serves every state of the row where there is one. The state is in the
            // attractor, so every legal environment column has a response.
            let legal = oom(mt.and(&exact.legal_environment_moves()?))?;
            let here = oom(mt.and(&exact.move_into(target)?))?;
            let for_all = oom(self
                .in_every_state(mt, &oom(here.or(&oom(legal.not())?))?)?
                .and(&here))?;
            let mut rem = here.clone();
            let mut fits_every_state = true;
            let mut moves: Vec<MealyMove> = Vec::new();
            for _ in 0..MAX_REACTIVE_MOVES {
                if rem == self.ff {
                    break;
                }
                let mut from = oom(rem.and(&for_all))?;
                if from == self.ff {
                    fits_every_state = false;
                    from = rem.clone();
                }
                let full = self.pick_full_assignment(&from)?;
                let shown = |cells: &[&Cell]| -> BTreeMap<String, u128> {
                    cells
                        .iter()
                        .map(|c| (c.symbol.clone(), *full.get(&c.symbol).unwrap_or(&0)))
                        .collect()
                };
                let env_inputs = shown(&env_cells);
                let forced_ctrl = shown(&ctrl_cells);
                let mut env_mt = self.tt.clone();
                for cell in &env_cells {
                    let value = env_inputs.get(&cell.symbol).copied().unwrap_or(0);
                    env_mt = oom(env_mt.and(&self.cell_is(cell, value)?))?;
                }
                moves.push(MealyMove {
                    env_inputs,
                    forced_ctrl,
                });
                rem = oom(rem.and(&oom(env_mt.not())?))?;
            }
            entries.push(MealyEntry {
                state_value: v,
                rank: *rank,
                moves,
                // false = the reactive fan-out hit the bound, or a move serves only some of the
                // states with this register value (no silent cap)
                complete: rem == self.ff && fits_every_state,
            });
        }
        entries.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.state_value.cmp(&b.state_value)));
        Ok(MealyStrategy {
            state_register: reg_name.to_string(),
            entries,
        })
    }

    /// P2.5-F (b) — the CONTROLLER's Mealy strategy for a REALIZABLE recurrence (Büchi) game `GF good`
    /// (force `good` infinitely often). `None` when the game is unrealizable (the initial state is not in
    /// the Büchi winning region — the actionable witness is then the environment starvation lasso, see
    /// [`exact_two_player_recurrence_stall_lasso`]) or `reg_name` is not a state register.
    ///
    /// **Engine (§16):** `exact-symbolic` ROBDD. The Büchi winning region is `W = νZ. Attr_ctrl(good ∧
    /// CPre_ctrl Z)` (Emerson–Lei); the memoryless controller strategy attracts to the recur set `R =
    /// good ∧ CPre_ctrl W` and, from `R`, re-enters `W`, so `R ⊆ good` is visited infinitely often
    /// (positional determinacy of Büchi games). Reuses [`Self::controller_mealy_from_layers`] with the
    /// attractor layers to `R` and a recur target of `W`.
    fn two_player_buchi_strategy(
        &self,
        file: &Btor2File,
        good: &BDDFunction,
        reg_name: &str,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<Option<TwoPlayerStrategy>, String> {
        if !self
            .cells
            .iter()
            .any(|c| c.is_state && c.symbol == reg_name)
        {
            return Ok(None);
        }
        let exact = self.exact_model_partitioned(controllable)?;
        // Büchi winning region W = νZ. Attr_ctrl(good ∧ CPre_ctrl Z): start at ⊤ and shrink.
        let mut w = self.tt.clone();
        loop {
            let recur = oom(good.and(&exact.cpre_controllable(&w)?))?;
            let mut attr = recur;
            loop {
                let next = oom(attr.or(&exact.cpre_controllable(&attr)?))?;
                if next == attr {
                    break;
                }
                attr = next;
            }
            if attr == w {
                break;
            }
            w = attr;
        }
        let init = self.initial_state_bdd(file)?;
        // Realizable iff EVERY initial state is winning (the verdict's reading; PR C, 2026-10-23).
        if oom(init.and(&oom(w.not())?))? != self.ff {
            return Ok(None); // unrealizable Büchi → the env starvation lasso is the witness, not a strategy
        }
        // Attractor layers to the recur set R = good ∧ CPre_ctrl W (L_0 = R, …, L_last = W).
        let recur = oom(good.and(&exact.cpre_controllable(&w)?))?;
        let layers = self.attractor_layers(&exact, &recur, |x| exact.cpre_controllable(x))?;
        let ranked = self.reachable_ranked_states(file, &exact, &w, &layers, reg_name)?;
        Ok(Some(TwoPlayerStrategy::ControllerStrategy(
            self.controller_mealy_from_layers(
                &exact,
                reg_name,
                controllable,
                &layers,
                Some(&w),
                &ranked,
            )?,
        )))
    }

    /// P2.5-F — synthesize the two-player strategy for the controllable-reachability game to `good`, with
    /// `controllable` the controller's input names. Solves the attractor `μX. good ∨ CPre_ctrl(X)`; the
    /// controller wins iff `init ⊆ attractor`. Returns the WINNER's strategy, and the Mealy/positional
    /// asymmetry is intrinsic to the game (`CPre_ctrl = ∀env ∃ctrl` — the environment moves, the
    /// controller responds):
    /// - **realizable** (controller wins): a [`MealyStrategy`]. At each reachable winning state force a
    ///   rank-decreasing controllable move: env-independent when one exists ([`ExactModel::ctrl_forcing_moves`]
    ///   — the Moore fast-path), else ONE response per environment input ([`ExactModel::move_into`] — a
    ///   genuinely reactive controller, since the controller is the responder). With all inputs
    ///   controllable this is Moore everywhere and `MealyStrategy::as_positional` equals the 1-player
    ///   [`Self::env_positional_strategy`].
    /// - **unrealizable** (environment wins): a positional [`PositionalStrategy`] — the environment is the
    ///   first-mover, so its winning strategy is state-indexed. Each reachable state OUTSIDE the attractor
    ///   forces ENVIRONMENT inputs that keep the play out of it ([`ExactModel::env_forcing_moves`],
    ///   ∀ctrl-robust). A safety/maintain strategy, so every row has rank 0.
    ///
    /// `None` when `reg_name` is not a state register.
    fn two_player_strategy(
        &self,
        file: &Btor2File,
        good: &BDDFunction,
        reg_name: &str,
        controllable: &std::collections::HashSet<String>,
    ) -> Result<Option<TwoPlayerStrategy>, String> {
        let exact = self.exact_model_partitioned(controllable)?;
        // Controllable-reachability attractor: L_0 = good, L_k = L_{k-1} ∨ CPre_ctrl(L_{k-1}).
        // rank(s) = min k : s ∈ L_k. The controller wins from init iff init ⊆ the fixpoint.
        let layers = self.attractor_layers(&exact, good, |x| exact.cpre_controllable(x))?;
        let winning = layers.last().expect("seeded with one layer").clone();
        if !self
            .cells
            .iter()
            .any(|c| c.is_state && c.symbol == reg_name)
        {
            return Ok(None);
        }
        let init = self.initial_state_bdd(file)?;
        // The controller wins iff EVERY initial state is in the attractor — the verdict's reading
        // (`exact_two_player_verdict`: Holds ⇔ the formula holds at every initial state). Testing
        // `init ∩ winning ≠ ∅` instead returned a controller strategy for a game whose verdict is
        // unrealizable when the initial value is free (PR C, 2026-10-23).
        let realizable = oom(init.and(&oom(winning.not())?))? == self.ff;
        // The winner's region: the controller lives inside the attractor; the environment lives outside it
        // (by determinacy of the reachability game, ¬attractor is the environment's winning region).
        let region = if realizable {
            winning.clone()
        } else {
            oom(winning.not())?
        };
        let ranked = self.reachable_ranked_states(file, &exact, &region, &layers, reg_name)?;
        if realizable {
            // CONTROLLER (Mealy): a rank-decreasing forced move at each reachable winning state; the
            // rank-0 (`good`) states are terminal (`recur_target = None` — a REACH goal, not a Büchi
            // recur). `cpre_controllable = ∀env ∃ctrl`, so the responder may be reactive.
            Ok(Some(TwoPlayerStrategy::ControllerStrategy(
                self.controller_mealy_from_layers(
                    &exact,
                    reg_name,
                    controllable,
                    &layers,
                    None,
                    &ranked,
                )?,
            )))
        } else {
            // ENVIRONMENT counterstrategy — positional (the environment is the first-mover). At each
            // reachable state outside the attractor force env inputs keeping the play out of it
            // (`env_forcing_moves`, robust to every controllable move). The `∀ctrl` is the correct dual of
            // `cpre_controllable`'s `∀env ∃ctrl`, so this exists iff the controller has no strategy.
            let (reached, min_rank) = &ranked;
            let forcing = exact.env_forcing_moves(&region)?;
            let mut states_by_val: BTreeMap<u128, BDDFunction> = BTreeMap::new();
            for (s, k) in reached {
                let v = *s.get(reg_name).unwrap_or(&0);
                if *k == min_rank[&v] {
                    union_into(&mut states_by_val, v, self.state_minterm(s)?)?;
                }
            }
            let env_cells: Vec<&Cell> = self
                .cells
                .iter()
                .filter(|c| !c.is_state && !controllable.contains(&c.symbol))
                .collect();
            let mut entries: Vec<StrategyEntry> = Vec::new();
            for (&state_value, at) in &states_by_val {
                // One move that serves every state of the row; where there is none, the inputs
                // that every state's own move agrees on.
                let for_all = self.in_every_state(at, &forcing)?;
                let forced_inputs = match self.values_that_suffice(&for_all, &env_cells)? {
                    Some(values) => values,
                    None => {
                        let moves = oom(at.and(&forcing))?;
                        let mut agreed = BTreeMap::new();
                        for cell in &env_cells {
                            if let Some(value) = self.forced_cell_value(&moves, cell)? {
                                agreed.insert(cell.symbol.clone(), value);
                            }
                        }
                        agreed
                    }
                };
                entries.push(StrategyEntry {
                    state_value,
                    rank: min_rank[&state_value],
                    forced_inputs,
                });
            }
            entries.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.state_value.cmp(&b.state_value)));
            Ok(Some(TwoPlayerStrategy::EnvironmentCounterstrategy(
                PositionalStrategy {
                    state_register: reg_name.to_string(),
                    entries,
                },
            )))
        }
    }

    /// The distinct concrete next-states reachable from `s` under some constraint-respecting input.
    /// Enumerates by picking a full `(state = s, input)` assignment, stepping it, then subtracting every
    /// input that leads to that successor — so the loop count is the number of DISTINCT successors (few).
    fn concrete_successors(
        &self,
        exact: &ExactModel,
        s: &BTreeMap<String, u128>,
    ) -> Result<Vec<BTreeMap<String, u128>>, String> {
        let mut rem = oom(self.state_minterm(s)?.and(&self.constraint_bdd))?;
        let mut outs = Vec::new();
        for _ in 0..4096 {
            if rem == self.ff {
                break;
            }
            let full = self.pick_full_assignment(&rem)?;
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            // M1 PR 3 — an arena exhaustion propagates (mununu#543 truncated the enumeration instead,
            // because the ranking was infallible then): the extractor reports the reason, never a
            // shorter list read as the whole.
            let nx = exact.to_next(&self.state_minterm(&ns)?)?;
            rem = oom(rem.and(&oom(nx.not())?))?;
            outs.push(ns);
        }
        Ok(outs)
    }

    /// `cell = value` over the cell's variables.
    fn cell_is(&self, cell: &Cell, value: u128) -> Result<BDDFunction, String> {
        let mut is = self.tt.clone();
        for (b, var) in cell.vars.iter().enumerate() {
            let lit = if (value >> b) & 1 == 1 {
                var.clone()
            } else {
                oom(var.not())?
            };
            is = oom(is.and(&lit))?;
        }
        Ok(is)
    }

    /// The input valuations that are in `moves` at every state of `at`: `∀s ∈ at. moves(s, ·)`.
    fn in_every_state(&self, at: &BDDFunction, moves: &BDDFunction) -> Result<BDDFunction, String> {
        use oxidd::BooleanFunctionQuant;
        let mut state_cube = self.tt.clone();
        for var in self
            .cells
            .iter()
            .filter(|c| c.is_state)
            .flat_map(|c| &c.vars)
        {
            state_cube = oom(state_cube.and(var))?;
        }
        oom(oom(moves.or(&oom(at.not())?))?.forall(&state_cube))
    }

    /// Values of `cells` that put an input valuation in `moves` whatever the other inputs are: the
    /// forced ones, and, where those are not enough (`c1 != c2` forces neither), more, none of
    /// which can be left out. `None` when `moves` is empty.
    fn values_that_suffice(
        &self,
        moves: &BDDFunction,
        cells: &[&Cell],
    ) -> Result<Option<BTreeMap<String, u128>>, String> {
        if *moves == self.ff {
            return Ok(None);
        }
        let mut shown = BTreeMap::new();
        let mut picked: Vec<&Cell> = Vec::new();
        let mut fixed = self.tt.clone();
        for cell in cells {
            if let Some(value) = self.forced_cell_value(moves, cell)? {
                shown.insert(cell.symbol.clone(), value);
                fixed = oom(fixed.and(&self.cell_is(cell, value)?))?;
            }
        }
        for cell in cells {
            if oom(fixed.and(&oom(moves.not())?))? == self.ff {
                break;
            }
            if shown.contains_key(&cell.symbol) {
                continue;
            }
            let full = self.pick_full_assignment(&oom(moves.and(&fixed))?)?;
            let value = *full.get(&cell.symbol).unwrap_or(&0);
            shown.insert(cell.symbol.clone(), value);
            picked.push(cell);
            fixed = oom(fixed.and(&self.cell_is(cell, value)?))?;
        }
        for cell in picked {
            let mut rest = shown.clone();
            rest.remove(&cell.symbol);
            let mut fixed = self.tt.clone();
            for cell in cells {
                if let Some(value) = rest.get(&cell.symbol) {
                    fixed = oom(fixed.and(&self.cell_is(cell, *value)?))?;
                }
            }
            if oom(fixed.and(&oom(moves.not())?))? == self.ff {
                shown = rest;
            }
        }
        Ok(Some(shown))
    }

    /// The value `cell` is forced to across the (state,input) set `set` (assumed non-empty), or `None`
    /// if any of `cell`'s bits can take either value there — i.e. the cell is not (fully) constrained.
    fn forced_cell_value(&self, set: &BDDFunction, cell: &Cell) -> Result<Option<u128>, String> {
        let mut val = 0u128;
        for (b, var) in cell.vars.iter().enumerate() {
            let with1 = oom(set.and(var))?;
            let with0 = oom(set.and(&oom(var.not())?))?;
            if with1 != self.ff && with0 != self.ff {
                return Ok(None);
            }
            if with1 != self.ff {
                val |= 1u128 << b;
            }
        }
        Ok(Some(val))
    }

    /// `¬EF p = ¬(μX. (p ∨ ◇X))` over the exact model — the "trap" region: states from which
    /// `p` is unreachable. `◇` is `∃input` (`diamond_pre`), so `EF p` is the states with SOME
    /// path to `p`. Least fixpoint from ⊥.
    fn not_ef_p(&self, exact: &ExactModel, p: &BDDFunction) -> Result<BDDFunction, String> {
        let mut ef = self.ff.clone();
        loop {
            exact.charge_iteration()?;
            let next = oom(p.or(&exact.diamond_pre(&ef)?))?;
            if next == ef {
                break;
            }
            ef = next;
        }
        oom(ef.not())
    }

    /// `stall = EG ¬p = νZ. (¬p ∧ ◇Z)` over the exact model — the states with an
    /// infinite `p`-avoiding path (`¬⟦AF p⟧`). Greatest fixpoint from ⊤.
    fn eg_not_p(&self, exact: &ExactModel, p: &BDDFunction) -> Result<BDDFunction, String> {
        let not_p = oom(p.not())?;
        let mut stall = self.tt.clone();
        loop {
            exact.charge_iteration()?;
            let next = oom(not_p.and(&exact.diamond_pre(&stall)?))?;
            if next == stall {
                break;
            }
            stall = next;
        }
        Ok(stall)
    }

    /// P3 — the INPUT part of a full (state+input) assignment: the values of the design's
    /// input cells only. This is the input that drives the transition, recorded for RTL replay.
    fn input_assignment(&self, full: &HashMap<String, u128>) -> BTreeMap<String, u128> {
        self.cells
            .iter()
            .filter(|c| !c.is_state)
            .filter_map(|c| full.get(&c.symbol).map(|v| (c.symbol.clone(), *v)))
            .collect()
    }

    /// Walk a concrete `¬p` path inside `stall` from `s` until a state repeats — the
    /// cycle. `prefix` (the already-walked reach path) is prepended to the result; any
    /// pre-cycle stall states join it. `inputs` accumulates the input driving each recorded
    /// transition (for RTL replay). Each step greedily picks a stall-preserving input and
    /// advances via [`eval_step`]. Bounded by the stall's size; a deadlock yields an open lasso.
    ///
    /// [`eval_step`]: BddBitBlaster::eval_step
    fn walk_stall_cycle(
        &self,
        exact: &ExactModel,
        stall: &BDDFunction,
        mut s: BTreeMap<String, u128>,
        mut prefix: Vec<BTreeMap<String, u128>>,
        mut inputs: Vec<BTreeMap<String, u128>>,
    ) -> Result<StallLasso, String> {
        let mut cyc: Vec<BTreeMap<String, u128>> = Vec::new();
        for _ in 0..1_000_000 {
            if let Some(j) = cyc.iter().position(|prev| *prev == s) {
                let cycle = cyc.split_off(j);
                prefix.extend(cyc); // pre-cycle stall states → prefix
                return Ok(StallLasso {
                    prefix,
                    cycle,
                    inputs,
                });
            }
            cyc.push(s.clone());
            // The successors-in-stall set for state = s (inputs free) is
            // `state_minterm(s) ∧ to_next(stall)` — non-empty because s ∈ stall =
            // ¬p ∧ ◇stall guarantees a stall-successor under some input.
            let good = oom(self.state_minterm(&s)?.and(&exact.to_next(stall)?))?;
            if good == self.ff {
                prefix.extend(cyc);
                return Ok(StallLasso {
                    prefix,
                    cycle: Vec::new(),
                    inputs,
                });
            }
            // Pick a full (state = s, input) assignment, step concretely, and keep
            // held registers (no `Next` line) at their current value.
            let full = self.pick_full_assignment(&good)?;
            inputs.push(self.input_assignment(&full));
            let mut ns = s.clone();
            for (reg, val) in self.eval_step(&full)? {
                ns.insert(reg, val);
            }
            s = ns;
        }
        prefix.extend(cyc);
        Ok(StallLasso {
            prefix,
            cycle: Vec::new(),
            inputs,
        })
    }

    /// The minterm fixing only the STATE bits to `state` (input bits left free).
    fn state_minterm(&self, state: &BTreeMap<String, u128>) -> Result<BDDFunction, String> {
        let mut mt = self.tt.clone();
        for cell in &self.cells {
            if !cell.is_state {
                continue;
            }
            let v = state.get(&cell.symbol).copied().unwrap_or(0);
            for (b, var) in cell.vars.iter().enumerate() {
                // `u128` carries 128 bits; the extractors refuse wider cells before this runs.
                let bit = v.checked_shr(b as u32).map_or(0, |x| x & 1);
                let lit = if bit == 1 {
                    var.clone()
                } else {
                    oom(var.not())?
                };
                mt = oom(mt.and(&lit))?;
            }
        }
        Ok(mt)
    }

    /// Greedily pick one satisfying STATE assignment from a non-empty `set` (state
    /// registers only; inputs left free).
    fn pick_state_assignment(&self, set: &BDDFunction) -> Result<BTreeMap<String, u128>, String> {
        Ok(self.pick_assignment(set, true)?.into_iter().collect())
    }

    /// Greedily pick one satisfying FULL assignment (state + input) from `set`.
    fn pick_full_assignment(&self, set: &BDDFunction) -> Result<HashMap<String, u128>, String> {
        self.pick_assignment(set, false)
    }

    /// Greedy minterm pick: for each selected cell's bits, keep the value that leaves
    /// the residual set non-empty. `state_only` restricts to state cells.
    fn pick_assignment(
        &self,
        set: &BDDFunction,
        state_only: bool,
    ) -> Result<HashMap<String, u128>, String> {
        let mut cur = set.clone();
        let mut out: HashMap<String, u128> = HashMap::new();
        for cell in &self.cells {
            if state_only && !cell.is_state {
                continue;
            }
            let mut val = 0u128;
            for (b, var) in cell.vars.iter().enumerate() {
                let with1 = oom(cur.and(var))?;
                if with1 != self.ff {
                    cur = with1;
                    val |= 1u128 << b;
                } else {
                    cur = oom(cur.and(&oom(var.not())?))?;
                }
            }
            out.insert(cell.symbol.clone(), val);
        }
        Ok(out)
    }

    /// Live inner-node count of the shared BDD arena — the ACTUAL footprint of everything built
    /// (the transition-system next-state functions, etc.). O(1). Test-measurement helper.
    #[cfg(test)]
    pub(crate) fn live_bdd_nodes(&self) -> usize {
        self._manager
            .with_manager_shared(|m| m.approx_num_inner_nodes())
    }
}

/// `(unique BDD nodes in f, BDD height of f)`. Both ACTUAL (traversal-measured), not theoretical.
/// Height = the longest root→terminal path in DECISION nodes, computed by memoized cofactor recursion
/// (`cofactors()` splits on f's top variable; terminals return 0). Test-measurement helper.
///
/// `mutable_key_type`: `BDDFunction` has interior mutability (its manager ref) but its `Hash`/`Eq`
/// are by stable node identity, so it is a sound `HashMap` key.
#[cfg(test)]
#[allow(clippy::mutable_key_type)]
pub(crate) fn bdd_nodes_height(f: &BDDFunction) -> (usize, usize) {
    use oxidd::Function; // cofactors(), node_count()
    use std::collections::HashMap;
    fn height(f: &BDDFunction, memo: &mut HashMap<BDDFunction, usize>) -> usize {
        if let Some(&v) = memo.get(f) {
            return v;
        }
        let v = match f.cofactors() {
            None => 0, // terminal (⊤ / ⊥)
            Some((t, e)) => 1 + height(&t, memo).max(height(&e, memo)),
        };
        memo.insert(f.clone(), v);
        v
    }
    (f.node_count(), height(f, &mut HashMap::new()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    /// A mux on internal logic is not read as the register behind its arm. The the tutorial's
    /// `sensor_monitor` output `ch_trip = link_fault ? 3'b111 : data_q` (with `data_q`'s pinned
    /// reset mux beneath it) was resolved to `data_q`, so `AG(link_fault → ch_trip == 7)` came
    /// back VIOLATED: the engine read `data_q == 7` under `link_fault`, which is reachable, while
    /// every safety engine finds `link_fault ∧ ch_trip ≠ 7` unreachable. Both arms of the mux and
    /// the flag are free here, so the only way to violate it is the misbinding.
    #[test]
    fn a_mux_on_internal_logic_is_read_as_the_mux_not_its_register() {
        let src = "1 sort bitvec 1\n2 one 1 rst_n\n3 sort bitvec 3\n4 const 3 111\n\
                   5 state 3\n6 zero 3\n7 init 3 5 6\n8 input 3 d\n9 next 3 5 8\n\
                   10 ite 3 2 5 4\n11 uext 3 10 0 data_q\n12 state 1\n13 zero 1\n\
                   14 init 1 12 13\n15 input 1 f\n16 next 1 12 15\n17 uext 1 12 0 link_fault\n\
                   18 ite 3 12 4 10\n19 output 18 ch_trip\n";
        let verdict = |f: &str| {
            exact_symbolic_verdict(src, &crate::mu_calculus::parser::parse(f).unwrap()).unwrap()
        };
        assert_eq!(
            verdict("nu X. ((!(link_fault) || (ch_trip == 7)) && [] X)"),
            ExactVerdict::Holds
        );
        // The register itself is still free under `link_fault`: the check is not vacuous.
        assert_eq!(
            verdict("nu X. ((!(link_fault) || (data_q == 7)) && [] X)"),
            ExactVerdict::Violated
        );
    }

    /// mununu#543 — the validator accepts a WELL-FORMED diagram and is not vacuous.
    ///
    /// A validator that never fires is indistinguishable from one that cannot fire, so this pairs
    /// with the negative direction below: the walk must actually reach inner nodes and compare
    /// levels, not bail at the root.
    /// A 2-register fixture with a free input for the M2 nesting tests: `a` counts up modulo 8 on
    /// `go`, `b` toggles when `a == 7`; predicates `a == 0` and `b == 1`.
    fn m2_fixture() -> (BddBitBlaster, HashMap<&'static str, BDDFunction>) {
        let src = "1 sort bitvec 1\n2 sort bitvec 3\n3 input 1 go\n4 state 2 a\n5 state 1 b\n6 zero 2\n\
                   7 zero 1\n8 init 2 4 6\n9 init 1 5 7\n10 one 2\n11 add 2 4 10\n12 ite 2 3 11 4\n\
                   13 next 2 4 12\n14 constd 2 7\n15 eq 1 4 14\n16 not 1 5\n17 ite 1 15 16 5\n18 next 1 5 17\n";
        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let a0 = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "a".into(),
                op: CmpOp::Eq,
                value: 0,
            })
            .expect("a0");
        let b1 = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "b".into(),
                op: CmpOp::Eq,
                value: 1,
            })
            .expect("b1");
        let mut atoms = HashMap::new();
        atoms.insert("a0", a0);
        atoms.insert("b1", b1);
        (bb, atoms)
    }

    /// A2 — the raster, where the engine's `EF` walks ~1.3·h·v pre-images: the squaring rescue
    /// (tried after the threshold) and pure iteration compute the same `EF p` and the same
    /// `AG EF p`, and the rescued run iterates ~50× less.
    #[test]
    fn squaring_rescue_equals_iteration_on_the_raster() {
        use crate::mu_calculus::parser as mu_parser;
        let (h, v) = (800u64, 200u64);
        let src = format!(
            "1 sort bitvec 1\n2 sort bitvec 10\n3 sort bitvec 8\n4 state 2 hcount\n5 state 3 vcount\n\
             6 zero 2\n7 zero 3\n8 init 2 4 6\n9 init 3 5 7\n10 constd 2 {}\n11 constd 3 {}\n\
             12 eq 1 4 10\n13 eq 1 5 11\n14 one 2\n15 one 3\n16 add 2 4 14\n17 add 3 5 15\n\
             18 ite 2 12 6 16\n19 next 2 4 18\n20 ite 3 13 7 17\n21 ite 3 12 20 5\n22 next 3 5 21\n",
            h - 1,
            v - 1
        );
        let file = parser::parse(&src).expect("parse raster");
        let bb = BddBitBlaster::build(&file).expect("build raster");
        let p = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "vcount".into(),
                op: CmpOp::Eq,
                value: v - 1,
            })
            .expect("p");
        let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
        atoms.insert("p", p);
        for fs in ["mu X. (p || <> X)", "nu Y. ((mu X. (p || <> X)) && [] Y)"] {
            let formula = mu_parser::parse(fs).expect("parse");
            let plain = bb.exact_model().unwrap().with_squaring(false);
            let by_iteration = plain.evaluate(&formula, &atoms).expect("iteration");
            let rescued = bb.exact_model().unwrap();
            let by_squaring = rescued.evaluate(&formula, &atoms).expect("squaring");
            assert!(
                by_iteration == by_squaring,
                "`{fs}`: squaring differs from iteration"
            );
            assert!(
                plain.iteration_count() > 200_000,
                "the iteration walks the frame: {}",
                plain.iteration_count()
            );
            assert!(
                rescued.iteration_count() < 5_000,
                "the rescue replaces the walk: {} iterations",
                rescued.iteration_count()
            );
        }
    }

    /// A2 — the shape the rescue exists for: a raster whose `EF` needs more than the 2^20
    /// iteration budget. Iteration abstains; the rescue decides, in well under a second.
    #[test]
    fn squaring_rescue_decides_what_the_iteration_budget_refuses() {
        use crate::mu_calculus::parser as mu_parser;
        let (h, v) = (800u64, 8000u64);
        let src = format!(
            "1 sort bitvec 1\n2 sort bitvec 10\n3 sort bitvec 13\n4 state 2 hcount\n5 state 3 vcount\n\
             6 zero 2\n7 zero 3\n8 init 2 4 6\n9 init 3 5 7\n10 constd 2 {}\n11 constd 3 {}\n\
             12 eq 1 4 10\n13 eq 1 5 11\n14 one 2\n15 one 3\n16 add 2 4 14\n17 add 3 5 15\n\
             18 ite 2 12 6 16\n19 next 2 4 18\n20 ite 3 13 7 17\n21 ite 3 12 20 5\n22 next 3 5 21\n",
            h - 1,
            v - 1
        );
        let file = parser::parse(&src).expect("parse raster");
        let bb = BddBitBlaster::build(&file).expect("build raster");
        let p = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "vcount".into(),
                op: CmpOp::Eq,
                value: v - 1,
            })
            .expect("p");
        let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
        atoms.insert("p", p);
        let formula = mu_parser::parse("nu Y. ((mu X. (p || <> X)) && [] Y)").expect("parse");
        let plain = bb
            .exact_model()
            .unwrap()
            .with_squaring(false)
            .with_iteration_budget(1 << 16);
        let refused = plain.evaluate(&formula, &atoms).err();
        assert!(
            refused
                .as_ref()
                .is_some_and(|e| e.contains("ITERATION budget")),
            "iteration must abstain on the budget here: {refused:?}"
        );
        let t0 = std::time::Instant::now();
        let rescued = bb.exact_model().unwrap().with_iteration_budget(1 << 16);
        let decided = rescued
            .evaluate(&formula, &atoms)
            .expect("the rescue decides");
        assert!(
            decided == bb.tt,
            "every raster state recovers to the frame end"
        );
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "decided in {:?}",
            t0.elapsed()
        );
    }

    /// A2 — forced on every pure-reachability fixpoint (threshold 0), the rescue agrees with
    /// pure iteration on the whole M2 battery: closed and open, same- and alternating-polarity,
    /// νμν and μνμ. Only the closed `p ∨ ◇X` / `p ∧ □X` bodies are squared; a body that mentions
    /// an outer variable is iterated, and the two paths must meet on every formula.
    #[test]
    fn squaring_forced_matches_iteration_on_nested_formulas() {
        use crate::mu_calculus::parser as mu_parser;
        let (bb, atoms) = m2_fixture();
        for fs in M2_FORMULAS {
            let formula = mu_parser::parse(fs).expect("parse");
            let by_iteration = bb
                .exact_model()
                .unwrap()
                .with_squaring(false)
                .evaluate(&formula, &atoms)
                .expect("iteration");
            let by_squaring = bb
                .exact_model()
                .unwrap()
                .with_squaring_after_iters(0)
                .evaluate(&formula, &atoms)
                .expect("squaring");
            assert!(
                by_iteration == by_squaring,
                "`{fs}`: forced squaring differs from iteration"
            );
        }
    }

    /// A2 — a `constraint` line restricts the transitions the closure may use, exactly as it
    /// restricts the iteration's diamond: a counter that may only advance while `go` holds and a
    /// constraint `go == 1` make every state reach the top; dropping the constraint keeps the
    /// `go == 0` stalls, which the closure must not read as progress either. Forced squaring and
    /// iteration agree on both.
    #[test]
    fn squaring_honours_the_constraint_like_the_iteration() {
        use crate::mu_calculus::parser as mu_parser;
        for constrained in [true, false] {
            let src = format!(
                "1 sort bitvec 1\n2 sort bitvec 4\n3 input 1 go\n4 state 2 c\n5 zero 2\n6 init 2 4 5\n\
                 7 one 2\n8 add 2 4 7\n9 ite 2 3 8 4\n10 next 2 4 9\n{}",
                if constrained { "11 constraint 3\n" } else { "" }
            );
            let file = parser::parse(&src).expect("parse");
            let bb = BddBitBlaster::build(&file).expect("build");
            let top = bb
                .predicate_bdd(&PredicateExpr::Cmp {
                    register: "c".into(),
                    op: CmpOp::Eq,
                    value: 15,
                })
                .expect("top");
            let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
            atoms.insert("top", top);
            for fs in [
                "mu X. (top || <> X)",
                "nu X. (top || [] X)",
                "nu Y. ((mu X. (top || <> X)) && [] Y)",
            ] {
                let formula = mu_parser::parse(fs).expect("parse");
                let a = bb
                    .exact_model()
                    .unwrap()
                    .with_squaring(false)
                    .evaluate(&formula, &atoms)
                    .expect("iteration");
                let b = bb
                    .exact_model()
                    .unwrap()
                    .with_squaring_after_iters(0)
                    .evaluate(&formula, &atoms)
                    .expect("squaring");
                assert!(
                    a == b,
                    "constrained={constrained} `{fs}`: squaring differs from iteration"
                );
            }
        }
    }

    /// Nested formulas, closed and open, same- and alternating-polarity, including the GR(1)
    /// response shape; the M2 evaluation must agree with the legacy one on every set.
    const M2_FORMULAS: &[&str] = &[
        "nu Y. ((mu X. (a0 || <> X)) && [] Y)", // AG EF — closed inner μ
        "nu Y. ((b1 || (mu X. (a0 || [] X))) && [] Y)", // AG (b → AF a) — closed inner μ
        "nu Z. (mu Y. (a0 || (<> Y && <> Z)))", // alternating, inner mentions Z
        "nu Z. (b1 && nu X. (Z && [] X))",      // same polarity, inner mentions Z
        "mu Z. (a0 || mu X. (<> Z || <> X))",   // same polarity μμ, inner mentions Z
        "nu Z. (mu Y. (nu X. ((a0 && [] Z) || (<> Y && [] X))))", // three-deep νμν, Z inside
        "mu W. (nu Z. (mu Y. (b1 || (<> Y && [] Z) || <> W)))", // μνμ
    ];

    /// M2 — a closed inner fixpoint is computed once per evaluation. The case that pays: an outer
    /// ν that ITERATES. On `AG EF good` where every state recovers, `EF good = ⊤` and the outer
    /// converges in one step, so legacy also ran the inner once; on a counter with a TRAP state
    /// (`cnt == 63` holds forever) and `good = (cnt == 62)`, the outer ν peels one state per
    /// iteration and legacy re-ran the 63-step inner fixpoint on every one of them — the product
    /// of the two diameters. M2 runs it once: the sum.
    #[test]
    fn closed_inner_fixpoint_is_computed_once() {
        let trap = "1 sort bitvec 1\n2 sort bitvec 6\n3 state 2 cnt\n4 zero 2\n5 init 2 3 4\n6 constd 2 63\n\
                    7 eq 1 3 6\n8 one 2\n9 add 2 3 8\n10 ite 2 7 3 9\n11 next 2 3 10\n";
        let file = parser::parse(trap).expect("parse");
        let formula =
            crate::mu_calculus::parser::parse("nu Y. ((mu X. ((cnt == 62) || <> X)) && [] Y)")
                .expect("AG EF parses");
        let run = |reuse: bool| {
            {
                let bb = BddBitBlaster::build(&file).expect("build");
                let good = bb
                    .predicate_bdd(&PredicateExpr::Cmp {
                        register: "cnt".into(),
                        op: CmpOp::Eq,
                        value: 62,
                    })
                    .expect("atom");
                let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
                atoms.insert("cnt == 62", good);
                let model = bb.exact_model().unwrap().with_fixpoint_reuse(reuse);
                let set = model.evaluate(&formula, &atoms).expect("evaluate");
                // Two runs build two managers, so the sets are compared by verdict at the initial
                // state and by size, not by edge identity.
                let init = bb.initial_state_bdd(&file).expect("init");
                let holds_at_init = init.and(&set).unwrap() != bb.ff;
                let (size, _) = bdd_nodes_height(&set);
                (
                    model.iteration_count(),
                    model.work_count(),
                    (holds_at_init, size),
                )
            }
        };
        let (it_legacy, w_legacy, set_legacy) = run(false);
        let (it_m2, w_m2, set_m2) = run(true);
        assert_eq!(set_legacy, set_m2, "same verdict and set size either way");
        assert!(
            !set_legacy.0,
            "the trap makes AG EF (cnt == 62) VIOLATED at reset"
        );
        assert!(
            it_legacy > 1000,
            "legacy pays inner × outer: {it_legacy} iterations"
        );
        assert!(it_m2 < 200, "M2 pays inner + outer: {it_m2} iterations");
        assert!(
            w_m2 < w_legacy / 4,
            "and far fewer BDD ops ({w_m2} vs {w_legacy})"
        );
    }

    /// M2 — the memo + restart-rule evaluation computes the SAME set as the legacy evaluation on
    /// closed, open, same-polarity, alternating and three-deep nestings.
    #[test]
    fn fixpoint_reuse_matches_legacy_evaluation_on_nested_formulas() {
        let (bb, atoms) = m2_fixture();
        for fs in M2_FORMULAS {
            let formula = crate::mu_calculus::parser::parse(fs).expect("formula parses");
            let legacy = bb
                .exact_model()
                .unwrap()
                .with_fixpoint_reuse(false)
                .evaluate(&formula, &atoms)
                .expect("legacy");
            let m2 = bb
                .exact_model()
                .unwrap()
                .with_fixpoint_reuse(true)
                .evaluate(&formula, &atoms)
                .expect("m2");
            assert!(legacy == m2, "M2 evaluation differs from legacy on `{fs}`");
        }
    }

    /// M2 — on a same-polarity nesting whose inner mentions the outer variable, the inner restarts
    /// from its previous approximant and the whole evaluation takes fewer iterations; on an
    /// alternating nesting it restarts from the seed, and the count is never higher than legacy.
    #[test]
    fn same_polarity_nesting_reuses_previous_approximant_and_alternation_restarts() {
        let (bb, atoms) = m2_fixture();
        let count = |fs: &str, reuse: bool| {
            let formula = crate::mu_calculus::parser::parse(fs).expect("formula parses");
            let model = bb.exact_model().unwrap().with_fixpoint_reuse(reuse);
            model.evaluate(&formula, &atoms).expect("evaluate");
            model.iteration_count()
        };
        let same = "nu Z. (b1 && nu X. (Z && [] X))";
        assert!(
            count(same, true) < count(same, false),
            "same-polarity reuse saves iterations"
        );
        for fs in M2_FORMULAS {
            assert!(
                count(fs, true) <= count(fs, false),
                "`{fs}`: reuse never costs iterations"
            );
        }
    }

    /// B1 — every reachability loop on the model charges the same guard: under a tiny iteration
    /// budget each one abstains with the ITERATION-budget message instead of iterating on. The
    /// witness reach-layer loops build their own model from the environment and are covered by
    /// the same helper (code), not by this test.
    #[test]
    fn every_reachability_loop_honours_the_iteration_budget() {
        let wrap = "1 sort bitvec 1\n2 sort bitvec 6\n3 state 2 cnt\n4 zero 2\n5 init 2 3 4\n6 constd 2 63\n\
                    7 eq 1 3 6\n8 one 2\n9 add 2 3 8\n10 ite 2 7 4 9\n11 next 2 3 10\n";
        let file = parser::parse(wrap).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let good = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "cnt".into(),
                op: CmpOp::Eq,
                value: 0,
            })
            .expect("atom");
        let tiny = || bb.exact_model().unwrap().with_iteration_budget(3);
        let is_budget =
            |r: Result<BDDFunction, String>| matches!(&r, Err(e) if e.contains("ITERATION budget"));
        let exact = tiny();
        assert!(is_budget(exact.ef_region(&good)), "ef_region");
        // `cnt ≠ 63` is maintainable only from states that never reach 63: the ν peels one state
        // per step (63 steps), so a 3-iteration budget trips here.
        let not63 = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "cnt".into(),
                op: CmpOp::Eq,
                value: 63,
            })
            .expect("atom")
            .not()
            .unwrap();
        let exact = tiny();
        assert!(
            is_budget(exact.env_maintain_region(&not63)),
            "env_maintain_region"
        );
        let exact = tiny();
        assert!(is_budget(exact.ef_within(&bb.tt, &good)), "ef_within");
        let exact = tiny();
        assert!(is_budget(bb.not_ef_p(&exact, &good)), "not_ef_p");
        let exact = tiny();
        assert!(is_budget(bb.eg_not_p(&exact, &good)), "eg_not_p");
        // and the μ/ν evaluator itself, through the same helper
        let formula = crate::mu_calculus::parser::parse("mu X. ((cnt == 0) || <> X)").expect("EF");
        let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
        atoms.insert("cnt == 0", good.clone());
        let exact = tiny();
        assert!(is_budget(exact.evaluate(&formula, &atoms)), "fixpoint");
    }

    /// A blaster op that runs AFTER a fixpoint (the initial-state BDD in `exact_bad_reachable`)
    /// must not abstain on the fixpoint's garbage. Two 16-bit counters advancing alternately on a
    /// free input, `bad` at (m-1, m-1): the forward reach allocates ~2.75 M nodes against the
    /// small tier's 2 M op budget. On the parent commit this returned `Err(NODE budget)` unless
    /// `MUNUNU_BDD_REPORT_PEAK` was set; the verdict is VIOLATED (reachable).
    #[test]
    fn exact_bad_reachable_is_not_cut_by_the_fixpoints_garbage() {
        let m: u64 = 1 << 16;
        let src = format!(
            "1 sort bitvec 1\n2 sort bitvec 16\n3 input 1 turn\n4 zero 2\n5 state 2 a\n6 state 2 b\n\
             7 init 2 5 4\n8 init 2 6 4\n9 one 2\n10 add 2 5 9\n11 add 2 6 9\n12 ite 2 3 5 10\n\
             13 ite 2 -3 6 11\n14 next 2 5 12\n15 next 2 6 13\n16 constd 2 {}\n17 eq 1 5 16\n\
             18 eq 1 6 16\n19 and 1 17 18\n20 bad 19\n",
            m - 1
        );
        assert_eq!(super::exact_bad_reachable(&src), Ok(true));
    }

    /// PROBE — what `exact_bad_reachable` returns on a file, INCLUDING the `Err` that the owned
    /// portfolio's `run_exact` drops with `.ok()`. `MUNUNU_PROBE_BTOR2=<file>`.
    #[test]
    #[ignore = "manual: probe: set MUNUNU_PROBE_BTOR2 to a BTOR2 file; prints the exact member's verdict or error"]
    fn probe_exact_bad_reachable_verbatim() {
        let Ok(path) = std::env::var("MUNUNU_PROBE_BTOR2") else {
            eprintln!("[probe] MUNUNU_PROBE_BTOR2 unset — skipping");
            return;
        };
        let src = std::fs::read_to_string(&path).expect("read the probe file");
        let t0 = std::time::Instant::now();
        let r = super::exact_bad_reachable(&src);
        eprintln!(
            "[probe] exact_bad_reachable({path}) = {r:?} in {:?}",
            t0.elapsed()
        );
    }

    /// The work counter is the roadmap's host-independent currency: it counts the BDD operations
    /// the model issues, it is deterministic for a fixed design + property, and a run that does
    /// more fixpoint iterations does more work.
    #[test]
    fn work_counter_is_deterministic_and_grows_with_the_fixpoint() {
        // Width = bits(m), so the register's whole value space is the wrap cycle and the backward
        // reach to `cnt == 0` is exactly `m - 1` deep (an 8-bit register would wrap every unused value
        // through overflow and make the depth 255 for every m).
        let wrap = |m: u64| {
            let w = (m - 1).max(1).ilog2() + 1;
            format!(
                "1 sort bitvec 1\n2 sort bitvec {w}\n3 state 2 cnt\n4 zero 2\n5 init 2 3 4\n6 constd 2 {}\n\
                 7 eq 1 3 6\n8 one 2\n9 add 2 3 8\n10 ite 2 7 4 9\n11 next 2 3 10\n",
                m - 1
            )
        };
        let formula =
            crate::mu_calculus::parser::parse("nu Y. ((mu X. ((cnt == 0) || <> X)) && [] Y)")
                .expect("AG EF parses");
        let run = |m: u64| {
            let file = parser::parse(&wrap(m)).expect("parse");
            let bb = BddBitBlaster::build(&file).expect("build");
            let good = bb
                .predicate_bdd(&PredicateExpr::Cmp {
                    register: "cnt".into(),
                    op: CmpOp::Eq,
                    value: 0,
                })
                .expect("atom");
            let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
            atoms.insert("cnt == 0", good);
            let model = bb.exact_model().unwrap();
            model.evaluate(&formula, &atoms).expect("evaluate");
            (model.work_count(), model.iteration_count())
        };
        let (w16a, i16) = run(16);
        let (w16b, _) = run(16);
        let (w64, i64_) = run(64);
        assert!(w16a > 0, "the fixpoint issues BDD operations");
        assert_eq!(w16a, w16b, "same design + property ⇒ same work count");
        assert!(
            i64_ > i16 && w64 > w16a,
            "a deeper fixpoint ({i64_} > {i16} iterations) does more work"
        );
    }

    #[test]
    fn level_validation_accepts_a_well_formed_diagram() {
        // Two variables, so `x ∧ y` has an inner node with an inner child — the walk has
        // something to descend through.
        let src = "\
1 sort bitvec 1
2 input 1 a
3 input 1 b
4 and 1 2 3
5 state 1 q
6 next 1 5 4
";
        let bb =
            super::BddBitBlaster::build(&crate::adapter::btor2::parser::parse(src).expect("parse"))
                .expect("build");
        // Two distinct leaf variables conjoined: a genuine two-level diagram, so the walk has an
        // inner node with an inner child to descend through rather than bailing at a terminal.
        let a = bb.env[&2][0].clone();
        let b = bb.env[&3][0].clone();
        let conj = {
            use oxidd::BooleanFunction;
            a.and(&b).expect("and")
        };
        assert!(
            conj != bb.ff && conj != bb.tt,
            "the fixture must not collapse to a terminal, or the walk proves nothing"
        );
        bb.validate_levels(&conj, "test")
            .expect("a well-formed diagram must validate");
    }

    /// mununu#543 POSITIVE CONTROL — the test that makes the validator's silence mean something.
    ///
    /// A consumer armed `validate_levels`, took a stack overflow inside `xor` whose two operands
    /// had just passed it, and got zero violations. That is consistent with two very different
    /// worlds: the operands really were well-formed (so the malformation is created inside OxiDD's
    /// `reduce` — a dependency defect), or this walk cannot detect the malformation at all. They
    /// refused to read the first from a silent instrument with no demonstrated firing capability,
    /// which was right: every one of the ten instrument failures in that investigation "worked"
    /// right up to the moment someone checked.
    ///
    /// A malformed diagram is not constructible through the public API, so the control inverts the
    /// PREDICATE instead of the data: demand children be strictly SHALLOWER, run on a diagram
    /// known to be well-formed, and require a violation. If this test ever goes quiet, the walk has
    /// stopped visiting children and every "no violation" elsewhere is worthless.
    #[test]
    fn level_validation_fires_when_the_predicate_is_inverted() {
        let src = "\
1 sort bitvec 1
2 input 1 a
3 input 1 b
4 and 1 2 3
5 state 1 q
6 next 1 5 4
";
        let bb =
            super::BddBitBlaster::build(&crate::adapter::btor2::parser::parse(src).expect("parse"))
                .expect("build");
        let conj = {
            use oxidd::BooleanFunction;
            bb.env[&2][0].and(&bb.env[&3][0]).expect("and")
        };
        assert!(
            conj != bb.ff && conj != bb.tt,
            "the fixture must be a real two-level diagram, or nothing is visited"
        );

        // Production predicate: silent on a well-formed diagram. This ALSO exercises the
        // exhaustiveness comparison — `validate_levels` errors if the walk visits fewer nodes
        // than oxidd's own `node_count`, so a pass here means the walk reached the whole diagram
        // and not merely its first inner node.
        bb.validate_levels(&conj, "control")
            .expect("well-formed must pass, and the walk must be exhaustive");
        assert!(
            {
                use oxidd::Function as _;
                conj.node_count() >= 3
            },
            "the fixture must have at least two inner nodes plus a terminal, or exhaustiveness \
             is trivially satisfied"
        );

        // INVERTED predicate: must fire on the first inner node with children.
        let err = bb
            .walk_levels(&conj, "control", |parent, child| child > parent)
            .expect_err(
                "the inverted predicate MUST fire — if it does not, the walk never reaches a \
                 child's level and every `validate_levels` success on this issue is vacuous",
            );
        assert!(
            err.contains("MALFORMED BDD") && err.contains("control"),
            "the firing path must produce the message consumers grep for: {err}"
        );
    }

    /// mununu#543 PROBE — reproduce the consumer's abort in-house, on THEIR model.
    ///
    /// Their bundle names the dying property exactly, every time: index 1 of 4,
    /// `a_stat_moves_only_on_a_toggle`
    ///
    /// ```text
    /// assert property (@(posedge clk_dst) disable iff (!rst_dst_n)
    ///     (tog_dst_q == tog_dst_d_q) |=> (stat == $past(stat)));
    /// ```
    ///
    /// 32-bit `$past` shadow, planner reports a 144-bit cone against a 144-bit cap — EXACTLY at
    /// the cap — and their design lift is 130 lines / 13 state bits, so the depth is in the
    /// ALGORITHM, not the model. That is why this probe is worth running on the real lift rather
    /// than a synthetic chain: the synthetic version cannot exhibit an algorithmic blowup.
    ///
    /// Drive it in a loop, one process per attempt (their measured rate for this block is ~40%,
    /// ~80 s per attempt through the full SV path; this skips the lift, so it is far cheaper):
    ///
    /// ```bash
    /// for i in $(seq 1 40); do
    ///   MUNUNU_PROBE_BTOR=/tmp/the consumer-543-repro/spr_cost.design.btor \
    ///     cargo test -p mununu-core --lib -- --ignored probe_543_spr_cost >/dev/null 2>&1
    ///   echo "$i -> $?"
    /// done
    /// ```
    ///
    /// Exit 0 = survived. 101/134 = reproduced (panic / abort).
    #[test]
    #[ignore = "manual: mununu#543 probe — set MUNUNU_PROBE_BTOR to the consumer's spr_cost.design.btor"]
    fn probe_543_spr_cost_past_shadow_at_the_cap() {
        let Ok(path) = std::env::var("MUNUNU_PROBE_BTOR") else {
            eprintln!("[probe] MUNUNU_PROBE_BTOR unset — skipping");
            return;
        };
        let base = std::fs::read_to_string(&path).expect("read the lift");

        // mununu#543 — PIN THE RESETS FIRST. The first version of this probe omitted them, and
        // monono's measured comparison caught it: their lift keeps `rst_src_n` / `rst_dst_n` as
        // FREE inputs (lines 7-8 of the bundle's design.btor), because `--pin` is applied
        // after the lift by `pin::pin_inputs_to_constants` (verify_auto.rs:2667), not by yosys.
        // A free reset lets the design reset at every step, which widens the reachable space
        // enormously — so the un-pinned probe exhausted the arena 10/10 while the real run
        // DECIDES 4/4. The un-pinned instance is strictly HARDER, which means it excluded
        // nothing: an instance that gives up sooner cannot bound what happens after that point.
        let pins: Vec<(String, u64)> =
            vec![("rst_src_n".to_string(), 1), ("rst_dst_n".to_string(), 1)];
        let (base, pinned) = crate::adapter::btor2::pin::pin_inputs_to_constants(&base, &pins);
        eprintln!("[probe] pinned: {pinned:?}");
        assert_eq!(
            pinned.len(),
            2,
            "both resets must pin, else the probe is not the real instance"
        );

        // MUNUNU_PROBE_SECOND_SHADOW=1 adds the 20-bit `bytes_q` shadow alongside the 32-bit
        // `stat` one. That is EXACTLY the configuration monono's own SVA header records as having
        // panicked at `symbolic_bitblast.rs:2305` with `OutOfMemory` — so this arm reproduces
        // their documented incident rather than a synthetic analogue.
        let second = std::env::var("MUNUNU_PROBE_SECOND_SHADOW").is_ok();
        let bases: &[(&str, u32)] = if second {
            &[("stat", 1), ("bytes_q", 1)]
        } else {
            &[("stat", 1)]
        };
        let augmented = crate::adapter::btor2::shadow::augment_with_past_shadows(&base, bases)
            .expect("shadow augmentation");
        eprintln!(
            "[probe] base {} lines -> augmented {} lines (shadows: {})",
            base.lines().count(),
            augmented.lines().count(),
            if second { "stat + bytes_q" } else { "stat" }
        );

        // `(tog_dst_q == tog_dst_d_q) |=> (stat == stat__past)` as the engine sees it after the
        // SVA lift: an AG over an implication whose consequent is one step ahead.
        let src = if second {
            "nu Y. (((!(tog_dst_q == tog_dst_d_q)) || ([] (stat == stat__past) && [] (bytes_q == bytes_q__past))) && [] Y)"
        } else {
            "nu Y. (((!(tog_dst_q == tog_dst_d_q)) || [] (stat == stat__past)) && [] Y)"
        };
        let formula = crate::mu_calculus::parser::parse(src).expect("formula parses");

        let opts = super::ExactSymbolicOptions::default();
        match super::exact_symbolic_verdict_with_witness_and_options(&augmented, &formula, &opts) {
            Ok((v, _)) => eprintln!("[probe] SURVIVED — verdict {v:?}"),
            Err(e) => eprintln!("[probe] SURVIVED — abstained: {e}"),
        }
    }

    use super::*;

    /// Roadmap 3, item 2 — the cache knob's contract: unset, zero and garbage are the default
    /// (`arena / 4`); a positive divisor is honoured.
    #[test]
    fn bdd_cache_div_knob_defaults_to_four_and_honours_a_positive_divisor() {
        assert_eq!(parse_bdd_cache_div(None), 4);
        assert_eq!(parse_bdd_cache_div(Some("0")), 4);
        assert_eq!(parse_bdd_cache_div(Some("many")), 4);
        assert_eq!(parse_bdd_cache_div(Some(" 64 ")), 64);
    }

    /// Roadmap 2, step 1 — the thread knob's contract: unset, zero and garbage are the default
    /// (one thread, the measured choice); a positive count is honoured.
    #[test]
    fn bdd_threads_knob_defaults_to_one_and_honours_a_positive_count() {
        assert_eq!(parse_bdd_threads(None), 1);
        assert_eq!(parse_bdd_threads(Some("0")), 1);
        assert_eq!(parse_bdd_threads(Some("many")), 1);
        assert_eq!(parse_bdd_threads(Some("")), 1);
        assert_eq!(parse_bdd_threads(Some("4")), 4);
        assert_eq!(parse_bdd_threads(Some(" 8 ")), 8);
    }
    use crate::adapter::btor2::bit_blast::simulate_one_step;
    use crate::adapter::btor2::parser;

    /// MEASUREMENT — the ACTUAL BDD (node count + height), not the theoretical state count, of the
    /// canonical wide-counter control primitive, plus its discoverable predicates. A K-bit reloading
    /// down-counter `cnt' = (cnt==0) ? MAX : cnt-1` has 2^K reachable STATES, but its BDD transition
    /// relation is small — this measures the actual OxiDD representation to show that the wall is NOT
    /// the BDD size (so variable reordering, which only shrinks BDD size, cannot help it — the wall
    /// is the 2^K fixpoint DIAMETER, which no ordering changes). `MUNUNU_PROBE_BTOR2` additionally
    /// measures a real lift's transition-system BDD.
    #[test]
    #[ignore = "manual: measurement — actual BDD node count + height of the counter transition system"]
    fn measure_bdd_actual_size() {
        fn counter_btor2(k: u32) -> String {
            let max = (1u128 << k) - 1;
            format!(
                "1 sort bitvec 1\n2 sort bitvec {k}\n3 state 2 cnt\n4 zero 2\n5 one 2\n\
                 6 constd 2 {max}\n7 init 2 3 6\n8 eq 1 3 4\n9 sub 2 3 5\n10 ite 2 8 6 9\n11 next 2 3 10\n"
            )
        }
        eprintln!("=== ACTUAL BDD of a K-bit reloading down-counter's transition relation ===");
        eprintln!(
            "  reachable STATES = 2^K, but we measure the BDD REPRESENTATION (exact node_count + height):"
        );
        eprintln!(
            "  {:>3} {:>18} {:>14} {:>16}",
            "K", "transition-BDD nodes", "height (nodes)", "states 2^K"
        );
        for k in [4u32, 8, 12, 16, 20, 24] {
            let f = parser::parse(&counter_btor2(k)).expect("parse");
            let bb = BddBitBlaster::build(&f).expect("counter fits the bit cap");
            let nf = bb.next_funcs.get("cnt").expect("cnt next-fn");
            // exact transition-relation size = distinct BDD nodes across all next-state bits;
            // height = the deepest per-bit root→terminal path (the MSB bit depends on all K bits).
            let sum_nodes: usize = nf.iter().map(|b| bdd_nodes_height(b).0).sum();
            let height = nf.iter().map(|b| bdd_nodes_height(b).1).max().unwrap_or(0);
            eprintln!(
                "  {:>3} {:>18} {:>14} {:>16}",
                k,
                sum_nodes,
                height,
                1u64 << k
            );
        }
        eprintln!(
            "  ⇒ MEASURED: the counter's BDD is SMALL — live nodes + Σ next-fn nodes grow ~poly(K), \
             height ~K (linear), while the reachable STATE count is 2^K. So the counter's hardness is \
             NOT its BDD size; it is the 2^K reachable DIAMETER (the μ/ν pre-image fixpoint needs ~2^K \
             iterations — the reason the #369 fixpoint-iteration budget exists, distinct from the node \
             budget). Variable reordering shrinks BDD size, which is already small, and does NOT change \
             the iteration count ⇒ reordering CANNOT improve a counter's tractability."
        );

        // Discoverable predicates for the counter (what a predicate-abstraction refinement can name).
        let f = parser::parse(&counter_btor2(16)).expect("parse");
        let counters = crate::adapter::btor2::bit_blast::detect_down_counter(&f);
        eprintln!("=== discoverable predicates for the K=16 counter ===");
        eprintln!(
            "  detect_down_counter: {} counter(s); threshold predicate(s): {:?}",
            counters.len(),
            counters
                .iter()
                .map(|c| format!("cnt == {}", c.threshold))
                .collect::<Vec<_>>()
        );
        eprintln!(
            "  ⇒ a counter yields exactly ONE natural predicate (cnt == threshold). That is enough to \
             STATE the recovery target but NOT to DECIDE it: no bounded predicate set captures a 2^K-step \
             descent, so the cube abstains — the descent is decided by the RANKING certificate (a \
             well-founded measure), not by adding predicates. So 'more discoverable predicates' is not \
             the lever either."
        );

        // Optional: a real lift's transition-system BDD (build + actual size, or the build wall).
        if let Ok(path) = std::env::var("MUNUNU_PROBE_BTOR2") {
            let content = std::fs::read_to_string(&path).expect("read btor2");
            let rf = parser::parse(&content).expect("parse real");
            eprintln!(
                "=== real lift {} ===",
                path.rsplit('/').next().unwrap_or(&path)
            );
            match BddBitBlaster::build(&rf) {
                Ok(bb) => {
                    let live = bb.live_bdd_nodes();
                    let height = bb
                        .next_funcs
                        .values()
                        .flat_map(|v| v.iter())
                        .map(|b| bdd_nodes_height(b).1)
                        .max()
                        .unwrap_or(0);
                    eprintln!(
                        "  built: live BDD nodes = {live}, transition-fn height (max) = {height}"
                    );
                    // Crux: the transition BDD is small — so does the exact FIXPOINT decide it once
                    // built? Call the EXACT engine DIRECTLY (no cube fallback) so the verdict is
                    // exact-only: Err = exact abstained (cap/node/iteration budget), never cube.
                    if let Ok(target) = std::env::var("MUNUNU_PROBE_GOOD") {
                        let formula_str = format!("nu Y. ((mu X. (({target}) || <> X)) && [] Y)");
                        let formula = crate::mu_calculus::parser::parse(&formula_str)
                            .expect("formula parses");
                        let t0 = std::time::Instant::now();
                        let v = exact_symbolic_verdict(&content, &formula);
                        eprintln!(
                            "  EXACT-ONLY AG EF ({target}): {v:?}  [{} ms]",
                            t0.elapsed().as_millis()
                        );
                    }
                }
                Err(e) => eprintln!("  BDD build wall: {e}"),
            }
            // The ALTERNATIVE tool for a wide / BDD-blowing datapath cone: PREDICATE ABSTRACTION
            // (cube + smt-hyper-must). It has its own path (no full-state bit-blast), so it runs
            // whether or not the exact BDD built — the "right tool vs reordering" comparison.
            if let Ok(target) = std::env::var("MUNUNU_PROBE_GOOD") {
                let tc = std::time::Instant::now();
                let cube = crate::adapter::recoverability::verify_recoverability_scalable(
                    &content,
                    &target,
                    &[],
                );
                eprintln!(
                    "  CUBE (predicate-abstraction) AG EF ({target}): {cube:?}  [{} ms]",
                    tc.elapsed().as_millis()
                );
            }
        }
    }

    /// P2.2c #4 — the SOUND diameter pre-pass MEASURES the backward-reach distance to the target,
    /// so it neither over- nor under-predicts (the two failure modes of the structural counter
    /// proxy). On a K-bit reloading down-counter draining to 0, the diameter to `cnt == 0` is
    /// 2^K − 1: a `k_max` below it reports `ExceedsBound`; above it, `Saturated` at the true depth.
    #[test]
    fn reach_diameter_measures_the_true_counter_distance() {
        // 4-bit reloading down-counter (init = 15, drains to 0, reloads) — diameter to cnt==0 = 15.
        let src = "1 sort bitvec 1\n2 sort bitvec 4\n3 state 2 cnt\n4 zero 2\n5 one 2\n\
                   6 constd 2 15\n7 init 2 3 6\n8 eq 1 3 4\n9 sub 2 3 5\n10 ite 2 8 6 9\n11 next 2 3 10\n";
        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let target = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "cnt".into(),
                op: CmpOp::Eq,
                value: 0,
            })
            .expect("target bdd");
        let model = bb.exact_model().unwrap();

        // k_max BELOW the diameter → ExceedsBound (the measured diameter signal — this is what the
        // structural counter proxy could only GUESS, and got wrong for up-counters / near targets).
        assert_eq!(
            model
                .reach_diameter_to(&target, 8)
                .expect("diameter pre-pass"),
            DiameterEstimate::ExceedsBound(8),
            "an 8-step bound cannot reach cnt==0 from the far end of a 4-bit drain"
        );
        // k_max ABOVE the diameter → Saturated at the TRUE distance (~15), and it is measured, not
        // assumed — the pre-pass ran the exact engine's own EF fixpoint, bounded.
        match model
            .reach_diameter_to(&target, 64)
            .expect("diameter pre-pass")
        {
            DiameterEstimate::Saturated(d) => assert!(
                (12..=17).contains(&d),
                "a 4-bit drain saturates at diameter ~15, measured: {d}"
            ),
            e => panic!("expected Saturated within the generous bound, got {e:?}"),
        }
    }

    /// mununu#553 PROBE — MEASUREMENT, not a gate. Option 3 replaces the wall clock with a
    /// DETERMINISTIC cone-aware iteration bound, which presumes an iteration count can separate
    /// "deep counter that never decides" from "deep but finite, decides". This measures whether
    /// it can, and what the separation costs.
    ///
    /// **The falsifier.** If the per-iteration cost is the SAME across the two shapes, an
    /// iteration cap separates them cleanly and option 3 is just a constant. If the deciding
    /// shape's iterations are much MORE expensive, then any iteration cap low enough to cut the
    /// counter fast also cuts the decider early — and the wall clock was measuring the right
    /// thing all along, in which case say so instead of shipping a worse bound.
    ///
    /// engine: `exact-symbolic` (full-state ROBDD, OxiDD) — `reach_diameter_to`'s bounded
    /// `EF(target)` diamond-preimage fixpoint, no budgets, wall clock irrelevant (it reads
    /// neither `iter_budget` nor `deadline`).
    #[test]
    #[ignore = "manual: probe: mununu#553 option-3 measurement; run with --ignored --nocapture"]
    fn probe_553_iteration_cost_by_cone_shape() {
        /// Wrapping modulus-`m` counter: `cnt = (cnt == m-1) ? 0 : cnt + 1`. The backward reach
        /// diameter to `cnt == m-1` is exactly `m-1` — DEEP but FINITE, the video_timing shape.
        fn wrap_counter(width: u32, m: u64) -> String {
            format!(
                "1 sort bitvec 1\n2 sort bitvec {width}\n3 state 2 cnt\n4 zero 2\n5 init 2 3 4\n\
                 6 constd 2 {}\n7 eq 1 3 6\n8 one 2\n9 add 2 3 8\n10 ite 2 7 4 9\n11 next 2 3 10\n",
                m - 1
            )
        }

        eprintln!("\n===== #553 probe: iteration cost by cone shape =====");
        eprintln!(
            "{:<22} {:>9} {:>10} {:>12} {:>12} {:>10}",
            "cone", "diameter", "ms", "us/iter", "live nodes", "nodes/it"
        );

        // (a) The DECIDING deep shape, swept over depth. If us/iter is flat in `m`, depth alone
        // drives the cost and an iteration cap is the right currency.
        for (w, m) in [(10u32, 800u64), (11, 2000), (12, 4000), (13, 8000)] {
            let file = parser::parse(&wrap_counter(w, m)).expect("parse wrap counter");
            let bb = BddBitBlaster::build(&file).expect("build");
            let target = bb
                .predicate_bdd(&PredicateExpr::Cmp {
                    register: "cnt".into(),
                    op: CmpOp::Eq,
                    value: m - 1,
                })
                .expect("target bdd");
            let model = bb.exact_model().unwrap();
            let t0 = std::time::Instant::now();
            let est = model
                .reach_diameter_to(&target, (m + 64) as usize)
                .expect("diameter pre-pass");
            let ms = t0.elapsed().as_millis();
            let iters = match est {
                DiameterEstimate::Saturated(d) => d,
                DiameterEstimate::ExceedsBound(k) => k,
            };
            let live = bb
                ._manager
                .with_manager_shared(|mgr| mgr.approx_num_inner_nodes());
            eprintln!(
                "{:<22} {:>9} {:>10} {:>12.1} {:>12} {:>10.1}",
                format!("wrap{w}_m{m}"),
                iters,
                ms,
                (t0.elapsed().as_micros() as f64) / (iters.max(1) as f64),
                live,
                (live as f64) / (iters.max(1) as f64),
            );
        }

        // (b) The NON-deciding deep shape — twocount32's two free 32-bit counters, whose backward
        // reach to `bad` has a ~2^32 diameter. A BOUNDED probe must stay cheap here, or option 3
        // cannot bail fast either.
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/btor2/btor2tools_suite/twocount32.btor2");
        let content = std::fs::read_to_string(&root).expect("read twocount32");
        let file = parser::parse(&content).expect("parse twocount32");
        let bb = BddBitBlaster::build(&file).expect("build twocount32");
        // `bad` = (a == 3 && b == 3) — the conjunction the suite's `bad 19` names.
        let a3 = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "a".into(),
                op: CmpOp::Eq,
                value: 3,
            })
            .expect("a==3");
        let b3 = bb
            .predicate_bdd(&PredicateExpr::Cmp {
                register: "b".into(),
                op: CmpOp::Eq,
                value: 3,
            })
            .expect("b==3");
        let target = a3.and(&b3).expect("bad cube");
        let model = bb.exact_model().unwrap();
        for k_max in [256usize, 1024, 4096] {
            let t0 = std::time::Instant::now();
            let est = model
                .reach_diameter_to(&target, k_max)
                .expect("diameter pre-pass");
            let live = bb
                ._manager
                .with_manager_shared(|mgr| mgr.approx_num_inner_nodes());
            eprintln!(
                "{:<22} {:>9} {:>10} {:>12.1} {:>12} {:>10.1}",
                format!("twocount32_k{k_max}"),
                match est {
                    DiameterEstimate::Saturated(d) => format!("sat@{d}"),
                    DiameterEstimate::ExceedsBound(k) => format!(">{k}"),
                },
                t0.elapsed().as_millis(),
                (t0.elapsed().as_micros() as f64) / (k_max as f64),
                live,
                (live as f64) / (k_max as f64),
            );
        }
        // (c) THE COST OF THE FIX. The guard's own bail on the pathological shape, through the
        // real `exact_bad_reachable` path — how long a hopeless cone grinds before abstaining, and
        // whether it abstains at the SAME point every time (the property the wall clock lacked).
        eprintln!("\n-- bail through the real guard (twocount32, `bad` reachability) --");
        for run in 1..=3 {
            let t0 = std::time::Instant::now();
            let r = exact_bad_reachable(&content);
            let step = r.as_ref().err().and_then(|e| {
                e.split("at fixpoint step ")
                    .nth(1)
                    .and_then(|t| t.split(')').next())
                    .map(str::to_string)
            });
            eprintln!(
                "  run {run}: {:>8} ms  bail at step {}  [{}]",
                t0.elapsed().as_millis(),
                step.as_deref().unwrap_or("-"),
                match &r {
                    Ok(v) => format!("decided {v}"),
                    Err(_) => "abstained".to_string(),
                }
            );
        }
        eprintln!("===== end #553 probe =====\n");
    }

    /// W-1a — WEIGHTED EVENT SPAN, the literature's metric for choosing a static variable order.
    ///
    /// Meijer & van de Pol show that bandwidth/wavefront reduction over a DEPENDENCY MATRIX (rows =
    /// transitions/events, columns = variables, nonzero = that event reads or writes that variable)
    /// minimises Weighted Event Span, and that minimising WES reduces COMPUTATIONAL EFFORT.
    /// Cuthill–McKee (1969) and Sloan (1989) compute such orders in milliseconds.
    ///
    /// Effort is the axis we need: our one counter-example (`sdram_burst`, a consumer's) regresses
    /// ~10× in WORK at essentially constant node count, and node counts are structurally blind to
    /// that. This probe computes WES for the two orders we already ship, so the METRIC can be
    /// judged before any reordering algorithm is written.
    ///
    /// `span(e) = max(pos) − min(pos) + 1` over the variable positions the event's cone touches;
    /// WES here is the mean span, normalised by the variable count, so designs of different widths
    /// are comparable. LOWER IS BETTER.
    ///
    /// ⚠️ **This cannot validate the metric on its own.** Every design we hold points the same way
    /// (interleaved wins or ties); the only known case where CELL-MAJOR wins is the consumer's, and
    /// a metric that cannot pick that one out is useless regardless of how it does here. Read a
    /// green run as "the implementation is not obviously wrong", not as a result.
    ///
    /// engine: `exact-symbolic` (full-state ROBDD, OxiDD) — static ordering input only; computes no
    /// BDD and changes no verdict.
    #[test]
    #[ignore = "manual: probe: W-1a weighted event span; run with --ignored --nocapture"]
    fn probe_w1_weighted_event_span_of_both_orders() {
        /// Leaf cells (state/input) with widths — from the SAME source the real ordering uses
        /// (`BtorSts::leaf_cells`), so the metric is computed over the variables the engine would
        /// actually allocate rather than a re-derivation that could drift from it.
        fn leaves(file: &Btor2File) -> Vec<(Nid, u32)> {
            crate::adapter::sts_ir::BtorSts::new(file)
                .leaf_cells()
                .map(|cs| cs.iter().map(|c| (c.nid, c.width)).collect())
                .unwrap_or_default()
        }
        /// The leaf cells one expression's combinational cone reads (stops at state/input).
        fn support(file: &Btor2File, start: Nid) -> std::collections::HashSet<Nid> {
            let (mut seen, mut out, mut work) = (
                std::collections::HashSet::new(),
                std::collections::HashSet::new(),
                vec![start],
            );
            while let Some(nid) = work.pop() {
                if !seen.insert(nid) {
                    continue;
                }
                let Some(line) = file.lookup(nid) else {
                    continue;
                };
                match &line.node {
                    Node::State { .. } | Node::Input { .. } => {
                        out.insert(nid);
                    }
                    Node::Op { args, .. } => work.extend(args.iter().map(|a| a.nid())),
                    Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
                    Node::Bad { signal }
                    | Node::Constraint { signal }
                    | Node::Output { signal, .. } => work.push(signal.nid()),
                    _ => {}
                }
            }
            out
        }
        /// Variable POSITIONS per cell under each order.
        fn positions(cells: &[(Nid, u32)], interleaved: bool) -> HashMap<Nid, Vec<usize>> {
            let mut m: HashMap<Nid, Vec<usize>> = HashMap::new();
            if interleaved {
                let maxw = cells.iter().map(|(_, w)| *w as usize).max().unwrap_or(0);
                let mut p = 0usize;
                for j in 0..maxw {
                    for (nid, w) in cells {
                        if j < *w as usize {
                            m.entry(*nid).or_default().push(p);
                            p += 1;
                        }
                    }
                }
            } else {
                let mut p = 0usize;
                for (nid, w) in cells {
                    let v: Vec<usize> = (p..p + *w as usize).collect();
                    p += *w as usize;
                    m.insert(*nid, v);
                }
            }
            m
        }
        /// Mean event span, normalised by the variable count. LOWER IS BETTER.
        fn wes(file: &Btor2File, cells: &[(Nid, u32)], interleaved: bool) -> Option<f64> {
            let pos = positions(cells, interleaved);
            let nvars: usize = cells.iter().map(|(_, w)| *w as usize).sum();
            if nvars == 0 {
                return None;
            }
            let seeds: Vec<Nid> = file
                .lines
                .iter()
                .filter_map(|l| match &l.node {
                    Node::Next { value, .. } | Node::Init { value, .. } => Some(value.nid()),
                    Node::Bad { signal }
                    | Node::Constraint { signal }
                    | Node::Output { signal, .. } => Some(signal.nid()),
                    _ => None,
                })
                .collect();
            let mut spans: Vec<f64> = Vec::new();
            for seed in seeds {
                let sup = support(file, seed);
                let ps: Vec<usize> = sup
                    .iter()
                    .filter_map(|n| pos.get(n))
                    .flatten()
                    .copied()
                    .collect();
                if ps.is_empty() {
                    continue;
                }
                let (lo, hi) = (ps.iter().min().unwrap(), ps.iter().max().unwrap());
                spans.push((hi - lo + 1) as f64);
            }
            if spans.is_empty() {
                return None;
            }
            Some(spans.iter().sum::<f64>() / spans.len() as f64 / nvars as f64)
        }

        // Designs whose ordering outcome we have MEASURED, so the metric can be checked against
        // something rather than admired.
        let cases: Vec<(&str, String, &str)> = vec![
            (
                "barrel shift (sym amount)",
                "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 x\n4 state 2 k\n5 zero 2\n\
                 6 init 2 3 5\n7 srl 2 3 4\n8 next 2 3 7\n"
                    .into(),
                "interleaved WINS 65537->1",
            ),
            (
                "relational a==b",
                "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 a\n4 state 2 b\n5 eq 1 3 4\n6 bad 5\n"
                    .into(),
                "interleaved WINS 84x",
            ),
            (
                "multiply (sym)",
                "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 x\n4 state 2 y\n5 zero 2\n\
                 6 init 2 3 5\n7 mul 2 3 4\n8 next 2 3 7\n"
                    .into(),
                "interleaved slightly better",
            ),
            (
                "independent cells (no cross-cell op)",
                "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 a\n4 state 2 b\n5 one 2\n\
                 6 add 2 3 5\n7 next 2 3 6\n8 add 2 4 5\n9 next 2 4 8\n"
                    .into(),
                "no measurement — control",
            ),
        ];

        // Real lifts too: the synthetic cases above have TWO cells, so every event touches both and
        // the span is the whole variable range under either order — the metric has no room to
        // discriminate there. A metric needs many events each touching a SUBSET, which is what the
        // lifts provide (7-10 cells).
        let lifts: Vec<(&str, &str, &str)> = vec![
            (
                "uart_msg_handler (10 cells)",
                "scratchpad/uart_lift/uart_msg_handler.btor2",
                "TIE (524,289 both)",
            ),
            (
                "spiCtrl (7 cells)",
                "scratchpad/spictrl_lift/spiCtrl.btor2",
                "TIE",
            ),
            (
                "sd_data_master (10 cells)",
                "scratchpad/sddm_lift/sd_data_master.btor2",
                "TIE",
            ),
            (
                "sd_cmd_serial_host",
                "scratchpad/sdcmd_lift/sd_cmd_serial_host.named.btor2",
                "TIE",
            ),
        ];

        eprintln!("\n===== W-1a: weighted event span (LOWER IS BETTER) =====");
        eprintln!(
            "{:<34} {:>12} {:>12} {:>10}  measured outcome",
            "design", "cell-major", "interleaved", "WES picks"
        );
        for (name, src, measured) in &cases {
            let file = parser::parse(src).expect("parse");
            let cells = leaves(&file);
            let (cm, il) = (wes(&file, &cells, false), wes(&file, &cells, true));
            match (cm, il) {
                (Some(a), Some(b)) => eprintln!(
                    "{:<34} {:>12.4} {:>12.4} {:>10}  {}",
                    name,
                    a,
                    b,
                    if b < a {
                        "interleaved"
                    } else if a < b {
                        "cell-major"
                    } else {
                        "tie"
                    },
                    measured
                ),
                _ => eprintln!("{name:<34} {:>12} {:>12}", "n/a", "n/a"),
            }
        }
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (name, rel, measured) in &lifts {
            let Ok(src) = std::fs::read_to_string(root.join(rel)) else {
                eprintln!("{name:<34} (not present)");
                continue;
            };
            let Ok(file) = parser::parse(&src) else {
                eprintln!("{name:<34} (parse failed)");
                continue;
            };
            let cells = leaves(&file);
            match (wes(&file, &cells, false), wes(&file, &cells, true)) {
                (Some(a), Some(b)) => eprintln!(
                    "{:<34} {:>12.4} {:>12.4} {:>10}  {} [{} cells]",
                    name,
                    a,
                    b,
                    if b < a {
                        "interleaved"
                    } else if a < b {
                        "cell-major"
                    } else {
                        "tie"
                    },
                    measured,
                    cells.len()
                ),
                _ => eprintln!("{name:<34} (no events)"),
            }
        }
        eprintln!("===== end W-1a =====\n");
    }

    /// Does the BUILD phase alone separate the orders the way TOTAL time does?
    ///
    /// This decides the shape and cost of an automatic chooser. If bit-blasting the transition
    /// relation under each order already shows the difference, the probe is cheap — two builds, no
    /// fixpoint. If not, the probe must run fixpoint iterations too, which costs more and risks
    /// being a large fraction of the work it is trying to avoid.
    ///
    /// Falsifier: the build phase must rank the two orders the SAME WAY the full run does, on both
    /// a case where interleaving wins and one where it loses. Ranking one correctly is consistent
    /// with coincidence.
    #[test]
    #[ignore = "manual: probe: does build time predict total time? run with --ignored --nocapture"]
    fn probe_build_phase_predicts_order_cost() {
        let cases: Vec<(&str, String, &str)> = vec![(
            "barrel shift 12b",
            "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 x\n4 state 2 k\n5 zero 2\n\
                 6 init 2 3 5\n7 srl 2 3 4\n8 next 2 3 7\n"
                .into(),
            "interleaved WINS",
        )];
        eprintln!("\n===== build-phase vs total, per order =====");
        eprintln!(
            "{:<26} {:>12} {:>12}  measured",
            "design", "cm build ms", "il build ms"
        );
        for (name, src, measured) in &cases {
            let file = parser::parse(src).expect("parse");
            let t0 = std::time::Instant::now();
            let _cm = BddBitBlaster::build_with_keep_and_order(&file, None, false);
            let cm = t0.elapsed().as_millis();
            let t1 = std::time::Instant::now();
            let _il = BddBitBlaster::build_with_keep_and_order(&file, None, true);
            let il = t1.elapsed().as_millis();
            eprintln!("{name:<26} {cm:>12} {il:>12}  {measured}");
        }
        // The real block, when the consumer's lift is staged: MUNUNU_PROBE_BTOR names it, as
        // for the probe above (roadmap G5: no hard-coded staging path).
        if let Ok(p) = std::env::var("MUNUNU_PROBE_BTOR")
            && let Ok(src) = std::fs::read_to_string(&p)
            && let Ok(file) = parser::parse(&src)
        {
            let t0 = std::time::Instant::now();
            let cm = BddBitBlaster::build_with_keep_and_order(&file, None, false);
            let cmt = t0.elapsed().as_millis();
            let t1 = std::time::Instant::now();
            let il = BddBitBlaster::build_with_keep_and_order(&file, None, true);
            let ilt = t1.elapsed().as_millis();
            eprintln!(
                "{:<26} {:>12} {:>12}  cell-major WINS (6-10x on total); built ok: {} / {}",
                "sdram_burst (real)",
                cmt,
                ilt,
                cm.is_ok(),
                il.is_ok()
            );
        } else {
            eprintln!("{:<26} (consumer lift not staged)", "sdram_burst (real)");
        }
        eprintln!("===== end =====\n");
    }

    /// mununu#553 PROBE — the DISCRIMINATING shape, in-repo. A raster counter pair (`hcount`
    /// wraps at `H`, `vcount` advances on that wrap and wraps at `V`) reproduces the one property
    /// that refuted every budget we proposed: the consumer's `a_frame_wraps_at_total`, a nine-line
    /// SVA about a 640x480 raster, measured at **7 980 029 nodes in 818 626 iterations — DEEP AND
    /// WIDE — and it DECIDES**.
    ///
    /// It is the counterexample to all four candidate budgets, which is why it is worth having here
    /// rather than only in a consumer's lane:
    ///
    /// | budget | what it does to this property |
    /// |---|---|
    /// | wall clock (10 s default) | abstained — the original mununu#553 defect |
    /// | iteration/diameter cap (~1000, to bail `twocount32` fast) | would cut it at 818 626 |
    /// | live-node cap (2 M) | 3.8x over |
    /// | 2-D `nodes AND iters` | exceeds BOTH thresholds whenever `twocount32` does |
    ///
    /// engine: `exact-symbolic` (full-state ROBDD, OxiDD) — `reach_diameter_to`'s bounded
    /// `EF(target)` fixpoint, no budgets. Role: measurement.
    /// A2 feasibility spike (engine-performance roadmap, step 14) — iterative squaring on the
    /// raster: build the transition RELATION `R(s, s')` in a manager with three interleaved copies
    /// of the state variables, close it by squaring (`T ∪ ∃s'. T(s,s') ∧ T(s',s'')`), and read
    /// `EF p` off the closure, against the engine's iterative `EF` on the same design. Prints the
    /// relation's node count, each squaring step's size and time, and both walls.
    /// `MUNUNU_PROBE_RASTER=h,v` picks the shape (default 800,200).
    #[test]
    #[ignore = "manual: A2 spike: relation size and squaring cost on the raster; run with --ignored --nocapture"]
    fn probe_a2_iterative_squaring_on_the_raster() {
        use crate::adapter::btor2::predicate_expr::parse_predicate_expr;
        use crate::mu_calculus::parser as mu_parser;
        use oxidd::bdd::{self, BDDFunction};
        use oxidd::{
            BooleanFunction, BooleanFunctionQuant, BooleanOperator, FunctionSubst, Manager,
            ManagerRef, Subst, VarNo,
        };
        let (h, v): (u64, u64) = std::env::var("MUNUNU_PROBE_RASTER")
            .ok()
            .and_then(|s| {
                let (a, b) = s.split_once(',')?;
                Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
            })
            .unwrap_or((800, 200));
        let bits = |m: u64| (m - 1).max(1).ilog2() + 1;
        let (hb, vb) = (bits(h) as usize, bits(v) as usize);
        let n = hb + vb;

        // ---- the engine's iterative EF on the same design (baseline) ----
        let src = format!(
            "1 sort bitvec 1\n2 sort bitvec {hb}\n3 sort bitvec {vb}\n4 state 2 hcount\n5 state 3 vcount\n\
             6 zero 2\n7 zero 3\n8 init 2 4 6\n9 init 3 5 7\n10 constd 2 {}\n11 constd 3 {}\n\
             12 eq 1 4 10\n13 eq 1 5 11\n14 one 2\n15 one 3\n16 add 2 4 14\n17 add 3 5 15\n\
             18 ite 2 12 6 16\n19 next 2 4 18\n20 ite 3 13 7 17\n21 ite 3 12 20 5\n22 next 3 5 21\n",
            h - 1,
            v - 1
        );
        let formula =
            mu_parser::parse(&format!("mu X. ((vcount == {}) || <> X)", v - 1)).expect("EF");
        let t0 = std::time::Instant::now();
        let file = parser::parse(&src).expect("parse raster");
        let bb = BddBitBlaster::build(&file).expect("build raster");
        let exact = bb.exact_model().unwrap();
        let p_engine = bb
            .predicate_bdd(&parse_predicate_expr(&format!("vcount == {}", v - 1)).expect("pred"))
            .expect("predicate");
        let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
        let name = format!("vcount == {}", v - 1);
        atoms.insert(name.as_str(), p_engine.clone());
        let engine = exact.evaluate(&formula, &atoms);
        let engine_ms = t0.elapsed().as_millis();
        let engine_iters = exact.iteration_count();
        let engine_all = engine.as_ref().ok().map(|ef| *ef == bb.tt);
        let abstained = engine
            .as_ref()
            .err()
            .map(|e| format!(" — ABSTAINED: {}", &e[..e.len().min(70)]))
            .unwrap_or_default();
        eprintln!(
            "\n===== A2 spike: raster {h} x {v} ({n} state bits) =====\nengine EF: {engine_iters} iterations, {engine_ms} ms, EF == all states: {engine_all:?}{abstained}"
        );

        // ---- the relation in a 3n-variable manager: bit j -> (s=3j, s'=3j+1, s''=3j+2) ----
        let manager = bdd::new_manager(1 << 24, 1 << 22, 1);
        let vars: Vec<BDDFunction> = manager.with_manager_exclusive(|m| {
            let r = m.add_vars((3 * n) as VarNo);
            (0..3 * n)
                .map(|i| BDDFunction::var(m, r.start + i as VarNo).unwrap())
                .collect()
        });
        let (tt, ff) = manager.with_manager_shared(|m| (BDDFunction::t(m), BDDFunction::f(m)));
        let s0 = |j: usize| vars[3 * j].clone();
        let s1 = |j: usize| vars[3 * j + 1].clone();
        let s2 = |j: usize| vars[3 * j + 2].clone();
        // next-state logic over the s copy: hcount = bits 0..hb (LSB first), vcount = bits hb..n.
        let eq_const = |b: &[BDDFunction], k: u64| -> BDDFunction {
            b.iter().enumerate().fold(tt.clone(), |acc, (i, x)| {
                let lit = if (k >> i) & 1 == 1 {
                    x.clone()
                } else {
                    x.not().unwrap()
                };
                acc.and(&lit).unwrap()
            })
        };
        let inc = |b: &[BDDFunction]| -> Vec<BDDFunction> {
            let mut carry = tt.clone();
            b.iter()
                .map(|x| {
                    let sum = x.xor(&carry).unwrap();
                    carry = x.and(&carry).unwrap();
                    sum
                })
                .collect()
        };
        let ite = |c: &BDDFunction, a: &[BDDFunction], b: &[BDDFunction]| -> Vec<BDDFunction> {
            a.iter().zip(b).map(|(x, y)| c.ite(x, y).unwrap()).collect()
        };
        let hs: Vec<BDDFunction> = (0..hb).map(s0).collect();
        let vs: Vec<BDDFunction> = (hb..n).map(s0).collect();
        let h_wrap = eq_const(&hs, h - 1);
        let v_wrap = eq_const(&vs, v - 1);
        let zeros_h: Vec<BDDFunction> = vec![ff.clone(); hb];
        let zeros_v: Vec<BDDFunction> = vec![ff.clone(); vb];
        let h_next = ite(&h_wrap, &zeros_h, &inc(&hs));
        let v_next = ite(&h_wrap, &ite(&v_wrap, &zeros_v, &inc(&vs)), &vs);
        let next: Vec<BDDFunction> = h_next.into_iter().chain(v_next).collect();
        let t1 = std::time::Instant::now();
        let mut rel = tt.clone();
        for (j, f) in next.iter().enumerate() {
            rel = rel.and(&s1(j).equiv(f).unwrap()).unwrap();
        }
        let (rel_nodes, _) = bdd_nodes_height(&rel);
        eprintln!(
            "relation R(s,s'): {rel_nodes} nodes, built in {} ms",
            t1.elapsed().as_millis()
        );

        // Renamings: shift (s->s', s'->s'') and back (s''->s').
        let shift = Subst::new(
            (0..n)
                .flat_map(|j| [3 * j as VarNo, 3 * j as VarNo + 1])
                .collect::<Vec<_>>(),
            (0..n).flat_map(|j| [s1(j), s2(j)]).collect::<Vec<_>>(),
        );
        let back = Subst::new(
            (0..n).map(|j| 3 * j as VarNo + 2).collect::<Vec<_>>(),
            (0..n).map(s1).collect::<Vec<_>>(),
        );
        let cube_s1 = (0..n).fold(tt.clone(), |acc, j| acc.and(&s1(j)).unwrap());

        // Closure by squaring: T_{k+1} = T_k ∪ (T_k ∘ T_k).
        let t2 = std::time::Instant::now();
        let mut closure = rel.clone();
        let mut steps = 0usize;
        loop {
            let shifted = closure.substitute(&shift).unwrap();
            let composed = closure
                .apply_exists(BooleanOperator::And, &shifted, &cube_s1)
                .unwrap()
                .substitute(&back)
                .unwrap();
            let next_closure = closure.or(&composed).unwrap();
            steps += 1;
            let (nodes, _) = bdd_nodes_height(&next_closure);
            eprintln!(
                "  squaring step {steps}: closure {nodes} nodes, {} ms cumulative",
                t2.elapsed().as_millis()
            );
            if next_closure == closure {
                break;
            }
            closure = next_closure;
            if steps > 64 {
                eprintln!("  (bail: 64 squarings)");
                break;
            }
        }
        // EF p = p(s) ∨ ∃s'. T*(s,s') ∧ p(s').
        let vs1: Vec<BDDFunction> = (hb..n).map(s1).collect();
        let p_s1 = eq_const(&vs1, v - 1);
        let p_s0 = eq_const(&vs, v - 1);
        let ef_sq = p_s0
            .or(&closure
                .apply_exists(BooleanOperator::And, &p_s1, &cube_s1)
                .unwrap())
            .unwrap();
        let sq_ms = t2.elapsed().as_millis();
        let sq_all = ef_sq == tt;
        eprintln!(
            "squaring EF: {steps} squarings, {sq_ms} ms, EF == all states: {sq_all}\nengine {engine_ms} ms / squaring {sq_ms} ms"
        );
        if let Some(engine_all) = engine_all {
            assert_eq!(
                engine_all, sq_all,
                "both must agree on EF p over the raster"
            );
        }
    }

    /// B3 feasibility spike (engine-performance roadmap, step 17) — what does creating an OxiDD
    /// manager cost at the engine's sizes, and how much of it is the apply cache? Prints the wall
    /// of `new_manager(arena, cache, 1)` + one variable for the engine's two tiers and for
    /// smaller caches.
    #[test]
    #[ignore = "manual: B3 spike: manager creation cost by arena and apply-cache size; run with --ignored --nocapture"]
    fn probe_b3_manager_creation_cost() {
        use oxidd::bdd;
        for (arena, cache) in [
            (1usize << 24, 1usize << 22),
            (1 << 24, 1 << 20),
            (1 << 24, 1 << 18),
            (1 << 26, 1 << 24),
            (1 << 26, 1 << 20),
            (1 << 22, 1 << 20),
            (1 << 22, 1 << 18),
            (1 << 20, 1 << 18),
        ] {
            let mut best = u128::MAX;
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                let m = bdd::new_manager(arena, cache, 1);
                let v = m.with_manager_exclusive(|m| {
                    let r = m.add_vars(1);
                    BDDFunction::var(m, r.start).unwrap()
                });
                let _ = v.satisfiable();
                drop(v);
                drop(m);
                best = best.min(t0.elapsed().as_micros());
            }
            eprintln!(
                "new_manager(arena 2^{}, cache 2^{}): {:.1} ms (best of 3, incl. drop)",
                arena.ilog2(),
                cache.ilog2(),
                best as f64 / 1000.0
            );
        }
    }

    #[test]
    #[ignore = "manual: probe: mununu#553 discriminating shape; run with --ignored --nocapture"]
    fn probe_553_raster_wrap_is_deep_and_wide() {
        /// `hcount` wraps at `h`; `vcount` advances on that wrap and wraps at `v`. Backward reach to
        /// the frame-end state is ~`h*v` steps — deep — over a cone wide enough not to compress.
        fn raster(hb: u32, h: u64, vb: u32, v: u64) -> String {
            format!(
                "1 sort bitvec 1\n2 sort bitvec {hb}\n3 sort bitvec {vb}\n\
                 4 state 2 hcount\n5 state 3 vcount\n\
                 6 zero 2\n7 zero 3\n8 init 2 4 6\n9 init 3 5 7\n\
                 10 constd 2 {}\n11 constd 3 {}\n\
                 12 eq 1 4 10\n13 eq 1 5 11\n\
                 14 one 2\n15 one 3\n16 add 2 4 14\n17 add 3 5 15\n\
                 18 ite 2 12 6 16\n19 next 2 4 18\n\
                 20 ite 3 13 7 17\n21 ite 3 12 20 5\n22 next 3 5 21\n",
                h - 1,
                v - 1
            )
        }

        eprintln!("\n===== #553 probe: the raster-wrap discriminating shape =====");
        eprintln!(
            "{:<24} {:>10} {:>12} {:>10} {:>12}",
            "raster (h x v)", "iters", "peak nodes", "ms", "nodes/iter"
        );
        for (hb, h, vb, v) in [
            (7u32, 100u64, 7u32, 50u64),
            (10, 800, 10, 50),
            (10, 800, 10, 200),
            (10, 800, 10, 525),
        ] {
            let src = raster(hb, h, vb, v);
            let file = parser::parse(&src).expect("parse raster");
            let bb = BddBitBlaster::build(&file).expect("build raster");
            let hend = bb
                .predicate_bdd(&PredicateExpr::Cmp {
                    register: "hcount".into(),
                    op: CmpOp::Eq,
                    value: h - 1,
                })
                .expect("hcount target");
            let vend = bb
                .predicate_bdd(&PredicateExpr::Cmp {
                    register: "vcount".into(),
                    op: CmpOp::Eq,
                    value: v - 1,
                })
                .expect("vcount target");
            let target = hend.and(&vend).expect("frame-end cube");
            let model = bb.exact_model().unwrap();
            let t0 = std::time::Instant::now();
            // k_max generously above h*v so the fixpoint SATURATES — we want the true depth.
            let est = model
                .reach_diameter_to(&target, (h * v * 2 + 64) as usize)
                .expect("diameter pre-pass");
            let iters = match est {
                DiameterEstimate::Saturated(d) => d,
                DiameterEstimate::ExceedsBound(k) => k,
            };
            let live = bb
                ._manager
                .with_manager_shared(|m| m.approx_num_inner_nodes());
            eprintln!(
                "{:<24} {:>10} {:>12} {:>10} {:>12.1}",
                format!("{h} x {v}"),
                iters,
                live,
                t0.elapsed().as_millis(),
                (live as f64) / (iters.max(1) as f64),
            );
        }
        eprintln!("===== end #553 raster probe =====\n");
    }

    /// mununu#553 follow-up PROBE — is the REPRESENTATION-bound (wide) class order-sensitive?
    ///
    /// The consumer sweep split the hard cases in two. ITERATION-bound cones (`video_timing`:
    /// 818 626 iterations, 10 nodes/iter) cannot be helped by variable ordering — the fixpoint depth
    /// is the reachability diameter, an invariant of the transition system, which
    /// `measure_bdd_actual_size` establishes. But REPRESENTATION-bound cones (`tlm_tx`: **20 185 089
    /// nodes in ONE iteration**) had never been tested against ordering at all, and our order has
    /// only ever been CELL-MAJOR.
    ///
    /// Two synthetic shapes, because they answer different halves of the question:
    ///
    /// - **RELATIONAL** (`bad = (a == b)`, two held registers). The textbook order-sensitive
    ///   function: cell-major must remember all of `a` before it sees any of `b`, so Θ(2^n);
    ///   interleaved compares bit by bit, O(n). If the wide class looks like this, a STATIC
    ///   interleaved order is the lever — cheap, no `&mut Manager`, no interaction with the open
    ///   OxiDD recursion bug.
    /// - **ARITHMETIC** (`bad = (a * b == k)`). Multiplication has exponential BDD size under EVERY
    ///   variable order (Bryant 1986), so this one must NOT improve. If the wide class looks like
    ///   this instead, no ordering helps and the lever is W2' — teaching `BddBitBlaster` to honour
    ///   the UF policy the predicate-cube path already honours (`uf_substitute` is a no-op stub
    ///   here, so the exact engine bit-blasts multipliers in full).
    ///
    /// Run BOTH orders and compare:
    /// ```text
    /// cargo test -p mununu-core --lib probe_553_var_order_on_wide_class -- --ignored --nocapture
    /// MUNUNU_BDD_VAR_ORDER=interleaved cargo test -p mununu-core --lib probe_553_var_order_on_wide_class -- --ignored --nocapture
    /// ```
    ///
    /// engine: `exact-symbolic` (full-state ROBDD, OxiDD), bit-blast + `EF(bad)` fixpoint.
    #[test]
    #[ignore = "manual: probe: mununu#553 variable-order sensitivity; run with --ignored --nocapture"]
    fn probe_553_var_order_on_wide_class() {
        let order = std::env::var("MUNUNU_BDD_VAR_ORDER").unwrap_or_else(|_| "interleaved".into());
        eprintln!("\n===== #553 var-order probe — ORDER = {order} =====");
        eprintln!(
            "{:<26} {:>6} {:>14} {:>10}",
            "shape", "n", "peak nodes", "ms"
        );

        // RELATIONAL: two held n-bit registers, `bad = (a == b)`. Held ⇒ the fixpoint saturates in
        // a couple of iterations, so peak nodes measure the REPRESENTATION, not the depth.
        for n in [8u32, 12, 16, 18] {
            let src = format!(
                "1 sort bitvec 1\n2 sort bitvec {n}\n3 state 2 a\n4 state 2 b\n5 eq 1 3 4\n6 bad 5\n"
            );
            let t0 = std::time::Instant::now();
            let peak = match parser::parse(&src)
                .ok()
                .and_then(|f| BddBitBlaster::build(&f).ok())
            {
                Some(bb) => bb
                    ._manager
                    .with_manager_shared(|m| m.approx_num_inner_nodes())
                    .to_string(),
                None => "BUILD FAILED".into(),
            };
            eprintln!(
                "{:<26} {:>6} {:>14} {:>10}",
                "relational a==b",
                n,
                peak,
                t0.elapsed().as_millis()
            );
        }

        // ARITHMETIC: `bad = (a * b == 1)`. Order-IMMUNE by Bryant 1986 — this row is the control.
        // If interleaving "improves" it, the experiment is measuring something else.
        for n in [8u32, 10, 12] {
            let src = format!(
                "1 sort bitvec 1\n2 sort bitvec {n}\n3 state 2 a\n4 state 2 b\n\
                 5 mul 2 3 4\n6 one 2\n7 eq 1 5 6\n8 bad 7\n"
            );
            let t0 = std::time::Instant::now();
            let peak = match parser::parse(&src)
                .ok()
                .and_then(|f| BddBitBlaster::build(&f).ok())
            {
                Some(bb) => bb
                    ._manager
                    .with_manager_shared(|m| m.approx_num_inner_nodes())
                    .to_string(),
                None => "BUILD FAILED/ABSTAINED".into(),
            };
            eprintln!(
                "{:<26} {:>6} {:>14} {:>10}",
                "arithmetic a*b==1 (control)",
                n,
                peak,
                t0.elapsed().as_millis()
            );
        }
        eprintln!("===== end var-order probe ({order}) =====\n");
    }

    /// A.4 — `ef_target_atoms` names the reachability target of a bare `EF p`
    /// (`μX. (p ∨ ◇X)`), whose violation is the "target unreachable" repair witness,
    /// and returns `None` for the liveness/recoverability shapes (which carry a concrete
    /// path witness instead).
    #[test]
    fn ef_target_atoms_names_bare_ef_reachability_target() {
        use crate::mu_calculus::parser as mu_parser;
        // bare `EF p` = μX.(p ∨ ◇X): the reachability target is the single atom.
        let ef = mu_parser::parse("mu X. ((round_counter == 31) or <> X)").expect("EF parses");
        let atoms = ef_target_atoms(&ef).expect("bare EF yields a target");
        assert_eq!(atoms.len(), 1);
        assert!(atoms[0].contains("round_counter"));
        // `AG EF p` (recoverability, νμ) is NOT a bare EF — its failure is a trap PATH,
        // not an unreachable target, so no unreachable-target witness here.
        let agef = mu_parser::parse("nu Y. ((mu X. ((busy == 0) or <> X)) and [] Y)")
            .expect("AG EF parses");
        assert_eq!(ef_target_atoms(&agef), None);
        // `AF p` (box inner) is a liveness/stall shape, not reachability.
        let af = mu_parser::parse("mu X. ((done == 1) or [] X)").expect("AF parses");
        assert_eq!(ef_target_atoms(&af), None);
    }

    /// Ranking-wiring — `ag_ef_good_atoms` names the `good` target of a recoverability
    /// `AG EF good` (`νY. ((μX. (good ∨ ◇X)) ∧ □Y)`), so a caller can route it to the
    /// scalable ranking/recoverability engine. `None` for a bare `EF` (that is the
    /// unreachable-target case) or any non-recoverability shape.
    #[test]
    fn ag_ef_good_atoms_names_recoverability_target() {
        use crate::mu_calculus::parser as mu_parser;
        // `AG EF (cnt == 0)` — a down-counter/timer recoverability target.
        let agef = mu_parser::parse("nu Y. ((mu X. ((cnt == 0) or <> X)) and [] Y)")
            .expect("AG EF parses");
        let atoms = ag_ef_good_atoms(&agef).expect("AG EF yields a good target");
        assert_eq!(atoms, vec!["cnt == 0".to_string()]);
        // relational good `AG EF (wptr == rptr)` (FIFO drain) — the register-vs-register atom.
        let rel = mu_parser::parse("nu Y. ((mu X. ((wptr == rptr) or <> X)) and [] Y)")
            .expect("relational AG EF parses");
        assert_eq!(
            ag_ef_good_atoms(&rel),
            Some(vec!["wptr == rptr".to_string()])
        );
        // a bare `EF` is NOT the recoverability shape (it is the unreachable-target case).
        let ef = mu_parser::parse("mu X. ((cnt == 0) or <> X)").expect("EF parses");
        assert_eq!(ag_ef_good_atoms(&ef), None);
    }

    /// Run the BDD bit-blaster against the concrete simulator over an
    /// exhaustive enumeration of the given (symbol, bit-width) leaves.
    fn assert_matches_simulator(
        src: &str,
        leaves: &[(&str, u32)],
        states: &[&str],
        inputs: &[&str],
    ) {
        let file = parser::parse(src).expect("parse fixture");
        let bb = BddBitBlaster::build(&file).expect("build bit-blaster");

        let total_bits: u32 = leaves.iter().map(|(_, w)| *w).sum();
        assert!(total_bits <= 16, "keep the exhaustive sweep small");

        for combo in 0..(1u128 << total_bits) {
            // Decode `combo` into a per-symbol value assignment.
            let mut assignment: HashMap<String, u128> = HashMap::new();
            let mut offset = 0u32;
            for (sym, w) in leaves {
                let mask = (1u128 << w) - 1;
                assignment.insert((*sym).to_string(), (combo >> offset) & mask);
                offset += w;
            }

            // Symbolic step.
            let symbolic = bb.eval_step(&assignment).unwrap();

            // Concrete oracle.
            let regs: HashMap<String, u128> = states
                .iter()
                .map(|s| ((*s).to_string(), assignment[*s]))
                .collect();
            let inps: HashMap<String, u128> = inputs
                .iter()
                .map(|s| ((*s).to_string(), assignment[*s]))
                .collect();
            let concrete = simulate_one_step(&file, &regs, &inps).expect("concrete step");

            for st in states {
                assert_eq!(
                    symbolic.get(*st).copied(),
                    concrete.get(*st).copied(),
                    "next-state mismatch for `{st}` at assignment {assignment:?}"
                );
            }
        }
    }

    /// Saturating counter + companion register: exercises `state`, `one`,
    /// `ones`, `add`, `sub`, `eq`, `ult`, `and`, `ite`.
    #[test]
    fn rf5_3a_matches_simulator_saturating_counter() {
        let src = r#"
1 sort bitvec 3
2 sort bitvec 1
3 state 1 cnt
4 state 1 acc
5 input 2 en
6 one 1
7 ones 1
8 add 1 3 6
9 eq 2 3 7
10 ite 1 9 3 8
11 ite 1 5 10 3
12 next 1 3 11
13 sub 1 4 6
14 and 1 4 3
15 ult 2 4 3
16 ite 1 15 13 14
17 next 1 4 16
"#;
        assert_matches_simulator(
            src,
            &[("cnt", 3), ("acc", 3), ("en", 1)],
            &["cnt", "acc"],
            &["en"],
        );
    }

    /// Bit-manipulation heavy: exercises `not`, `inc`, `dec`, `neg`, `slice`,
    /// `uext`, `sext`, `concat`, `xor`, `or`, `redor`, `ite`. The next-state
    /// funnels every wide intermediate back to a 4-bit register, so the
    /// exhaustive check on `r'` transitively validates the whole cone.
    #[test]
    fn rf5_3a_matches_simulator_bit_manipulation() {
        let src = r#"
1 sort bitvec 4
2 sort bitvec 1
3 sort bitvec 2
4 sort bitvec 8
5 state 1 r
6 input 2 sel
7 not 1 5
8 inc 1 5
9 dec 1 5
10 neg 1 5
11 slice 3 5 3 2
12 uext 4 5 4
13 sext 4 5 4
14 concat 4 5 5
15 slice 1 14 7 4
16 xor 1 7 8
17 or 1 9 10
18 redor 2 5
19 ite 1 6 16 17
20 ite 1 18 15 19
21 next 1 5 20
"#;
        assert_matches_simulator(src, &[("r", 4), ("sel", 1)], &["r"], &["sel"]);
    }

    /// Unsigned comparator family + reductions on their own: `ult`, `ulte`,
    /// `ugt`, `ugte`, `neq`, `redand`, `redxor`. The seven 1-bit results are
    /// packed (via correctly-sized `concat`s) into two 3-bit words that an
    /// `ite` funnels back into the register, so the exhaustive check on `x'`
    /// validates every comparator.
    #[test]
    fn rf5_3a_matches_simulator_comparators() {
        let src = r#"
1 sort bitvec 3
2 sort bitvec 1
3 sort bitvec 2
4 state 1 x
5 input 1 y
6 ult 2 4 5
7 ulte 2 4 5
8 ugt 2 4 5
9 ugte 2 4 5
10 neq 2 4 5
11 redand 2 4
12 redxor 2 4
13 concat 3 6 7
14 concat 1 13 8
15 concat 3 9 10
16 concat 1 15 11
17 ite 1 12 14 16
18 next 1 4 17
"#;
        assert_matches_simulator(src, &[("x", 3), ("y", 3)], &["x"], &["y"]);
    }

    // ---- R-F5.3b: predicate BDDs vs `PredicateExpr::eval` ----

    /// Two 3-bit registers `a`, `b` with no transition logic — enough to hang
    /// predicate BDDs on the register-bit vars.
    fn two_register_blaster() -> BddBitBlaster {
        let src = r#"
1 sort bitvec 3
2 state 1 a
3 state 1 b
"#;
        let file = parser::parse(src).expect("parse");
        BddBitBlaster::build(&file).expect("build")
    }

    /// Exhaustively check that `predicate_bdd(expr)`, restricted to every
    /// (a, b) assignment, equals `expr.eval(regs)`.
    fn assert_predicate_matches_eval(bb: &BddBitBlaster, expr: &PredicateExpr) {
        let bdd = bb.predicate_bdd(expr).expect("compile predicate");
        for a in 0..8u128 {
            for b in 0..8u128 {
                let regs: HashMap<String, u128> = [("a".to_string(), a), ("b".to_string(), b)]
                    .into_iter()
                    .collect();
                assert_eq!(
                    bb.eval_predicate_at(&bdd, &regs).unwrap(),
                    expr.eval(&regs),
                    "predicate {expr:?} disagrees with eval at a={a} b={b}"
                );
            }
        }
    }

    #[test]
    fn rf5_3b_predicate_bdd_matches_eval_comparisons() {
        let bb = two_register_blaster();
        for op in [
            CmpOp::Eq,
            CmpOp::Ne,
            CmpOp::Lt,
            CmpOp::Le,
            CmpOp::Gt,
            CmpOp::Ge,
        ] {
            for value in 0..9u64 {
                // value 0..8 in range; value 8 exceeds the 3-bit register width.
                assert_predicate_matches_eval(
                    &bb,
                    &PredicateExpr::Cmp {
                        register: "a".to_string(),
                        op,
                        value,
                    },
                );
            }
        }
    }

    #[test]
    fn rf5_3b_predicate_bdd_matches_eval_literal_exceeds_width() {
        // A literal wider than the register: `a == 9` is always false, `a < 9`
        // always true — the zero-extend-to-common-width path must reproduce
        // `eval`'s unmasked u128 comparison.
        let bb = two_register_blaster();
        for (op, value) in [
            (CmpOp::Eq, 9u64),
            (CmpOp::Lt, 9),
            (CmpOp::Ge, 8),
            (CmpOp::Gt, 7),
        ] {
            assert_predicate_matches_eval(
                &bb,
                &PredicateExpr::Cmp {
                    register: "a".to_string(),
                    op,
                    value,
                },
            );
        }
    }

    #[test]
    fn rf5_3b_predicate_bdd_matches_eval_register_relations() {
        let bb = two_register_blaster();
        for op in [
            CmpOp::Eq,
            CmpOp::Ne,
            CmpOp::Lt,
            CmpOp::Le,
            CmpOp::Gt,
            CmpOp::Ge,
        ] {
            assert_predicate_matches_eval(
                &bb,
                &PredicateExpr::CmpReg {
                    lhs: "a".to_string(),
                    op,
                    rhs: "b".to_string(),
                },
            );
        }
    }

    #[test]
    fn rf5_3b_predicate_bdd_matches_eval_addend_wraps() {
        // `a == (b + k) mod 8` for every addend k — exercises the wrap boundary.
        let bb = two_register_blaster();
        for addend in 0..8u64 {
            assert_predicate_matches_eval(
                &bb,
                &PredicateExpr::CmpRegAddend {
                    lhs: "a".to_string(),
                    op: CmpOp::Eq,
                    rhs: "b".to_string(),
                    addend,
                    width: 3,
                },
            );
        }
        // A relational inequality with an addend too.
        assert_predicate_matches_eval(
            &bb,
            &PredicateExpr::CmpRegAddend {
                lhs: "a".to_string(),
                op: CmpOp::Ge,
                rhs: "b".to_string(),
                addend: 2,
                width: 3,
            },
        );
    }

    #[test]
    fn rf5_3b_predicate_bdd_matches_eval_boolean_combinators() {
        let bb = two_register_blaster();
        let a_lt_b = PredicateExpr::CmpReg {
            lhs: "a".to_string(),
            op: CmpOp::Lt,
            rhs: "b".to_string(),
        };
        let a_eq_3 = PredicateExpr::eq("a", 3);
        let b_ge_5 = PredicateExpr::Cmp {
            register: "b".to_string(),
            op: CmpOp::Ge,
            value: 5,
        };
        // (a < b ∧ a == 3) ∨ ¬(b ≥ 5)
        let compound = PredicateExpr::Or(
            Box::new(PredicateExpr::And(Box::new(a_lt_b), Box::new(a_eq_3))),
            Box::new(PredicateExpr::Not(Box::new(b_ge_5))),
        );
        assert_predicate_matches_eval(&bb, &compound);
    }

    // ---- R-F5.3c: abstract may relation vs brute-force concrete may-edges ----

    /// Build the symbolic abstract may relation and assert it equals the
    /// brute-force concrete may-relation: for every present cube `ci` and next
    /// cube `cj`, `ci → cj` is symbolically a may-edge iff *some* concrete
    /// state in `ci` steps (under *some* input) to a concrete state in `cj`.
    /// The brute force enumerates every (register, input) assignment and runs
    /// the concrete `simulate_one_step` — fully independent of the symbolic path.
    fn assert_may_relation_matches_bruteforce(
        src: &str,
        predicates: &[PredicateExpr],
        states: &[(&str, u32)],
        inputs: &[(&str, u32)],
    ) {
        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let rel = bb
            .abstract_may_relation(predicates)
            .expect("build may relation");
        let k = predicates.len();

        let cube_of = |regs: &HashMap<String, u128>| -> usize {
            let mut c = 0usize;
            for (i, p) in predicates.iter().enumerate() {
                if p.eval(regs) {
                    c |= 1 << i;
                }
            }
            c
        };

        let total_state_bits: u32 = states.iter().map(|(_, w)| *w).sum();
        let total_input_bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
        assert!(
            total_state_bits + total_input_bits <= 14,
            "keep the sweep small"
        );

        let mut expected: std::collections::HashSet<(usize, usize)> = Default::default();
        for scombo in 0..(1u128 << total_state_bits) {
            let mut regs: HashMap<String, u128> = HashMap::new();
            let mut off = 0u32;
            for (name, w) in states {
                let mask = (1u128 << w) - 1;
                regs.insert((*name).to_string(), (scombo >> off) & mask);
                off += w;
            }
            let present_cube = cube_of(&regs);
            for icombo in 0..(1u128 << total_input_bits) {
                let mut inps: HashMap<String, u128> = HashMap::new();
                let mut ioff = 0u32;
                for (name, w) in inputs {
                    let mask = (1u128 << w) - 1;
                    inps.insert((*name).to_string(), (icombo >> ioff) & mask);
                    ioff += w;
                }
                let next = simulate_one_step(&file, &regs, &inps).expect("concrete step");
                // Held registers keep their current value (BTOR2 convention).
                let mut regs_next = regs.clone();
                regs_next.extend(next);
                expected.insert((present_cube, cube_of(&regs_next)));
            }
        }

        for ci in 0..(1usize << k) {
            for cj in 0..(1usize << k) {
                assert_eq!(
                    rel.may_holds(ci, cj).unwrap(),
                    expected.contains(&(ci, cj)),
                    "may-edge {ci} -> {cj} disagrees with brute force"
                );
            }
        }
    }

    /// 2-bit saturating counter with an enable, predicates `{cnt == 0, cnt ≥ 2}`.
    /// Exercises the single-register substitution path.
    #[test]
    fn rf5_3c_may_relation_saturating_counter() {
        let src = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 input 2 en
5 one 1
6 ones 1
7 add 1 3 5
8 eq 2 3 6
9 ite 1 8 3 7
10 ite 1 4 9 3
11 next 1 3 10
"#;
        let predicates = [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ];
        assert_may_relation_matches_bruteforce(src, &predicates, &[("cnt", 2)], &[("en", 1)]);
    }

    /// Two 2-bit registers stepping together, with a **relational** predicate
    /// `cnt == acc` plus `cnt ≥ 2` and `acc == 0`. Exercises substitution over
    /// two registers that each carry a next-state function, and a `CmpReg`.
    #[test]
    fn rf5_3c_may_relation_two_registers_relational_predicate() {
        // cnt' = (cnt + 1) mod 4 ; acc' = en ? cnt : acc
        let src = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 state 1 acc
5 input 2 en
6 one 1
7 add 1 3 6
8 ite 1 5 3 4
9 next 1 3 7
10 next 1 4 8
"#;
        let predicates = [
            PredicateExpr::CmpReg {
                lhs: "cnt".to_string(),
                op: CmpOp::Eq,
                rhs: "acc".to_string(),
            },
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
            PredicateExpr::eq("acc", 0),
        ];
        assert_may_relation_matches_bruteforce(
            src,
            &predicates,
            &[("cnt", 2), ("acc", 2)],
            &[("en", 1)],
        );
    }

    // ---- R-F5.3d: abstract must relation vs brute-force concrete must-edges ----

    /// Build the symbolic abstract must relation under `semantics` and assert it
    /// equals the brute-force concrete must-relation. `∀∃`: `ci → cj` is a
    /// must-edge iff *every* concrete state in `ci` has *some* input landing in
    /// `cj`. `∀∀`: every state, under *every* input, lands in `cj`. An empty
    /// (unsatisfiable) source cube is vacuously a must-edge to every cube — the
    /// symbolic `∀` and the brute-force `.all()` over zero states agree.
    fn assert_must_relation_matches_bruteforce(
        src: &str,
        predicates: &[PredicateExpr],
        states: &[(&str, u32)],
        inputs: &[(&str, u32)],
        semantics: MustSemantics,
    ) {
        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let rel = bb
            .abstract_relation(predicates, Some(semantics))
            .expect("build must relation");
        let k = predicates.len();

        let cube_of = |regs: &HashMap<String, u128>| -> usize {
            let mut c = 0usize;
            for (i, p) in predicates.iter().enumerate() {
                if p.eval(regs) {
                    c |= 1 << i;
                }
            }
            c
        };

        let total_state_bits: u32 = states.iter().map(|(_, w)| *w).sum();
        let total_input_bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
        assert!(
            total_state_bits + total_input_bits <= 14,
            "keep the sweep small"
        );

        // Per concrete state: the set of next-cubes reachable over all inputs,
        // grouped by the state's present cube.
        let mut by_cube: HashMap<usize, Vec<std::collections::HashSet<usize>>> = HashMap::new();
        for scombo in 0..(1u128 << total_state_bits) {
            let mut regs: HashMap<String, u128> = HashMap::new();
            let mut off = 0u32;
            for (name, w) in states {
                let mask = (1u128 << w) - 1;
                regs.insert((*name).to_string(), (scombo >> off) & mask);
                off += w;
            }
            let present_cube = cube_of(&regs);
            let mut reach: std::collections::HashSet<usize> = Default::default();
            for icombo in 0..(1u128 << total_input_bits) {
                let mut inps: HashMap<String, u128> = HashMap::new();
                let mut ioff = 0u32;
                for (name, w) in inputs {
                    let mask = (1u128 << w) - 1;
                    inps.insert((*name).to_string(), (icombo >> ioff) & mask);
                    ioff += w;
                }
                let next = simulate_one_step(&file, &regs, &inps).expect("concrete step");
                let mut regs_next = regs.clone();
                regs_next.extend(next);
                reach.insert(cube_of(&regs_next));
            }
            by_cube.entry(present_cube).or_default().push(reach);
        }

        for ci in 0..(1usize << k) {
            for cj in 0..(1usize << k) {
                // An infeasible source cube (no concrete state maps to it) has
                // NO must-edge — the relation restricts must-edges to feasible
                // sources so `R_must ⊆ R_may` holds globally. A feasible cube
                // uses the ∀∃ / ∀∀ definition over its inhabitants.
                let expected = match by_cube.get(&ci) {
                    None => false,
                    Some(reaches) => match semantics {
                        MustSemantics::ForallExists => reaches.iter().all(|r| r.contains(&cj)),
                        MustSemantics::ForallForall => {
                            reaches.iter().all(|r| r.len() == 1 && r.contains(&cj))
                        }
                    },
                };
                assert_eq!(
                    rel.must_holds(ci, cj).unwrap(),
                    expected,
                    "must-edge {ci} -> {cj} ({semantics:?}) disagrees with brute force"
                );
            }
        }
    }

    const SATURATING_COUNTER_BTOR2: &str = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 input 2 en
5 one 1
6 ones 1
7 add 1 3 5
8 eq 2 3 6
9 ite 1 8 3 7
10 ite 1 4 9 3
11 next 1 3 10
"#;

    const TWO_REGISTER_BTOR2: &str = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 state 1 acc
5 input 2 en
6 one 1
7 add 1 3 6
8 ite 1 5 3 4
9 next 1 3 7
10 next 1 4 8
"#;

    #[test]
    fn rf5_3d_must_relation_saturating_counter() {
        let predicates = [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ];
        for sem in [MustSemantics::ForallExists, MustSemantics::ForallForall] {
            assert_must_relation_matches_bruteforce(
                SATURATING_COUNTER_BTOR2,
                &predicates,
                &[("cnt", 2)],
                &[("en", 1)],
                sem,
            );
        }
    }

    #[test]
    fn rf5_3d_must_relation_two_registers_relational_predicate() {
        let predicates = [
            PredicateExpr::CmpReg {
                lhs: "cnt".to_string(),
                op: CmpOp::Eq,
                rhs: "acc".to_string(),
            },
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
            PredicateExpr::eq("acc", 0),
        ];
        for sem in [MustSemantics::ForallExists, MustSemantics::ForallForall] {
            assert_must_relation_matches_bruteforce(
                TWO_REGISTER_BTOR2,
                &predicates,
                &[("cnt", 2), ("acc", 2)],
                &[("en", 1)],
                sem,
            );
        }
    }

    /// Gated counter: `cnt` decrements only when the *untracked* register `tb`
    /// is 1, else holds; `tb' = setb` (free input). Mirrors uart_tx's `bit_cnt_q`
    /// gated by the `tick_baud_q` register. The predicate set is only `cnt == 0`
    /// (so `tb` is untracked). With the state `(cnt=1, tb=1)` FORCED to `cnt=0`
    /// regardless of input, the `∀∃` must-edge `{cnt≠0} → {cnt≠0}` must NOT hold
    /// (that state escapes). This is the exact structure where the verify-auto
    /// symbolic engine returned an (apparently unsound) definite verdict on
    /// `AG AF (bit_cnt==0)` — the brute-force oracle is ground truth.
    const GATED_COUNTER_BTOR2: &str = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 state 2 tb
5 input 2 setb
6 one 1
7 zero 1
8 eq 2 3 7
9 not 2 8
10 and 2 4 9
11 sub 1 3 6
12 ite 1 10 11 3
13 next 1 3 12
14 next 2 4 5
"#;

    #[test]
    fn rf5_soundness_gated_counter_must_relation_matches_bruteforce() {
        let predicates = [PredicateExpr::eq("cnt", 0)];
        for sem in [MustSemantics::ForallExists, MustSemantics::ForallForall] {
            assert_must_relation_matches_bruteforce(
                GATED_COUNTER_BTOR2,
                &predicates,
                &[("cnt", 2), ("tb", 1)],
                &[("setb", 1)],
                sem,
            );
        }
    }

    // ---- D1.1: exact full-state 2-valued modal pre-image vs brute force ----

    /// The `ExactModel`'s `box_pre`/`diamond_pre` over the exact (input-
    /// nondeterministic) concrete relation, checked cell-for-cell against a
    /// brute-force concrete pre-image. `φ` is the satisfying set of `pred` (a
    /// full-state BDD via `predicate_bdd`); the brute force enumerates every
    /// `(state, input)`, simulates one step, and forms `{x : ∃i. pred(next(x,i))}`
    /// (⟨⟩) and `{x : ∀i. pred(next(x,i))}` ([]) as BDDs of state minterms. BDD
    /// equality is exact (ROBDD canonical).
    fn assert_exact_modal_matches_bruteforce(
        src: &str,
        pred: &PredicateExpr,
        states: &[(&str, u32)],
        inputs: &[(&str, u32)],
    ) {
        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let exact = bb.exact_model().unwrap();
        let phi = bb.predicate_bdd(pred).expect("phi bdd");
        let dia = exact.diamond_pre(&phi).expect("diamond_pre");
        let boxed = exact.box_pre(&phi).expect("box_pre");

        // The minterm BDD (over state vars) for one register valuation.
        let state_minterm = |regs: &HashMap<String, u128>| -> BDDFunction {
            let mut m = bb.tt.clone();
            for cell in &bb.cells {
                if !cell.is_state {
                    continue;
                }
                let val = regs.get(&cell.symbol).copied().unwrap_or(0);
                for (b, var) in cell.vars.iter().enumerate() {
                    let lit = if (val >> b) & 1 == 1 {
                        var.clone()
                    } else {
                        var.not().unwrap()
                    };
                    m = m.and(&lit).unwrap();
                }
            }
            m
        };

        let total_state_bits: u32 = states.iter().map(|(_, w)| *w).sum();
        let total_input_bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
        assert!(
            total_state_bits + total_input_bits <= 14,
            "keep the sweep small"
        );

        let mut expected_dia = bb.ff.clone();
        let mut expected_box = bb.ff.clone();
        for scombo in 0..(1u128 << total_state_bits) {
            let mut regs: HashMap<String, u128> = HashMap::new();
            let mut off = 0u32;
            for (name, w) in states {
                let mask = (1u128 << w) - 1;
                regs.insert((*name).to_string(), (scombo >> off) & mask);
                off += w;
            }
            let mut any = false;
            let mut all = true;
            for icombo in 0..(1u128 << total_input_bits) {
                let mut inps: HashMap<String, u128> = HashMap::new();
                let mut ioff = 0u32;
                for (name, w) in inputs {
                    let mask = (1u128 << w) - 1;
                    inps.insert((*name).to_string(), (icombo >> ioff) & mask);
                    ioff += w;
                }
                let next = simulate_one_step(&file, &regs, &inps).expect("concrete step");
                let mut regs_next = regs.clone();
                regs_next.extend(next);
                let sat = pred.eval(&regs_next);
                any = any || sat;
                all = all && sat;
            }
            let m = state_minterm(&regs);
            if any {
                expected_dia = expected_dia.or(&m).unwrap();
            }
            if all {
                expected_box = expected_box.or(&m).unwrap();
            }
        }
        assert!(
            dia == expected_dia,
            "diamond_pre disagrees with brute force"
        );
        assert!(boxed == expected_box, "box_pre disagrees with brute force");
    }

    #[test]
    fn d1_1_exact_modal_gated_counter() {
        // The gated counter (cnt gated by untracked tb) — the exact model sees tb,
        // so the pre-image is precise where predicate abstraction was ⊥.
        assert_exact_modal_matches_bruteforce(
            GATED_COUNTER_BTOR2,
            &PredicateExpr::eq("cnt", 0),
            &[("cnt", 2), ("tb", 1)],
            &[("setb", 1)],
        );
    }

    #[test]
    fn d1_1_exact_modal_saturating_counter() {
        for pred in [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ] {
            assert_exact_modal_matches_bruteforce(
                SATURATING_COUNTER_BTOR2,
                &pred,
                &[("cnt", 2)],
                &[("en", 1)],
            );
        }
    }

    // ---- D1.2: exact full-state 2-valued μ-evaluator vs evaluate_tri ----

    /// The exact `ExactModel::evaluate` (2-valued, full-state BDD) agrees with the
    /// reference `evaluate_tri` on the equivalent **Sharp concrete** Kripke
    /// structure (states = concrete register valuations, Sharp edges over every
    /// input). Both are exact ⇒ definite; a state is in the exact set iff
    /// `evaluate_tri` returns `True` there. Includes `AF`/`AG AF` — the liveness
    /// the *abstraction* path answers ⊥ but the exact path decides.
    fn assert_exact_eval_matches_tri(
        src: &str,
        predicates: &[(&str, PredicateExpr)],
        states: &[(&str, u32)],
        inputs: &[(&str, u32)],
        formulas: &[&str],
    ) {
        use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, TransitionModality, Tristate};
        use crate::mu_calculus::evaluator::{Environment, evaluate_tri};
        use crate::mu_calculus::trit::Trit;

        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let exact = bb.exact_model().unwrap();
        let atoms: HashMap<&str, BDDFunction> = predicates
            .iter()
            .map(|(n, e)| (*n, bb.predicate_bdd(e).expect("pred bdd")))
            .collect();

        let total_state_bits: u32 = states.iter().map(|(_, w)| *w).sum();
        let total_input_bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
        assert!(
            total_state_bits + total_input_bits <= 14,
            "keep the sweep small"
        );
        let n = 1usize << total_state_bits;

        let decode = |combo: u128| -> HashMap<String, u128> {
            let mut regs = HashMap::new();
            let mut off = 0u32;
            for (name, w) in states {
                let mask = (1u128 << w) - 1;
                regs.insert((*name).to_string(), (combo >> off) & mask);
                off += w;
            }
            regs
        };
        let encode = |regs: &HashMap<String, u128>| -> usize {
            let mut combo = 0usize;
            let mut off = 0u32;
            for (name, w) in states {
                let v = regs.get(*name).copied().unwrap_or(0) as usize;
                combo |= (v & ((1usize << w) - 1)) << off;
                off += w;
            }
            combo
        };

        // Explicit Sharp Kripke structure over the 2^bits concrete states.
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        for j in 0..n {
            b.state(format!("s{j}"));
        }
        b.initial("s0");
        let step = b.labels().intern(["step"]).unwrap();
        let ids: Vec<_> = (0..n)
            .map(|j| b.state_id_or_insert(format!("s{j}")).unwrap())
            .collect();
        for (j, &id) in ids.iter().enumerate() {
            let regs = decode(j as u128);
            for (name, e) in predicates {
                let v = if e.eval(&regs) {
                    Tristate::KleeneT
                } else {
                    Tristate::KleeneF
                };
                b.with_3valued_predicate(id, *name, v);
            }
        }
        for (j, &id) in ids.iter().enumerate() {
            let regs = decode(j as u128);
            for icombo in 0..(1u128 << total_input_bits) {
                let mut inps = HashMap::new();
                let mut ioff = 0u32;
                for (name, w) in inputs {
                    let mask = (1u128 << w) - 1;
                    inps.insert((*name).to_string(), (icombo >> ioff) & mask);
                    ioff += w;
                }
                let next = simulate_one_step(&file, &regs, &inps).expect("step");
                let mut regs_next = regs.clone();
                regs_next.extend(next);
                let jt = encode(&regs_next);
                b.transition_ids_with_modality(id, &[step], ids[jt], TransitionModality::Sharp);
            }
        }
        let clts = b.build().expect("clts builds");

        let state_minterm = |regs: &HashMap<String, u128>| -> BDDFunction {
            let mut m = bb.tt.clone();
            for cell in &bb.cells {
                if !cell.is_state {
                    continue;
                }
                let val = regs.get(&cell.symbol).copied().unwrap_or(0);
                for (bit, var) in cell.vars.iter().enumerate() {
                    let lit = if (val >> bit) & 1 == 1 {
                        var.clone()
                    } else {
                        var.not().unwrap()
                    };
                    m = m.and(&lit).unwrap();
                }
            }
            m
        };

        let env = Environment::new(clts.state_count());
        for fs in formulas {
            let formula = crate::mu_calculus::parser::parse(fs).expect("formula parses");
            let tri = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
            let ex = exact.evaluate(&formula, &atoms).expect("exact evaluate");
            for j in 0..n {
                let regs = decode(j as u128);
                let m = state_minterm(&regs);
                let in_exact = m.and(&ex).unwrap() == m;
                let tri_true = tri.verdict_at(j) == Trit::True;
                assert_eq!(
                    in_exact,
                    tri_true,
                    "formula `{fs}` at s{j} ({regs:?}): exact∈={in_exact} tri={:?}",
                    tri.verdict_at(j)
                );
            }
        }
    }

    #[test]
    fn d1_2_exact_eval_gated_counter_matches_tri() {
        // `cnt` gated by untracked `tb`: AF(cnt==0) is definite-False at states that
        // can loop with tb=0 (setb kept 0), definite elsewhere — the exact path
        // decides it where abstraction was ⊥.
        assert_exact_eval_matches_tri(
            GATED_COUNTER_BTOR2,
            &[("p", PredicateExpr::eq("cnt", 0))],
            &[("cnt", 2), ("tb", 1)],
            &[("setb", 1)],
            &[
                "[] p",
                "<> p",
                "not p",
                "nu X. (p and [] X)",                   // AG p
                "mu X. (p or <> X)",                    // EF p
                "mu X. (p or [] X)",                    // AF p  (the liveness)
                "nu X. ((mu Y. (p or [] Y)) and [] X)", // AG AF p
                "nu Y. ((mu X. (p or <> X)) and [] Y)", // AG EF p
            ],
        );
    }

    #[test]
    fn d1_2_exact_eval_saturating_counter_matches_tri() {
        assert_exact_eval_matches_tri(
            SATURATING_COUNTER_BTOR2,
            &[
                ("p", PredicateExpr::eq("cnt", 0)),
                (
                    "q",
                    PredicateExpr::Cmp {
                        register: "cnt".to_string(),
                        op: CmpOp::Ge,
                        value: 2,
                    },
                ),
            ],
            &[("cnt", 2)],
            &[("en", 1)],
            &[
                "[] q",
                "<> q",
                "p or q",
                "mu X. (q or [] X)",                    // AF q
                "nu X. ((mu Y. (q or [] Y)) and [] X)", // AG AF q
                "nu Y. ((mu X. (q or <> X)) and [] Y)", // AG EF q
            ],
        );
    }

    // ---- D1.3: init-state verdict + the exact_symbolic_verdict entry point ----

    /// A 2-bit wrapping up-counter with an enable, RESET to 0 via a BTOR2 `init`
    /// line — so `initial_state_bdd` pins `cnt == 0` and the verdict is a real
    /// initial-state check.
    const RESET_COUNTER_BTOR2: &str = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 input 2 en
5 one 1
6 zero 1
7 add 1 3 5
8 ite 1 4 7 3
9 next 1 3 8
10 init 1 3 6
"#;

    #[test]
    fn d1_3_exact_verdict_reset_counter() {
        // Verdicts are AT the initial state (cnt == 0), computed exactly.
        let cases = [
            ("(cnt == 0)", ExactVerdict::Holds), // init is 0
            ("not (cnt == 0)", ExactVerdict::Violated),
            ("[] (cnt == 0)", ExactVerdict::Violated), // successor cnt=1 possible
            ("mu X. ((cnt == 3) or <> X)", ExactVerdict::Holds), // EF cnt==3 (reachable)
            ("mu X. ((cnt == 3) or [] X)", ExactVerdict::Violated), // AF cnt==3 (en=0 stalls at 0)
            (
                "nu Y. ((mu X. ((cnt == 0) or <> X)) and [] Y)", // AG EF cnt==0 (wraps back)
                ExactVerdict::Holds,
            ),
        ];
        for (fs, expected) in cases {
            let formula = crate::mu_calculus::parser::parse(fs).expect("formula parses");
            let v = exact_symbolic_verdict(RESET_COUNTER_BTOR2, &formula).expect("verdict");
            assert_eq!(v, expected, "formula `{fs}`");
        }
    }

    /// Without an `init` line the initial-state set is unconstrained (every state),
    /// so `Holds` means the property holds from EVERY state. `AG AF (cnt==0)` on
    /// the *saturating* counter is `Violated` (cnt saturates at 3 and never returns
    /// to 0) — a definite verdict the abstraction path could only give as ⊥.
    #[test]
    fn d1_3_exact_verdict_no_init_is_global() {
        let f = crate::mu_calculus::parser::parse("nu X. ((mu Y. ((cnt == 0) or [] Y)) and [] X)")
            .expect("formula");
        assert_eq!(
            exact_symbolic_verdict(SATURATING_COUNTER_BTOR2, &f).expect("verdict"),
            ExactVerdict::Violated,
        );
    }

    // ---- Array/$mem lift: auto-havoc out-of-cone memories on the exact path ----

    /// Oracle: a 1-bit `phase` toggle (init 0, `phase' = !phase`) with NO memory.
    /// This is the ground-truth verdict source for the differential below.
    const PHASE_TOGGLE_NO_MEM: &str = r#"
1 sort bitvec 1
2 state 1 phase
3 zero 1
4 init 1 2 3
5 not 1 2
6 next 1 2 5
"#;

    /// Same `phase` toggle PLUS an array `rf_reg` (32×8 register file) that the
    /// property never reads — its `read` feeds only a dead `eq`. The memory is OUT
    /// of `phase`'s cone, so the exact engine auto-havocs it and decides the phase
    /// property. Before the lift, `leaf_cells` errored on the array sort (Skip).
    const PHASE_TOGGLE_OUT_OF_CONE_MEM: &str = r#"
1 sort bitvec 1
2 sort bitvec 5
3 sort bitvec 8
4 sort array 2 3
5 state 4 rf_reg
6 input 1 we
7 input 2 addr
8 input 3 wdata
9 ite 4 6 5 5
10 next 4 5 9
11 read 3 5 7
12 zero 3
13 eq 1 11 12
14 state 1 phase
15 zero 1
16 init 1 14 15
17 not 1 14
18 next 1 14 17
"#;

    /// A register `dout` LOADS from the memory read (`dout' = rf_reg[addr]`), so the
    /// memory IS in `dout`'s cone. Havoc would over-approximate the read (unsound for
    /// liveness on memory contents), so the engine must NOT havoc — it leaves the
    /// array in place and `leaf_cells` errors → honest Skip (Err), not a verdict.
    const DOUT_READS_IN_CONE_MEM: &str = r#"
1 sort bitvec 1
2 sort bitvec 5
3 sort bitvec 8
4 sort array 2 3
5 state 4 rf_reg
6 input 1 we
7 input 2 addr
8 input 3 wdata
9 ite 4 6 5 5
10 next 4 5 9
11 read 3 5 7
12 state 3 dout
13 next 3 12 11
"#;

    #[test]
    fn array_lift_out_of_cone_memory_decides_and_matches_oracle() {
        // Every phase property must decide IDENTICALLY with and without the
        // out-of-cone memory — the differential-oracle check that auto-havoc is
        // verdict-preserving. (Without the lift, the `_MEM` column errored.)
        let cases = [
            ("(phase == 0)", ExactVerdict::Holds), // init is 0
            ("mu X. ((phase == 1) or <> X)", ExactVerdict::Holds), // EF phase==1 (toggles)
            ("[] (phase == 0)", ExactVerdict::Violated), // successor phase=1
            (
                "nu Y. ((mu X. ((phase == 0) or <> X)) and [] Y)", // AG EF phase==0 (toggles back)
                ExactVerdict::Holds,
            ),
        ];
        for (fs, expected) in cases {
            let formula = crate::mu_calculus::parser::parse(fs).expect("formula parses");
            let oracle = exact_symbolic_verdict(PHASE_TOGGLE_NO_MEM, &formula)
                .expect("mem-free oracle verdict");
            assert_eq!(oracle, expected, "oracle `{fs}`");
            let lifted = exact_symbolic_verdict(PHASE_TOGGLE_OUT_OF_CONE_MEM, &formula)
                .expect("out-of-cone memory should decide, not Skip");
            assert_eq!(lifted, oracle, "array-lifted `{fs}` must match the oracle");
        }
    }

    #[test]
    fn array_lift_in_cone_memory_skips_rather_than_havoc() {
        // `dout` reads the memory, so the memory is in the property's cone. The
        // engine must NOT auto-havoc (unsound for liveness on read contents) — it
        // returns an honest Skip (Err), never a verdict.
        let formula =
            crate::mu_calculus::parser::parse("mu X. ((dout == 0) or <> X)").expect("formula");
        let r = exact_symbolic_verdict(DOUT_READS_IN_CONE_MEM, &formula);
        assert!(
            r.is_err(),
            "in-cone memory must Skip (Err), got a verdict: {r:?}"
        );
    }

    /// A real Yosys-emitted BTOR2 (lowRISC/ibex 32×32 register file). Every output
    /// (`rdata_a_o`/`rdata_b_o`) reads the `mem` array, so any property atom over a
    /// read output puts the memory IN the cone — the in-cone guard must decline to
    /// havoc and Skip (Err), NOT emit an unsound verdict, on genuine yosys `write`/
    /// `read`/`init` array emission (not just the hand-authored fixtures above).
    const IBEX_REGFILE_YOSYS_BTOR2: &str =
        include_str!("../../../tests/data/ibex_register_file_fpga_16x4.btor2");

    #[test]
    fn array_lift_real_yosys_regfile_read_output_skips() {
        let formula =
            crate::mu_calculus::parser::parse("mu X. ((rdata_a_o == 0) or <> X)").expect("formula");
        let r = exact_symbolic_verdict(IBEX_REGFILE_YOSYS_BTOR2, &formula);
        assert!(
            r.is_err(),
            "a property reading the register-file memory must Skip (Err), got: {r:?}"
        );
    }

    // Frozen-register regression (2026-07-05) — a register that LOADS a nonzero
    // value from a free input `ld` (`reg_next = ld ? 10 : reg`). Two shapes that
    // MUST decide identically:
    //   (A) the state line carries the symbol directly (`state 2 bit_cnt_q`);
    //   (B) the state line is UNNAMED and the user-visible name survives only on a
    //       `uext _ NID 0 NAME` alias (`state 2` + `uext 2 4 0 bit_cnt_q`) — the
    //       exact shape yosys emits after flatten + async2sync + dffunmap.
    // The bit-blaster names its cells via `collect_symbols` (alias-aware), so both
    // cells are named `bit_cnt_q`. The bug: `next_funcs` was keyed off the RAW
    // state symbol (`state_<nid>` for (B)), so `next_funcs.get(&cell.symbol)` missed
    // and (B)'s register was left with NO next-state function — silently FROZEN at
    // its init value. `EF(bit_cnt_q != 0)` then read `Violated` (a reachable state
    // reported unreachable) for (B) while (A) correctly read `Holds`. From any
    // state, asserting `ld` reaches `bit_cnt_q = 10`, so the sound verdict is
    // `Holds` for BOTH.
    const FROZEN_REG_ATOM_ON_STATE: &str = r#"
1 sort bitvec 1
2 sort bitvec 4
3 input 1 ld
4 state 2 bit_cnt_q
5 const 2 0000
6 const 2 1010
7 ite 2 3 6 4
8 next 2 4 7
"#;
    const FROZEN_REG_ATOM_ON_UEXT_ALIAS: &str = r#"
1 sort bitvec 1
2 sort bitvec 4
3 input 1 ld
4 state 2
5 const 2 0000
6 const 2 1010
7 ite 2 3 6 4
8 next 2 4 7
9 uext 2 4 0 bit_cnt_q
"#;

    #[test]
    fn exact_next_func_binds_to_uext_aliased_register_not_frozen() {
        // The regression: named-state and uext-aliased-state must decide the SAME.
        let ef = crate::mu_calculus::parser::parse("mu Y. ((not (bit_cnt_q == 0)) or <> Y)")
            .expect("EF formula");
        let named = exact_symbolic_verdict(FROZEN_REG_ATOM_ON_STATE, &ef).expect("verdict");
        let aliased = exact_symbolic_verdict(FROZEN_REG_ATOM_ON_UEXT_ALIAS, &ef).expect("verdict");
        assert_eq!(
            named,
            ExactVerdict::Holds,
            "EF(bit_cnt_q != 0) is reachable (assert `ld`), so a named state decides Holds"
        );
        assert_eq!(
            aliased, named,
            "a uext-ALIASED state must decide identically to a named one — not a frozen \
             register (Violated) from a `next_funcs` key that missed the alias resolution"
        );
        // The AF-liveness companion also agrees: with `ld` free, `ld=0` forever holds
        // the loaded value, so `AG AF(bit_cnt_q == 0)` is a real Violated on BOTH.
        let agaf = crate::mu_calculus::parser::parse(
            "nu X. ((mu Y. ((bit_cnt_q == 0) or [] Y)) and [] X)",
        )
        .expect("AGAF formula");
        assert_eq!(
            exact_symbolic_verdict(FROZEN_REG_ATOM_ON_UEXT_ALIAS, &agaf).expect("verdict"),
            exact_symbolic_verdict(FROZEN_REG_ATOM_ON_STATE, &agaf).expect("verdict"),
            "AG AF must also decide identically for named vs uext-aliased state"
        );
    }

    /// mununu#469 — the yosys-slang lift of a PARTIAL register assignment
    /// (`a_q[11:8] <= val`) as it actually reaches the engine. slang models only
    /// the *written* slice as a `state` cell (nid 19, 4-bit), turns the register's
    /// *unwritten* bits into ANONYMOUS free `input`s (nid 17, 8-bit; nid 21, 4-bit),
    /// and aliases the register name `a_q` (`uext … 0 a_q`) to the 16-bit `concat`
    /// that mixes them. A predicate over `a_q` therefore reads free inputs and the
    /// exact fixpoint used to answer a spurious `Holds` for `AG (a_q == 0)` (and
    /// `!o_partsel`) even though `a_q` is reachably non-zero — the exact soundness
    /// bug the consumer's planted-bug canary caught. `b_q`, written in full, lifts to one
    /// faithful state cell and decides correctly.
    ///
    /// This is the post-reset-init + reset-pinned BTOR2 (the shape verify-auto hands
    /// the exact engine), captured verbatim from the `mununu-sva` slang lift so the
    /// regression runs in `make ci` without slang. Expected: `a_q` REFUSED (Err) —
    /// no silent verdict — while `b_q` decides `Violated`.
    const SLANG_PARTSEL_PARTIAL_WRITE: &str = r#"1 sort bitvec 1
2 input 1 clk
3 one 1 rst_n
4 sort bitvec 4
5 input 4 val
6 sort bitvec 16
7 const 6 0000000000000000
8 state 6
9 ite 6 3 8 7
10 redor 1 9
11 output 10 o_concat
12 state 6
13 ite 6 3 12 7
14 redor 1 13
15 output 14 o_lowconcat
16 sort bitvec 8
17 input 16
18 const 4 0000
19 state 4
20 ite 4 3 19 18
21 input 4
22 sort bitvec 12
23 concat 22 20 17
24 concat 6 21 23
25 redor 1 24
26 output 25 o_partsel
27 state 6
28 ite 6 3 27 7
29 redor 1 28
30 output 29 o_plain
31 uext 6 24 0 a_q
32 uext 6 9 0 b_q
33 uext 6 13 0 c_q
34 uext 6 28 0 d_q
35 slice 16 9 7 0
36 concat 22 5 35
37 slice 4 9 15 12
38 concat 6 37 36
39 ite 6 3 38 7
40 next 6 8 39
41 const 22 000000000000
42 concat 6 41 5
43 ite 6 3 42 7
44 next 6 12 43
45 ite 4 3 5 18
46 next 4 19 45
47 ite 6 3 42 7
48 next 6 27 47
49 constd 6 0
50 init 6 8 49
51 constd 6 0
52 init 6 12 51
53 constd 4 0
54 init 4 19 53
55 constd 6 0
56 init 6 27 55
"#;

    #[test]
    fn exact_refuses_partsel_register_over_undriven_inputs() {
        let file = parser::parse(SLANG_PARTSEL_PARTIAL_WRITE).expect("parse");

        // The soundness guard's discriminator: `a_q`'s bound signal reaches an
        // anonymous (undriven-register-bit) input; `b_q` (a faithful state cell)
        // does not. The combinational output `o_partsel` (a function of `a_q`) is
        // caught too; `o_concat` (a function of the faithful `b_q`) is not.
        assert!(
            parser::signal_reaches_anonymous_input(&file, "a_q"),
            "a_q binds to a concat mixing undriven free inputs"
        );
        assert!(
            !parser::signal_reaches_anonymous_input(&file, "b_q"),
            "b_q is a faithful state cell — never flagged"
        );
        assert!(parser::signal_reaches_anonymous_input(&file, "o_partsel"));
        assert!(!parser::signal_reaches_anonymous_input(&file, "o_concat"));

        // The exact engine REFUSES `a_q` (Err) rather than emit the pre-fix spurious
        // `Holds`; it still decides the faithful `b_q` as `Violated` (b_q takes `val`
        // into its middle bits, so it is reachably non-zero).
        let ag_a = crate::mu_calculus::parser::parse("nu X. ((a_q == 0) and [] X)").unwrap();
        let ag_b = crate::mu_calculus::parser::parse("nu X. ((b_q == 0) and [] X)").unwrap();
        assert!(
            exact_symbolic_verdict(SLANG_PARTSEL_PARTIAL_WRITE, &ag_a).is_err(),
            "AG(a_q==0) must be REFUSED, not a silent Holds — the register's bits are \
             partly undriven free inputs in the slang lift"
        );
        assert_eq!(
            exact_symbolic_verdict(SLANG_PARTSEL_PARTIAL_WRITE, &ag_b),
            Ok(ExactVerdict::Violated),
            "AG(b_q==0) is a faithful register that reaches non-zero ⇒ Violated"
        );
    }

    /// mununu#469 COI fix — a PACKED 2-D partial write (`p[idx] <= d`) splits
    /// the register into ANONYMOUS `state` sub-cells with NO free inputs (`p`
    /// aliases a width-2 `concat` of two width-1 anonymous states, so the width
    /// filter drops the name off both). The OLD symbol-keyed cone-of-influence
    /// could not keep an un-named cell, so it pinned the sub-cells to their init 0
    /// → `p` frozen at 0 → a spurious `Holds` for `AG (p == 0)`. The NID-indexed
    /// COY ([`crate::adapter::btor2::dep_graph::cone_leaf_nids`]) now KEEPS the
    /// anonymous sub-cells, so `AG (p == 0)` DECIDES `Violated` (`p[0] <= d` makes
    /// it reachably non-zero) — no free input, so the guard does not refuse it.
    /// `q` (a faithful named register) also decides.
    #[test]
    fn exact_decides_packed_split_register_via_nid_cone() {
        // p = concat(anon-state-5, anon-state-6); alias `uext 4 7 0 p` is width 2,
        // states are width 1 → width filter drops `p` off them → both anonymous.
        // p[0] (state 5) <= d (a named input), p[1] (state 6) <= 0; both init 0.
        // `q` (state 14) is a faithful named 1-bit register that toggles.
        const PACKED_SPLIT: &str = "1 sort bitvec 1
2 one 1 rst_n
3 input 1 d
4 sort bitvec 2
5 state 1
6 state 1
7 concat 4 5 6
8 uext 4 7 0 p
9 zero 1
10 next 1 5 3
11 next 1 6 9
12 init 1 5 9
13 init 1 6 9
14 state 1 q
15 not 1 14
16 next 1 14 15
17 init 1 14 9
";
        let file = parser::parse(PACKED_SPLIT).expect("parse");
        // `p` reaches anonymous split sub-registers but NO free input — the
        // input-only guard does not fire, so the property is DECIDED, not refused.
        assert!(
            !parser::signal_reaches_anonymous_input(&file, "p"),
            "an anonymous-state split (no free input) is kept by the COI, not refused"
        );
        assert!(!parser::signal_reaches_anonymous_input(&file, "q"));
        // Exact DECIDES `AG(p==0)` = Violated: the NID cone keeps the anonymous
        // sub-cells, so `p[0] <= d` (d free) reaches a non-zero `p`.
        let ag_p = crate::mu_calculus::parser::parse("nu X. ((p == 0) and [] X)").unwrap();
        let ef_q = crate::mu_calculus::parser::parse("mu Y. ((q == 1) or <> Y)").unwrap();
        assert_eq!(
            exact_symbolic_verdict(PACKED_SPLIT, &ag_p),
            Ok(ExactVerdict::Violated),
            "AG(p==0) must now DECIDE Violated — the NID cone keeps the anonymous \
             split sub-cells instead of freezing them"
        );
        assert_eq!(
            exact_symbolic_verdict(PACKED_SPLIT, &ef_q),
            Ok(ExactVerdict::Holds),
            "EF(q==1) on the faithful named register also decides"
        );
    }

    /// A binary constant WIDER than 128 bits (out of the property cone) must not fail the exact
    /// MC — it is built per-bit from the string, not parsed to u128. `wide` is a 130-bit const
    /// register the FSM never reads; the property is over the 1-bit `fsm`. Regression for the
    /// keymgr_ctrl "bad binary literal" Skip (256-bit key-state constants).
    /// mununu#577 PROBE 4 — add an ARRAY state, the one structural feature left.
    ///
    /// Probes 1-3 all answered correctly. The real dump's remaining difference is two
    /// array-sorted `state` cells (a memory), which is exactly what `BtorSts::leaf_cells` refuses
    /// with *"state has non-bitvec sort"*. If the engine's own cone/leaf handling degrades in the
    /// presence of an array it cannot describe, the counter's bound is evaluated against something
    /// other than the counter — and the AG/EF pair comes apart.
    #[test]
    fn probe_577_array_bearing_model_ag_and_ef_must_agree() {
        // The probe-2 bounded counter (drop_q ∈ {0,1}) plus an untouched memory.
        const WITH_ARRAY: &str = "\
1 sort bitvec 1
2 sort bitvec 10
3 state 1 st_q
4 state 2 drop_q
5 input 1 start
6 zero 1
7 zero 2
8 init 1 3 6
9 init 2 4 7
10 one 2
11 add 2 4 10
12 not 1 3
13 and 1 12 5
14 next 1 3 13
15 ite 2 5 7 4
16 ite 2 3 11 15
17 next 2 4 16
18 sort bitvec 8
19 sort array 2 18
20 state 19 mem
";
        let v = |f: &str| {
            let formula = crate::mu_calculus::parser::parse(f).expect("parses");
            exact_symbolic_verdict(WITH_ARRAY, &formula)
        };
        let ag1 = v("nu X. ((drop_q <= 1) && [] X)");
        let ef2 = v("mu Z. ((drop_q == 2) || <> Z)");
        eprintln!("[577-4] AG(<=1) {ag1:?}");
        eprintln!("[577-4] EF(==2) {ef2:?}");

        let contradictory =
            matches!(ag1, Ok(ExactVerdict::Violated)) && matches!(ef2, Ok(ExactVerdict::Violated));
        assert!(
            !contradictory,
            "mununu#577 REPRODUCED via an ARRAY state: AG(drop_q<=1)={ag1:?} and \
             EF(drop_q==2)={ef2:?} are mutually contradictory on a counter bounded at 1. The \
             array is untouched by the property — its mere presence must not change the verdict."
        );
    }

    /// mununu#577 PROBE 3 — the ALIAS shape, which is what the real lift emits.
    ///
    /// Probe 2 got the right answers, and the only structural difference from the real dump is
    /// WHERE the register's name lives. yosys-slang emits the counter as an UNNAMED `state` and
    /// puts the user name on a `uext` alias over the register's **next-value mux**:
    ///
    /// ```text
    /// 23  state 21                 <- the register, unnamed
    /// 24  ite 21 9 23 22           <- its next-value mux
    /// 158 uext 21 24 0 drop_q      <- the NAME, on the MUX
    /// ```
    ///
    /// So an atom over `drop_q` reaches the state only by tracing mux → state. If one evaluation
    /// path takes the alias at face value (the mux = the NEXT value) while another resolves
    /// through to the state (the CURRENT value), the two disagree — which is exactly the reported
    /// symptom.
    #[test]
    fn probe_577_aliased_counter_ag_and_ef_must_agree() {
        // Same bounded counter as probe 2 (drop_q only ever 0 or 1), but the register is UNNAMED
        // and the name rides a `uext` over the next-value mux, as the real lift does.
        const ALIASED: &str = "\
1 sort bitvec 1
2 sort bitvec 10
3 state 1 st_q
4 state 2
5 input 1 start
6 zero 1
7 zero 2
8 init 1 3 6
9 init 2 4 7
10 one 2
11 add 2 4 10
12 not 1 3
13 and 1 12 5
14 next 1 3 13
15 ite 2 5 7 4
16 ite 2 3 11 15
17 next 2 4 16
18 uext 2 16 0 drop_q
";
        let v = |f: &str| {
            let formula = crate::mu_calculus::parser::parse(f).expect("parses");
            exact_symbolic_verdict(ALIASED, &formula)
        };
        let ag1 = v("nu X. ((drop_q <= 1) && [] X)");
        let ef2 = v("mu Z. ((drop_q == 2) || <> Z)");
        eprintln!("[577-3] AG(<=1) {ag1:?}");
        eprintln!("[577-3] EF(==2) {ef2:?}");

        let contradictory =
            matches!(ag1, Ok(ExactVerdict::Violated)) && matches!(ef2, Ok(ExactVerdict::Violated));
        assert!(
            !contradictory,
            "mununu#577 REPRODUCED at the unit tier via the ALIAS shape: AG(drop_q<=1)={ag1:?} \
             says some reachable state exceeds 1, while EF(drop_q==2)={ef2:?} says 2 is \
             unreachable. On a counter bounded at 1 both cannot hold."
        );
    }

    /// mununu#577 PROBE 2 — the design's ACTUAL shape: a counter that clears before it can
    /// reach 2.
    ///
    /// The issue reasons from "the only non-reset write is `+1`", and that is not what the RTL
    /// does. `sprite_eval.sv` also clears `drop_q` on every line start (`S_IDLE: if (start)`),
    /// and the increment at :584 sets `st_q <= S_IDLE` in the SAME cycle — so the counter can
    /// increment at most once per line and is cleared before it can go again. **`drop_q` only
    /// ever holds 0 or 1.**
    ///
    /// That inverts which verdict is wrong. `EF(drop_q == 2)` VIOLATED is CORRECT; the spurious
    /// one is `AG(drop_q <= 1)`, which must HOLD.
    #[test]
    fn probe_577_bounded_counter_ag_must_hold() {
        // st_q: 0 = IDLE, 1 = BUSY.   drop_q' = BUSY ? drop_q+1 : (start ? 0 : drop_q)
        // st_q' = IDLE && start.  So the walk is IDLE -(start)-> BUSY -> IDLE, incrementing once,
        // and any restart clears. Reachable drop_q is exactly {0, 1}.
        const BOUNDED: &str = "\
1 sort bitvec 1
2 sort bitvec 10
3 state 1 st_q
4 state 2 drop_q
5 input 1 start
6 zero 1
7 zero 2
8 init 1 3 6
9 init 2 4 7
10 one 2
11 add 2 4 10
12 not 1 3
13 and 1 12 5
14 next 1 3 13
15 ite 2 5 7 4
16 ite 2 3 11 15
17 next 2 4 16
";
        let v = |f: &str| {
            let formula = crate::mu_calculus::parser::parse(f).expect("parses");
            exact_symbolic_verdict(BOUNDED, &formula)
        };
        let ef1 = v("mu Z. ((drop_q == 1) || <> Z)");
        let ef2 = v("mu Z. ((drop_q == 2) || <> Z)");
        let ag1 = v("nu X. ((drop_q <= 1) && [] X)");
        eprintln!("[577-2] EF(==1) {ef1:?}   (want Holds)");
        eprintln!("[577-2] EF(==2) {ef2:?}   (want Violated — 2 is genuinely unreachable)");
        eprintln!("[577-2] AG(<=1) {ag1:?}   (want Holds — the bound is real)");

        assert!(
            matches!(ef2, Ok(ExactVerdict::Violated)),
            "2 is unreachable on this shape: {ef2:?}"
        );
        assert_eq!(
            ag1,
            Ok(ExactVerdict::Holds),
            "mununu#577 REPRODUCED: the counter is bounded by 1 and AG(drop_q <= 1) must HOLD"
        );
    }

    /// mununu#577 PROBE — the minimal shape of the reported contradiction.
    ///
    /// A 10-bit `drop_q`, init 0, whose ONLY write is `+1`. Then `EF(drop_q == 2)` and
    /// `AG(drop_q <= 1)` cannot both be VIOLATED: the first says 2 is unreachable, the second says
    /// some reachable state has `drop_q >= 2`, and with a `+1`-only counter any value >= 3 must
    /// pass through 2.
    ///
    /// Run first at the CHEAP tier (no consumer sources, no slang, no container) per CLAUDE.md §14:
    /// if the contradiction is in the exact fixpoint itself, this finds it in milliseconds; if it
    /// does not reproduce, the mechanism needs the real design and THAT is the finding.
    #[test]
    fn probe_577_counter_ef_and_ag_must_agree() {
        const COUNTER10: &str = "\
1 sort bitvec 10
2 zero 1
3 state 1 drop_q
4 init 1 3 2
5 one 1
6 add 1 3 5
7 next 1 3 6
";
        let v = |f: &str| {
            let formula = crate::mu_calculus::parser::parse(f).expect("parses");
            exact_symbolic_verdict(COUNTER10, &formula)
        };

        let ef0 = v("mu Z. ((drop_q == 0) || <> Z)");
        let ef1 = v("mu Z. ((drop_q == 1) || <> Z)");
        let ef2 = v("mu Z. ((drop_q == 2) || <> Z)");
        let ag0 = v("nu X. ((drop_q <= 0) && [] X)");
        let ag1 = v("nu X. ((drop_q <= 1) && [] X)");
        let agmax = v("nu X. ((drop_q <= 1023) && [] X)");
        eprintln!("[577] EF(==0)   {ef0:?}");
        eprintln!("[577] EF(==1)   {ef1:?}");
        eprintln!("[577] EF(==2)   {ef2:?}");
        eprintln!("[577] AG(<=0)   {ag0:?}");
        eprintln!("[577] AG(<=1)   {ag1:?}");
        eprintln!("[577] AG(<=1023) {agmax:?}");

        // THE CONTRADICTION: these two cannot both be Violated.
        let both_violated =
            matches!(ef2, Ok(ExactVerdict::Violated)) && matches!(ag1, Ok(ExactVerdict::Violated));
        assert!(
            !both_violated,
            "mununu#577 reproduced at the unit tier: EF(drop_q==2)={ef2:?} and \
             AG(drop_q<=1)={ag1:?} are mutually contradictory on a +1-only counter"
        );
    }

    #[test]
    fn exact_verdict_tolerates_over_128_bit_binary_constant() {
        // 130-bit `wide` const held in a register out of the `fsm` cone; `fsm` toggles 0↔1.
        let bits130 = "1".to_string() + &"0".repeat(129); // 130-char MSB-first binary literal
        let btor2 = format!(
            "1 sort bitvec 1\n2 sort bitvec 130\n3 const 2 {bits130}\n4 state 1 fsm\n5 state 2 wide\n\
             6 not 1 4\n7 next 1 4 6\n8 next 2 5 3\n9 zero 1\n10 init 1 4 9\n11 init 2 5 3\n"
        );
        let formula = crate::mu_calculus::parser::parse("mu Y. ((fsm == 1) or <> Y)")
            .expect("EF formula parses");
        // Must DECIDE (not error on the 130-bit const): fsm reaches 1 ⇒ EF(fsm==1) holds.
        assert_eq!(
            exact_symbolic_verdict(&btor2, &formula),
            Ok(ExactVerdict::Holds),
            "a > 128-bit out-of-cone binary constant must not fail the exact MC"
        );
    }

    /// `exact_bad_reachable` — a reachable `bad` (a 3-bit counter reaches `0b111`) is SAT.
    /// The btor2tools `count2` shape: init 0, `next = s + 1`, `bad = (s == 7)`.
    #[test]
    fn exact_bad_reachable_true_on_reaching_counter() {
        const COUNT2: &str = r#"
1 sort bitvec 3
2 zero 1
3 state 1
4 init 1 3 2
5 one 1
6 add 1 3 5
7 next 1 3 6
8 ones 1
9 sort bitvec 1
10 eq 9 3 8
11 bad 10
"#;
        assert_eq!(
            exact_bad_reachable(COUNT2),
            Ok(true),
            "a 3-bit counter from 0 reaches 0b111 ⇒ bad is reachable (SAT)"
        );
    }

    /// `exact_bad_reachable` — an unreachable `bad` is UNSAT: a register held at 0 can never
    /// equal 1, so `bad = (s == 1)` is unreachable from the reset state.
    #[test]
    fn exact_bad_reachable_false_on_stuck_register() {
        const STUCK: &str = r#"
1 sort bitvec 1
2 zero 1
3 state 1 s
4 init 1 3 2
5 next 1 3 3
6 one 1
7 eq 1 3 6
8 bad 7
"#;
        assert_eq!(
            exact_bad_reachable(STUCK),
            Ok(false),
            "s is held at 0 ⇒ (s == 1) is never reachable (UNSAT / safe)"
        );
    }

    /// `exact_bad_reachable` — the soundness guard: a design with a `constraint` line is
    /// UNDECIDED (Err), never an over-approximate verdict (this engine does not restrict
    /// reachability to constraint-satisfying runs).
    /// `exact_bad_reachable` — a `constraint` over a free input does not block an
    /// already-unreachable `bad`: `s` held at 0, `bad = (s == 1)` is unreachable
    /// regardless, so the modelled-constraint verdict is UNSAT (safe), not a refusal.
    #[test]
    fn exact_bad_reachable_models_constraint_unreachable() {
        const CONSTRAINED: &str = r#"
1 sort bitvec 1
2 zero 1
3 state 1 s
4 init 1 3 2
5 next 1 3 3
6 one 1
7 eq 1 3 6
8 bad 7
9 input 1 c
10 constraint 9
"#;
        assert_eq!(
            exact_bad_reachable(CONSTRAINED),
            Ok(false),
            "constraint over a free input; bad=(s==1) is unreachable ⇒ safe (decided, not refused)"
        );
    }

    /// `exact_bad_reachable` — a `constraint` that FORBIDS the bad state blocks it:
    /// a 3-bit counter reaches `0b111`, but `constraint (s != 7)` makes every
    /// constraint-respecting run avoid `s == 7`, so `bad = (s == 7)` is unreachable
    /// under the assumption (UNSAT). Without constraint modelling this would be SAT.
    #[test]
    fn exact_bad_reachable_constraint_blocks_bad() {
        const BLOCKED: &str = r#"
1 sort bitvec 3
2 zero 1
3 state 1
4 init 1 3 2
5 one 1
6 add 1 3 5
7 next 1 3 6
8 ones 1
9 sort bitvec 1
10 eq 9 3 8
11 bad 10
12 neq 9 3 8
13 constraint 12
"#;
        assert_eq!(
            exact_bad_reachable(BLOCKED),
            Ok(false),
            "constraint (s != 7) forbids the bad state ⇒ bad unreachable under the assumption"
        );
    }

    /// `exact_bad_reachable` — a satisfiable `constraint` over a free input does NOT
    /// block a reachable `bad`: the input can be chosen to satisfy the constraint at
    /// every step, so the 3-bit counter still reaches `0b111` (SAT).
    #[test]
    fn exact_bad_reachable_constraint_satisfiable_still_reachable() {
        const SAT: &str = r#"
1 sort bitvec 3
2 zero 1
3 state 1
4 init 1 3 2
5 one 1
6 add 1 3 5
7 next 1 3 6
8 ones 1
9 sort bitvec 1
10 eq 9 3 8
11 bad 10
12 input 9 c
13 constraint 12
"#;
        assert_eq!(
            exact_bad_reachable(SAT),
            Ok(true),
            "constraint (free input c) is satisfiable with c=1 every step ⇒ bad still reachable"
        );
    }

    /// mununu#498 (sibling) — a design with UNINITIALISED (free-init) state is now
    /// DECIDED, and decided the way `btormc` decides it.
    ///
    /// `s` is held (`next = s`) with no `init` line, so the BTOR2 format leaves its
    /// initial value free and `s = 1` at cycle 0 is a genuine initial state: `bad`
    /// IS reachable. The engine used to pin `s` to 0, find `bad` unreachable, and
    /// then have to ABSTAIN to avoid emitting an unsound "safe" (this test formerly
    /// asserted the abstention). Modelling the initial set exactly removes both the
    /// wrong answer and the need to refuse.
    #[test]
    fn exact_bad_reachable_decides_free_init_design_like_btormc() {
        const FREE_INIT: &str = r#"
1 sort bitvec 1
2 state 1 s
3 next 1 2 2
4 one 1
5 eq 1 2 4
6 bad 5
"#;
        assert_eq!(
            exact_bad_reachable(FREE_INIT),
            Ok(true),
            "`s` is free at cycle 0, so `bad = (s == 1)` is reachable — the verdict btormc \
             gives, and one the pin-to-zero model could not reach"
        );
    }

    /// mununu#498 (sibling), against the third-party oracle case. `btor2tools`'
    /// `noninitstate.btor2` exists precisely to test free-init semantics: `state0`
    /// and `state1` carry no `init`, and a `constraint` forces them DIFFERENT in the
    /// first step, so `bad = (state0 == state1)` is reachable — `btormc` returns
    /// `sat`.
    ///
    /// Pinning both to 0 made them EQUAL at step 0, which contradicts that
    /// constraint; the exact engine could not see the real initial states and had to
    /// abstain, leaving `btormc` / Pono / SPACER to carry the portfolio. It now
    /// decides, and agrees.
    #[test]
    fn exact_decides_btor2tools_noninitstate_like_btormc() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/btor2/btor2tools_suite/noninitstate.btor2"
        );
        let content = std::fs::read_to_string(path).expect("read noninitstate.btor2");
        assert_eq!(
            exact_bad_reachable(&content),
            Ok(true),
            "btormc reports `sat` on this design; the exact engine must now agree rather \
             than abstain — a differential disagreement here is the mununu#498 sibling \
             under-approximation returning"
        );
    }

    /// D1.7 — the exact engine DEGRADES GRACEFULLY on a design too large to
    /// bit-blast. `BddBitBlaster::build` rejects a design whose register+input
    /// bit count exceeds the effective cap with a clean `Err` — and does so
    /// BEFORE allocating the BDD manager, so there is no OoM / hang. `build` is the
    /// first thing `exact_symbolic_verdict` calls, so the whole exact path returns
    /// `Err` (which `verify_auto`'s exact branch maps to a `Skipped` property, per
    /// `e2e_sysrst`-style graceful degradation). This locks that OoM-safety
    /// guarantee for the exact path as a fast, non-docker regression. The fixture is
    /// 300-bit — over the [`AUTO_CAP_CEILING`] (192) the no-env auto-cap will admit,
    /// so it still degrades. (The 41–192-bit admit path is covered by
    /// `auto_cap_admits_modestly_wide_concrete_cone`.)
    #[test]
    fn d1_7_exact_verdict_over_bit_cap_degrades_gracefully() {
        // One 300-bit register (300 > AUTO_CAP_CEILING = 192), no inputs. The formula is
        // immaterial: the cap fires in `build`, before atom resolution or fixpoint
        // evaluation, so a caller degrades to Skipped rather than OoM.
        const WIDE_BTOR2: &str = r#"
1 sort bitvec 300
2 sort bitvec 1
3 state 1 wide
4 one 1
5 add 1 3 4
6 next 1 3 5
"#;
        let formula = crate::mu_calculus::parser::parse("(wide == 0)").expect("formula parses");
        let err = exact_symbolic_verdict(WIDE_BTOR2, &formula)
            .expect_err("300-bit design exceeds the auto-cap ceiling (192) → clean Err");
        assert!(
            err.contains("register+input bits") && err.contains("300"),
            "the error must name the bit count + cap so a caller can degrade to \
             Skipped; got: {err}"
        );
        // #467 — the abstention names WHICH budget was hit and the KNOB to raise, so
        // a consumer acts without blind trial-and-error across the three budgets.
        assert!(
            err.contains("BIT CAP") && err.contains("MUNUNU_BDD_MAX_BITS"),
            "the abstention must name the budget (BIT CAP) + its knob \
             (MUNUNU_BDD_MAX_BITS); got: {err}"
        );
    }

    /// Auto-cap-management (verification-execution-planner Phase 4.6) — with NO explicit
    /// `MUNUNU_BDD_MAX_BITS`, a concrete cone that modestly exceeds the conservative 40-bit
    /// default is admitted up to [`AUTO_CAP_CEILING`] (192), so exact decides the CONCRETE model
    /// directly instead of Skipping. Locks (a) the pure `default_cap_for_cone` thresholds and
    /// (b) that a 48-bit concrete cone — which the old 40-bit default rejected (see `d1_7`,
    /// which used exactly this width before the ceiling shipped) — now DECIDES. No env mutation:
    /// the positive case relies on the default (env-unset) path; if `MUNUNU_BDD_MAX_BITS` is set
    /// in the environment the assertion is skipped rather than falsely failing.
    #[test]
    fn auto_cap_admits_modestly_wide_concrete_cone() {
        // Pure threshold math (no env, no BDD): the default floor is never lowered; a 41–192-bit
        // cone raises the cap to fit; a > 192-bit cone is clamped to the ceiling (⇒ Err upstream).
        assert_eq!(default_cap_for_cone(8), 40, "≤ floor ⇒ the 40-bit floor");
        assert_eq!(default_cap_for_cone(40), 40, "exactly the floor");
        assert_eq!(
            default_cap_for_cone(48),
            48,
            "41–192 ⇒ raised to fit the cone"
        );
        assert_eq!(
            default_cap_for_cone(173),
            173,
            "i2c's control cone ⇒ admitted (P2.5-A)"
        );
        assert_eq!(default_cap_for_cone(192), 192, "exactly the ceiling");
        assert_eq!(
            default_cap_for_cone(300),
            192,
            "> ceiling ⇒ clamped (build then Errs). NB the cap is NOT the tractability gate — a \
             deep counter (twocount32, 65-bit cone < i2c's 173) is admitted and bounded by the \
             wall-clock deadline, not the cap; see AUTO_CAP_CEILING + ExactModel::deadline",
        );

        // End-to-end: a 48-bit counter cone the old default Skipped now bit-blasts and decides.
        // `wide` inits to 0 and increments, so `(wide == 0)` holds in the initial state — a
        // definite verdict only reachable if the cone was admitted (not Skipped).
        if std::env::var_os("MUNUNU_BDD_MAX_BITS").is_some() {
            return; // an explicit cap overrides the auto-raise; don't assert against it
        }
        const CONE48: &str = r#"
1 sort bitvec 48
2 sort bitvec 1
3 state 1 wide
4 zero 1
5 init 1 3 4
6 one 1
7 add 1 3 6
8 next 1 3 7
"#;
        let formula = crate::mu_calculus::parser::parse("(wide == 0)").expect("formula parses");
        assert_eq!(
            exact_symbolic_verdict(CONE48, &formula),
            Ok(ExactVerdict::Holds),
            "a 48-bit concrete cone (> the 40-bit floor, ≤ the 64-bit ceiling) must be \
             admitted by the auto-cap and decided, not Skipped"
        );
    }

    /// Safety machinery (node-budget guard + `catch_unwind`) — at the DEFAULT cap, a 40-bit
    /// multiplier (`p' = x * y`, 20-bit inputs) has an exponential BDD that overflows the 2M
    /// arena during `eval_op`. The engine must degrade to a clean `Err` (→ Skipped), NEVER
    /// OoM-panic. Asserts only that a `Result` comes back — the value (Err on overflow, or Ok
    /// if it happens to fit) is immaterial; the point is no panic escapes. No env mutation.
    /// mununu#498 — a BTOR2 `state` with NO `next` line is a FREE variable at
    /// every step (the format's free variable; Yosys emits exactly this for
    /// `$anyseq`, which is what `cutpoint` leaves behind). It must NOT be modelled
    /// as a held register: doing so pins it to its absent-therefore-zero init and
    /// freezes it, turning a cut point's documented OVER-approximation into an
    /// UNDER-approximation.
    ///
    /// FSM: `st` leaves 0 only when the freed net `f` is 1.
    ///   - `f` free  ⇒ `EF (st == 1)` HOLDS and `AG (st == 0)` VIOLATED.
    ///   - `f` frozen at 0 (the bug) ⇒ exactly the opposite, both wrong.
    ///
    /// Both directions are asserted: the safety direction alone would pass an
    /// implementation that special-cased `AG` (mununu#498 discussion).
    const ANYSEQ_GATE: &str = r#"
1 sort bitvec 1
2 state 1 f
3 state 1 st
4 zero 1
5 one 1
6 ite 1 2 5 3
7 next 1 3 6
8 init 1 3 4
"#;

    /// mununu#1062 — a cut net in the cone of a property ATOM. `accept = in_valid & (!v |
    /// mergeable)` and `v' = accept`, so "an accepted beat is presented next cycle" holds for
    /// every value of the cut net `mergeable` (a state with no `next`). The atom-cone walk used
    /// to stop at the cut net as at a register: it was neither sampled with the inputs nor
    /// refused, the atom read one value of it and the transition another, and the engine
    /// reported VIOLATED where k-induction, btormc and rIC3 prove the property.
    #[test]
    fn x1062_a_cut_net_in_an_atoms_cone_does_not_decouple_the_atom_from_the_step() {
        const CUT_IN_ATOM_CONE: &str = "1 sort bitvec 1\n2 input 1 in_valid\n\
3 state 1 mergeable\n4 state 1 v\n5 zero 1\n6 init 1 4 5\n7 not 1 4\n8 or 1 7 3\n\
9 and 1 2 8\n10 output 9 accept\n11 next 1 4 9\n";
        let presented =
            crate::mu_calculus::parser::parse("nu Y.(((accept == 0) || [] (v == 1)) && [] Y)")
                .expect("parse");
        assert_eq!(
            exact_symbolic_verdict(CUT_IN_ATOM_CONE, &presented),
            Ok(ExactVerdict::Holds),
            "v' = accept whatever the cut net is"
        );
        // And the cut net is still free: `v` can be both set and left clear.
        let never_set =
            crate::mu_calculus::parser::parse("nu Y.((v == 0) && [] Y)").expect("parse");
        assert_eq!(
            exact_symbolic_verdict(CUT_IN_ATOM_CONE, &never_set),
            Ok(ExactVerdict::Violated)
        );
    }

    /// mununu#1086 — REPRODUCER: the same cut net with NO symbol (`3 state 1`). Nothing names
    /// it, so the #1062 lift skipped it and the atom-cone walk never saw it: the exact engine
    /// read one value of the cell in `accept` and another in the step `v' = accept`, and the
    /// property "an accepted beat is presented next cycle" — true for every value of the cell —
    /// read VIOLATED. Now the cell is sampled once per step under its synthesized name
    /// `state_3`, and the property HOLDS; the control shows the cell is still free.
    #[test]
    fn x1086_an_anonymous_cut_net_in_an_atoms_cone_does_not_decouple_the_atom_from_the_step() {
        const ANONYMOUS_CUT: &str = "1 sort bitvec 1\n2 input 1 in_valid\n3 state 1\n\
4 state 1 v\n5 zero 1\n6 init 1 4 5\n7 not 1 4\n8 or 1 7 3\n9 and 1 2 8\n10 output 9 accept\n\
11 next 1 4 9\n";
        let presented =
            crate::mu_calculus::parser::parse("nu Y.(((accept == 0) || [] (v == 1)) && [] Y)")
                .expect("parse");
        assert_eq!(
            exact_symbolic_verdict(ANONYMOUS_CUT, &presented),
            Ok(ExactVerdict::Holds),
            "v' = accept whatever the anonymous cut net is"
        );
        let never_set =
            crate::mu_calculus::parser::parse("nu Y.((v == 0) && [] Y)").expect("parse");
        assert_eq!(
            exact_symbolic_verdict(ANONYMOUS_CUT, &never_set),
            Ok(ExactVerdict::Violated),
            "the anonymous cut net is still free: `v` can be set"
        );
    }

    /// mununu#1121 (U2.2) — an exact-engine abstention names the other engines by the verbs
    /// that reach them. "or use `--engine explicit`" was a flag of another verb for the `btor2
    /// verify` and `sv verify-*` readers; the SAT members run beside this engine there.
    #[test]
    fn x1121_an_exact_abstention_names_the_other_engines_by_the_verbs_that_take_them() {
        let text = oom::<(), ()>(Err(())).expect_err("an arena exhaustion is an abstention");
        assert!(
            text.contains("MUNUNU_BDD_ARENA_NODES"),
            "the knob first: {text}"
        );
        assert!(
            text.contains("`--engine cube` on `btor2 verify`")
                && text.contains("`--engine explicit` on `sv verify-auto`"),
            "each flag with the verbs that take it: {text}"
        );
        assert!(
            text.contains("BMC, k-induction, IC3") && text.contains("one member's abstention"),
            "the SAT members and what this abstention is to the row: {text}"
        );
        assert!(
            !text.ends_with("use `--engine explicit`"),
            "no bare flag of another verb: {text}"
        );
    }

    /// mununu#1121 (U2.3) — the input-atom refusal names the cause the run can change: with
    /// inputs-in-the-state opted out, the opt-out itself. The antecedent shadow register the
    /// old text offered was retired by mununu#677 and could not be followed.
    #[test]
    fn x1121_the_input_atom_refusal_names_the_opt_out_that_caused_it() {
        const ANONYMOUS_CUT: &str = "1 sort bitvec 1\n2 input 1 in_valid\n3 state 1\n\
4 state 1 v\n5 zero 1\n6 init 1 4 5\n7 not 1 4\n8 or 1 7 3\n9 and 1 2 8\n10 output 9 accept\n\
11 next 1 4 9\n";
        let presented =
            crate::mu_calculus::parser::parse("nu Y.(((accept == 0) || [] (v == 1)) && [] Y)")
                .expect("parse");
        let err = exact_symbolic_verdict_with_options(
            ANONYMOUS_CUT,
            &presented,
            &ExactSymbolicOptions {
                input_state_enabled: false,
                ..Default::default()
            },
        )
        .expect_err("opted out, the atom over the input is refused");
        assert!(
            err.contains("drop `--no-input-state`") && err.contains("`input_state: false`"),
            "the opt-out is the remedy, on both surfaces: {err}"
        );
        assert!(
            !err.contains("shadow register"),
            "a retired mechanism: {err}"
        );
    }

    /// mununu#1121 (U2.3) — the seam: the three causes and their remedies.
    #[test]
    fn x1121_the_input_atom_remedy_follows_the_cause() {
        let opted_out = input_atom_remedy(true, false);
        assert!(opted_out.contains("`--no-input-state`"), "{opted_out}");
        let game = input_atom_remedy(false, true);
        assert!(
            game.contains("controllable input") && game.contains("register the input drives"),
            "{game}"
        );
        let defect = input_atom_remedy(false, false);
        assert!(
            defect.contains("mununu defect") && defect.contains("please report"),
            "{defect}"
        );
        for r in [&opted_out, &game, &defect] {
            assert!(!r.contains("shadow"), "{r}");
        }
    }

    /// mununu#1086 — with inputs-in-the-state OFF the anonymous cut net cannot be sampled, so an
    /// atom whose cone reaches it is REFUSED like one reaching a named cut (the #476 guard), and
    /// the refusal names the cell by its synthesized name and says what it is.
    #[test]
    fn x1086_with_inputs_in_the_state_off_an_atom_reaching_an_anonymous_cut_net_is_refused() {
        const ANONYMOUS_CUT: &str = "1 sort bitvec 1\n2 input 1 in_valid\n3 state 1\n\
4 state 1 v\n5 zero 1\n6 init 1 4 5\n7 not 1 4\n8 or 1 7 3\n9 and 1 2 8\n10 output 9 accept\n\
11 next 1 4 9\n";
        let presented =
            crate::mu_calculus::parser::parse("nu Y.(((accept == 0) || [] (v == 1)) && [] Y)")
                .expect("parse");
        let err = exact_symbolic_verdict_with_options(
            ANONYMOUS_CUT,
            &presented,
            &ExactSymbolicOptions {
                input_state_enabled: false,
                ..Default::default()
            },
        )
        .expect_err("opted out, the atom reaching the anonymous cut net is refused");
        assert!(
            err.contains("combinationally driven by primary input(s)")
                && err.contains("`state_3`")
                && err.contains("symbol-less state cell with no `next`"),
            "{err}"
        );
        assert_eq!(abstention_kind(&err), AbstentionKind::RefusedInputAtom);
    }

    /// mununu#1086 — a design that already names another cell `state_3` cannot sample the
    /// anonymous cut net under that name; the atom reaching it is then REFUSED, naming the
    /// collision — never read once in the atom and again in the step.
    #[test]
    fn x1086_a_name_collision_refuses_the_atom_instead_of_reading_the_cell_per_step() {
        const COLLISION: &str = "1 sort bitvec 1\n2 input 1 state_3\n3 state 1\n\
4 state 1 v\n5 zero 1\n6 init 1 4 5\n7 not 1 4\n8 or 1 7 3\n9 and 1 2 8\n10 output 9 accept\n\
11 next 1 4 9\n";
        let presented =
            crate::mu_calculus::parser::parse("nu Y.(((accept == 0) || [] (v == 1)) && [] Y)")
                .expect("parse");
        let err = exact_symbolic_verdict(COLLISION, &presented)
            .expect_err("the unsampleable anonymous cut net refuses the atom");
        assert!(
            err.contains("not sampled: the design names another cell `state_3`"),
            "{err}"
        );
        assert_eq!(abstention_kind(&err), AbstentionKind::RefusedInputAtom);
    }

    #[test]
    fn state_without_next_is_free_each_step_not_a_held_register() {
        // `f` has no `next` line ⇒ free. `st` starts 0 and becomes 1 whenever f=1.
        let reach = crate::mu_calculus::parser::parse("mu Z.((st == 1) || <> Z)").expect("parse");
        assert_eq!(
            exact_symbolic_verdict(ANYSEQ_GATE, &reach).expect("verdict"),
            ExactVerdict::Holds,
            "a state with no `next` is FREE, so the gated transition is reachable; \
             modelling it as a register frozen at its zero init makes this VIOLATED \
             — the mununu#498 under-approximation"
        );
    }

    #[test]
    fn state_without_next_does_not_freeze_a_safety_property_into_holding() {
        // The same bug seen from the safety side: with `f` frozen at 0 the FSM never
        // leaves 0 and `AG (st == 0)` wrongly HOLDS.
        let ag = crate::mu_calculus::parser::parse("nu Y.((st == 0) && [] Y)").expect("parse");
        assert_eq!(
            exact_symbolic_verdict(ANYSEQ_GATE, &ag).expect("verdict"),
            ExactVerdict::Violated,
            "`st` can leave 0 because the no-`next` state is free; a HOLDS here is the \
             mununu#498 unsound direction — a safety property passing on a model that \
             cannot move"
        );
    }

    #[test]
    fn anyconst_shaped_state_with_self_next_stays_classified_as_a_register() {
        // `$anyconst` is a DIFFERENT cell from `$anyseq` and must NOT be swept up by
        // the mununu#498 fix: Yosys emits it as `next(k) = k`, so it HAS a next line
        // and stays a state (held). Guards against the fix over-reaching into "every
        // uninitialised state is free".
        //
        // Asserted at the CLASSIFICATION seam rather than through a verdict, on
        // purpose: a verdict here would also depend on the SEPARATE `no init ⇒ pinned
        // to zero` rule, which makes an `$anyconst` a constant ZERO rather than an
        // arbitrary constant. That is its own soundness question with its own blast
        // radius (RTL registers are legitimately pinned to their reset value), it is
        // NOT fixed here, and entangling it would make this test assert something the
        // fix does not claim.
        const ANYCONST_GATE: &str = r#"
1 sort bitvec 1
2 state 1 k
3 next 1 2 2
4 state 1 st
5 zero 1
6 one 1
7 ite 1 2 6 4
8 next 1 4 7
9 init 1 4 5
"#;
        let file = crate::adapter::btor2::parser::parse(ANYCONST_GATE).expect("parse");
        let sts = crate::adapter::sts_ir::BtorSts::new(&file);
        let cells = sts.leaf_cells().expect("leaf cells");
        let by_name = |n: &str| cells.iter().find(|c| c.name == n).expect("cell").is_state;
        assert!(
            by_name("k"),
            "an `$anyconst`-shaped state (next = itself) stays a REGISTER"
        );
        assert!(by_name("st"), "a normal register stays a register");
    }

    #[test]
    fn anyseq_shaped_state_without_next_is_classified_as_an_input() {
        // The other side of the same seam: `f` has no `next`, so it must classify as
        // an INPUT (free each step, quantifiable) rather than a register.
        let file = crate::adapter::btor2::parser::parse(ANYSEQ_GATE).expect("parse");
        let sts = crate::adapter::sts_ir::BtorSts::new(&file);
        let cells = sts.leaf_cells().expect("leaf cells");
        let by_name = |n: &str| cells.iter().find(|c| c.name == n).expect("cell").is_state;
        assert!(
            !by_name("f"),
            "a state with no `next` is a FREE variable and must classify as an input"
        );
        assert!(by_name("st"), "the real register is unaffected");
        // And the seam's two views agree with the classification.
        use crate::adapter::sts_ir::SymbolicTransitionSystem;
        let inputs: Vec<String> = sts.input_vars().into_iter().map(|v| v.name).collect();
        let states: Vec<String> = sts.state_vars().into_iter().map(|v| v.name).collect();
        assert!(
            inputs.contains(&"f".to_string()),
            "f in input_vars: {inputs:?}"
        );
        assert!(
            states.contains(&"st".to_string()),
            "st in state_vars: {states:?}"
        );
        assert!(
            !states.contains(&"f".to_string()),
            "f must NOT be in state_vars"
        );
    }

    #[test]
    fn wide_multiplier_bails_gracefully_never_panics() {
        const MUL40: &str = r#"
1 sort bitvec 20
2 sort bitvec 40
3 input 1 x
4 input 1 y
5 uext 2 3 20
6 uext 2 4 20
7 mul 2 5 6
8 state 2 p
9 next 2 8 7
10 zero 2
11 init 2 8 10
"#;
        let formula = crate::mu_calculus::parser::parse("(p == 0)").expect("formula");
        // Must return a Result (Ok or Err) without panicking — `catch_unwind` converts any
        // arena overflow into an Err. A panic here fails the test, which is the guarantee.
        let _ = exact_symbolic_verdict(MUL40, &formula);
    }

    /// Regression for the `sv check-fsm` SIGABRT on wide RTL (uart/i2c_slave, 2026-07-30): the
    /// FSM-scan reachability member (`fsm_encoding_scan` → `decide_reach_portfolio` →
    /// [`exact_bad_reachable`]) bit-blasts the design's transition relation, and a wide op could
    /// exhaust the BDD arena in a SINGLE apply — before the between-op node-budget guard. OxiDD then
    /// returned `OutOfMemory`, the `.unwrap()` PANICKED, and unwinding dropped the exhausted manager,
    /// which ABORTED the process (SIGABRT) — uncatchable by `catch_unwind`, so the whole scan
    /// crashed. The fix (per-bit budget guard + `Err`-propagation in the wide arms, start/end op
    /// guards, and arena headroom above the budget) keeps the arena from ever actually filling, so
    /// this MUST return a Result (Ok/Err) without panicking or aborting. A panic/abort fails the test.
    #[test]
    fn exact_bad_reachable_wide_design_bails_gracefully_never_aborts() {
        const WIDE_MUL_BAD: &str = r#"
1 sort bitvec 20
2 sort bitvec 40
3 sort bitvec 1
4 input 1 x
5 input 1 y
6 uext 2 4 20
7 uext 2 5 20
8 mul 2 6 7
9 state 2 p
10 next 2 9 8
11 zero 2
12 init 2 9 11
13 ones 2
14 eq 3 9 13
15 bad 14
"#;
        let _ = exact_bad_reachable(WIDE_MUL_BAD);
    }

    /// R-F5.6 — cone-of-influence restriction lifts the bit cap when the property's cone is
    /// small even though the FULL design is over the cap. `fsm` (2-bit) cycles 1→2→3→0→…; `wide`
    /// (300-bit) is an out-of-cone counter `fsm` never reads. The full build hits the cap (302 >
    /// the 192-bit auto-cap ceiling), but `exact_symbolic_verdict` restricts to the cone of
    /// `fsm == 0` = {fsm} (pinning `wide` to a constant) and DECIDES `EF (fsm == 0)` = Holds.
    /// `wide` is 300-bit so the full design exceeds the auto-cap ceiling — COI, not the
    /// auto-raise, is what makes this decidable. Locks that (a) COI is wired into the exact path,
    /// and (b) pinning the out-of-cone datapath is verdict-preserving — the whole point of
    /// R-F5.6, as a fast non-docker regression.
    #[test]
    fn rf5_6_coi_lifts_bit_cap_on_out_of_cone_datapath() {
        const FSM_PLUS_WIDE_CTR: &str = r#"
1 sort bitvec 2
2 sort bitvec 300
3 state 1 fsm
4 one 1
5 add 1 3 4
6 next 1 3 5
7 zero 1
8 init 1 3 4
9 state 2 wide
10 one 2
11 add 2 9 10
12 next 2 9 11
"#;
        // The full design is 2 + 300 = 302 bits — over the 192-bit auto-cap ceiling.
        let file = parser::parse(FSM_PLUS_WIDE_CTR).expect("parse");
        let full_err = BddBitBlaster::build(&file).err();
        assert!(
            full_err.as_ref().is_some_and(|e| e.contains("302")),
            "full 302-bit build must still hit the cap; got {full_err:?}",
        );
        // The exact verdict restricts to the {fsm} cone (2 bits), pinning `wide` → decidable.
        // `fsm` inits to 1 and cycles to 0, so `EF (fsm == 0)` holds from the initial state.
        let formula =
            crate::mu_calculus::parser::parse("mu Y. ((fsm == 0) or <> Y)").expect("formula");
        let verdict = exact_symbolic_verdict(FSM_PLUS_WIDE_CTR, &formula)
            .expect("COI restricts to the 2-bit fsm cone ⇒ decidable, not capped");
        assert_eq!(
            verdict,
            ExactVerdict::Holds,
            "fsm cycles to 0 ⇒ EF(fsm==0) holds; the 45-bit out-of-cone `wide` is pinned",
        );
    }

    /// The bit-blasted `Mul` (shift-and-add) over a SYMBOLIC operand (not a constant fold):
    /// `p' = x * 3` on a 4-bit input `x`. `EF (p == 6)` holds (x=2 ⇒ 6 mod 16), so the
    /// multiplier is exercised end-to-end. Locks the `Op::Mul` arm that unblocks the
    /// prim_packer_fifo / prim_fifo_sync drainability properties in the corpus.
    #[test]
    fn mul_bit_blaster_shift_and_add() {
        const MUL_BTOR2: &str = r#"
1 sort bitvec 4
2 input 1 x
3 const 1 0011
4 mul 1 2 3
5 state 1 p
6 next 1 5 4
7 const 1 0000
8 init 1 5 7
"#;
        let formula =
            crate::mu_calculus::parser::parse("mu Y. ((p == 6) or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(MUL_BTOR2, &formula).expect("mul decides"),
            ExactVerdict::Holds,
            "p' = x*3; x=2 ⇒ p==6 reachable ⇒ EF(p==6) holds",
        );
    }

    /// The bit-blasted variable `Srl` barrel shifter: `p' = 12 >> s` over a 4-bit shift input
    /// `s`. `12 >> s ∈ {12,6,3,1,0}`, so `EF(p==3)` holds (s=2) but `EF(p==5)` is VIOLATED (5 is
    /// never reachable) — a precise check of the shift amount/direction/fill. Unblocks the
    /// prim_packer_fifo / prim_fifo_sync drainability cones (which use `Srl`).
    #[test]
    fn srl_bit_blaster_barrel_shift() {
        const SRL_BTOR2: &str = r#"
1 sort bitvec 4
2 const 1 1100
3 input 1 s
4 srl 1 2 3
5 state 1 p
6 next 1 5 4
7 const 1 0000
8 init 1 5 7
"#;
        let reachable =
            crate::mu_calculus::parser::parse("mu Y. ((p == 3) or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(SRL_BTOR2, &reachable).expect("srl decides"),
            ExactVerdict::Holds,
            "12 >> 2 == 3 ⇒ EF(p==3) holds",
        );
        let unreachable =
            crate::mu_calculus::parser::parse("mu Y. ((p == 5) or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(SRL_BTOR2, &unreachable).expect("srl decides"),
            ExactVerdict::Violated,
            "12 >> s is never 5 ⇒ EF(p==5) is violated (validates exact shift semantics)",
        );
    }

    /// The bit-blasted signed `Slt`: `p' = (x <s 0)` over a 4-bit input `x`. `EF(p==1)` holds
    /// because x ∈ {8..15} are NEGATIVE two's-complement (−8..−1) — a verdict an UNSIGNED
    /// comparison would get wrong (x <u 0 is never true ⇒ it would report Violated). Unblocks
    /// prim_fifo_sync (its drainability cone uses `Slt`).
    #[test]
    fn slt_bit_blaster_signed_less_than() {
        const SLT_BTOR2: &str = r#"
1 sort bitvec 1
2 sort bitvec 4
3 input 2 x
4 const 2 0000
5 slt 1 3 4
6 state 1 p
7 next 1 6 5
8 const 1 0
9 init 1 6 8
"#;
        let formula =
            crate::mu_calculus::parser::parse("mu Y. ((p == 1) or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(SLT_BTOR2, &formula).expect("slt decides"),
            ExactVerdict::Holds,
            "x in 8..15 are signed-negative so x <s 0 and EF(p==1) holds (unsigned would fail)",
        );
    }

    /// A predicate binds to a named COMBINATIONAL signal, not just a state register: `o = p + 1`
    /// is a module OUTPUT (no `next` line), and `EF(o == 3)` holds (p reaches 2 ⇒ o = 3). Locks
    /// the `named_signals` binding that unblocks corpus atoms over combinational outputs
    /// (`depth_o`, `gnt_o`) which are not post-synthesis registers.
    #[test]
    fn predicate_binds_combinational_output() {
        const COMB_BTOR2: &str = r#"
1 sort bitvec 4
2 state 1 p
3 one 1
4 add 1 2 3
5 output 4 o
6 next 1 2 4
7 const 1 0000
8 init 1 2 7
"#;
        let formula =
            crate::mu_calculus::parser::parse("mu Y. ((o == 3) or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(COMB_BTOR2, &formula).expect("combinational atom binds"),
            ExactVerdict::Holds,
            "o = p+1 is a combinational output; p reaches 2 ⇒ o==3 ⇒ EF(o==3) holds",
        );
    }

    /// Regression (2026-07-20): a 1-bit combinational-FUNCTION output atom must bind to the
    /// 1-bit signal, NOT the wider driving register. `done = (st == 2)` over a 2-bit `st`
    /// cycling 0→1→2→0 — `done` is a strict one-cycle pulse. The Loose "nearest state in the
    /// cone" resolver rewrote `done` → `st`, so `done == K` was evaluated as `st == K` (2-bit):
    /// `EF (done == 2)` spuriously `Holds` and `AG (done → AX (done == 0))` spuriously
    /// `Violated`, with `done == 0` (`st == 0`) disagreeing with `!(done == 1)` (`st != 1`).
    /// The Strict alias resolver returns `None` for the `==` combinational op, so the atom
    /// binds to the 1-bit `done` (`named_signals`) — the sound verdict.
    #[test]
    fn combinational_output_atom_binds_at_its_own_width() {
        const PULSE_FSM: &str = r#"
1 sort bitvec 1
2 sort bitvec 2
3 state 2 st
4 const 2 10
5 const 2 00
6 one 2
7 add 2 3 6
8 eq 1 3 4
9 ite 2 8 5 7
10 next 2 3 9
11 output 8 done
12 init 2 3 5
"#;
        let parse = |s: &str| crate::mu_calculus::parser::parse(s).expect("formula");
        // `done` is 1-bit: it is NEVER 2 (that value belongs to `st`, the driving register).
        assert_eq!(
            exact_symbolic_verdict(PULSE_FSM, &parse("mu Y. ((done == 2) or <> Y)")).unwrap(),
            ExactVerdict::Violated,
            "1-bit combinational `done`: EF(done==2) must be Violated (was Holds when `done` \
             misresolved to the 2-bit `st`)",
        );
        // `done` ∈ {0,1}: never "neither 0 nor 1".
        assert_eq!(
            exact_symbolic_verdict(
                PULSE_FSM,
                &parse("mu Y. ((not (done == 0) and not (done == 1)) or <> Y)"),
            )
            .unwrap(),
            ExactVerdict::Violated,
            "a 1-bit `done` is always 0 or 1",
        );
        // `done` is a strict one-cycle pulse ⇒ AG(done → AX(done==0)) Holds; and now that
        // `done` binds at 1 bit, the `done==0` and `!(done==1)` encodings agree.
        let pulse_eq0 = "nu Y. ((not (done == 1) or [] (done == 0)) and [] Y)";
        let pulse_ne1 = "nu Y. ((not (done == 1) or [] (not (done == 1))) and [] Y)";
        assert_eq!(
            exact_symbolic_verdict(PULSE_FSM, &parse(pulse_eq0)).unwrap(),
            ExactVerdict::Holds,
            "done pulses one cycle ⇒ AG(done→AX(done==0)) Holds (was spurious Violated)",
        );
        assert_eq!(
            exact_symbolic_verdict(PULSE_FSM, &parse(pulse_ne1)).unwrap(),
            exact_symbolic_verdict(PULSE_FSM, &parse(pulse_eq0)).unwrap(),
            "`done==0` and `!(done==1)` must agree for a 1-bit combinational output",
        );
    }

    /// An atom that PINS a primary input. Since mununu#656 the input is sampled into the state
    /// (`adapter/btor2/input_state.rs`) and the property DECIDES over `(q, clr)`; the refusal —
    /// the engine leaves inputs free/quantified, so a formula pinning one would decouple an
    /// antecedent from its consequent — is the OPT-OUT's behaviour (`input_state_enabled:
    /// false`, the differential switch), and still says which input.
    #[test]
    fn exact_symbolic_refuses_primary_input_atom() {
        // `q' = clr` (a 1-bit latch of the primary input `clr`); the formula's atom pins
        // the input `clr` directly.
        const INPUT_ATOM_BTOR2: &str = r#"
1 sort bitvec 1
2 input 1 clr
3 state 1 q
4 const 1 0
5 init 1 3 4
6 next 1 3 2
"#;
        let formula = crate::mu_calculus::parser::parse("mu Y. (clr or <> Y)").expect("formula");
        assert_eq!(
            exact_symbolic_verdict(INPUT_ATOM_BTOR2, &formula).expect("decides on the product"),
            ExactVerdict::Holds,
            "`EF clr`: the environment can raise `clr` in the very next cycle"
        );
        let err = exact_symbolic_verdict_with_options(
            INPUT_ATOM_BTOR2,
            &formula,
            &ExactSymbolicOptions {
                input_state_enabled: false,
                ..Default::default()
            },
        )
        .expect_err("with inputs-in-the-state off, an atom pinning a primary input is refused");
        assert!(
            err.contains("primary input") && err.contains("clr"),
            "diagnostic should name the offending input `clr`: {err}"
        );
    }

    /// mununu#476 — a NAMED combinational signal whose cone reaches primary inputs
    /// (without crossing a register boundary) is refused **when the formula does not
    /// match the `|=>` shape** (bare `EF`, `AF`, etc.). This preserves soundness for
    /// arbitrary user-authored mu-calc formulas whose semantics are not the SVA `|=>`
    /// obligation. When the formula DOES match `|=>`, shadow-synthesis takes over
    /// and the property decides (see
    /// [`shadow_synth_flips_derived_input_antecedent_to_decided`]).
    ///
    /// Fixture mirrors the consumer's `wb_mem_client`: `mem_rvalid_mine = mem_rvalid && got`
    /// where both `mem_rvalid` and `got` are primary inputs.
    ///
    /// Contrast [`exact_symbolic_refuses_primary_input_atom`] (name IS an input) and
    /// [`predicate_binds_combinational_output`] (combinational of STATE — admitted).
    #[test]
    fn exact_symbolic_refuses_derived_input_atom() {
        // `mem_rvalid_mine = mem_rvalid && got` — a named combinational Output whose
        // cone reaches two primary inputs, no state. `q` is a spare latch so the model
        // has state; the formula never reads it. Uses the `Node::Output` form (matching
        // `predicate_binds_combinational_output` above) rather than an Op inline symbol,
        // because Op-inline symbols are consumed as state aliases by `collect_symbols`.
        const DERIVED_INPUT_BTOR2: &str = r#"
1 sort bitvec 1
2 input 1 mem_rvalid
3 input 1 got
4 state 1 q
5 const 1 0
6 init 1 4 5
7 and 1 2 3
8 output 7 mem_rvalid_mine
9 next 1 4 2
"#;
        let formula =
            crate::mu_calculus::parser::parse("mu Y. (mem_rvalid_mine or <> Y)").expect("formula");
        // mununu#656 — with inputs in the state the atom is a state predicate over
        // `(q, mem_rvalid, got)` and `EF (mem_rvalid & got)` DECIDES: choose both inputs 1.
        assert_eq!(
            exact_symbolic_verdict(DERIVED_INPUT_BTOR2, &formula).expect("decides"),
            ExactVerdict::Holds,
            "some input makes the output true in the very next cycle"
        );
        // The refusal is the opt-out's behaviour (the differential switch), not the default's.
        let err = exact_symbolic_verdict_with_options(
            DERIVED_INPUT_BTOR2,
            &formula,
            &ExactSymbolicOptions {
                input_state_enabled: false,
                ..Default::default()
            },
        )
        .expect_err(
            "with inputs-in-the-state off, an atom over a combinational signal reaching primary \
             inputs is refused, not decided",
        );
        assert!(
            err.contains("combinationally driven by primary input"),
            "diagnostic should name the transitive-fan-in case: {err}"
        );
        assert!(
            err.contains("mem_rvalid_mine"),
            "diagnostic should name the offending atom `mem_rvalid_mine`: {err}"
        );
        assert!(
            err.contains("mem_rvalid") && err.contains("got"),
            "diagnostic should list every source primary input (mem_rvalid, got): {err}"
        );
    }

    /// The the consumer `wb_mem_client` shapes the mununu#476 shadow synthesis was written for — an
    /// SVA `|=>` whose antecedent atom is combinational of primary inputs, single and
    /// multi-atom — decide by the inputs-in-the-state lift (mununu#656) alone since mununu#677
    /// removed the shadow: the atoms read the sampled inputs, and `[] (q == 0)` with `q' = 0`
    /// holds. With the lift disabled the Phase A refusal is the answer, by name; the removed
    /// `antecedent_shadow_enabled` knob changes nothing either way. The one-shot consequent
    /// the shadow got wrong is `input_state::tests::x677_…`.
    ///
    /// Contrast [`exact_symbolic_refuses_derived_input_atom`] (same atom, but a
    /// bare `mu Y. (a or <> Y)` — no `|=>` shape → refusal path still fires).
    #[test]
    fn x677_input_derived_pipe_antecedents_decide_by_the_lift_without_a_shadow() {
        const SINGLE: &str = r#"
1 sort bitvec 1
2 input 1 mem_rvalid
3 input 1 got
4 state 1 q
5 const 1 0
6 init 1 4 5
7 and 1 2 3
8 output 7 mem_rvalid_mine
9 next 1 4 5
"#;
        const MULTI: &str = r#"
1 sort bitvec 1
2 input 1 valid
3 input 1 ready
4 input 1 ack
5 state 1 q
6 const 1 0
7 init 1 5 6
8 and 1 2 3
9 output 8 valid_and_ready
10 and 1 2 4
11 output 10 valid_and_ack
12 next 1 5 6
"#;
        let f = |s: &str| crate::mu_calculus::parser::parse(s).expect("formula");
        for (btor2, formula) in [
            (
                SINGLE,
                f("nu X. ((not mem_rvalid_mine or [] (q == 0)) and [] X)"),
            ),
            (
                MULTI,
                f("nu X. ((not (valid_and_ready and valid_and_ack) or [] (q == 0)) and [] X)"),
            ),
        ] {
            for shadow_knob in [true, false] {
                let verdict = exact_symbolic_verdict_with_options(
                    btor2,
                    &formula,
                    &ExactSymbolicOptions {
                        antecedent_shadow_enabled: shadow_knob,
                        ..Default::default()
                    },
                )
                .expect("the lift makes the antecedent a state predicate");
                assert_eq!(verdict, ExactVerdict::Holds);
            }
            let err = exact_symbolic_verdict_with_options(
                btor2,
                &formula,
                &ExactSymbolicOptions {
                    input_state_enabled: false,
                    ..Default::default()
                },
            )
            .expect_err("without the lift the Phase A refusal is the answer");
            assert!(
                err.contains("combinationally driven by primary input"),
                "the refusal names the mechanism: {err}"
            );
        }
    }

    /// P3 — the trap-path witness for a `Violated` `AG EF (st==0)` recoverability property.
    /// `st` cycles 0→1→2→0, but `esc` drives it to the TERMINAL trap `st==3` (self-loop), from
    /// which `st==0` is unreachable — so `AG EF (st==0)` is Violated, and the witness is a
    /// concrete reset→trap path ending in the absorbing trap state. Self-validating: it replays
    /// the prefix through `eval_step` and confirms the final state is the trap `st==3`.
    #[test]
    fn p3_ag_ef_trap_path_witness() {
        const TRAP_FSM: &str = r#"
1 sort bitvec 1
2 sort bitvec 2
3 input 1 esc
4 state 2 st
5 const 2 11
6 const 2 00
7 one 2
8 add 2 4 7
9 const 2 10
10 eq 1 4 9
11 ite 2 10 6 8
12 eq 1 4 5
13 ite 2 12 5 11
14 ite 2 3 5 13
15 next 2 4 14
16 init 2 4 6
"#;
        let formula =
            crate::mu_calculus::parser::parse("nu Y. ((mu X. ((st == 0) or <> X)) and [] Y)")
                .expect("formula");
        let (verdict, witness) =
            exact_symbolic_verdict_with_witness(TRAP_FSM, &formula).expect("exact verdict");
        assert_eq!(
            verdict,
            ExactVerdict::Violated,
            "st==3 is a reachable terminal trap ⇒ AG EF (st==0) is Violated",
        );
        let w = witness.expect("a Violated AG EF must yield a reachable-trap-path witness");
        // The witness ends in the absorbing trap `st==3` (its single-state cycle).
        let trap_state = w
            .cycle
            .last()
            .or_else(|| w.prefix.last())
            .expect("non-empty witness");
        assert_eq!(
            trap_state.get("st").copied(),
            Some(3),
            "the witness ends in the terminal trap st==3; got {trap_state:?}",
        );
        // The prefix starts at the reset state (st==0) — a genuine reset→trap path.
        if let Some(first) = w.prefix.first() {
            assert_eq!(
                first.get("st").copied(),
                Some(0),
                "the witness prefix starts at the reset state st==0",
            );
        }
        // SELF-VALIDATE the recorded inputs: replaying `inputs[i]` from `prefix[i]` via the
        // concrete eval_step must land on the next path state — i.e. the witness's input
        // sequence genuinely reproduces the reset→trap path (the basis for RTL replay).
        assert_eq!(
            w.inputs.len(),
            w.prefix.len(),
            "one recorded input per prefix transition",
        );
        let file = parser::parse(TRAP_FSM).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let path: Vec<_> = w.prefix.iter().chain(w.cycle.iter()).collect();
        for (i, inp) in w.inputs.iter().enumerate() {
            // full = state(path[i]) + input(inp)
            let mut full: HashMap<String, u128> =
                path[i].iter().map(|(k, v)| (k.clone(), *v)).collect();
            for (k, v) in inp {
                full.insert(k.clone(), *v);
            }
            let stepped = bb.eval_step(&full).unwrap();
            let next_st = stepped.get("st").copied().unwrap_or(path[i]["st"]);
            assert_eq!(
                Some(next_st),
                path[i + 1].get("st").copied(),
                "replaying input {i} from st={} must reach the next path state",
                path[i]["st"],
            );
        }
    }

    /// D1.8 — the stall-lasso witness for a `Violated` `AF (cnt==3)` on the reset
    /// counter. `en=0` holds `cnt`, so from the reset state (`cnt=0`) there is a
    /// `¬(cnt==3)` path that never reaches 3 — `AF (cnt==3)` fails, and the witness
    /// is a concrete lasso. The test is **self-validating**: it replays every lasso
    /// edge through the concrete `eval_step` simulator (there must be an input
    /// realising each step) and confirms every state is `¬p` and the cycle closes.
    #[test]
    fn d1_8_exact_stall_lasso_reset_counter() {
        let file = parser::parse(RESET_COUNTER_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let p = bb
            .predicate_bdd(&PredicateExpr::eq("cnt", 3))
            .expect("predicate cnt==3");

        let lasso = bb
            .exact_stall_lasso(&file, &p)
            .unwrap()
            .expect("AF(cnt==3) is Violated on the reset counter → a stall lasso exists");
        assert!(!lasso.cycle.is_empty(), "the stall must close into a cycle");

        // The witness starts at the reset state (cnt = 0).
        let first = lasso
            .prefix
            .first()
            .or_else(|| lasso.cycle.first())
            .expect("non-empty lasso");
        assert_eq!(
            first.get("cnt"),
            Some(&0),
            "lasso starts at the reset state"
        );

        // Every lasso state avoids p (cnt != 3).
        for st in lasso.prefix.iter().chain(lasso.cycle.iter()) {
            assert_ne!(st.get("cnt"), Some(&3), "every stall state is ¬(cnt==3)");
        }

        // Self-validate: every consecutive edge (including the cycle's closing edge
        // back to cycle[0]) is realised by SOME concrete input via eval_step.
        let step_exists = |from: &BTreeMap<String, u128>, to: &BTreeMap<String, u128>| -> bool {
            (0..=1u128).any(|en| {
                let mut asg: HashMap<String, u128> =
                    from.iter().map(|(k, v)| (k.clone(), *v)).collect();
                asg.insert("en".to_string(), en);
                let next = bb.eval_step(&asg).unwrap();
                next.get("cnt").copied().unwrap_or(0) == *to.get("cnt").unwrap()
            })
        };
        let mut path: Vec<&BTreeMap<String, u128>> =
            lasso.prefix.iter().chain(lasso.cycle.iter()).collect();
        // Close the loop: the last cycle state steps back to cycle[0].
        path.push(&lasso.cycle[0]);
        for w in path.windows(2) {
            assert!(
                step_exists(w[0], w[1]),
                "lasso edge {:?} -> {:?} must be a real transition",
                w[0],
                w[1]
            );
        }
    }

    /// D1.8 — `AF (cnt==0)` HOLDS on the reset counter from cnt=0 (it's already 0),
    /// so there is no stall and no lasso.
    #[test]
    fn d1_8_exact_stall_lasso_none_when_af_holds() {
        let file = parser::parse(RESET_COUNTER_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let p = bb
            .predicate_bdd(&PredicateExpr::eq("cnt", 0))
            .expect("predicate cnt==0");
        // cnt==0 holds at the initial state, so AF(cnt==0) holds ⇒ no stall witness.
        assert!(bb.exact_stall_lasso(&file, &p).unwrap().is_none());
    }

    /// D1.8b — the verdict entry point also yields the stall lasso for a Violated
    /// bare `AF p`, and `None` when it holds.
    #[test]
    fn d1_8b_verdict_with_witness_af_violated() {
        let af = crate::mu_calculus::parser::parse("mu X. ((cnt == 3) or [] X)").expect("parse");
        let (v, w) =
            exact_symbolic_verdict_with_witness(RESET_COUNTER_BTOR2, &af).expect("verdict");
        assert_eq!(v, ExactVerdict::Violated);
        let lasso = w.expect("Violated AF ⇒ a stall lasso witness");
        assert!(!lasso.cycle.is_empty());
        for st in lasso.prefix.iter().chain(lasso.cycle.iter()) {
            assert_ne!(st.get("cnt"), Some(&3), "every stall state is ¬(cnt==3)");
        }

        // `AF (cnt==0)` holds at reset (cnt is already 0) ⇒ no witness.
        let holds = crate::mu_calculus::parser::parse("mu X. ((cnt == 0) or [] X)").expect("parse");
        let (v2, w2) =
            exact_symbolic_verdict_with_witness(RESET_COUNTER_BTOR2, &holds).expect("verdict");
        assert_eq!(v2, ExactVerdict::Holds);
        assert!(w2.is_none());
    }

    // D1.8b-2 — a counter where the stall is REACHABLE but not initial: from cnt=0 the
    // next state is forced to 1 (so `AF (cnt==1)` HOLDS at reset), but `cnt=2`/`cnt=3`
    // can hold under `!go` forever (a `¬(cnt==1)` stall), reachable via 0→1→2. So
    // `AG AF (cnt==1)` is Violated by a reachable-not-initial stall.
    const REACH_STALL_BTOR2: &str = r#"
1 sort bitvec 2
2 sort bitvec 1
3 state 1 cnt
4 input 2 go
5 zero 1
6 one 1
7 eq 2 3 5
8 add 1 3 6
9 ite 1 4 8 3
10 ite 1 7 6 9
11 next 1 3 10
12 init 1 3 5
"#;

    /// D1.8b-2 — `exact_reachable_stall_lasso` finds a stall reachable from reset that
    /// `exact_stall_lasso` (stall-at-reset only) misses. The lasso's cycle is `¬p`; the
    /// prefix is the reset→stall reach path (and MAY pass through a `p` state — the
    /// point of `AG AF p` is that `p` holds only finitely).
    #[test]
    fn d1_8b2_reachable_stall_lasso() {
        let file = parser::parse(REACH_STALL_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let p = bb
            .predicate_bdd(&PredicateExpr::eq("cnt", 1))
            .expect("predicate cnt==1");

        // Stall-at-reset finds nothing: from cnt=0 every path reaches cnt=1.
        assert!(
            bb.exact_stall_lasso(&file, &p).unwrap().is_none(),
            "AF(cnt==1) holds at reset — no stall AT reset"
        );

        // Reachable-stall finds the AG-AF witness.
        let lasso = bb
            .exact_reachable_stall_lasso(&file, &p)
            .unwrap()
            .expect("a ¬(cnt==1) stall is reachable from reset");
        assert!(
            !lasso.cycle.is_empty(),
            "the reachable stall must close a cycle"
        );
        assert_eq!(
            lasso.prefix.first().and_then(|st| st.get("cnt")),
            Some(&0),
            "the lasso starts at the reset state"
        );
        // The CYCLE avoids p forever (only the prefix may touch p finitely).
        for st in &lasso.cycle {
            assert_ne!(st.get("cnt"), Some(&1), "the stall cycle is ¬(cnt==1)");
        }
        // Self-validate every edge (incl. the closing edge) via the concrete simulator.
        let step_exists = |from: &BTreeMap<String, u128>, to: &BTreeMap<String, u128>| -> bool {
            (0..=1u128).any(|go| {
                let mut asg: HashMap<String, u128> =
                    from.iter().map(|(k, v)| (k.clone(), *v)).collect();
                asg.insert("go".to_string(), go);
                bb.eval_step(&asg).unwrap().get("cnt").copied().unwrap_or(0)
                    == *to.get("cnt").unwrap()
            })
        };
        let mut path: Vec<&BTreeMap<String, u128>> =
            lasso.prefix.iter().chain(lasso.cycle.iter()).collect();
        path.push(&lasso.cycle[0]);
        for w in path.windows(2) {
            assert!(
                step_exists(w[0], w[1]),
                "lasso edge {:?} -> {:?} must be a real transition",
                w[0],
                w[1]
            );
        }
    }

    /// D1.8b-2 — the verdict entry point surfaces the reachable-stall witness for a
    /// Violated `AG AF p`.
    #[test]
    fn d1_8b2_verdict_with_witness_ag_af_violated() {
        let ag_af =
            crate::mu_calculus::parser::parse("nu Y. ((mu X. ((cnt == 1) or [] X)) and [] Y)")
                .expect("parse");
        let (v, w) =
            exact_symbolic_verdict_with_witness(REACH_STALL_BTOR2, &ag_af).expect("verdict");
        assert_eq!(v, ExactVerdict::Violated, "AG AF(cnt==1) is Violated");
        let lasso = w.expect("Violated AG AF ⇒ a reachable-stall witness");
        assert!(!lasso.cycle.is_empty());
        for st in &lasso.cycle {
            assert_ne!(st.get("cnt"), Some(&1));
        }
    }

    /// mununu#808 follow-up — when the witness extraction fails after a VIOLATED verdict, the
    /// ladder ships the verdict without a lasso AND says why; without the failure the lasso
    /// ships and nothing is reported. The failure is injected at the real extraction closure,
    /// so everything downstream of it is the production path.
    #[test]
    fn the_ladder_reports_why_a_violated_verdict_ships_no_lasso() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                WITNESS_EXTRACTION_FAILS.with(|f| f.set(false));
            }
        }
        let ag_af =
            crate::mu_calculus::parser::parse("nu Y. ((mu X. ((cnt == 1) or [] X)) and [] Y)")
                .expect("parse");
        let ladder = || {
            exact_ladder(
                REACH_STALL_BTOR2,
                &ag_af,
                &std::collections::HashSet::new(),
                &ExactSymbolicOptions::default(),
                None,
                None,
            )
        };
        let clean = ladder();
        assert!(
            matches!(clean.result, Ok((ExactVerdict::Violated, Some(_)))),
            "the lasso ships when the extraction works: {:?}",
            clean.result
        );
        assert_eq!(clean.witness_miss, None);
        let _reset = Reset;
        WITNESS_EXTRACTION_FAILS.with(|f| f.set(true));
        let miss = ladder();
        assert!(
            matches!(miss.result, Ok((ExactVerdict::Violated, None))),
            "the verdict stands and the lasso is omitted: {:?}",
            miss.result
        );
        assert_eq!(
            miss.witness_miss.as_deref(),
            Some("injected: the witness extraction failed (test hook)")
        );
    }

    /// D1.8c — the generated GR(1) response formula `GF a → GF b` gives the correct
    /// **definite** verdict over the exact engine on hand-verified models. Validates
    /// the soundness-critical alternating-fixpoint structure of `gr1_response_formula`
    /// against known GR(1) truth.
    #[test]
    fn d1_8c_gr1_response_formula_verdicts() {
        let formula = crate::mu_calculus::parser::parse(&gr1_response_formula("s == 0", "s == 1"))
            .expect("gr1 formula parses");

        // TOGGLE: forced s0⇄s1. Every path hits s==0 and s==1 infinitely, so
        // `GF(s==0) → GF(s==1)` HOLDS (no ¬(s==1) cycle exists).
        const TOGGLE: &str = r#"
1 sort bitvec 1
2 state 1 s
3 not 1 2
4 next 1 2 3
5 zero 1
6 init 1 2 5
"#;
        assert_eq!(
            exact_symbolic_verdict(TOGGLE, &formula).expect("verdict"),
            ExactVerdict::Holds,
            "forced toggle: GF(s==0) → GF(s==1) holds"
        );

        // STAYLOOP: s0 (s==0, ¬(s==1)) self-loops under `stay`, else advances to s1.
        // `stay=1` forever keeps s==0 (assume recurs) and never reaches s==1 — a
        // reachable assume-recurring guarantee-avoiding cycle ⇒ VIOLATED.
        const STAYLOOP: &str = r#"
1 sort bitvec 1
2 state 1 s
3 input 1 stay
4 zero 1
5 one 1
6 eq 1 2 4
7 ite 1 3 4 5
8 ite 1 6 7 4
9 next 1 2 8
10 init 1 2 4
"#;
        assert_eq!(
            exact_symbolic_verdict(STAYLOOP, &formula).expect("verdict"),
            ExactVerdict::Violated,
            "stay-loop: an assume-recurring, guarantee-avoiding cycle is reachable"
        );

        // Vacuous: an unsatisfiable assume (`s == 3` over a 1-bit register) makes
        // `GF assume` false, so `GF assume → GF guarantee` holds trivially — no bad
        // cycle can recur through an unreachable assume.
        let vacuous = crate::mu_calculus::parser::parse(&gr1_response_formula("s == 3", "s == 1"))
            .expect("parse");
        assert_eq!(
            exact_symbolic_verdict(STAYLOOP, &vacuous).expect("verdict"),
            ExactVerdict::Holds,
            "unsatisfiable assume ⇒ GF assume → GF guarantee holds vacuously"
        );
    }

    /// D1.4 — `resolve_predicate_expr_registers` rewrites every register name in a
    /// `PredicateExpr` tree through the resolver (idempotent on names it doesn't
    /// remap).
    #[test]
    fn d1_4_resolve_predicate_expr_registers_rewrites() {
        let remap = |n: &str| -> String {
            if n == "cnt_q" {
                "cnt_d".to_string()
            } else {
                n.to_string()
            }
        };
        let expr = PredicateExpr::And(
            Box::new(PredicateExpr::eq("cnt_q", 0)),
            Box::new(PredicateExpr::CmpReg {
                lhs: "cnt_q".to_string(),
                op: CmpOp::Eq,
                rhs: "acc".to_string(),
            }),
        );
        let out = resolve_predicate_expr_registers(&expr, &remap);
        match out {
            PredicateExpr::And(a, b) => {
                assert!(matches!(*a, PredicateExpr::Cmp { register, .. } if register == "cnt_d"));
                assert!(
                    matches!(*b, PredicateExpr::CmpReg { lhs, rhs, .. } if lhs == "cnt_d" && rhs == "acc")
                );
            }
            _ => panic!("expected And"),
        }
    }

    /// D1 HEADLINE (docker-gated) — exact ROBDD μ-calculus MC *decides* on real
    /// OpenTitan `uart_tx` an `AF`-liveness that predicate abstraction returns ⊥
    /// for: `AG AF (bit_cnt_q == 0)` — "a transmission in progress always completes"
    /// — is **Violated** (definite), and the engine returns a concrete stall lasso.
    /// The counter does NOT always drain: `bit_cnt_q` loads on a write, and a
    /// persistently-asserted `wr` (or a stalled `tick_baud_x16`) holds it non-zero
    /// forever — a real liveness failure. The value of the exact engine is that it
    /// decides this **definitely with a counterexample** where the predicate-cube
    /// path answers ⊥ (an `AF` needs a ranking predicate abstraction cannot
    /// synthesize).
    ///
    /// REGRESSION for the frozen-register fix (2026-07-05): this asserted `Holds`
    /// until the `next_funcs` keying bug was fixed. `bit_cnt_q`'s name survives only
    /// on a `uext` alias of an unnamed state (post flatten/async2sync/dffunmap); the
    /// bug keyed `next_funcs` off the raw state symbol, so the lookup missed and the
    /// register was silently FROZEN at its 0 init — making `AG AF` a *vacuous*
    /// `Holds`. With the register actually transitioning, the true verdict is
    /// `Violated`. Companion verdicts remain definite + sound: `AG EF`
    /// (recoverability — idle always reachable, since reset drains the counter) and
    /// `EF (bit_cnt==0)` are `Holds`; `AG (bit_cnt < 12)` (a real bounded-counter
    /// safety invariant) is `Holds`.
    /// `#[ignore]`; the SV is read at run time so `make ci` only compiles it.
    #[test]
    #[ignore = "needs sv2v + yosys — run in the mununu-sva docker image"]
    fn e2e_d1_uart_tx_exact_liveness_verdict() {
        use crate::adapter::yosys::{YosysOptions, sv_to_btor2_with_blackboxes};

        let sv = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/verify/m1_opentitan_uart_tx/source/uart_tx.sv"
        ))
        .expect("read uart_tx.sv");
        let yopts = YosysOptions {
            top: Some("uart_tx".to_string()),
            ..Default::default()
        };
        let btor2 = sv_to_btor2_with_blackboxes(&sv, &yopts)
            .expect("extract uart_tx")
            .btor2;
        // Anchor the model at reset, exactly as `verify_auto` does before handing a
        // design to this engine. `sv_to_btor2_with_blackboxes` is the raw lift: Yosys
        // `async2sync` puts the reset in the next-state mux and emits NO `init` line,
        // so without this step the BTOR2 does not say where the design starts — and
        // since mununu#498's sibling fix the engine honours that and starts anywhere,
        // which makes a bounded-counter invariant like `AG (bit_cnt_q < 12)` fail from
        // a fabricated power-up of 12..15. Injecting the reset init is what makes this
        // the model `sv verify-auto` actually builds, rather than one no shipped path
        // produces. `rst_ni` is active-low, so its INACTIVE level is 1.
        let btor2 = crate::adapter::btor2::reset_init::inject_reset_init(
            &btor2,
            &[("rst_ni".to_string(), 1u64)],
            &[],
        )
        .expect("inject reset init");
        let verdict = |f: &str| -> ExactVerdict {
            let ff = crate::mu_calculus::parser::parse(f).expect("formula parses");
            exact_symbolic_verdict(&btor2, &ff).expect("definite verdict, binds")
        };

        // THE HEADLINE: `AG AF (bit_cnt_q == 0)` — "a transmission always completes"
        // — is decided **Violated** (definite liveness failure) on real OpenTitan
        // RTL: a persistently-asserted `wr` (or a stalled tick) holds the counter
        // non-zero forever. The predicate-abstraction path answers this ⊥ (no
        // ranking); exact ROBDD MC decides it definitely, with a stall lasso. This
        // is the frozen-register-fix regression: a false `Holds` here means the
        // `next_funcs` alias-keying bug regressed and `bit_cnt_q` is frozen again.
        assert_eq!(
            verdict("nu X. ((mu Y. ((bit_cnt_q == 0) or [] Y)) and [] X)"),
            ExactVerdict::Violated,
            "AG AF (bit_cnt_q==0) is Violated on uart_tx (a stalled/persistently-written \
             counter never drains) — NOT the vacuous Holds of a frozen register"
        );
        // Companion sanity (all definite + sound): `AG EF` (recoverability — idle is
        // always reachable because reset drains the counter) and `EF (bit_cnt==0)`
        // hold; `AG (bit_cnt < 12)` is a real bounded-counter safety invariant.
        assert_eq!(
            verdict("nu Y. ((mu X. ((bit_cnt_q == 0) or <> X)) and [] Y)"),
            ExactVerdict::Holds,
        );
        assert_eq!(
            verdict("mu Y. ((bit_cnt_q == 0) or <> Y)"),
            ExactVerdict::Holds,
        );
        assert_eq!(
            verdict("nu X. ((bit_cnt_q < 12) and [] X)"),
            ExactVerdict::Holds,
            "the transmit bit counter is bounded (never ≥ 12)"
        );
    }

    /// Evaluate `AG AF (cnt==0)` over the gated counter and print the per-cube
    /// verdict. `c1 = {cnt≠0}` has may-edges to both `c0` and `c1` but (per the
    /// brute-force-verified relation) NO must-edge, so `AF (cnt==0)` at `c1` must
    /// be ⊥ (`must=false`, `may=true`), hence `AG AF` is ⊥ — NOT a definite
    /// VIOLATED. If this prints `False` at a feasible cube, the evaluation is the
    /// unsoundness source; if `⊥`, the verify-auto VIOLATED comes from elsewhere
    /// (pinning / shadow / compound / final-verdict projection).
    #[test]
    fn rf5_soundness_gated_counter_ag_af_is_bottom_not_violated() {
        let predicates = [PredicateExpr::eq("cnt", 0)];
        let file = parser::parse(GATED_COUNTER_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let rel = bb
            .abstract_relation(&predicates, Some(MustSemantics::ForallExists))
            .expect("rel");
        let names = ["done".to_string()];
        let formula = crate::mu_calculus::parser::parse("nu X. ((mu Y. (done or [] Y)) and [] X)")
            .expect("formula");
        let v = rel.evaluate(&formula, &names).expect("eval");
        for c in rel.feasible_cubes().unwrap() {
            let verdict = rel.verdict_at(&v, c).unwrap();
            eprintln!("AG AF (cnt==0) @ cube {c}: {verdict:?}");
            // No feasible cube may be definite-False: the concrete design can
            // always eventually reach cnt==0 (or stay), so a definite VIOLATED
            // would be unsound. ⊥ or True are acceptable.
            assert_ne!(
                verdict,
                crate::mu_calculus::trit::Trit::False,
                "cube {c}: AG AF (cnt==0) is definite-False — unsound over the gated counter"
            );
        }
    }

    /// The KMTS invariant `R_must ⊆ R_may` over **feasible** source cubes: every
    /// must-edge out of a satisfiable cube is a may-edge (for both semantics).
    /// An infeasible (unsatisfiable) cube is excluded — it is vacuously a
    /// must-edge to every cube yet has no may-edge, and the downstream lift
    /// never materialises such a cube as an abstract state.
    #[test]
    fn rf5_3d_must_subseteq_may_over_feasible_cubes() {
        let predicates = [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ];
        let file = parser::parse(SATURATING_COUNTER_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        for sem in [MustSemantics::ForallExists, MustSemantics::ForallForall] {
            let rel = bb
                .abstract_relation(&predicates, Some(sem))
                .expect("relation");
            let k = rel.num_predicates();
            for ci in 0..(1usize << k) {
                // A feasible cube has at least one may-out-edge (every concrete
                // state steps somewhere); an infeasible cube has none.
                let feasible = (0..(1usize << k)).any(|cj| rel.may_holds(ci, cj).unwrap());
                if !feasible {
                    continue;
                }
                for cj in 0..(1usize << k) {
                    if rel.must_holds(ci, cj).unwrap() {
                        assert!(
                            rel.may_holds(ci, cj).unwrap(),
                            "must ⊄ may: {ci} -> {cj} ({sem:?}) is a must-edge but not a may-edge"
                        );
                    }
                }
            }
        }
    }

    // ---- R-F5.4.1: symbolic cube evaluator ≡ evaluate_tri ----

    /// Build the abstract relation, materialise the equivalent explicit
    /// cube-KMTS (feasible cubes as states, may/must edges + definite cube AP
    /// labels), and assert the symbolic evaluator agrees with `evaluate_tri`
    /// on every `formula_str` at every feasible cube.
    fn assert_symbolic_eval_matches_tri(
        src: &str,
        predicates: &[PredicateExpr],
        names: &[&str],
        states: &[(&str, u32)],
        formulas: &[&str],
    ) {
        use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, TransitionModality, Tristate};
        use crate::mu_calculus::evaluator::{Environment, evaluate_tri};

        let file = parser::parse(src).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let rel = bb
            .abstract_relation(predicates, Some(MustSemantics::ForallExists))
            .expect("relation");

        let cube_of = |regs: &HashMap<String, u128>| -> usize {
            let mut c = 0usize;
            for (i, p) in predicates.iter().enumerate() {
                if p.eval(regs) {
                    c |= 1 << i;
                }
            }
            c
        };

        // Feasible cubes: those inhabited by at least one concrete register state.
        let total_state_bits: u32 = states.iter().map(|(_, w)| *w).sum();
        let mut feasible_set: std::collections::BTreeSet<usize> = Default::default();
        for scombo in 0..(1u128 << total_state_bits) {
            let mut regs: HashMap<String, u128> = HashMap::new();
            let mut off = 0u32;
            for (name, w) in states {
                let mask = (1u128 << w) - 1;
                regs.insert((*name).to_string(), (scombo >> off) & mask);
                off += w;
            }
            feasible_set.insert(cube_of(&regs));
        }
        let feasible: Vec<usize> = feasible_set.into_iter().collect();
        let n = feasible.len();

        // Explicit cube-KMTS over the feasible cubes.
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        for j in 0..n {
            b.state(format!("c{j}"));
        }
        b.initial("c0");
        let step = b.labels().intern(["step"]).unwrap();
        let ids: Vec<_> = (0..n)
            .map(|j| b.state_id_or_insert(format!("c{j}")).unwrap())
            .collect();
        for (j, &ci) in feasible.iter().enumerate() {
            let mut set_vars: Vec<&str> = Vec::new();
            for (i, nm) in names.iter().enumerate() {
                let held = (ci >> i) & 1 == 1;
                let v = if held {
                    Tristate::KleeneT
                } else {
                    Tristate::KleeneF
                };
                b.with_3valued_predicate(ids[j], *nm, v);
                if held {
                    set_vars.push(*nm);
                }
            }
            // R-F5.5c — also populate the 2-valued state-variable bitset. The cube
            // AP labels are definite (KleeneT/KleeneF), so this is consistent with
            // the 3-valued map above and a no-op for the unguarded fragment. It is
            // required for guarded modalities: `evaluate_tri`'s `GuardPartitions`
            // reads `state_variable_bitset` (not `state_3valued_predicates`) when
            // matching `req_cur`/`forb_cur`/`req_next`/`forb_next`.
            b.with_variables_for_state(ids[j], set_vars);
        }
        for (j, &ci) in feasible.iter().enumerate() {
            for (l, &cj) in feasible.iter().enumerate() {
                if rel.must_holds(ci, cj).unwrap() {
                    b.transition_ids_with_modality(
                        ids[j],
                        &[step],
                        ids[l],
                        TransitionModality::Sharp,
                    );
                } else if rel.may_holds(ci, cj).unwrap() {
                    b.transition_ids_with_modality(
                        ids[j],
                        &[step],
                        ids[l],
                        TransitionModality::MayOnly,
                    );
                }
            }
        }
        let clts = b.build().expect("clts builds");

        let names_owned: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let env = Environment::new(clts.state_count());
        for formula_str in formulas {
            let formula = crate::mu_calculus::parser::parse(formula_str).expect("formula parses");
            let tri = evaluate_tri(&formula, &clts, &env).expect("evaluate_tri");
            let sym = rel
                .evaluate(&formula, &names_owned)
                .expect("symbolic evaluate");
            for (j, &ci) in feasible.iter().enumerate() {
                assert_eq!(
                    rel.verdict_at(&sym, ci).unwrap(),
                    tri.verdict_at(j),
                    "cube {ci} (state c{j}), formula `{formula_str}`"
                );
            }
        }
    }

    /// The full unguarded fragment (bare `[]`/`<>`, boolean ops, nested νμ) on
    /// the saturating counter, predicates `p = (cnt == 0)`, `q = (cnt ≥ 2)`.
    #[test]
    fn rf5_4_1_symbolic_eval_matches_tri_saturating_counter() {
        let predicates = [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ];
        let formulas = [
            "[] p",
            "<> p",
            "[] q",
            "<> q",
            "not q",
            "p or q",
            "p and q",
            "nu X. p and [] X",                   // AG p
            "mu X. q or <> X",                    // EF q
            "nu X. (not p) and [] X",             // AG ¬p
            "nu Y. (mu X. (q or <> X)) and [] Y", // AG EF q (nested νμ)
        ];
        assert_symbolic_eval_matches_tri(
            SATURATING_COUNTER_BTOR2,
            &predicates,
            &["p", "q"],
            &[("cnt", 2)],
            &formulas,
        );
    }

    /// Two registers stepping together, with a relational predicate — exercises
    /// a KMTS with `MayOnly` edges (input nondeterminism) so the `⊥` verdicts
    /// are non-trivial.
    #[test]
    fn rf5_4_1_symbolic_eval_matches_tri_two_registers() {
        let predicates = [
            PredicateExpr::CmpReg {
                lhs: "cnt".to_string(),
                op: CmpOp::Eq,
                rhs: "acc".to_string(),
            },
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
            PredicateExpr::eq("acc", 0),
        ];
        let formulas = [
            "[] p",
            "<> p",
            "<> (p and q)",
            "nu X. p and [] X",
            "mu X. r or <> X",
            "nu Y. (mu X. (p or <> X)) and [] Y",
        ];
        assert_symbolic_eval_matches_tri(
            TWO_REGISTER_BTOR2,
            &predicates,
            &["p", "q", "r"],
            &[("cnt", 2), ("acc", 2)],
            &formulas,
        );
    }

    /// R-F5.5c — modalities guarded by `req_cur`/`forb_cur`/`req_next`/`forb_next`
    /// state predicates agree cell-for-cell with `evaluate_tri` on the explicit
    /// cube-KMTS (the guard filters modal steps by source/target cube exactly as
    /// the explicit `guard_matches`). Saturating counter, `p = (cnt == 0)`,
    /// `q = (cnt ≥ 2)`.
    #[test]
    fn rf5_5c_symbolic_eval_matches_tri_guarded_saturating_counter() {
        let predicates = [
            PredicateExpr::eq("cnt", 0),
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
        ];
        let formulas = [
            // next-state guards
            "[ req_next = {q} ] p",
            "< req_next = {q} > p",
            "[ forb_next = {q} ] p",
            "< forb_next = {p} > q",
            // current-state guards
            "[ req_cur = {p} ] q",
            "< req_cur = {q} > p",
            // combined next guards (require q, forbid p in the target)
            "[ req_next = {q}, forb_next = {p} ] p",
            // guarded modality inside a fixpoint
            "nu X. p and [ req_next = {q} ] X",
            "mu X. q or < req_next = {p} > X",
            // nested νμ with a guarded outer box
            "nu Y. (mu X. (q or <> X)) and [ req_cur = {p} ] Y",
            // unguarded still works alongside guarded
            "nu X. p and [] X",
        ];
        assert_symbolic_eval_matches_tri(
            SATURATING_COUNTER_BTOR2,
            &predicates,
            &["p", "q"],
            &[("cnt", 2)],
            &formulas,
        );
    }

    /// R-F5.5c — the same guarded fragment over a KMTS carrying `MayOnly` edges
    /// (two registers, relational predicate), so guarded verdicts include
    /// non-trivial `⊥`s that must still match `evaluate_tri`.
    #[test]
    fn rf5_5c_symbolic_eval_matches_tri_guarded_two_registers() {
        let predicates = [
            PredicateExpr::CmpReg {
                lhs: "cnt".to_string(),
                op: CmpOp::Eq,
                rhs: "acc".to_string(),
            },
            PredicateExpr::Cmp {
                register: "cnt".to_string(),
                op: CmpOp::Ge,
                value: 2,
            },
            PredicateExpr::eq("acc", 0),
        ];
        let formulas = [
            "[ req_next = {q} ] p",
            "< req_next = {r} > p",
            "[ forb_next = {p} ] q",
            "[ req_cur = {r} ] p",
            "nu X. p and [ req_next = {q} ] X",
            "mu X. r or < req_next = {p} > X",
            "nu Y. (mu X. (p or <> X)) and [ req_cur = {r} ] Y",
        ];
        assert_symbolic_eval_matches_tri(
            TWO_REGISTER_BTOR2,
            &predicates,
            &["p", "q", "r"],
            &[("cnt", 2), ("acc", 2)],
            &formulas,
        );
    }

    /// R-F5.5c — label / controllability / step-bounded guards are out-of-fragment
    /// over a predicate cube (see `cube_modality_soundness_warnings`) and are an
    /// honest error, never a wrong/vacuous verdict.
    #[test]
    fn rf5_5c_label_control_step_guards_are_rejected() {
        let predicates = [PredicateExpr::eq("cnt", 0)];
        let file = parser::parse(SATURATING_COUNTER_BTOR2).expect("parse");
        let bb = BddBitBlaster::build(&file).expect("build");
        let rel = bb
            .abstract_relation(&predicates, Some(MustSemantics::ForallExists))
            .expect("relation");
        let names = ["p".to_string()];

        for (formula_str, why) in [
            ("[ ctrl = controllable ] p", "controllability guard"),
            ("< ( steps <= 2 ) > p", "step-bounded modality"),
            ("[ labels = {step} ] p", "label guard"),
        ] {
            let formula = crate::mu_calculus::parser::parse(formula_str).expect("formula parses");
            assert!(
                rel.evaluate(&formula, &names).is_err(),
                "{why} must be an honest error over a cube, not a verdict: `{formula_str}`"
            );
        }
    }

    // ---- Phase 2b: symbolic environment-strategy synthesis ----------------------------------------

    // A POSITIONAL-strategy trap: st cycles A(0)→B(1)→C(2)→A, but the SAFE input DIFFERS per state —
    // x=0 at A, x=1 at B, x=0 at C — and the WRONG input at any state drops to TRAP(3, absorbing). So
    // no CONSTANT input-hold recovers (x=0 traps at B; x=1 traps at A), but a POSITIONAL environment
    // strategy stays in the recoverable region {A,B,C}. Free-input `AG EF(st==0)` is VIOLATED.
    const POSITIONAL_TRAP: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 input 2 x
4 state 1 st
5 zero 1
6 init 1 4 5
7 one 1
8 constd 1 2
9 constd 1 3
10 eq 2 4 5
11 eq 2 4 7
12 eq 2 4 8
13 ite 1 3 9 7
14 ite 1 3 8 9
15 ite 1 3 9 5
16 ite 1 12 15 9
17 ite 1 11 14 16
18 ite 1 10 13 17
19 next 1 4 18
";

    /// Phase 2b — the symbolic env-strategy synthesizes a POSITIONAL strategy that maintains
    /// `AG EF(st==0)` on `POSITIONAL_TRAP`, where NO constant input-hold works (the marginal reach
    /// over Phase-2a slice 1). `init ⊆ S` ⇒ Maintainable with a first-move witness.
    #[test]
    fn env_strategy_finds_positional_maintenance_where_no_constant_hold_works() {
        match exact_env_strategy(POSITIONAL_TRAP, "st == 0").expect("synthesis runs") {
            EnvStrategyOutcome::Maintainable { first_move, .. } => {
                assert!(
                    first_move.contains_key("x"),
                    "the first move should choose the input `x`: {first_move:?}"
                );
            }
            other => panic!("expected Maintainable (positional strategy exists): {other:?}"),
        }
        // Cross-check the marginal reach: a single-input CONSTANT hold does NOT maintain it — the
        // free-input verdict is VIOLATED and neither x=0 nor x=1 keeps the design recoverable.
        assert_eq!(
            crate::adapter::recoverability::verify_recoverability(POSITIONAL_TRAP, "st == 0").ok(),
            Some(crate::verdict::PropertyVerdict::Violated),
            "free-input the positional trap is VIOLATED (a constant hold cannot fix it)"
        );
    }

    /// Phase 2b — an UNRECOVERABLE design (`st` unconditionally drops to an absorbing TRAP, `st==0`
    /// only at reset): NO environment strategy maintains recovery (`init ⊄ S`), so the synthesis
    /// reports NotMaintainable — the negated game's forced-trap counter-strategy.
    #[test]
    fn env_strategy_reports_not_maintainable_on_forced_trap() {
        // A(0) --any x--> TRAP(1, absorbing); good = st==0 reachable only initially.
        const FORCED_TRAP: &str = "\
1 sort bitvec 1
2 input 1 x
3 state 1 st
4 zero 1
5 init 1 3 4
6 one 1
7 next 1 3 6
";
        match exact_env_strategy(FORCED_TRAP, "st == 0").expect("synthesis runs") {
            EnvStrategyOutcome::NotMaintainable { .. } => {}
            other => panic!("expected NotMaintainable (forced trap, no strategy): {other:?}"),
        }
    }

    /// mununu#662 — a `constraint` over a FREE-init register forbids some initial frames. `k` has
    /// no `init` and holds; `constraint k == 0`; `st′ = x` is the environment's; the goal names
    /// `k` so the constraint is in the cone (a constraint over an out-of-cone leaf is pruned with
    /// it). Read at every initial state, the `k = 1` frames — forbidden, and never reaching the
    /// goal since `k` holds — escape the maintained region: a spurious NotMaintainable. At the
    /// LEGAL initial frames the environment maintains the goal (and can leave it: non-vacuous).
    #[test]
    fn x662_env_strategy_reads_the_legal_initial_frames_only() {
        const FREE_INIT_UNDER_CONSTRAINT: &str = "\
1 sort bitvec 1
2 input 1 x
3 state 1 st
4 state 1 k
5 zero 1
6 init 1 3 5
7 next 1 3 2
8 next 1 4 4
9 not 1 4
10 constraint 9
";
        match exact_env_strategy(FREE_INIT_UNDER_CONSTRAINT, "st == 0 && k == 0")
            .expect("synthesis runs")
        {
            EnvStrategyOutcome::Maintainable { .. } => {}
            other => panic!("expected Maintainable from the legal initial frames: {other:?}"),
        }
    }

    /// Phase 2b SOUNDNESS CONTROL — a strategy that would keep the design in `good` forever is VACUOUS
    /// and must NOT be reported. `go=0` keeps `st` at IDLE(0) forever, so the maintained region ⊆ good
    /// (the env never leaves good) ⇒ Inapplicable, not a spurious Maintainable.
    #[test]
    fn env_strategy_rejects_vacuous_stay_in_good() {
        // st=A(0) --go=1--> B(1) --> TRAP(3); good = st==0. Holding go=0 keeps st at 0 forever (vacuous).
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
        assert!(
            matches!(
                exact_env_strategy(STALLER, "st == 0").expect("runs"),
                EnvStrategyOutcome::Inapplicable(_)
            ),
            "a stay-in-good strategy is vacuous ⇒ must not be reported as Maintainable"
        );
    }

    /// P2.5-E T1 — env-strategy EXISTENCE, GENERALIZED. `exact_env_strategy_exists` decides env-enforce
    /// for ANY μ-calculus formula. On the recoverability formula it AGREES with the bespoke
    /// `exact_env_strategy` (subsumption: Maintainable ⟺ Some(true)); it also decides a SAFETY property
    /// (env-can-stay-out-of-the-trap) — a shape the recoverability-specific synth cannot express.
    #[test]
    fn env_strategy_exists_generalizes_over_mu_calculus() {
        use crate::mu_calculus::parser::parse;
        // (a) Recoverability formula on POSITIONAL_TRAP — subsumes exact_env_strategy (Maintainable).
        let recov = parse("nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)").expect("parse");
        assert_eq!(
            exact_env_strategy_exists(POSITIONAL_TRAP, &recov).expect("runs"),
            Some(true),
            "env can enforce AG EF(st==0) via a positional strategy"
        );
        assert!(
            matches!(
                exact_env_strategy(POSITIONAL_TRAP, "st == 0").expect("runs"),
                EnvStrategyOutcome::Maintainable { .. }
            ),
            "the general existence must AGREE with the bespoke recoverability synth"
        );
        // (b) SAFETY property (generality) — the env can keep `st` out of the TRAP(3) forever.
        let safety = parse("nu X. ((! (st == 3)) && [] X)").expect("parse");
        assert_eq!(
            exact_env_strategy_exists(POSITIONAL_TRAP, &safety).expect("runs"),
            Some(true),
            "env can stay out of the trap (a safety objective, not recoverability)"
        );
        // (c) NO strategy — a forced trap: st=A(0) --any--> TRAP(1), so the env cannot avoid `st==1`.
        const FORCED: &str = "1 sort bitvec 1\n2 input 1 x\n3 state 1 st\n4 zero 1\n5 init 1 3 4\n6 one 1\n7 next 1 3 6\n";
        let avoid = parse("nu X. ((! (st == 1)) && [] X)").expect("parse");
        assert_eq!(
            exact_env_strategy_exists(FORCED, &avoid).expect("runs"),
            Some(false),
            "the env cannot avoid the forced trap ⇒ no strategy"
        );
    }

    /// P2.5-E T2 — the strategy WITNESS (winning play) exhibits a POSITIONAL discipline. POS_REACH: from
    /// A(0) reach GOAL(2) requires `x=1` at A (→B) then `x=0` at B (→GOAL) — opposite input values in two
    /// states, no constant hold works. `exact_env_strategy_witness` returns the play showing exactly that.
    #[test]
    fn env_strategy_witness_exhibits_positional_play() {
        const POS_REACH: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 input 2 x
4 state 1 st
5 zero 1
6 init 1 4 5
7 one 1
8 constd 1 2
9 eq 2 4 5
10 eq 2 4 7
11 ite 1 3 7 5
12 ite 1 3 7 8
13 ite 1 10 12 8
14 ite 1 9 11 13
15 next 1 4 14
";
        let play =
            exact_env_strategy_witness(POS_REACH, "st == 2").expect("a winning play to GOAL");
        let at = |s: u128| -> Option<u128> {
            play.prefix
                .iter()
                .zip(play.inputs.iter())
                .find_map(|(st, inp)| {
                    let v = st.iter().find(|(k, _)| k.contains("st")).map(|(_, v)| *v)?;
                    (v == s).then(|| inp.get("x").copied()).flatten()
                })
        };
        assert_eq!(at(0), Some(1), "positional: x=1 at A(0) to advance to B");
        assert_eq!(at(1), Some(0), "positional: x=0 at B(1) to reach GOAL");
    }

    /// Phase 2b — a non-`REG op VALUE` / unresolvable atom is Inapplicable (the caller abstains),
    /// never a spurious strategy.
    #[test]
    fn env_strategy_inapplicable_on_non_atom() {
        assert!(matches!(
            exact_env_strategy(POSITIONAL_TRAP, "not a valid atom").expect("runs"),
            EnvStrategyOutcome::Inapplicable(_)
        ));
    }

    /// E-1 — does building SECOND, into a process already carrying another arena, inflate the
    /// APPLY-CALL count?
    ///
    /// **ONE ARM PER PROCESS, selected by `MUNUNU_E1_ARM`.** That is not a convenience — it is
    /// forced twice over:
    ///
    /// 1. **Arm 0 is "a process that never built `cm`".** Three arms in one process cannot deliver
    ///    it: by the time A and B run, the process HAS built `cm`; and if 0 runs first, A and B
    ///    then run in a process already churned by 0. My first draft had all three in one test and
    ///    was wrong on its own terms.
    /// 2. **The counters are not readable in-process.** `oxidd_rules_bdd`'s `StatCounters` is
    ///    private and `oxidd::bdd::print_stats()` returns `()`, printing to stderr — and it
    ///    `swap(0, ..)`s as it goes, so it is read-AND-RESET. A before/after delta inside one test
    ///    is not available at all.
    ///
    /// **What it decides.** The apply-call race is the only successor design either session has
    /// called both *measuring* and *repeatable*: apply calls reproduced BYTE-IDENTICALLY at load
    /// 1.7 and at load 4-6 (573,268 twice on `tlm_tx`). But `tlm_tx`'s interleaved BUILD is
    /// bimodal — 240 ms once, >4,791 ms twice at identical settings — and the fast run was 20x
    /// INSIDE its own deadline, so the deadline logic is not the cause. If that variance reaches
    /// the WORK, a work-based race inherits the defect it was meant to escape.
    ///
    /// **The mechanism, corrected once.** NOT "the challenger starts in an arena already holding
    /// the incumbent's nodes" — `bdd::new_manager` is called once per build, so each gets a fresh
    /// arena AND its own identically-sized apply cache. What is true is that the PROCESS holds two
    /// arenas at once. That costs wall time; whether it costs logical apply calls is the question.
    ///
    /// | arm | setup | |
    /// |---|---|---|
    /// | `0` | `il` alone, `cm` NEVER built | **the control** |
    /// | `A` | `cm` built and KEPT ALIVE, then `il` | two arenas resident |
    /// | `B` | `cm` built, DROPPED, then `il` | one arena, allocator churned |
    ///
    /// `A == B == 0` ⇒ immune, the race survives. `A > B == 0` ⇒ cache eviction under 2x
    /// footprint. **`A == B > 0` ⇒ allocator churn from having built `cm` AT ALL** — which nobody
    /// proposed, and which would survive every design that builds two orders in one process, the
    /// apply-call race included. Without arm 0 that outcome is invisible. (Arm 0 is a consumer agent's
    /// addition; I specified A/B with no control, one turn after writing that a control is what
    /// licenses reading the other rows.)
    ///
    /// **PRE-REGISTERED before any number exists:** byte-identical across repeats of the same arm
    /// is expected, and any non-zero spread is a FINDING, not a tolerance to absorb. A neighbouring
    /// quantity here already drifts — one property's peak read 7,980,029 / 7,979,366 / 7,979,343
    /// (0.009%) while a second in the same runs was byte-identical — so stability is per-quantity
    /// and must be established, not assumed. **A within-arm drift refutes the race's premise and
    /// makes the between-arm comparison meaningless; report it first.**
    ///
    /// ```text
    /// for arm in 0 A B; do for r in 1 2; do
    ///   MUNUNU_E1_ARM=$arm MUNUNU_BDD_STATS=1 \
    ///   cargo test -p mununu-core --lib --features oxidd-statistics \
    ///     probe_e1_apply_calls_by_arm -- --ignored --nocapture 2>&1 | grep -E "E-1|And"
    /// done; done
    /// ```
    #[test]
    #[ignore = "manual: E-1 probe: one arm per process via MUNUNU_E1_ARM=0|A|B; needs --features oxidd-statistics"]
    fn probe_e1_apply_calls_by_arm() {
        let arm = std::env::var("MUNUNU_E1_ARM").unwrap_or_else(|_| "0".into());
        let file = symbolic_shift_12();

        // Hold the incumbent for arm A so it is still ALIVE while the challenger builds; that is
        // the only difference between A and B, and it must outlive the measured build.
        let _incumbent = match arm.as_str() {
            "A" => Some(BddBitBlaster::build_with_keep_and_order(&file, None, false).expect("cm")),
            "B" => {
                // Built and dropped: one arena resident, but the allocator has been churned
                // through a full build and freed — which is NOT the same heap as one that never
                // saw it. Distinguishing that from arm 0 is arm B's whole purpose.
                drop(BddBitBlaster::build_with_keep_and_order(&file, None, false).expect("cm"));
                None
            }
            _ => None, // arm 0: the control — `cm` is never built in this process
        };

        // Reset the counters so what prints below covers the MEASURED build only. `print_stats`
        // is read-and-reset, so this discards everything the setup above accrued.
        #[cfg(feature = "oxidd-statistics")]
        {
            eprintln!("[E-1] (discarding setup counters for arm {arm})");
            oxidd::bdd::print_stats();
        }

        let il = BddBitBlaster::build_with_keep_and_order(&file, None, true).expect("il");
        let size = il.live_node_count();

        eprintln!("[E-1] arm={arm} interleaved build complete, live nodes={size}");
        eprintln!("[E-1] apply-call counters for the MEASURED build follow:");
        #[cfg(feature = "oxidd-statistics")]
        oxidd::bdd::print_stats();
        #[cfg(not(feature = "oxidd-statistics"))]
        eprintln!(
            "[E-1] *** built WITHOUT --features oxidd-statistics — no counters, arm is void ***"
        );

        drop(il);
    }

    /// A symbolic shift amount: the shape where the two orders differ most (65,537 nodes
    /// cell-major against 1 interleaved at 12 bits). Used as the reorder fixture because a
    /// small difference between arms is still legible against it.
    fn symbolic_shift_12() -> Btor2File {
        parser::parse(
            "1 sort bitvec 1\n2 sort bitvec 12\n3 state 2 x\n4 state 2 k\n5 zero 2\n\
             6 init 2 3 5\n7 srl 2 3 4\n8 next 2 3 7\n",
        )
        .expect("fixture parses")
    }

    /// B-1 REPRODUCER (2026-09-15): `0` must mean DISABLED on every budget knob.
    ///
    /// It used to mean three different things across four siblings. `MUNUNU_BDD_ITER_BUDGET=0`
    /// meant ZERO ITERATIONS — abstain immediately — because `.unwrap_or(default)` fires only on a
    /// PARSE FAILURE and `"0"` parses fine. A consumer set it expecting "disabled" and their
    /// failures went 2 -> 4 of 16.
    #[test]
    fn zero_means_disabled_on_every_budget_knob() {
        let (v, w) = resolve_budget(Some("0"), 1 << 20);
        assert_eq!(
            v,
            usize::MAX,
            "`0` must DISABLE the budget, never mean zero work"
        );
        assert!(
            w.is_none(),
            "`0` is a valid, documented value and must not warn"
        );

        for spaced in ["  0  ", "0\n"] {
            let (v, _) = resolve_budget(Some(spaced), 7);
            assert_eq!(v, usize::MAX, "{spaced:?} is still zero after trimming");
        }
    }

    /// An unset variable takes the default; a real value is honoured verbatim.
    #[test]
    fn an_unset_budget_takes_the_default_and_a_real_value_is_honoured() {
        assert_eq!(resolve_budget(None, 1 << 20).0, 1 << 20);
        assert_eq!(resolve_budget(Some("5000"), 1 << 20).0, 5000);
        assert!(resolve_budget(Some("5000"), 1 << 20).1.is_none());
    }

    /// An unparseable budget must WARN and say it is a config error — not be silently absorbed
    /// into the default. Same principle as `resolve_var_order`: an input that cannot mean what the
    /// user intended must be loud, precisely BECAUSE the fallback is sensible.
    #[test]
    fn an_unparseable_budget_warns_that_it_is_a_config_error() {
        for junk in ["1_000_000", "1e6", "abc", "-1", "10MB", ""] {
            let (v, w) = resolve_budget(Some(junk), 4242);
            let w = w.unwrap_or_else(|| panic!("{junk:?} must warn, not be silently absorbed"));
            assert_eq!(v, 4242, "{junk:?} falls back to the default");
            assert!(
                w.contains("CONFIG ERROR"),
                "{junk:?} must be named a config error, got: {w}"
            );
            assert!(
                w.contains("DISABLED"),
                "{junk:?}'s warning must state what `0` means, since that is the likely intent: {w}"
            );
        }
    }

    /// The DEFAULT is interleaved (2026-09-15 consumer sweep), and the aliases resolve.
    #[test]
    fn var_order_default_is_interleaved_and_cell_major_is_the_opt_out() {
        for unset in ["", "   ", "interleaved", "INTERLEAVED"] {
            let (interleave, warn) = BddBitBlaster::resolve_var_order(unset);
            assert!(
                interleave == VarOrder::Interleaved,
                "{unset:?} must give interleaved (the default)"
            );
            assert!(warn.is_none(), "{unset:?} is valid and must not warn");
        }
        for cm in [
            "cell-major",
            "cell_major",
            "cellmajor",
            "Cell-Major",
            " cell-major ",
        ] {
            let (interleave, warn) = BddBitBlaster::resolve_var_order(cm);
            assert!(
                interleave == VarOrder::CellMajor,
                "{cm:?} must give cell-major"
            );
            assert!(
                warn.is_none(),
                "{cm:?} is a valid spelling and must not warn"
            );
        }
    }

    /// REPRODUCER for the silent-config-error defect (2026-09-15).
    ///
    /// A mistyped order fell through to the default with NO diagnostic. In a consumer's
    /// `timeout`-gated lane that is a config error presenting as an engine finding: on a
    /// shift-dense cone the default is 46 s -> 710 s, the block crosses its budget, and the lane
    /// reports a TIMEOUT that is not a verdict. The value must be REJECTED LOUDLY even though
    /// the fallback is sensible — that is precisely why it must be loud.
    #[test]
    fn a_mistyped_var_order_warns_and_says_it_is_a_config_error() {
        for typo in [
            "cell_majr",
            "cellmajor!",
            "cell major",
            "interlaved",
            "sift",
            "0",
        ] {
            let (interleave, warn) = BddBitBlaster::resolve_var_order(typo);
            let w = warn.unwrap_or_else(|| panic!("{typo:?} must warn, not be silently absorbed"));
            assert!(
                w.contains("CONFIG ERROR"),
                "{typo:?} must be named a CONFIG ERROR rather than a fallback, got: {w}"
            );
            assert!(
                w.contains("cell-major") && w.contains("interleaved"),
                "{typo:?}'s warning must name BOTH valid spellings, got: {w}"
            );
            assert!(
                interleave == VarOrder::Interleaved,
                "an invalid value still gets the default order"
            );
        }
    }

    /// `auto` is retired: a no-op that WARNS, not an error — existing consumer invocations must
    /// keep working rather than start failing.
    #[test]
    fn retired_auto_is_a_warning_not_an_error_and_uses_the_default() {
        let (interleave, warn) = BddBitBlaster::resolve_var_order("auto");
        let w = warn.expect("`auto` must say it was retired rather than silently changing meaning");
        assert!(
            interleave == VarOrder::Interleaved,
            "retired `auto` falls back to the default (interleaved)"
        );
        assert!(w.contains("RETIRED"), "must state it is retired, got: {w}");
        assert!(
            w.contains("2 of 4"),
            "must state WHY it was retired so a reader need not find the doc, got: {w}"
        );
    }

    /// mununu#661 — the two-player path lifts the ENVIRONMENT input an atom reads (the one-player
    /// lever of mununu#656, which the game verbs used to skip): `o = q ∨ req` is realizable (the
    /// controller sets `grant`, `q′ = grant`, and `o` holds whatever `req` does), `a = q ∧ req` is
    /// not (the environment starves it). On the parent both were refused ("combinationally
    /// driven by primary input(s)").
    #[test]
    fn x661_the_game_verbs_lift_the_environment_input_an_atom_reads() {
        const ARBITER: &str = "1 sort bitvec 1\n2 input 1 grant\n3 input 1 req\n4 state 1 q\n\
                               5 zero 1\n6 init 1 4 5\n7 next 1 4 2\n8 or 1 4 3 o\n9 and 1 4 3 a\n\
                               10 eq 1 4 3 m\n11 uext 1 2 0 g\n";
        assert_eq!(
            exact_two_player_reach_realizable(ARBITER, "o == 1", &["grant"]),
            Ok(true),
            "`q ∨ req`: the controller reaches it by itself"
        );
        assert_eq!(
            exact_two_player_reach_realizable(ARBITER, "a == 1", &["grant"]),
            Ok(false),
            "`q ∧ req`: the environment holds `req` low forever"
        );
    }

    /// mununu#661 — the lifted input's next-frame value is quantified AFTER the controller's move
    /// (`∀env ∃ctrl ∀env_next`): `m = (q == req)` asks the controller to match the environment's
    /// input in the same frame, which the Mealy game never allows — unrealizable. A naive lift
    /// (`req$next` in the outer `∀env`) would let the controller read the next frame's `req` and
    /// set `grant = req$next`: realizable, an unsound flip.
    #[test]
    fn x661_a_lifted_environment_input_gives_the_controller_no_look_ahead() {
        const ARBITER: &str = "1 sort bitvec 1\n2 input 1 grant\n3 input 1 req\n4 state 1 q\n\
                               5 zero 1\n6 init 1 4 5\n7 next 1 4 2\n8 or 1 4 3 o\n9 and 1 4 3 a\n\
                               10 eq 1 4 3 m\n11 uext 1 2 0 g\n";
        assert_eq!(
            exact_two_player_reach_realizable(ARBITER, "m == 1", &["grant"]),
            Ok(false),
            "matching the environment's same-frame input is unrealizable; `true` here means the \
             controller saw `req$next`"
        );
        // The dual reading: the environment can force `m == 0` from every state.
        let f = crate::mu_calculus::parser::parse("mu X. ((m == 0) || <(ctrl = environment)> X)")
            .expect("formula");
        assert_eq!(
            exact_two_player_verdict(ARBITER, &f, &["grant"]),
            Ok(ExactVerdict::Holds),
            "the environment reaches a mismatch against every controller"
        );
    }

    /// mununu#661 — an atom over a CONTROLLABLE input stays refused on the game verbs, and the
    /// refusal says why.
    #[test]
    fn x661_an_atom_over_a_controllable_input_stays_refused_on_the_game_verbs() {
        const ARBITER: &str = "1 sort bitvec 1\n2 input 1 grant\n3 input 1 req\n4 state 1 q\n\
                               5 zero 1\n6 init 1 4 5\n7 next 1 4 2\n8 or 1 4 3 o\n9 and 1 4 3 a\n\
                               10 eq 1 4 3 m\n11 uext 1 2 0 g\n";
        let err = exact_two_player_reach_realizable(ARBITER, "g == 1", &["grant"])
            .expect_err("an atom over the controllable input is refused");
        assert!(
            err.contains("combinationally driven by primary input")
                && err.contains("controllable input is not sampled on the game verbs")
                && err.contains("register the input drives"),
            "{err}"
        );
    }

    /// mununu#642 — a narrowed leaf's bits are interleaved at their ORIGINAL index. `a` is read
    /// only through `a[7:4]` (narrowed to 4 bits by the bit-level cone), `b` whole; the
    /// interleaved order must put `a`'s bit `k` (originally bit `4+k`) right beside `b`'s bit
    /// `4+k`, not beside `b`'s bit `k` — the aligned structure the `hi_eq` compare rides on.
    /// On the parent, `a`'s bit 0 sat beside `b`'s bit 0.
    #[test]
    fn x642_a_narrowed_slice_is_interleaved_at_its_original_bit_index() {
        const TWO_REGS: &str = "1 sort bitvec 8\n2 sort bitvec 1\n3 sort bitvec 4\n4 state 1 a\n\
                                5 state 1 b\n6 zero 1\n7 init 1 4 6\n8 init 1 5 6\n9 next 1 4 4\n\
                                10 next 1 5 5\n11 slice 3 4 7 4\n12 slice 3 5 7 4\n\
                                13 eq 2 11 12 hi_eq\n14 eq 2 5 6 b_zero\n";
        let file = crate::adapter::btor2::parser::parse(TWO_REGS).expect("parse");
        let atoms = ["hi_eq".to_string(), "b_zero".to_string()];
        let cone = crate::adapter::btor2::dep_graph::bit_cone(&file, &atoms).expect("bit cone");
        let (narrowed, keep, bit_index) =
            crate::adapter::btor2::bit_blast::narrow_leaves(&file, &cone);
        assert_eq!(
            bit_index.get(&4).map(Vec::as_slice),
            Some(&[4u32, 5, 6, 7][..]),
            "a narrows to [7:4]"
        );
        assert!(!bit_index.contains_key(&5), "b is read whole");
        let bb = BddBitBlaster::build_with_keep_and_order(&narrowed, Some(&keep), true)
            .expect("build (parent order)");
        let bb_fixed =
            BddBitBlaster::build_with_keep_and_bit_index(&narrowed, Some(&keep), Some(&bit_index))
                .expect("build (original-index order)");
        let varnos = |bb: &BddBitBlaster, name: &str| -> Vec<VarNo> {
            bb.cells
                .iter()
                .find(|c| c.symbol == name)
                .expect(name)
                .varnos
                .clone()
        };
        let (a, b) = (varnos(&bb_fixed, "a"), varnos(&bb_fixed, "b"));
        assert_eq!((a.len(), b.len()), (4, 8));
        for k in 0..4 {
            assert_eq!(
                a[k] + 1,
                b[4 + k],
                "a's bit {k} (original bit {}) sits right before b's bit {}: a={a:?} b={b:?}",
                4 + k,
                4 + k
            );
        }
        // The un-indexed build (what the parent did): a's bit 0 beside b's bit 0.
        let (a0, b0) = (varnos(&bb, "a"), varnos(&bb, "b"));
        assert_eq!(
            a0[0] + 1,
            b0[0],
            "without the index the slice is misaligned: a={a0:?} b={b0:?}"
        );
    }
}

#[cfg(test)]
mod lever_gating_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Every [`AbstentionKind`] carries a distinct kebab-case report label — the recoverability
    /// verbs expose it as `exact_abstention` and a consumer keys on it, so two variants must never
    /// share one and no label may carry a character a JSON consumer would have to escape.
    #[test]
    fn abstention_kind_labels_are_distinct() {
        use AbstentionKind::*;
        let all = [
            BitCap,
            ArenaSafety,
            IterationBudget,
            Latency,
            Deadline,
            Cancelled,
            RefusedInputAtom,
            ReachDeclined,
            ArenaOverflow,
            Other,
        ];
        let labels: std::collections::BTreeSet<&str> = all.iter().map(|k| k.label()).collect();
        assert_eq!(
            labels.len(),
            all.len(),
            "two variants share a label: {labels:?}"
        );
        for label in &labels {
            assert!(
                label.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "label `{label}` is not kebab-case"
            );
        }
    }

    /// P0 — every abstention site's message classifies to one variant, pinned here so a new
    /// site (or a reworded message) that falls to `Other` shows up red on the author's machine.
    #[test]
    fn every_abstention_message_classifies() {
        let cases = [
            (
                "symbolic bit-blaster: cone of 300 register+input bits (> 192) after \
                 cone-of-influence restriction — abstained on the BIT CAP",
                AbstentionKind::BitCap,
            ),
            (
                "symbolic bit-blaster: abstained on the ARENA-SAFETY bound (2 of 1 ALLOCATED BDD \
                 nodes) at fixpoint step 3",
                AbstentionKind::ArenaSafety,
            ),
            (
                "symbolic bit-blaster: abstained on the ITERATION budget (1048577 > 1048576)",
                AbstentionKind::IterationBudget,
            ),
            (
                "symbolic bit-blaster: abstained on the fixpoint LATENCY bound (…)",
                AbstentionKind::Latency,
            ),
            (
                "symbolic bit-blaster: abstained on the OPT-IN WALL-CLOCK budget (fixpoint still \
                 iterating at 5 steps)",
                AbstentionKind::Deadline,
            ),
            (
                "symbolic bit-blaster: cancelled by the caller",
                AbstentionKind::Cancelled,
            ),
            (
                "exact MC: atom `x` is combinationally driven by primary input(s) `a`.",
                AbstentionKind::RefusedInputAtom,
            ),
            (
                "exact MC: atom references primary input `a`.",
                AbstentionKind::RefusedInputAtom,
            ),
            (
                "reach: declined on its time budget after 46 forward image steps",
                AbstentionKind::ReachDeclined,
            ),
            (
                "squaring: refused while computing the forward reachable set — 1 nodes past the \
                 0 budget; the relation does not compress",
                AbstentionKind::ReachDeclined,
            ),
            (
                "symbolic bit-blaster: BDD arena overflow while building the transition relation",
                AbstentionKind::ArenaOverflow,
            ),
            ("adapter/btor2/exact MC: parse error", AbstentionKind::Other),
        ];
        for (msg, want) in cases {
            assert_eq!(abstention_kind(msg), want, "{msg}");
        }
        assert!(AbstentionKind::ArenaSafety.is_retryable());
        assert!(AbstentionKind::Deadline.is_retryable());
        assert!(!AbstentionKind::BitCap.is_retryable());
        assert!(!AbstentionKind::RefusedInputAtom.is_retryable());
        assert!(!AbstentionKind::Cancelled.is_retryable());
    }

    /// `a` rises after reset, `b` never does; `01` / `11` are unreachable.
    const UNREACHABLE: &str = "1 sort bitvec 1\n2 zero 1\n3 one 1\n4 state 1 a\n5 state 1 b\n\
                               6 init 1 4 2\n7 init 1 5 2\n8 next 1 4 3\n9 next 1 5 5\n";

    fn ag_b_is_0() -> Formula {
        crate::mu_calculus::parser::parse("nu X. ((b == 0) && [] X)").expect("parses")
    }

    #[test]
    fn the_ladder_decides_the_easy_case_on_its_first_stage() {
        let out = exact_ladder(
            UNREACHABLE,
            &ag_b_is_0(),
            &std::collections::HashSet::new(),
            &ExactSymbolicOptions::default(),
            None,
            None,
        );
        assert_eq!(
            out.result.as_ref().map(|(v, _)| *v).ok(),
            Some(ExactVerdict::Holds)
        );
        assert_eq!(out.stage, LADDER_STAGE_UNRESTRICTED);
        // The session's prepare notes (the cone width) ride along; no STAGE abstained.
        assert!(
            !out.notes.iter().any(|n| n.starts_with("stage ")),
            "{:?}",
            out.notes
        );
    }

    /// A zero first-stage slice forces the deadline abstention; the restriction then installs
    /// (the reachable set closes in two steps) and the restricted fixpoint decides — the same
    /// verdict as the unrestricted one, attributed to the restricted stage.
    #[test]
    fn the_ladder_falls_through_to_the_restricted_stage_and_keeps_the_verdict() {
        let out = exact_ladder_with(
            UNREACHABLE,
            &ag_b_is_0(),
            &std::collections::HashSet::new(),
            &ExactSymbolicOptions::default(),
            None,
            None,
            std::time::Duration::ZERO,
        );
        assert_eq!(
            out.result.as_ref().map(|(v, _)| *v).ok(),
            Some(ExactVerdict::Holds)
        );
        assert_eq!(out.stage, LADDER_STAGE_RESTRICTED, "{:?}", out.notes);
        let stages: Vec<&String> = out
            .notes
            .iter()
            .filter(|n| n.starts_with("stage "))
            .collect();
        assert_eq!(stages.len(), 1, "{:?}", out.notes);
        assert_eq!(abstention_kind(stages[0]), AbstentionKind::Deadline);
    }

    #[test]
    fn a_zero_budget_abstains_on_the_first_stage_without_trying_the_restriction() {
        let out = exact_ladder_with(
            UNREACHABLE,
            &ag_b_is_0(),
            &std::collections::HashSet::new(),
            &ExactSymbolicOptions::default(),
            Some(std::time::Duration::ZERO),
            None,
            std::time::Duration::ZERO,
        );
        assert!(out.result.is_err());
        assert_eq!(out.stage, LADDER_STAGE_UNRESTRICTED);
        let stages: Vec<&String> = out
            .notes
            .iter()
            .filter(|n| n.starts_with("stage "))
            .collect();
        assert_eq!(stages.len(), 1, "{:?}", out.notes);
    }

    #[test]
    fn a_cancelled_session_abstains_with_the_cancelled_kind() {
        let mut session = ExactSession::prepare(
            UNREACHABLE,
            &ag_b_is_0(),
            &std::collections::HashSet::new(),
            &ExactSymbolicOptions::default(),
        )
        .expect("prepares");
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        session.model_mut().set_cancel(flag);
        let err = session
            .attempt(&AttemptOptions::from_options(
                &ExactSymbolicOptions::default(),
            ))
            .expect_err("cancelled");
        assert_eq!(abstention_kind(&err), AbstentionKind::Cancelled);
        // mununu#1186 — the flag does not say why it went up, so neither does the text.
        assert_eq!(err, "symbolic bit-blaster: cancelled by the caller");
    }
}

#[cfg(test)]
mod open_items_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A 200-bit register held at its init value 1: over the default cap (192), under the ceiling.
    const WIDE_HELD: &str = "1 sort bitvec 200\n2 one 1\n3 state 1 x\n4 init 1 3 2\n5 next 1 3 3\n";

    fn ag_x_nonzero() -> Formula {
        crate::mu_calculus::parser::parse("nu X. ((x != 0) && [] X)").expect("parses")
    }

    #[test]
    fn the_cap_ladder_retries_a_bit_cap_abstention_at_the_ceiling() {
        let none = std::collections::HashSet::new();
        let plain = exact_ladder(
            WIDE_HELD,
            &ag_x_nonzero(),
            &none,
            &ExactSymbolicOptions::default(),
            None,
            None,
        );
        let err = plain
            .result
            .as_ref()
            .err()
            .cloned()
            .expect("over the default cap");
        assert_eq!(abstention_kind(&err), AbstentionKind::BitCap, "{err}");
        let opts = ExactSymbolicOptions {
            cap_ladder: true,
            ..Default::default()
        };
        let raised = exact_ladder(WIDE_HELD, &ag_x_nonzero(), &none, &opts, None, None);
        assert_eq!(
            raised.result.as_ref().map(|(v, _)| *v).ok(),
            Some(ExactVerdict::Holds),
            "{:?}",
            raised.notes
        );
        assert!(
            raised.notes.iter().any(|n| n.starts_with("cap ladder:")),
            "{:?}",
            raised.notes
        );
    }

    /// A 200-bit register held at 1 under `AG (x == 0)`: VIOLATED through the cap ladder, and the
    /// witness is omitted (a cell wider than `u128`) instead of a wrapped shift into a wrong
    /// minterm — the wall-class matrix caught the overflow panic on the first run.
    #[test]
    fn a_cell_wider_than_u128_gets_a_verdict_and_no_witness() {
        let f = crate::mu_calculus::parser::parse("nu X. ((x == 0) && [] X)").expect("parses");
        let opts = ExactSymbolicOptions {
            cap_ladder: true,
            ..Default::default()
        };
        let out = exact_ladder(
            WIDE_HELD,
            &f,
            &std::collections::HashSet::new(),
            &opts,
            None,
            None,
        );
        let (v, witness) = out.result.expect("decides through the cap ladder");
        assert_eq!(v, ExactVerdict::Violated);
        assert!(witness.is_none(), "no u128 witness for a 200-bit cell");
    }

    /// `μY. ((Z ∧ q) ∨ ◇Y)` under `νZ`: the seed mentions the outer variable and is still a
    /// squaring shape (free of `Y`), where the closed-only rule left it a chain walk.
    #[test]
    fn the_squaring_seed_may_mention_the_outer_fixpoint_variable() {
        let f = crate::mu_calculus::parser::parse("nu Z. (p && <> (mu Y. ((Z && q) || <> Y)))")
            .expect("parses");
        let ctx = EvalCtx::new(&f, true);
        let (var, body) = f
            .nodes()
            .iter()
            .find_map(|n| match n {
                MuNode::Mu { var, body } => Some((*var, *body)),
                _ => None,
            })
            .expect("the inner mu");
        let (seed, greatest) =
            pure_reach_shape(&f, body, var, &ctx).expect("the inner EU is a squaring shape");
        assert!(!greatest);
        assert!(
            matches!(f.node(seed), MuNode::And(_, _)),
            "the seed is `Z && q`"
        );
    }

    /// The justice verb's fair-EG inner `EU` (`verify::fairness::fair_eg` with a `State`
    /// assumption and `q = true`) is a squaring shape: the LIVE counter class decides through the
    /// closure only if this holds, and the encoder's `(true ∧ ◇Y)` spelling used to defeat it.
    #[test]
    fn the_fair_eg_inner_eu_is_a_squaring_shape() {
        use crate::verify::fairness::{Assumption, fair_eg};
        let text = format!(
            "!({})",
            fair_eg(
                "true",
                &[Assumption::State {
                    atom: "l == 1".to_string()
                }]
            )
        );
        let f = crate::mu_calculus::parser::parse(&text).expect("parses");
        let ctx = EvalCtx::new(&f, true);
        let (var, body) = f
            .nodes()
            .iter()
            .find_map(|n| match n {
                MuNode::Mu { var, body } => Some((*var, *body)),
                _ => None,
            })
            .expect("the inner mu");
        let (seed, greatest) =
            pure_reach_shape(&f, body, var, &ctx).expect("the fair-EG inner EU squares");
        assert!(!greatest);
        assert!(
            matches!(f.node(seed), MuNode::And(_, _)),
            "the seed is `Z && l`"
        );
    }

    /// `circuit` resolves, ranks the root's leaf first, and gives the same verdict as the default.
    #[test]
    fn the_circuit_order_resolves_and_keeps_the_verdict() {
        assert_eq!(
            BddBitBlaster::resolve_var_order("circuit").0,
            VarOrder::Circuit
        );
        let src = "1 sort bitvec 1\n2 zero 1\n3 one 1\n4 state 1 a\n5 state 1 b\n6 init 1 4 2\n\
                   7 init 1 5 2\n8 next 1 4 3\n9 next 1 5 5\n10 output 5 b\n";
        let file = crate::adapter::btor2::parser::parse(src).expect("parses");
        let rank = circuit_visit_rank(&file);
        assert_eq!(rank.get(&5), Some(&0), "b is the root's leaf: {rank:?}");
        let f = crate::mu_calculus::parser::parse("nu X. (p && [] X)").expect("parses");
        for order in [VarOrder::Interleaved, VarOrder::Circuit] {
            let bb = BddBitBlaster::build_inner(&file, None, order, None, None).expect("builds");
            let model = bb.exact_model().unwrap();
            let b_is_0 = bb
                .predicate_bdd(
                    &crate::adapter::btor2::predicate_expr::parse_predicate_expr("b == 0")
                        .expect("expr"),
                )
                .expect("bdd");
            let atoms: HashMap<&str, BDDFunction> = HashMap::from([("p", b_is_0)]);
            let sat = model.evaluate(&f, &atoms).expect("evaluates");
            let init = bb.initial_state_bdd(&file).expect("init");
            assert!(
                init.and(&sat.not().unwrap()).unwrap() == *model.ff(),
                "{order:?}: AG (b == 0) holds from init"
            );
        }
    }

    /// A `bits`-wide counter: `stall` = count up and hold at the top (the LIVE `cucnt*ro` shape),
    /// else wrap; `gated` adds an `en` input that holds the count when low, under the constraint
    /// `cnt != 7` (so a path cannot pass 7).
    fn counter_btor2(bits: u32, stall: bool, gated: bool) -> String {
        let top = (1u64 << bits) - 1;
        let mut s = format!(
            "1 sort bitvec 1\n2 sort bitvec {bits}\n3 state 2 cnt\n4 zero 2\n5 init 2 3 4\n\
             6 constd 2 {top}\n7 eq 1 3 6\n8 one 2\n9 add 2 3 8\n"
        );
        // 10: the stepped value (held at the top when `stall`).
        s += if stall {
            "10 ite 2 7 3 9\n"
        } else {
            "10 add 2 9 4\n"
        };
        if gated {
            s += "11 input 1 en\n12 ite 2 11 10 3\n13 next 2 3 12\n14 constd 2 7\n15 eq 1 3 14\n\
                  16 not 1 15\n17 constraint 16\n";
        } else {
            s += "11 next 2 3 10\n";
        }
        s
    }

    fn cnt_is(bb: &BddBitBlaster, value: u64) -> BDDFunction {
        bb.predicate_bdd(&PredicateExpr::Cmp {
            register: "cnt".into(),
            op: CmpOp::Eq,
            value,
        })
        .expect("atom")
    }

    /// The detector sees the verb's real spelling — `!(fair_eg("true", …))` with two state
    /// assumptions — and not `E_C G q` for `q ≠ true`, whose step is `(q ∧ ◇Y)`.
    #[test]
    fn the_fair_eg_nu_is_the_fair_cycle_shape() {
        use crate::verify::fairness::{Assumption, fair_eg};
        let two = [
            Assumption::State {
                atom: "l0 == 1".to_string(),
            },
            Assumption::State {
                atom: "l1 == 1".to_string(),
            },
        ];
        let outer_nu = |f: &Formula| {
            f.nodes()
                .iter()
                .find_map(|n| match n {
                    MuNode::Nu { var, body } => Some((*var, *body)),
                    _ => None,
                })
                .expect("the nu")
        };
        let f = crate::mu_calculus::parser::parse(&format!("!({})", fair_eg("true", &two)))
            .expect("parses");
        let ctx = EvalCtx::new(&f, true);
        let (var, body) = outer_nu(&f);
        let lits = fair_eg_shape(&f, body, var, &ctx).expect("the fair-EG shape");
        assert_eq!(lits.len(), 2);
        for l in lits {
            assert!(ctx.closed[l.0], "a literal is a closed state predicate");
        }
        let g = crate::mu_calculus::parser::parse(&fair_eg("!(p == 1)", &two)).expect("parses");
        let ctx = EvalCtx::new(&g, true);
        let (var, body) = outer_nu(&g);
        assert!(
            fair_eg_shape(&g, body, var, &ctx).is_none(),
            "`E_C G q` with `q ≠ true` is not the shape"
        );
    }

    /// The fair cycle read off the closure is the set the Emerson–Lei iteration computes — on a
    /// stalling counter (no cycle through any value but the top), a wrapping one (every value on
    /// the one cycle), one and two literals, and a gated counter under a constraint whose fair
    /// set is a proper subset of the states.
    #[test]
    fn the_fair_cycle_off_the_closure_equals_the_iteration() {
        use crate::verify::fairness::{Assumption, fair_eg};
        // (name, stall, gated, literals as (value, negated), a (no-fair-path, fair-path) pair)
        type Case = (
            &'static str,
            bool,
            bool,
            &'static [(u64, bool)],
            (Option<u64>, Option<u64>),
        );
        let cases: [Case; 7] = [
            ("stall, top", true, false, &[(63, false)], (None, Some(0))),
            // `cnt != 63` — the LIVE `cucnt*ro` literal: the ν peels one value per iteration.
            (
                "stall, not the top",
                true,
                false,
                &[(63, true)],
                (Some(0), None),
            ),
            (
                "stall, below the top",
                true,
                false,
                &[(5, false)],
                (Some(0), None),
            ),
            (
                "wrap, one value",
                false,
                false,
                &[(0, false)],
                (None, Some(9)),
            ),
            (
                "wrap, two values",
                false,
                false,
                &[(0, false), (5, false)],
                (None, Some(9)),
            ),
            (
                "stall, top and another",
                true,
                false,
                &[(63, false), (1, false)],
                (Some(0), None),
            ),
            // Gated under `cnt != 7`: from 3 the count cannot pass 7, so it never sees 15; from 9
            // it can climb to 15 and hold there (`en` low) — a fair cycle.
            (
                "gated, top",
                false,
                true,
                &[(15, false)],
                (Some(3), Some(9)),
            ),
        ];
        for (name, stall, gated, literals, witness) in cases {
            let bits = if gated { 4 } else { 6 };
            let file = crate::adapter::btor2::parser::parse(&counter_btor2(bits, stall, gated))
                .expect("parses");
            let bb = BddBitBlaster::build(&file).expect("builds");
            let names: Vec<String> = (0..literals.len()).map(|k| format!("l{k}")).collect();
            let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
            for (k, &(v, _)) in literals.iter().enumerate() {
                atoms.insert(names[k].as_str(), cnt_is(&bb, v));
            }
            let assumptions: Vec<Assumption> = names
                .iter()
                .zip(literals)
                .map(|(n, &(_, negated))| Assumption::State {
                    atom: if negated {
                        format!("!({n})")
                    } else {
                        n.clone()
                    },
                })
                .collect();
            let formula =
                crate::mu_calculus::parser::parse(&fair_eg("true", &assumptions)).expect("parses");
            let plain = bb.exact_model().unwrap().with_squaring(false);
            let by_iteration = plain.evaluate(&formula, &atoms).expect("iteration");
            let forced = bb.exact_model().unwrap().with_squaring_after_iters(0);
            let by_closure = forced.evaluate(&formula, &atoms).expect("closure");
            assert!(
                by_iteration == by_closure,
                "{name}: the fair cycle off the closure differs from the iteration"
            );
            assert!(
                forced.iteration_count() < plain.iteration_count() || plain.iteration_count() < 8,
                "{name}: forced {} vs plain {} iterations",
                forced.iteration_count(),
                plain.iteration_count()
            );
            let (no, yes) = witness;
            if let Some(no) = no {
                assert!(
                    cnt_is(&bb, no).and(&by_closure).unwrap() == *forced.ff(),
                    "{name}: no fair path from {no}"
                );
            }
            if let Some(yes) = yes {
                assert!(
                    cnt_is(&bb, yes).and(&by_closure.not().unwrap()).unwrap() == *forced.ff(),
                    "{name}: a fair path from {yes}"
                );
            }
        }
    }

    /// An `n`-bit stalling ripple counter out of 1-bit latches (the AIGER shape), the latches laid
    /// out MSB-first in the file — the order an AIG writer may well emit, and the one under which
    /// the closure's bounded-difference relations are not linear. Justice `!(all ones)`.
    fn ripple_counter_btor2(n: usize) -> String {
        let id = |j: usize| 4 + (n - 1 - j); // state b_j; file order is b_{n-1}, …, b_0
        let mut s = String::from("1 sort bitvec 1\n2 zero 1\n3 one 1\n");
        for j in (0..n).rev() {
            s += &format!("{} state 1 b{j}\n", id(j));
        }
        let mut next_id = 4 + n;
        for j in (0..n).rev() {
            s += &format!("{next_id} init 1 {} 2\n", id(j));
            next_id += 1;
        }
        // carry_j = b_0 ∧ … ∧ b_{j-1}; carry_0 = 1; all_ones = carry_{n-1} ∧ b_{n-1}.
        let mut carry = vec![3usize];
        for j in 0..n {
            let prev = *carry.last().unwrap();
            s += &format!("{next_id} and 1 {prev} {}\n", id(j));
            carry.push(next_id);
            next_id += 1;
        }
        let all_ones = *carry.last().unwrap();
        let mut nexts = Vec::with_capacity(n);
        for (j, &carry_j) in carry.iter().enumerate().take(n) {
            s += &format!("{next_id} xor 1 {} {carry_j}\n", id(j));
            let toggled = next_id;
            next_id += 1;
            s += &format!("{next_id} ite 1 {all_ones} {} {toggled}\n", id(j));
            nexts.push(next_id);
            next_id += 1;
        }
        for (j, &nx) in nexts.iter().enumerate() {
            s += &format!("{next_id} next 1 {} {nx}\n", id(j));
            next_id += 1;
        }
        s += &format!("{next_id} not 1 {all_ones}\n");
        s += &format!("{} justice 1 {next_id}\n", next_id + 1);
        s
    }

    /// For an all-1-bit-state design the Squarer orders its relation by the circuit rank
    /// (`ExactModel::squarer_rank`), and the fair cycle it reads off the closure is the set the
    /// iteration computes — on a ripple counter laid out MSB-first, where the engine's file order
    /// is the significance-reversed one.
    #[test]
    fn the_squarer_takes_the_circuit_rank_on_one_bit_latches_and_keeps_the_set() {
        use crate::verify::fairness::{Assumption, fair_eg};
        let n = 10usize;
        let file = crate::adapter::btor2::parser::parse(&ripple_counter_btor2(n)).expect("parses");
        let bb = BddBitBlaster::build(&file).expect("builds");
        let all_ones = (0..n).fold(bb.tt.clone(), |acc, j| {
            acc.and(
                &bb.predicate_bdd(&PredicateExpr::Cmp {
                    register: format!("b{j}"),
                    op: CmpOp::Eq,
                    value: 1,
                })
                .expect("atom"),
            )
            .unwrap()
        });
        let atoms: HashMap<&str, BDDFunction> = HashMap::from([("l0", all_ones)]);
        let formula = crate::mu_calculus::parser::parse(&fair_eg(
            "true",
            &[Assumption::State {
                atom: "!(l0)".to_string(),
            }],
        ))
        .expect("parses");
        let plain = bb.exact_model().unwrap().with_squaring(false);
        let by_iteration = plain.evaluate(&formula, &atoms).expect("iteration");
        let forced = bb.exact_model().unwrap().with_squaring_after_iters(0);
        assert!(
            forced.squarer_rank.is_some(),
            "every state cell is 1 bit: the Squarer is ranked by the circuit"
        );
        let ranks = forced.squarer_rank.as_ref().unwrap();
        assert_eq!(ranks.len(), n);
        let by_closure = forced.evaluate(&formula, &atoms).expect("closure");
        assert!(by_iteration == by_closure, "same set");
        assert!(
            by_closure == *forced.ff(),
            "no path leaves the top infinitely often"
        );
        assert!(
            plain.iteration_count() > 2_000 && forced.iteration_count() < 100,
            "iteration {} vs closure {}",
            plain.iteration_count(),
            forced.iteration_count()
        );
        // A multi-bit cell is ordered by the engine's levels, not the rank.
        let wide =
            crate::adapter::btor2::parser::parse(&counter_btor2(6, true, false)).expect("parses");
        let bbw = BddBitBlaster::build(&wide).expect("builds");
        assert!(bbw.exact_model().unwrap().squarer_rank.is_none());
    }

    /// The default threshold: a 13-bit stalling counter with the LIVE literal `cnt != top` costs
    /// the iteration ≈ 3 · 2^13 charged steps (one outer peel plus a two-step inner EU per
    /// value); the rescue fires once the ν passes 4,096 iterations and the total stays near
    /// 3 · 4,096.
    #[test]
    fn the_fair_eg_rescue_fires_at_the_default_threshold() {
        use crate::verify::fairness::{Assumption, fair_eg};
        let file =
            crate::adapter::btor2::parser::parse(&counter_btor2(13, true, false)).expect("parses");
        let bb = BddBitBlaster::build(&file).expect("builds");
        let atoms: HashMap<&str, BDDFunction> = HashMap::from([("l0", cnt_is(&bb, 8191))]);
        let formula = crate::mu_calculus::parser::parse(&fair_eg(
            "true",
            &[Assumption::State {
                atom: "!(l0)".to_string(),
            }],
        ))
        .expect("parses");
        let plain = bb.exact_model().unwrap().with_squaring(false);
        let by_iteration = plain.evaluate(&formula, &atoms).expect("iteration");
        let rescued = bb.exact_model().unwrap();
        let by_rescue = rescued.evaluate(&formula, &atoms).expect("rescue");
        assert!(by_iteration == by_rescue);
        assert!(
            by_rescue == *rescued.ff(),
            "no path leaves the top infinitely often"
        );
        assert!(
            plain.iteration_count() > 24_000,
            "the iteration peels the counter: {}",
            plain.iteration_count()
        );
        assert!(
            rescued.iteration_count() < 13_000,
            "the rescue replaces the peel: {}",
            rescued.iteration_count()
        );
    }

    // mununu#730 — an OxiDD apply that exhausts the arena INSIDE the evaluator (here the `¬` of a
    // predicate whose BDD fills half the arena) must be the attributed NODE-budget abstention,
    // not a panic. The design compares a 10-bit register with the bit-REVERSE of another through
    // one `eq`: under the interleaved order every pair `(a[i], b[9-i])` straddles the middle, so
    // the BDD is Θ(2^10) nodes — large enough that its complement does not fit beside it in a
    // small arena, small enough that the build does. The arena is scanned because the exact node
    // counts are OxiDD's: the test asserts that NO size panics and that at least one size
    // abstains at EVALUATION time (the build is left outside the unwind guard — it has its own).
    #[test]
    fn an_arena_exhausted_inside_the_evaluator_abstains_instead_of_panicking() {
        const REVERSED_EQ: &str = "\
1 sort bitvec 10
2 state 1 a
3 state 1 b
4 next 1 2 2
5 next 1 3 3
6 sort bitvec 1
7 slice 6 3 0 0
8 slice 6 3 1 1
9 slice 6 3 2 2
10 slice 6 3 3 3
11 slice 6 3 4 4
12 slice 6 3 5 5
13 slice 6 3 6 6
14 slice 6 3 7 7
15 slice 6 3 8 8
16 slice 6 3 9 9
17 sort bitvec 2
18 concat 17 7 8
19 sort bitvec 3
20 concat 19 18 9
21 sort bitvec 4
22 concat 21 20 10
23 sort bitvec 5
24 concat 23 22 11
25 sort bitvec 6
26 concat 25 24 12
27 sort bitvec 7
28 concat 27 26 13
29 sort bitvec 8
30 concat 29 28 14
31 sort bitvec 9
32 concat 31 30 15
33 concat 1 32 16
34 eq 6 2 33 big
35 bad 34
";
        let file = crate::adapter::btor2::parser::parse(REVERSED_EQ).expect("parse");
        let formula = crate::mu_calculus::parser::parse("!BIG").expect("formula");
        let mut evaluation_abstained = Vec::new();
        let mut evaluated = Vec::new();
        let mut build_did_not_fit = Vec::new();
        for arena in (1_024..=24_576).step_by(512) {
            ARENA_NODES_OVERRIDE.with(|c| c.set(Some(arena)));
            let bb = match BddBitBlaster::build(&file) {
                Ok(bb) => bb,
                Err(_) => {
                    ARENA_NODES_OVERRIDE.with(|c| c.set(None));
                    build_did_not_fit.push(arena);
                    continue;
                }
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let big = bb.resolve(Operand(34))?.into_iter().next().expect("1-bit");
                let model = bb.exact_model().unwrap();
                let mut atoms: HashMap<&str, BDDFunction> = HashMap::new();
                atoms.insert("BIG", big);
                model.evaluate(&formula, &atoms).map(|_| ())
            }));
            ARENA_NODES_OVERRIDE.with(|c| c.set(None));
            match outcome {
                Err(_) => panic!("arena {arena}: the evaluator PANICKED instead of abstaining"),
                Ok(Err(msg)) if msg.contains("arena exhausted") => evaluation_abstained.push(arena),
                Ok(Err(msg)) => panic!("arena {arena}: unexpected error: {msg}"),
                Ok(Ok(())) => evaluated.push(arena),
            }
        }
        assert!(
            !evaluated.is_empty(),
            "no arena in the scan fit the design — widen the scan (build failed at {build_did_not_fit:?})"
        );
        assert!(
            !evaluation_abstained.is_empty(),
            "no arena in the scan exhausted inside the `¬` — the reproducer did not reach the \
             defect (built at {build_did_not_fit:?}, evaluated at {evaluated:?})"
        );
    }

    // M1 (docs/policies/failure-paths.md Rule 2) — the CUBE path's twin of the test above: the
    // abstract relation, its evaluator and the per-cube readers (`feasible_cubes`, `verdict_at`,
    // `may_targets`) run under an arena a 10-bit incrementer with eight predicates can exhaust.
    // The arena is scanned because the node counts are OxiDD's; the test asserts that NO size
    // panics (every OxiDD apply on the path goes through `oom(..)?`), that at least one size
    // decides, and that at least one size abstains with the attributed reason.
    #[test]
    fn an_arena_exhausted_in_the_cube_path_abstains_instead_of_panicking() {
        const INCREMENTER: &str = "\
1 sort bitvec 10
2 state 1 a
3 one 1
4 add 1 2 3
5 next 1 2 4
6 zero 1
7 init 1 2 6
";
        let file = crate::adapter::btor2::parser::parse(INCREMENTER).expect("parse");
        let predicates: Vec<PredicateExpr> = (0..8)
            .map(|v| PredicateExpr::Cmp {
                register: "a".into(),
                op: CmpOp::Eq,
                value: v,
            })
            .collect();
        let names: Vec<String> = (0..8).map(|i| format!("P{i}")).collect();
        let formula = crate::mu_calculus::parser::parse("mu Z. (P0 || <> Z)").expect("formula");
        let (mut decided, mut abstained, mut build_did_not_fit) =
            (Vec::new(), Vec::new(), Vec::new());
        for arena in (512..=16_384).step_by(256) {
            ARENA_NODES_OVERRIDE.with(|c| c.set(Some(arena)));
            let bb = match BddBitBlaster::build(&file) {
                Ok(bb) => bb,
                Err(_) => {
                    ARENA_NODES_OVERRIDE.with(|c| c.set(None));
                    build_did_not_fit.push(arena);
                    continue;
                }
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let rel = bb.abstract_relation(&predicates, Some(MustSemantics::ForallExists))?;
                let v = rel.evaluate(&formula, &names)?;
                let mut trits = Vec::new();
                for cube in rel.feasible_cubes()? {
                    trits.push(rel.verdict_at(&v, cube)?);
                    let _ = rel.may_targets(cube)?;
                }
                Ok::<Vec<Trit>, String>(trits)
            }));
            ARENA_NODES_OVERRIDE.with(|c| c.set(None));
            match outcome {
                Err(_) => panic!("arena {arena}: the cube path PANICKED instead of abstaining"),
                Ok(Err(msg)) if msg.contains("arena exhausted") || msg.contains("NODE budget") => {
                    abstained.push(arena)
                }
                Ok(Err(msg)) => panic!("arena {arena}: unexpected error: {msg}"),
                Ok(Ok(trits)) => {
                    // `a` counts 0, 1, 2, …: `EF (a == 0)` is definite-true from the initial cube
                    // only, and false from every other reachable one once `a` has left 0.
                    assert!(!trits.is_empty(), "arena {arena}: no feasible cube");
                    decided.push(arena)
                }
            }
        }
        assert!(
            !decided.is_empty(),
            "no arena in the scan fit the design — widen the scan (build failed at {build_did_not_fit:?})"
        );
        assert!(
            !abstained.is_empty(),
            "no arena in the scan exhausted inside the cube path — the reproducer did not reach the \
             class (built at {build_did_not_fit:?}, decided at {decided:?})"
        );
    }

    // PR A5 — `init s = -zero` (BTOR2's bit-not shorthand on the init value) is `s = 1`, so
    // `bad = s` is reachable at step 0 (rIC3 SAT, native BMC depth 0). Read by its absolute id
    // the init pinned `s` to 0 and the exact engine answered UNREACHABLE — the portfolio's
    // contradiction alarm was the only symptom.
    #[test]
    fn a_negated_init_value_keeps_its_sign_in_the_initial_state() {
        const NEGATED_INIT: &str =
            "1 sort bitvec 1\n2 zero 1\n3 state 1 s\n4 init 1 3 -2\n5 next 1 3 3\n6 bad 3\n";
        assert_eq!(exact_bad_reachable(NEGATED_INIT), Ok(true));
        // The un-negated twin is the safe one.
        const PLAIN_INIT: &str =
            "1 sort bitvec 1\n2 zero 1\n3 state 1 s\n4 init 1 3 2\n5 next 1 3 3\n6 bad 3\n";
        assert_eq!(exact_bad_reachable(PLAIN_INIT), Ok(false));
    }

    /// mununu#1121 — REPRODUCER: a declared controllable input that is not a primary input
    /// is refused naming the unknown name and the primary inputs plainly; on the parent both
    /// lists were the Rust `Debug` form (`["nope"]` / `["go"]`).
    #[test]
    fn x1121_an_unknown_controllable_input_lists_the_primary_inputs_by_name() {
        let src = "1 sort bitvec 1\n2 sort bitvec 3\n3 input 1 go\n4 state 2 a\n5 state 1 b\n6 zero 2\n\
                   7 zero 1\n8 init 2 4 6\n9 init 1 5 7\n10 one 2\n11 add 2 4 10\n12 ite 2 3 11 4\n\
                   13 next 2 4 12\n14 constd 2 7\n15 eq 1 4 14\n16 not 1 5\n17 ite 1 15 16 5\n18 next 1 5 17\n";
        let formula =
            crate::mu_calculus::parser::parse("nu X. ((a == 0) && [] X)").expect("parses");
        let controllable: std::collections::HashSet<String> =
            ["nope".to_string()].into_iter().collect();
        let err = ExactSession::prepare(
            src,
            &formula,
            &controllable,
            &ExactSymbolicOptions::default(),
        )
        .err()
        .expect("an unknown controllable input is refused");
        assert!(
            err.contains("declared controllable input(s) nope are not primary inputs"),
            "{err}"
        );
        assert!(err.contains("(primary inputs: go)"), "{err}");
        assert!(!err.contains("[\""), "{err}");
    }
}

//! H.O.1b (2026-06-29) — emit the H.O safety fragment as a BTOR2 `bad` monitor.
//!
//! The external model checker ([`crate::adapter::btormc`], H.O.1a) decides a
//! BTOR2 `bad` property: a reachable `bad` ⇒ VIOLATED, an unreachable one (proven
//! by k-induction) ⇒ SAFE. This module turns the same safety fragment the
//! internal oracle ([`crate::adapter::btor2::concrete_oracle`]) checks — `AG`
//! over a state/input atom, and the `ante |=> cons` implication — into that
//! `bad` line. A `bad` monitors the property's NEGATION (the violation), so:
//!
//! - **`AG (signal ⋈ value)`** → `bad = !(signal ⋈ value)` (the negated
//!   comparison). A reachable state breaking the invariant makes `bad` true.
//! - **`ante |=> cons`** (= `AG (ante → AX cons)`) → a 1-bit latch
//!   `mununu_ante_prev` (init 0, `next = ante`) plus
//!   `bad = mununu_ante_prev && !(cons)`. When the antecedent held last cycle and
//!   the consequent fails now, `bad` fires — the standard `|=>` safety-monitor
//!   construction.
//!
//! The augmentation works at the BTOR2 **text** level (append lines with fresh
//! NIDs above the current max), mirroring
//! [`crate::adapter::btor2::shadow::augment_with_past_shadows`] and
//! [`crate::adapter::btor2::pin`] so it composes with anything that re-parses the
//! text (bit-blast, the lift, the model checker).
//!
//! **btormc input-ordering note.** `btormc` enforces that an `init sid state val`
//! line has `state_nid > val_nid` (the init value's const is declared before the
//! state). Yosys' `write_btor` output satisfies this, so real lifted designs feed
//! straight into [`crate::adapter::btormc::run_btormc`]. This emitter only ever
//! APPENDS lines (its own `init` for the latch puts `zero` before the state by
//! construction), so it never breaks a compatible input — but it does not rewrite
//! a pre-existing btormc-incompatible `init` either (mununu's own parser is
//! lenient about that ordering; some hand-written fixtures rely on it). The H.O.1c
//! real-RTL e2e runs the model checker on yosys-lifted designs, which are
//! btormc-compatible by construction.
//!
//! Signal resolution mirrors the internal oracle
//! ([`crate::adapter::btor2::concrete_oracle`]): a state signal resolves through
//! [`parser::resolve_state_alias`] (following a `uext`/`sext`-0 rename, or an
//! async-reset register mux when `reset_pinned`); the `|=>` antecedent may also be
//! a 1-bit primary input. The comparison node carries the trailing symbol
//! `mununu_bad`, so the H.O.1b differential can `observe` it via
//! [`crate::adapter::btor2::bit_blast::simulate_one_step_observe`] and confirm —
//! WITHOUT any external tool — that the emitted `bad` fires exactly when the
//! internal oracle reports a violation.

#![deny(clippy::unwrap_used)] // docs/policies/failure-paths.md Rule 2: abstain, never panic
use crate::adapter::btor2::ast::{Nid, Node, Sort};
use crate::adapter::btor2::concrete_oracle::OracleAtom;
use crate::adapter::btor2::parser;
use crate::adapter::btor2::predicate_expr::CmpOp;
use crate::adapter::{AdapterError, AdapterErrorKind};

/// The trailing symbol placed on the node `bad` references, so callers can
/// `observe` the monitor's truth value by name (the H.O.1b differential, and
/// diagnostics).
pub const BAD_COND_SYMBOL: &str = "mununu_bad";

/// The 1-bit latch synthesised for the `|=>` monitor (holds the previous cycle's
/// antecedent truth).
pub const ANTE_PREV_SYMBOL: &str = "mununu_ante_prev";

/// The 1-bit latch synthesised for a FAIRNESS environment assumption (holds the
/// previous cycle's truth of the assumption predicate `a`). See
/// [`emit_latched_predicate_state`].
pub const ASSUME_PREV_SYMBOL: &str = "mununu_assume_prev";

fn err(message: String) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message,
        location: None,
    }
}

/// A bit width for a message: the number, or "unknown width" when the sort is not a
/// bit-vector (mununu#1121 — never `Some(8)` / `None`).
fn width_or_unknown(width: Option<u32>) -> String {
    width.map_or_else(|| "unknown width".to_string(), |w| w.to_string())
}

/// BTOR2 keyword for an *unsigned* comparison (the internal oracle compares
/// `u128`, so unsigned is the matching semantics).
pub(crate) fn btor2_cmp_keyword(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "eq",
        CmpOp::Ne => "neq",
        CmpOp::Lt => "ult",
        CmpOp::Le => "ulte",
        CmpOp::Gt => "ugt",
        CmpOp::Ge => "ugte",
    }
}

/// The negation of a comparison — `bad` watches the invariant's *violation*.
fn negate_cmp(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Ne,
        CmpOp::Ne => CmpOp::Eq,
        CmpOp::Lt => CmpOp::Ge,
        CmpOp::Le => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Le,
        CmpOp::Ge => CmpOp::Lt,
    }
}

/// mununu#1012 — the fixed answer of `signal OP value` when `value` does not fit the signal's
/// `width` bits (`None` when it fits, or the width is unknown or 128+): the signal is at most
/// `2^width - 1 < value`, so `==`, `>`, `>=` are false and `!=`, `<`, `<=` are true. Shared by
/// every BTOR2 monitor emitter that compares a signal against an atom's constant.
pub(crate) fn out_of_range_cmp(width: Option<u32>, op: CmpOp, value: u128) -> Option<bool> {
    match width {
        Some(w) if w < 128 && value >> w != 0 => {
            Some(matches!(op, CmpOp::Ne | CmpOp::Lt | CmpOp::Le))
        }
        _ => None,
    }
}

/// mununu#1012 — the 1-bit node for `signal OP value`, sound when `value` does not fit the
/// signal's width. A `constd` at the signal's sort keeps only the low bits (every engine reads a
/// constant at its sort's width), so `k < 8` on a 3-bit `k` used to compile to `k < 0` — false
/// everywhere: a tautological `assume` read as contradictory (every HOLDS on the design vacuous),
/// and an `assert` of the same shape as `AG false`. An out-of-range constant fixes the answer:
/// the signal is at most `2^w - 1 < value`, so `==`, `>`, `>=` are false and `!=`, `<`, `<=` are
/// true; the node is that constant. `symbol`, when given, names the node either way.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_cmp_const(
    file: &crate::adapter::btor2::ast::Btor2File,
    sig_nid: Nid,
    sig_sort: Nid,
    op: CmpOp,
    value: u128,
    bool_sort: Nid,
    next_nid: &mut Nid,
    appended: &mut Vec<String>,
    symbol: Option<&str>,
) -> Nid {
    let name = symbol.map(|s| format!(" {s}")).unwrap_or_default();
    if let Some(truth) = out_of_range_cmp(parser::bv_width(file, sig_sort), op, value) {
        let n = *next_nid;
        *next_nid += 1;
        appended.push(format!("{n} constd {bool_sort} {}{name}", u8::from(truth)));
        return n;
    }
    let const_nid = *next_nid;
    *next_nid += 1;
    appended.push(format!("{const_nid} constd {sig_sort} {value}"));
    let n = *next_nid;
    *next_nid += 1;
    appended.push(format!(
        "{n} {} {bool_sort} {sig_nid} {const_nid}{name}",
        btor2_cmp_keyword(op)
    ));
    n
}

/// The model a monitor's question is asked on: `content` without the questions of its own
/// (`bad`, `justice` and `fair` lines), then the monitor's lines `appended`, whose `bad` is the
/// only one left. Every emitter of a monitor assembles its text here.
///
/// A safety engine decides ALL the `bad` lines of the file it is given, so a `bad` the design
/// came with was decided together with the question: a `btor2 verify-liveness` whose response
/// holds was `violated` when the file's own `bad` is reachable (mununu#1513, and mununu#1511,
/// which was the same defect on files that also have a `constraint`). A `justice` line made
/// rIC3 1.5.2 abort (mununu#980).
// SOUNDNESS: a `bad`, `justice` or `fair` line defines no value and restricts no run (a
// `constraint` does, and stays), so the runs of the model are the same with and without them,
// and the answer is about the monitor's `bad` alone. No other line can name one as an operand.
// Test: `x1513_the_question_of_a_monitor_is_the_only_one_of_its_model`.
pub(crate) fn monitored(
    content: &str,
    file: &crate::adapter::btor2::ast::Btor2File,
    appended: &[String],
) -> String {
    let own_questions: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter(|l| {
            matches!(
                l.node,
                Node::Bad { .. } | Node::Justice { .. } | Node::Fair { .. }
            )
        })
        .map(|l| l.nid)
        .collect();
    let mut text = String::with_capacity(content.len() + appended.len() * 24);
    for line in content.trim_end().lines() {
        let nid = line
            .split_whitespace()
            .next()
            .and_then(|t| t.parse::<Nid>().ok());
        if nid.is_some_and(|n| own_questions.contains(&n)) {
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    for line in appended {
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// Find an existing `sort bitvec 1` line, or append one. Returns its NID.
pub(crate) fn find_or_make_bool_sort(
    file: &crate::adapter::btor2::ast::Btor2File,
    next_nid: &mut Nid,
    appended: &mut Vec<String>,
) -> Nid {
    for line in &file.lines {
        if let Node::Sort {
            sort: Sort::BitVec { width: 1 },
        } = &line.node
        {
            return line.nid;
        }
    }
    let nid = *next_nid;
    *next_nid += 1;
    appended.push(format!("{nid} sort bitvec 1"));
    nid
}

/// Resolve a STATE signal (value-alias / reset-mux aware) to `(value_nid,
/// sort_nid)`. `None` when it is not a state cell.
pub(crate) fn state_nid_and_sort(
    file: &crate::adapter::btor2::ast::Btor2File,
    signal: &str,
    reset_pinned: bool,
) -> Option<(Nid, Nid)> {
    let nid = parser::resolve_state_alias(file, signal, reset_pinned)?;
    match file.lookup(nid).map(|l| &l.node) {
        Some(Node::State { sort, .. }) => Some((nid, *sort)),
        _ => None,
    }
}

/// Resolve a 1-bit (or any) primary-input signal to `(nid, sort_nid)`.
pub(crate) fn input_nid_and_sort(
    file: &crate::adapter::btor2::ast::Btor2File,
    signal: &str,
) -> Option<(Nid, Nid)> {
    let symbols = parser::collect_symbols(file);
    file.lines.iter().find_map(|l| match &l.node {
        Node::Input { sort, .. } if symbols.get(&l.nid).map(String::as_str) == Some(signal) => {
            Some((l.nid, *sort))
        }
        _ => None,
    })
}

/// Resolve an OUTPUT port symbol to `(driver_nid, sort_nid)` — the net driving the
/// named output.
///
/// A *registered* output (e.g. a grant flop) surfaces here even when the underlying
/// state cell is unnamed after the standard `flatten; opt_clean; dffunmap` lift drops
/// state symbols but keeps port names. Comparing the driver's value is a **sound**
/// per-cycle observation for the response monitor: it is exactly the signal's value
/// each step, and the l2s `AF` semantics stay sound whether the driver is a pure
/// function of state or of state+inputs (a `b`-free lasso is still a genuine
/// never-granted path). A *negated* output operand is skipped — binding its
/// un-negated net would flip the comparison sense — so it falls through to the
/// caller's bind error rather than binding the wrong polarity.
/// mununu#503 — resolve a named INTERNAL COMBINATIONAL net.
///
/// The monitor compiler could resolve a state cell, an output port, or a primary input — but not
/// an internal wire, and that is what a great many SVA leaves actually are. `sysrst`'s
/// `assign trigger_active = (trigger_i == 1'b0)` is the canonical case: every `|->` property over
/// it was declined by the rescue lane with *"leaf atom `trigger_active` does not resolve to a
/// state cell, output port, or primary input"*, so the ⊥ stood even though the property was fine
/// and the monitor was one node reference away from being emittable.
///
/// Yosys names an internal net with a no-op alias line — `<nid> uext <sort> <src> 0 <name>` — so
/// the symbol sits on an ordinary `Op` node. Referencing that nid from the `bad` expression is
/// legal BTOR2: it is a combinational node in the same file, evaluated in the same cycle.
///
/// Tried LAST in the resolution chain, so a name that is also a state cell, output port, or input
/// still binds to that first — this only widens what resolves, it never re-points an existing one.
pub(crate) fn comb_nid_and_sort(
    file: &crate::adapter::btor2::ast::Btor2File,
    signal: &str,
) -> Option<(Nid, Nid)> {
    file.lines.iter().find_map(|l| match &l.node {
        Node::Op {
            sort,
            symbol: Some(sym),
            ..
        } if sym == signal => Some((l.nid, *sort)),
        _ => None,
    })
}

pub(crate) fn output_nid_and_sort(
    file: &crate::adapter::btor2::ast::Btor2File,
    signal: &str,
) -> Option<(Nid, Nid)> {
    let drv = file.lines.iter().find_map(|l| match &l.node {
        Node::Output {
            signal: op,
            symbol: Some(sym),
        } if sym == signal && !op.is_negated() => Some(op.nid()),
        _ => None,
    })?;
    let sort = match &file.lookup(drv)?.node {
        Node::Input { sort, .. }
        | Node::State { sort, .. }
        | Node::Const { sort, .. }
        | Node::Op { sort, .. } => *sort,
        _ => return None,
    };
    Some((drv, sort))
}

/// H.O.1b — append a `bad` monitor for `AG (signal ⋈ value)`.
///
/// `signal` must resolve to a state register (value-alias / reset-mux aware, like
/// the internal oracle). The emitted `bad` is the negated comparison
/// `!(signal ⋈ value)`; the comparison node carries [`BAD_COND_SYMBOL`].
pub fn emit_ag_state_atom_monitor(
    content: &str,
    signal: &str,
    op: CmpOp,
    value: u128,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;

    // Resolve the atom's signal to its per-cycle value net: a STATE register (value-alias / reset-mux
    // aware) first, else a combinational OUTPUT port (its driver net). Many real recoverability targets
    // (`busy` / `done` / `valid` / `ready`) are outputs driven from the FSM (e.g. `state != IDLE`), not
    // state cells — comparing the driver's value is the same sound per-cycle observation. Without the
    // output fallback the `EF(atom)` reachability monitor (used by `probe_vacuous` and the assumption
    // non-vacuity gate) fails on every output target.
    let (sig_nid, sig_sort) = state_nid_and_sort(&file, signal, reset_pinned)
        .or_else(|| output_nid_and_sort(&file, signal))
        .ok_or_else(|| {
            err(format!(
                "adapter/btor2/bad_monitor: `{signal}` does not resolve to a state cell or output port \
                 (the AG(state-atom) monitor requires a state register, a value-alias of one, or an \
                 output net)"
            ))
        })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    // bad = !(signal ⋈ value) = (signal <negated-⋈> value); named for `observe`.
    let bad_cond = emit_cmp_const(
        &file,
        sig_nid,
        sig_sort,
        negate_cmp(op),
        value,
        bool_sort,
        &mut next_nid,
        &mut appended,
        Some(BAD_COND_SYMBOL),
    );

    let bad_line = next_nid;
    appended.push(format!("{bad_line} bad {bad_cond}"));

    Ok(monitored(content, &file, &appended))
}

/// P1 — append a `bad` monitor for `AG (signal ∈ legal)`, the FSM-encoding-legality
/// invariant. `signal` must resolve to a state register (value-alias / reset-mux
/// aware). The emitted `bad` fires when `signal` holds a value **outside** `legal` (an
/// illegal encoding): `bad = ⋀_{c ∈ legal} (signal != c)`. `legal` must be non-empty
/// and is deduplicated by the caller; the final `and` node carries [`BAD_COND_SYMBOL`].
pub fn emit_ag_state_in_set_monitor(
    content: &str,
    signal: &str,
    legal: &[u64],
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;
    let (sig_nid, sig_sort) = state_nid_and_sort(&file, signal, reset_pinned).ok_or_else(|| {
        err(format!(
            "adapter/btor2/bad_monitor: `{signal}` does not resolve to a state cell \
             (the AG(state ∈ set) monitor requires a state register or a value-alias of one)"
        ))
    })?;
    emit_ag_state_in_set_monitor_by_nid(content, sig_nid, sig_sort, legal)
}

/// As [`emit_ag_state_in_set_monitor`], but with the state cell already resolved to its
/// `(value_nid, sort_nid)` — for callers (the FSM-encoding scan) that discover the cell
/// directly and would otherwise have to round-trip through a name that a combinational
/// alias may shadow.
pub fn emit_ag_state_in_set_monitor_by_nid(
    content: &str,
    sig_nid: Nid,
    sig_sort: Nid,
    legal: &[u64],
) -> Result<String, AdapterError> {
    if legal.is_empty() {
        return Err(err(
            "adapter/btor2/bad_monitor: the state-in-set monitor needs a non-empty legal set"
                .to_string(),
        ));
    }
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    // neq_c = (signal != c) for each legal encoding c.
    let mut terms: Vec<Nid> = Vec::with_capacity(legal.len());
    for &c in legal {
        let neq_nid = emit_cmp_const(
            &file,
            sig_nid,
            sig_sort,
            CmpOp::Ne,
            u128::from(c),
            bool_sort,
            &mut next_nid,
            &mut appended,
            None,
        );
        terms.push(neq_nid);
    }

    // illegal = ⋀ terms; fold with `and`, naming the final node so it can be observed.
    let mut acc = terms[0];
    let last = terms.len() - 1;
    for (i, &t) in terms.iter().enumerate().skip(1) {
        let and_nid = next_nid;
        next_nid += 1;
        let sym = if i == last {
            format!(" {BAD_COND_SYMBOL}")
        } else {
            String::new()
        };
        appended.push(format!("{and_nid} and {bool_sort} {acc} {t}{sym}"));
        acc = and_nid;
    }

    let bad_line = next_nid;
    appended.push(format!("{bad_line} bad {acc}"));
    Ok(monitored(content, &file, &appended))
}

/// Append a `bad` monitor for "the register changes at most one bit per step" (a gray-coded
/// sequence). A history copy `prev`, whose `next` is the register, and a valid latch that starts
/// at 0 and then holds 1 give `bad = valid && (x & (x - 1)) != 0` with `x = reg ^ prev`; the final
/// `and` carries [`BAD_COND_SYMBOL`]. `bad` is reachable iff some step flips two or more bits.
/// `sig_nid` must be a state of the bit-vector sort `sig_sort`.
pub fn emit_ag_gray_step_monitor_by_nid(
    content: &str,
    sig_nid: Nid,
    sig_sort: Nid,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;
    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);
    let mut fresh = |line: String, appended: &mut Vec<String>| -> Nid {
        let nid = next_nid;
        next_nid += 1;
        appended.push(format!("{nid} {line}"));
        nid
    };
    let b_zero = fresh(format!("zero {bool_sort}"), &mut appended);
    let b_one = fresh(format!("one {bool_sort}"), &mut appended);
    let valid = fresh(
        format!("state {bool_sort} mununu_gray_valid"),
        &mut appended,
    );
    fresh(format!("init {bool_sort} {valid} {b_zero}"), &mut appended);
    fresh(format!("next {bool_sort} {valid} {b_one}"), &mut appended);
    let prev = fresh(format!("state {sig_sort} mununu_gray_prev"), &mut appended);
    fresh(format!("next {sig_sort} {prev} {sig_nid}"), &mut appended);
    let x = fresh(format!("xor {sig_sort} {sig_nid} {prev}"), &mut appended);
    let one = fresh(format!("one {sig_sort}"), &mut appended);
    let xm1 = fresh(format!("sub {sig_sort} {x} {one}"), &mut appended);
    let both = fresh(format!("and {sig_sort} {x} {xm1}"), &mut appended);
    let two_bits = fresh(format!("redor {bool_sort} {both}"), &mut appended);
    let cond = fresh(
        format!("and {bool_sort} {valid} {two_bits} {BAD_COND_SYMBOL}"),
        &mut appended,
    );
    fresh(format!("bad {cond}"), &mut appended);
    Ok(monitored(content, &file, &appended))
}

/// H.O.1b — append a `bad` monitor for `ante |=> cons` (= `AG (ante → AX cons)`).
///
/// `cons` must resolve to a state register; `ante` may be a state register OR a
/// 1-bit primary input. Synthesises the latch [`ANTE_PREV_SYMBOL`] (init 0,
/// `next = (ante ⋈ value)`) and emits `bad = mununu_ante_prev && !(cons ⋈ value)`,
/// with the `and` node carrying [`BAD_COND_SYMBOL`].
pub fn emit_ag_implies_next_monitor(
    content: &str,
    ante: &OracleAtom,
    cons: &OracleAtom,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;

    // Consequent: a state cell (checked at the next cycle, via the latch).
    let (cons_nid, cons_sort) =
        state_nid_and_sort(&file, &cons.signal, reset_pinned).ok_or_else(|| {
            err(format!(
                "adapter/btor2/bad_monitor: consequent `{}` does not resolve to a state cell",
                cons.signal
            ))
        })?;
    // Antecedent: a state cell OR a primary input.
    let (ante_nid, ante_sort) = state_nid_and_sort(&file, &ante.signal, reset_pinned)
        .or_else(|| input_nid_and_sort(&file, &ante.signal))
        .ok_or_else(|| {
            err(format!(
                "adapter/btor2/bad_monitor: antecedent `{}` is neither a state cell nor a \
                 primary input (out of the |=> fragment)",
                ante.signal
            ))
        })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    // ante holds (positive comparison) — latched into mununu_ante_prev.
    let ante_cmp = emit_cmp_const(
        &file,
        ante_nid,
        ante_sort,
        ante.op,
        ante.value,
        bool_sort,
        &mut next_nid,
        &mut appended,
        None,
    );

    // cons fails (negated comparison), evaluated at the current cycle.
    let cons_fail = emit_cmp_const(
        &file,
        cons_nid,
        cons_sort,
        negate_cmp(cons.op),
        cons.value,
        bool_sort,
        &mut next_nid,
        &mut appended,
        None,
    );

    // mununu_ante_prev latch: init 0, next = ante_cmp. (`init` requires the state
    // NID > the value NID, so `zero` is emitted before the state.)
    let zero_bool = next_nid;
    next_nid += 1;
    appended.push(format!("{zero_bool} zero {bool_sort}"));
    let ante_prev = next_nid;
    next_nid += 1;
    appended.push(format!("{ante_prev} state {bool_sort} {ANTE_PREV_SYMBOL}"));
    let ante_prev_init = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{ante_prev_init} init {bool_sort} {ante_prev} {zero_bool}"
    ));
    let ante_prev_next = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{ante_prev_next} next {bool_sort} {ante_prev} {ante_cmp}"
    ));

    // bad = ante_prev && cons_fail; named for `observe`.
    let bad_cond = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{bad_cond} and {bool_sort} {ante_prev} {cons_fail} {BAD_COND_SYMBOL}"
    ));
    let bad_line = next_nid;
    appended.push(format!("{bad_line} bad {bad_cond}"));

    Ok(monitored(content, &file, &appended))
}

/// Append a 1-bit latch state (init 0, `next = (atom.signal atom.op atom.value)`) named
/// [`ASSUME_PREV_SYMBOL`], recording whether the assumption predicate `atom` held on each transition.
/// The atom's signal may be a STATE cell, a PRIMARY INPUT, or a combinational OUTPUT port.
///
/// This is the SOUND encoding of an INPUT/transition-level fairness assumption `GF a` as a
/// STATE-predicate fairness `GF(mununu_assume_prev == 1)`: an input is not part of the state, so it
/// cannot appear directly in a state-fairness fixpoint (a naive νμν with an input-predicate conjunct
/// would be unsound). Latching `a` into a fresh 1-bit state samples the assumption on each transition;
/// `GF(mununu_assume_prev == 1) ⟺ GF a` on the play (a one-cycle offset is immaterial to an
/// infinitely-often objective). The latch is a PURE MONITOR — no new choice, no feedback into the
/// original transition — so every strategy/play is preserved and a game verdict transfers unchanged.
pub fn emit_latched_predicate_state(
    content: &str,
    atom: &OracleAtom,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    emit_latched_predicate_state_named(content, atom, ASSUME_PREV_SYMBOL, reset_pinned)
}

/// As [`emit_latched_predicate_state`] but with an explicit latch `symbol` — for a CONJUNCTION of
/// fairness assumptions `GF a_1 ∧ … ∧ GF a_m`, where each `a_i` needs its OWN latch state
/// (`mununu_assume_prev_0`, `_1`, …) so the multi-pair GR(1) fixpoint can reference them independently.
pub fn emit_latched_predicate_state_named(
    content: &str,
    atom: &OracleAtom,
    symbol: &str,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;
    // The assumption signal: a state cell, a primary input, or a combinational output port.
    let (sig_nid, sig_sort) = state_nid_and_sort(&file, &atom.signal, reset_pinned)
        .or_else(|| input_nid_and_sort(&file, &atom.signal))
        .or_else(|| output_nid_and_sort(&file, &atom.signal))
        .ok_or_else(|| {
            err(format!(
                "adapter/btor2/bad_monitor: fairness assumption signal `{}` does not resolve to a \
                 state cell, primary input, or output port",
                atom.signal
            ))
        })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    // a = (signal op value)
    let a_cmp = emit_cmp_const(
        &file,
        sig_nid,
        sig_sort,
        atom.op,
        atom.value,
        bool_sort,
        &mut next_nid,
        &mut appended,
        None,
    );

    // `symbol` latch: init 0, next = a_cmp. (`init` needs the state NID > the value NID, so
    // `zero` is emitted before the state — the same ordering emit_ag_implies_next_monitor relies on.)
    let zero_bool = next_nid;
    next_nid += 1;
    appended.push(format!("{zero_bool} zero {bool_sort}"));
    let latch = next_nid;
    next_nid += 1;
    appended.push(format!("{latch} state {bool_sort} {symbol}"));
    let latch_init = next_nid;
    next_nid += 1;
    appended.push(format!("{latch_init} init {bool_sort} {latch} {zero_bool}"));
    let latch_next = next_nid;
    appended.push(format!("{latch_next} next {bool_sort} {latch} {a_cmp}"));

    Ok(format!("{}\n{}\n", content.trim_end(), appended.join("\n")))
}

/// A leaf signal's NID and sort: a state cell, then an output port, a primary input and — last
/// (mununu#503) — a named internal combinational net.
fn resolve_leaf(
    file: &crate::adapter::btor2::ast::Btor2File,
    name: &str,
    reset_pinned: bool,
) -> Option<(Nid, Nid)> {
    state_nid_and_sort(file, name, reset_pinned)
        .or_else(|| output_nid_and_sort(file, name))
        .or_else(|| input_nid_and_sort(file, name))
        .or_else(|| comb_nid_and_sort(file, name))
}

/// mununu#503 — compile a pure-boolean mu-calculus subtree into BTOR2 nodes, returning the NID of
/// the resulting 1-bit expression.
///
/// Extracted verbatim from [`emit_ag_boolean_invariant_monitor`] so the `|=>` monitor
/// ([`emit_ag_implies_next_compound_monitor`]) compiles its antecedent and consequent through the
/// SAME code path. Two monitors that disagree about what a leaf means is exactly the class of bug
/// mununu#503 already hit once (the gate and the compiler disagreeing about bare identifiers), so
/// there is deliberately one compiler, not two.
///
/// Accepts `And`/`Or`/`Not`/`True`/`False`/`Predicate` only — a modal, fixpoint, or variable node
/// is an error, not a silent skip. Leaves resolve state cell → output net → primary input →
/// named combinational net.
pub(crate) fn compile_boolean_subtree(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
    file: &crate::adapter::btor2::ast::Btor2File,
    reset_pinned: bool,
    bool_sort: Nid,
    next_nid: &mut Nid,
    appended: &mut Vec<String>,
) -> Result<Nid, AdapterError> {
    use crate::adapter::btor2::predicate_expr::{PredicateExpr, parse_predicate_atom_bool};
    use crate::mu_calculus::Node as MuNode;

    match formula.node(id) {
        MuNode::True => {
            let n = *next_nid;
            *next_nid += 1;
            appended.push(format!("{n} constd {bool_sort} 1"));
            Ok(n)
        }
        MuNode::False => {
            let n = *next_nid;
            *next_nid += 1;
            appended.push(format!("{n} constd {bool_sort} 0"));
            Ok(n)
        }
        MuNode::Not(inner) => {
            let a = compile_boolean_subtree(
                formula,
                *inner,
                file,
                reset_pinned,
                bool_sort,
                next_nid,
                appended,
            )?;
            let n = *next_nid;
            *next_nid += 1;
            appended.push(format!("{n} not {bool_sort} {a}"));
            Ok(n)
        }
        MuNode::And(l, r) => {
            let a = compile_boolean_subtree(
                formula,
                *l,
                file,
                reset_pinned,
                bool_sort,
                next_nid,
                appended,
            )?;
            let b = compile_boolean_subtree(
                formula,
                *r,
                file,
                reset_pinned,
                bool_sort,
                next_nid,
                appended,
            )?;
            let n = *next_nid;
            *next_nid += 1;
            appended.push(format!("{n} and {bool_sort} {a} {b}"));
            Ok(n)
        }
        MuNode::Or(l, r) => {
            let a = compile_boolean_subtree(
                formula,
                *l,
                file,
                reset_pinned,
                bool_sort,
                next_nid,
                appended,
            )?;
            let b = compile_boolean_subtree(
                formula,
                *r,
                file,
                reset_pinned,
                bool_sort,
                next_nid,
                appended,
            )?;
            let n = *next_nid;
            *next_nid += 1;
            appended.push(format!("{n} or {bool_sort} {a} {b}"));
            Ok(n)
        }
        // mununu#503 — `parse_predicate_atom_bool`, matching the gate in
        // `reach_rescue::is_compilable_boolean_body`. A bare identifier is "signal is
        // true" ⇒ `!= 0` (sound for any width; `== 1` would exclude truthy 2, 3, …).
        // The gate and this compiler MUST use the same entry point: if the gate accepts a
        // leaf this rejects, a property passes reducibility and then fails to compile.
        MuNode::Predicate(atom) => match parse_predicate_atom_bool(atom) {
            Ok(PredicateExpr::Cmp {
                register,
                op,
                value,
            }) => {
                let (sig_nid, sig_sort) =
                    resolve_leaf(file, &register, reset_pinned).ok_or_else(|| {
                        err(format!(
                            "adapter/btor2/bad_monitor: leaf atom `{register}` does not \
                             resolve to a state cell, output port, primary input, or named \
                             internal net"
                        ))
                    })?;
                Ok(emit_cmp_const(
                    file,
                    sig_nid,
                    sig_sort,
                    op,
                    u128::from(value),
                    bool_sort,
                    next_nid,
                    appended,
                    None,
                ))
            }
            // Plan C (2026-10-21) — `lhs OP rhs` over two signals of the SAME width (the
            // relational compare an unpacked port's case split emits, `data_o == data_i__bits31_28`).
            // Exact: the monitor compares the two nets as the RTL does. Mixed widths are refused —
            // SV would extend the narrower operand, and which extension is not decided here.
            Ok(PredicateExpr::CmpReg { lhs, op, rhs }) => {
                let leaf = |name: &str| {
                    resolve_leaf(file, name, reset_pinned).ok_or_else(|| {
                        err(format!(
                            "adapter/btor2/bad_monitor: leaf atom `{name}` does not resolve to a \
                             state cell, output port, primary input, or named internal net"
                        ))
                    })
                };
                let (l_nid, l_sort) = leaf(&lhs)?;
                let (r_nid, r_sort) = leaf(&rhs)?;
                let (lw, rw) = (
                    parser::bv_width(file, l_sort),
                    parser::bv_width(file, r_sort),
                );
                if lw.is_none() || lw != rw {
                    return Err(err(crate::adapter::owner::mununu_limitation(
                        &format!(
                            "adapter/btor2/bad_monitor: relational leaf `{atom}` compares widths \
                             {} and {}; the monitor compiles same-width operands only and does \
                             not extend them",
                            width_or_unknown(lw),
                            width_or_unknown(rw)
                        ),
                        Some("compare equal-width signals, or a slice of the wider one"),
                    )));
                }
                let cmp_kw = btor2_cmp_keyword(op);
                let n = *next_nid;
                *next_nid += 1;
                appended.push(format!("{n} {cmp_kw} {bool_sort} {l_nid} {r_nid}"));
                Ok(n)
            }
            Ok(_) => Err(err(crate::adapter::owner::mununu_limitation(
                &format!(
                    "adapter/btor2/bad_monitor: leaf atom `{atom}` uses an addend / select shape \
                     the compound monitor does not compile"
                ),
                Some("the monitor takes `REG op VALUE` and `REG op REG` leaves"),
            ))),
            Err(e) => Err(err(format!(
                "adapter/btor2/bad_monitor: leaf atom `{atom}` did not parse as a predicate \
                 expression: {e}"
            ))),
        },
        other => Err(err(crate::adapter::owner::mununu_limitation(
            &format!(
                "adapter/btor2/bad_monitor: compound safety monitor accepts `REG op VALUE` atoms, \
                 `&&`, `||`, `!`, `true` and `false` only; found {}",
                other.kind_name()
            ),
            None,
        ))),
    }
}

/// mununu#503 — append a `bad` monitor for `AG (A → AX C)`, the shape SVA's `A |=> C` lifts to
/// (`nu X. ((¬A ∨ [] C) ∧ [] X)`).
///
/// Widens [`emit_ag_implies_next_monitor`] on the two axes that kept it from reaching real
/// properties: the antecedent may be a **compound** boolean expression (it took a single
/// [`OracleAtom`]), and the consequent may be **combinational** (it required a state cell).
/// `sysrst_ctrl_detect_sva_12` — `event_detected_pulse_o |=> !event_detected_pulse_o` — needs
/// both: `event_detected_pulse_o` is a combinational output of state AND inputs, so it is neither
/// a state cell nor a primary input.
///
/// `neg_ante` is the `¬A` disjunct **as it appears in the formula**, not `A`; the antecedent is
/// recovered as `not(compile(neg_ante))`. Taking it in that form is what lets a compound
/// antecedent through unchanged — whatever `¬A` is, the same compiler handles it.
///
/// Emits `bad = mununu_ante_prev ∧ ¬C`, where `mununu_ante_prev` ([`ANTE_PREV_SYMBOL`]) is a fresh
/// 1-bit latch with `init 0`, `next = A`.
///
/// # Soundness
///
/// `bad` is reachable ⟺ ∃ a trace and a cycle `t` with `A` true at `t` and `C` false at `t+1` —
/// exactly a violation of `AG (A → AX C)`. Three things make that equivalence hold:
///
/// - **`init 0` fabricates no obligation at reset.** Nothing precedes cycle 0, so the latch must
///   read false there; an `init 1` would report a violation on a design that never asserted `A`.
/// - **The latch is a pure monitor.** It adds no input, no constraint, and never feeds back into
///   the original transition relation, so the reachable-state set of the design is unchanged and
///   the counterexample projects back to the original registers.
/// - **A free next-cycle input is the correct reading of `[] C`.** `C` combinational means its
///   value at `t+1` depends on the inputs at `t+1`; `bad` reachability quantifies existentially
///   over those, which is precisely `¬(∀ successors. C)`. SVA agrees: `A |=> C` is violated iff
///   SOME trace has `A` then `¬C`. This is why the monitor decides a property the predicate cube
///   cannot — the cube must pin an input-dependent label to a cube dimension and abstains instead.
///
/// Note the contrast with [`crate::adapter::btor2::concrete_oracle::ag_implies_next`], which
/// REFUSES an input-dependent consequent (`ag_implies_next_rejects_input_consequent`). That is a
/// real limitation of an oracle that evaluates the consequent as a function of the next STATE: it
/// has no next-cycle input to evaluate against. A `bad` monitor has no such gap — the next cycle's
/// inputs are part of the trace — which is why this path decides properties the oracle cannot
/// cross-check, and why the oracle is not the differential for them.
pub fn emit_ag_implies_next_compound_monitor(
    content: &str,
    formula: &crate::mu_calculus::Formula,
    neg_ante: crate::mu_calculus::NodeId,
    cons: crate::mu_calculus::NodeId,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    // A = ¬(¬A) — the formula carries the negated antecedent, so undo it here.
    let neg_ante_nid = compile_boolean_subtree(
        formula,
        neg_ante,
        &file,
        reset_pinned,
        bool_sort,
        &mut next_nid,
        &mut appended,
    )?;
    let ante = next_nid;
    next_nid += 1;
    appended.push(format!("{ante} not {bool_sort} {neg_ante_nid}"));

    // ¬C, evaluated at the cycle the latch exposes.
    let cons_nid = compile_boolean_subtree(
        formula,
        cons,
        &file,
        reset_pinned,
        bool_sort,
        &mut next_nid,
        &mut appended,
    )?;
    let cons_fail = next_nid;
    next_nid += 1;
    appended.push(format!("{cons_fail} not {bool_sort} {cons_nid}"));

    // mununu_ante_prev latch: init 0, next = A. (`init` requires the state NID > the value NID,
    // so `zero` is emitted before the state — the ordering emit_ag_implies_next_monitor relies on.)
    let zero_bool = next_nid;
    next_nid += 1;
    appended.push(format!("{zero_bool} zero {bool_sort}"));
    let ante_prev = next_nid;
    next_nid += 1;
    appended.push(format!("{ante_prev} state {bool_sort} {ANTE_PREV_SYMBOL}"));
    let ante_prev_init = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{ante_prev_init} init {bool_sort} {ante_prev} {zero_bool}"
    ));
    let ante_prev_next = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{ante_prev_next} next {bool_sort} {ante_prev} {ante}"
    ));

    // bad = ante_prev && !C; named for `observe`.
    let bad_cond = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{bad_cond} and {bool_sort} {ante_prev} {cons_fail} {BAD_COND_SYMBOL}"
    ));
    let bad_line = next_nid;
    appended.push(format!("{bad_line} bad {bad_cond}"));

    Ok(monitored(content, &file, &appended))
}

/// mununu#492 — append a `bad` monitor for `AG (COMPOUND)` where `COMPOUND` is a
/// boolean expression tree over `And`/`Or`/`Not`/`True`/`False`/`Predicate` mu-calc
/// nodes; each `Predicate` leaf resolves via state cell → output net → primary input.
///
/// Widens [`emit_ag_state_atom_monitor`] to (a) compound boolean invariants, and
/// (b) atoms bound to primary inputs (essential for zero-state models where every
/// atom is input-only). The bad line is `bad = !(compound_expr)`; the final NOT
/// node carries [`BAD_COND_SYMBOL`].
///
/// Signal-resolution fallback is state → output → **input**: the primary-input
/// fallback is what zero-state models need. Under safety-monitor semantics this
/// is sound — a `bad` reachable under some input assignment IS a real
/// counterexample (the SVA property is `AG(compound)` universally-quantified over
/// inputs), no different from a witness on a stateful design where the counterexample
/// is `(state_trajectory, input_schedule)`.
pub fn emit_ag_boolean_invariant_monitor(
    content: &str,
    formula: &crate::mu_calculus::Formula,
    root: crate::mu_calculus::NodeId,
    reset_pinned: bool,
) -> Result<String, AdapterError> {
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);

    let inv_expr = compile_boolean_subtree(
        formula,
        root,
        &file,
        reset_pinned,
        bool_sort,
        &mut next_nid,
        &mut appended,
    )?;

    // bad = !(compound); the final NOT carries BAD_COND_SYMBOL.
    let bad_cond = next_nid;
    next_nid += 1;
    appended.push(format!(
        "{bad_cond} not {bool_sort} {inv_expr} {BAD_COND_SYMBOL}"
    ));
    let bad_line = next_nid;
    appended.push(format!("{bad_line} bad {bad_cond}"));

    Ok(monitored(content, &file, &appended))
}

/// Symbol prefix of the history latches [`emit_bounded_safety_witness_monitor`] appends.
pub const WITNESS_LATCH_PREFIX: &str = "mununu_wit_";

/// The box depth of a body the witness monitor can read along one path: a boolean block is 0,
/// `&&` / `||` take the deeper side, an unguarded box adds one, a weak-until block
/// ([`weak_until_parts`]) is a leaf. `None` for anything else (another fixpoint, a diamond, a
/// negated modality, a guarded box).
pub(crate) fn linear_depth(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> Option<usize> {
    use crate::mu_calculus::{Guard, ModalKind, Node as MuNode};
    if is_witness_boolean(formula, id) {
        return Some(0);
    }
    match formula.node(id) {
        MuNode::And(l, r) | MuNode::Or(l, r) => {
            Some(linear_depth(formula, *l)?.max(linear_depth(formula, *r)?))
        }
        MuNode::Modal {
            kind: ModalKind::Box,
            guard,
            target,
        } if *guard == Guard::default() => Some(linear_depth(formula, *target)? + 1),
        MuNode::Nu { .. } if weak_until_parts(formula, id).is_some() => Some(0),
        _ => None,
    }
}

/// Plan 2 / PR C (2026-10-18) — the weak-until block the SVA translator emits for
/// `e throughout b[->1]` (mununu#731): `nu Z. (e && (b || [] Z))`, `e` and `b` boolean blocks
/// ([`is_witness_boolean`]), `Z` recurring only under the unguarded box. Returns `(e, b)`: "`e`
/// holds at every cycle up to and including the first `b`; if `b` never comes, `e` holds forever".
pub(crate) fn weak_until_parts(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> Option<(crate::mu_calculus::NodeId, crate::mu_calculus::NodeId)> {
    use crate::mu_calculus::{Guard, ModalKind, Node as MuNode, NodeId};
    let MuNode::Nu { var, body } = formula.node(id) else {
        return None;
    };
    let MuNode::And(l, r) = formula.node(*body) else {
        return None;
    };
    let is_recur = |n: NodeId| {
        matches!(
            formula.node(n),
            MuNode::Modal { kind: ModalKind::Box, guard, target }
                if *guard == Guard::default()
                    && matches!(formula.node(*target), MuNode::Variable(v) if v == var)
        )
    };
    // the `(b || [] Z)` side: the boolean `b`
    let until_of = |n: NodeId| -> Option<NodeId> {
        let MuNode::Or(a, c) = formula.node(n) else {
            return None;
        };
        if is_recur(*c) && is_witness_boolean(formula, *a) {
            Some(*a)
        } else if is_recur(*a) && is_witness_boolean(formula, *c) {
            Some(*c)
        } else {
            None
        }
    };
    for (e, until) in [(*l, *r), (*r, *l)] {
        if is_witness_boolean(formula, e)
            && let Some(b) = until_of(until)
        {
            return Some((e, b));
        }
    }
    None
}

/// Every weak-until block in a chain body with its box depth, in walk order (the compiler needs
/// exactly one, at the body's own depth — see [`emit_bounded_chain_monitor`]).
pub(crate) fn weak_until_sites(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> Vec<(crate::mu_calculus::NodeId, usize)> {
    use crate::mu_calculus::Node as MuNode;
    fn walk(
        f: &crate::mu_calculus::Formula,
        id: crate::mu_calculus::NodeId,
        k: usize,
        out: &mut Vec<(crate::mu_calculus::NodeId, usize)>,
    ) {
        if is_witness_boolean(f, id) {
            return;
        }
        match f.node(id) {
            MuNode::And(a, b) | MuNode::Or(a, b) => {
                walk(f, *a, k, out);
                walk(f, *b, k, out);
            }
            MuNode::Modal { target, .. } => walk(f, *target, k + 1, out),
            MuNode::Nu { .. } if weak_until_parts(f, id).is_some() => out.push((id, k)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(formula, id, 0, &mut out);
    out
}

/// Is every weak-until block of `id` reachable from the body root only through `And` nodes, boxes
/// and the block-bearing side of an `Or` whose OTHER side holds neither a box nor a block? (The
/// implication shape `¬ante ∨ W`, conjoined.) `true` when there is no block at all.
pub(crate) fn sites_in_conjunctive_position(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> bool {
    use crate::mu_calculus::Node as MuNode;
    fn has_site(f: &crate::mu_calculus::Formula, id: crate::mu_calculus::NodeId) -> bool {
        !weak_until_sites(f, id).is_empty()
    }
    fn walk(f: &crate::mu_calculus::Formula, id: crate::mu_calculus::NodeId) -> bool {
        if is_witness_boolean(f, id) {
            return true;
        }
        match f.node(id) {
            MuNode::And(a, b) => walk(f, *a) && walk(f, *b),
            MuNode::Or(a, b) => {
                let (sa, sb) = (has_site(f, *a), has_site(f, *b));
                match (sa, sb) {
                    (false, false) => true,
                    (true, true) => false,
                    (true, false) => !contains_modality(f, *b) && walk(f, *a),
                    (false, true) => !contains_modality(f, *a) && walk(f, *b),
                }
            }
            MuNode::Modal { target, .. } => walk(f, *target),
            MuNode::Nu { .. } => weak_until_parts(f, id).is_some(),
            _ => true,
        }
    }
    walk(formula, id)
}

/// Does the sub-formula contain an unguarded box (or anything deeper)? `false` for a boolean block.
pub(crate) fn contains_modality(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> bool {
    use crate::mu_calculus::Node as MuNode;
    match formula.node(id) {
        MuNode::True | MuNode::False | MuNode::Predicate(_) => false,
        MuNode::Not(a) => contains_modality(formula, *a),
        MuNode::And(a, b) | MuNode::Or(a, b) => {
            contains_modality(formula, *a) || contains_modality(formula, *b)
        }
        _ => true,
    }
}

/// Plan 2 / PR C (2026-10-18) — is the one-path reading of `body` EXACT, so that the bounded-chain
/// monitor is a DECIDER and not only a witness extractor? It is when the body is a bounded-depth
/// combination of boolean blocks ([`is_witness_boolean`]), `&&`, `||` and unguarded boxes
/// ([`linear_depth`] is `Some`) in which **every `||` has at most one box-bearing side**: `p ∨ []q`
/// with boolean `p` negates to `¬p ∧ ∃succ. ¬q`, a single path; `[]a ∧ []b` negates to a disjunction
/// of diamonds, again one path; a `¬` reaches only booleans (a negated modality is refused by
/// `linear_depth`). The one shape it excludes is `[]a ∨ []b`, false at a state with one `¬a` and one
/// `¬b` successor although every single path satisfies the reading. Every shape the SVA translator
/// emits for `|->` / `|=>` / `##[m:n]` / `throughout` passes (one box per level, a boolean disjunct or
/// conjunct beside it).
///
/// A weak-until block `nu Z. (e && (b || [] Z))` ([`weak_until_parts`], the lowering of
/// `e throughout b[->1]`) counts as a box-bearing leaf: its negation `mu. ¬e ∨ (¬b ∧ <>)` is again
/// one existential path, so the reading stays exact. The compiler judges it with a pending latch
/// rather than a delay chain, which is why it must be the body's SINGLE deepest block: with
/// anything deeper beside it the attempt could not be judged at one cycle.
pub(crate) fn chain_is_exact(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> bool {
    use crate::mu_calculus::Node as MuNode;
    let Some(depth) = linear_depth(formula, id) else {
        return false;
    };
    // Every weak-until block at the body's own depth and in CONJUNCTIVE position (2026-10-23,
    // several blocks: the `ASSERT_FPV_LINEAR_FSM` expansion is one block per enum member, each
    // under its own implication). Per block the compiler reads the body with that block `false`
    // and every other `true`: with the blocks combined only through `&&` — and through `||`
    // against a side that holds no box and no block — the body's failure is exactly the
    // disjunction over blocks of "this block alone decides the attempt and fails", so one pending
    // latch per block is exact. Under a `||` of two blocks it is not (`W1 || W2` fails only when
    // both fail, which no single latch sees), so that shape stays declined.
    let sites = weak_until_sites(formula, id);
    if !sites.iter().all(|(_, k)| *k == depth) || !sites_in_conjunctive_position(formula, id) {
        return false;
    }
    fn walk(f: &crate::mu_calculus::Formula, id: crate::mu_calculus::NodeId) -> bool {
        if is_witness_boolean(f, id) {
            return true;
        }
        match f.node(id) {
            MuNode::Or(a, b) => {
                (!(contains_modality(f, *a) && contains_modality(f, *b)))
                    && walk(f, *a)
                    && walk(f, *b)
            }
            MuNode::And(a, b) => walk(f, *a) && walk(f, *b),
            MuNode::Modal { target, .. } => walk(f, *target),
            MuNode::Nu { .. } => weak_until_parts(f, id).is_some(),
            _ => false,
        }
    }
    walk(formula, id)
}

/// A boolean block the witness monitor compiles: the compound compiler's fragment
/// ([`crate::adapter::reach_rescue::is_compilable_boolean_body`]) plus register-vs-register
/// comparisons (`resp_p != resp_p__past` — every `$stable` / `$changed` / `$past` equality), which
/// a witness needs and the rescue lane does not decide.
pub(crate) fn is_witness_boolean(
    formula: &crate::mu_calculus::Formula,
    id: crate::mu_calculus::NodeId,
) -> bool {
    use crate::adapter::btor2::predicate_expr::{PredicateExpr, parse_predicate_atom_bool};
    use crate::mu_calculus::Node as MuNode;
    match formula.node(id) {
        MuNode::True | MuNode::False => true,
        MuNode::Not(a) => is_witness_boolean(formula, *a),
        MuNode::And(a, b) | MuNode::Or(a, b) => {
            is_witness_boolean(formula, *a) && is_witness_boolean(formula, *b)
        }
        MuNode::Predicate(atom) => matches!(
            parse_predicate_atom_bool(atom),
            Ok(PredicateExpr::Cmp { .. } | PredicateExpr::CmpReg { .. })
        ),
        _ => false,
    }
}

/// Append a `bad` monitor that is reachable iff some path falsifies `body` — read along that
/// path, `[] φ` as "φ at the next cycle" — at some start cycle. Returns the monitored design and
/// the body's box depth `D`.
///
/// `body` is the block under the `AG` (`nu X. (body && [] X)`): any bounded-depth combination of
/// boolean blocks, `&&`, `||` and unguarded boxes, the shape every `|->` / `|=>` / `##n` property
/// the SVA translator emits takes. The monitor judges the attempt that started `D` cycles ago: a
/// block at box depth `k` is compiled once over the current signals and delayed `D - k` cycles
/// through 1-bit latches ([`WITNESS_LATCH_PREFIX`], `init 0`); a `D`-latch chain of ones gates
/// `bad` until `D` cycles have passed, so the zero-initialised history never fabricates a
/// violation.
///
/// # Soundness
///
/// A path that falsifies the one-path reading falsifies `body` at its start: a box is true only
/// if EVERY successor satisfies its target, so it is false wherever the chosen successor fails
/// it. Hence a reachable `bad` is a genuine counterexample to `AG body` — this is what makes the
/// monitor a WITNESS extractor for any bounded body. The converse holds only under
/// [`chain_is_exact`] (every `||` has at most one box-bearing side): there a reachable `bad` is
/// equivalent to a violation, so the same monitor is a DECIDER (Plan 2 / PR C, 2026-10-18); for
/// `[] a || [] b` it is not (false at a state with one `¬a` and one `¬b` successor although every
/// single path satisfies the reading), which is why the rescue gates on `chain_is_exact` and the
/// witness path does not. The latches observe only and never feed back, so the design's reachable
/// states are unchanged.
pub fn emit_bounded_safety_witness_monitor(
    content: &str,
    formula: &crate::mu_calculus::Formula,
    body: crate::mu_calculus::NodeId,
    reset_pinned: bool,
) -> Result<(String, usize), AdapterError> {
    emit_bounded_chain_monitor(content, formula, body, reset_pinned)
}

/// The bounded-chain monitor behind [`emit_bounded_safety_witness_monitor`]: the same compiler,
/// named for its second role (a decider on [`chain_is_exact`] bodies). Delay chains are shared —
/// `delayed(value, cycles)` is memoised per `(value, cycles)` with every prefix reused — so a
/// block that recurs at every level of a 31-deep `##[0:30]` chain costs `D` latches, not `D²/2`.
pub fn emit_bounded_chain_monitor(
    content: &str,
    formula: &crate::mu_calculus::Formula,
    body: crate::mu_calculus::NodeId,
    reset_pinned: bool,
) -> Result<(String, usize), AdapterError> {
    use crate::mu_calculus::Node as MuNode;

    struct Emit<'a> {
        formula: &'a crate::mu_calculus::Formula,
        file: &'a crate::adapter::btor2::ast::Btor2File,
        reset_pinned: bool,
        bool_sort: Nid,
        zero: Nid,
        one: Nid,
        depth: usize,
        latches: usize,
        next_nid: Nid,
        appended: Vec<String>,
        /// `(value, cycles)` → the latch carrying `value` delayed `cycles` cycles (shared prefixes).
        delays: std::collections::HashMap<(Nid, usize), Nid>,
        /// A boolean block compiled once, so the two readings of a weak-until body share its leaves
        /// and delay chains.
        booleans: std::collections::HashMap<crate::mu_calculus::NodeId, Nid>,
        /// The constant each weak-until block (by node) reads as while the bounded part of the
        /// body is compiled (empty outside that compilation — a block met then is an error).
        until: std::collections::HashMap<crate::mu_calculus::NodeId, bool>,
    }
    impl Emit<'_> {
        fn fresh(&mut self, line: String) -> Nid {
            let n = self.next_nid;
            self.next_nid += 1;
            self.appended.push(format!("{n} {line}"));
            n
        }
        /// `value` as it was `cycles` cycles ago — one shared chain per `value`.
        fn delayed(&mut self, value: Nid, cycles: usize) -> Nid {
            if cycles == 0 {
                return value;
            }
            if let Some(&l) = self.delays.get(&(value, cycles)) {
                return l;
            }
            let prev = self.delayed(value, cycles - 1);
            let (sort, zero) = (self.bool_sort, self.zero);
            let symbol = format!("{WITNESS_LATCH_PREFIX}{}", self.latches);
            self.latches += 1;
            let latch = self.fresh(format!("state {sort} {symbol}"));
            self.fresh(format!("init {sort} {latch} {zero}"));
            self.fresh(format!("next {sort} {latch} {prev}"));
            self.delays.insert((value, cycles), latch);
            latch
        }
        /// A boolean block over the current signals ([`is_witness_boolean`]).
        fn boolean(&mut self, id: crate::mu_calculus::NodeId) -> Result<Nid, AdapterError> {
            use crate::adapter::btor2::predicate_expr::{PredicateExpr, parse_predicate_atom_bool};
            let f = self.formula;
            let sort = self.bool_sort;
            match f.node(id) {
                MuNode::Not(a) => {
                    let a = self.boolean(*a)?;
                    Ok(self.fresh(format!("not {sort} {a}")))
                }
                MuNode::And(a, b) => {
                    let (a, b) = (self.boolean(*a)?, self.boolean(*b)?);
                    Ok(self.fresh(format!("and {sort} {a} {b}")))
                }
                MuNode::Or(a, b) => {
                    let (a, b) = (self.boolean(*a)?, self.boolean(*b)?);
                    Ok(self.fresh(format!("or {sort} {a} {b}")))
                }
                MuNode::Predicate(atom) => {
                    if let Ok(PredicateExpr::CmpReg { lhs, op, rhs }) =
                        parse_predicate_atom_bool(atom)
                    {
                        let resolve = |name: &str| {
                            resolve_leaf(self.file, name, self.reset_pinned).ok_or_else(|| {
                                err(format!(
                                    "adapter/btor2/bad_monitor: leaf `{name}` does not resolve"
                                ))
                            })
                        };
                        let ((l, ls), (r, rs)) = (resolve(&lhs)?, resolve(&rhs)?);
                        if ls != rs {
                            return Err(err(format!(
                                "adapter/btor2/bad_monitor: `{atom}` compares different widths"
                            )));
                        }
                        let kw = btor2_cmp_keyword(op);
                        return Ok(self.fresh(format!("{kw} {sort} {l} {r}")));
                    }
                    compile_boolean_subtree(
                        f,
                        id,
                        self.file,
                        self.reset_pinned,
                        sort,
                        &mut self.next_nid,
                        &mut self.appended,
                    )
                }
                _ => compile_boolean_subtree(
                    f,
                    id,
                    self.file,
                    self.reset_pinned,
                    sort,
                    &mut self.next_nid,
                    &mut self.appended,
                ),
            }
        }
        /// A boolean block over the current signals, compiled once per node.
        fn leaf(&mut self, id: crate::mu_calculus::NodeId) -> Result<Nid, AdapterError> {
            if let Some(&n) = self.booleans.get(&id) {
                return Ok(n);
            }
            let n = self.boolean(id)?;
            self.booleans.insert(id, n);
            Ok(n)
        }
        /// The node at box depth `k` of the attempt that started `depth` cycles ago.
        fn node(&mut self, id: crate::mu_calculus::NodeId, k: usize) -> Result<Nid, AdapterError> {
            let f = self.formula;
            if is_witness_boolean(f, id) {
                let now = self.leaf(id)?;
                return Ok(self.delayed(now, self.depth - k));
            }
            let sort = self.bool_sort;
            match f.node(id) {
                MuNode::And(l, r) => {
                    let (a, b) = (self.node(*l, k)?, self.node(*r, k)?);
                    Ok(self.fresh(format!("and {sort} {a} {b}")))
                }
                MuNode::Or(l, r) => {
                    let (a, b) = (self.node(*l, k)?, self.node(*r, k)?);
                    Ok(self.fresh(format!("or {sort} {a} {b}")))
                }
                MuNode::Modal { target, .. } => self.node(*target, k + 1),
                MuNode::Nu { .. } if weak_until_parts(f, id).is_some() => {
                    // The bounded part is compiled once per reading of the blocks (each block
                    // `false` with the others `true`, and all `true`); the blocks themselves are
                    // judged by their pending latches below.
                    let v = self.until.get(&id).copied().ok_or_else(|| {
                        err(
                            "adapter/btor2/bad_monitor: a weak-until block outside the chain \
                             compiler's readings"
                                .into(),
                        )
                    })?;
                    Ok(if v { self.one } else { self.zero })
                }
                other => Err(err(crate::adapter::owner::mununu_limitation(
                    &format!(
                        "adapter/btor2/bad_monitor: the witness monitor reads booleans, `&&`, \
                         `||`, boxes and `e throughout b[->1]` blocks only; found {}",
                        other.kind_name()
                    ),
                    None,
                ))),
            }
        }
    }

    let depth = linear_depth(formula, body).ok_or_else(|| {
        err("adapter/btor2/bad_monitor: the body is not a bounded-depth box / boolean shape".into())
    })?;
    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/bad_monitor: {}", e.message);
        e
    })?;
    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    let bool_sort = find_or_make_bool_sort(&file, &mut next_nid, &mut appended);
    // `init` needs the value's NID below the state's, so the shared constants come first.
    let zero = next_nid;
    next_nid += 1;
    appended.push(format!("{zero} zero {bool_sort}"));
    let one = next_nid;
    next_nid += 1;
    appended.push(format!("{one} one {bool_sort}"));
    let mut e = Emit {
        formula,
        file: &file,
        reset_pinned,
        bool_sort,
        zero,
        one,
        depth,
        latches: 0,
        next_nid,
        appended,
        delays: std::collections::HashMap::new(),
        booleans: std::collections::HashMap::new(),
        until: std::collections::HashMap::new(),
    };
    // `D` cycles have passed: the attempt judged now started at a real cycle.
    let armed = e.delayed(one, depth);
    let sites = weak_until_sites(formula, body);
    if !sites.iter().all(|(_, k)| *k == depth) || !sites_in_conjunctive_position(formula, body) {
        return Err(err(
            "adapter/btor2/bad_monitor: every weak-until block must sit at the body's depth, in \
             conjunctive position"
                .into(),
        ));
    }
    let bad_cond = if sites.is_empty() {
        let holds = e.node(body, 0)?;
        let fails = e.fresh(format!("not {bool_sort} {holds}"));
        e.fresh(format!("and {bool_sort} {armed} {fails} {BAD_COND_SYMBOL}"))
    } else {
        // The body is monotone in each weak-until block `W_i`, and the blocks meet only through
        // `&&` (or against a boolean under `||`). Read with every block `true` it can fail only
        // through a bounded leaf (`fixed`). Read with `W_i := false` and the others `true`, and
        // true with all `true`, block `i` alone decides the attempt — its obligation starts NOW
        // (`trigger_i`), at the blocks' own depth `D`. One pending latch per block carries its
        // obligation from every attempt that reached it until its `b_i`: `active_i = trigger_i ∨
        // pend_i`, `bad` when `active_i ∧ ¬e_i`, `pend_i' = active_i ∧ ¬b_i`. One latch per block
        // is exact — two overlapping obligations of the same block demand the same thing from now
        // on ("`e_i` until the first `b_i`") — and the body's failure is exactly `fixed ∨ ⋁_i
        // bad_i` because the blocks never combine disjunctively (`sites_in_conjunctive_position`).
        for (site, _) in &sites {
            e.until.insert(*site, true);
        }
        let with = e.node(body, 0)?;
        let with_fails = e.fresh(format!("not {bool_sort} {with}"));
        let fixed = e.fresh(format!("and {bool_sort} {armed} {with_fails}"));
        let mut bad = fixed;
        for (i, (site, _)) in sites.iter().enumerate() {
            let (e_block, b_block) =
                weak_until_parts(formula, *site).expect("a site is a weak-until block");
            e.until.insert(*site, false);
            let without = e.node(body, 0)?;
            e.until.insert(*site, true);
            let without_fails = e.fresh(format!("not {bool_sort} {without}"));
            let decides = e.fresh(format!("and {bool_sort} {without_fails} {with}"));
            let trigger = e.fresh(format!("and {bool_sort} {armed} {decides}"));
            let e_now = e.leaf(e_block)?;
            let b_now = e.leaf(b_block)?;
            let suffix = if i == 0 { String::new() } else { i.to_string() };
            let pend = e.fresh(format!(
                "state {bool_sort} {WITNESS_LATCH_PREFIX}until{suffix}"
            ));
            e.latches += 1;
            e.fresh(format!("init {bool_sort} {pend} {zero}"));
            let active = e.fresh(format!("or {bool_sort} {trigger} {pend}"));
            let b_fails = e.fresh(format!("not {bool_sort} {b_now}"));
            let carry = e.fresh(format!("and {bool_sort} {active} {b_fails}"));
            e.fresh(format!("next {bool_sort} {pend} {carry}"));
            let e_fails = e.fresh(format!("not {bool_sort} {e_now}"));
            let bad_until = e.fresh(format!("and {bool_sort} {active} {e_fails}"));
            bad = e.fresh(format!("or {bool_sort} {bad} {bad_until}"));
        }
        e.until.clear();
        // the named `bad` condition
        e.fresh(format!("and {bool_sort} {armed} {bad} {BAD_COND_SYMBOL}"))
    };
    e.fresh(format!("bad {bad_cond}"));
    Ok((monitored(content, &file, &e.appended), depth))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::adapter::btor2::bit_blast;
    use crate::adapter::btor2::concrete_oracle::{
        AgOracle, ag_implies_next, ag_state_atom, reachable_register_states,
    };
    use std::collections::HashMap;

    /// mununu#1513 — the class: a question the file came with, beside the one a monitor adds.
    /// What varies: the emitter, and the kind of the file's line (`bad`, `justice`, `fair`; a
    /// `constraint` is no question and stays).
    #[test]
    fn x1513_the_question_of_a_monitor_is_the_only_one_of_its_model() {
        use crate::adapter::btor2::{kliveness_monitor, l2s_monitor};
        let design = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 req\n4 state 2 st\n5 zero 2\n\
                      6 one 2\n7 init 2 4 5\n8 add 2 4 6\n9 ite 2 3 8 4\n10 next 2 4 9\n\
                      11 eq 1 4 6\n12 bad 11\n13 justice 1 11\n14 fair 3\n15 constraint 3\n\
                      16 output 4 st_o\n17 bad 3 written\n";
        let atom = |signal: &str, value: u64| OracleAtom {
            signal: signal.to_string(),
            op: CmpOp::Eq,
            value: value.into(),
        };
        let formula = |t: &str| crate::mu_calculus::parser::parse(t).expect("parses");
        let invariant = formula("nu X. ((!(st == 3)) && [] X)");
        let block = |f: &crate::mu_calculus::Formula| match f.node(f.root()) {
            crate::mu_calculus::Node::Nu { body, .. } => match f.node(*body) {
                crate::mu_calculus::Node::And(l, _) => *l,
                _ => panic!("a block"),
            },
            _ => panic!("a block"),
        };
        let chain = formula("nu X. (((!(req)) || [] (st == 1)) && [] X)");
        let (req, st) = (("req", CmpOp::Eq, 1), ("st", CmpOp::Eq, 0));
        let monitors: Vec<(&str, String)> = vec![
            (
                "state atom",
                emit_ag_state_atom_monitor(design, "st", CmpOp::Eq, 0, false).unwrap(),
            ),
            (
                "state in set",
                emit_ag_state_in_set_monitor(design, "st", &[0, 1], false).unwrap(),
            ),
            (
                "gray step",
                emit_ag_gray_step_monitor_by_nid(design, 4, 2).unwrap(),
            ),
            (
                "implies next",
                emit_ag_implies_next_monitor(design, &atom("req", 1), &atom("st", 1), false)
                    .unwrap(),
            ),
            (
                "invariant",
                emit_ag_boolean_invariant_monitor(design, &invariant, block(&invariant), false)
                    .unwrap(),
            ),
            (
                "chain",
                emit_bounded_chain_monitor(design, &chain, block(&chain), false)
                    .unwrap()
                    .0,
            ),
            (
                "l2s",
                l2s_monitor::emit_response_l2s_monitor(design, req, st, false).unwrap(),
            ),
            (
                "l2s under fairness",
                l2s_monitor::emit_response_l2s_monitor_under_fairness(
                    design,
                    req,
                    st,
                    &[req],
                    false,
                )
                .unwrap(),
            ),
            (
                "k-liveness of a justice line",
                kliveness_monitor::emit_kliveness_monitor(design, 0, 2).unwrap(),
            ),
            (
                "k-liveness",
                kliveness_monitor::emit_response_kliveness_monitor(design, req, st, &[], false, 2)
                    .unwrap(),
            ),
        ];
        let max_nid = parser::parse(design)
            .unwrap()
            .lines
            .iter()
            .map(|l| l.nid)
            .max()
            .unwrap();
        for (what, text) in &monitors {
            let file = parser::parse(text).expect("re-parses");
            let bads: Vec<Nid> = file
                .lines
                .iter()
                .filter_map(|l| match &l.node {
                    Node::Bad { signal } => Some(signal.nid()),
                    _ => None,
                })
                .collect();
            assert_eq!(bads.len(), 1, "{what}:\n{text}");
            assert!(
                bads[0] > max_nid,
                "{what}: the monitor's own, not the file's"
            );
            assert!(
                !file
                    .lines
                    .iter()
                    .any(|l| matches!(l.node, Node::Justice { .. } | Node::Fair { .. })),
                "{what}"
            );
            for kept in ["15 constraint 3", "16 output 4 st_o", "10 next 2 4 9"] {
                assert!(text.lines().any(|l| l == kept), "{what}: `{kept}`");
            }
        }
    }

    /// mununu#1012 — the out-of-range table: a constant past the signal's width fixes the answer.
    #[test]
    fn a_constant_past_the_signals_width_fixes_the_comparison() {
        for (op, truth) in [
            (CmpOp::Eq, false),
            (CmpOp::Ne, true),
            (CmpOp::Lt, true),
            (CmpOp::Le, true),
            (CmpOp::Gt, false),
            (CmpOp::Ge, false),
        ] {
            assert_eq!(out_of_range_cmp(Some(3), op, 8), Some(truth), "{op:?}");
            assert_eq!(out_of_range_cmp(Some(3), op, 7), None, "7 fits 3 bits");
        }
        assert_eq!(out_of_range_cmp(None, CmpOp::Lt, 8), None, "unknown width");
        assert_eq!(out_of_range_cmp(Some(128), CmpOp::Lt, u128::MAX), None);
    }

    /// mununu#1012 — on a 3-bit counter `AG(k < 8)` is a tautology: its monitor's `bad` is never
    /// reachable. The parent emitted `constd <3-bit sort> 8`: native BMC refuses that monitor
    /// (`ConstantOutOfRange`, measured — this test fails there on its `expect`), and the exact
    /// engine reads the constant at its sort's width as 0, so `bad = !(k < 0)` fires at once —
    /// the contradictory-assume reading of the issue. The control `AG(k < 7)` is still violated.
    #[test]
    fn a_tautology_over_a_narrow_register_is_not_violated() {
        const COUNTER3: &str = "1 sort bitvec 3\n2 zero 1\n3 one 1\n4 state 1 k\n\
                                5 init 1 4 2\n6 add 1 4 3\n7 next 1 4 6\n";
        let reach = |value: u128| {
            let out =
                emit_ag_state_atom_monitor(COUNTER3, "k", CmpOp::Lt, value, false).expect("emits");
            let file = parser::parse(&out).expect("re-parses");
            crate::adapter::btor2::native_bmc::bmc_bad_reachable(&file, 10).expect("bmc runs")
        };
        assert!(
            matches!(
                reach(8),
                crate::adapter::btor2::native_bmc::BmcOutcome::NoCexWithin { .. }
            ),
            "AG(k < 8) on a 3-bit k must not be violated"
        );
        assert!(
            matches!(
                reach(7),
                crate::adapter::btor2::native_bmc::BmcOutcome::Violated { depth: 7 }
            ),
            "the control AG(k < 7) is violated when k reaches 7"
        );
    }

    // 2-bit FSM cycling 0→1→2→0 (never 3); deterministic (input-free). Same shape
    // as concrete_oracle's CYCLE_FSM so the monitor + the oracle see one design.
    const CYCLE_FSM: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 state 2 state
4 zero 2
5 one 2
6 constd 2 2
7 eq 1 3 6
8 add 2 3 5
9 ite 2 7 4 8
10 next 2 3 9
11 init 2 3 4
";

    /// Is `mununu_bad` true at any reachable state of the augmented design?
    /// (Re-enumerates, so any synthesised latch state is included.)
    fn bad_is_reachable(augmented: &str) -> bool {
        let file = parser::parse(augmented).expect("augmented btor2 parses");
        let reach = reachable_register_states(&file, 256, 8).expect("reach");
        let observe = vec![BAD_COND_SYMBOL.to_string()];
        for st in &reach.states {
            let regs: HashMap<String, u128> = st.iter().map(|(k, v)| (k.clone(), *v)).collect();
            let out = bit_blast::simulate_one_step_observe(&file, &regs, &HashMap::new(), &observe)
                .expect("observe step");
            if out.observed.get(BAD_COND_SYMBOL).copied().unwrap_or(0) != 0 {
                return true;
            }
        }
        false
    }

    #[test]
    fn state_atom_monitor_parses_and_has_one_bad() {
        let out = emit_ag_state_atom_monitor(CYCLE_FSM, "state", CmpOp::Ne, 3, false).unwrap();
        let file = parser::parse(&out).expect("parses");
        let bads = file
            .lines
            .iter()
            .filter(|l| matches!(l.node, Node::Bad { .. }))
            .count();
        assert_eq!(bads, 1, "exactly one bad monitor");
    }

    #[test]
    fn state_atom_monitor_matches_oracle_holds() {
        // AG(state != 3): 3 unreachable → oracle Holds → bad must NOT be reachable.
        assert_eq!(
            ag_state_atom(
                &parser::parse(CYCLE_FSM).unwrap(),
                "state",
                CmpOp::Ne,
                3,
                256,
                8,
                false
            )
            .unwrap(),
            AgOracle::Holds
        );
        let out = emit_ag_state_atom_monitor(CYCLE_FSM, "state", CmpOp::Ne, 3, false).unwrap();
        assert!(!bad_is_reachable(&out), "Holds ⇒ bad unreachable");
    }

    #[test]
    fn state_atom_monitor_matches_oracle_violated() {
        // AG(state != 1): 1 reachable → oracle Violated → bad must be reachable.
        assert!(matches!(
            ag_state_atom(
                &parser::parse(CYCLE_FSM).unwrap(),
                "state",
                CmpOp::Ne,
                1,
                256,
                8,
                false
            )
            .unwrap(),
            AgOracle::Violated(_)
        ));
        let out = emit_ag_state_atom_monitor(CYCLE_FSM, "state", CmpOp::Ne, 1, false).unwrap();
        assert!(bad_is_reachable(&out), "Violated ⇒ bad reachable");
    }

    #[test]
    fn implies_next_monitor_matches_oracle_holds() {
        // AG(state==0 |=> state==1): from 0 the next is always 1 → Holds → no bad.
        let ante = OracleAtom::new("state", CmpOp::Eq, 0);
        let cons = OracleAtom::new("state", CmpOp::Eq, 1);
        assert_eq!(
            ag_implies_next(
                &parser::parse(CYCLE_FSM).unwrap(),
                &ante,
                &cons,
                256,
                8,
                false
            )
            .unwrap(),
            AgOracle::Holds
        );
        let out = emit_ag_implies_next_monitor(CYCLE_FSM, &ante, &cons, false).unwrap();
        assert!(!bad_is_reachable(&out), "Holds ⇒ bad unreachable");
    }

    #[test]
    fn implies_next_monitor_matches_oracle_violated() {
        // AG(state==0 |=> state==2): from 0 the next is 1, not 2 → Violated → bad.
        let ante = OracleAtom::new("state", CmpOp::Eq, 0);
        let cons = OracleAtom::new("state", CmpOp::Eq, 2);
        assert!(matches!(
            ag_implies_next(
                &parser::parse(CYCLE_FSM).unwrap(),
                &ante,
                &cons,
                256,
                8,
                false
            )
            .unwrap(),
            AgOracle::Violated(_)
        ));
        let out = emit_ag_implies_next_monitor(CYCLE_FSM, &ante, &cons, false).unwrap();
        assert!(bad_is_reachable(&out), "Violated ⇒ bad reachable");
    }

    #[test]
    fn implies_next_synthesises_the_latch() {
        let ante = OracleAtom::new("state", CmpOp::Eq, 0);
        let cons = OracleAtom::new("state", CmpOp::Eq, 1);
        let out = emit_ag_implies_next_monitor(CYCLE_FSM, &ante, &cons, false).unwrap();
        let file = parser::parse(&out).expect("parses");
        let symbols = parser::collect_symbols(&file);
        assert!(
            symbols.values().any(|s| s == ANTE_PREV_SYMBOL),
            "the |=> monitor latches the antecedent"
        );
    }

    #[test]
    fn non_state_signal_is_rejected() {
        assert!(emit_ag_state_atom_monitor(CYCLE_FSM, "nope", CmpOp::Eq, 0, false).is_err());
    }

    /// mununu#1121 — a width prints as the number or as "unknown width", never as an
    /// `Option`.
    #[test]
    fn x1121_a_width_prints_as_a_number_or_unknown_width() {
        assert_eq!(width_or_unknown(Some(8)), "8");
        assert_eq!(width_or_unknown(None), "unknown width");
    }
}

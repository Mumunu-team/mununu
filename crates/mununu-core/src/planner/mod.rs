//! Verification execution planner (verification-execution-planner Phase 3 / roadmap P2.1–P2.2).
//!
//! The portfolio `verify-auto` path runs a four-stage pipeline (the common-IR hub):
//!
//! 1. [`prepare_model`](crate::adapter::slang::verify_auto::prepare_model) — build the shared
//!    prepared model ONCE (slang extract + yosys lift + reset/pin), an operator-independent IR.
//! 2. [`plan`] — the ladder (exact → cube → explicit) **plus** the per-property COST RATIONALE:
//!    from the model's facts (`property_class` × cone-vs-cap × diameter proxy) predict which engine
//!    will decide each property, and why (the decision table). This is where the planner's
//!    reasoning lives.
//! 3. [`execute`] — drive each operator over the shared model, merge under the runtime soundness
//!    guard ([`merge_portfolio_reports`](crate::adapter::slang::verify_auto::merge_portfolio_reports)),
//!    and attach the rationale as `plan-cost` / `plan-accuracy` telemetry ONCE (never a verdict change).
//! 4. `verify_auto_impl` — the pure per-engine leaf; runs one engine, no planning.
//!
//! **Verdict-equivalent by construction:** the plan is a fixed precision ladder + reactive rescue
//! (`escalate_bottom`) + early-exit; the rationale is a telemetry hint, not a dispatch decision (a
//! sound faster-abstain on the diameter case is un-achievable — see the plan doc). The single-engine
//! path (a user-picked `--engine`) skips plan/execute and runs `verify_auto_impl` directly.
//!
//! See `.claude/plans/verification-execution-planner.md` + `.claude/plans/cost-annotated-plan-telemetry.md`.

// A crash is a defect of the class (docs/policies/failure-paths.md): no module under here unwraps
// outside its tests. An `expect` names the invariant the code itself set up.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use crate::adapter::slang::verify_auto::{
    AutoVerifyReport, BottomReason, NoteLevel, PortfolioMode, PreparedModel, VerificationNote,
    VerifyAutoOptions, VerifyOutcome, merge_portfolio_reports, outcome_definite, replan_merged,
    verify_auto_impl,
};
mod entry;
use crate::adapter::yosys::YosysOptions;
use crate::adapter::{AdapterError, AdapterErrorKind};
pub use crate::routing::{
    Confidence, Estimate, MISS_CONE_WIDTH_UNKNOWN, MISS_FORMULA_UNPARSED, MISS_MODEL_UNPARSED,
    MemoryClass, RoutingMiss, RoutingRationale, ShapeFacts, TimeBand,
};
pub use entry::{
    MutateReport, PlanReport, PropertyFlip, mutate_and_compare, plan_auto, verify_auto,
};

/// One physical engine operator — a single-engine [`verify_auto`] pass.
///
/// P2.1a covers the μ-calculus engine leaves (the precision ladder). Abstraction transforms
/// (cutpoint / predicate-seed) and the ⊥-reactive rescue edges become operators in later
/// increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineOp {
    /// Mirrors the CLI/API `--engine` label (the value the merge keys provenance on).
    pub label: &'static str,
    /// Select the may/must cube ("symbolic") engine.
    pub symbolic_engine: bool,
    /// Select the full-state exact BDD ("exact-symbolic") engine.
    pub exact_symbolic: bool,
}

/// The physical plan — the ordered engine operators, how to schedule them, and the per-property
/// COST RATIONALE (which engine the planner predicts will decide each property, and why). The
/// rationale is the planner's reasoning made explicit; it is attached as `plan-cost` /
/// `plan-accuracy` telemetry by [`execute`], never a verdict change.
#[derive(Debug, Clone)]
pub struct PhysicalPlan {
    /// Operators in precision order (exact first).
    pub ops: Vec<EngineOp>,
    /// `Sequential` = run in order, merge after each, stop when no ⊥ property remains (the
    /// budget win); `Parallel` = run all concurrently, merge once. A single-op plan runs the
    /// same under either mode.
    pub mode: PortfolioMode,
    /// Per-property routing rationale (empty when the plan was built without a prepared model —
    /// e.g. the plan unit-tests). Computed by [`plan`] from the prepared model's facts.
    pub rationale: Vec<RoutingRationale>,
    /// mununu#941 — the properties with no rationale, each with its reason.
    pub misses: Vec<RoutingMiss>,
}

/// The logical verification task — the planner's input.
///
/// **P2.1a form:** the *pre-lift bundle* the SV `verify-auto` entry already holds (sources +
/// lift options + verify options). It migrates to the plan doc's
/// `(Sts, MuFormula, posture, ModelFacts, hints, budget)` form when the common-IR hub lands
/// (Phase 2); the seam is introduced now so later phases extend this struct, not the call
/// graph. Borrows its inputs — cheap to build at the dispatch point.
pub struct VerificationTask<'a> {
    /// `(file_name, content)`, the first being the primary source.
    pub sources: &'a [(String, String)],
    /// The SV → BTOR2 lift options.
    pub yosys_opts: &'a YosysOptions,
    /// The verify-auto options (engine intent, budgets, rescue gates, hints).
    pub opts: &'a VerifyAutoOptions,
}

/// The μ-calculus engine precision ladder (exact → symbolic-cube → explicit-CEGAR) — the
/// order the portfolio has always used. Exact first: 2-valued, never-⊥ within its bit cap,
/// richest witness; the two cube engines are complementary fallbacks the parity differential
/// proved never contradict it. (Relocated verbatim from `verify_auto`'s `PORTFOLIO_ENGINES`.)
const PRECISION_LADDER: [EngineOp; 3] = [
    EngineOp {
        label: "exact-symbolic",
        symbolic_engine: false,
        exact_symbolic: true,
    },
    EngineOp {
        label: "symbolic",
        symbolic_engine: true,
        exact_symbolic: false,
    },
    EngineOp {
        label: "explicit",
        symbolic_engine: false,
        exact_symbolic: false,
    },
];

/// mununu#543 W1 — order the precision ladder by how many properties the planner predicts each
/// operator will decide, descending, with the ladder itself as the stable tiebreak.
///
/// The planner has computed a per-property `predicted_engine` since P2.2d and spent it purely on
/// telemetry, while the portfolio ran a HARDCODED `exact → symbolic → explicit` regardless. Under
/// `Sequential` the portfolio early-exits once no ⊥ property remains, so running an operator the
/// planner expects to decide nothing FIRST is a wasted pass over every property.
///
/// Deliberately conservative in two ways:
///
/// * **Ties keep precision order** (`sort_by_key` is stable). So when exact is predicted to decide
///   as much as anything else — the common case — the order is byte-identical to before, and exact
///   keeps its place. That matters beyond cost: exact is 2-valued, never ⊥ within its bit cap, and
///   carries the richest witness, so demoting it when it WOULD have decided would buy a cheaper run
///   at the price of a poorer counterexample.
/// * **An empty rationale keeps the ladder.** No prepared model (the plan unit-tests) ⇒ no reorder.
///
/// This does NOT change verdicts. The merge takes the first *definite* verdict per property and the
/// three engines are differential-validated never to contradict each other, so reordering can change
/// which engine is *credited* for a verdict, never the verdict. That is the falsifier for this
/// change: any verdict movement across the corpus means the engines do not in fact agree, and the
/// reorder must be reverted rather than the disagreement papered over.
fn ladder_ordered_by_prediction(rationale: &[RoutingRationale]) -> Vec<EngineOp> {
    let mut ops = PRECISION_LADDER.to_vec();
    if rationale.is_empty() {
        return ops;
    }
    ops.sort_by_key(|op| {
        std::cmp::Reverse(
            rationale
                .iter()
                .filter(|r| r.predicted_engine == op.label)
                .count(),
        )
    });
    ops
}

/// Rule-based planner (P2.1a): reproduce today's fixed engine selection. A portfolio intent
/// emits the full precision ladder in the requested mode; a single-engine intent emits just
/// that operator. (P2.2 makes this cost-based off `ModelFacts` — cone-vs-cap, property-class
/// → verdict requirement.)
pub(crate) fn plan(prepared: Option<&PreparedModel>, opts: &VerifyAutoOptions) -> PhysicalPlan {
    // The planner's cost reasoning, made explicit: from the prepared model's facts, predict the
    // deciding engine + why for each property (the decision table). Empty when no model is supplied
    // (the plan unit-tests build the ladder alone). This is what `execute` attaches as telemetry —
    // and, since mununu#543 (W1), what ORDERS the ladder.
    let (mut rationale, misses) = prepared
        .map(|m| annotate_routing_explained(&m.btor2, &m.properties()))
        .unwrap_or_default();
    if opts.rescue_bottom_safety && prepared.is_some_and(PreparedModel::has_a_tick_per_clock) {
        route_ticked_safety_to_the_portfolio(&mut rationale);
    }
    let (ops, mode) = match opts.portfolio {
        Some(mode) => (ladder_ordered_by_prediction(&rationale), mode),
        None => (
            vec![EngineOp {
                label: single_engine_label(opts),
                symbolic_engine: opts.symbolic_engine,
                exact_symbolic: opts.exact_symbolic,
            }],
            PortfolioMode::Sequential,
        ),
    };
    PhysicalPlan {
        ops,
        mode,
        rationale,
        misses,
    }
}

/// mununu#1487 — with a free tick per clock a safety row goes to the reachability portfolio first
/// (`verify_auto::safety_row_by_the_portfolio`), whatever its cone's width: the rationale says so.
fn route_ticked_safety_to_the_portfolio(rationale: &mut [RoutingRationale]) {
    for r in rationale
        .iter_mut()
        .filter(|r| r.class == crate::mu_calculus::PropertyClass::Safety)
    {
        r.predicted_engine = "reach-portfolio";
        r.why = format!(
            "safety/reachability, cone {}b, each clock ticks on its own → the reachability \
             portfolio (native BMC / IC3 members) is asked before the selected engine",
            r.cone_bits
        );
    }
}

/// The `--engine` label a single-engine option pair resolves to (exact takes precedence, as
/// in `engine_selection`).
fn single_engine_label(opts: &VerifyAutoOptions) -> &'static str {
    match (opts.symbolic_engine, opts.exact_symbolic) {
        (_, true) => "exact-symbolic",
        (true, false) => "symbolic",
        (false, false) => "explicit",
    }
}

/// Execute the plan: run each engine operator as a single-engine [`verify_auto`] pass and
/// merge under the runtime soundness guard. Relocated verbatim from the former
/// `verify_auto_portfolio` — behaviour-identical, so the portfolio's verdicts are unchanged.
/// Plan 2 / PR C — one portfolio member's option set: the portfolio disabled and the two engine
/// flags forced to the operator's pair (so the inner call runs exactly one engine and does not
/// recurse), the ⊥ re-plan DEFERRED to the merged report ([`replan_once`] runs it after every
/// member), and the breadcrumb appended from the second member on (the first truncates).
pub(crate) fn member_options(
    base: &VerifyAutoOptions,
    op: &EngineOp,
    index: usize,
    skip_rows: std::collections::HashSet<String>,
) -> VerifyAutoOptions {
    let mut o = base.clone();
    o.portfolio = None;
    o.symbolic_engine = op.symbolic_engine;
    o.exact_symbolic = op.exact_symbolic;
    o.replan_defer = true;
    o.breadcrumb_append = index > 0;
    // J3 — the base's own skip set (the rows a breadcrumb resumed) holds on EVERY member, the
    // first and the parallel ones included; the merge-so-far's decided rows are added to it.
    o.skip_rows.extend(skip_rows);
    o
}

/// Plan 4 / PR D3 (mununu#733) — the rows a merged report has decided: what the next sequential
/// member leaves alone. The merge keeps the FIRST definite verdict, so a later member's work on
/// these rows could never change a verdict — it was pure cost (the census design `keymgr_ctrl`:
/// 256 s → 1 092 s once the cube's SMT image ran on rows the exact engine decides). Trade-off,
/// recorded: the runtime contradiction alarm of the merge no longer fires in sequential mode on a
/// row a member skipped; the parallel mode and the census stay the differential check.
/// mununu#1368 — and the rows a member alarmed on (an engine contradiction): the alarm is the
/// row's verdict for the run, so the next member leaves them alone too.
pub(crate) fn decided_rows(report: &AutoVerifyReport) -> std::collections::HashSet<String> {
    report
        .properties
        .iter()
        .filter(|p| outcome_definite(&p.outcome).is_some() || p.is_alarmed())
        .map(|p| p.name.clone())
        .collect()
}

/// Plan 2 / PR C — the ⊥ re-plan ONCE per run, on the merged report: exactly the rows no engine
/// decided, each paying the rescue once ([`replan_merged`]). A `portfolio-replan` note records how
/// many rows it took and how many it decided (telemetry; never a verdict). Before this every member
/// re-planned its own ⊥ rows — on the full OpenTitan `edn` IP, fifteen 60-s slices in the first
/// member on rows the second member's main pass decided in a second each.
fn replan_once(
    mut merged: AutoVerifyReport,
    prepared: &PreparedModel,
    opts: &VerifyAutoOptions,
) -> AutoVerifyReport {
    // N0.1 — a row the run was told not to attempt (`only_rows`) is ⊥ by selection, not by an
    // engine: the rescue loop leaves it alone (`escalate_bottom_with_slice`), and it is not an
    // undecided row here either, so the note counts what the re-plan took. Only `only_rows`
    // leaves a `NotAttempted` row in a MERGED report (a member's `NotAttempted` is always
    // overridden by the earlier member's definite verdict it deferred to).
    let undecided = |r: &AutoVerifyReport| {
        r.properties
            .iter()
            .filter(|p| {
                outcome_definite(&p.outcome).is_none()
                    && !matches!(p.bottom_reason, Some(BottomReason::NotAttempted))
                    // mununu#1411 — a withheld vacuous pass is settled, not undecided.
                    && !crate::adapter::slang::verify_auto::is_withheld_vacuous(p)
            })
            .count()
    };
    // PR A1 — the fault posture's post-pass runs on the merged report whether or not a row is
    // undecided (every row may be definite and still vacuous).
    crate::adapter::slang::verify_auto::finish_fault_posture(&mut merged, prepared, opts);
    // mununu#1073 — a response row a member refuted without the run's `GF` fairness is undecided:
    // reopened here, before the count, so a report whose every row "is decided" still re-plans it.
    crate::adapter::slang::verify_auto::reopen_violations_decided_without_fairness(
        &mut merged,
        prepared.fairness_assumes(),
    );
    let before = undecided(&merged);
    if before == 0 {
        return merged;
    }
    replan_merged(
        &mut merged,
        &prepared.btor2,
        prepared.fairness_assumes(),
        opts,
    );
    // …and again after it: the rows the re-plan decided (the counter chains, by the reach
    // rescue) are HOLDS only now. Idempotent.
    crate::adapter::slang::verify_auto::finish_fault_posture(&mut merged, prepared, opts);
    let decided = before - undecided(&merged);
    merged.notes.push(VerificationNote {
        kind: "portfolio-replan".to_string(),
        level: NoteLevel::Info,
        summary: format!(
            "the ⊥ re-plan ran once, after every engine: {before} undecided row(s) re-planned, \
             {decided} decided"
        ),
        detail: "The portfolio members leave their ⊥ rows alone; the planner re-plans the MERGED \
                 report once, so the reach rescue is paid once per undecided row and never on a \
                 row another engine's main pass decides. Before this each member re-planned its \
                 own ⊥ rows."
            .to_string(),
        items: Vec::new(),
        property: None,
    });
    merged
}

/// PR D3 — the final verdict of every property as a `merged` breadcrumb record (append mode: the
/// members' own records precede it), so a consumer's "take the last record per property" reads the
/// verdict that ships. No-op when `MUNUNU_VERIFY_AUTO_PARTIAL_JSON` is unset.
fn record_merged_breadcrumb(report: &AutoVerifyReport, run: Option<&str>) {
    let mut crumb =
        crate::adapter::partial_json::Breadcrumb::from_env_with_append(true).with_run(run);
    if !crumb.is_active() {
        return;
    }
    for (i, p) in report.properties.iter().enumerate() {
        crumb.record(i, &p.name, p.outcome.label(), "merged", None);
    }
}

/// PR D3 — telemetry: how many rows each later sequential member left to an earlier one's verdict
/// (never a verdict change).
fn with_skip_note(
    mut rep: AutoVerifyReport,
    skipped: &[(&'static str, usize)],
) -> AutoVerifyReport {
    let total: usize = skipped.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return rep;
    }
    rep.notes.push(VerificationNote {
        kind: "portfolio-skip".to_string(),
        level: NoteLevel::Info,
        summary: format!(
            "{total} row-run(s) skipped: a later portfolio member does not re-run a row an earlier \
             one decided"
        ),
        detail: "The sequential portfolio merges after each member and keeps the FIRST definite \
                 verdict, so a later member's work on a decided row could never change it. Since \
                 mununu#733 the member records those rows as `not-attempted` and spends nothing on \
                 them (measured: `keymgr_ctrl` 1 092 s → the exact engine's time alone). Trade-off: \
                 the merge's contradiction alarm no longer fires in sequential mode on a row a member \
                 skipped; the parallel mode and the census remain the differential check."
            .to_string(),
        items: skipped
            .iter()
            .map(|(label, n)| format!("{label}: {n} row(s) left to an earlier member"))
            .collect(),
        property: None,
    });
    rep
}

pub(crate) fn execute(
    plan: &PhysicalPlan,
    prepared: &PreparedModel,
    task: &VerificationTask,
) -> Result<AutoVerifyReport, AdapterError> {
    // Attach the plan's cost RATIONALE as telemetry on the final report — one `plan-cost` note per
    // property + one `plan-accuracy` self-check. The precision ladder + reactive rescue decided the
    // verdicts; this only explains + checks the routing (never a verdict change). Computed ONCE by
    // `plan()` from the shared prepared model, so it is not recomputed per operator (the reasoning
    // lives in the planner now, not in `verify_auto_impl`).
    let attach = |mut rep: AutoVerifyReport| -> AutoVerifyReport {
        // J4: the same rationale as data, so a consumer reads the features without parsing prose.
        rep.routing = plan.rationale.clone();
        rep.routing_misses = plan.misses.clone();
        for r in &plan.rationale {
            rep.notes.push(routing_rationale_note(r));
        }
        if let Some(a) = plan_accuracy_note(&plan.rationale, &rep) {
            rep.notes.push(a);
        }
        rep
    };

    // PR C — the merged report gets the ⊥ re-plan once, then the rationale (so `plan-accuracy`
    // judges the verdicts that ship). PR D3 — and one `merged` breadcrumb record per property: the
    // members' records are theirs alone (a later member writes `unknown` for every row it left to
    // an earlier one), so the LAST record of a property is the verdict that ships only once this
    // one is written.
    let finish = |merged: Result<AutoVerifyReport, AdapterError>| {
        merged.map(|r| {
            let r = attach(replan_once(r, prepared, task.opts));
            record_merged_breadcrumb(&r, task.opts.run_fingerprint.as_deref());
            r
        })
    };

    match plan.mode {
        PortfolioMode::Sequential => {
            let mut runs: Vec<(&str, Result<AutoVerifyReport, AdapterError>)> = Vec::new();
            // PR D3 — the rows the merge-so-far decided; the next member leaves them alone.
            let mut decided: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut skipped: Vec<(&'static str, usize)> = Vec::new();
            for (i, op) in plan.ops.iter().enumerate() {
                if i > 0 {
                    skipped.push((op.label, decided.len()));
                }
                let o = member_options(task.opts, op, i, decided.clone());
                let run =
                    verify_auto_impl(task.sources, task.yosys_opts, &o, Some(prepared.clone()));
                runs.push((op.label, run));
                // Early-exit as soon as the MERGE so far leaves no ⊥ property (the budget win).
                let merged = merge_portfolio_reports(&runs, plan.mode);
                if let Ok(rep) = &merged {
                    decided = decided_rows(rep);
                    if rep
                        .properties
                        .iter()
                        .all(|p| outcome_definite(&p.outcome).is_some())
                    {
                        return finish(merged).map(|r| with_skip_note(r, &skipped));
                    }
                }
            }
            finish(merge_portfolio_reports(&runs, plan.mode)).map(|r| with_skip_note(r, &skipped))
        }
        PortfolioMode::Parallel => {
            // Scoped threads borrow the task's sources / yosys_opts; each owns its option clone
            // AND its own clone of the shared prepared model (so no engine re-runs the prep).
            // mununu#504 — a spawned thread inherits NOTHING from the parent's thread-local
            // budget, so each engine thread must re-install it, or the parallel portfolio would
            // silently run unbounded while the sequential one is bounded.
            // `run_budget`'s `budget_is_not_inherited_by_a_spawned_thread` pins that behaviour,
            // and this is the site it exists to protect.
            let parent_budget = crate::adapter::run_budget::current();
            let runs: Vec<(&str, Result<AutoVerifyReport, AdapterError>)> =
                std::thread::scope(|scope| {
                    let handles: Vec<(&str, _)> = plan
                        .ops
                        .iter()
                        .enumerate()
                        .map(|(i, op)| {
                            // Parallel members have no merge-so-far: nothing to skip.
                            let o = member_options(task.opts, op, i, Default::default());
                            let pm = prepared.clone();
                            let b = parent_budget.clone();
                            (
                                op.label,
                                scope.spawn(move || {
                                    let _g = crate::adapter::run_budget::enter(&b);
                                    verify_auto_impl(task.sources, task.yosys_opts, &o, Some(pm))
                                }),
                            )
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|(label, h)| {
                            let r = h.join().unwrap_or_else(|_| {
                                Err(AdapterError {
                                    kind: AdapterErrorKind::IrConsistencyError,
                                    message: format!("portfolio: engine `{label}` panicked"),
                                    location: None,
                                })
                            });
                            (label, r)
                        })
                        .collect()
                });
            finish(merge_portfolio_reports(&runs, plan.mode))
        }
    }
}

/// A **composed** recoverability plan — the point of a *planner*: mechanisms combine. It runs the
/// SOUND, transferable levers as one plan on the (caller-scoped) model:
///
///   exact-first (COI-shrunk) → cube + ranking + guard-atoms + **Craig** on the same model.
///
/// Every verdict it returns TRANSFERS to the design as given: a definite exact verdict, or a
/// definite 3-valued-KMTS verdict (sound at every alternation depth incl. νμ, Bruns–Godefroid).
///
/// **No auto-input-pinning (removed 2026-07-26 — it was unsound).** An earlier version config-pinned
/// the in-cone free inputs to 0 as a "combination component" and returned the pinned verdict. That is
/// UNSOUND for `AG EF`: recoverability is **not monotone under input-restriction**. Pinning an input
/// to a constant restricts BOTH the reachable states (weakening the outer `AG`) AND the available
/// recovery paths (strengthening the inner `EF`), so neither direction transfers —
/// - a pinned **HOLDS** omits every other input valuation (holds only for the pins), and
/// - a pinned **VIOLATED** can be spurious, because pinning removes the very recovery transitions the
///   inputs would steer through.
///
/// Measured on the wall-class set: the only ⊥→"decided" case the input-pin produced was `staller` —
/// a genuinely VIOLATED design whose stall the input-pin *hid*, yielding a non-transferable scoped
/// HOLDS that (had the scope been dropped) is a spurious verdict. Auto-config-value was already 0
/// full-space payoff. A caller wanting an operational sub-question pins RESET itself and passes the
/// scoped model in — reset-gating is sound and is the caller's scoping to make, not this plan's to
/// apply silently to free inputs.
pub fn solve_recoverability_combined(
    design_btor2: &str,
    target: &str,
) -> Result<crate::verdict::PropertyVerdict, String> {
    use crate::adapter::btor2::cegar::PredicateSource;
    use crate::adapter::recoverability::{
        verify_recoverability, verify_recoverability_scalable_with_source,
    };
    use crate::verdict::PropertyVerdict;

    // exact-first (with COI) — the strongest sound oracle; then the scalable cube path, which itself
    // composes cube + ranking + guard-atoms + Craig. Both transfer to the model as given.
    let exact_first = verify_recoverability(design_btor2, target);
    if matches!(
        exact_first,
        Ok(PropertyVerdict::Holds | PropertyVerdict::Violated)
    ) {
        return exact_first;
    }
    verify_recoverability_scalable_with_source(
        design_btor2,
        target,
        &[],
        PredicateSource::CraigInterpolation,
    )
}

// ---- P2.2d: cost-annotated plan telemetry (per-property routing rationale) --------------------
//
// The planner's per-property cost reasoning, made explicit: from the measured facts
// (property-class × cone-vs-cap × diameter proxy) predict WHICH engine will decide each property
// and WHY. Telemetry — a `plan-cost` note per property + one `plan-accuracy` summary — NEVER a
// verdict change (the precision ladder + reactive rescue still decide). See
// `.claude/plans/cost-annotated-plan-telemetry.md` (P-1 / option 2a). This is the article's
// "watch the planner reason about cost" spine and the agent/PWA loop's actionable "why + what next".

/// The DECISION TABLE — the engine-ROUTING classification, made explicit. Pure function of the
/// facts; returns `(routed_engine, why)`. `"⊥"` means no engine is routed to it at all.
///
/// # ⚠️ This routes; it does not predict decidability (mununu#548 cause (b))
///
/// `fits` answers *"may the exact engine be admitted at all"*, *not* *"will it converge"*. Two
/// reasons it cannot answer the second, and the rationale strings below say "admissible" rather
/// than "decides" because of them:
///
/// 1. **With no `MUNUNU_BDD_MAX_BITS`, the comparison is a tautology over the whole default band.**
///    The cap is [`effective_bitblast_cap`](crate::adapter::btor2::symbolic_bitblast)'s
///    `max(40, min(cone, 192))`, so for every cone between 40 and 192 bits **`cap == cone_bits` by
///    construction** and `fits` is unconditionally true. `fits` is really `cone_bits <= 192`.
///    the consumer's reported case — a 127-bit cone against a "127-bit cap", predicted decidable, outcome
///    ⊥ — is the norm across that band, not a boundary case.
/// 2. **Width does not predict convergence, and this is measured.** `AUTO_CAP_CEILING`'s own doc
///    records `twocount32`: a 65-bit cone, smaller than i2c's decidable 173, whose `EF` fixpoint
///    grinds ~1M preimages for ≈132 minutes. It concludes *"the cap can NOT be the tractability
///    gate — the `ExactModel::deadline` wall-clock backstop is"* — and that backstop has been **off
///    by default since mununu#553**, because a wall clock makes the verdict host-dependent. So the
///    gate its own source names as the real one no longer runs unless asked.
///
/// What actually bounds convergence is `MUNUNU_BDD_ITER_BUDGET` and `MUNUNU_BDD_FIXPOINT_NODES`,
/// neither of which is a function of cone width — deciders and non-deciders overlap 6.2× in node
/// count. Treat every string below as *"this is the engine we try first"*.
fn predict_engine(
    class: crate::mu_calculus::PropertyClass,
    cone_bits: u32,
    cap: u32,
    diameter_log2: Option<u32>,
) -> (&'static str, String) {
    use crate::mu_calculus::PropertyClass;
    // Admissibility, not tractability — see this function's doc.
    let fits = cone_bits <= cap;
    match class {
        PropertyClass::Safety | PropertyClass::Reachability => {
            if fits {
                (
                    "exact-symbolic",
                    format!(
                        "safety/reachability, cone {cone_bits}b ≤ {cap}b cap → exact is \
                         ADMISSIBLE for `bad`-reachability; convergence is set by the iteration / \
                         node budgets, which the width does not predict"
                    ),
                )
            } else {
                (
                    "reach-portfolio",
                    format!(
                        "safety/reachability, cone {cone_bits}b > {cap}b cap → exact over-cap; the \
                         reachability portfolio (native BMC / IC3 members) decides wide `bad`-reachability"
                    ),
                )
            }
        }
        PropertyClass::Liveness => match (fits, diameter_log2) {
            (true, None) => (
                "exact-symbolic",
                format!(
                    "recoverability/liveness, small control cone {cone_bits}b ≤ {cap}b cap, no wide \
                     counter → exact is ADMISSIBLE for the branching fixpoint (no counter-shaped \
                     diameter found; convergence still rests on the iteration budget)"
                ),
            ),
            (true, Some(w)) => (
                "ranking",
                format!(
                    "recoverability/liveness, cone fits but a {w}-bit in-cone counter (~2^{w} \
                     diameter) → exact abstains on the iteration budget; a ranking certificate \
                     decides a well-founded descent, else an honest ⊥"
                ),
            ),
            (false, _) => (
                "cube",
                format!(
                    "recoverability/liveness, cone {cone_bits}b > {cap}b cap → exact over-cap; cube \
                     predicate-abstraction (a register-dominated / value-dependent recovery is an \
                     honest ⊥)"
                ),
            ),
        },
        PropertyClass::Mixed | PropertyClass::Propositional => (
            "exact-symbolic",
            format!(
                "{} property, cone {cone_bits}b → routed to exact-symbolic (admissible; \
                 convergence is a budget question, not a width one)",
                class.name()
            ),
        ),
    }
}

/// Compute the routing rationale for each `(name, mu-formula)` property from the design's facts —
/// the planner's cost reasoning, made explicit. Pure over `(btor2, formulas)`; runs NO engine (the
/// diameter is the free structural proxy). A formula that fails to parse is skipped (its own Skip
/// provenance covers it).
pub fn annotate_routing(
    design_btor2: &str,
    properties: &[(String, String)],
) -> Vec<RoutingRationale> {
    annotate_routing_explained(design_btor2, properties).0
}

/// [`annotate_routing`] plus, for every property it could not estimate, the reason.
pub fn annotate_routing_explained(
    design_btor2: &str,
    properties: &[(String, String)],
) -> (Vec<RoutingRationale>, Vec<RoutingMiss>) {
    use crate::adapter::btor2::model_facts::ModelFacts;
    use crate::adapter::btor2::symbolic_bitblast::formula_seed_atoms;
    use crate::mu_calculus::parser as mu_parser;

    let miss = |name: &str, reason: &'static str| RoutingMiss {
        property: name.to_string(),
        reason,
    };
    let Ok(file) = crate::adapter::btor2::parser::parse(design_btor2) else {
        return (
            Vec::new(),
            properties
                .iter()
                .map(|(n, _)| miss(n, MISS_MODEL_UNPARSED))
                .collect(),
        );
    };
    let facts = ModelFacts::new(&file);
    let mut out = Vec::new();
    let mut misses = Vec::new();
    for (name, formula_str) in properties {
        let Ok(formula) = mu_parser::parse(formula_str) else {
            misses.push(miss(name, MISS_FORMULA_UNPARSED));
            continue;
        };
        let class = formula.property_class();
        let atoms = formula_seed_atoms(&formula);
        // mununu#577 — no width, no prediction. `predict_engine` decides on `cone_bits <= cap`,
        // so feeding it a defaulted 0 produced a confident "exact decides definitely" for a
        // design whose width had never been established. An absent rationale is the honest
        // output; a fabricated one is what sent a reader chasing the wrong half of a bug.
        let Some((cone_bits, cap)) = facts.cone_vs_cap(&atoms) else {
            misses.push(miss(name, MISS_CONE_WIDTH_UNKNOWN));
            continue;
        };
        let diameter_log2 = facts.cone_counter_diameter_log2(&atoms);
        let (predicted_engine, why) = predict_engine(class, cone_bits, cap, diameter_log2);
        out.push(RoutingRationale {
            property: name.clone(),
            class,
            cone_bits,
            cap,
            diameter_log2,
            predicted_engine,
            why,
            shape: shape_facts(&facts, &formula, &atoms),
        });
    }
    (out, misses)
}

/// Roadmap J2 — the static shape of one property: its cone's multipliers / dividers, memories and
/// inputs (from the same cone slice the row facts read — mununu#966: the facts' memoized slice,
/// so the planner and the row facts of one run compute it once per property), and its
/// formula's alternation and constancy. No solving.
fn shape_facts(
    facts: &crate::adapter::btor2::model_facts::ModelFacts<'_>,
    formula: &crate::mu_calculus::Formula,
    atoms: &[String],
) -> ShapeFacts {
    use crate::adapter::btor2::ast::{Node, Op};
    let slice = facts.cone_slice(atoms);
    let arith_ops = slice
        .lines
        .iter()
        .filter(|l| {
            matches!(
                &l.node,
                Node::Op {
                    op: Op::Mul | Op::Sdiv | Op::Udiv | Op::Srem | Op::Urem | Op::Smod,
                    ..
                }
            )
        })
        .count();
    ShapeFacts {
        arith_ops: u32::try_from(arith_ops).unwrap_or(u32::MAX),
        array_states: u32::try_from(slice.array_state_names().len()).unwrap_or(u32::MAX),
        inputs: u32::try_from(slice.inputs().count()).unwrap_or(u32::MAX),
        alternation: u32::try_from(formula.alternation_depth()).unwrap_or(u32::MAX),
        constant: formula.constant_value().is_some(),
        relational_atoms: relational_atoms(formula),
    }
}

/// Roadmap J2 — the formula's register-versus-register comparison atoms (`a == b`, `a == b + k`):
/// the shape the predicate cube cannot seed as a dimension, so the row falls to the exact
/// skip-rescue pass.
fn relational_atoms(formula: &crate::mu_calculus::Formula) -> u32 {
    use crate::adapter::btor2::predicate_expr::{PredicateExpr as P, parse_predicate_expr};
    use crate::mu_calculus::Node;
    fn count(e: &P) -> u32 {
        match e {
            P::CmpReg { .. } | P::CmpRegAddend { .. } => 1,
            P::And(a, b) | P::Or(a, b) => count(a) + count(b),
            P::Not(a) => count(a),
            P::Cmp { .. } | P::Select { .. } => 0,
        }
    }
    let n: usize = formula
        .nodes()
        .iter()
        .filter_map(|node| match node {
            Node::Predicate(a) => parse_predicate_expr(a).ok().map(|e| count(&e) as usize),
            _ => None,
        })
        .sum();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Render one rationale as a `plan-cost` telemetry note.
fn routing_rationale_note(r: &RoutingRationale) -> VerificationNote {
    let cmp = if r.cone_bits <= r.cap { "≤" } else { ">" };
    let diam = r
        .diameter_log2
        .map(|w| format!(", {w}-bit in-cone counter"))
        .unwrap_or_default();
    VerificationNote {
        kind: "plan-cost".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{}` ({}, cone {}b {} {}b cap{}) → predicted `{}`: {}",
            r.property,
            r.class.name(),
            r.cone_bits,
            cmp,
            r.cap,
            diam,
            r.predicted_engine,
            r.why
        ),
        detail: format!(
            "The planner's per-property cost prediction (telemetry, NOT a verdict): from the \
             measured facts — property class, cone-of-influence bits vs the exact engine's bit cap, \
             and the in-cone diameter proxy — the operator most likely to decide this property is \
             `{}`. The precision ladder + reactive rescue still run unchanged; this only explains \
             the expected routing.",
            r.predicted_engine
        ),
        items: Vec::new(),
        property: Some(r.property.clone()),
    }
}

/// P2.2d self-check — tally each property's ROUTING against its ACTUAL outcome
/// (`Holds`/`Violated` = decided; `Unknown`/`Skipped` = not). A telemetry signal, and a regression
/// guard against decision-table drift, never an error.
///
/// ⚠️ **Not a scored prediction** (mununu#548 cause (b)). It once reported "predicted … (decidable)",
/// which let a run contradict itself: a consumer read `predicted exact-symbolic (decidable),
/// outcome ⊥` with no way to tell whether the note or the verdict was wrong. Neither was — the
/// routing is admissibility on cone width, and width does not bound convergence. See
/// [`predict_engine`]'s doc for the measurements.
fn plan_accuracy_note(
    rationales: &[RoutingRationale],
    report: &AutoVerifyReport,
) -> Option<VerificationNote> {
    if rationales.is_empty() {
        return None;
    }
    let mut matched = 0usize;
    let mut total = 0usize;
    let mut divergences: Vec<String> = Vec::new();
    for r in rationales {
        let Some(prop) = report.properties.iter().find(|p| p.name == r.property) else {
            continue;
        };
        // N0.1 / J3 — a row the run was told not to attempt (`only_rows`, a resumed row) says
        // nothing about the routing: no engine ran, so it is neither a match nor a divergence.
        if matches!(prop.bottom_reason, Some(BottomReason::NotAttempted)) {
            continue;
        }
        total += 1;
        // mununu#548 cause (b) — `routed` is NOT a decidability prediction. It used to be reported
        // as "(decidable)", which made a run contradict itself: a consumer read
        // `predicted exact-symbolic (decidable), outcome ⊥` and could not tell whether the note or
        // the verdict was wrong. Neither was: the routing was admissibility, and it was being
        // printed as a forecast. See `predict_engine`'s doc for why width cannot forecast this.
        let routed_to_an_engine = r.predicted_engine != "⊥";
        let actually_decided = matches!(
            prop.outcome,
            VerifyOutcome::Holds | VerifyOutcome::Violated { .. }
        );
        if routed_to_an_engine == actually_decided {
            matched += 1;
        } else {
            divergences.push(format!(
                "{}: routed to `{}` ({}), outcome {}",
                r.property,
                r.predicted_engine,
                if routed_to_an_engine {
                    "admissible — not a forecast"
                } else {
                    "no engine routed"
                },
                match &prop.outcome {
                    VerifyOutcome::Holds => "HOLDS".to_string(),
                    VerifyOutcome::Violated { .. } => "VIOLATED".to_string(),
                    VerifyOutcome::Unknown { .. } => "⊥".to_string(),
                    VerifyOutcome::Skipped { .. } => "Skipped".to_string(),
                }
            ));
        }
    }
    if total == 0 {
        return None;
    }
    Some(VerificationNote {
        kind: "plan-accuracy".into(),
        level: NoteLevel::Info,
        summary: format!(
            "planner routing vs outcome: {matched}/{total} properties were decided by a routed \
             engine (routing is ADMISSIBILITY, not a decidability forecast)"
        ),
        detail: if divergences.is_empty() {
            "Every property routed to an engine was decided by one. Note this is a routing-vs-\
             outcome tally, NOT a scored prediction: a cone within the bit cap means the exact \
             engine may be ADMITTED, never that it converges — convergence is bounded by \
             MUNUNU_BDD_ITER_BUDGET and MUNUNU_BDD_FIXPOINT_NODES, and deciders and non-deciders \
             overlap 6.2x in node count."
                .to_string()
        } else {
            "Divergences below — telemetry, never an error. A property routed to an engine that \
             returned ⊥ is NOT a failed prediction, because no decidability was predicted: the \
             routing says the engine was admissible on cone width, and width does not bound \
             convergence (a 65-bit free counter grinds ~1M preimages while a 173-bit control cone \
             decides). Read the property's own `bottom_reason` for why it did not converge."
                .to_string()
        },
        items: divergences,
        property: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts_with(portfolio: Option<PortfolioMode>, sym: bool, exact: bool) -> VerifyAutoOptions {
        VerifyAutoOptions {
            portfolio,
            symbolic_engine: sym,
            exact_symbolic: exact,
            ..Default::default()
        }
    }

    /// mununu#1487 — on a model with a tick per clock the rationale of a safety row names the
    /// portfolio that is asked first; every other row keeps its own.
    #[test]
    fn x1487_a_ticked_safety_row_is_routed_to_the_portfolio() {
        use crate::mu_calculus::PropertyClass;
        let row = |class| RoutingRationale {
            property: "p".into(),
            class,
            cone_bits: 8,
            cap: 40,
            diameter_log2: None,
            predicted_engine: "exact-symbolic",
            why: "as computed".into(),
            shape: Default::default(),
        };
        let mut rows = [row(PropertyClass::Safety), row(PropertyClass::Liveness)];
        route_ticked_safety_to_the_portfolio(&mut rows);
        assert_eq!(rows[0].predicted_engine, "reach-portfolio");
        assert!(rows[0].why.contains("each clock ticks on its own"));
        assert_eq!(rows[1].predicted_engine, "exact-symbolic");
        assert_eq!(rows[1].why, "as computed");
    }

    /// mununu#543 W1 — the ladder is ordered by the planner's own per-property prediction.
    ///
    /// The prediction has existed since P2.2d and was spent purely on telemetry while the
    /// portfolio ran a hardcoded `exact → symbolic → explicit`. Under `Sequential` the portfolio
    /// early-exits once no ⊥ property remains, so running an operator the planner expects to
    /// decide nothing FIRST is a wasted pass over every property.
    #[test]
    fn w1_ladder_is_ordered_by_predicted_decider_count() {
        use super::{RoutingRationale, ladder_ordered_by_prediction};
        use crate::mu_calculus::PropertyClass;
        let r = |engine: &'static str| RoutingRationale {
            property: format!("p_{engine}"),
            class: PropertyClass::Safety,
            cone_bits: 8,
            cap: 40,
            diameter_log2: None,
            predicted_engine: engine,
            why: String::new(),
            shape: Default::default(),
        };

        // Planner expects `explicit` to decide two and `symbolic` one; exact none.
        let ops = ladder_ordered_by_prediction(&[r("explicit"), r("explicit"), r("symbolic")]);
        let labels: Vec<&str> = ops.iter().map(|o| o.label).collect();
        assert_eq!(
            labels,
            vec!["explicit", "symbolic", "exact-symbolic"],
            "the operator predicted to decide most properties runs first"
        );
    }

    /// ...and it is CONSERVATIVE: a tie keeps precision order, so exact keeps its place whenever
    /// it is predicted to decide as much as anything else. That is not only about cost — exact is
    /// 2-valued, never ⊥ within its bit cap, and carries the richest witness, so demoting it when
    /// it would have decided buys a cheaper run at the price of a poorer counterexample.
    #[test]
    fn w1_a_tie_keeps_the_precision_ladder_and_no_model_keeps_it_too() {
        use super::{PRECISION_LADDER, RoutingRationale, ladder_ordered_by_prediction};
        use crate::mu_calculus::PropertyClass;
        let ladder: Vec<&str> = PRECISION_LADDER.iter().map(|o| o.label).collect();

        // No prepared model ⇒ no rationale ⇒ no reorder.
        let empty = ladder_ordered_by_prediction(&[]);
        assert_eq!(
            empty.iter().map(|o| o.label).collect::<Vec<_>>(),
            ladder,
            "an empty rationale must leave the ladder untouched"
        );

        // One property each ⇒ all counts equal ⇒ stable sort preserves precision order.
        let r = |engine: &'static str| RoutingRationale {
            property: format!("p_{engine}"),
            class: PropertyClass::Safety,
            cone_bits: 8,
            cap: 40,
            diameter_log2: None,
            predicted_engine: engine,
            why: String::new(),
            shape: Default::default(),
        };
        let tied =
            ladder_ordered_by_prediction(&[r("exact-symbolic"), r("symbolic"), r("explicit")]);
        assert_eq!(
            tied.iter().map(|o| o.label).collect::<Vec<_>>(),
            ladder,
            "a tie must keep exact first — precision order is the tiebreak"
        );
    }

    /// PR C — every member defers its ⊥ re-plan to the merged report ([`super::replan_once`]), only
    /// the first member truncates the breadcrumb, the engine pair is the operator's and the
    /// portfolio is off; a single-engine run (the base options) re-plans its own rows.
    #[test]
    fn member_options_defer_the_replan_and_append_from_the_second_member() {
        use super::{PRECISION_LADDER, member_options};
        let base = opts_with(Some(PortfolioMode::Sequential), false, false);
        assert!(
            !base.replan_defer,
            "a single-engine run re-plans its own rows"
        );
        assert!(base.skip_rows.is_empty());
        for (i, op) in PRECISION_LADDER.iter().enumerate() {
            // PR D3 — the rows the merge-so-far decided travel to every later member.
            let decided: std::collections::HashSet<String> = (i > 0)
                .then(|| "p_decided".to_string())
                .into_iter()
                .collect();
            let o = member_options(&base, op, i, decided.clone());
            assert_eq!(o.skip_rows, decided, "{}", op.label);
            assert!(o.replan_defer, "{}", op.label);
            assert_eq!(o.breadcrumb_append, i > 0, "{}", op.label);
            assert!(o.portfolio.is_none(), "{}", op.label);
            assert_eq!(
                (o.symbolic_engine, o.exact_symbolic),
                (op.symbolic_engine, op.exact_symbolic),
                "{}",
                op.label
            );
        }
    }

    /// PR D3 (mununu#733) — the merge-so-far's DEFINITE rows are what a later member leaves alone;
    /// an `Unknown` or `Skipped` row is still everyone's to try.
    #[test]
    fn decided_rows_lists_the_definite_rows() {
        use super::decided_rows;
        use crate::adapter::slang::verify_auto::{BottomReason, PropertyVerdict};
        let row = |name: &str, outcome: VerifyOutcome| PropertyVerdict {
            name: name.to_string(),
            label: None,
            kind: crate::adapter::slang::translate::SvaKind::Assert,
            formula: "nu X. ((q == 0) && [] X)".to_string(),
            outcome,
            seeded_predicates: Vec::new(),
            counterexample: None,
            bottom_reason: None,
            decided_by: None,
            vacuity: None,
            portfolio: None,
        };
        let rep = AutoVerifyReport {
            properties: vec![
                row("h", VerifyOutcome::Holds),
                row("v", VerifyOutcome::Violated { false_cells: 1 }),
                row("u", VerifyOutcome::Unknown { unknown_cells: 1 }),
                row(
                    "s",
                    VerifyOutcome::Skipped {
                        reason: "atom not cube-bindable".to_string(),
                    },
                ),
            ],
            ..Default::default()
        };
        let d = decided_rows(&rep);
        assert_eq!(
            d,
            ["h".to_string(), "v".to_string()].into_iter().collect(),
            "{d:?}"
        );
        let _ = BottomReason::NotAttempted; // the variant the skipped rows carry
    }

    /// mununu#1368 — a row a member alarmed on (an engine contradiction) is settled for the run:
    /// the next sequential member leaves it alone, as it does a definite row. An `Unknown` with
    /// any other reason is still everyone's to try.
    #[test]
    fn x1368_decided_rows_lists_an_alarmed_row() {
        use super::decided_rows;
        use crate::adapter::slang::verify_auto::{BottomReason, PropertyVerdict};
        let row = |name: &str, reason: BottomReason| PropertyVerdict {
            name: name.to_string(),
            label: None,
            kind: crate::adapter::slang::translate::SvaKind::Assert,
            formula: "nu X. ((q == 0) && [] X)".to_string(),
            outcome: VerifyOutcome::Unknown { unknown_cells: 0 },
            seeded_predicates: Vec::new(),
            counterexample: None,
            bottom_reason: Some(reason),
            decided_by: None,
            vacuity: None,
            portfolio: None,
        };
        let rep = AutoVerifyReport {
            properties: vec![
                row(
                    "alarmed",
                    BottomReason::EngineContradiction {
                        detail: "Violated@[exact-symbolic] vs Holds@[ic3]".to_string(),
                    },
                ),
                row("budget", BottomReason::BudgetExpired),
                row("open", BottomReason::UnclassifiedBottom),
            ],
            ..Default::default()
        };
        let d = decided_rows(&rep);
        assert_eq!(d, ["alarmed".to_string()].into_iter().collect(), "{d:?}");
    }

    #[test]
    fn plan_portfolio_sequential_emits_the_precision_ladder() {
        let o = opts_with(Some(PortfolioMode::Sequential), false, false);
        // No prepared model in the unit test → the ladder alone (empty rationale).
        let p = plan(None, &o);
        assert_eq!(p.mode, PortfolioMode::Sequential);
        assert_eq!(
            p.ops.iter().map(|e| e.label).collect::<Vec<_>>(),
            vec!["exact-symbolic", "symbolic", "explicit"],
            "portfolio must plan the exact-first precision ladder"
        );
    }

    #[test]
    fn plan_portfolio_parallel_keeps_the_ladder_and_mode() {
        let o = opts_with(Some(PortfolioMode::Parallel), false, false);
        let p = plan(None, &o);
        assert_eq!(p.mode, PortfolioMode::Parallel);
        assert_eq!(p.ops.len(), 3);
    }

    #[test]
    fn plan_single_engine_emits_one_op() {
        for (sym, exact, label) in [
            (false, true, "exact-symbolic"),
            (true, false, "symbolic"),
            (false, false, "explicit"),
        ] {
            let o = opts_with(None, sym, exact);
            let p = plan(None, &o);
            assert_eq!(p.ops.len(), 1, "single-engine intent → one operator");
            assert_eq!(p.ops[0].label, label);
        }
    }

    // ---- P2.2b: residual-register-aware over-cap Skip diagnostic --------------------------

    fn skipped_report(name: &str, formula: &str) -> AutoVerifyReport {
        use crate::adapter::slang::translate::SvaKind;
        use crate::adapter::slang::verify_auto::PropertyVerdict;
        AutoVerifyReport {
            routing_misses: Vec::new(),
            assumptions: Default::default(),
            properties: vec![PropertyVerdict {
                name: name.into(),
                label: None,
                kind: SvaKind::Assert,
                formula: formula.into(),
                outcome: VerifyOutcome::Skipped {
                    reason: "cone too wide".into(),
                },
                seeded_predicates: Vec::new(),
                counterexample: None,
                bottom_reason: None,
                decided_by: None,
                vacuity: None,
                portfolio: None,
            }],
            unsupported: Vec::new(),
            unasked: Vec::new(),
            diagnostics: Default::default(),
            notes: Vec::new(),
            property_wall_ms: Default::default(),
            routing: Vec::new(),
            resumed: Default::default(),
            run_ms: None,
            lift_ms: None,
        }
    }

    #[test]
    fn skip_note_register_dominated_says_config_value_cannot_help() {
        // A 300-bit self-incrementing register: the property cone is 300 bits, ALL register
        // (no in-cone inputs), so residual = 300 > the 192-bit cap — pinning inputs can't help.
        let btor2 = "\
1 sort bitvec 300
2 sort bitvec 1
3 state 1 big
4 one 1
5 add 1 3 4
6 next 1 3 5
";
        let report = skipped_report("p_reg", "mu X.(big == 0 || <> X)");
        let notes = crate::adapter::slang::verify_auto::skip_over_cap_notes(&report, btor2);
        assert_eq!(
            notes.len(),
            1,
            "an over-cap Skipped property gets one diagnostic"
        );
        let n = &notes[0];
        assert!(
            n.summary.contains("register-dominated"),
            "summary must flag register-domination: {}",
            n.summary
        );
        assert!(
            n.detail.contains("CANNOT") && n.detail.contains("register reduction"),
            "detail must say config-value cannot help + point at register reduction: {}",
            n.detail
        );
    }

    #[test]
    fn skip_note_input_inflated_points_at_config_value() {
        // A 300-bit INPUT feeding a 1-bit register: cone = 301 (1 register + 300 input), so
        // residual = 1 ≤ the 192-bit cap — pinning the input via --pin decides it.
        let btor2 = "\
1 sort bitvec 300
2 sort bitvec 1
3 input 1 wide
4 state 2 flag
5 zero 1
6 eq 2 3 5
7 next 2 4 6
";
        let report = skipped_report("p_io", "mu X.(flag == 1 || <> X)");
        let notes = crate::adapter::slang::verify_auto::skip_over_cap_notes(&report, btor2);
        assert_eq!(
            notes.len(),
            1,
            "an over-cap Skipped property gets one diagnostic"
        );
        let n = &notes[0];
        assert!(
            n.summary.contains("config-value decidable"),
            "summary must flag config-value decidability: {}",
            n.summary
        );
        assert!(
            n.detail.contains("--pin") && n.detail.contains("INPUT-inflated"),
            "detail must point at --pin on an input-inflated cone: {}",
            n.detail
        );
    }

    // ---- mununu#462: the bit-blast OOM Skip note ---------------------------------------------

    #[test]
    fn bitblast_oom_skip_emits_size_note_and_spares_other_properties() {
        // A report where ONE property abstained with an "arena exhausted" reason (the bit-blast
        // OOM), alongside a DECIDED property. The classifier emits exactly one `skip-bitblast-oom`
        // note — naming the cone size + `--param` — for the abstained property, and NONE for the
        // decided one: the whole point of mununu#462 is that one over-budget property no longer
        // taints (or crashes) the rest of the run.
        use crate::adapter::slang::translate::SvaKind;
        use crate::adapter::slang::verify_auto::PropertyVerdict;
        // A 300-bit self-incrementing register → a measurable wide cone for `big == 0`.
        let btor2 = "\
1 sort bitvec 300
2 sort bitvec 1
3 state 1 big
4 one 1
5 add 1 3 4
6 next 1 3 5
";
        let report = AutoVerifyReport {
            routing_misses: Vec::new(),
            assumptions: Default::default(),
            properties: vec![
                PropertyVerdict {
                    name: "p_wide".into(),
                    label: None,
                    kind: SvaKind::Assert,
                    formula: "mu X.(big == 0 || <> X)".into(),
                    outcome: VerifyOutcome::Skipped {
                        reason: "CEGAR error: symbolic bit-blaster: BDD arena exhausted \
                                 (OxiDD OutOfMemory) — the cone does not compress to a tractable \
                                 BDD; use `--engine explicit`"
                            .into(),
                    },
                    seeded_predicates: Vec::new(),
                    counterexample: None,
                    bottom_reason: None,
                    decided_by: None,
                    vacuity: None,
                    portfolio: None,
                },
                PropertyVerdict {
                    name: "p_ok".into(),
                    label: None,
                    kind: SvaKind::Assert,
                    formula: "big == 0".into(),
                    outcome: VerifyOutcome::Holds,
                    seeded_predicates: Vec::new(),
                    counterexample: None,
                    bottom_reason: None,
                    decided_by: None,
                    vacuity: None,
                    portfolio: None,
                },
            ],
            unsupported: Vec::new(),
            unasked: Vec::new(),
            diagnostics: Default::default(),
            notes: Vec::new(),
            property_wall_ms: Default::default(),
            routing: Vec::new(),
            resumed: Default::default(),
            run_ms: None,
            lift_ms: None,
        };
        let notes = crate::adapter::slang::verify_auto::skip_over_cap_notes(&report, btor2);
        let oom: Vec<_> = notes
            .iter()
            .filter(|n| n.kind == "skip-bitblast-oom")
            .collect();
        assert_eq!(
            oom.len(),
            1,
            "exactly one bit-blast-OOM note — for the abstained property only, not the decided one"
        );
        let n = oom[0];
        assert!(
            n.summary.contains("p_wide"),
            "note names the abstained property: {}",
            n.summary
        );
        assert!(
            n.summary.contains("bit") && n.summary.contains("300"),
            "summary names the state-bit size: {}",
            n.summary
        );
        assert!(
            n.detail.contains("--param"),
            "detail points at the --param width lever: {}",
            n.detail
        );
        assert!(
            !notes
                .iter()
                .any(|nn| nn.kind == "skip-bitblast-oom" && nn.summary.contains("p_ok")),
            "a decided property must not receive a bit-blast-OOM note",
        );
    }

    // ---- P2.2c: the diameter-proxy Skip note --------------------------------------------------

    #[test]
    fn skip_note_diameter_bound_flags_in_cone_down_counter() {
        // A recoverability property Skipped whose cone FITS the cap (a 16-bit counter) but carries
        // a down-counter → the abstention is attributed to the ITERATION budget (2^16 diameter),
        // NOT the bit cap. (mununu#929: a counter under 12 bits is not diameter-bound.)
        let btor2 = "\
1 sort bitvec 16
2 sort bitvec 1
3 state 1 cnt
4 ones 1
5 zero 1
6 one 1
7 eq 2 3 5
8 sub 1 3 6
9 ite 1 7 4 8
10 next 1 3 9
11 init 1 3 4
";
        let mut report = skipped_report("p_drain", "nu Y.((mu X.(cnt == 0 || <> X)) && [] Y)");
        // mununu#1162 — the note explains the abstention the row has: the iteration budget.
        report.properties[0].outcome = VerifyOutcome::Skipped {
            reason: "exact symbolic MC: symbolic bit-blaster: abstained on the ITERATION budget \
                     (1048577 > 1048576)"
                .into(),
        };
        let notes = crate::adapter::slang::verify_auto::skip_over_cap_notes(&report, btor2);
        assert_eq!(notes.len(), 1, "the diameter-bound note fires: {notes:?}");
        assert_eq!(notes[0].kind, "skip-diameter-bound");
        assert!(
            notes[0].summary.contains("DIAMETER") && notes[0].summary.contains("16-bit"),
            "summary must attribute the Skip to the 16-bit-counter diameter: {}",
            notes[0].summary
        );
        assert!(
            notes[0].detail.contains("RANKING"),
            "detail must point at the ranking lever, not register reduction: {}",
            notes[0].detail
        );
    }

    #[test]
    fn skip_note_no_diameter_claim_without_a_counter() {
        // A Skipped property over a plain toggle (no counter, cone under cap) gets NO diameter
        // note — the proxy honestly says nothing when it cannot tell (no over-claiming).
        let btor2 =
            "1 sort bitvec 1\n2 state 1 flag\n3 not 1 2\n4 next 1 2 3\n5 zero 1\n6 init 1 2 5\n";
        let report = skipped_report("p_flag", "nu Y.((mu X.(flag == 1 || <> X)) && [] Y)");
        let notes = crate::adapter::slang::verify_auto::skip_over_cap_notes(&report, btor2);
        assert!(
            notes.is_empty(),
            "no counter in cone ⇒ no diameter note (honest silence): {notes:?}"
        );
    }

    // ---- P2.2d: cost-annotated plan telemetry -------------------------------------------------

    #[test]
    fn predict_engine_decision_table() {
        use crate::mu_calculus::PropertyClass::*;
        // safety, cone fits the cap → exact decides.
        assert_eq!(predict_engine(Safety, 40, 192, None).0, "exact-symbolic");
        // safety, over cap → the reachability portfolio (BMC / IC3 members) decides wide safety.
        assert_eq!(predict_engine(Safety, 300, 192, None).0, "reach-portfolio");
        // reachability, fits → exact.
        assert_eq!(
            predict_engine(Reachability, 10, 192, None).0,
            "exact-symbolic"
        );
        // liveness/νμ-recoverability, small control cone, no counter → exact.
        assert_eq!(predict_engine(Liveness, 20, 192, None).0, "exact-symbolic");
        // liveness, cone fits BUT a wide in-cone counter → exact abstains on the diameter → ranking.
        assert_eq!(predict_engine(Liveness, 40, 192, Some(24)).0, "ranking");
        // liveness, over cap (value/register-dominated) → cube (→ honest ⊥).
        assert_eq!(predict_engine(Liveness, 300, 192, None).0, "cube");
    }

    #[test]
    fn annotate_routing_reads_the_facts_and_predicts_ranking_for_a_counter_recovery() {
        // A down-counter recoverability: the cone FITS the cap (16-bit) but carries an in-cone
        // counter → the diameter proxy fires → the planner predicts `ranking` (exact will abstain).
        let btor2 = "1 sort bitvec 16\n2 sort bitvec 1\n3 state 1 cnt\n4 ones 1\n5 zero 1\n\
                     6 one 1\n7 eq 2 3 5\n8 sub 1 3 6\n9 ite 1 7 4 8\n10 next 1 3 9\n11 init 1 3 4\n";
        let props = vec![(
            "p_drain".to_string(),
            "nu Y.((mu X.(cnt == 0 || <> X)) && [] Y)".to_string(),
        )];
        let r = annotate_routing(btor2, &props);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].class, crate::mu_calculus::PropertyClass::Liveness);
        assert_eq!(
            r[0].diameter_log2,
            Some(16),
            "the 16-bit in-cone counter is seen"
        );
        assert_eq!(r[0].predicted_engine, "ranking");
        // The rendered note carries the measured facts inline (article material).
        let note = routing_rationale_note(&r[0]);
        assert_eq!(note.kind, "plan-cost");
        assert!(note.summary.contains("in-cone counter") && note.summary.contains("ranking"));
    }

    /// Roadmap J3 — the base's own skip set (the rows a breadcrumb resumed) reaches EVERY member,
    /// the first one and the parallel ones included; the merge-so-far's decided rows are added.
    #[test]
    fn member_options_keep_the_bases_resumed_rows_on_every_member() {
        use super::{PRECISION_LADDER, member_options};
        let mut base = opts_with(Some(PortfolioMode::Sequential), false, false);
        base.skip_rows.insert("p_resumed".to_string());
        for (i, op) in PRECISION_LADDER.iter().enumerate() {
            let decided: std::collections::HashSet<String> = (i > 0)
                .then(|| "p_decided".to_string())
                .into_iter()
                .collect();
            let o = member_options(&base, op, i, decided.clone());
            assert!(
                o.skip_rows.contains("p_resumed"),
                "{}: {:?}",
                op.label,
                o.skip_rows
            );
            assert_eq!(o.skip_rows.contains("p_decided"), i > 0, "{}", op.label);
        }
        // The parallel members pass an empty decided set and still skip the resumed row.
        let o = member_options(&base, &PRECISION_LADDER[0], 0, Default::default());
        assert_eq!(o.skip_rows.len(), 1);
    }

    fn j2_row(
        class: crate::mu_calculus::PropertyClass,
        cone_bits: u32,
        diameter: Option<u32>,
        shape: super::ShapeFacts,
    ) -> RoutingRationale {
        RoutingRationale {
            property: "p".into(),
            class,
            cone_bits,
            cap: 192,
            diameter_log2: diameter,
            predicted_engine: "x",
            why: String::new(),
            shape,
        }
    }

    /// Roadmap J2 — every cell of the measured table, in its precedence order, each pinned to the
    /// rows that put it there (`mununu-private` `e2e-history/j2-falsifier/`).
    #[test]
    fn the_cost_table_gives_each_shape_its_measured_band() {
        use super::{Confidence as Cf, MemoryClass as Mc, ShapeFacts, TimeBand as Tb};
        use crate::mu_calculus::PropertyClass as C;
        let band = |r: RoutingRationale| {
            let e = r.estimate();
            (e.time_band, e.memory_class, e.confidence)
        };
        let shape = |f: fn(&mut ShapeFacts)| {
            let mut s = ShapeFacts::default();
            f(&mut s);
            s
        };
        // constant formula wins over everything (edn: 14/14 seconds).
        assert_eq!(
            band(j2_row(
                C::Safety,
                3290,
                None,
                shape(|s| {
                    s.constant = true;
                    s.relational_atoms = 3
                })
            )),
            (Tb::Seconds, Mc::Small, Cf::High)
        );
        // in the cap the exact engine decides an alternating row (the differential corpus's 19
        // in-cap alternating rows: 1 s or less); over the cap it is minutes (below).
        assert_eq!(
            band(j2_row(C::Liveness, 30, None, shape(|s| s.alternation = 2))).0,
            Tb::Seconds
        );
        assert_eq!(
            band(j2_row(C::Mixed, 30, None, shape(|s| s.alternation = 2))).0,
            Tb::Seconds
        );
        // an over-cap alternating fixpoint (edn's recoverability rows, ~127 s).
        assert_eq!(
            band(j2_row(
                C::Liveness,
                3290,
                None,
                shape(|s| s.alternation = 2)
            ))
            .0,
            Tb::Minutes
        );
        // an in-cap multiplier: the BDD arena may overflow.
        assert_eq!(
            band(j2_row(C::Safety, 40, None, shape(|s| s.arith_ops = 1))),
            (Tb::Minutes, Mc::Large, Cf::Low)
        );
        // an over-cap one does not reach the BDD: the reach portfolio's cell decides (edn's 23
        // over-cap rows with a multiplier measured 1.3-7.4 s); with a register comparison the
        // relational cell gets its turn (edn's 16 such rows, 13-20 s).
        assert_eq!(
            band(j2_row(C::Safety, 3290, None, shape(|s| s.arith_ops = 9))).0,
            Tb::Seconds
        );
        assert_eq!(
            band(j2_row(
                C::Safety,
                3290,
                None,
                shape(|s| {
                    s.arith_ops = 9;
                    s.relational_atoms = 1
                })
            )),
            (Tb::Minutes, Mc::Medium, Cf::Medium)
        );
        // a memory in the cone.
        assert_eq!(
            band(j2_row(C::Safety, 40, None, shape(|s| s.array_states = 1))).0,
            Tb::Minutes
        );
        // an over-cap register comparison (edn's stability checks: 16/16 minutes)…
        assert_eq!(
            band(j2_row(
                C::Safety,
                3290,
                None,
                shape(|s| s.relational_atoms = 1)
            )),
            (Tb::Minutes, Mc::Medium, Cf::Medium)
        );
        // …but in the cap the exact engine decides it (bit-cap probe `relational`, 0.2 s).
        assert_eq!(
            band(j2_row(
                C::Safety,
                100,
                None,
                shape(|s| s.relational_atoms = 1)
            ))
            .0,
            Tb::Seconds
        );
        // over-cap one-step safety → the reach portfolio (edn: 33/33 seconds).
        assert_eq!(
            band(j2_row(C::Safety, 3290, None, ShapeFacts::default())),
            (Tb::Seconds, Mc::Small, Cf::Medium)
        );
        // in-cap with a counter: the named miss class, the band's top, low confidence.
        assert_eq!(
            band(j2_row(C::Safety, 100, Some(9), ShapeFacts::default())),
            (Tb::Minutes, Mc::Medium, Cf::Low)
        );
        // in-cap, no counter.
        assert_eq!(
            band(j2_row(C::Reachability, 100, None, ShapeFacts::default())).0,
            Tb::Seconds
        );
        // liveness: in-cap without a counter seconds, otherwise minutes.
        assert_eq!(
            band(j2_row(C::Liveness, 100, None, ShapeFacts::default())).0,
            Tb::Seconds
        );
        assert_eq!(
            band(j2_row(C::Liveness, 100, Some(9), ShapeFacts::default())).0,
            Tb::Minutes
        );
        assert_eq!(
            band(j2_row(C::Liveness, 3290, None, ShapeFacts::default())).0,
            Tb::Minutes
        );
        // mixed over the cap: minutes, low.
        assert_eq!(
            band(j2_row(C::Mixed, 3290, None, ShapeFacts::default())),
            (Tb::Minutes, Mc::Medium, Cf::Low)
        );
        // every cell says where its numbers come from.
        assert!(
            j2_row(C::Safety, 3290, None, ShapeFacts::default())
                .estimate()
                .basis
                .contains("edn")
        );
    }

    /// Roadmap J2 — the shape facts are read off the property's cone and formula: a multiplier and
    /// a memory in the cone are counted, a cone that does not reach them is not; the formula side
    /// counts register comparisons, alternation and constancy.
    #[test]
    fn shape_facts_read_the_cone_and_the_formula() {
        // `p` = a * b (a multiplier), `m` a memory read into `r`, `q` an unrelated flop.
        const SRC: &str = "1 sort bitvec 4\n2 sort bitvec 1\n3 sort array 1 1\n\
                           4 input 1 a\n5 input 1 b\n6 state 1 p\n7 mul 1 4 5\n8 next 1 6 7\n\
                           9 state 3 m\n10 state 1 r\n11 read 1 9 4\n12 next 1 10 11\n\
                           13 state 2 q\n14 next 2 13 13\n";
        let file = crate::adapter::btor2::parser::parse(SRC).expect("parses");
        let facts = crate::adapter::btor2::model_facts::ModelFacts::new(&file);
        let f = |s: &str| crate::mu_calculus::parser::parse(s).expect("formula");
        let mul = super::shape_facts(&facts, &f("nu X. ((p != 3) && [] X)"), &["p".to_string()]);
        assert_eq!(mul.arith_ops, 1, "{mul:?}");
        assert_eq!(mul.inputs, 2, "{mul:?}");
        assert_eq!(mul.alternation, 1);
        assert!(!mul.constant);
        let mem = super::shape_facts(
            &facts,
            &f("nu X. ((r == p) && [] X)"),
            &["r".to_string(), "p".to_string()],
        );
        assert_eq!(mem.array_states, 1, "{mem:?}");
        assert_eq!(mem.relational_atoms, 1, "`r == p` is a register comparison");
        let none = super::shape_facts(&facts, &f("nu X. ((q == 0) && [] X)"), &["q".to_string()]);
        assert_eq!(
            (
                none.arith_ops,
                none.array_states,
                none.inputs,
                none.relational_atoms
            ),
            (0, 0, 0, 0)
        );
        let rec = super::shape_facts(
            &facts,
            &f("nu Y. ((mu Z. ((q == 0) || <> Z)) && [] Y)"),
            &["q".to_string()],
        );
        assert_eq!(rec.alternation, 2);
        let k = super::shape_facts(&facts, &f("nu X. ((!(false)) && [] X)"), &[]);
        assert!(k.constant);
    }

    /// Roadmap J3 — a row the run was told not to attempt says nothing about the routing: it is
    /// neither a match nor a divergence, and a note over such rows alone is no note at all.
    #[test]
    fn plan_accuracy_ignores_a_row_the_run_did_not_attempt() {
        let rationales = vec![RoutingRationale {
            property: "p_resumed".into(),
            class: crate::mu_calculus::PropertyClass::Safety,
            cone_bits: 40,
            cap: 192,
            diameter_log2: None,
            predicted_engine: "exact-symbolic",
            why: "x".into(),
            shape: Default::default(),
        }];
        let mut report = skipped_report("p_resumed", "AG p");
        report.properties[0].outcome = VerifyOutcome::Unknown { unknown_cells: 0 };
        report.properties[0].bottom_reason = Some(BottomReason::NotAttempted);
        assert!(
            plan_accuracy_note(&rationales, &report).is_none(),
            "a not-attempted row routed to an engine is not a 0/1 divergence"
        );
    }

    /// A property routed to an engine that did not decide it is recorded as a divergence — and the
    /// wording must NOT call it a failed decidability prediction (mununu#548 cause (b)).
    #[test]
    fn plan_accuracy_records_a_routed_property_that_did_not_decide() {
        // Routed to exact (admissible) but the property came back Skipped ⇒ a 0/1 divergence — a
        // telemetry signal, never an error.
        let rationales = vec![RoutingRationale {
            property: "p_drain".into(),
            class: crate::mu_calculus::PropertyClass::Safety,
            cone_bits: 40,
            cap: 192,
            diameter_log2: None,
            predicted_engine: "exact-symbolic",
            why: "x".into(),
            shape: Default::default(),
        }];
        let report = skipped_report("p_drain", "nu Y.((mu X.(cnt == 0 || <> X)) && [] Y)");
        let note = plan_accuracy_note(&rationales, &report).expect("accuracy note");
        assert_eq!(note.kind, "plan-accuracy");
        assert!(note.summary.contains("0/1"), "summary: {}", note.summary);
        assert_eq!(note.items.len(), 1, "one divergence recorded");
        assert!(
            !note.items[0].contains("decidable)"),
            "a routed property must not be reported as a decidability FORECAST — that phrasing is \
             what made a run contradict itself for the consumer: {}",
            note.items[0]
        );
        assert!(
            note.items[0].contains("admissible"),
            "it should say what the routing actually claimed: {}",
            note.items[0]
        );
    }

    /// mununu#548 cause (b) — the in-cap rationale must not promise that exact DECIDES.
    ///
    /// With no `MUNUNU_BDD_MAX_BITS` the cap is `max(40, min(cone, 192))`, so for any cone in
    /// 40..=192 the cap EQUALS the cone and `cone <= cap` is true by construction. The old wording
    /// turned that tautology into "exact decides `bad`-reachability definitely" — a confident
    /// forecast derived from a comparison that cannot fail.
    #[test]
    fn an_in_cap_cone_is_called_admissible_not_decidable() {
        use crate::mu_calculus::PropertyClass;
        // monono's reported shape: a 127-bit cone whose auto-cap is itself 127.
        let (engine, why) = predict_engine(PropertyClass::Safety, 127, 127, None);
        assert_eq!(engine, "exact-symbolic", "routing is unchanged");
        assert!(
            why.contains("ADMISSIBLE"),
            "the rationale must claim admissibility: {why}"
        );
        assert!(
            !why.contains("definitely"),
            "and must NOT claim the engine decides definitely — the comparison it rests on is \
             `127 <= 127`, true by construction: {why}"
        );
    }

    /// mununu#966 — a cone exactly as wide as the cap is in the cap, for the routing and for the
    /// estimate; one bit more is over it.
    #[test]
    fn a_cone_as_wide_as_the_cap_is_in_the_cap() {
        use crate::mu_calculus::PropertyClass as C;
        for class in [C::Safety, C::Reachability, C::Liveness, C::Mixed] {
            assert_eq!(predict_engine(class, 192, 192, None).0, "exact-symbolic");
            // A mixed property is routed to the exact engine whatever its width.
            let over = predict_engine(class, 193, 192, None).0;
            assert_eq!(over == "exact-symbolic", class == C::Mixed, "{class:?}");
            let estimate = j2_row(class, 192, None, super::ShapeFacts::default()).estimate();
            assert_eq!(estimate.time_band, super::TimeBand::Seconds, "{class:?}");
        }
    }

    /// mununu#941 — each of the three causes of a missing estimate is named.
    #[test]
    fn a_property_without_an_estimate_gets_its_reason() {
        let props = |f: &str| vec![("p".to_string(), f.to_string())];
        let (r, m) = annotate_routing_explained("not btor2 at all", &props("nu X. (true && [] X)"));
        assert!(r.is_empty());
        assert_eq!(m[0].reason, MISS_MODEL_UNPARSED);
        let counter = "1 sort bitvec 4\n2 state 1 cnt\n3 one 1\n4 add 1 2 3\n5 next 1 2 4\n";
        let (_, m) = annotate_routing_explained(counter, &props("nu X. ((( && [] X)"));
        assert_eq!(m[0].reason, MISS_FORMULA_UNPARSED);
        let memory = "1 sort bitvec 4\n2 sort bitvec 8\n3 sort array 1 2\n4 state 1 cnt\n5 one 1\n\
                      6 add 1 4 5\n7 next 1 4 6\n8 state 3 mem\n9 read 2 8 4 val\n";
        let (r, m) = annotate_routing_explained(memory, &props("nu X. ((val == 0) && [] X)"));
        assert!(r.is_empty(), "{r:?}");
        assert_eq!(m[0].reason, MISS_CONE_WIDTH_UNKNOWN);
        let (r, m) = annotate_routing_explained(counter, &props("nu X. ((cnt == 0) && [] X)"));
        assert_eq!((r.len(), m.len()), (1, 0), "an estimable row has no miss");
    }
}

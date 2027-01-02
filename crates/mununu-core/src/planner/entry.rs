//! The verify-auto entry points (mununu#964): the run, the plan-only report and the mutation
//! comparison. They decide which path a run takes — the planner's portfolio pipeline or the
//! single picked engine — so they live in the planner, which depends on the engine layer
//! (`adapter::slang::verify_auto`) and never the other way round. `verify_auto_impl`, the
//! per-engine leaf, stays in the engine layer.

#![allow(clippy::wildcard_imports)]

use crate::adapter::lift_decisions::{LiftDecisions, LiftReader, lift_decision_notes};
use crate::adapter::slang::verify_auto::*;
use crate::adapter::yosys::YosysOptions;
use crate::adapter::{AdapterError, AdapterErrorKind};

/// One property's baseline-vs-mutant verdict under a mutation (`sv mutate`).
#[derive(Debug, Clone)]
pub struct PropertyFlip {
    /// The property (assertion) name — the join key between baseline and mutant.
    pub name: String,
    /// The SVA label (`a_trip_latches: assert property …`), when the source gives one.
    pub label: Option<String>,
    /// The canonical verdict on the design as-lifted.
    pub baseline: String,
    /// The canonical verdict on the mutated design.
    pub mutant: String,
    /// `baseline != mutant` — the mutation was *caught* by this property.
    pub flipped: bool,
}

/// The result of an `sv mutate` run: whether a NAMED structural mutation flips the
/// property verdicts. A **flip** confirms the property constrains the mutated
/// behaviour; an **unflipped** property is the property-adequacy finding — the
/// spec does not pin that fault down (vacuous w.r.t. the mutation). Per
/// [claims-integrity §2] this is a statement about the PROPERTIES, never a bug
/// report about the design.
#[derive(Debug, Clone)]
pub struct MutateReport {
    /// The applied mutation's label (`stick:<reg>` / `drop-reset:<reg>`).
    pub mutation: String,
    /// Per-property baseline-vs-mutant comparison (baseline order).
    pub properties: Vec<PropertyFlip>,
    /// Number of properties the mutation flipped (caught it).
    pub flipped: usize,
    /// Number the mutation did NOT flip (the adequacy finding).
    pub unflipped: usize,
    /// What the lift decided besides the model (mununu#1181, mununu#1189): clock domains merged
    /// under `--merge-clock-domains`, a clock with a free-source root, a module or a net cut, a
    /// parameter set, a flop primitive stubbed, a retried lift. Both runs verify that lift, so
    /// every verdict compared here is one on that model. Also the notes about the request
    /// itself that both runs share ([`request_notes`]): today the older reset-gating switch,
    /// which has no effect (mununu#1339).
    pub lift_notes: Vec<VerificationNote>,
}

/// The notes of a `sv verify-auto` report that say something about the REQUEST, not about a
/// verdict: `sv mutate` makes two runs from one request and carries these into its own report,
/// which otherwise holds lift notes only. Pure; the seam `mutate_and_compare` consumes
/// (`x1339_sv_mutate_carries_the_note_of_an_ignored_gating_switch`).
pub(crate) fn request_notes(notes: &[VerificationNote]) -> Vec<VerificationNote> {
    notes
        .iter()
        .filter(|n| n.kind == crate::adapter::slang::verify_auto::GATE_RESET_IGNORED)
        .cloned()
        .collect()
}

impl MutateReport {
    /// The mutation run's verdict: `holds` when at least one property caught the mutant (a flip),
    /// `violated` when it survived every property — the spec gap a CI gate fails on.
    pub fn outcome(&self) -> &'static str {
        if self.flipped > 0 {
            "holds"
        } else {
            "violated"
        }
    }
}

/// `sv mutate` core — verify the design **twice** (as-lifted baseline, then with
/// `mutation` applied in `prepare_model`) and diff the per-property verdicts by
/// name. A mutation that names a missing register / does not apply is a hard error
/// from the mutant lift (never a silent no-op). `base_opts.mutation` is ignored
/// (forced `None` for the baseline, `Some(mutation)` for the mutant).
pub fn mutate_and_compare(
    sources: &[(String, String)],
    yosys_opts: &YosysOptions,
    base_opts: &VerifyAutoOptions,
    mutation: crate::adapter::btor2::mutate::Mutation,
) -> Result<MutateReport, AdapterError> {
    // The mutant first: a mutation that does not apply, or a design `sv mutate` does not take
    // (mununu#1487), is refused before the baseline run is paid for.
    let mut mutant_opts = base_opts.clone();
    mutant_opts.mutation = Some(mutation.clone());
    let mutant = verify_auto(sources, yosys_opts, &mutant_opts)?;

    let mut baseline_opts = base_opts.clone();
    baseline_opts.mutation = None;
    let baseline = verify_auto(sources, yosys_opts, &baseline_opts)?;

    let mutant_by_name: std::collections::HashMap<&str, &VerifyOutcome> = mutant
        .properties
        .iter()
        .map(|p| (p.name.as_str(), &p.outcome))
        .collect();

    let properties: Vec<PropertyFlip> = baseline
        .properties
        .iter()
        .map(|b| {
            let baseline = b.outcome.label();
            // A property present at baseline but absent from the mutant reads as
            // `skipped` (the mutation dropped it) — still a flip if baseline was definite.
            let mutant = mutant_by_name
                .get(b.name.as_str())
                .map_or("skipped", |o| o.label());
            PropertyFlip {
                name: b.name.clone(),
                label: b.label.clone(),
                baseline: baseline.to_string(),
                mutant: mutant.to_string(),
                flipped: baseline != mutant,
            }
        })
        .collect();

    let flipped = properties.iter().filter(|p| p.flipped).count();
    let unflipped = properties.len() - flipped;
    // The mutation is applied to the lifted model, so the mutant's lift made the same
    // decisions (clocks, cut modules, cut points, parameters, a retry: mununu#1189).
    let mut lift_notes = lift_decision_notes(
        LiftReader::Mutation,
        LiftDecisions::of_report(&baseline, yosys_opts),
    );
    lift_notes.extend(request_notes(&baseline.notes));
    Ok(MutateReport {
        mutation: mutation.as_label(),
        properties,
        flipped,
        unflipped,
        lift_notes,
    })
}

pub fn verify_auto(
    sources: &[(String, String)],
    yosys_opts: &YosysOptions,
    opts: &VerifyAutoOptions,
) -> Result<AutoVerifyReport, AdapterError> {
    // N0.1 — `MUNUNU_VERIFY_AUTO_ONLY_ROWS` narrows the run to the named rows (the executable
    // ledger's re-run of what changed); the row facts are written once the report is final,
    // whichever path produced it.
    let mut opts = crate::adapter::env_var::read("MUNUNU_VERIFY_AUTO_ONLY_ROWS")
        .and_then(|v| parse_only_rows(&v))
        .map(|rows| VerifyAutoOptions {
            only_rows: Some(rows),
            ..opts.clone()
        })
        .unwrap_or_else(|| opts.clone());
    // mununu#933 — the run's input identity, on every breadcrumb record and checked by a resume.
    opts.run_fingerprint = Some(crate::adapter::resume::run_fingerprint(
        sources, yosys_opts, &opts,
    ));
    // J4c — the run's own wall, measured where the run begins and ends.
    let run_t0 = std::time::Instant::now();
    let mut report = verify_auto_with(sources, yosys_opts, &opts)?;
    crate::adapter::row_facts::write_from_env(&report);
    report.run_ms = Some(u64::try_from(run_t0.elapsed().as_millis()).unwrap_or(u64::MAX));
    Ok(report)
}

/// [`verify_auto`] after the environment's row selection — roadmap J3's resume wraps the
/// dispatch: the breadcrumb is read and checked BEFORE any lift (a refusal costs nothing), the
/// rows it decided join `skip_rows` (every member of a portfolio honours the set, see
/// [`crate::planner::member_options`]), and their verdicts are overlaid on the final report.
fn verify_auto_with(
    sources: &[(String, String)],
    yosys_opts: &YosysOptions,
    opts: &VerifyAutoOptions,
) -> Result<AutoVerifyReport, AdapterError> {
    let Some(text) = opts.resume_from.as_deref() else {
        let mut report = verify_auto_dispatch(sources, yosys_opts, opts)?;
        finish_unasked_rows(&mut report, opts.run_fingerprint.as_deref());
        finish_assumptions(&mut report);
        return Ok(report);
    };
    let current = crate::build_info::current().map(crate::build_info::build_tag);
    let plan = crate::adapter::resume::parse_breadcrumb(
        text,
        current.as_deref(),
        opts.run_fingerprint.as_deref().unwrap_or_default(),
    )
    .map_err(|refusal| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("resume-from: {refusal}"),
        location: None,
    })?;
    let mut resumed_opts = opts.clone();
    resumed_opts.skip_rows.extend(plan.resumed.keys().cloned());
    let mut report = verify_auto_dispatch(sources, yosys_opts, &resumed_opts)?;
    apply_resume(&mut report, &plan);
    record_resumed_breadcrumb(&report, opts.run_fingerprint.as_deref());
    // mununu#1449 — the assumption summary is read off the report as it ships: the consistency
    // row a breadcrumb decided is overlaid by `apply_resume`, so it is folded only here. Folded
    // before the overlay, a resumed run read the row as not attempted, reported the
    // consistency `unknown`, and kept every HOLDS under assumptions the killed run had found
    // contradictory.
    finish_unasked_rows(&mut report, opts.run_fingerprint.as_deref());
    finish_assumptions(&mut report);
    Ok(report)
}

/// Roadmap J2 — the plan of a run, without the run: the lift and the planner's per-property routing
/// with its cost estimate, and no engine. `sv verify-auto --plan-only` and `POST /api/v1/sv/plan`.
#[derive(Debug, Clone, Default)]
pub struct PlanReport {
    /// Every property the run would verify, `(name, label, formula)` in report order.
    pub properties: Vec<(String, Option<String>, String)>,
    /// The planner's rationale (with [`crate::routing::RoutingRationale::estimate`]) per property
    /// whose cone width could be established; a property without one has no estimate (mununu#577).
    pub routing: Vec<crate::routing::RoutingRationale>,
    /// mununu#941 — the properties with no estimate, each with its reason.
    pub misses: Vec<crate::routing::RoutingMiss>,
    /// mununu#939 — the properties the run would NOT execute, each with why: resumed from the
    /// breadcrumb, left out by the row selection (`MUNUNU_VERIFY_AUTO_ONLY_ROWS`, `skip_rows`), or
    /// a row no engine is asked about ([`AutoVerifyReport::unasked`]).
    /// They are still listed (the run reports them, as not attempted) but carry no band.
    pub not_run: Vec<(String, String)>,
    /// Assertions that did not translate, as in the run's report.
    pub unsupported: Vec<(String, String)>,
    /// The lift's wall, milliseconds — paid once per run, not per property.
    pub lift_ms: u64,
    /// What the lift decided besides the model (mununu#1181, mununu#1189), under the kinds the
    /// run's `notes` would use: merged clocks, a module or a net cut, a parameter set, a flop
    /// primitive stubbed, a retried lift. The plan is a plan for that model. Empty when the lift
    /// made none of these decisions, and when no property translated (nothing is lifted).
    pub lift_notes: Vec<VerificationNote>,
}

/// [`PlanReport`] for these inputs: `prepare_model` (the same lift the run does) and
/// [`crate::planner::plan`]'s rationale. Never runs an engine, so it costs the lift alone.
pub fn plan_auto(
    sources: &[(String, String)],
    yosys_opts: &YosysOptions,
    opts: &VerifyAutoOptions,
) -> Result<PlanReport, AdapterError> {
    // mununu#939 — the run's row selection, applied the way the run applies it: the
    // `MUNUNU_VERIFY_AUTO_ONLY_ROWS` selection (by name or label), `skip_rows`, and the rows a
    // `resume_from` breadcrumb decided — checked BEFORE the lift against this run's input
    // identity, so a breadcrumb the run would refuse fails the plan the same way.
    let only_rows = crate::adapter::env_var::read("MUNUNU_VERIFY_AUTO_ONLY_ROWS")
        .and_then(|v| parse_only_rows(&v))
        .or_else(|| opts.only_rows.clone());
    let resumed = match opts.resume_from.as_deref() {
        None => std::collections::BTreeMap::new(),
        Some(text) => {
            let current = crate::build_info::current().map(crate::build_info::build_tag);
            let run = crate::adapter::resume::run_fingerprint(sources, yosys_opts, opts);
            crate::adapter::resume::parse_breadcrumb(text, current.as_deref(), &run)
                .map_err(|refusal| AdapterError {
                    kind: AdapterErrorKind::ParseError,
                    message: format!("resume-from: {refusal}"),
                    location: None,
                })?
                .resumed
        }
    };
    // mununu#1525, mununu#1526 — the rows the run lists as skipped without asking an engine.
    let unasked = |report: &AutoVerifyReport| -> Vec<(String, Option<String>, String, String)> {
        report
            .unasked
            .iter()
            .filter_map(|p| match &p.outcome {
                VerifyOutcome::Skipped { reason } => Some((
                    p.name.clone(),
                    p.label.clone(),
                    p.formula.clone(),
                    reason.clone(),
                )),
                _ => None,
            })
            .collect()
    };
    let not_run_reason = |name: &str, label: Option<&String>| {
        row_not_run_reason(name, label, only_rows.as_ref(), &opts.skip_rows, &resumed)
    };
    let t0 = std::time::Instant::now();
    let prepared = prepare_model(sources, yosys_opts, opts)?;
    let lift_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (mut plan, unasked) = match prepared {
        // No property, so `prepare_model` returned before the lift: there is no lift for
        // `lift_notes` to describe.
        Prepared::Empty(report) => {
            let rows = unasked(&report);
            let plan = PlanReport {
                unsupported: report.unsupported,
                lift_ms,
                ..PlanReport::default()
            };
            (plan, rows)
        }
        Prepared::Model(m) => {
            let plan = crate::planner::plan(Some(&m), opts);
            // The assumption-consistency check is a row the run folds into
            // `report.assumptions.consistency` and removes (`finish_assumptions`), so the plan
            // does not list it either — the plan names exactly the run's rows (the box's
            // out-of-sample check found 16 planned rows against 15 reported on two designs).
            let reported = |name: &str| name != ASSUMPTION_CONSISTENCY_PROPERTY;
            let plan = PlanReport {
                properties: m
                    .extraction
                    .translated
                    .iter()
                    .filter(|t| reported(&t.name))
                    .map(|t| (t.name.clone(), t.label.clone(), t.formula.clone()))
                    .collect(),
                routing: plan
                    .rationale
                    .into_iter()
                    .filter(|r| reported(&r.property))
                    .collect(),
                misses: plan
                    .misses
                    .into_iter()
                    .filter(|r| reported(&r.property))
                    .collect(),
                not_run: m
                    .extraction
                    .translated
                    .iter()
                    .filter(|t| reported(&t.name))
                    .filter_map(|t| {
                        not_run_reason(&t.name, t.label.as_ref()).map(|why| (t.name.clone(), why))
                    })
                    .collect(),
                unsupported: m.report.unsupported.clone(),
                lift_ms,
                lift_notes: lift_decision_notes(
                    LiftReader::Plan,
                    LiftDecisions::of_report(&m.report, yosys_opts),
                ),
            };
            (plan, unasked(&m.report))
        }
    };
    for (name, label, formula, why) in unasked {
        plan.properties.push((name.clone(), label, formula));
        plan.not_run.push((name, why));
    }
    Ok(plan)
}

/// The dispatch as it was before J3: portfolio through the planner, else the single engine.
/// The report still lists the assumption-consistency row: [`verify_auto_with`], the one caller,
/// folds it with `finish_assumptions` once the report's verdicts are final.
fn verify_auto_dispatch(
    sources: &[(String, String)],
    yosys_opts: &YosysOptions,
    opts: &VerifyAutoOptions,
) -> Result<AutoVerifyReport, AdapterError> {
    // PORTFOLIO dispatch — when a portfolio mode is set, run the common-IR-hub pipeline:
    // `prepare_model` once → `plan()` (the ladder + the per-property cost RATIONALE, computed from
    // the shared prepared model) → `execute()` (drive each operator over the shared model, merge
    // under the runtime soundness guard, attach the rationale telemetry). Verdict-equivalent to the
    // former inline `verify_auto_portfolio`; the routing reasoning now lives in the planner.
    if opts.portfolio.is_some() {
        // J4c — the lift is paid once per run, here; the members share the prepared model.
        let lift_t0 = std::time::Instant::now();
        return match prepare_model(sources, yosys_opts, opts)? {
            Prepared::Empty(report) => {
                let mut report = *report;
                report.lift_ms =
                    Some(u64::try_from(lift_t0.elapsed().as_millis()).unwrap_or(u64::MAX));
                Ok(report)
            }
            Prepared::Model(m) => {
                let lift_ms = u64::try_from(lift_t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                let m = *m;
                let task = crate::planner::VerificationTask {
                    sources,
                    yosys_opts,
                    opts,
                };
                let plan = crate::planner::plan(Some(&m), opts);
                let mut report = crate::planner::execute(&plan, &m, &task)?;
                // The merge builds its report from the operators'; the assumption summary is the
                // prepared model's, whatever the merge kept.
                report.assumptions = m.report.assumptions.clone();
                // …and so is the lift's wall (the members lifted nothing).
                report.lift_ms = Some(lift_ms);
                Ok(report)
            }
        };
    }

    // Single-engine path (a user-picked `--engine`): the direct `verify_auto_impl(None)` form —
    // it builds the model inline and runs the one engine. No cost rationale — the predicted engine is
    // trivially the one the user selected. (Only the portfolio uses the plan/execute pipeline.)
    verify_auto_impl(sources, yosys_opts, opts, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::slang::verify_auto::{GATE_RESET_IGNORED, NoteLevel, VerificationNote};

    /// mununu#1339 — `sv mutate` builds its report from lift notes; the note of a request that
    /// carried the older gating switch lives in the baseline run's notes and is carried over,
    /// alone: a verdict note of the baseline is not a note of the comparison.
    #[test]
    fn x1339_sv_mutate_carries_the_note_of_an_ignored_gating_switch() {
        let note = |kind: &str| VerificationNote {
            kind: kind.into(),
            level: NoteLevel::Info,
            summary: String::new(),
            detail: String::new(),
            items: Vec::new(),
            property: None,
        };
        let baseline = [
            note("reset-gating"),
            note(GATE_RESET_IGNORED),
            note("coverage-summary"),
        ];
        let carried = request_notes(&baseline);
        assert_eq!(carried.len(), 1);
        assert_eq!(carried[0].kind, GATE_RESET_IGNORED);
        assert!(request_notes(&baseline[..1]).is_empty());
    }
}

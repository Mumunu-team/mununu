//! SV-direct property verbs — lift a SystemVerilog module to BTOR2 (sv2v + Yosys)
//! and decide a property in **one** call.
//!
//! An external tool (e.g. an agent writing RTL) can hand raw SV plus a target atom
//! and get a verdict, with no manual `sv emit-btor2-per-module` → `btor2 verify-*`
//! round-trip. Each function is a thin bridge: [`SvLift::lift_with_notes`] then the matching
//! BTOR2 verb core ([`crate::adapter::reach_portfolio::decide_reach_portfolio`],
//! [`response_liveness_rescue_atoms`], [`verify_recoverability`]). The SV → BTOR2
//! lift requires sv2v + Yosys on the host (see [`docs/verifying-rtl.md`]); a missing
//! tool returns a structured error.
//!
//! Every verb returns a [`Lifted`]: its result beside the notes the lift owes the report
//! (clock domains merged under `--merge-clock-domains`, a clock with a free-source root —
//! mununu#1181; a module or a net cut to free values, a parameter override, a retried lift,
//! each worded for the verb that reads the model — mununu#1189). The handler and the CLI put
//! them in the report's `lift_notes`.
//!
//! Atoms are validated **before** the (toolchain-gated) lift, so a malformed
//! request fails fast and identically to the BTOR2-direct verbs.
//!
//! **Reset**: these verbs lift the design with the reset as a *free input* (no
//! reset-gating). Sound, and the honest default — recoverability in particular is
//! reset-dependent (see `docs/design/recoverability-vs-sva.md` §3.2). Reset-gating
//! (as `sv verify-auto` offers) is a future option.

use crate::adapter::btor2::kmts_lift::PredicateSpec;
use crate::adapter::btor2::parser;
use crate::adapter::btor2::predicate_expr::parse_predicate_expr;
pub use crate::adapter::lift_decisions::LiftReader;
use crate::adapter::lift_decisions::{LiftDecisions, cdc_lint_lift_lines, lift_decision_notes};
use crate::adapter::liveness_rescue::{
    Atom, LivenessVerdict, parse_response_atom, parse_response_pairs, request_grant_roles,
    request_notes, response_liveness_rescue_atoms, response_liveness_rescue_conjunction,
    response_roles, unbuilt_monitor_message,
};
use crate::adapter::reach_portfolio::ReachOutcome;
use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
use crate::adapter::yosys::{SvFrontend, SvLiftResult, YosysOptions, sv_to_btor2_with_blackboxes};
use crate::verdict::PropertyVerdict;

/// A verb's result with what the lift must say beside it. The clock notes of the lift
/// (mununu#1181): `clock-domains-merged` when [`SvLift::merge_clock_domains`] put several
/// domains, a derived clock or a free-source clock on the one implicit clock, and one note per
/// free-source root. Then one note per other decision the lift made (mununu#1189): a retried
/// lift, a parameter override, a cut point, a module cut for having no body, each saying what it
/// means for the [`LiftReader`] that asked. Every SV-direct verb returns one, so a caller reads
/// the verdict through `.result` with the caveats in its hand; the policy test
/// `every_lift_that_can_merge_clock_domains_reports_them` checks that each surface puts
/// `lift_notes` in its report.
#[derive(Debug, Clone)]
pub struct Lifted<T> {
    /// What the report must say about the lift; empty for a design on one input clock that the
    /// lift neither cut, re-sized nor retried.
    pub lift_notes: Vec<VerificationNote>,
    /// The verb's own result.
    pub result: T,
}

impl<T> Lifted<T> {
    /// The same notes beside a result computed from this one.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Lifted<U> {
        Lifted {
            lift_notes: self.lift_notes,
            result: f(self.result),
        }
    }

    /// [`Self::map`] for a step that can fail: the error is the step's, and no result means no
    /// report for the notes to sit in.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<Lifted<U>, E> {
        Ok(Lifted {
            lift_notes: self.lift_notes,
            result: f(self.result)?,
        })
    }

    /// [`Self::try_map`] for a step that has notes of its own about the model it decided on
    /// (the registers that start at any value, mununu#1285): they follow the lift's.
    pub fn try_map_noting<U, E>(
        mut self,
        f: impl FnOnce(T) -> Result<(U, Vec<VerificationNote>), E>,
    ) -> Result<Lifted<U>, E> {
        let (result, notes) = f(self.result)?;
        self.lift_notes.extend(notes);
        Ok(Lifted {
            lift_notes: self.lift_notes,
            result,
        })
    }
}

/// The SV → BTOR2 lift inputs shared by every SV-direct verb: the CLI's `SvLiftArgs` and the
/// API's `lift` object both become one of these.
#[derive(Debug, Clone, Default)]
pub struct SvLift {
    /// The primary source's file name (`top.sv` when unknown), the name `lift_overrides` match.
    pub primary_name: String,
    /// Primary SystemVerilog source.
    pub source: String,
    /// Additional SV sources (packages / includes) as `(name, content)`.
    pub additional_sources: Vec<(String, String)>,
    /// Top module (Yosys auto-detects when `None`).
    pub top: Option<String>,
    /// Extra on-disk include-search directories (`-I<dir>`), so
    /// `` `include "frag.vh" `` resolves against the original source tree
    /// without the fragment being read as a standalone compilation unit.
    /// Feeds [`YosysOptions::extra_include_dirs`]; empty by default.
    pub include_dirs: Vec<std::path::PathBuf>,
    /// The RTL front end ([`YosysOptions::frontend`]): `Slang` by default and on every
    /// product lift; `Verilog` is the dev-only oracle of `test_support` builds.
    pub frontend: SvFrontend,
    /// Lift a multi-clock design onto the one implicit clock instead of refusing it
    /// ([`YosysOptions::merge_clock_domains`] — an under-approximation).
    pub merge_clock_domains: bool,
    /// Parameter overrides, `(NAME | MODULE.NAME, VALUE)` ([`YosysOptions::params`]).
    pub params: Vec<(String, String)>,
    /// Control-slice cut points ([`YosysOptions::cutpoint_signals`], an over-approximation).
    pub cutpoints: Vec<String>,
    /// Lift-only source replacements `(file name, content)`, applied by name to the primary or
    /// an additional source before the lift (an assertion-macro shim, a synthesis variant).
    pub lift_overrides: Vec<(String, String)>,
}

impl SvLift {
    /// The yosys options this lift describes (before `lift_overrides` are applied).
    pub fn yosys_options(&self) -> YosysOptions {
        YosysOptions {
            top: self.top.clone(),
            additional_sources: self.additional_sources.clone(),
            extra_include_dirs: self.include_dirs.clone(),
            frontend: self.frontend,
            merge_clock_domains: self.merge_clock_domains,
            params: self.params.clone(),
            cutpoint_signals: self.cutpoints.clone(),
            ..Default::default()
        }
    }

    /// The primary source and yosys options the lift runs on, `lift_overrides` applied.
    pub fn staged(&self) -> Result<(String, YosysOptions), String> {
        crate::adapter::slang::verify_auto::apply_lift_overrides(
            &self.primary_name,
            &self.source,
            &self.yosys_options(),
            &self.lift_overrides,
        )
        .map_err(|e| e.message)
    }

    /// The one lift of every verb here (yosys-slang), through the entry that returns the clock
    /// domains: the model-only entry refuses the merge opt-in, because it could not report it.
    /// The notes come back with the result, built here once for every caller from the options
    /// the lift ran with (after `lift_overrides` and `adjust`), so no verb can keep the model and
    /// drop what the lift decided (mununu#1189).
    fn lift_domains(
        &self,
        reader: LiftReader,
        adjust: impl FnOnce(YosysOptions) -> YosysOptions,
    ) -> Result<(SvLiftResult, Vec<VerificationNote>), String> {
        let (source, yopts) = self.staged()?;
        let yopts = adjust(yopts);
        let lifted = sv_to_btor2_with_blackboxes(&source, &yopts)
            .map_err(|e| format!("SV → BTOR2 (yosys-slang): {}", e.message))?;
        let notes = lift_decision_notes(reader, LiftDecisions::of_lift(&lifted, &yopts));
        Ok((lifted, notes))
    }

    /// [`Self::lift_with_notes`] plus how a counterexample names the lift's registers and clocks
    /// ([`crate::trace::TraceNames`]: the design's aliases for bound-checker port names, the clock
    /// nets).
    ///
    /// mununu#1512 — with the clock domains of the lift: what says on which edge the model has
    /// a state, and so which `assume` of the source it can apply ([`file_assumptions`]).
    fn lift_named(&self, reader: LiftReader) -> Result<Lifted<LiftedModel>, String> {
        let (lifted, lift_notes) = self.lift_domains(reader, |yopts| yopts)?;
        let names = crate::trace::TraceNames {
            aliases: crate::adapter::yosys::trace_aliases(&lifted.flat_netlist_json),
            clocks: lifted.clock_domains.iter().map(|d| d.net.clone()).collect(),
            ..Default::default()
        };
        Ok(Lifted {
            lift_notes,
            result: LiftedModel {
                btor2: lifted.btor2,
                names,
                clock_domains: lifted.clock_domains,
            },
        })
    }

    /// Lift to a single flattened BTOR2 string (yosys-slang), beside the notes its report owes
    /// the reader (mununu#1181, mununu#1189). `reader` is what will read the model: the notes on
    /// a cut say what its result may conclude. A verb that lifts by hand (`sv mutate --list`, the
    /// `sv cegar` route) calls this, so no lift returns the model alone.
    pub fn lift_with_notes(&self, reader: LiftReader) -> Result<Lifted<String>, String> {
        self.lift_with_notes_under(reader, |yopts| yopts)
    }

    /// [`Self::lift_with_notes`] with the yosys options adjusted first (the `sv cegar` route's
    /// `setundef` pair). The notes are read off the lift's result and the adjusted options, so a
    /// cut or a parameter the adjustment adds is reported.
    pub fn lift_with_notes_under(
        &self,
        reader: LiftReader,
        adjust: impl FnOnce(YosysOptions) -> YosysOptions,
    ) -> Result<Lifted<String>, String> {
        let (lifted, lift_notes) = self.lift_domains(reader, adjust)?;
        Ok(Lifted {
            lift_notes,
            result: lifted.btor2,
        })
    }
}

/// The model of a request verb that reads the `assume` statements of the source.
struct LiftedModel {
    btor2: String,
    names: crate::trace::TraceNames,
    clock_domains: Vec<crate::adapter::yosys::ClockDomain>,
}

/// Parse `NAME=VALUE` / `MODULE.NAME=VALUE` parameter overrides (the CLI's `--param`, the API's
/// `lift.params`). A malformed entry is an error, never a silent drop; yosys errors downstream on
/// a parameter it cannot apply.
pub fn parse_params(entries: &[String]) -> Result<Vec<(String, String)>, String> {
    entries
        .iter()
        .map(|e| {
            let (lhs, val) = e.split_once('=').ok_or_else(|| {
                format!("malformed --param '{e}': expected NAME=VALUE or MODULE.NAME=VALUE")
            })?;
            let (lhs, val) = (lhs.trim(), val.trim());
            if lhs.is_empty() || val.is_empty() {
                return Err(format!(
                    "malformed --param '{e}': NAME and VALUE must both be non-empty"
                ));
            }
            Ok((lhs.to_string(), val.to_string()))
        })
        .collect()
}

/// `sv cdc-lint` — lift SV with its clock domains merged (the lint needs the multi-clock design
/// the plain lift refuses) and classify every clock-domain crossing of the flattened netlist
/// ([`cdc_lint`](crate::adapter::cdc_lint::cdc_lint)). The merged BTOR2 serves only the gray-step
/// query on a bus's source register, which is exact there (see `gray_step_verdict`). The lift
/// stages the primary source as `work.sv`; path locations name it `lift.primary_name` instead.
///
/// `resets` are the declared resets (`--reset SIGNAL=low|high`, API `resets`): the gray-step
/// query starts from the state they leave and holds them inactive; with none declared nothing is
/// held and nothing is inferred (mununu#1342).
pub fn sv_cdc_lint(
    lift: &SvLift,
    resets: &[(String, u64)],
) -> Result<crate::adapter::cdc_lint::CdcReport, String> {
    let primary_name = lift.primary_name.as_str();
    let (source, yopts) = lift.staged()?;
    // mununu#1148 — the lint always merges: it reads the domains it lints, lists them in its
    // report and names every free-source root in its notes (`cdc_lint::clock_root_notes`). A
    // PLL behind a black box against the reference clock is the textbook crossing it exists to
    // classify.
    let yopts = YosysOptions {
        merge_clock_domains: true,
        ..yopts
    };
    let lifted = sv_to_btor2_with_blackboxes(&source, &yopts)
        .map_err(|e| format!("SV → BTOR2 (yosys-slang): {}", e.message))?;
    let held =
        crate::adapter::btor2::reset_init::hold_declared_resets(&lifted.btor2, resets, &[])?.btor2;
    let mut report = crate::adapter::cdc_lint::cdc_lint(
        &lifted.flat_netlist_json,
        &lifted.clock_domains,
        Some(&held),
    )?;
    for c in &mut report.crossings {
        for step in &mut c.path {
            *step = step.replace("(work.sv:", &format!("({primary_name}:"));
        }
    }
    // mununu#1189 — the lint's own lines for what the lift decided: a cut module, a cut point,
    // a parameter override, a retried lift.
    report
        .notes
        .extend(cdc_lint_lift_lines(&LiftDecisions::of_lift(
            &lifted, &yopts,
        )));
    Ok(report)
}

/// `sv verify-liveness` — lift SV and decide `AG(request → AF grant)` via the l2s
/// reduction + the portfolio. The atoms are parsed first (a malformed atom errors
/// before the lift).
pub fn sv_verify_liveness(
    lift: &SvLift,
    request: &str,
    grant: &str,
) -> Result<Lifted<(LivenessVerdict, ReachOutcome)>, String> {
    let ante: Atom = parse_response_atom(request)?;
    let cons: Atom = parse_response_atom(grant)?;
    lift.lift_named(LiftReader::ResponseLiveness)?
        .try_map_noting(
            |LiftedModel {
                 btor2,
                 clock_domains,
                 ..
             }| {
                let atoms = request_grant_roles(&ante, &cons, &[]);
                let mut assumed = file_assumptions(lift, &btor2, &clock_domains, &[], &[]);
                let model = assumed.liveness_model(&btor2);
                let (verdict, outcome) = assumed
                    .decide_response(&model, &ante, &cons, &[], |m| {
                        response_liveness_rescue_atoms(m, &ante, &cons, false)
                    })
                    .ok_or_else(|| unbuilt_monitor_message(&model, &atoms))?;
                let mut notes = request_notes(&btor2, &atoms);
                notes.extend(assumed.liveness_notes(verdict));
                Ok((assumed.reported_liveness(verdict, outcome), notes))
            },
        )
}

/// `sv verify-liveness --fairness` — lift SV and decide `AG(request → AF grant)` under the
/// fairness assumptions `⋀ GF fairᵢ` (the Emerson–Lei fair-cycle l2s + the portfolio). Every
/// atom is parsed before the lift.
pub fn sv_verify_liveness_under_fairness(
    lift: &SvLift,
    request: &str,
    grant: &str,
    fairness: &[String],
) -> Result<Lifted<(LivenessVerdict, ReachOutcome)>, String> {
    let ante: Atom = parse_response_atom(request)?;
    let cons: Atom = parse_response_atom(grant)?;
    let fair = crate::adapter::liveness_rescue::parse_fairness_atoms(fairness)?;
    lift.lift_named(LiftReader::ResponseLiveness)?
        .try_map_noting(
            |LiftedModel {
                 btor2,
                 clock_domains,
                 ..
             }| {
                let atoms = request_grant_roles(&ante, &cons, &fair);
                let mut assumed = file_assumptions(lift, &btor2, &clock_domains, &[], &[]);
                let model = assumed.liveness_model(&btor2);
                let (verdict, outcome) = assumed
                    .decide_response(&model, &ante, &cons, &fair, |m| {
                        crate::adapter::liveness_rescue::response_liveness_rescue_under_fairness(
                            m, &ante, &cons, &fair, false,
                        )
                    })
                    .ok_or_else(|| unbuilt_monitor_message(&model, &atoms))?;
                let mut notes = request_notes(&btor2, &atoms);
                notes.extend(assumed.liveness_notes(verdict));
                Ok((assumed.reported_liveness(verdict, outcome), notes))
            },
        )
}

/// `sv verify-liveness --response` — lift SV and decide the **conjunction** of
/// response-liveness properties `⋀ᵢ AG(aᵢ → AF bᵢ)` via the l2s reduction + the
/// portfolio (one lift, one `bad`-reachability query per response). Each `responses`
/// entry is a `"ANTE => CONS"` pair; every pair is parsed first, so a malformed
/// response errors before the (toolchain-gated) lift — matching [`sv_verify_liveness`].
///
/// Returns the combined verdict + the per-response [`ReachOutcome`] (same order as
/// `responses`), via [`response_liveness_rescue_conjunction`].
pub fn sv_verify_liveness_all(
    lift: &SvLift,
    responses: &[String],
) -> Result<Lifted<(LivenessVerdict, Vec<ReachOutcome>)>, String> {
    let pairs = parse_response_pairs(responses)?;
    lift.lift_named(LiftReader::ResponseLiveness)?
        .try_map_noting(
            |LiftedModel {
                 btor2,
                 clock_domains,
                 ..
             }| {
                let atoms = response_roles(&pairs);
                let mut assumed = file_assumptions(lift, &btor2, &clock_domains, &[], &[]);
                // The conjunction is decided pair by pair on the model the ties leave; an
                // assumption that says more than a tie is not applied on this form.
                assumed.decline_monitor(
                    "`--response` decides its pairs on the design without the signal an \
                 assumption of this kind is applied through; ask one pair at a time with \
                 `--request` and `--grant` (API `request`, `grant`)",
                );
                let model = assumed.liveness_model(&btor2);
                let (verdict, outcomes) =
                    response_liveness_rescue_conjunction(&model, &pairs, false)
                        .ok_or_else(|| unbuilt_monitor_message(&model, &atoms))?;
                let mut notes = request_notes(&btor2, &atoms);
                notes.extend(assumed.liveness_notes(verdict));
                // A pair proved without the assumption stays proved; a refuted one is withheld.
                let outcomes = outcomes
                    .into_iter()
                    .map(|o| {
                        let refuted =
                            o.verdict == crate::adapter::reach_portfolio::ReachVerdict::Reachable;
                        if refuted && !assumed.every_one_applied() {
                            withheld_outcome(o)
                        } else {
                            o
                        }
                    })
                    .collect();
                Ok(((assumed.withhold_liveness(verdict), outcomes), notes))
            },
        )
}

/// The outcome of the reachability portfolio as it is reported beside a withheld liveness
/// verdict: no verdict, no deciding member, no counterexample. What each member refused or
/// left undecided stays, as it says nothing of the property.
fn withheld_outcome(mut outcome: ReachOutcome) -> ReachOutcome {
    outcome.verdict = crate::adapter::reach_portfolio::ReachVerdict::Unknown;
    outcome.reachable_by.clear();
    outcome.unreachable_by.clear();
    outcome.trace = None;
    outcome.trace_replay_failed.clear();
    outcome
}

/// `AG(request -> AF grant)` as a formula, for the decision under the signal
/// `mununu_assume_ok` ([`ReadAssumptions::decide_response`]).
fn response_formula(ante: &Atom, cons: &Atom) -> String {
    let text = |a: &Atom| {
        use crate::adapter::btor2::predicate_expr::CmpOp;
        let op = match a.op {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        };
        format!("{} {op} {}", a.signal, a.value)
    };
    format!(
        "nu Z. (((!({})) || mu Y. (({}) || [] Y)) && [] Z)",
        text(ante),
        text(cons)
    )
}

impl ReadAssumptions {
    /// The model a liveness request is decided on: the inputs the applied assumptions hold
    /// tied, then the pending assumptions behind the signal `mununu_assume_ok`.
    fn liveness_model(&mut self, lifted: &str) -> String {
        let (tied, _) = crate::adapter::btor2::pin::pin_inputs_to_constants(lifted, &self.pins);
        self.monitor_on(&tied, false)
    }

    /// Decide `AG(request -> AF grant)` on `model`. With no assumption behind the signal
    /// this is `plain`, the verb's own decision. With one, the property is guarded by the
    /// signal as `sv verify-auto` guards a response row
    /// ([`crate::adapter::slang::assume_guarantee::relativize`]: a request is owed its grant
    /// on the runs that keep every assumption) and decided by the same reduction.
    ///
    /// engine: l2s monitor of the guarded response formula + the reachability portfolio
    /// (native BMC / k-induction, IC3, the subprocess members when present); decider.
    // SOUNDNESS: the guarded formula is the one `sv verify-auto` decides for the same
    // source; when it cannot be built the assumptions behind the signal are reported not
    // applied and the verdict of `plain` is withheld by `reported_liveness`. Cases:
    // `x1476_an_assume_of_the_source_is_applied_on_every_verb_or_the_verdict_is_withheld`.
    fn decide_response(
        &mut self,
        model: &str,
        ante: &Atom,
        cons: &Atom,
        fairness: &[Atom],
        plain: impl Fn(&str) -> Option<(LivenessVerdict, ReachOutcome)>,
    ) -> Option<(LivenessVerdict, ReachOutcome)> {
        if self.monitored.is_empty() {
            return plain(model);
        }
        // Some run must keep the assumptions, or "on the runs that keep them" is about no
        // run and a HOLDS is vacuous: the check `sv verify-auto` makes.
        let why_not = match crate::adapter::recoverability::some_run_keeps_the_assumptions(
            model,
            &crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default(),
        ) {
            Ok(true) => None,
            Ok(false) => Some(
                "every run of the design breaks it, or another applied beside it: correct \
                 the `assume` statements"
                    .to_string(),
            ),
            Err(reason) => Some(format!(
                "mununu could not show that some run of the design keeps it ({reason}): a \
                 mununu limitation, nothing to change in the design"
            )),
        };
        let guarded = match &why_not {
            Some(_) => None,
            None => crate::adapter::slang::assume_guarantee::relativize(
                &response_formula(ante, cons),
                crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL,
                false,
            )
            .ok()
            .and_then(|text| crate::mu_calculus::parser::parse(&text).ok())
            .and_then(|formula| {
                crate::adapter::liveness_rescue::response_liveness_rescue_formula(
                    model, &formula, fairness, false,
                )
            }),
        };
        if guarded.is_none() {
            let monitored = std::mem::take(&mut self.monitored);
            self.applied.retain(|name| !monitored.contains(name));
            for name in monitored {
                self.not_applied.push((
                    name,
                    why_not.clone().unwrap_or_else(|| {
                        "the request could not be decided under it: a mununu limitation, \
                         nothing to change in the design"
                            .to_string()
                    }),
                ));
            }
            return plain(model);
        }
        guarded
    }

    /// The liveness verdict and outcome the run reports ([`Self::withhold_liveness`]).
    fn reported_liveness(
        &self,
        verdict: LivenessVerdict,
        outcome: ReachOutcome,
    ) -> (LivenessVerdict, ReachOutcome) {
        let reported = self.withhold_liveness(verdict);
        if reported == verdict {
            (verdict, outcome)
        } else {
            (reported, withheld_outcome(outcome))
        }
    }
}

/// The kind of the note of the `assume` statements a verb applied by tying the inputs they
/// hold ([`read_assumptions`]); the run verdict lists them under `assumptions.assumes`.
pub const ASSUMPTIONS_APPLIED: &str = "assumptions-applied";

/// The kind of the note of the `assume` statements a verb did not apply
/// ([`read_assumptions`]): the verdict beside it is withheld and the note is the reason, but
/// for a `holds` of `sv verify-liveness`, which was proved without them
/// ([`ReadAssumptions::liveness_notes`]).
pub const ASSUMPTIONS_NOT_APPLIED: &str = "assumptions-not-applied";

/// One `assume` of the source, as the extraction gives it: its name, and its translated
/// formula or why it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceAssumption {
    pub name: String,
    pub formula: Result<String, String>,
}

/// What a verb that takes its property from the request (`sv verify-recoverability`,
/// `sv verify-liveness`, `sv check-fsm`) makes of the `assume` statements of the source
/// (mununu#1468, mununu#1476). One reader for the three: [`read_assumptions`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReadAssumptions {
    /// The pins of the run: the caller's, then one per input an applied assumption holds.
    pub pins: Vec<(String, u64)>,
    /// The assumptions applied, by name: the ties, then the ones behind the signal.
    pub applied: Vec<String>,
    /// The assumptions not applied, each with why.
    pub not_applied: Vec<(String, String)>,
    /// Read and not yet applied, `(name, formula)`: the assumptions that say more than a tie
    /// and that the signal `mununu_assume_ok` can carry. [`Self::monitor_on`] applies them on
    /// the model the verb decides on, [`Self::decline_monitor`] reports them not applied; one
    /// left here withholds the verdict as one not applied does.
    pub pending: Vec<(String, String)>,
    /// The assumptions applied through the signal `mununu_assume_ok`, by name. Not empty: the
    /// verb decides the request's property guarded by that signal, not the property as given.
    pub monitored: Vec<String>,
    /// The ties of the applied assumptions, `SIGNAL=VALUE`, sorted.
    tied: Vec<String>,
}

impl ReadAssumptions {
    /// The verdict the run reports: `unknown` when an assumption was not applied, whatever
    /// the engines answered, and then with no counterexample.
    // SOUNDNESS: withholding only. An assumption removes runs. `AG EF target` is neither
    // kept nor refuted by removing runs: a state may lose its way back (a HOLDS without the
    // assumption says nothing with it), and the state a VIOLATED rests on may be one only a
    // removed run reaches. So neither verdict of the model without the assumption is a
    // verdict of the design under it. Cases:
    // `x1468_an_assume_of_the_source_is_applied_as_a_tie_or_the_verdict_is_withheld`.
    pub fn withhold(
        &self,
        verdict: PropertyVerdict,
        attribution: &mut crate::adapter::recoverability::RecoverabilityAttribution,
    ) -> PropertyVerdict {
        if self.every_one_applied() {
            return verdict;
        }
        attribution.trace = None;
        Self::withheld(verdict)
    }

    /// The verdict of `AG EF target` under the assumptions applied through the signal: a
    /// `holds` of a run they hold in reset is `unknown`, as `sv verify-auto` reads the same
    /// assumptions ([`crate::adapter::slang::verify_auto::reset_tied_by_the_assumptions`]). An
    /// assumption applied as a tie of an input is read off the model like a pin and is not
    /// asked about here; one that says more (`assume property (rc == 2'b00)` where the reset
    /// is `!rc[0]`) is a question about the model. Its notes join `notes`, one per kind.
    // SOUNDNESS: withholding only. Cases:
    // `x1464_x1476_a_reset_an_applied_assumption_ties_is_read_on_recoverability`.
    fn withhold_held_in_reset(
        &self,
        verdict: PropertyVerdict,
        model: &str,
        target: &str,
        resets: &[(String, u64)],
        notes: &mut Vec<VerificationNote>,
    ) -> PropertyVerdict {
        if verdict != PropertyVerdict::Holds || self.monitored.is_empty() {
            return verdict;
        }
        let (held, found) = crate::adapter::slang::verify_auto::reset_tied_by_the_assumptions(
            model,
            &format!("mu X. (({target}) || <> X)"),
            &self.applied,
            resets,
        );
        for note in found {
            if !notes.iter().any(|n| n.kind == note.kind) {
                notes.push(note);
            }
        }
        if held {
            PropertyVerdict::Unknown
        } else {
            verdict
        }
    }

    /// The notes of a run whose verdict is withheld beside an assumption not applied, `holds`
    /// and `violated` alike (`sv verify-recoverability`, `sv check-fsm`):
    /// [`ASSUMPTIONS_APPLIED`], [`ASSUMPTIONS_NOT_APPLIED`]. Read after [`Self::monitor_on`] or
    /// [`Self::decline_monitor`]; an assumption still pending is listed as not applied.
    pub fn notes(&self) -> Vec<VerificationNote> {
        self.notes_beside(None)
    }

    /// [`Self::notes`] of `sv verify-liveness`, for what the engines answered: beside a
    /// `holds` the [`ASSUMPTIONS_NOT_APPLIED`] note is a scope caveat that says the proof did
    /// not use the assumption; otherwise it says why there is no verdict.
    pub fn liveness_notes(&self, engines: LivenessVerdict) -> Vec<VerificationNote> {
        self.notes_beside(Some(engines))
    }

    fn notes_beside(&self, liveness: Option<LivenessVerdict>) -> Vec<VerificationNote> {
        let mut notes = Vec::new();
        if !self.applied.is_empty() {
            let ties = self.applied.len() - self.monitored.len();
            let mut how: Vec<String> = Vec::new();
            let mut detail: Vec<String> = Vec::new();
            if ties > 0 {
                how.push(format!(
                    "{ties} by tying the inputs they hold ({})",
                    self.tied.join(", ")
                ));
                detail.push(
                    "An assumption that says only that an input is 0, or is 1, at every cycle \
                     ties that input for the whole run, as `--pin` (API `pins`) ties it."
                        .to_string(),
                );
            }
            if !self.monitored.is_empty() {
                how.push(format!(
                    "{} through the signal `{}` ({})",
                    self.monitored.len(),
                    crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL,
                    self.monitored.join(", ")
                ));
                detail.push(format!(
                    "An assumption that says more is applied as `sv verify-auto` applies it: \
                     the signal `{}` is true while every such assumption has held so far, and \
                     the property is decided on the runs that keep it true.",
                    crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL
                ));
            }
            notes.push(VerificationNote {
                kind: ASSUMPTIONS_APPLIED.to_string(),
                level: NoteLevel::ScopeCaveat,
                summary: format!(
                    "{} `assume` statement(s) of the source applied, {}: the verdict is for the \
                     runs on which they hold",
                    self.applied.len(),
                    how.join(" and ")
                ),
                detail: format!("{} Applied: {}.", detail.join(" "), self.applied.join(", ")),
                items: self.applied.clone(),
                property: None,
            });
        }
        let not_applied: Vec<(String, String)> = self
            .not_applied
            .iter()
            .cloned()
            .chain(self.pending.iter().map(|(name, _)| {
                (
                    name.clone(),
                    "this verb did not apply it; a mununu defect, please report it".to_string(),
                )
            }))
            .collect();
        if !not_applied.is_empty() {
            let listed = not_applied
                .iter()
                .take(8)
                .map(|(name, why)| format!("{name} ({why})"))
                .collect::<Vec<_>>()
                .join("; ");
            let listed = match not_applied.len().saturating_sub(8) {
                0 => listed,
                more => format!("{listed}; and {more} more"),
            };
            let (level, consequence, why) = match liveness {
                None => (
                    NoteLevel::SoundnessCaveat,
                    "so no verdict is given (`unknown`)",
                    "An assumption removes runs of the design, and the verdict of the model \
                     without it is not a verdict of the design under it: a state may lose its \
                     way back to a target, and the state a violation rests on may be one only a \
                     removed run reaches. So the verdict is withheld, whichever it was.",
                ),
                Some(LivenessVerdict::Holds) => (
                    NoteLevel::ScopeCaveat,
                    "and the `holds` was proved without them, on the runs they allow and on the \
                     others",
                    "An assumption removes runs of the design, and this property is about every \
                     run: proved on all of them, it holds on the ones the assumption leaves. The \
                     proof did not use the assumptions listed.",
                ),
                Some(LivenessVerdict::Violated) => (
                    NoteLevel::SoundnessCaveat,
                    "and the engines found a counterexample without them, so no verdict is given \
                     (`unknown`)",
                    "An assumption removes runs of the design, and the run that starves the \
                     request may be one the assumption removes. So the `violated` is withheld, \
                     with its counterexample.",
                ),
                Some(LivenessVerdict::Inconclusive) => (
                    NoteLevel::SoundnessCaveat,
                    "and the property was not decided without them",
                    "An assumption removes runs of the design: a proof without it would have \
                     been kept, and a counterexample without it withheld. The engines gave \
                     neither.",
                ),
            };
            notes.push(VerificationNote {
                kind: ASSUMPTIONS_NOT_APPLIED.to_string(),
                level,
                summary: format!(
                    "{} `assume` statement(s) of the source are not applied on this verb, \
                     {consequence}: {listed}",
                    not_applied.len()
                ),
                detail: format!(
                    "{why} This verb applies an invariant (`assume property (a || !b)`) and an \
                     implication over a fixed number of cycles with no `disable iff` \
                     (`a |=> b`), over signals of the design as written. To have an assumption \
                     applied, write it in one of those forms when that is what it means, or run \
                     on a copy of the source without the `assume` statements the question does \
                     not need. Reading other assumptions here is a mununu limitation: nothing \
                     to change in the design."
                ),
                items: not_applied.iter().map(|(n, _)| n.clone()).collect(),
                property: None,
            });
        }
        notes
    }

    /// Whether every assumption of the source is applied: none refused, none left pending.
    pub fn every_one_applied(&self) -> bool {
        self.not_applied.is_empty() && self.pending.is_empty()
    }

    /// A definite verdict as it is reported when an assumption is not applied.
    fn withheld(verdict: PropertyVerdict) -> PropertyVerdict {
        match verdict {
            PropertyVerdict::Holds | PropertyVerdict::Violated => PropertyVerdict::Unknown,
            other => other,
        }
    }

    /// The liveness verdict the run reports: a `violated` is `inconclusive` when an assumption
    /// was not applied; a `holds` is kept (the ruling of 2026-12-31, mununu#1476).
    // SOUNDNESS: a VIOLATED of `AG(request -> AF grant)` on the model without the assumption
    // may rest on a run the assumption removes, and is withheld. The property is about every
    // run (it has no `<>`), so a HOLDS on the model without the assumption is a HOLDS on the
    // fewer runs the assumption leaves, and is kept: the case is the property's class, not the
    // assumption's, and it holds for the fairness form (`GF fair -> …` is about every run
    // too), for each pair of `--response`, and for assumptions no run keeps. The verbs whose
    // property needs a run to exist withhold both (`withhold`, `withhold_fsm`). Cases:
    // `x1476_a_liveness_holds_proved_without_an_assumption_is_kept_and_a_violated_is_not`.
    pub fn withhold_liveness(&self, verdict: LivenessVerdict) -> LivenessVerdict {
        match verdict {
            LivenessVerdict::Violated if !self.every_one_applied() => LivenessVerdict::Inconclusive,
            kept => kept,
        }
    }

    /// The `check-fsm` report the run gives when an assumption was not applied: every verdict
    /// of the encoding scan and of the inventory withheld (`unknown`), every encoding the
    /// inventory called unreachable or absorbing moved to `undecided`.
    // SOUNDNESS: withholding only; nothing is added to a finding. "Unreachable" and "legal
    // encodings only" survive an assumption (fewer runs) and "reachable", "absorbing" and
    // "returns to reset" do not; all are withheld, as on the other verbs. Cases:
    // `x1476_an_assume_of_the_source_is_applied_on_every_verb_or_the_verdict_is_withheld`.
    pub fn withhold_fsm(&self, mut check: FsmCheck) -> FsmCheck {
        if self.every_one_applied() {
            return check;
        }
        for finding in &mut check.registers {
            finding.verdict = Self::withheld(finding.verdict);
        }
        for finding in check.liveness.iter_mut().flatten() {
            finding.returns_to_reset = Self::withheld(finding.returns_to_reset);
            let mut open = std::mem::take(&mut finding.unreachable);
            open.append(&mut finding.absorbing);
            open.append(&mut finding.undecided);
            open.sort_unstable();
            open.dedup();
            finding.undecided = open;
        }
        check
    }

    /// Report every pending assumption not applied, with `why`: the verb, or this form of it,
    /// has no way to read the signal `mununu_assume_ok`.
    pub fn decline_monitor(&mut self, why: &str) {
        for (name, _) in std::mem::take(&mut self.pending) {
            self.not_applied.push((name, why.to_string()));
        }
    }

    /// Apply the pending assumptions on `model` (the model the verb decides on: the declared
    /// resets held, the pins tied) through the signal `mununu_assume_ok`, the monitor
    /// `sv verify-auto` applies its assumptions with
    /// ([`crate::adapter::btor2::assume_monitor::emit_assume_ok_monitor`]). Returns the model
    /// with the monitor, or `model` when none was applied. One whose atoms the model does not
    /// have (a `$past`, an expression the translator names) is reported not applied.
    // SOUNDNESS: the signal is exact for what reaches here. `read_assumptions` lets through
    // an invariant, and an `|=>` implication or chain with no `disable iff`, on a model
    // clocked on one edge; every part is enforced from cycle 0 (no `$past` reaches here, so
    // no warm-up), and `ok` at cycle t is true exactly when every obligation due by t held.
    // The monitor's weakenings (a warm-up, a kept `disable iff` on an implication) are sound
    // for `sv verify-auto`'s universal rows and not for `AG EF` or a liveness VIOLATED, so
    // those shapes do not reach it. Cases:
    // `x1476_an_assume_of_the_source_is_applied_on_every_verb_or_the_verdict_is_withheld`.
    pub fn monitor_on(&mut self, model: &str, reset_pinned: bool) -> String {
        use crate::adapter::btor2::assume_monitor::{
            AssumeSpec, assume_shape, emit_assume_ok_monitor,
        };
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return model.to_string();
        }
        let mut names: Vec<String> = Vec::new();
        let mut formulas: Vec<crate::mu_calculus::Formula> = Vec::new();
        for (name, text) in pending {
            match crate::mu_calculus::parser::parse(&text) {
                Ok(formula) if assume_shape(&formula).is_some() => {
                    names.push(name);
                    formulas.push(formula);
                }
                _ => self.not_applied.push((
                    name,
                    "its formula is not one the signal `mununu_assume_ok` carries".to_string(),
                )),
            }
        }
        let shaped: Vec<(&crate::mu_calculus::Formula, AssumeSpec)> = formulas
            .iter()
            .filter_map(|f| {
                assume_shape(f).map(|shape| {
                    (
                        f,
                        AssumeSpec {
                            shape,
                            hold_after: 0,
                            arm_after: 0,
                        },
                    )
                })
            })
            .collect();
        match emit_assume_ok_monitor(model, &shaped, reset_pinned) {
            Ok((augmented, outcome)) => {
                for (name, result) in names.into_iter().zip(outcome) {
                    match result {
                        None => {
                            self.applied.push(name.clone());
                            self.monitored.push(name);
                        }
                        Some(why) => self.not_applied.push((
                            name,
                            format!("it could not be built on the design's model: {why}"),
                        )),
                    }
                }
                if self.monitored.is_empty() {
                    model.to_string()
                } else {
                    augmented
                }
            }
            Err(e) => {
                for name in names {
                    self.not_applied.push((
                        name,
                        format!("it could not be built on the design's model: {}", e.message),
                    ));
                }
                model.to_string()
            }
        }
    }
}

/// mununu#1468, mununu#1476 — read the `assume` statements of the source for a verb that
/// takes its property from the request: `sv verify-recoverability`, `sv verify-liveness`,
/// `sv check-fsm`. `lifted` is the lifted model, `resets` the declared resets, `pins` the
/// caller's.
///
/// **The rule** (the established practice: an assumption constrains every proof run on the
/// file that carries it; the rulings of 2026-12-31): an assumption is applied, or the report
/// says it was not. A verdict it could change is then withheld: `holds` and `violated` alike of
/// `sv verify-recoverability` and `sv check-fsm`, whose questions are about some run existing;
/// only the `violated` of `sv verify-liveness`, whose property is about every run, so that a
/// proof without the assumption is one with it. There are two ways to apply one, and this reader sorts every assumption into one of them or neither:
///
/// | the assumption | reading |
/// |---|---|
/// | an invariant whose whole body holds one-bit primary inputs at 0 or 1 (`!done`, `en == 1'b1`, `!a && b`) | a tie: each input tied, as `--pin` ties it |
/// | the same, on an input the caller pinned or declared a reset at the same level | a tie: already tied |
/// | the same, against a `--pin` or against the inactive level of a declared reset | not applied: the two contradict |
/// | the same, on a design clocked on both edges whose falling-edge cells read the input | not applied: the assumption is sampled on one edge and a tie holds at both |
/// | two ties that hold one input at different values | neither applied |
/// | any other invariant (a disjunction, also what a `disable iff` makes of the body; a comparison; a register) | pending: the signal `mununu_assume_ok` |
/// | an implication over a fixed number of cycles with no `disable iff` (`a \|=> b`, `a ##1 b \|=> c`) | pending: the signal |
/// | the same under a `disable iff` | not applied: the signal weakens it |
/// | a pending one on a design clocked on both edges | not applied |
/// | an unbounded sequence, a liveness assumption | not applied |
/// | an `assume` the translator could not carry, an immediate `assume` | not applied |
///
/// A pending assumption is then applied by [`ReadAssumptions::monitor_on`] (one whose atoms
/// the model lacks, a `$past` for instance, is not applied) or declined by
/// [`ReadAssumptions::decline_monitor`]. What each verb does with the pending ones:
///
/// | the verb | a tie | a pending assumption |
/// |---|---|---|
/// | `sv verify-recoverability` | tied | the signal; the guarded `AG EF` on the exact engine |
/// | `sv verify-recoverability --refine` | tied | declined |
/// | `sv verify-liveness --request/--grant`, with or without `--fairness` | tied | the signal; the guarded response on the l2s reduction |
/// | `sv verify-liveness --response` | tied | declined |
/// | `sv check-fsm`, with or without `--liveness` | tied | declined |
///
/// `Err(reason)` in place of the list: the assumptions could not be extracted at all, which
/// is reported as one assumption not applied.
///
/// [`exact_ties`]: crate::adapter::btor2::held_in_reset::exact_ties
// SOUNDNESS: a tie is exact (`exact_ties` on a one-bit primary input: the tied model has
// the runs on which the assumption holds at every cycle and no other); the signal is exact
// for what is left pending (`ReadAssumptions::monitor_on`); one not applied withholds the
// verdict (`ReadAssumptions::withhold`, `withhold_liveness`, `withhold_fsm`). Cases and the
// tests: `x1468_an_assume_of_the_source_is_applied_as_a_tie_or_the_verdict_is_withheld`,
// `x1476_an_assume_of_the_source_is_applied_on_every_verb_or_the_verdict_is_withheld`.
pub(crate) fn read_assumptions(
    assumptions: Result<Vec<SourceAssumption>, String>,
    lifted: &str,
    resets: &[(String, u64)],
    pins: &[(String, u64)],
) -> ReadAssumptions {
    use crate::adapter::btor2::assume_monitor::{AssumeShape, assume_shape};
    use crate::adapter::btor2::ast::Node;
    let mut out = ReadAssumptions {
        pins: pins.to_vec(),
        ..Default::default()
    };
    let assumptions = match assumptions {
        Ok(list) => list,
        Err(why) => {
            out.not_applied.push((
                "the `assume` statements of the source".to_string(),
                format!("they could not be read: {why}"),
            ));
            Vec::new()
        }
    };
    let file = crate::adapter::btor2::parser::parse(lifted).ok();
    // The one-bit primary inputs of the model, and the ones with a falling-edge copy.
    let one_bit_input = |name: &str| -> bool {
        file.as_ref().is_some_and(|f| {
            f.lines.iter().any(|l| {
                matches!(&l.node, Node::Input { sort, symbol: Some(s) }
                    if s == name && crate::adapter::btor2::parser::bv_width(f, *sort) == Some(1))
            })
        })
    };
    let has_fall_copy = |name: &str| -> bool {
        let copy = format!("{name}{}", crate::adapter::btor2::both_edges::FALL_SUFFIX);
        file.as_ref().is_some_and(|f| {
            f.lines
                .iter()
                .any(|l| matches!(&l.node, Node::Input { symbol: Some(s), .. } if *s == copy))
        })
    };
    // Each assumption as the ties it is, or why it is not read.
    type Read = (String, Result<Vec<(String, u64)>, String>);
    // The same, with the formula of one left for the signal in place of its ties.
    type FirstRead = (String, Result<Result<Vec<(String, u64)>, String>, String>);
    let both_edges = file.as_ref().is_some_and(|f| {
        f.lines.iter().any(|l| {
            matches!(&l.node, Node::Input { symbol: Some(s), .. }
                if s.ends_with(crate::adapter::btor2::both_edges::FALL_SUFFIX))
        })
    });
    let read: Vec<FirstRead> = assumptions
        .into_iter()
        .map(|a| {
            let ties = a.formula.and_then(|text| {
                let formula = crate::mu_calculus::parser::parse(&text)
                    .map_err(|e| format!("its formula does not parse: {e}"))?;
                let shape = assume_shape(&formula);
                let ties = match shape {
                    Some(AssumeShape::Invariant { body }) => {
                        crate::adapter::btor2::held_in_reset::exact_ties(&formula, body)
                    }
                    _ => None,
                }
                .filter(|ties| ties.iter().all(|(signal, _)| one_bit_input(signal)));
                // mununu#1476 — more than a tie: left for the signal `mununu_assume_ok`
                // ([`ReadAssumptions::monitor_on`]) when the signal is exact for it.
                let Some(ties) = ties else {
                    return match shape {
                        None => Err("it is not an invariant or an implication over a fixed \
                                     number of cycles (`a |=> b`, `a ##1 b |=> c`), which is \
                                     what mununu applies as an assumption"
                            .to_string()),
                        Some(
                            AssumeShape::ImpliesNext {
                                disable: Some(_), ..
                            }
                            | AssumeShape::Chain {
                                disable: Some(_), ..
                            },
                        ) => Err("it is an implication under a `disable iff`, which mununu \
                                  applies only by weakening it: sound for an `assert` of \
                                  `sv verify-auto`, not for this verb's property"
                            .to_string()),
                        Some(_) if both_edges => Err("the design is clocked on both edges: \
                                                      the assumption is sampled on one edge, \
                                                      and this verb reads it at both"
                            .to_string()),
                        Some(_) => Ok(Err(text)),
                    };
                };
                for (signal, value) in &ties {
                    if has_fall_copy(signal) {
                        return Err(format!(
                            "the design is clocked on both edges and a falling-edge register \
                             reads `{signal}`: the assumption is sampled on one edge, and a \
                             tie holds at both"
                        ));
                    }
                    if let Some((_, inactive)) = resets.iter().find(|(n, _)| n == signal)
                        && inactive != value
                    {
                        return Err(format!(
                            "it holds the declared reset `{signal}` at its active level"
                        ));
                    }
                    if let Some((_, pinned)) = pins.iter().find(|(n, _)| n == signal)
                        && pinned != value
                    {
                        return Err(format!(
                            "it holds `{signal}` at {value} and `--pin` (API `pins`) holds it \
                             at {pinned}"
                        ));
                    }
                }
                Ok(Ok(ties))
            });
            (a.name, ties)
        })
        .collect();
    // The ones left for the signal, in the order of the source.
    let (read, pending): (Vec<Read>, Vec<(String, String)>) = {
        let mut ties = Vec::new();
        let mut pending = Vec::new();
        for (name, reading) in read {
            match reading {
                Ok(Err(text)) => pending.push((name, text)),
                Ok(Ok(t)) => ties.push((name, Ok(t))),
                Err(why) => ties.push((name, Err(why))),
            }
        }
        (ties, pending)
    };
    out.pending = pending;
    // Two that hold one input at different values: neither is applied.
    let clash = |name: &str, ties: &[(String, u64)]| -> Option<String> {
        read.iter().find_map(|(other, other_ties)| {
            let other_ties = other_ties.as_ref().ok()?;
            (other != name
                && ties
                    .iter()
                    .any(|(n, v)| other_ties.iter().any(|(m, w)| n == m && v != w)))
            .then(|| other.clone())
        })
    };
    let mut tied: Vec<String> = Vec::new();
    for (name, ties) in &read {
        let ties = match ties {
            Ok(ties) => match clash(name, ties) {
                None => ties,
                Some(other) => {
                    out.not_applied.push((
                        name.clone(),
                        format!("it contradicts the assumption `{other}`"),
                    ));
                    continue;
                }
            },
            Err(why) => {
                out.not_applied.push((name.clone(), why.clone()));
                continue;
            }
        };
        out.applied.push(name.clone());
        for (signal, value) in ties {
            tied.push(format!("{signal}={value}"));
            let held = resets.iter().any(|(n, _)| n == signal)
                || out.pins.iter().any(|(n, _)| n == signal);
            if !held {
                out.pins.push((signal.clone(), *value));
            }
        }
    }
    tied.sort();
    tied.dedup();
    out.tied = tied;
    out
}

/// The `assume` statements of the sources of `lift` ([`read_assumptions`]'s input): every
/// concurrent `assume` the translator carried, each it could not, and each immediate
/// `assume`. From the sources as written, not as `lift_overrides` replaced them: the same
/// text `sv verify-auto` extracts its properties from. One on an edge the model has no state
/// at is listed as not translated, by the function `sv verify-auto` calls (mununu#1512).
fn source_assumptions(
    lift: &SvLift,
    clock_domains: &[crate::adapter::yosys::ClockDomain],
) -> Result<Vec<SourceAssumption>, String> {
    use crate::adapter::slang::translate::SvaKind;
    let sources: Vec<(String, String)> =
        std::iter::once((lift.primary_name.clone(), lift.source.clone()))
            .chain(lift.additional_sources.iter().cloned())
            .collect();
    // Sources that cannot carry an `assume` are not extracted: a file the extraction does
    // not read keeps its verdict when it has none. One that includes another file may get
    // an `assume` from it (a macro), and is extracted.
    let may_assume = sources.iter().any(|(_, text)| {
        let lower = text.to_ascii_lowercase();
        // A `restrict property` is an assumption of a formal run.
        lower.contains("assume") || lower.contains("restrict") || text.contains("`include")
    });
    if !may_assume {
        return Ok(Vec::new());
    }
    let (mut report, _) = crate::adapter::slang::extract::extract_sva_with_declarations_in(
        &sources,
        &lift.params,
        &lift.include_dirs,
    )
    .map_err(|e| e.message)?;
    crate::adapter::slang::verify_auto::assumptions_off_the_model_edge(&mut report, clock_domains);
    let mut out: Vec<SourceAssumption> = report
        .translated
        .iter()
        .filter(|t| t.kind == SvaKind::Assume)
        .map(|t| SourceAssumption {
            name: t.label.clone().unwrap_or_else(|| t.name.clone()),
            formula: Ok(t.formula.clone()),
        })
        .collect();
    out.extend(
        report
            .unsupported
            .iter()
            .filter(|u| u.kind == Some(SvaKind::Assume))
            .map(|u| SourceAssumption {
                name: u.label.clone().unwrap_or_else(|| u.name.clone()),
                formula: Err(format!("it could not be translated: {}", u.reason)),
            }),
    );
    out.extend(
        report
            .immediate_assertions
            .iter()
            .filter(|i| i.kind == SvaKind::Assume)
            .map(|i| SourceAssumption {
                name: i.describe(),
                formula: Err("an immediate `assume` is not read".to_string()),
            }),
    );
    Ok(out)
}

/// [`read_assumptions`] of the sources of `lift`.
fn file_assumptions(
    lift: &SvLift,
    lifted: &str,
    clock_domains: &[crate::adapter::yosys::ClockDomain],
    resets: &[(String, u64)],
    pins: &[(String, u64)],
) -> ReadAssumptions {
    read_assumptions(
        source_assumptions(lift, clock_domains),
        lifted,
        resets,
        pins,
    )
}

/// `sv verify-recoverability` — lift SV and decide `AG EF target`. The target atom is
/// validated before the lift.
pub fn sv_verify_recoverability(
    lift: &SvLift,
    target: &str,
) -> Result<Lifted<PropertyVerdict>, String> {
    sv_verify_recoverability_with_predicates(lift, target, &[])
}

/// [`sv_verify_recoverability`] with optional extra abstraction predicates for the
/// cube-path escalation (P2 Slice 1). The target atom is validated before the
/// (toolchain-gated) lift; the extras only refine the cube if the exact engine abstains.
pub fn sv_verify_recoverability_with_predicates(
    lift: &SvLift,
    target: &str,
    extra_predicates: &[PredicateSpec],
) -> Result<Lifted<PropertyVerdict>, String> {
    sv_verify_recoverability_explained(lift, target, extra_predicates, &[], &[])
        .map(|l| l.map(|(v, _, _)| v))
}

/// [`sv_verify_recoverability_with_predicates`] that also returns who decided and why the exact
/// engine stepped aside, when it did ([`RecoverabilityAttribution`]).
pub fn sv_verify_recoverability_explained(
    lift: &SvLift,
    target: &str,
    extra_predicates: &[PredicateSpec],
    pins: &[(String, u64)],
    resets: &[(String, u64)],
) -> Result<
    Lifted<(
        PropertyVerdict,
        crate::adapter::recoverability::RecoverabilityAttribution,
        Vec<String>,
    )>,
    String,
> {
    parse_predicate_expr(target).map_err(|e| {
        format!("recoverability target `{target}` is not a register-comparison atom: {e}")
    })?;
    lift.lift_named(LiftReader::Recoverability)?.try_map_noting(
        |LiftedModel {
             btor2: lifted,
             names,
             clock_domains,
         }|
         -> Result<_, String> {
            let mut assumed = file_assumptions(lift, &lifted, &clock_domains, resets, pins);
            let tied =
                crate::adapter::recoverability::apply_pins(&lifted, resets, &assumed.pins, &[])?;
            // mununu#1476 — the assumptions that say more than a tie, behind the signal.
            let model = assumed.monitor_on(&tied.btor2, !resets.is_empty());
            let mut start = crate::adapter::recoverability::request_notes(
                &tied,
                resets,
                target,
                extra_predicates,
            );
            start.extend(assumed.notes());
            let exact = crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default();
            let (verdict, mut attribution) = if assumed.monitored.is_empty() {
                crate::adapter::recoverability::verify_recoverability_explained(
                    &tied.btor2,
                    target,
                    extra_predicates,
                    &exact,
                )?
            } else {
                crate::adapter::recoverability::verify_recoverability_under_assumptions(
                    &model,
                    target,
                    extra_predicates,
                    &exact,
                )?
            };
            attribution.trace = attribution.trace.map(|t| names.tidy(t));
            let verdict = assumed.withhold(verdict, &mut attribution);
            let verdict =
                assumed.withhold_held_in_reset(verdict, &model, target, resets, &mut start);
            Ok(((verdict, attribution, tied.applied), start))
        },
    )
}

/// `sv verify-recoverability --refine` — lift SV and decide `AG EF target`, returning the canonical
/// verdict PLUS a structured [`VerdictRefinement`]: a `Vacuous` witness, a `config_partition` over
/// the inputs `config_specs` names (none is inferred, mununu#1342), a `bot_diagnosis` hint, and — when `discover_assumptions` is set and the
/// property does not hold — discovered `holds_under` assumptions. The refinement is diagnostic-only — it
/// never changes the canonical verdict. Sidecar-free (operates on the same lift as the plain verb).
pub fn sv_verify_recoverability_refined(
    lift: &SvLift,
    target: &str,
    extra_predicates: &[PredicateSpec],
    config_specs: &[(String, Vec<u64>)],
    discover_assumptions: bool,
) -> Result<Lifted<(PropertyVerdict, crate::verdict::VerdictRefinement)>, String> {
    sv_verify_recoverability_refined_explained(
        lift,
        target,
        extra_predicates,
        config_specs,
        discover_assumptions,
        &[],
        &[],
    )
    .map(|l| l.map(|(v, r, _, _)| (v, r)))
}

/// What [`sv_verify_recoverability_refined_explained`] returns beside the lift's notes: the
/// verdict, its refinement, the attribution of the canonical verdict, and the pins it applied.
pub type RefinedRecoverability = (
    PropertyVerdict,
    crate::verdict::VerdictRefinement,
    crate::adapter::recoverability::RecoverabilityAttribution,
    Vec<String>,
);

/// [`sv_verify_recoverability_refined`] that also returns the [`RecoverabilityAttribution`] of
/// the canonical verdict.
pub fn sv_verify_recoverability_refined_explained(
    lift: &SvLift,
    target: &str,
    extra_predicates: &[PredicateSpec],
    config_specs: &[(String, Vec<u64>)],
    discover_assumptions: bool,
    pins: &[(String, u64)],
    resets: &[(String, u64)],
) -> Result<Lifted<RefinedRecoverability>, String> {
    parse_predicate_expr(target).map_err(|e| {
        format!("recoverability target `{target}` is not a register-comparison atom: {e}")
    })?;
    lift.lift_named(LiftReader::Recoverability)?.try_map_noting(
        |LiftedModel {
             btor2: lifted,
             names,
             clock_domains,
         }|
         -> Result<_, String> {
            let mut assumed = file_assumptions(lift, &lifted, &clock_domains, resets, pins);
            // The refinement (the vacuity witness, the partition, the discovery) reads the
            // target on the design's own model: an assumption that says more than a tie is
            // not applied on this form of the verb.
            assumed.decline_monitor(
                "`--refine` (API `refine`) reads the design without the signal an assumption \
                 of this kind is applied through; run without it",
            );
            let tied = crate::adapter::recoverability::apply_pins(
                &lifted,
                resets,
                &assumed.pins,
                config_specs,
            )?;
            let mut start = crate::adapter::recoverability::request_notes(
                &tied,
                resets,
                target,
                extra_predicates,
            );
            start.extend(assumed.notes());
            let (verdict, refinement, mut attribution) =
                crate::adapter::recoverability::verify_recoverability_refined_explained(
                    &tied.btor2,
                    target,
                    extra_predicates,
                    config_specs,
                    discover_assumptions,
                )?;
            attribution.trace = attribution.trace.take().map(|t| names.tidy(t));
            let verdict = assumed.withhold(verdict, &mut attribution);
            Ok(((verdict, refinement, attribution, tied.applied), start))
        },
    )
}

/// What `sv check-fsm` computed on one lift.
#[derive(Debug, Clone)]
pub struct FsmCheck {
    /// The encoding scan: one finding per FSM-like register (the report's `registers`).
    pub registers: Vec<crate::adapter::fsm_scan::FsmFinding>,
    /// The liveness inventory (the report's `liveness`), when the request asked for it.
    pub liveness: Option<Vec<crate::adapter::fsm_scan::FsmLivenessFinding>>,
}

/// What reads the model of an `sv check-fsm` request: the encoding scan alone, or the scan
/// beside the liveness inventory. The report's cut notes state the rule of this reader, so a
/// report with an inventory says what a free net means for the inventory too (mununu#1189).
pub(crate) fn fsm_check_reader(liveness: bool) -> LiftReader {
    if liveness {
        LiftReader::FsmLiveness
    } else {
        LiftReader::FsmEncoding
    }
}

/// `sv check-fsm` — lift SV and auto-scan every FSM-like state register for a reachable
/// illegal encoding (no user input); with `liveness` (`--liveness`, the terminal states it
/// names) also run the FSM liveness inventory
/// ([`crate::adapter::fsm_scan::fsm_liveness_scan`]). The SV-direct peer of `btor2 check-fsm`.
///
/// One lift serves both scans, and its notes are those of [`fsm_check_reader`]: CLI and API
/// take the report and its notes from this one call, so neither can pair the inventory with
/// the notes of a lift that was read for the encoding scan alone.
pub fn sv_check_fsm(
    lift: &SvLift,
    max_width: u32,
    liveness: Option<&[(String, u64)]>,
    resets: &[(String, u64)],
) -> Result<Lifted<FsmCheck>, String> {
    lift.lift_named(fsm_check_reader(liveness.is_some()))?
        .try_map_noting(
            |LiftedModel {
                 btor2: lifted,
                 clock_domains,
                 ..
             }| {
                // mununu#1476 — the `assume` statements of the source: one that holds an input
                // at 0 or 1 ties it for both scans; any other is reported and the verdicts withheld.
                let mut assumed = file_assumptions(lift, &lifted, &clock_domains, resets, &[]);
                assumed.decline_monitor(
                    "`check-fsm` applies an assumption only when it holds an input at 0 or 1; a \
                 mununu limitation, nothing to change in the design",
                );
                let (btor2, _) =
                    crate::adapter::btor2::pin::pin_inputs_to_constants(&lifted, &assumed.pins);
                let check = FsmCheck {
                    registers: crate::adapter::fsm_scan::fsm_encoding_scan(
                        &btor2, max_width, resets,
                    )?,
                    liveness: liveness
                        .map(|terminal| {
                            crate::adapter::fsm_scan::fsm_liveness_scan(
                                &btor2, max_width, terminal, resets,
                            )
                        })
                        .transpose()?,
                };
                let mut start =
                    crate::adapter::fsm_scan::start_value_notes(&btor2, liveness.is_some(), resets);
                start.extend(assumed.notes());
                Ok::<_, String>((assumed.withhold_fsm(check), start))
            },
        )
}

/// Whether a lint finding names a state register (or its alias) or a
/// combinational output derived from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SvLintSignalKind {
    /// A state register — the root of the finding: the RTL front-end left some of
    /// its bits undriven (modelled as free inputs).
    Register,
    /// A combinational output that reads such a register — flagged downstream of a
    /// `Register` finding (a property over it would be refused for the same reason).
    Output,
}

impl SvLintSignalKind {
    /// The stable lowercase tag used across the CLI JSON / API / UI surfaces.
    pub fn as_str(self) -> &'static str {
        match self {
            SvLintSignalKind::Register => "register",
            SvLintSignalKind::Output => "output",
        }
    }
}

/// Which structural check produced a finding. Serialised as a stable
/// lowercase-kebab tag on the CLI JSON / API / UI surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SvLintRule {
    /// mununu#469 — the register's lift reaches an anonymous free input, so
    /// a state predicate over it is *refused* by the verifier.
    UndrivenPartialWrite,
    /// mununu#496 — a registered array read (`q <= mem[a_q];`) whose address
    /// register can change in the same cycle `q` is consumed, with no register
    /// recording which address the current `q` corresponds to.
    RegisteredArrayReadMovingAddress,
}

impl SvLintRule {
    /// The stable tag used across the CLI JSON / API / UI surfaces.
    pub fn as_str(self) -> &'static str {
        match self {
            SvLintRule::UndrivenPartialWrite => "undriven-partial-write",
            SvLintRule::RegisteredArrayReadMovingAddress => "registered-array-read-moving-address",
        }
    }
}

/// One `sv lint` finding — a named signal a structural check flagged. See
/// [`SvLintRule`] for what each check means and [`sv_lint_registers`] for the
/// entry point.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SvLintFinding {
    /// The offending signal's symbol (register name or the combinational output).
    pub signal: String,
    /// Whether `signal` is the register itself or a downstream output.
    pub kind: SvLintSignalKind,
    /// Which check fired. Defaults to the partial-write rule so an older
    /// consumer deserialising a finding without the field keeps working.
    #[serde(default = "SvLintFinding::default_rule")]
    pub rule: SvLintRule,
    /// Human-readable specifics — for the array-read rule, the address register
    /// and why it is unsafe. Empty for rules that need no elaboration.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl SvLintFinding {
    fn default_rule() -> SvLintRule {
        SvLintRule::UndrivenPartialWrite
    }
}

/// `sv lint` — lift SV and report, at CI time (~lift cost, no bit-blast / no
/// model checking), every register whose partial-write lift the verifier can NOT
/// keep faithfully.
///
/// This is the read-only, cap-immune preflight for the mununu#469 soundness
/// refusal shipped in #464/#465: the yosys-slang lift of a plain-vector partial
/// register assignment (`q[hi:lo] <= d`) models `q`'s *unwritten* bits as free
/// `input`s (havoc) and aliases the register name to the `concat` mixing them, so
/// a state predicate over `q` reads those free inputs and would be unsound — the
/// verifier *refuses* (skips) such a property up front
/// ([`parser::signal_reaches_anonymous_input`]). `sv lint` surfaces exactly those
/// registers *before* the ~minutes-long formal gate runs, so a design whose lift
/// is unfaithful is caught in ~0.1 s. It changes **no verdict**: a faithful state
/// cell (read_verilog / sv2v) and a packed-2-D `q[idx] <= d` split (anonymous
/// *sub-registers*, no free inputs — the NID-indexed cone keeps them) are both
/// NOT flagged; the latter decides.
///
/// Findings are deterministic (sorted by name, deduplicated); a name that is both
/// a register alias and an output is reported once, as a `Register`.
pub fn sv_lint_registers(lift: &SvLift) -> Result<Lifted<Vec<SvLintFinding>>, String> {
    lift.lift_with_notes(LiftReader::Lint)?
        .try_map(|btor2| -> Result<_, String> {
            let mut findings = lint_undriven_partial_writes(&btor2)?;
            findings.extend(lint_registered_array_read_moving_address(&btor2)?);
            findings
                .sort_by(|a, b| (a.rule.as_str(), &a.signal).cmp(&(b.rule.as_str(), &b.signal)));
            Ok(findings)
        })
}

/// mununu#506/#507 — the set of dotted prefixes that name a real INSTANCE scope,
/// evidenced by a `state` cell living under them.
///
/// `lint_undriven_partial_writes` skips Op symbols containing `.` because Yosys
/// mangles a function argument as `<function>.<arg>` (`ones8.v`, `ctrl_code.c`),
/// and those false-positived as partial-write aliases (mununu#475 item 1). But on
/// a FLATTENED integrator every hierarchical signal is also dotted
/// (`u_ld_bank.addr`), so the blanket filter suppressed the entire design — which
/// is why `sv lint` reported zero findings on an integrator while `verify-auto`
/// refused a property on the same file. They were not disagreeing; the lint was
/// not looking.
///
/// The discriminator is self-contained: **a function has no registers.** A module
/// instance almost always does, so a prefix that appears on a `state` symbol names
/// an instance and its Op aliases must NOT be skipped. Every `.`-boundary prefix
/// counts, so nested hierarchy (`u_a.u_b.sig`) resolves too.
///
/// Residual, and documented: an instance containing no state at all is still
/// skipped. Its Op aliases can only be `Output`-kind findings downstream of a
/// register root, and the root itself lives in a state-bearing scope — strictly
/// better than skipping every dotted symbol.
fn instance_scopes(
    file: &crate::adapter::btor2::ast::Btor2File,
) -> std::collections::HashSet<String> {
    use crate::adapter::btor2::ast::Node;
    let mut out = std::collections::HashSet::new();
    for line in &file.lines {
        if let Node::State {
            symbol: Some(s), ..
        } = &line.node
        {
            let mut idx = 0usize;
            while let Some(pos) = s[idx..].find('.') {
                let end = idx + pos;
                out.insert(s[..end].to_string());
                idx = end + 1;
            }
        }
    }
    out
}

/// The pure BTOR2 core of [`sv_lint_registers`] — parse the flattened design and
/// return every named register/output whose cone reaches an anonymous free input.
/// Split out so the regression suite can exercise it on a captured BTOR2 fixture
/// with no sv2v / Yosys on the host.
fn lint_undriven_partial_writes(btor2: &str) -> Result<Vec<SvLintFinding>, String> {
    use crate::adapter::btor2::ast::Node;
    use crate::adapter::btor2::parser::signal_reaches_anonymous_input;

    let file = parser::parse(btor2).map_err(|e| format!("BTOR2 parse: {e}"))?;

    // Candidate name universe = exactly the names `signal_reaches_anonymous_input`
    // can match on: State + Op(symbol) → a register (the partsel alias `a_q` is a
    // `uext`/`concat` Op carrying the register's name), Output(symbol) → a
    // combinational output. `Register` wins when a name appears as both.
    //
    // mununu#475 item 1 — SKIP Op-node symbols containing `.`. Yosys/slang
    // mangle **function-argument** names as `<function>.<arg>` (e.g.
    // `ctrl_code.c`, `ones8.v` in monono's `tmds_encoder.sv`). These emit as
    // Op nodes with a dotted symbol whose cone happens to reach an anonymous
    // input (the function-scope input placeholder), so the raw filter below
    // false-positives them as partial-write registers. Register aliases the
    // lint IS supposed to catch (`a_q` from `q[hi:lo] <= d`) never carry
    // dotted names, so the heuristic is targeted. State-node names may
    // contain dots (hierarchical `top.sub.reg_q`) and are not filtered here —
    // real registers should still be reported.
    let scopes = instance_scopes(&file);
    let mut kinds: std::collections::BTreeMap<String, SvLintSignalKind> =
        std::collections::BTreeMap::new();
    for line in &file.lines {
        let (name, kind) = match &line.node {
            Node::State {
                symbol: Some(s), ..
            } => (s, SvLintSignalKind::Register),
            Node::Op {
                symbol: Some(s), ..
            } => {
                // Skip a dotted symbol ONLY when no prefix of it names an instance
                // scope — i.e. it is a `<function>.<arg>` mangling (mununu#475) and
                // not flattened hierarchy (mununu#506). See `instance_scopes`.
                if s.contains('.') && !s.match_indices('.').any(|(i, _)| scopes.contains(&s[..i])) {
                    continue;
                }
                (s, SvLintSignalKind::Register)
            }
            Node::Output {
                symbol: Some(s), ..
            } => (s, SvLintSignalKind::Output),
            _ => continue,
        };
        kinds
            .entry(name.clone())
            .and_modify(|k| {
                if kind == SvLintSignalKind::Register {
                    *k = SvLintSignalKind::Register;
                }
            })
            .or_insert(kind);
    }

    // BTreeMap keeps the output sorted-by-name (deterministic).
    Ok(kinds
        .into_iter()
        .filter(|(name, _)| signal_reaches_anonymous_input(&file, name))
        .map(|(signal, kind)| SvLintFinding {
            signal,
            kind,
            rule: SvLintRule::UndrivenPartialWrite,
            detail: String::new(),
        })
        .collect())
}

/// mununu#506 — resolve `nid` back to the state register it names, through the
/// IDENTITY-PRESERVING wrappers Yosys leaves after `flatten` / `async2sync` /
/// `dffunmap`.
///
/// A register's identity rarely survives on its raw `state` line. `async2sync`
/// lifts an async reset into a mux, so the value everything downstream reads is
/// `ite(rst_n, state, RESET_VALUE)`, and the register's NAME lands on a `uext`
/// alias of that mux:
///
/// ```text
/// 10 state 8                 <- the register (unnamed)
/// 11 ite 8 4 10 9            <- rst_n ? state : 0     (the reset mux)
/// 12 uext 8 11 0 ld_q        <- the NAME is here
/// 17 read 5 16 11            <- and the read indexes the MUX, not the state
/// ```
///
/// Requiring a bare `state` therefore made the rule fire only on registers with
/// NO reset — close to none in real RTL, which is why it reported nothing on the
/// design that motivated it (mununu#506). Same class as the 2026-07-05
/// `next_funcs` alias-keying fix.
///
/// Walks ONLY through wrappers that preserve identity:
/// * `uext` / `sext` — width padding.
/// * `slice` — a part-select still names the same register (`.addr(ld_q[10:0])`).
/// * `ite` where one arm is a constant — the reset-mux shape; follow the other arm.
///
/// It deliberately does NOT walk arithmetic or multi-register logic, so
/// `mem[a_q + 1]` and `mem[a ^ b]` stay out of scope (documented as such).
fn resolve_to_state_register(
    file: &crate::adapter::btor2::ast::Btor2File,
    nid: i64,
) -> Option<i64> {
    use crate::adapter::btor2::ast::{Node, Op};
    let mut nid = nid;
    for _ in 0..64 {
        match node_of(file, nid)? {
            Node::State { .. } => return Some(nid),
            Node::Op {
                op: Op::Uext | Op::Sext | Op::Slice,
                args,
                ..
            } => {
                nid = args.first()?.nid();
            }
            Node::Op {
                op: Op::Ite, args, ..
            } => {
                // Reset-mux shape: exactly one arm is a constant.
                let (t, e) = (args.get(1)?.nid(), args.get(2)?.nid());
                let is_const = |n| matches!(node_of(file, n), Some(Node::Const { .. }));
                match (is_const(t), is_const(e)) {
                    (false, true) => nid = t,
                    (true, false) => nid = e,
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    None
}

/// mununu#506 Tier 1 — strip the wrappers that do not change an expression's VALUE,
/// for structural comparison of two address expressions.
///
/// Distinct from [`resolve_to_state_register`], which answers "*which register does
/// this name*" and therefore walks `slice` too. Here the question is "*is this the
/// same value*", so a `slice` is meaningful and is NOT stripped — only zero-width
/// extension and the `async2sync` reset mux are.
fn canonical_value_nid(file: &crate::adapter::btor2::ast::Btor2File, nid: i64) -> i64 {
    use crate::adapter::btor2::ast::{Node, Op};
    let mut nid = nid;
    for _ in 0..64 {
        let Some(line) = file.lookup(nid) else {
            return nid;
        };
        match &line.node {
            Node::Op {
                op: Op::Uext | Op::Sext,
                args,
                ..
            } if line.immediates.first().copied() == Some(0) => match args.first() {
                Some(a) => nid = a.nid(),
                None => return nid,
            },
            Node::Op {
                op: Op::Ite, args, ..
            } => {
                let (Some(t), Some(e)) = (args.get(1), args.get(2)) else {
                    return nid;
                };
                let is_const = |n| matches!(node_of(file, n), Some(Node::Const { .. }));
                match (is_const(t.nid()), is_const(e.nid())) {
                    (false, true) => nid = t.nid(),
                    (true, false) => nid = e.nid(),
                    _ => return nid,
                }
            }
            _ => return nid,
        }
    }
    nid
}

/// mununu#506 Tier 1 — the state + input leaves an expression depends on.
///
/// Generalises the address analysis from "*is this a bare register*" to "*what can
/// make this value change*", which is what the rule actually needs. Covers
/// `mem[base + 1]`, `mem[{tag, a_q}]`, `mem[a_q[hi:lo]]`, `mem[a_q ^ mask]` — the
/// shape class, not a list of cases. Mirrors `dep_graph::cone_leaf_nids`, but
/// rooted at a NID rather than at a symbol.
fn expr_leaves(
    file: &crate::adapter::btor2::ast::Btor2File,
    root: i64,
) -> (std::collections::HashSet<i64>, bool) {
    use crate::adapter::btor2::ast::Node;
    let mut states = std::collections::HashSet::new();
    let mut has_input = false;
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![root];
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        match node_of(file, nid) {
            Some(Node::State { .. }) => {
                states.insert(nid);
            }
            Some(Node::Input { .. }) => has_input = true,
            Some(Node::Op { args, .. }) => {
                for a in args {
                    work.push(a.nid());
                }
            }
            Some(Node::Output { signal, .. }) => work.push(signal.nid()),
            _ => {}
        }
    }
    (states, has_input)
}

/// Tier 2 (mununu#506) — the SEMANTIC tracking check.
///
/// Tier 1 recognises a tracking register by STRUCTURAL equality of the address
/// expression. That is right whenever yosys `opt`'s CSE has merged the design's two
/// occurrences of `a_q + 1` into one node — usually, but not guaranteed. When it
/// misses, the rule reports a design that DOES record the correspondence: a **false
/// positive on correct RTL**, the direction that matters most here (strictly worse
/// than the under-firing the #506 fix removed).
///
/// So before emitting, ask the solver whether ANY register's next value is
/// *provably* equal to the address expression: `next(t) != addr` UNSAT ⇒ equal.
///
/// **Runs only on the reporting path.** A clean design never reaches it, so
/// `sv lint`'s "no model checking, ~0.1 s" profile is unchanged on the common path.
/// And it can only WITHDRAW a finding, never create one: an encode failure, an
/// unsupported operator, a width mismatch or a solver `Unknown` all leave the
/// structural verdict standing — the solver stays on the sound side of the decision.
fn smt_confirms_tracking(
    file: &crate::adapter::btor2::ast::Btor2File,
    addr: i64,
    data_state: i64,
) -> bool {
    use crate::adapter::btor2::ast::Node;
    let cfg = z3::Config::new();
    z3::with_z3_config(&cfg, || -> bool {
        let Ok(view) = crate::adapter::btor2::kmts_lift::encode_design_for_lift(file) else {
            return false; // cannot encode ⇒ cannot withdraw
        };
        let Some(addr_bv) = view.curr_signal(addr) else {
            return false;
        };
        // Width from the BV itself: `width_of` only covers DECLARED signals, and an
        // address expression is usually a combinational node with no entry — using it
        // here silently skipped every candidate.
        let addr_w = addr_bv.get_size();
        for line in &file.lines {
            if !matches!(line.node, Node::State { .. }) || line.nid == data_state {
                continue;
            }
            // Compare the EXPRESSION the register will latch against the address
            // expression, both evaluated in the SAME step. `next_state()` is the
            // next-step VARIABLE — unconstrained unless the transition relation is
            // asserted, so `t' != addr` is trivially Sat and nothing is ever
            // withdrawn.
            let Some(next_val) =
                crate::adapter::btor2::parser::find_next_value_operand(file, line.nid)
            else {
                continue;
            };
            let Some(next_bv) = view.curr_signal(next_val.nid()) else {
                continue;
            };
            if next_bv.get_size() != addr_w {
                continue; // different widths cannot hold the same value (and z3 would
                // reject the equality as a sort error)
            }
            let solver = z3::Solver::new();
            solver.assert(next_bv.eq(addr_bv).not());
            if matches!(solver.check(), z3::SatResult::Unsat) {
                return true; // `next(t) == addr` is valid — the correspondence IS recorded
            }
        }
        false
    })
}

/// mununu#1171 — what the moving-address rule does not read, said in every finding of it: the
/// rule looks for a register that tracks the address, not at how the data is consumed. A
/// registered-output FIFO whose valid bit covers the cycle after the head moves is correct and
/// is still reported.
pub const VALID_GATED_READ_EXCEPTION: &str = "The rule does not read how the data is consumed. \
    Known exception: when a valid bit is low in every cycle after the address moves and the \
    data is read only under that valid bit (a valid-gated FIFO head), the data is never \
    consumed stale and this finding does not apply. The rule cannot check that (a mununu \
    limitation, nothing to change in the design): waive the finding for that signal.";

/// mununu#496 — flag a **registered array read whose address register can change
/// in the same cycle its data is consumed**, with nothing recording which address
/// the current data corresponds to.
///
/// The shape, in RTL:
///
/// ```systemverilog
/// always_ff @(posedge clk) begin
///     if (advance) a_q <= a_q + 1;   // the address register moves
///     q <= mem[a_q];                 // registered read against it
/// end
/// ```
///
/// `q` holds the word at the address `a_q` held *last* cycle, but a consumer
/// reading `q` alongside the live `a_q` sees a pair that never coexisted. the consumer
/// hit this twice in the same block — the second time with a prose rule against
/// it in force — shipping a 2 KB sprite bank shifted by one halfword. Prose did
/// not prevent the recurrence; this check is the structural refusal.
///
/// In BTOR2 the fault is three facts about one `next`:
///
/// ```text
/// 8  state 7 a_q          the address register
/// 11 read 4 10 8          read(mem, a_q)
/// 12 next 4 5 11          q <= read(...)        <- registered array read
/// 17 next 7 8 16          a_q <= (moving)       <- and the address moves
/// ```
///
/// **The satisfying form** registers the address alongside the data, so some
/// register captures `a_q` in the very cycle the read is issued:
///
/// ```text
/// 11 next 4 5 10          a_d <= a_q            <- the tracking signal
/// ```
///
/// So the check is: a registered read whose address is a *mutable* register and
/// for which **no** register's `next` is that address register. Like the existing
/// lift-form checks, it is satisfiable by writing the supported form — here, by
/// naming the tracking signal. Purely structural: no bit-blast, no properties, no
/// environment.
fn lint_registered_array_read_moving_address(btor2: &str) -> Result<Vec<SvLintFinding>, String> {
    use crate::adapter::btor2::ast::{Node, Op};

    let file = parser::parse(btor2).map_err(|e| format!("BTOR2 parse: {e}"))?;

    // `next` edges, indexed by the state they drive, plus the set of state nids
    // that some OTHER register captures verbatim (`t <= a`) — the tracking
    // signals that satisfy the rule.
    let mut next_of: std::collections::HashMap<i64, Option<i64>> = std::collections::HashMap::new();
    let mut tracked: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut tracked_values: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for line in &file.lines {
        if let Node::Next { state, value, .. } = &line.node {
            // mununu#506: resolve the next-value through the same identity-preserving
            // wrappers as the address. BOTH sides must resolve, or the rule breaks in
            // the WORSE direction — `a_d <= a_q` lifts to
            // `next(a_d) = ite(rst, <alias of a_q>, 0)`, so a resolver applied only to
            // the address would stop recognising the SATISFYING form and start firing
            // on exactly the designs that already do the right thing.
            let resolved = resolve_to_state_register(&file, value.nid());
            next_of.insert(*state, resolved);
            // Tier 1 (mununu#506): also index each register's next value by its
            // CANONICAL VALUE, so a register that captures a whole address
            // EXPRESSION (`a_d <= a_q + 1`) counts as tracking it — not only one
            // that captures a bare register. Post-`opt` CSE means the design's two
            // occurrences of `a_q + 1` share a node, so nid equality is the right
            // structural test; Tier 2 replaces it with an SMT validity query for
            // the cases CSE misses.
            tracked_values.insert(canonical_value_nid(&file, value.nid()));
            // `t <= a` where `a` is a DIFFERENT register: `t` records which `a` the
            // current cycle used. A register's own hold (`a <= a`) is not tracking.
            if let Some(src) = resolved
                && src != *state
            {
                tracked.insert(src);
            }
        }
    }

    // A state's display name: its own symbol, else a `uext … 0 NAME` alias, else
    // an `output` that names it. Mirrors how the partial-write lint recovers names.
    let name_of = |nid: i64| -> Option<String> {
        if let Some(Node::State {
            symbol: Some(s), ..
        }) = node_of(&file, nid)
        {
            return Some(s.clone());
        }
        for line in &file.lines {
            match &line.node {
                Node::Output {
                    signal,
                    symbol: Some(s),
                } if signal.nid() == nid => {
                    return Some(s.clone());
                }
                // mununu#506: the alias carrying the name usually sits over the RESET
                // MUX, not the raw state (`12 uext 8 11 0 a_q`, where nid 11 is
                // `ite(rst_n, state, 0)`). Match on the alias operand RESOLVED to its
                // register, else the finding degrades to `<nid 10>` and loses the name
                // that makes it actionable.
                Node::Op {
                    symbol: Some(s),
                    args,
                    ..
                } if args.first().map(|a| a.nid()).is_some_and(|n| {
                    n == nid || resolve_to_state_register(&file, n) == Some(nid)
                }) =>
                {
                    return Some(s.clone());
                }
                _ => {}
            }
        }
        None
    };

    let mut findings = Vec::new();
    for line in &file.lines {
        let Node::Next { state, value, .. } = &line.node else {
            continue;
        };
        // Is this register's next value an array read?
        let Some(Node::Op {
            op: Op::Read, args, ..
        }) = node_of(&file, value.nid())
        else {
            continue;
        };
        // `read <sort> <array> <index>` — the address is the second operand.
        let Some(addr) = args.get(1).map(|a| a.nid()) else {
            continue;
        };
        // Tier 1 (mununu#506): analyse the address's CONE rather than demanding a
        // bare register. The question the rule needs answered is "what can make this
        // value change", which generalises over the whole shape class —
        // `mem[base + 1]`, `mem[{tag, a_q}]`, `mem[a_q[hi:lo]]`, `mem[a_q ^ mask]` —
        // instead of a list of special cases.
        let (cone_states, cone_has_input) = expr_leaves(&file, addr);

        // A register in the cone MOVES when its next value does not resolve back to
        // itself. `a <= a` lifts to `next(a) = ite(rst, <alias of a>, RESET)`, so
        // resolving is what distinguishes a genuine hold from the reset mux.
        let moving: Vec<i64> = cone_states
            .iter()
            .copied()
            .filter(|st| match next_of.get(st) {
                // SOUNDNESS: a BTOR2 `state` with NO `next` is HAVOC — the format
                // leaves it unconstrained at every step (the same reading as the
                // mununu#498 fix, and as `array_prophecy`'s registerized-index
                // guard). It therefore moves MAXIMALLY, not "not at all".
                None => true,
                Some(Some(src)) => *src != *st, // resolves to itself ⇒ genuinely held
                Some(None) => true,             // real logic ⇒ it moves
            })
            .collect();

        // SCOPE: the fault needs a moving REGISTER to mis-pair with. An address
        // driven only by inputs (`sprite_bank`'s `addr` port — how every block-RAM
        // wrapper is written) is the CALLER's obligation, not this module's, and
        // flagging it would fire on every memory wrapper in a design. Inputs alone
        // are therefore out of scope; inputs ALONGSIDE a moving register still flag,
        // because the register half can mis-pair.
        if moving.is_empty() {
            let _ = cone_has_input;
            continue;
        }

        // Satisfied when some register captures the address in the same cycle —
        // either the whole EXPRESSION (Tier 1: `a_d <= a_q + 1`) or, for a bare
        // register address, the register itself.
        let addr_value = canonical_value_nid(&file, addr);
        if tracked_values.contains(&addr_value) || moving.iter().all(|st| tracked.contains(st)) {
            continue;
        }
        // Tier 2 — the structural check says "report". Ask the solver whether some
        // register nevertheless records this exact address, and withdraw if it does.
        // Only reached when a finding is about to be emitted, so a clean design never
        // pays for it (see `smt_confirms_tracking`).
        if smt_confirms_tracking(&file, addr, *state) {
            continue;
        }
        // Report the moving register deterministically (lowest nid) — for a bare
        // address this is the register itself, unchanged from before.
        let addr = *moving.iter().min().expect("non-empty");

        let data = name_of(*state).unwrap_or_else(|| format!("<nid {state}>"));
        let address = name_of(addr).unwrap_or_else(|| format!("<nid {addr}>"));
        findings.push(SvLintFinding {
            signal: data.clone(),
            kind: SvLintSignalKind::Register,
            rule: SvLintRule::RegisteredArrayReadMovingAddress,
            detail: format!(
                "`{data}` is a registered array read addressed by `{address}`, which can change \
                 in the same cycle `{data}` is consumed, and no register captures `{address}` \
                 alongside it — so `{data}` and the live `{address}` are a pair that never \
                 coexisted. Register the address alongside the data — add a register that \
                 captures `{address}` in the same cycle as the read — and consume that instead \
                 of the live `{address}`. {VALID_GATED_READ_EXCEPTION}"
            ),
        });
    }

    findings.sort_by(|a, b| a.signal.cmp(&b.signal));
    findings.dedup_by(|a, b| a.signal == b.signal);
    Ok(findings)
}

/// Borrow the `Node` at `nid`, if the file declares it.
fn node_of(
    file: &crate::adapter::btor2::ast::Btor2File,
    nid: i64,
) -> Option<&crate::adapter::btor2::ast::Node> {
    file.lookup(nid).map(|l| &l.node)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mununu#1328 — a lint that detects a LIFT defect keys on an anonymous `input` (a net the
    /// lift left undriven), never on the lift's named `mununu_x_*` cells, which are the only lines
    /// the unobservable-cell pass rewrites. So the pass cannot cost it a finding: the findings on
    /// a model are the same before and after the rewrite, here with a signal that reaches an
    /// anonymous input beside a dead free cell the pass removes.
    #[test]
    fn x1328_the_undriven_write_lint_reads_the_same_findings_through_the_pass() {
        let raw = "1 sort bitvec 1\n2 input 1\n3 state 1 mununu_x_0\n4 one 1\n\
                   5 ite 1 4 2 3 o\n6 output 5 y\n";
        let (after, tally) = crate::adapter::btor2::dead_free_cells::remove_unobservable(raw);
        let tally = tally.expect("one free cell");
        assert_eq!(
            (tally.removed, tally.kept),
            (1, 0),
            "the dead cell is removed"
        );
        let before = lint_undriven_partial_writes(raw).expect("the raw model lints");
        let through = lint_undriven_partial_writes(&after).expect("the rewritten model lints");
        assert!(!before.is_empty(), "`o` reaches the anonymous input");
        assert_eq!(before, through, "the pass changes no finding");
    }

    fn lift_of(source: &str) -> SvLift {
        SvLift {
            source: source.to_string(),
            additional_sources: Vec::new(),
            top: None,
            include_dirs: Vec::new(),
            merge_clock_domains: false,
            ..Default::default()
        }
    }

    // The atom guards fire BEFORE the toolchain-gated lift, so they are testable in
    // make-ci (no sv2v / Yosys needed).
    #[test]
    fn liveness_rejects_malformed_atom_before_lift() {
        let e = sv_verify_liveness(&lift_of("module m; endmodule"), "x == y", "st == 1");
        assert!(
            e.is_err(),
            "a relational request atom must be rejected pre-lift"
        );
    }

    #[test]
    fn recoverability_rejects_malformed_target_before_lift() {
        let e = sv_verify_recoverability(&lift_of("module m; endmodule"), "not an atom !!");
        assert!(e.is_err(), "a malformed target must be rejected pre-lift");
    }

    // mununu#496 lint core — the yosys-slang lift (Yosys 0.60+70, slang plugin, in
    // the pinned `mununu-sva` image) of a registered array read, captured verbatim
    // so the regression runs in make-ci without slang.
    //
    //     always_ff @(posedge clk) begin
    //         if (advance) a_q <= a_q + 8'd1;   // the address register moves
    //         q <= mem[a_q];                    // registered read against it
    //     end
    //
    // `12 next 4 5 11` is the registered read (`11 read 4 10 8` = mem[a_q]) and
    // `17 next 7 8 16` is `a_q` moving. Nothing captures `a_q` alongside `q`, so
    // `q` and the live `a_q` are a pair that never coexisted.
    const SLANG_REGISTERED_READ_MOVING_ADDR: &str = r#"1 sort bitvec 1
2 input 1 advance
3 input 1 clk
4 sort bitvec 16
5 state 4
6 output 5 q
7 sort bitvec 8
8 state 7 a_q
9 sort array 7 4
10 state 9 mem
11 read 4 10 8
12 next 4 5 11
13 const 1 1
14 uext 7 13 7
15 add 7 8 14
16 ite 7 2 15 8
17 next 7 8 16
18 next 9 10 10 mem
"#;

    // The SATISFYING form, same lift path: the address is registered ALONGSIDE the
    // data (`a_d <= a_q`, nid `11 next 4 5 10`), so a consumer can tell which
    // address the current `q` corresponds to. Same read, same moving address — the
    // only difference is the tracking register, which is exactly what the rule asks
    // for. This is the contrast twin: a check that flags this too is useless.
    const SLANG_REGISTERED_READ_TRACKED: &str = r#"1 sort bitvec 1
2 input 1 advance
3 input 1 clk
4 sort bitvec 8
5 state 4
6 output 5 a_d
7 sort bitvec 16
8 state 7
9 output 8 q
10 state 4 a_q
11 next 4 5 10
12 sort array 4 7
13 state 12 mem
14 read 7 13 10
15 next 7 8 14
16 const 1 1
17 uext 4 16 7
18 add 4 10 17
19 ite 4 2 18 10
20 next 4 10 19
21 next 12 13 13 mem
"#;

    // mununu#506 — the SAME design as `SLANG_REGISTERED_READ_MOVING_ADDR`, except
    // `a_q` has a reset. That one change was enough to make the shipped rule blind:
    // `async2sync` lifts the async reset into a mux, so the read indexes the MUX
    // (`11 ite 8 4 10 9`) rather than the bare state (`10 state 8`), and requiring a
    // bare `state` meant the rule fired only on registers with NO reset — close to
    // none in real RTL. Captured from the real slang lift.
    const SLANG_RESET_GATED_MOVING_ADDR: &str = r#"1 sort bitvec 1
2 input 1 advance
3 input 1 clk
4 input 1 rst_n
5 sort bitvec 16
6 state 5
7 output 6 q
8 sort bitvec 8
9 const 8 00000000
10 state 8
11 ite 8 4 10 9
12 uext 8 11 0 a_q
13 sort array 8 5
14 state 13 mem
15 read 5 14 11
16 next 5 6 15
17 const 1 1
18 uext 8 17 7
19 add 8 11 18
20 ite 8 2 19 11
21 ite 8 4 20 9
22 next 8 10 21
23 next 13 14 14 mem
"#;

    // The reset-bearing SATISFYING twin: `a_d <= a_q` alongside the read. This is
    // the false-positive guard for the #506 fix — the tracking `next` is itself
    // wrapped in a reset mux (`16 ite 5 4 14 6` → `17 next 5 7 16`), so a resolver
    // applied only to the ADDRESS side would stop recognising this form and start
    // firing on exactly the designs that already do the right thing. Worse than the
    // original silence, hence a first-class regression.
    const SLANG_RESET_GATED_TRACKED: &str = r#"1 sort bitvec 1
2 input 1 advance
3 input 1 clk
4 input 1 rst_n
5 sort bitvec 8
6 const 5 00000000
7 state 5
8 ite 5 4 7 6
9 output 8 a_d
10 sort bitvec 16
11 state 10
12 output 11 q
13 state 5
14 ite 5 4 13 6
15 uext 5 14 0 a_q
16 ite 5 4 14 6
17 next 5 7 16
18 sort array 5 10
19 state 18 mem
20 read 10 19 14
21 next 10 11 20
22 const 1 1
23 uext 5 22 7
24 add 5 14 23
25 ite 5 2 24 14
26 ite 5 4 25 6
27 next 5 13 26
28 next 18 19 19 mem
"#;

    #[test]
    fn flags_a_reset_gated_address_register_through_the_mux_alias() {
        let f =
            lint_registered_array_read_moving_address(SLANG_RESET_GATED_MOVING_ADDR).expect("lint");
        assert_eq!(
            f.len(),
            1,
            "a reset on the address register must not hide the fault (mununu#506): {f:?}"
        );
        assert_eq!(f[0].signal, "q");
        assert!(
            f[0].detail.contains("a_q"),
            "the address register's NAME lives on the uext alias of the reset mux and \
             must still be recovered: {}",
            f[0].detail
        );
    }

    #[test]
    fn a_reset_gated_tracking_register_still_satisfies_the_rule() {
        let f = lint_registered_array_read_moving_address(SLANG_RESET_GATED_TRACKED).expect("lint");
        assert!(
            f.is_empty(),
            "the tracking register is recognised THROUGH its own reset mux; flagging this \
             would be a false positive on correctly-written RTL — strictly worse than the \
             under-firing the #506 fix removes. Got {f:?}"
        );
    }

    /// Tier 1 (mununu#506) — an ARITHMETIC address is now in scope. `mem[a_q + 1]`
    /// can mis-pair exactly as `mem[a_q]` can; what matters is whether anything in
    /// the address's cone MOVES, not whether the address is a bare register.
    /// (This test previously asserted the opposite — it encoded the limitation the
    /// cone analysis removes.)
    #[test]
    fn an_arithmetic_address_is_in_scope_when_its_cone_moves() {
        // nid 19 is `add 8 11 18` — `a_q + 1`. Read at that instead of at `a_q`.
        let arith = SLANG_RESET_GATED_MOVING_ADDR.replace("15 read 5 14 11", "15 read 5 14 19");
        let f = lint_registered_array_read_moving_address(&arith).expect("lint");
        assert_eq!(
            f.len(),
            1,
            "`mem[a_q + 1]` mis-pairs exactly as `mem[a_q]` does; the cone contains a \
             moving register: {f:?}"
        );
        assert!(
            f[0].detail.contains("a_q"),
            "the moving register in the cone must still be named: {}",
            f[0].detail
        );
    }

    /// Tier 2 (mununu#506) — the tracking register holds a STRUCTURALLY DIFFERENT
    /// but SEMANTICALLY EQUAL address, so Tier 1's nid comparison misses it and only
    /// the solver can withdraw the finding.
    ///
    /// The read indexes `add(a_q, 1)`; the tracking register captures `add(1, a_q)`
    /// — a distinct node that CSE did not merge (operand order differs), computing
    /// the same value. Flagging this would be a false positive on correct RTL, which
    /// is exactly what Tier 2 exists to prevent.
    #[test]
    fn smt_withdraws_a_finding_when_tracking_is_semantically_equal_but_not_structural() {
        // 19 = add(11, 18) = a_q + 1  (the read index)
        // 24 = add(18, 11) = 1 + a_q  (same value, different node)
        // 25/26: `a_d` whose next value is node 24.
        let tracked = SLANG_RESET_GATED_MOVING_ADDR
            .replace("15 read 5 14 11", "15 read 5 14 19")
            .replace(
                "23 next 13 14 14 mem\n",
                "23 next 13 14 14 mem\n24 add 8 18 11\n25 state 8 a_d\n26 next 8 25 24\n",
            );

        // Sanity: Tier 1 alone cannot see it — the two nodes are not the same nid.
        let a = canonical_value_nid(&parser::parse(&tracked).expect("parse"), 19);
        let b = canonical_value_nid(&parser::parse(&tracked).expect("parse"), 24);
        assert_ne!(
            a, b,
            "the fixture must be structurally distinct, else it tests nothing"
        );

        let f = lint_registered_array_read_moving_address(&tracked).expect("lint");
        assert!(
            f.is_empty(),
            "`a_d <= 1 + a_q` records the same address the read uses; the solver must \
             withdraw the finding even though the expressions are structurally \
             different: {f:?}"
        );
    }

    /// The false-positive guard for Tier 1, and the one that governs the design: a
    /// register capturing the whole address EXPRESSION satisfies the rule just as a
    /// register capturing a bare address does. Widening what counts as a moving
    /// address without widening what counts as tracking it would fire on correct
    /// code — strictly worse than the under-firing it replaces.
    #[test]
    fn a_register_capturing_the_whole_address_expression_satisfies_the_rule() {
        // Add `a_d` whose next value IS `a_q + 1` (nid 19) — the same node the read
        // indexes, which is what post-`opt` CSE produces for a design that registers
        // the address it reads at.
        let tracked = SLANG_RESET_GATED_MOVING_ADDR
            .replace("15 read 5 14 11", "15 read 5 14 19")
            .replace(
                "23 next 13 14 14 mem\n",
                "23 next 13 14 14 mem\n24 state 8 a_d\n25 next 8 24 19\n",
            );
        let f = lint_registered_array_read_moving_address(&tracked).expect("lint");
        assert!(
            f.is_empty(),
            "`a_d <= a_q + 1` alongside `q <= mem[a_q + 1]` records the correspondence; \
             flagging it would be a false positive on correct RTL: {f:?}"
        );
    }

    /// mununu#1171 — the finding says what the rule does not read (how the data is consumed)
    /// and names the one form where it does not apply, so a consumer waives a valid-gated head
    /// on the tool's word. The exception names no flag: `sv lint` has none to waive a finding.
    #[test]
    fn x1171_the_moving_address_finding_names_the_valid_gated_exception() {
        let f = lint_registered_array_read_moving_address(SLANG_REGISTERED_READ_MOVING_ADDR)
            .expect("lint");
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].detail.ends_with(VALID_GATED_READ_EXCEPTION),
            "{}",
            f[0].detail
        );
        assert!(VALID_GATED_READ_EXCEPTION.contains("a mununu limitation"));
        assert!(!VALID_GATED_READ_EXCEPTION.contains("--"));
    }

    #[test]
    fn flags_registered_array_read_against_a_moving_address() {
        let f = lint_registered_array_read_moving_address(SLANG_REGISTERED_READ_MOVING_ADDR)
            .expect("lint");
        assert_eq!(f.len(), 1, "expected exactly one finding, got {f:?}");
        assert_eq!(f[0].signal, "q");
        assert_eq!(f[0].rule, SvLintRule::RegisteredArrayReadMovingAddress);
        assert!(
            f[0].detail.contains("a_q"),
            "the finding must name the address register: {}",
            f[0].detail
        );
    }

    #[test]
    fn registering_the_address_alongside_the_data_satisfies_the_rule() {
        let f =
            lint_registered_array_read_moving_address(SLANG_REGISTERED_READ_TRACKED).expect("lint");
        assert!(
            f.is_empty(),
            "the tracked form must NOT be flagged — the rule is satisfiable by naming \
             the tracking signal; got {f:?}"
        );
    }

    /// SOUNDNESS — a BTOR2 `state` with NO `next` is HAVOC, not held. The format
    /// leaves it unconstrained at every step (the mununu#498 reading, and the same
    /// rule `array_prophecy` applies to a registerized index), so such an address
    /// moves MAXIMALLY and must be flagged.
    ///
    /// This is the direction that is easy to get backwards: "no next-state function"
    /// reads like "never changes", and treating it that way silently drops the
    /// worst case.
    #[test]
    fn a_havoc_address_register_with_no_next_is_flagged() {
        // Drop `a_q`'s `next` line entirely — it becomes a free variable.
        let havoc = SLANG_REGISTERED_READ_MOVING_ADDR.replace("17 next 7 8 16\n", "");
        let f = lint_registered_array_read_moving_address(&havoc).expect("lint");
        assert_eq!(
            f.len(),
            1,
            "a state with no `next` is havoc every cycle, so the read can never be \
             paired with it; treating no-next as 'held' would drop the worst case: {f:?}"
        );
    }

    #[test]
    fn a_held_address_register_is_not_flagged() {
        // Same registered read, but `a_q` never changes (`next` is itself), so `q`
        // and the live `a_q` can never disagree. No finding.
        let held = SLANG_REGISTERED_READ_MOVING_ADDR.replace("17 next 7 8 16", "17 next 7 8 8");
        let f = lint_registered_array_read_moving_address(&held).expect("lint");
        assert!(
            f.is_empty(),
            "a register whose address is held constant cannot be mis-paired; got {f:?}"
        );
    }

    #[test]
    fn the_partial_write_rule_is_unaffected_by_the_array_read_rule() {
        // The two checks are independent: neither fixture trips the other rule.
        let a = lint_undriven_partial_writes(SLANG_REGISTERED_READ_MOVING_ADDR).expect("lint");
        assert!(
            a.is_empty(),
            "array-read fixture must not trip partsel: {a:?}"
        );
        let b = lint_registered_array_read_moving_address(SLANG_PARTSEL_LIFT).expect("lint");
        assert!(
            b.is_empty(),
            "partsel fixture must not trip array-read: {b:?}"
        );
    }

    // mununu#469 lint core — the yosys-slang lift of a plain-vector partial
    // register assignment (`a_q[11:8] <= val`), captured verbatim so the
    // regression runs in make-ci without slang. `a_q`'s unwritten bits are free
    // `input`s (nid 17, 21) mixed into the `concat` its name aliases; `o_partsel`
    // reads them. `b_q`/`c_q`/`d_q` (and their outputs) reach only the *named*
    // `val` input — faithful, never flagged. `sv lint` reports exactly the pair
    // the verifier would refuse: `a_q` (register) + `o_partsel` (output).
    const SLANG_PARTSEL_LIFT: &str = r#"1 sort bitvec 1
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
    fn lint_reports_only_the_undriven_partial_write_signals() {
        let findings =
            lint_undriven_partial_writes(SLANG_PARTSEL_LIFT).expect("lint parses the BTOR2");
        let names: Vec<&str> = findings.iter().map(|f| f.signal.as_str()).collect();
        // Exactly the register whose unwritten bits are free inputs, plus the one
        // output that reads it — deterministic, sorted, deduplicated.
        assert_eq!(
            names,
            vec!["a_q", "o_partsel"],
            "lint must flag the undriven partial-write register + its output, and \
             NOTHING faithful (b_q/c_q/d_q reach only the named `val`)"
        );
        assert_eq!(
            findings[0].kind,
            SvLintSignalKind::Register,
            "a_q is a register"
        );
        assert_eq!(
            findings[1].kind,
            SvLintSignalKind::Output,
            "o_partsel is an output"
        );
    }

    #[test]
    fn lint_is_clean_when_every_register_is_faithful() {
        // A fully-driven single register: no free inputs, no findings.
        const FAITHFUL: &str = "1 sort bitvec 1
2 input 1 d
3 state 1 q
4 next 1 3 2
5 zero 1
6 init 1 3 5
";
        let findings = lint_undriven_partial_writes(FAITHFUL).expect("lint parses");
        assert!(
            findings.is_empty(),
            "a faithful register driven by a named input must not be flagged; got {findings:?}"
        );
    }

    #[test]
    fn lint_rejects_malformed_btor2() {
        assert!(
            lint_undriven_partial_writes("not btor2 at all").is_err(),
            "a malformed BTOR2 body must surface a parse error, not an empty pass"
        );
    }

    /// mununu#475 item 1 — a function argument's `<function>.<arg>` mangled
    /// name (e.g. the consumer's `ctrl_code.c`, `ones8.v` in `tmds_encoder.sv`)
    /// emits as an `Op` node whose cone reaches a function-scope anonymous
    /// input; the raw `signal_reaches_anonymous_input` check would
    /// false-positive it as a partial-write register. The `.` heuristic
    /// filters these out. Fixture: two Op-symbol nodes — one dotted (a
    /// function-arg alias, must NOT be flagged) and one plain (a legitimate
    /// partsel alias, MUST be flagged).
    /// mununu#506/#507 — a FLATTENED HIERARCHY symbol is dotted too, and must NOT
    /// be swept up by the function-argument filter.
    ///
    /// This is why `sv lint` reported zero findings on the consumer's integrator while
    /// `verify-auto` refused a property on the same file: every hierarchical alias
    /// is `u_inst.sig`, so the blanket dotted-skip suppressed the whole design. They
    /// were not disagreeing — the lint was not looking.
    ///
    /// The discriminator is that a function has no registers: `u_inst` prefixes a
    /// `state`, so it is an instance scope; `ones8` does not, so it is a function.
    #[test]
    fn lint_does_not_skip_flattened_hierarchy_symbols() {
        const HIER_LIFT: &str = r#"1 sort bitvec 1
2 input 1
3 state 1 u_inst.r
4 and 1 2 3 u_inst.a_q
5 output 4 u_inst.a_q_out
6 and 1 2 2 ones8.v
7 output 6 ones8_out
"#;
        let findings = lint_undriven_partial_writes(HIER_LIFT).expect("lint parses the BTOR2");
        let names: Vec<&str> = findings.iter().map(|f| f.signal.as_str()).collect();
        assert!(
            names.contains(&"u_inst.a_q"),
            "a hierarchical alias must be visible — `u_inst` prefixes a `state`, so it \
             names an INSTANCE, not a function scope: {findings:?}"
        );
        assert!(
            !names.contains(&"ones8.v"),
            "the function-arg case stays suppressed — nothing under `ones8.` is a \
             `state` (mununu#475 item 1): {findings:?}"
        );
    }

    #[test]
    fn lint_skips_function_arg_dotted_op_symbols() {
        // - Anonymous input (nid 2) — the "havoc" that both Op signals read.
        // - `a_q` (nid 3, Op with plain symbol, reads the anonymous input via
        //   nid 4) — a legitimate partsel-alias shape → MUST be flagged.
        // - `ones8.v` (nid 5, Op with dotted symbol, same shape) — the
        //   function-arg case that used to false-positive → MUST NOT be flagged.
        const FN_ARG_LIFT: &str = r#"1 sort bitvec 1
2 input 1
3 and 1 2 2 a_q
4 output 3 a_q_out
5 and 1 2 2 ones8.v
6 output 5 ones8_out
"#;
        let findings = lint_undriven_partial_writes(FN_ARG_LIFT).expect("lint parses the BTOR2");
        let names: Vec<&str> = findings.iter().map(|f| f.signal.as_str()).collect();
        assert!(
            names.contains(&"a_q"),
            "the plain partsel-alias `a_q` must still be flagged: {findings:?}"
        );
        assert!(
            !names.contains(&"ones8.v"),
            "the function-arg `ones8.v` must NOT be flagged (mununu#475 item 1): {findings:?}"
        );
    }

    /// mununu#1384 — through the lift: a register that takes the word a 256-word memory holds
    /// at a free address. The exact engine does not carry the memory, so the cube ladder
    /// answers, and on a target that is not an equality it answers `unknown`. The attribution
    /// says where it stopped, with and without `--refine`.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1384_an_unknown_of_sv_verify_recoverability_says_where_the_ladder_stopped() {
        use crate::adapter::recoverability::{LadderStop, RecoverabilityEngine};
        let lift = lift_of(
            "module mem_read (input logic clk, input logic we, input logic [7:0] wa,\n\
             \x20                input logic [7:0] ra, input logic [31:0] d);\n\
             \x20 logic [31:0] mem [0:255];\n  logic [31:0] st = 32'd0;\n\
             \x20 always_ff @(posedge clk) begin\n\
             \x20   if (we) mem[wa] <= d;\n    st <= mem[ra];\n  end\nendmodule\n",
        );
        let resets: [(String, u64); 0] = [];
        let (verdict, attribution, _) =
            sv_verify_recoverability_explained(&lift, "st != 0", &[], &[], &resets)
                .expect("the verb runs")
                .result;
        assert_eq!(verdict, PropertyVerdict::Unknown);
        assert_eq!(attribution.engine, RecoverabilityEngine::CubeLadder);
        assert_eq!(attribution.ladder_stop, Some(LadderStop::TargetNotEquality));
        let (verdict, _, attribution, _) = sv_verify_recoverability_refined_explained(
            &lift,
            "st != 0",
            &[],
            &[],
            false,
            &[],
            &resets,
        )
        .expect("the refined verb runs")
        .result;
        assert_eq!(verdict, PropertyVerdict::Unknown);
        assert_eq!(attribution.ladder_stop, Some(LadderStop::TargetNotEquality));
    }

    /// mununu#1410, the ruling of 2026-12-30 — the stuck-check pair through the lift, under
    /// every way the reset can be declared. `lnk_bug` has a `LOCK` state nothing leaves but the
    /// reset; `lnk_ok` returns to `IDLE` instead. The property is `AG EF (state == IDLE)`.
    ///
    /// | declaration | `lnk_bug` | `lnk_ok` | strict |
    /// |---|---|---|---|
    /// | none | `holds` (the reset escape) | `holds` | `unknown`, the reason names `--reset` |
    /// | `--reset rst_n=low` | `violated` | `holds` | the same as the outcome |
    /// | `--reset rst_n=high` (the wrong level) | `unknown`, `held-in-reset` | the same | `unknown` |
    /// | `--pin rst_n=0` | `unknown`, `held-in-reset` | the same | `unknown` |
    ///
    /// The run-level object is derived from the verdict and the notes the way the CLI and the
    /// route derive it from the report.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1410_the_stuck_check_pair_under_every_reset_declaration() {
        use crate::adapter::btor2::held_in_reset::HELD_IN_RESET;
        use crate::adapter::slang::verify_auto::parse_reset_declaration;
        use crate::run_verdict::{DeclaredInputs, RunVerdict, verb_for_cli};
        use PropertyVerdict::{Holds, Unknown, Violated};
        let design = |name: &str, on_abort: &str| {
            format!(
                "module {name} (input logic clk, input logic rst_n, input logic req,\n\
                 \x20            input logic ack, input logic abort, output logic idle);\n\
                 \x20 typedef enum logic [1:0] {{ IDLE, WAIT, DRAIN, LOCK }} state_t;\n\
                 \x20 state_t     state;\n  logic       phase;\n  logic [1:0] cnt;\n\
                 \x20 always_ff @(posedge clk or negedge rst_n) begin\n\
                 \x20   if (!rst_n) begin\n\
                 \x20     state <= IDLE; phase <= 1'b0; cnt <= 2'd0;\n\
                 \x20   end else begin\n\
                 \x20     phase <= ~phase;\n\
                 \x20     case (state)\n\
                 \x20       IDLE:  if (req) state <= WAIT;\n\
                 \x20       WAIT:  if (ack && phase) begin state <= DRAIN; cnt <= 2'd3; end\n\
                 \x20              else if (abort) state <= {on_abort};\n\
                 \x20       DRAIN: if (cnt == 2'd0) state <= IDLE; else cnt <= cnt - 2'd1;\n\
                 \x20       LOCK:  state <= LOCK;\n\
                 \x20       default: state <= IDLE;\n\
                 \x20     endcase\n    end\n  end\n\
                 \x20 assign idle = (state == IDLE);\nendmodule\n"
            )
        };
        let verb = verb_for_cli("sv verify-recoverability").expect("a verdict verb");
        // (the flags, `--reset` entries, pins, `lnk_bug`, `lnk_ok`, the note, strict of each)
        type Row<'a> = (
            &'a str,
            &'a [&'a str],
            &'a [(&'a str, u64)],
            PropertyVerdict,
            PropertyVerdict,
            bool,
            [&'a str; 2],
        );
        let rows: &[Row] = &[
            (
                "no reset",
                &[],
                &[],
                Holds,
                Holds,
                false,
                ["unknown", "unknown"],
            ),
            (
                "--reset rst_n=low",
                &["rst_n=low"],
                &[],
                Violated,
                Holds,
                false,
                ["violated", "holds"],
            ),
            (
                "--reset rst_n=high",
                &["rst_n=high"],
                &[],
                Unknown,
                Unknown,
                true,
                ["unknown", "unknown"],
            ),
            (
                "--pin rst_n=0",
                &[],
                &[("rst_n", 0)],
                Unknown,
                Unknown,
                true,
                ["unknown", "unknown"],
            ),
        ];
        for (name, on_abort, column) in [("lnk_bug", "LOCK", 0), ("lnk_ok", "IDLE", 1)] {
            let lift = lift_of(&design(name, on_abort));
            for (flags, reset_entries, pins, bug, ok, noted, strict) in rows {
                let at = format!("{name}, {flags}");
                let resets: Vec<(String, u64)> = reset_entries
                    .iter()
                    .map(|e| parse_reset_declaration(e).expect("a well-formed declaration"))
                    .collect();
                let pins: Vec<(String, u64)> =
                    pins.iter().map(|(n, v)| (n.to_string(), *v)).collect();
                let lifted =
                    sv_verify_recoverability_explained(&lift, "state == 0", &[], &pins, &resets)
                        .unwrap_or_else(|e| panic!("{at}: {e}"));
                let (verdict, _, applied) = &lifted.result;
                eprintln!("  {at}: {verdict:?}");
                assert_eq!(verdict, if column == 0 { bug } else { ok }, "{at}");
                let held: Vec<&VerificationNote> = lifted
                    .lift_notes
                    .iter()
                    .filter(|n| n.kind == HELD_IN_RESET)
                    .collect();
                assert_eq!(!held.is_empty(), *noted, "{at}: {:?}", lifted.lift_notes);
                // The run-level object, as the CLI and the route derive it from the report.
                let report = serde_json::json!({
                    "outcome": verdict.as_str(),
                    "pins": applied,
                    "lift_notes": lifted.lift_notes.iter().map(|n| serde_json::json!({
                        "kind": n.kind, "level": n.level.label(), "summary": n.summary,
                    })).collect::<Vec<_>>(),
                });
                let declared: Vec<String> = reset_entries.iter().map(|e| e.to_string()).collect();
                let pinned: Vec<String> = pins.iter().map(|(n, v)| format!("{n}={v}")).collect();
                let run =
                    RunVerdict::derive(&report, &DeclaredInputs::rtl(verb, &declared, &pinned));
                assert_eq!(run.outcome.as_str(), verdict.as_str(), "{at}");
                assert_eq!(run.strict_outcome.as_str(), strict[column], "{at}");
                if *noted {
                    let reason = run.reason.as_deref().unwrap_or_default();
                    assert!(
                        reason.starts_with("the run holds the design in reset")
                            && reason.contains("--reset rst_n=low|high"),
                        "{at}: {reason}"
                    );
                } else if run.strict_outcome != run.outcome {
                    let reason = run.strict_reason.as_deref().unwrap_or_default();
                    assert!(
                        reason.starts_with("no reset declared")
                            && reason.contains("--reset SIGNAL=low|high"),
                        "{at}: {reason}"
                    );
                }
            }
        }
    }

    /// mununu#1432 — the issue's design through `sv verify-recoverability`: the reset reaches
    /// the FSM through a two-flop synchroniser, and `LOCK` is a trap. Measured on the build of
    /// this change in an image with the SystemVerilog toolchain (the CLI, `--target "idle ==
    /// 1"`):
    ///
    /// | run | before | now |
    /// |---|---|---|
    /// | `--reset rst_n=high` (the wrong level) | `holds` | `unknown`, `held-in-reset` naming `cnt`, `phase`, `state` |
    /// | `--pin rst_n=0` | `holds` | `unknown`, `held-in-reset` |
    /// | `--reset rst_n=low` | `violated` | `violated` |
    /// | `--pin rst_n=1` | `violated` | `violated` |
    /// | no reset | `holds` (the reset escape; strict `unknown`) | the same |
    ///
    /// On `sv verify-auto` the wrong level was never a `holds` on this design: the registers
    /// behind the synchroniser start at any value, and `state != LOCK` is `violated` at the
    /// first cycle, with its `violated-from-free-start` note, at either level.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1432_a_wrong_level_behind_a_reset_synchroniser_is_unknown() {
        use crate::adapter::btor2::held_in_reset::HELD_IN_RESET;
        use PropertyVerdict::{Holds, Unknown, Violated};
        const A2: &str = "\
module a2 (input logic clk, input logic rst_n, input logic req, input logic ack,
           input logic abort, output logic idle);
    typedef enum logic [1:0] { IDLE, WAIT, DRAIN, LOCK } state_t;
    state_t state; logic phase; logic [1:0] cnt;
    logic s1, rst_s;
    always_ff @(posedge clk) begin s1 <= rst_n; rst_s <= s1; end
    always_ff @(posedge clk) begin
        if (!rst_s) begin state <= IDLE; phase <= 1'b0; cnt <= 2'd0; end
        else begin
            phase <= ~phase;
            case (state)
                IDLE:  if (req) state <= WAIT;
                WAIT:  if (ack && phase) begin state <= DRAIN; cnt <= 2'd3; end
                       else if (abort) state <= LOCK;
                DRAIN: if (cnt == 2'd0) state <= IDLE; else cnt <= cnt - 2'd1;
                LOCK:  state <= LOCK;
                default: state <= IDLE;
            endcase
        end
    end
    assign idle = (state == IDLE);
endmodule
";
        let lift = lift_of(A2);
        // (the flags, the declared resets as pins, the pins, the verdict, held in reset?)
        type Row<'a> = (
            &'a str,
            &'a [(&'a str, u64)],
            &'a [(&'a str, u64)],
            PropertyVerdict,
            bool,
        );
        let rows: &[Row] = &[
            ("--reset rst_n=high", &[("rst_n", 0)], &[], Unknown, true),
            ("--pin rst_n=0", &[], &[("rst_n", 0)], Unknown, true),
            ("--reset rst_n=low", &[("rst_n", 1)], &[], Violated, false),
            ("--pin rst_n=1", &[], &[("rst_n", 1)], Violated, false),
            ("no reset", &[], &[], Holds, false),
        ];
        for (flags, resets, pins, want, held) in rows {
            let own = |v: &[(&str, u64)]| -> Vec<(String, u64)> {
                v.iter().map(|(n, x)| (n.to_string(), *x)).collect()
            };
            let lifted = sv_verify_recoverability_explained(
                &lift,
                "idle == 1",
                &[],
                &own(pins),
                &own(resets),
            )
            .unwrap_or_else(|e| panic!("{flags}: {e}"));
            let (verdict, _, _) = &lifted.result;
            eprintln!("  {flags}: {verdict:?}");
            assert_eq!(verdict, want, "{flags}");
            let note = lifted.lift_notes.iter().find(|n| n.kind == HELD_IN_RESET);
            assert_eq!(note.is_some(), *held, "{flags}: {:?}", lifted.lift_notes);
            if let Some(note) = note {
                for register in ["cnt", "phase", "state"] {
                    assert!(note.summary.contains(register), "{flags}: {}", note.summary);
                }
            }
        }
    }

    // P2 industrial anchor — recoverability on REAL OpenTitan RTL. From every reachable
    // state the AES cipher-control FSM can return to CIPHER_CTRL_IDLE (= 6'b001001 = 9):
    // `AG EF (aes_cipher_ctrl_cs == 9)`, the branching νμ property SVA cannot express,
    // decides HOLDS end-to-end through the SV lift + the recoverability verb. NOTE: the
    // vendored design is the EXTRACTED control FSM (18 state bits — within the exact
    // engine's bit cap, so the exact engine decides it); the OVER-CAP cube +
    // smt-hyper-must scale path is proven separately by the wide-fixture differential
    // tests in `crate::adapter::recoverability` (an 80-bit design where the exact engine
    // abstains and the cube path decides both polarities).
    #[test]
    #[ignore = "requires sv2v + Yosys + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_opentitan_aes_cipher_ctrl_recoverability_holds() {
        use std::path::PathBuf;
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/verify/dc_opentitan_aes_cipher_control_fsm/source");
        let read = |n: &str| {
            std::fs::read_to_string(dir.join(n)).unwrap_or_else(|e| panic!("read {n}: {e}"))
        };
        let lift = SvLift {
            source: read("aes_cipher_control_fsm.sv"),
            additional_sources: vec![
                ("aes_pkg.sv".into(), read("aes_pkg.sv")),
                ("aes_reg_pkg.sv".into(), read("aes_reg_pkg.sv")),
                ("prim_util_pkg.sv".into(), read("prim_util_pkg.sv")),
                ("prim_assert.sv".into(), read("prim_assert.sv")),
            ],
            top: Some("aes_cipher_control_fsm".into()),
            include_dirs: Vec::new(),
            merge_clock_domains: false,
            ..Default::default()
        };
        let verdict = sv_verify_recoverability(&lift, "aes_cipher_ctrl_cs == 9")
            .expect("recoverability decides on the AES cipher-control FSM")
            .result;
        assert_eq!(
            verdict,
            PropertyVerdict::Holds,
            "AG EF idle must HOLD on the AES cipher-control FSM (every reachable state can \
             return to CIPHER_CTRL_IDLE); got {verdict:?}"
        );
    }

    // mununu#469 — the real slang lift of a plain-vector partial register
    // assignment, pinned as an AGREEMENT between the lint and the lift rather than
    // as a fixed lift shape, because the shape is the PLUGIN's, not ours:
    //   * yosys-slang in oss-cad-suite 2025-12-31 (yosys 0.60+70) split `a_q`'s
    //     unwritten bits into anonymous free `input`s → the lint must flag `a_q`;
    //   * yosys-slang in oss-cad-suite 2026-08-24 (yosys 0.68+120) lifts
    //     `a_q[11:8] <= val` faithfully — no anonymous inputs, `a_q` a plain state
    //     cell — so there is nothing to flag (measured 2026-09-18 when the image
    //     moved to that release).
    // The invariant: `a_q` is flagged EXACTLY WHEN the lift carries an anonymous
    // free input, and the fully-written `b_q` is never flagged. The structural
    // query itself is pinned against the captured old-plugin BTOR2
    // (`SLANG_PARTSEL_LIFT`, in make-ci without slang), so a plugin that stops
    // producing the shape does not silently retire the rule. Runs only in the
    // mununu-sva image.
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_sv_lint_flags_slang_partial_write_iff_the_lift_splits_it() {
        const SRC: &str = r#"module partsel_lint (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] val
);
  logic [15:0] a_q;  // only [11:8] written -> unwritten bits are free inputs (slang)
  logic [15:0] b_q;  // written in full -> faithful state cell
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      a_q <= '0;
      b_q <= '0;
    end else begin
      a_q[11:8] <= val;
      b_q       <= {12'b0, val};
    end
  end
endmodule
"#;
        let lift = SvLift {
            source: SRC.to_string(),
            additional_sources: Vec::new(),
            top: Some("partsel_lint".into()),
            include_dirs: Vec::new(),
            frontend: SvFrontend::Slang,
            merge_clock_domains: false,
            ..Default::default()
        };
        let btor2 = lift
            .lift_with_notes(LiftReader::Lint)
            .expect("the slang lift runs")
            .result;
        // An anonymous free input is an `input` line with no symbol — the design's
        // own ports (`clk`, `rst_n`, `val`) carry theirs.
        let anonymous_inputs = btor2
            .lines()
            .filter(|l| {
                let toks: Vec<&str> = l
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .collect();
                toks.len() == 3 && toks[1] == "input"
            })
            .count();
        let findings = lint_undriven_partial_writes(&btor2).expect("lint scans the lift");
        let names: Vec<&str> = findings.iter().map(|f| f.signal.as_str()).collect();
        eprintln!("slang lift: {anonymous_inputs} anonymous free input(s); lint flagged {names:?}");
        assert_eq!(
            names.contains(&"a_q"),
            anonymous_inputs > 0,
            "a_q must be flagged exactly when the lift split it into free inputs \
             ({anonymous_inputs} anonymous input(s)); got {names:?}"
        );
        assert!(
            !names.contains(&"b_q"),
            "the fully-written register b_q is faithful on every plugin and must NOT be \
             flagged; got {names:?}"
        );
    }

    /// mununu#496 end-to-end, through the REAL slang lift: the faulty form is
    /// flagged and its satisfying twin is not. The unit tests above pin the
    /// structural query against captured BTOR2; this pins the *lift* — that
    /// yosys-slang really does emit `next(q) = read(mem, a_q)` with `a_q` carrying
    /// its own moving `next`, which is the shape the query depends on.
    ///
    /// Run in the pinned image (host has no slang):
    ///   docker run --rm -v "$(pwd)":/work -v mununu-target:/cargo-target -w /work \
    ///     mununu-sva cargo test -p mununu-core --lib e2e_sv_lint_registered_array -- --ignored
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_sv_lint_registered_array_read_moving_address() {
        const BAD: &str = r#"module rom_bad (
  input  logic        clk,
  input  logic        advance,
  output logic [15:0] q
);
  logic [15:0] mem [0:255];
  logic [7:0]  a_q;
  always_ff @(posedge clk) begin
    if (advance) a_q <= a_q + 8'd1;
    q <= mem[a_q];
  end
endmodule
"#;
        // Identical, plus the tracking register the rule asks for.
        const OK: &str = r#"module rom_ok (
  input  logic        clk,
  input  logic        advance,
  output logic [15:0] q,
  output logic [7:0]  a_d
);
  logic [15:0] mem [0:255];
  logic [7:0]  a_q;
  always_ff @(posedge clk) begin
    if (advance) a_q <= a_q + 8'd1;
    q   <= mem[a_q];
    a_d <= a_q;
  end
endmodule
"#;
        let lift_of = |src: &str, top: &str| SvLift {
            source: src.to_string(),
            additional_sources: Vec::new(),
            top: Some(top.into()),
            include_dirs: Vec::new(),
            frontend: SvFrontend::Slang,
            merge_clock_domains: false,
            ..Default::default()
        };

        let bad = sv_lint_registers(&lift_of(BAD, "rom_bad"))
            .expect("lint lifts rom_bad")
            .result;
        let hit: Vec<_> = bad
            .iter()
            .filter(|f| f.rule == SvLintRule::RegisteredArrayReadMovingAddress)
            .collect();
        assert_eq!(
            hit.len(),
            1,
            "the registered read against a moving address must be flagged; got {bad:?}"
        );
        assert!(
            hit[0].detail.contains("a_q"),
            "the finding must name the address register; got {}",
            hit[0].detail
        );

        let ok = sv_lint_registers(&lift_of(OK, "rom_ok"))
            .expect("lint lifts rom_ok")
            .result;
        assert!(
            ok.iter()
                .all(|f| f.rule != SvLintRule::RegisteredArrayReadMovingAddress),
            "registering the address alongside the data satisfies the rule; got {ok:?}"
        );

        // mununu#506 — the same pair, but with a RESET on the address register, which
        // is what real RTL looks like. `async2sync` lifts the reset into a mux so the
        // read indexes the mux rather than the bare state; requiring a bare state made
        // the rule fire only on reset-less registers, i.e. almost never. Through the
        // REAL lift, both directions must still be right.
        const BAD_RST: &str = r#"module rom_bad_rst (
  input  logic        clk, rst_n,
  input  logic        advance,
  output logic [15:0] q
);
  logic [15:0] mem [0:255];
  logic [7:0]  a_q;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) a_q <= 8'd0;
    else if (advance) a_q <= a_q + 8'd1;
  end
  always_ff @(posedge clk) q <= mem[a_q];
endmodule
"#;
        const OK_RST: &str = r#"module rom_ok_rst (
  input  logic        clk, rst_n,
  input  logic        advance,
  output logic [15:0] q,
  output logic [7:0]  a_d
);
  logic [15:0] mem [0:255];
  logic [7:0]  a_q;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin a_q <= 8'd0; a_d <= 8'd0; end
    else begin
      if (advance) a_q <= a_q + 8'd1;
      a_d <= a_q;
    end
  end
  always_ff @(posedge clk) q <= mem[a_q];
endmodule
"#;
        let bad_rst = sv_lint_registers(&lift_of(BAD_RST, "rom_bad_rst"))
            .expect("lint lifts rom_bad_rst")
            .result;
        let hit_rst: Vec<_> = bad_rst
            .iter()
            .filter(|f| f.rule == SvLintRule::RegisteredArrayReadMovingAddress)
            .collect();
        assert_eq!(
            hit_rst.len(),
            1,
            "a reset on the address register must not hide the fault; got {bad_rst:?}"
        );
        assert!(
            hit_rst[0].detail.contains("a_q"),
            "the address name must survive the reset-mux alias: {}",
            hit_rst[0].detail
        );

        let ok_rst = sv_lint_registers(&lift_of(OK_RST, "rom_ok_rst"))
            .expect("lint lifts rom_ok_rst")
            .result;
        assert!(
            ok_rst
                .iter()
                .all(|f| f.rule != SvLintRule::RegisteredArrayReadMovingAddress),
            "the reset-gated TRACKING register still satisfies the rule — flagging it \
             would be a false positive on correct RTL; got {ok_rst:?}"
        );
    }

    // The full lift → verdict path needs sv2v + Yosys; covered by the e2e suite in
    // the mununu-sva image, not make-ci.

    /// mununu#633 — `sv check-fsm` on the LLM-written `link_ctrl.sv`: the one state
    /// register (`state_q`, localparam encodings 0..5) is scanned under its own name and
    /// HOLDS; the two counters (`retry_cnt_q` 2-bit, `beat_cnt_q` 3-bit) are set aside as
    /// counters with no verdict instead of being reported VIOLATED on their in-between
    /// values; no next-value wire (`beat_cnt_d`, which the loose cone trace used to pin
    /// on the state cell) is listed as a register. The same lift's `sv mutate --list`
    /// names the registers the same way.
    #[test]
    #[ignore = "requires slang + sv2v + Yosys + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_633_check_fsm_scans_the_state_register_and_sets_the_counters_aside() {
        use crate::adapter::fsm_scan::{DEFAULT_FSM_MAX_WIDTH, RegisterKind};
        use crate::verdict::PropertyVerdict;
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/verify/v12_link_ctrl_llm_fsm/link_ctrl.sv");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let lift = SvLift {
            source,
            additional_sources: Vec::new(),
            top: Some("link_ctrl".into()),
            include_dirs: Vec::new(),
            frontend: SvFrontend::Slang,
            merge_clock_domains: false,
            ..Default::default()
        };
        let findings = // The design's reset, declared (`--reset rst_n=low`): nothing is inferred (mununu#1342).
        sv_check_fsm(&lift, DEFAULT_FSM_MAX_WIDTH, None, &[("rst_n".to_string(), 1)])
            .expect("sv check-fsm runs")
            .result
            .registers;
        for f in &findings {
            eprintln!(
                "  {} [{}] legal={:?} {:?}",
                f.register,
                f.kind.as_str(),
                f.legal_encodings,
                f.verdict
            );
        }
        let by = |name: &str| {
            findings
                .iter()
                .find(|f| f.register == name)
                .unwrap_or_else(|| panic!("`{name}` in {findings:?}"))
        };
        let state = by("state_q");
        assert_eq!(state.kind, RegisterKind::Fsm);
        assert_eq!(state.legal_encodings, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(
            state.verdict,
            PropertyVerdict::Holds,
            "the `default` arm keeps state_q in its enum"
        );
        for c in ["retry_cnt_q", "beat_cnt_q"] {
            let f = by(c);
            assert_eq!(f.kind, RegisterKind::Counter, "{c}");
            assert_eq!(f.verdict, PropertyVerdict::Skipped, "{c}");
            assert!(f.legal_encodings.is_empty(), "{c}");
        }
        assert!(
            findings.iter().all(|f| !f.register.ends_with("_d")),
            "a next-value wire is not a register: {findings:?}"
        );
        assert_eq!(findings.iter().filter(|f| f.is_finding()).count(), 0);
        assert_eq!(
            findings.iter().filter(|f| f.is_checked()).count(),
            1,
            "{findings:?}"
        );
        // The same naming on the mutation surface.
        let btor2 = lift
            .lift_with_notes(LiftReader::MutationTargets)
            .expect("lift")
            .result;
        let targets = crate::adapter::btor2::mutate::list_targets(&btor2).expect("list");
        assert!(
            targets.stick.contains(&"state_q".to_string()),
            "{:?}",
            targets.stick
        );
        assert!(
            targets.stick.iter().all(|n| !n.ends_with("_d")),
            "{:?}",
            targets.stick
        );
    }

    /// mununu#634 — the issue's two runs on `link_ctrl.sv`, target `state_q == 0` (idle). The
    /// canonical verdict HOLDS because reset is a free input (it escapes every trap). Run A, the
    /// explicit two-value spec `rst_n=0,1`, partitions it: held-in-reset recovers, operational
    /// (`rst_n=1`) traps in `S_FATAL`. Run B, the single-value pin `rst_n=1`, used to come back with
    /// an empty refinement — the one cell collapsed as "config-independent"; it is the scoped verdict
    /// the user asked for and is reported as its one violated cell.
    #[test]
    #[ignore = "requires slang + sv2v + Yosys + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_634_an_explicit_single_value_reset_pin_reports_its_violated_cell() {
        use crate::verdict::PropertyVerdict;
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/verify/v12_link_ctrl_llm_fsm/link_ctrl.sv");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let lift = SvLift {
            source,
            additional_sources: Vec::new(),
            top: Some("link_ctrl".into()),
            include_dirs: Vec::new(),
            frontend: SvFrontend::Slang,
            merge_clock_domains: false,
            ..Default::default()
        };
        let cell = |v: u64| vec![("rst_n".to_string(), v)];
        // Run A — the two-value spec: the branching pair.
        let (verdict, refinement) = sv_verify_recoverability_refined(
            &lift,
            "state_q == 0",
            &[],
            &[("rst_n".to_string(), vec![0, 1])],
            false,
        )
        .expect("verify-recoverability runs")
        .result;
        assert_eq!(
            verdict,
            PropertyVerdict::Holds,
            "reset is free ⇒ idle always recoverable"
        );
        let part = refinement
            .config_partition
            .expect("the two-value spec partitions the verdict");
        assert_eq!(part.holds, vec![cell(0)], "{part:?}");
        assert_eq!(
            part.violated,
            vec![cell(1)],
            "operational: S_FATAL has no exit but reset"
        );
        assert!(part.exhaustive);
        // Run B — the single-value pin: the same violated cell, scoped.
        let (verdict, refinement) = sv_verify_recoverability_refined(
            &lift,
            "state_q == 0",
            &[],
            &[("rst_n".to_string(), vec![1])],
            false,
        )
        .expect("verify-recoverability runs")
        .result;
        assert_eq!(
            verdict,
            PropertyVerdict::Holds,
            "the canonical verdict is unchanged"
        );
        let part = refinement
            .config_partition
            .expect("a single-value pin is a scoped verdict, reported as its one cell (#634)");
        assert_eq!(part.violated, vec![cell(1)], "{part:?}");
        assert!(part.holds.is_empty() && part.unknown.is_empty());
        assert!(!part.exhaustive, "one of the two reset levels");
    }

    /// mununu#1189 — the seam between the request and the wording of its cut notes: with an
    /// inventory the reader is the one whose notes owe the inventory's rule too, without one it
    /// is the encoding scan's. Only the image test of the routes covered this choice; this
    /// pins it where `make ci` runs.
    #[test]
    fn a_check_fsm_request_with_an_inventory_is_read_as_the_inventory_reader() {
        assert_eq!(fsm_check_reader(true), LiftReader::FsmLiveness);
        assert_eq!(fsm_check_reader(false), LiftReader::FsmEncoding);
    }

    /// mununu#1468 — `sv verify-recoverability` on real lifts: the reset rules of
    /// `sv verify-auto` and the `assume` statements of the file.
    ///
    /// | design | the run | was | is |
    /// |---|---|---|---|
    /// | `dv`: the reset reaches `st` through a register written when a free-running divider ticks | `--reset rst_n=high` (the wrong level) | `holds` | `unknown`, `held-in-reset` |
    /// | the same | `--reset rst_n=low` | `violated` | `violated` |
    /// | the same, with `assume property (!go)` | `--reset rst_n=low` | `violated` (the assumption not read, nothing said) | `holds`, `assumptions-applied`, `go=0` among the pins |
    /// | the same, with `assume property (go \|-> !rst_s)` | `--reset rst_n=low` | `violated`, nothing said | `holds`, `assumptions-applied`: the assumption is applied through the signal (mununu#1476; `unknown` with `assumptions-not-applied` from mununu#1468 until then) |
    /// | `tg`: a toggle with an initializer runs during reset; `st` has no reset and no initializer | `--reset rst_n=low`, target over `st` | `violated`, no note | `violated`, `reset-not-settled`, `property-reads-free-start` |
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1468_recoverability_applies_the_reset_rules_and_reads_the_assumptions() {
        use crate::adapter::btor2::held_in_reset::HELD_IN_RESET;
        use crate::adapter::btor2::reset_init::{PROPERTY_READS_FREE_START, RESET_NOT_SETTLED};
        use PropertyVerdict::{Holds, Unknown, Violated};
        let dv = |assumption: &str| {
            format!(
                "module dv (input logic clk, input logic rst_n, input logic go, \
                 output logic idle);\n\
                 \x20   logic [1:0] div; logic rst_s; logic st;\n\
                 \x20   always_ff @(posedge clk) div <= div + 2'd1;\n\
                 \x20   always_ff @(posedge clk) if (div == 2'd0) rst_s <= rst_n;\n\
                 \x20   always_ff @(posedge clk) begin\n\
                 \x20       if (!rst_s) st <= 1'b0;\n\
                 \x20       else if (go) st <= 1'b1;\n\
                 \x20   end\n\
                 \x20   assign idle = (st == 1'b0);\n\
                 {assumption}\
                 endmodule\n"
            )
        };
        const TG: &str = "module tg (input logic clk, input logic rst_n, input logic go, \
             output logic idle);\n\
             \x20   logic t = 1'b0; logic r; logic st;\n\
             \x20   always_ff @(posedge clk) t <= ~t;\n\
             \x20   always_ff @(posedge clk) if (!rst_n) r <= 1'b0; else r <= t;\n\
             \x20   always_ff @(posedge clk) if (go) st <= 1'b1;\n\
             \x20   assign idle = (st == 1'b0);\n\
             endmodule\n";
        let run = |source: &str, held: u64| {
            let lifted = sv_verify_recoverability_explained(
                &lift_of(source),
                "idle == 1",
                &[],
                &[],
                &[("rst_n".to_string(), held)],
            )
            .unwrap_or_else(|e| panic!("{e}"));
            let (verdict, _, pins) = lifted.result.clone();
            let kinds: Vec<String> = lifted.lift_notes.iter().map(|n| n.kind.clone()).collect();
            eprintln!("  held at {held}: {verdict:?}, {kinds:?}, pins {pins:?}");
            (verdict, kinds, pins)
        };
        let has = |kinds: &[String], kind: &str| kinds.iter().any(|k| k == kind);

        let (verdict, kinds, _) = run(&dv(""), 0);
        assert_eq!(verdict, Unknown);
        assert!(has(&kinds, HELD_IN_RESET), "{kinds:?}");
        let (verdict, kinds, _) = run(&dv(""), 1);
        assert_eq!(verdict, Violated);
        assert!(!has(&kinds, HELD_IN_RESET), "{kinds:?}");

        let (verdict, kinds, pins) = run(
            &dv("    a_idle: assume property (@(posedge clk) !go);\n"),
            1,
        );
        assert_eq!(verdict, Holds);
        assert!(has(&kinds, ASSUMPTIONS_APPLIED), "{kinds:?}");
        assert!(pins.iter().any(|p| p == "go=0"), "{pins:?}");

        let (verdict, kinds, _) = run(
            &dv("    a_gate: assume property (@(posedge clk) go |-> !rst_s);\n"),
            1,
        );
        // mununu#1476 — `go` only while `rst_s` is low, where the reset branch wins: `st`
        // never leaves 0 on the runs the assumption keeps.
        assert_eq!(verdict, Holds);
        assert!(has(&kinds, ASSUMPTIONS_APPLIED), "{kinds:?}");
        assert!(!has(&kinds, ASSUMPTIONS_NOT_APPLIED), "{kinds:?}");

        let (verdict, kinds, _) = run(TG, 1);
        assert_eq!(verdict, Violated);
        assert!(has(&kinds, RESET_NOT_SETTLED), "{kinds:?}");
        assert!(has(&kinds, PROPERTY_READS_FREE_START), "{kinds:?}");
    }

    /// mununu#1476 — the `assume` statements of the source on the three verbs that take their
    /// property from the request, through the real lift. The design is busy from a request
    /// until `en`:
    ///
    /// | the assumption | `verify-liveness` busy → AF idle | `verify-recoverability` idle | `check-fsm` |
    /// |---|---|---|---|
    /// | none | `violated` | `holds` | as scanned |
    /// | `en` (a tie) | `holds` | `holds` | as scanned, `assumptions-applied` |
    /// | `busy \|-> en` (through the signal) | `holds` | `holds` | withheld |
    /// | `busy \|-> !en` (through the signal) | `violated` | `violated` (was `unknown`; `holds` before mununu#1468) | withheld |
    /// | `$past(en) \|\| en` (not applied) | `inconclusive` (was `violated`, nothing said) | `unknown` | withheld |
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1476_the_assume_statements_of_the_source_reach_every_request_verb() {
        let rq = |assumption: &str| {
            format!(
                "module rq (input logic clk, input logic rst_n, input logic req, \
                 input logic en, output logic busy);\n\
                 \x20   typedef enum logic [1:0] {{IDLE = 2'd0, BUSY = 2'd1}} st_e;\n\
                 \x20   st_e st;\n\
                 \x20   always_ff @(posedge clk) begin\n\
                 \x20       if (!rst_n) st <= IDLE;\n\
                 \x20       else if (st == IDLE) begin if (req) st <= BUSY; end\n\
                 \x20       else if (en) st <= IDLE;\n\
                 \x20   end\n\
                 \x20   assign busy = (st == BUSY);\n\
                 {assumption}\
                 endmodule\n"
            )
        };
        let assume = |body: &str| format!("    a0: assume property (@(posedge clk) {body});\n");
        let resets = [("rst_n".to_string(), 1u64)];
        // (the assumption, applied?, liveness, recoverability)
        let rows: [(String, Option<bool>, LivenessVerdict, PropertyVerdict); 5] = [
            (
                String::new(),
                None,
                LivenessVerdict::Violated,
                PropertyVerdict::Holds,
            ),
            (
                assume("en"),
                Some(true),
                LivenessVerdict::Holds,
                PropertyVerdict::Holds,
            ),
            (
                assume("busy |-> en"),
                Some(true),
                LivenessVerdict::Holds,
                PropertyVerdict::Holds,
            ),
            (
                assume("busy |-> !en"),
                Some(true),
                LivenessVerdict::Violated,
                PropertyVerdict::Violated,
            ),
            (
                assume("$past(en) || en"),
                Some(false),
                LivenessVerdict::Inconclusive,
                PropertyVerdict::Unknown,
            ),
        ];
        for (assumption, applied, liveness, recoverability) in rows {
            let source = rq(&assumption);
            let kinds = |notes: &[VerificationNote]| -> Vec<String> {
                notes.iter().map(|n| n.kind.clone()).collect()
            };
            let check = |kinds: &[String], verb: &str| {
                let has = |kind: &str| kinds.iter().any(|k| k == kind);
                match applied {
                    None => assert!(
                        !has(ASSUMPTIONS_APPLIED) && !has(ASSUMPTIONS_NOT_APPLIED),
                        "{verb} `{assumption}`: {kinds:?}"
                    ),
                    Some(true) => assert!(
                        has(ASSUMPTIONS_APPLIED) && !has(ASSUMPTIONS_NOT_APPLIED),
                        "{verb} `{assumption}`: {kinds:?}"
                    ),
                    Some(false) => {
                        assert!(
                            has(ASSUMPTIONS_NOT_APPLIED),
                            "{verb} `{assumption}`: {kinds:?}"
                        )
                    }
                }
            };
            let live = sv_verify_liveness(&lift_of(&source), "busy == 1", "busy == 0")
                .unwrap_or_else(|e| panic!("{e}"));
            eprintln!("  liveness `{assumption}`: {:?}", live.result.0);
            assert_eq!(live.result.0, liveness, "liveness `{assumption}`");
            check(&kinds(&live.lift_notes), "liveness");
            // Proved whatever the assumptions: kept beside one that is not applied.
            let proved = sv_verify_liveness(&lift_of(&source), "busy == 1", "busy == 1")
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(proved.result.0, LivenessVerdict::Holds, "`{assumption}`");
            check(&kinds(&proved.lift_notes), "liveness, proved");

            let recov = sv_verify_recoverability_explained(
                &lift_of(&source),
                "busy == 0",
                &[],
                &[],
                &resets,
            )
            .unwrap_or_else(|e| panic!("{e}"));
            eprintln!("  recoverability `{assumption}`: {:?}", recov.result.0);
            assert_eq!(
                recov.result.0, recoverability,
                "recoverability `{assumption}`"
            );
            check(&kinds(&recov.lift_notes), "recoverability");

            // `check-fsm` applies a tie and declines the rest: with one declined, no verdict.
            let fsm =
                sv_check_fsm(&lift_of(&source), 8, None, &resets).unwrap_or_else(|e| panic!("{e}"));
            let fsm_kinds = kinds(&fsm.lift_notes);
            let tie = assumption.contains("(@(posedge clk) en)");
            if assumption.is_empty() || tie {
                assert!(
                    !fsm_kinds.iter().any(|k| k == ASSUMPTIONS_NOT_APPLIED),
                    "check-fsm `{assumption}`: {fsm_kinds:?}"
                );
            } else {
                assert!(
                    fsm_kinds.iter().any(|k| k == ASSUMPTIONS_NOT_APPLIED),
                    "check-fsm `{assumption}`: {fsm_kinds:?}"
                );
                assert!(
                    fsm.result.registers.iter().all(|r| !matches!(
                        r.verdict,
                        PropertyVerdict::Holds | PropertyVerdict::Violated
                    )),
                    "check-fsm `{assumption}`: {:?}",
                    fsm.result.registers
                );
            }
        }
    }

    /// mununu#1512 — the event and the condition of an `assume` on the verbs that take their
    /// property from the request. `en` is the only way back to idle, so `en` assumed at every
    /// step proves the answer, and `!en` assumed at every step refutes the return:
    ///
    /// | the assumption | `verify-liveness` busy → AF idle | `verify-recoverability` idle |
    /// |---|---|---|
    /// | `@(posedge clk iff req) en` | never `holds` | `holds` |
    /// | `@(negedge clk) en`, `initial … en` | the same, `assumptions-not-applied` | `unknown` |
    /// | `@(negedge clk) !en` | the same | `unknown` (was `violated`) |
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1512_the_event_of_an_assumption_reaches_every_request_verb() {
        let resets = [("rst_n".to_string(), 1u64)];
        let rows: [(&str, bool, Option<PropertyVerdict>); 5] = [
            ("a0: assume property (@(posedge clk) en);", true, None),
            (
                "a0: assume property (@(posedge clk iff req) en);",
                true,
                None,
            ),
            (
                "a0: assume property (@(negedge clk) en);",
                false,
                Some(PropertyVerdict::Unknown),
            ),
            (
                "initial a0: assume property (@(posedge clk) en);",
                false,
                Some(PropertyVerdict::Unknown),
            ),
            (
                "a0: assume property (@(negedge clk) !en);",
                false,
                Some(PropertyVerdict::Unknown),
            ),
        ];
        for (i, (assumption, applied, recoverability)) in rows.into_iter().enumerate() {
            let source = format!(
                "module rq (input logic clk, input logic rst_n, input logic req, \
                 input logic en, output logic busy);\n\
                 always_ff @(posedge clk) if (!rst_n) busy <= 1'b0;\n\
                 else if (!busy) busy <= req; else if (en) busy <= 1'b0;\n\
                 {assumption}\nendmodule\n"
            );
            let not_applied = |notes: &[VerificationNote]| {
                notes
                    .iter()
                    .any(|n| n.kind == ASSUMPTIONS_NOT_APPLIED && format!("{n:?}").contains("a0"))
            };
            let live = sv_verify_liveness(&lift_of(&source), "busy == 1", "busy == 0")
                .unwrap_or_else(|e| panic!("{e}"));
            let recov = sv_verify_recoverability_explained(
                &lift_of(&source),
                "busy == 0",
                &[],
                &[],
                &resets,
            )
            .unwrap_or_else(|e| panic!("{e}"));
            let fsm =
                sv_check_fsm(&lift_of(&source), 8, None, &resets).unwrap_or_else(|e| panic!("{e}"));
            eprintln!("  {:?} {:?} | {assumption}", live.result.0, recov.result.0);
            assert_eq!(
                live.result.0 == LivenessVerdict::Holds,
                i == 0,
                "{assumption}"
            );
            assert_eq!(not_applied(&live.lift_notes), !applied, "{assumption}");
            assert_eq!(not_applied(&recov.lift_notes), !applied, "{assumption}");
            // `check-fsm` applies a tie and nothing else.
            assert_eq!(not_applied(&fsm.lift_notes), i != 0, "{assumption}");
            if let Some(expected) = recoverability {
                assert_eq!(recov.result.0, expected, "{assumption}");
            } else {
                assert_eq!(recov.result.0, PropertyVerdict::Holds, "{assumption}");
            }
        }
    }

    /// mununu#1478 — the wrong reset level behind a free-running divider, at, under and past
    /// the 6 bits the simulation follows value by value, counting up and down. The wrong
    /// level is `unknown` with `held-in-reset` at every width (6 bits and more were `holds`);
    /// the right level is never withheld by that reading.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1478_a_wrong_level_behind_a_divider_of_any_width_is_unknown() {
        use crate::adapter::btor2::held_in_reset::HELD_IN_RESET;
        for width in [2u32, 5, 6, 7, 16] {
            for step in ["+", "-"] {
                let source = format!(
                    "module dv (input logic clk, input logic rst_n, input logic go, \
                     output logic idle);\n\
                     \x20   logic [{msb}:0] div; logic rst_s; logic st;\n\
                     \x20   always_ff @(posedge clk) div <= div {step} {width}'d1;\n\
                     \x20   always_ff @(posedge clk) if (div == {width}'d0) rst_s <= rst_n;\n\
                     \x20   always_ff @(posedge clk) begin\n\
                     \x20       if (!rst_s) st <= 1'b0;\n\
                     \x20       else if (go) st <= 1'b1;\n\
                     \x20   end\n\
                     \x20   assign idle = (st == 1'b0);\n\
                     endmodule\n",
                    msb = width - 1
                );
                for (held, wrong) in [(0u64, true), (1, false)] {
                    let lifted = sv_verify_recoverability_explained(
                        &lift_of(&source),
                        "idle == 1",
                        &[],
                        &[],
                        &[("rst_n".to_string(), held)],
                    )
                    .unwrap_or_else(|e| panic!("{e}"));
                    let verdict = lifted.result.0;
                    let noted = lifted.lift_notes.iter().any(|n| n.kind == HELD_IN_RESET);
                    eprintln!("  {width} bits, {step}, held at {held}: {verdict:?}, noted {noted}");
                    assert_eq!(noted, wrong, "{width} bits, {step}, held at {held}");
                    if wrong {
                        assert_eq!(verdict, PropertyVerdict::Unknown, "{width} bits, {step}");
                    } else {
                        // `st` is set by `go` and never cleared out of reset.
                        assert_ne!(verdict, PropertyVerdict::Holds, "{width} bits, {step}");
                    }
                }
            }
        }
    }

    /// mununu#1483 — a correct design with a memory in the target's cone: the reset clears a
    /// 4-word memory, a 2-bit index reads it, and the machine takes its trap branch only on a
    /// word that is 1, which no word ever is. It was `violated` (the cube ladder, after the
    /// exact engine stepped aside on the memory, with no counterexample) beside a
    /// `memory-past-the-end` note on a memory no access leaves. It is not refuted now, and
    /// the note is gone; whether it is `holds` or `unknown` is the engines' reach and is
    /// printed, not asserted.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1483_a_memory_in_the_cone_of_a_correct_design_is_not_refuted() {
        const SOURCE: &str = "module mm (input logic clk, input logic rst_n, input logic go, \
             input logic done, input logic [1:0] ra, output logic idle);\n\
             \x20   logic mem [0:3]; logic [1:0] st;\n\
             \x20   always_ff @(posedge clk) begin\n\
             \x20       if (!rst_n) begin\n\
             \x20           for (int i = 0; i < 4; i++) mem[i] <= 1'b0;\n\
             \x20           st <= 2'd0;\n\
             \x20       end else begin\n\
             \x20           case (st)\n\
             \x20               2'd0: if (go) st <= 2'd1;\n\
             \x20               2'd1: st <= mem[ra] ? 2'd3 : 2'd2;\n\
             \x20               2'd2: if (done) st <= 2'd0;\n\
             \x20               default: st <= 2'd3;\n\
             \x20           endcase\n\
             \x20       end\n\
             \x20   end\n\
             \x20   assign idle = (st == 2'd0);\n\
             endmodule\n";
        let lifted = sv_verify_recoverability_explained(
            &lift_of(SOURCE),
            "idle == 1",
            &[],
            &[],
            &[("rst_n".to_string(), 1)],
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let (verdict, attribution, _) = lifted.result.clone();
        let kinds: Vec<&str> = lifted.lift_notes.iter().map(|n| n.kind.as_str()).collect();
        eprintln!(
            "  {verdict:?} by {}, stop {:?}, notes {kinds:?}",
            attribution.engine.as_str(),
            attribution.ladder_stop.as_ref().map(|s| s.one_line())
        );
        assert_ne!(verdict, PropertyVerdict::Violated, "{attribution:?}");
        assert!(!kinds.contains(&"memory-past-the-end"), "{kinds:?}");
    }

    /// mununu#1468 — the class: an `assume` of the source on `sv verify-recoverability`.
    /// What varies is what the assumption says and what the run already ties; the rows are
    /// the table at [`read_assumptions`]. Before the fix none was read and none was
    /// reported: the verdict was the one of the model without them.
    #[test]
    fn x1468_an_assume_of_the_source_is_applied_as_a_tie_or_the_verdict_is_withheld() {
        use crate::adapter::recoverability::{RecoverabilityAttribution, RecoverabilityEngine};
        // Inputs `en`, `rst_n`, `done` (one bit), `mode` (two bits), a register `cnt`, and
        // `late`, an input a falling-edge register reads (it has a `$fall` copy).
        const MODEL: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 en\n\
            5 input 1 done\n6 input 2 mode\n7 input 1 late\n8 input 1 late$fall\n\
            30 state 2 cnt\n31 zero 2\n32 one 2\n33 add 2 30 32\n34 ite 2 4 33 30\n\
            35 ite 2 3 34 31\n36 next 2 30 35\n";
        let invariant = |name: &str, body: &str| SourceAssumption {
            name: name.to_string(),
            formula: Ok(format!("nu X. (({body}) && [] X)")),
        };
        let own = |v: &[(&str, u64)]| -> Vec<(String, u64)> {
            v.iter().map(|(n, x)| (n.to_string(), *x)).collect()
        };
        // (the row, the assumptions, resets, pins, applied, not applied, the pins of the run)
        type Row<'a> = (
            &'a str,
            Vec<SourceAssumption>,
            &'a [(&'a str, u64)],
            &'a [(&'a str, u64)],
            &'a [&'a str],
            &'a [&'a str],
            &'a [(&'a str, u64)],
        );
        let rows: Vec<Row> = vec![
            (
                "no assumption",
                vec![],
                &[],
                &[("en", 1)],
                &[],
                &[],
                &[("en", 1)],
            ),
            (
                "an input held at 0",
                vec![invariant("a", "!(done)")],
                &[],
                &[],
                &["a"],
                &[],
                &[("done", 0)],
            ),
            (
                "two inputs held, one already pinned at that value",
                vec![invariant("a", "(en == 1) && (!(done))")],
                &[],
                &[("en", 1)],
                &["a"],
                &[],
                &[("en", 1), ("done", 0)],
            ),
            (
                "the declared reset held inactive",
                vec![invariant("a", "rst_n")],
                &[("rst_n", 1)],
                &[],
                &["a"],
                &[],
                &[],
            ),
            (
                "the declared reset held active",
                vec![invariant("a", "!(rst_n)")],
                &[("rst_n", 1)],
                &[],
                &[],
                &["a"],
                &[],
            ),
            (
                "against a pin",
                vec![invariant("a", "en")],
                &[],
                &[("en", 0)],
                &[],
                &["a"],
                &[("en", 0)],
            ),
            (
                "an input a falling-edge register reads",
                vec![invariant("a", "late")],
                &[],
                &[],
                &[],
                &["a"],
                &[],
            ),
            (
                "a register, a wider input, a name the design does not have",
                vec![
                    invariant("a", "!(cnt)"),
                    invariant("b", "mode == 1"),
                    invariant("c", "nowhere"),
                ],
                &[],
                &[],
                &[],
                &["a", "b", "c"],
                &[],
            ),
            (
                "a tie and something more, a disjunction, an implication over time",
                vec![
                    invariant("a", "en && (cnt < 3)"),
                    invariant("b", "(!(en)) || done"),
                    invariant("c", "(!(en)) || [] (done)"),
                ],
                &[],
                &[],
                &[],
                &["a", "b", "c"],
                &[],
            ),
            (
                "one the translator did not carry, beside one that is applied",
                vec![
                    SourceAssumption {
                        name: "a".to_string(),
                        formula: Err("it could not be translated: a sequence".to_string()),
                    },
                    invariant("b", "en"),
                ],
                &[],
                &[],
                &["b"],
                &["a"],
                &[("en", 1)],
            ),
            (
                "two that hold one input at different values",
                vec![invariant("a", "en"), invariant("b", "!(en)")],
                &[],
                &[],
                &[],
                &["a", "b"],
                &[],
            ),
        ];
        let attribution = || RecoverabilityAttribution {
            engine: RecoverabilityEngine::Exact,
            exact_abstention: None,
            exact_abstention_reason: None,
            ladder_stop: None,
            trace: Some(crate::trace::Trace::attack(None, &[])),
        };
        for (row, assumptions, resets, pins, applied, not_applied, run_pins) in rows {
            let read = read_assumptions(Ok(assumptions), MODEL, &own(resets), &own(pins));
            assert_eq!(read.applied, applied, "{row}");
            let unread: Vec<&str> = read.not_applied.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(unread, not_applied, "{row}");
            assert_eq!(read.pins, own(run_pins), "{row}");
            assert!(read.pending.is_empty(), "{row}: {:?}", read.pending);
            let notes = read.notes();
            let kinds: Vec<&str> = notes.iter().map(|n| n.kind.as_str()).collect();
            let mut want = Vec::new();
            if !applied.is_empty() {
                want.push(ASSUMPTIONS_APPLIED);
            }
            if !not_applied.is_empty() {
                want.push(ASSUMPTIONS_NOT_APPLIED);
            }
            assert_eq!(kinds, want, "{row}");
            // The verdict: kept when every assumption is applied, withheld otherwise, and
            // then with no counterexample.
            for verdict in [
                PropertyVerdict::Holds,
                PropertyVerdict::Violated,
                PropertyVerdict::Unknown,
            ] {
                let mut a = attribution();
                let reported = read.withhold(verdict, &mut a);
                if not_applied.is_empty() {
                    assert_eq!(reported, verdict, "{row}");
                    assert!(a.trace.is_some(), "{row}");
                } else {
                    assert_eq!(reported, PropertyVerdict::Unknown, "{row}");
                    assert!(a.trace.is_none(), "{row}");
                }
            }
        }
        // The assumptions could not be extracted at all: one entry, the verdict withheld.
        let unread = read_assumptions(Err("no parser".to_string()), MODEL, &[], &[]);
        assert_eq!(unread.not_applied.len(), 1);
        assert!(unread.not_applied[0].1.contains("no parser"));
        // The strict reading takes the withholding note as its reason.
        assert!(crate::run_verdict::WITHHELD_NOTE_KINDS.contains(&ASSUMPTIONS_NOT_APPLIED));
    }

    /// A machine on one clock edge for the assumption tests: `0 -go-> 1`,
    /// `1 -> bad ? 3 : (en ? 0 : 1)`, `3` a trap. Inputs `rst_n` (reset, active low), `go`,
    /// `en`, `bad`; the register `st`.
    const X1476_MODEL: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 go\n\
        5 input 1 en\n6 input 1 bad\n10 state 2 st\n11 zero 2\n12 one 2\n13 constd 2 3\n\
        14 eq 1 10 11\n15 eq 1 10 12\n16 ite 2 4 12 11\n17 ite 2 5 11 12\n18 ite 2 6 13 17\n\
        19 ite 2 15 18 13\n20 ite 2 14 16 19\n21 ite 2 3 20 11\n22 next 2 10 21\n";

    fn x1476_invariant(name: &str, body: &str) -> SourceAssumption {
        SourceAssumption {
            name: name.to_string(),
            formula: Ok(format!("nu X. (({body}) && [] X)")),
        }
    }

    /// mununu#1476 beside mununu#1484 — one `assume` of the source that is not applied, on
    /// each verb that reads the source's assumptions. Each verb says it with ONE kind of
    /// note, and the strict reading of its verdict rests on that note alone:
    ///
    /// | the verb | the note | the verdict | strictly |
    /// |---|---|---|---|
    /// | `sv verify-auto`, an assertion | `dropped-assume` | `violated` | `unknown`: the run may be one the assumption excludes |
    /// | the same | | `holds` | `holds`: judged on more runs |
    /// | `sv verify-auto`, an unreached cover | | `violated` | `violated` |
    /// | `sv verify-auto`, a reached cover | | `holds` | `unknown` |
    /// | `sv verify-recoverability` | `assumptions-not-applied` | withheld where computed, `holds` and `violated` alike | `unknown`, the same reason |
    /// | `sv verify-liveness`, `violated` | the same | withheld where computed | `unknown`, the same reason |
    /// | the same, `holds` | the same, a scope caveat | `holds`: proved without it | `unknown`, as every `holds` of the verb (it takes no reset declaration) |
    ///
    /// The notes are the producers' own (`finish_assumptions`, [`ReadAssumptions::notes`]).
    #[test]
    fn x1476_x1484_an_assumption_not_applied_has_one_note_and_one_strict_reading_per_verb() {
        use crate::adapter::slang::verify_auto::{
            AssumptionReport, AutoVerifyReport, DROPPED_ASSUME, finish_assumptions,
        };
        use crate::run_verdict::{DeclaredInputs, RunVerdict, verb_for_cli};
        let why = "it could not be translated: `not` of a sequence";
        let json_notes = |notes: &[VerificationNote]| -> Vec<serde_json::Value> {
            notes
                .iter()
                .map(|n| {
                    serde_json::json!({
                        "kind": n.kind, "level": n.level.label(), "summary": n.summary,
                        "detail": n.detail, "items": n.items,
                    })
                })
                .collect()
        };
        let resets = ["rst_n=low".to_string()];
        let says = |v: &RunVerdict| {
            format!(
                "{} {}",
                v.reason.clone().unwrap_or_default(),
                v.strict_reason.clone().unwrap_or_default()
            )
        };

        let mut auto = AutoVerifyReport {
            assumptions: AssumptionReport {
                mode: "precondition".to_string(),
                unapplied: vec![("m_env".to_string(), why.to_string())],
                ..Default::default()
            },
            ..Default::default()
        };
        finish_assumptions(&mut auto);
        assert!(auto.notes.iter().any(|n| n.kind == DROPPED_ASSUME));
        assert!(auto.notes.iter().all(|n| n.kind != ASSUMPTIONS_NOT_APPLIED));
        const SAFE: &str = "nu X. ((cnt != 5) && [] X)";
        const COVER: &str = "mu X. ((full) || <> X)";
        let verb = verb_for_cli("sv verify-auto").expect("a verdict verb");
        for (formula, outcome, strict) in [
            (SAFE, "violated", "unknown"),
            (SAFE, "holds", "holds"),
            (COVER, "violated", "violated"),
            (COVER, "holds", "unknown"),
        ] {
            let v = RunVerdict::derive(
                &serde_json::json!({
                    "properties": [{"name": "p", "formula": formula, "outcome": outcome}],
                    "unsupported": [],
                    "notes": json_notes(&auto.notes),
                }),
                &DeclaredInputs::rtl(verb, &resets, &[]),
            );
            let at = format!("sv verify-auto, {formula}, {outcome}");
            assert_eq!(v.outcome.as_str(), outcome, "{at}");
            assert_eq!(v.strict_outcome.as_str(), strict, "{at}: {}", says(&v));
            assert_eq!(
                says(&v).contains(DROPPED_ASSUME),
                strict != outcome,
                "{at}: {}",
                says(&v)
            );
        }

        let read = read_assumptions(
            Ok(vec![SourceAssumption {
                name: "m_env".to_string(),
                formula: Err(why.to_string()),
            }]),
            X1476_MODEL,
            &[("rst_n".to_string(), 1)],
            &[],
        );
        let recoverability =
            |verdict: PropertyVerdict| (ReadAssumptions::withheld(verdict), read.notes());
        let liveness = |engines: LivenessVerdict| {
            (
                PropertyVerdict::from(read.withhold_liveness(engines)),
                read.liveness_notes(engines),
            )
        };
        for (cli, (reported, notes), kept) in [
            (
                "sv verify-recoverability",
                recoverability(PropertyVerdict::Holds),
                false,
            ),
            (
                "sv verify-recoverability",
                recoverability(PropertyVerdict::Violated),
                false,
            ),
            (
                "sv verify-liveness",
                liveness(LivenessVerdict::Violated),
                false,
            ),
            (
                "sv verify-liveness",
                liveness(LivenessVerdict::Inconclusive),
                false,
            ),
            ("sv verify-liveness", liveness(LivenessVerdict::Holds), true),
        ] {
            assert_eq!(notes.len(), 1, "{cli}");
            assert_eq!(notes[0].kind, ASSUMPTIONS_NOT_APPLIED, "{cli}");
            let verb = verb_for_cli(cli).expect("a verdict verb");
            let v = RunVerdict::derive(
                &serde_json::json!({
                    "outcome": reported.as_str(), "lift_notes": json_notes(&notes),
                }),
                &DeclaredInputs::rtl(verb, if kept { &[] } else { &resets }, &[]),
            );
            let at = format!("{cli}, {}", notes[0].summary);
            assert_eq!(v.strict_outcome.as_str(), "unknown", "{at}");
            assert!(!says(&v).contains(DROPPED_ASSUME), "{at}: {}", says(&v));
            assert!(v.notes.iter().any(|n| n.contains("m_env")), "{at}");
            if kept {
                assert_eq!(v.outcome.as_str(), "holds", "{at}");
                assert_eq!(notes[0].level, NoteLevel::ScopeCaveat, "{at}");
                assert!(notes[0].summary.contains("was proved without them"), "{at}");
            } else {
                assert_eq!(v.outcome.as_str(), "unknown", "{at}");
                assert_eq!(notes[0].level, NoteLevel::SoundnessCaveat, "{at}");
                assert!(says(&v).contains("m_env"), "{at}: {}", says(&v));
            }
        }
    }

    /// mununu#1476, the ruling of 2026-12-31 on `holds` — a property about every run proved
    /// without an assumption holds with it. What varies: why the assumption was not applied
    /// (its shape, a name the model lacks, no run keeps it, the form does not read the signal)
    /// and what the engines answer without it. Decided on the model, for one request and for
    /// the pairs of `--response`.
    #[test]
    fn x1476_a_liveness_holds_proved_without_an_assumption_is_kept_and_a_violated_is_not() {
        use crate::adapter::reach_portfolio::ReachVerdict;
        let (held, _) = crate::adapter::btor2::pin::pin_inputs_to_constants(
            X1476_MODEL,
            &[("rst_n".to_string(), 1)],
        );
        let atom = |text: &str| parse_response_atom(text).expect("an atom");
        // `st == 1` is left at the next clock, to 0 or 1 or 3; 3 is for ever. `st == 3` is
        // answered by itself on every run; `st == 1` starves when `en` is low.
        let (proved, refuted) = (("st == 3", "st == 3"), ("st == 1", "st == 0"));
        for (why, body) in [
            (
                "a `disable iff` on an implication",
                "(!(rst_n)) || ((!(st == 1)) || [] (en))",
            ),
            (
                "a name the model does not have",
                "(en == 1) || (past_en == 1)",
            ),
            ("no run keeps it", "(st == 1) && (en == 1)"),
        ] {
            for ((request, grant), want) in [
                (proved, LivenessVerdict::Holds),
                (refuted, LivenessVerdict::Inconclusive),
            ] {
                let mut assumed =
                    read_assumptions(Ok(vec![x1476_invariant("a", body)]), &held, &[], &[]);
                let model = assumed.liveness_model(&held);
                let (ante, cons) = (atom(request), atom(grant));
                let (engines, outcome) = assumed
                    .decide_response(&model, &ante, &cons, &[], |m| {
                        response_liveness_rescue_atoms(m, &ante, &cons, false)
                    })
                    .expect("the monitor builds");
                assert!(!assumed.every_one_applied(), "{why}");
                assert_ne!(engines, LivenessVerdict::Inconclusive, "{why}: {request}");
                let (reported, outcome) = assumed.reported_liveness(engines, outcome);
                assert_eq!(reported, want, "{why}: {request} -> {grant}");
                assert_eq!(
                    outcome.verdict,
                    if want == LivenessVerdict::Holds {
                        ReachVerdict::Unreachable
                    } else {
                        ReachVerdict::Unknown
                    },
                    "{why}: {request} -> {grant}"
                );
            }
        }
    }

    /// mununu#1476, the ruling of 2026-12-31 — the class: an `assume` of the source on a verb
    /// that takes its property from the request. What varies is the shape of the assumption
    /// (the table at [`read_assumptions`]) and the verb (its second table). Before the fix
    /// `sv verify-liveness` and `sv check-fsm` read none and said nothing, and
    /// `sv verify-recoverability` applied a tie and withheld on everything else.
    #[test]
    fn x1476_an_assume_of_the_source_is_applied_on_every_verb_or_the_verdict_is_withheld() {
        use crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL;
        use crate::adapter::fsm_scan::{FsmFinding, FsmLivenessFinding, RegisterKind};
        use crate::adapter::reach_portfolio::ReachVerdict;
        let shaped = |name: &str, body: &str| SourceAssumption {
            name: name.to_string(),
            formula: Ok(format!("nu X. (({body}) && [] X)")),
        };
        // The reader: (the row, the assumption's body under `nu X. (… && [] X)`, tie /
        // pending / not applied after the read, applied after the signal is built).
        let rows: [(&str, &str, &str, bool); 9] = [
            ("an input held at 0", "!(bad)", "tie", true),
            (
                "a disjunction of inputs",
                "(en == 1) || (bad == 0)",
                "pending",
                true,
            ),
            (
                "an input against a register",
                "(en == 1) || (st == 0)",
                "pending",
                true,
            ),
            ("a register alone", "st != 3", "pending", true),
            (
                "an implication over one cycle",
                "(!(st == 1)) || [] (en)",
                "pending",
                true,
            ),
            (
                "an implication over two cycles",
                "(!(go)) || [] ((!(st == 1)) || [] (en))",
                "pending",
                true,
            ),
            (
                "an implication under a disable iff",
                "(!(rst_n)) || ((!(st == 1)) || [] (en))",
                "not applied",
                false,
            ),
            (
                "a name the model does not have",
                "(en == 1) || (past_en == 1)",
                "pending",
                false,
            ),
            (
                "a liveness assumption",
                "mu Y. ((en) || [] Y)",
                "not applied",
                false,
            ),
        ];
        for (row, body, first, applied) in rows {
            let mut read = read_assumptions(Ok(vec![shaped("a", body)]), X1476_MODEL, &[], &[]);
            let got = if !read.pending.is_empty() {
                "pending"
            } else if !read.not_applied.is_empty() {
                "not applied"
            } else {
                "tie"
            };
            assert_eq!(got, first, "{row}");
            // An assumption left pending withholds, as one not applied does.
            assert_eq!(read.every_one_applied(), first == "tie", "{row}");
            let model = read.liveness_model(X1476_MODEL);
            assert!(read.pending.is_empty(), "{row}");
            assert_eq!(
                read.every_one_applied(),
                applied,
                "{row}: {:?}",
                read.not_applied
            );
            assert_eq!(
                model.contains(ASSUME_OK_SYMBOL),
                first == "pending" && applied,
                "{row}"
            );
            assert_eq!(
                !read.monitored.is_empty(),
                first == "pending" && applied,
                "{row}"
            );
            let notes = read.notes();
            let kinds: Vec<&str> = notes.iter().map(|n| n.kind.as_str()).collect();
            let want = if applied {
                ASSUMPTIONS_APPLIED
            } else {
                ASSUMPTIONS_NOT_APPLIED
            };
            assert_eq!(kinds, [want], "{row}");
            assert!(notes[0].items.contains(&"a".to_string()), "{row}");
            // A verb that does not read the signal declines what is pending, with its reason.
            let mut declined = read_assumptions(Ok(vec![shaped("a", body)]), X1476_MODEL, &[], &[]);
            declined.decline_monitor("this form does not read the signal");
            assert_eq!(declined.every_one_applied(), first == "tie", "{row}");
            assert!(declined.pending.is_empty(), "{row}");
        }
        // On a design clocked on both edges nothing is left for the signal.
        let both_edges = format!("{X1476_MODEL}30 input 1 bad$fall\n");
        let read = read_assumptions(
            Ok(vec![shaped("a", "(en == 1) || (st == 0)")]),
            &both_edges,
            &[],
            &[],
        );
        assert!(
            read.pending.is_empty() && read.not_applied.len() == 1,
            "{read:?}"
        );

        // `sv verify-liveness`, `AG(st == 1 -> AF st == 0)`: (the row, the assumptions, the
        // verdict reported).
        let ante = parse_response_atom("st == 1").expect("request");
        let cons = parse_response_atom("st == 0").expect("grant");
        let liveness: [(&str, Vec<SourceAssumption>, LivenessVerdict); 6] = [
            (
                "no assumption: the request starves",
                vec![],
                LivenessVerdict::Violated,
            ),
            (
                "two ties",
                vec![shaped("a", "!(bad)"), shaped("b", "en")],
                LivenessVerdict::Holds,
            ),
            (
                "a tie and one behind the signal",
                vec![shaped("a", "!(bad)"), shaped("b", "(en == 1) || (st == 0)")],
                LivenessVerdict::Holds,
            ),
            (
                "one behind the signal that keeps the starving run",
                vec![shaped("a", "(bad == 0) || (st == 0)")],
                LivenessVerdict::Violated,
            ),
            (
                "one not applied",
                vec![
                    shaped("a", "!(bad)"),
                    shaped("b", "(!(rst_n)) || ((!(st == 1)) || [] (en))"),
                ],
                LivenessVerdict::Inconclusive,
            ),
            (
                "one no run keeps: a HOLDS under it would be about no run",
                vec![shaped("a", "(st == 1) && (en == 1)")],
                LivenessVerdict::Inconclusive,
            ),
        ];
        // The reset is held inactive by a pin, as a caller of the BTOR2 verb would hold it.
        let (held, _) = crate::adapter::btor2::pin::pin_inputs_to_constants(
            X1476_MODEL,
            &[("rst_n".to_string(), 1)],
        );
        for (row, assumptions, want) in liveness {
            let mut assumed = read_assumptions(Ok(assumptions), &held, &[], &[]);
            let model = assumed.liveness_model(&held);
            let (verdict, outcome) = assumed
                .decide_response(&model, &ante, &cons, &[], |m| {
                    response_liveness_rescue_atoms(m, &ante, &cons, false)
                })
                .unwrap_or_else(|| panic!("{row}: the monitor builds"));
            let (reported, outcome) = assumed.reported_liveness(verdict, outcome);
            assert_eq!(reported, want, "{row}: {:?}", assumed.not_applied);
            if reported != verdict {
                // Withheld: no deciding member and no counterexample is left beside it.
                assert_eq!(outcome.verdict, ReachVerdict::Unknown, "{row}");
                assert!(
                    outcome.reachable_by.is_empty() && outcome.trace.is_none(),
                    "{row}"
                );
            }
        }

        // `sv check-fsm`: every verdict withheld, every encoding the inventory decided moved
        // to `undecided`, when an assumption is not applied; untouched when all are.
        let check = || FsmCheck {
            registers: vec![
                FsmFinding {
                    register: "st".to_string(),
                    kind: RegisterKind::Fsm,
                    legal_encodings: vec![0, 1, 3],
                    verdict: PropertyVerdict::Violated,
                    notes: Vec::new(),
                },
                FsmFinding {
                    register: "st2".to_string(),
                    kind: RegisterKind::Fsm,
                    legal_encodings: vec![0, 1],
                    verdict: PropertyVerdict::Holds,
                    notes: Vec::new(),
                },
            ],
            liveness: Some(vec![FsmLivenessFinding {
                register: "st".to_string(),
                reset_value: Some(0),
                unreachable: vec![2],
                absorbing: vec![3],
                expected_terminal: Vec::new(),
                returns_to_reset: PropertyVerdict::Violated,
                undecided: vec![1],
                notes: Vec::new(),
            }]),
        };
        let mut tie = read_assumptions(Ok(vec![shaped("a", "!(bad)")]), X1476_MODEL, &[], &[]);
        tie.decline_monitor("ties only");
        let kept = tie.withhold_fsm(check());
        assert_eq!(kept.registers[0].verdict, PropertyVerdict::Violated);
        assert_eq!(tie.pins, [("bad".to_string(), 0)]);
        let mut more = read_assumptions(
            Ok(vec![shaped("a", "(en == 1) || (st == 0)")]),
            X1476_MODEL,
            &[],
            &[],
        );
        more.decline_monitor("ties only");
        let withheld = more.withhold_fsm(check());
        assert!(
            withheld
                .registers
                .iter()
                .all(|r| r.verdict == PropertyVerdict::Unknown),
            "{withheld:?}"
        );
        let inventory = &withheld.liveness.as_ref().expect("the inventory")[0];
        assert_eq!(inventory.returns_to_reset, PropertyVerdict::Unknown);
        assert!(inventory.unreachable.is_empty() && inventory.absorbing.is_empty());
        assert_eq!(inventory.undecided, [1, 2, 3]);
        assert_eq!(more.notes()[0].kind, ASSUMPTIONS_NOT_APPLIED);
    }

    /// mununu#1476 — `sv verify-recoverability` under an assumption that says more than a
    /// tie: `AG EF (st == 0)` on the runs that keep it, by the exact engine on the property
    /// `sv verify-auto` decides for the same source. The rows are the two ways an assumption
    /// changes the answer, the assumption no run keeps, and the controls.
    #[test]
    fn x1476_recoverability_is_decided_on_the_runs_the_assumptions_keep() {
        use crate::adapter::recoverability::{
            LadderStop, RecoverabilityEngine, apply_pins, verify_recoverability_explained,
            verify_recoverability_under_assumptions,
        };
        let a = x1476_invariant;
        // (the row, the assumptions, the verdict, behind the signal?, where it stopped)
        type Row<'a> = (
            &'a str,
            Vec<SourceAssumption>,
            PropertyVerdict,
            bool,
            Option<LadderStop>,
        );
        let rows: Vec<Row> = vec![
            (
                "no assumption: the trap is reachable",
                vec![],
                PropertyVerdict::Violated,
                false,
                None,
            ),
            (
                "a tie keeps the run out of the trap",
                vec![a("a", "!(bad)")],
                PropertyVerdict::Holds,
                false,
                None,
            ),
            (
                "the assumption removes the run into the trap",
                vec![a("a", "(bad == 0) || (st == 0)")],
                PropertyVerdict::Holds,
                true,
                None,
            ),
            (
                "a second one removes the way back",
                vec![
                    a("a", "(bad == 0) || (st == 0)"),
                    a("b", "(en == 0) || (st == 0)"),
                ],
                PropertyVerdict::Violated,
                true,
                None,
            ),
            (
                "a tie beside one behind the signal",
                vec![a("a", "!(bad)"), a("b", "(en == 0) || (st == 0)")],
                PropertyVerdict::Violated,
                true,
                None,
            ),
            (
                "no run keeps the assumption",
                vec![a("a", "(st == 1) && (en == 1)")],
                PropertyVerdict::Unknown,
                true,
                Some(LadderStop::AssumptionsNeverHold),
            ),
            (
                "one not applied beside one that is",
                vec![
                    a("a", "(bad == 0) || (st == 0)"),
                    a("b", "(!(rst_n)) || ((!(st == 1)) || [] (en))"),
                ],
                PropertyVerdict::Unknown,
                true,
                None,
            ),
        ];
        let resets = vec![("rst_n".to_string(), 1u64)];
        let exact = crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default();
        for (row, assumptions, want, behind_the_signal, stop) in rows {
            // The verb's own sequence ([`sv_verify_recoverability_explained`]).
            let mut assumed = read_assumptions(Ok(assumptions), X1476_MODEL, &resets, &[]);
            let tied = apply_pins(X1476_MODEL, &resets, &assumed.pins, &[]).expect("tied");
            let model = assumed.monitor_on(&tied.btor2, true);
            assert_eq!(!assumed.monitored.is_empty(), behind_the_signal, "{row}");
            let (verdict, mut attribution) = if assumed.monitored.is_empty() {
                verify_recoverability_explained(&tied.btor2, "st == 0", &[], &exact)
            } else {
                verify_recoverability_under_assumptions(&model, "st == 0", &[], &exact)
            }
            .unwrap_or_else(|e| panic!("{row}: {e}"));
            assert_eq!(attribution.engine, RecoverabilityEngine::Exact, "{row}");
            if stop.is_some() {
                assert_eq!(attribution.ladder_stop, stop, "{row}");
            }
            let reported = assumed.withhold(verdict, &mut attribution);
            assert_eq!(reported, want, "{row}: {:?}", assumed.not_applied);
        }
    }

    /// mununu#1464 beside mununu#1476 — an assumption that `sv verify-recoverability` applies
    /// through the signal `mununu_assume_ok` and that fixes the condition the design's reset
    /// reads: the runs that keep it never leave (or never pass through) that reset. What
    /// varies is what the assumption says of the reset condition `!rc[0]` of `cnt`, a counter
    /// that runs otherwise; `por` is another reset of the design, declared.
    ///
    /// | the assumption | the reset condition | `AG EF (cnt == 0)` | the note |
    /// |---|---|---|---|
    /// | `rc == 0` | true for ever | `unknown` (`holds` when only the signal was read) | `held-in-reset` |
    /// | `rc == 1`, `por` not declared | false for ever, `cnt` starts at 1 | `holds` | `reset-tied-not-declared` |
    /// | `rc != 3` | free | `holds` | none |
    #[test]
    fn x1464_x1476_a_reset_an_applied_assumption_ties_is_read_on_recoverability() {
        use crate::adapter::btor2::held_in_reset::{HELD_IN_RESET, RESET_TIED_NOT_DECLARED};
        use crate::adapter::recoverability::{
            apply_pins, request_notes, verify_recoverability_under_assumptions,
        };
        // `if (!rc[0]) cnt <= 0; else cnt <= cnt + 1;`, `if (!por) seen <= 0; else seen <= 1;`
        let design = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 2 rc\n4 input 1 por\n\
             5 state 2 cnt\n6 zero 2\n7 one 2\n8 init 2 5 7\n9 add 2 5 7\n10 slice 1 3 0 0\n\
             11 ite 2 10 9 6\n12 next 2 5 11\n13 state 1 seen\n14 next 1 13 4\n";
        let por = [("por".to_string(), 1u64)];
        let exact = crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default();
        for (assumption, resets, want, kind) in [
            (
                "rc == 0",
                &por[..],
                PropertyVerdict::Unknown,
                Some(HELD_IN_RESET),
            ),
            (
                "rc == 1",
                &por[..0],
                PropertyVerdict::Holds,
                Some(RESET_TIED_NOT_DECLARED),
            ),
            ("!(rc == 3)", &por[..], PropertyVerdict::Holds, None),
        ] {
            // The verb's own sequence ([`sv_verify_recoverability_explained`]).
            let mut assumed = read_assumptions(
                Ok(vec![x1476_invariant("a_rc", assumption)]),
                design,
                resets,
                &[],
            );
            let tied = apply_pins(design, resets, &assumed.pins, &[]).expect("tied");
            let model = assumed.monitor_on(&tied.btor2, !resets.is_empty());
            assert_eq!(assumed.monitored, ["a_rc"], "{assumption}");
            let mut notes = request_notes(&tied, resets, "cnt == 0", &[]);
            let (decided, _) =
                verify_recoverability_under_assumptions(&model, "cnt == 0", &[], &exact)
                    .unwrap_or_else(|e| panic!("{assumption}: {e}"));
            assert_eq!(decided, PropertyVerdict::Holds, "{assumption}: the engine");
            let reported =
                assumed.withhold_held_in_reset(decided, &model, "cnt == 0", resets, &mut notes);
            assert_eq!(reported, want, "{assumption}");
            let about: Vec<&str> = notes
                .iter()
                .map(|n| n.kind.as_str())
                .filter(|k| *k == HELD_IN_RESET || *k == RESET_TIED_NOT_DECLARED)
                .collect();
            assert_eq!(about, kind.into_iter().collect::<Vec<_>>(), "{assumption}");
        }
    }

    /// mununu#1498 — two designs of which the input `x` decides the next state, and `late`
    /// copies of `x`, each a cycle behind the one before. `x_seen` is the last copy (`x`
    /// itself with none). Returns the BTOR2 and the number of the first free line.
    ///
    /// - `trap`: `st` goes 0, 1, 0, 1 while `x` is low and to 3 for ever once `x` is high;
    /// - otherwise `st` is the inverse of the last `x`: 1 for ever while `x` is low.
    fn x1498_model(trap: bool, late: usize) -> (String, u32, u32) {
        let mut m = String::from(
            "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 x\n4 zero 1\n5 zero 2\n6 one 2\n\
             7 constd 2 3\n10 state 2 st\n11 init 2 10 5\n12 eq 1 10 5\n13 eq 1 10 7\n\
             14 ite 2 12 6 5\n15 ite 2 13 7 14\n16 ite 2 3 7 15\n17 ite 2 3 5 6\n",
        );
        m += &format!("18 next 2 10 {}\n", if trap { 16 } else { 17 });
        let (mut seen, mut n) = (3, 20);
        for i in 0..late {
            m += &format!(
                "{n} state 1 x{i}\n{} init 1 {n} 4\n{} next 1 {n} {seen}\n",
                n + 1,
                n + 2
            );
            seen = n;
            n += 3;
        }
        (m, seen, n)
    }

    /// mununu#1498 — the class: a state every continuation of which breaks an assumption later
    /// counted as one on which the assumptions hold. What varies: how many cycles pass between
    /// the choice that dooms the run and the break (none, 1, 2, 3, 5), which way the answer
    /// moves, the shape of the property, and who restricts the runs (the signal of the
    /// source's `assume` statements; `constraint` lines).
    ///
    /// `!x_seen` at every cycle says `x` is low at every cycle, whatever the distance. So the
    /// oracle of an answer about whole runs is the property on the same design with `x` tied
    /// low; an answer about prefixes (the documented reading of a safety VIOLATED and of a
    /// reached cover) depends on the distance and is written in the table.
    #[test]
    fn x1498_a_state_that_can_no_longer_keep_an_assumption_is_on_no_run() {
        use crate::adapter::btor2::assume_monitor::ASSUME_OK_SYMBOL;
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        use crate::adapter::recoverability::{
            verify_recoverability_explained, verify_recoverability_under_assumptions,
        };
        use crate::adapter::slang::assume_guarantee::{relativize, root_is_existential};
        let exact = crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default();
        let decide = |model: &str, formula: &str| {
            let formula = crate::mu_calculus::parser::parse(formula).expect("parses");
            exact_symbolic_verdict(model, &formula).expect("decides")
        };
        for trap in [true, false] {
            for late in [0usize, 1, 2, 3, 5] {
                let row = format!("trap {trap}, {late} cycles late");
                let (design, seen, free) = x1498_model(trap, late);
                let (tied, _) = crate::adapter::btor2::pin::pin_inputs_to_constants(
                    &design,
                    &[("x".into(), 0)],
                );
                let last = match late {
                    0 => "x".to_string(),
                    n => format!("x{}", n - 1),
                };
                let mut assumed = ReadAssumptions {
                    pending: vec![("a_x".into(), format!("nu X. ((!({last})) && [] X)"))],
                    ..Default::default()
                };
                let monitored = assumed.monitor_on(&design, false);
                assert_eq!(assumed.monitored, ["a_x"], "{row}");
                let constrained = format!(
                    "{design}{free} not 1 {seen}\n{} constraint {free}\n",
                    free + 1
                );

                // The recoverability verbs, on both ways to restrict the runs.
                let want = if trap {
                    PropertyVerdict::Holds
                } else {
                    PropertyVerdict::Violated
                };
                let (by_signal, _) =
                    verify_recoverability_under_assumptions(&monitored, "st == 0", &[], &exact)
                        .expect("decides");
                assert_eq!(by_signal, want, "the signal, {row}");
                let (by_constraint, _) =
                    verify_recoverability_explained(&constrained, "st == 0", &[], &exact)
                        .expect("decides");
                assert_eq!(by_constraint, want, "`constraint` lines, {row}");

                // Every shape a row of `sv verify-auto` has, guarded as it guards it.
                for whole_runs in [
                    "nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)",
                    "nu Y. ((mu X. ((st == 1) || <> X)) && [] Y)",
                    "nu Y. ((mu X. ((st != 3) || <> X)) && [] Y)",
                    "nu Y. (((!(st == 1)) || (mu X. ((st == 0) || <> X))) && [] Y)",
                    "mu Y. ((nu X. ((st == 1) && [] X)) || <> Y)",
                    "mu Y. ((nu X. ((st == 3) && [] X)) || <> Y)",
                    "mu Y. ((nu X. ((st != 0) && [] X)) || <> Y)",
                    "nu Y. ((mu X. ((st == 0) || [] X)) && [] Y)",
                    "nu Y. (((!(st == 3)) || (mu X. ((st == 0) || [] X))) && [] Y)",
                    "nu Y. (((!(st == 1)) || (mu X. ((st == 0) || [] X))) && [] Y)",
                    "nu Y. ((st != 3) && <> Y)",
                ] {
                    let guarded = relativize(
                        whole_runs,
                        ASSUME_OK_SYMBOL,
                        root_is_existential(whole_runs),
                    )
                    .expect("relativizes");
                    assert_eq!(
                        decide(&monitored, &guarded),
                        decide(&tied, whole_runs),
                        "{whole_runs}, {row}"
                    );
                }
                // The documented prefix reading: `st == 3` is seen the cycle after the choice,
                // and that cycle keeps the assumption when the copy it reads is 2 cycles late.
                let seen_first = trap && late >= 2;
                for (prefix, want) in [
                    ("nu X. ((!(st == 3)) && [] X)", !seen_first),
                    ("mu X. ((st == 3) || <> X)", seen_first),
                ] {
                    let guarded = relativize(prefix, ASSUME_OK_SYMBOL, root_is_existential(prefix))
                        .expect("relativizes");
                    assert_eq!(
                        decide(&monitored, &guarded) == ExactVerdict::Holds,
                        want,
                        "{prefix}, {row}"
                    );
                }

                // `sv verify-liveness`: the guarded response on the l2s reduction.
                for (request, grant) in [("st == 1", "st == 0"), ("st == 0", "st == 1")] {
                    let (ante, cons): (Atom, Atom) = (
                        parse_response_atom(request).expect("an atom"),
                        parse_response_atom(grant).expect("an atom"),
                    );
                    let (verdict, _) = assumed
                        .clone()
                        .decide_response(&monitored, &ante, &cons, &[], |_| {
                            panic!("decided under the assumptions")
                        })
                        .expect("builds");
                    let want = decide(&tied, &response_formula(&ante, &cons));
                    assert_eq!(
                        verdict == LivenessVerdict::Holds,
                        want == ExactVerdict::Holds,
                        "{request} -> {grant}, {row}: {verdict:?}"
                    );
                    assert_ne!(verdict, LivenessVerdict::Inconclusive, "{row}");
                }

                // `sv check-fsm --liveness` on a model with the restriction in it.
                if trap {
                    let inventory =
                        crate::adapter::fsm_scan::fsm_liveness_scan(&constrained, 8, &[], &[])
                            .expect("scans");
                    assert_eq!(inventory.len(), 1, "{row}: {inventory:?}");
                    assert!(inventory[0].absorbing.is_empty(), "{row}: {inventory:?}");
                    assert_eq!(
                        inventory[0].returns_to_reset,
                        PropertyVerdict::Holds,
                        "{row}"
                    );
                }
            }
        }
    }

    /// mununu#1498 — no run keeps the restriction for ever: no verdict, and the reason. The
    /// cases are how long a run goes on before it ends.
    #[test]
    fn x1498_constraints_no_run_keeps_give_no_verdict() {
        use crate::adapter::recoverability::{LadderStop, verify_recoverability_explained};
        let exact = crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions::default();
        for (last_value, late) in [(0u32, 0usize), (1, 1), (2, 2)] {
            // A counter that stops at 3, and a constraint that it is at most `last_value`.
            let model = format!(
                "1 sort bitvec 1\n2 sort bitvec 2\n3 zero 2\n4 one 2\n5 constd 2 3\n\
                 6 constd 2 {last_value}\n10 state 2 cnt\n11 init 2 10 3\n12 add 2 10 4\n\
                 13 eq 1 10 5\n14 ite 2 13 5 12\n15 next 2 10 14\n16 ulte 1 10 6\n\
                 17 constraint 16\n"
            );
            let (verdict, attribution) =
                verify_recoverability_explained(&model, "cnt == 0", &[], &exact).expect("answers");
            assert_eq!(verdict, PropertyVerdict::Unknown, "{late}");
            assert_eq!(
                attribution.ladder_stop,
                Some(LadderStop::ConstraintsNeverHold),
                "{late}"
            );
        }
    }

    /// mununu#1498 through the verb, on real lifts: an assumption on a copy of the input `n`
    /// cycles late. `stay`: `st` is 0 only the cycle after `x` was high, which the assumption
    /// excludes, so 0 is never reached again; `trap`: `st` is stuck at 3 once `x` was high, so
    /// on the runs left it always comes back to 0. Run in the image.
    #[test]
    #[ignore = "requires slang + sv2v + Yosys + z3 (use the mununu-sva docker image); run with --ignored"]
    fn e2e_x1498_recoverability_ignores_a_state_that_can_no_longer_keep_an_assumption() {
        for late in 1..=4usize {
            for (name, next, want) in [
                ("stay", "x ? 2'd0 : 2'd1", PropertyVerdict::Violated),
                (
                    "trap",
                    "(x || st == 2'd3) ? 2'd3 : (st == 2'd0 ? 2'd1 : 2'd0)",
                    PropertyVerdict::Holds,
                ),
            ] {
                let source = format!(
                    "module {name} (input logic clk, input logic rst_n, input logic x, \
                     output logic [1:0] q);\n\
                     \x20   logic [1:0] st; logic [{late}:0] seen;\n\
                     \x20   always_ff @(posedge clk or negedge rst_n)\n\
                     \x20       if (!rst_n) begin st <= 2'd0; seen <= '0; end\n\
                     \x20       else begin st <= {next}; seen <= {{seen[{}:0], x}}; end\n\
                     \x20   assign q = st;\n\
                     \x20   a_x: assume property (@(posedge clk) !seen[{}]);\n\
                     endmodule\n",
                    late - 1,
                    late - 1
                );
                let lifted = sv_verify_recoverability_explained(
                    &lift_of(&source),
                    "st == 0",
                    &[],
                    &[],
                    &[("rst_n".to_string(), 1)],
                )
                .expect("lifts and answers");
                assert_eq!(
                    lifted.result.0, want,
                    "{name}, {late} cycles late: {:?}",
                    lifted.result.1
                );
            }
        }
    }

    /// mununu#1410 through `sv verify-liveness`, on a real lift: a register that only the
    /// reset writes starts at any value on a verb that takes no reset declaration, and the
    /// report says so; one with an initializer does not. Run in the image.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang + z3); run by the e2e sweep"]
    fn e2e_x1410_a_liveness_violated_names_the_register_with_no_start_value() {
        for (init, free) in [("", true), (" = 1'b1", false)] {
            let source = format!(
                "module m (input logic clk, input logic rst_n, output logic q);\n\
                 \x20   logic st{init};\n\
                 \x20   always_ff @(posedge clk) if (!rst_n) st <= 1'b1;\n\
                 \x20   assign q = st;\nendmodule\n"
            );
            let one = sv_verify_liveness(&lift_of(&source), "st == 1", "st == 0")
                .unwrap_or_else(|e| panic!("{e}"));
            let all = sv_verify_liveness_all(&lift_of(&source), &["st == 1 => st == 0".into()])
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(one.result.0, LivenessVerdict::Violated);
            assert_eq!(all.result.0, LivenessVerdict::Violated);
            for notes in [&one.lift_notes, &all.lift_notes] {
                for kind in ["free-start-values", "property-reads-free-start"] {
                    assert_eq!(
                        notes.iter().any(|n| n.kind == kind),
                        free,
                        "`{init}` {kind}: {notes:?}"
                    );
                }
            }
        }
    }
}

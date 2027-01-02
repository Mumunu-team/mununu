//! Verify orchestrator (A2.4) — the public entry point that wires
//! [`crate::verify::config`], [`crate::verify::binding`], adapter
//! dispatch, [`crate::verify::assemble`], parsing, realization, and
//! μ-calculus evaluation into the [`VerifyReport`].
//!
//! ## Pipeline
//!
//! ```text
//! VerifyConfig + base_dir
//!     │
//!     ▼  validate()  — fail-fast on any ConfigIssue
//!     │
//!     ▼  AlphabetBinding::from_config()
//!     │
//!     ▼  for each [[sources]]:
//!     │     read files → dispatch adapter → AdapterOutput.ctxdsl
//!     │     apply per-source renamings  → SourceCtxdsl
//!     │
//!     ▼  assemble_unified_ctxdsl()      → assembled CTXDSL document
//!     │
//!     ▼  context_dsl::parse()           → main ContextDoc + props ContextDoc
//!     ▼  realize_context(main, &[props])→ RealizedContext
//!     │
//!     ▼  for each [[properties]]:
//!     │     resolve template (if any)   → concrete formula
//!     │     mu_calculus::evaluate_with_options → PropertyVerdict
//!     │
//!     ▼  VerifyReport
//! ```
//!
//! ## Adapter dispatch (today)
//!
//! The dispatch table currently understands two adapter names:
//!
//! - **`"ctxdsl"`** — pass-through. The source's file content is
//!   already CTXDSL; no translation needed. Useful for hand-authored
//!   protocol specs and for testing the orchestrator without dragging
//!   in real adapters.
//!
//! - **`"xstate"`** — uses [`crate::adapter::xstate::XStateAdapter`].
//!
//! Other adapters (`c-codesign`, `sv-rtl`, `tlsf`, `aiger`, `btor2`,
//! `promela`, `extraction`) are deferred to A2.5+ — they each require
//! adapter-option plumbing that maps the config's free-form
//! `[[sources]].options` table onto each adapter's strongly-typed
//! option struct, which is out of scope for the first orchestrator
//! slice. Calls with an unrecognised adapter return
//! [`VerifyError::UnknownAdapter`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::adapter::templates::{TemplateRef, TemplateRegistry};
use crate::adapter::xstate::XStateAdapter;
use crate::adapter::{AdapterOptions, FormatAdapter};
use crate::clts::IdStorage;
use crate::mu_calculus::{EvaluationOptions, evaluate_tri_with_options, evaluate_with_options};
use crate::verify::assemble::{
    AutomatonDiscovery, CompositionSpec, ResolvedProperty, SourceCtxdsl, assemble_unified_ctxdsl,
};
use crate::verify::binding::{AlphabetBinding, apply_renamings_to_ctxdsl};
use crate::verify::config::{PropertySection, VerifyConfig};
use crate::verify::register_map_rewriter::derive_sv_renamings_from_register_map;
use crate::verify::report::{
    CompositionInfo, PropertyFormulaSource, PropertyVerdict, SafetyCubeNote, SafetyCubeResult,
    SourceSummary, TraceStep, TraceTermination, TraceWitness, VerifyError, VerifyReport,
};

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Run the verify pipeline against `config` and produce a
/// [`VerifyReport`].
///
/// `base_dir` is the directory relative paths in the config resolve
/// against (typically the parent directory of the `verify.toml`).
pub fn verify_project(config: &VerifyConfig, base_dir: &Path) -> Result<VerifyReport, VerifyError> {
    // 1. Validate config.
    let issues = config.validate();
    if !issues.is_empty() {
        return Err(VerifyError::ConfigValidationFailed(issues));
    }

    // 2. Build alphabet binding.
    let binding =
        AlphabetBinding::from_config(config, base_dir).map_err(VerifyError::AlphabetBinding)?;
    let per_source_renamings = binding.per_source_renamings();
    // For RegisterMap binding, eagerly derive the SV-side renaming
    // table once — it's identical for every SV (`sv-rtl` / `sv-yosys`)
    // source under this binding. `None` when binding is Direct or
    // Renamings.
    let register_map_sv_renamings: Option<BTreeMap<String, String>> = match &binding {
        AlphabetBinding::RegisterMap { map, .. } => {
            Some(derive_sv_renamings_from_register_map(map))
        }
        _ => None,
    };

    // R4W-2 / R4W-3 (R.4 clustered-COI wiring) — harvest each property's
    // COI seed atoms + read the similarity floor *before* adapter
    // dispatch. The BTOR2 bit-blaster owns the per-module dep graph, so
    // these must reach it through `AdapterOptions` for the
    // joint-vs-clustered cone comparison to be computable. Properties
    // are resolved again (for real) in step 5; this early pass is
    // best-effort telemetry and never aborts the run.
    let cluster_coi = ClusterCoiInputs::from_config(config);

    // 3. For each source: read files, dispatch adapter, apply renamings.
    // Parameterised sources (`count >= 2`) expand to N instances
    // named `<id>_0` .. `<id>_<N-1>`. Each instance substitutes
    // `{instance_id}` in the file content with its full name before
    // the adapter sees it.
    let mut source_ctxdsls: Vec<SourceCtxdsl> = Vec::with_capacity(config.sources.len());
    let mut source_summaries: Vec<SourceSummary> = Vec::with_capacity(config.sources.len());
    for source in &config.sources {
        // btor2 sources are CUBE-ONLY when `safety_cube` is on: they carry a `bad`
        // obligation for `run_safety_cube_pass` (step 9), not a composable automaton —
        // the orchestrator has no btor2→automaton dispatch. Record a summary and skip.
        if config.project.safety_cube && source.adapter == "btor2" {
            source_summaries.push(SourceSummary {
                id: source.id.clone(),
                adapter: source.adapter.clone(),
                automaton: None,
                partition_summary: None,
                warnings: Vec::new(),
            });
            continue;
        }
        let primary_file = source
            .files
            .first()
            .expect("validator rejected empty files");
        let path = resolve_path(base_dir, primary_file);
        let raw_content =
            std::fs::read_to_string(&path).map_err(|source_err| VerifyError::SourceReadFailed {
                path: path.clone(),
                source: source_err,
            })?;
        let additional_files = read_additional_files(base_dir, source)?;

        let count = source.count.unwrap_or(1).max(1);
        let instances: Vec<(String, String)> = if count == 1 {
            vec![(source.id.clone(), raw_content.clone())]
        } else {
            (0..count)
                .map(|i| {
                    let instance_id = format!("{}_{}", source.id, i);
                    let substituted = raw_content.replace("{instance_id}", &instance_id);
                    (instance_id, substituted)
                })
                .collect()
        };

        for (instance_id, content) in instances {
            let (raw_ctxdsl, partition_summary, warnings) = dispatch_adapter(
                &source.adapter,
                &instance_id,
                &path,
                &content,
                &additional_files,
                &source.options,
                base_dir,
                &cluster_coi,
            )?;

            // Apply per-source renamings from the binding. The renamings
            // are keyed on the *original* source id (so users author
            // them once and they apply to every instance).
            let mut rewritten = match per_source_renamings.get(&source.id) {
                Some(renamings) if !renamings.is_empty() => {
                    apply_renamings_to_ctxdsl(&raw_ctxdsl, renamings)
                }
                _ => raw_ctxdsl,
            };
            if let Some(rm_renamings) = register_map_sv_renamings.as_ref()
                && is_sv_adapter(&source.adapter)
                && !rm_renamings.is_empty()
            {
                rewritten = apply_renamings_to_ctxdsl(&rewritten, rm_renamings);
            }

            source_ctxdsls.push(SourceCtxdsl {
                source_id: instance_id.clone(),
                ctxdsl: rewritten,
            });
            source_summaries.push(SourceSummary {
                id: instance_id,
                adapter: source.adapter.clone(),
                automaton: None,
                partition_summary,
                warnings,
            });
        }
    }

    // Cube-only project: every source was a btor2 safety-cube source (no composable
    // automaton). Composition + property evaluation both require ≥1 automaton, so return
    // the cube results directly instead of failing on an empty composition.
    if source_ctxdsls.is_empty() {
        let cube = if config.project.safety_cube {
            run_safety_cube_pass(config, base_dir)
        } else {
            SafetyCubePass::default()
        };
        return Ok(VerifyReport {
            project: config.project.name.clone(),
            sources: source_summaries,
            composition: CompositionInfo {
                semantics: config.composition.semantics.clone(),
                name: config.composition_name(),
                members: Vec::new(),
            },
            property_verdicts: Vec::new(),
            counterexample_max_steps: counterexample_max_steps(config),
            safety_cube_results: cube.results,
            safety_cube_notes: cube.notes,
        });
    }

    // R46-3 (R.4.6 per-cluster verification) — collect the
    // property→cluster-automaton routing any source emitted. The BTOR2
    // bit-blaster sets `PartitionSummary::cluster_routing` ONLY when the
    // joint design busted the state-bit cap and it fell back to
    // per-cluster verification (R46-2): the source's CTXDSL then declares
    // one automaton per cluster (`Circuit__cl0`, …) instead of a single
    // `Circuit`, and each manifest property must be routed to its
    // cluster's reduced model. On the joint path this map is empty and
    // property routing is unchanged.
    let property_cluster_routing: std::collections::HashMap<String, String> = source_summaries
        .iter()
        .filter_map(|s| s.partition_summary.as_ref())
        .filter_map(|ps| ps.cluster_routing.as_ref())
        .flat_map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())))
        .collect();

    // 4. Build CompositionSpec (resolve composition_name default).
    let composition = CompositionSpec {
        semantics: config.composition.semantics.clone(),
        members: config.composition.members.clone(),
        name: config.composition_name(),
    };

    // 5. Resolve properties — turn each `template` into a concrete
    // formula via the builtin registry; pass `formula` through as-is.
    let template_registry = TemplateRegistry::configured(&config.template_files(base_dir))
        .map_err(|e| VerifyError::TemplateInstantiationFailed {
            property: "(template catalog)".to_string(),
            message: e.to_string(),
        })?;
    let mut resolved_properties: Vec<ResolvedProperty> =
        Vec::with_capacity(config.properties.len());
    let mut property_formula_sources: Vec<PropertyFormulaSource> = Vec::new();
    // mununu#595 — a conditional property (a fairness template under `assumptions`) is
    // evaluated together with its NON-VACUITY GATE, `E_C G true` over the same target: an
    // assumption no path can satisfy makes every guarantee hold for nothing. The gate rides
    // along as one more assembled formula (named after the property, never reported on its
    // own) and is folded into the property's verdict as `fair_path_exists`.
    let mut gate_probes: Vec<ResolvedProperty> = Vec::new();
    let mut property_assumptions: Vec<Vec<String>> = Vec::new();
    for p in &config.properties {
        let (formula_text, source) = resolve_property_formula(p, &template_registry, config)?;
        // R46-3 — when per-cluster verification fired (R46-2), route this
        // property to its cluster's reduced automaton; otherwise fall back
        // to the manifest's `over` (or the composition default).
        let over = property_cluster_routing
            .get(&p.name)
            .cloned()
            .unwrap_or_else(|| config.resolve_over(p));
        if !p.assumptions.is_empty() {
            let assumptions = assumptions_for(p, config);
            gate_probes.push(ResolvedProperty {
                name: fair_gate_name(&p.name),
                formula: crate::verify::fairness::fair_path_exists(&assumptions),
                over: over.clone(),
            });
        }
        property_assumptions.push(p.assumptions.clone());
        resolved_properties.push(ResolvedProperty {
            name: p.name.clone(),
            formula: formula_text,
            over,
        });
        property_formula_sources.push(source);
    }
    let assembled_properties: Vec<ResolvedProperty> = resolved_properties
        .iter()
        .cloned()
        .chain(gate_probes.iter().cloned())
        .collect();

    // 6. Assemble the unified CTXDSL document.
    let assembled = assemble_unified_ctxdsl(
        &config.project.name,
        &source_ctxdsls,
        &composition,
        &assembled_properties,
        &AutomatonDiscovery::FirstAutomaton,
    )
    .map_err(VerifyError::Assemble)?;

    // Backfill SourceSummary.automaton now that we know the
    // composition's resolved members (FirstAutomaton strategy reads
    // them from each source's CTXDSL — re-derive here for the
    // report). `derive_resolved_member_names` returns the full
    // expansion list per member entry so `<src>.*` wildcards land
    // in `composition_info.members` correctly.
    let resolved_members =
        derive_resolved_member_names(&source_ctxdsls, &config.composition.members);
    for s in &mut source_summaries {
        // SourceSummary.automaton holds the *primary* automaton of
        // the source. For wildcard expansions (`<src>.*`) the user
        // sees the first automaton; the full list lives in
        // CompositionInfo.members.
        s.automaton = resolved_members
            .iter()
            .find(|(k, _)| k.trim_end_matches(".*") == s.id)
            .and_then(|(_, names)| names.first().cloned());
    }
    let composition_info = CompositionInfo {
        semantics: composition.semantics.clone(),
        name: composition.name.clone(),
        members: composition
            .members
            .iter()
            .filter_map(|id| resolved_members.get(id).cloned())
            .flatten()
            .collect(),
    };

    // 7. Parse + realize.
    let (main_text, props_text) = split_main_and_props(&assembled);
    let main_doc = crate::context_dsl::parse(&main_text).map_err(|e| {
        VerifyError::AssembledCtxdslParseFailed {
            message: e.to_string(),
            snippet: snippet_around_error(&main_text, &e.to_string()),
        }
    })?;
    let sidecar_docs = if let Some(props) = props_text.as_deref() {
        let sidecar = crate::context_dsl::parse(props).map_err(|e| {
            VerifyError::AssembledCtxdslParseFailed {
                message: e.to_string(),
                snippet: snippet_around_error(props, &e.to_string()),
            }
        })?;
        vec![sidecar]
    } else {
        Vec::new()
    };
    let realized = crate::context_dsl::realize_context(&main_doc, &sidecar_docs).map_err(|e| {
        VerifyError::RealizeFailed {
            message: e.to_string(),
        }
    })?;

    // 8. Evaluate each property.
    let max_steps = counterexample_max_steps(config);
    let mut property_verdicts: Vec<PropertyVerdict> = Vec::with_capacity(resolved_properties.len());
    for (idx, p) in resolved_properties.iter().enumerate() {
        let mut verdict = evaluate_one_property(
            &realized,
            &p.name,
            &p.over,
            property_formula_sources[idx].clone(),
            &p.formula,
            max_steps,
        )?;
        // mununu#595 — a conditional verdict carries its assumptions and its gate.
        if !property_assumptions[idx].is_empty() {
            let gate_name = fair_gate_name(&p.name);
            let gate = gate_probes
                .iter()
                .find(|g| g.name == gate_name)
                .expect("a conditional property has its gate probe");
            let gate_verdict = evaluate_one_property(
                &realized,
                &gate.name,
                &gate.over,
                PropertyFormulaSource::Inline,
                &gate.formula,
                0,
            )?;
            verdict.assumptions = property_assumptions[idx].clone();
            verdict.fair_path_exists = Some(gate_verdict.satisfied());
        }
        property_verdicts.push(verdict);
    }

    // 9. Opt-in KMTS safety-cube pass (`safety_cube = true`): run `AG ¬bad` (cube +
    //    emergent-K discovery) on each `btor2` source carrying a `bad` obligation.
    let cube = if config.project.safety_cube {
        run_safety_cube_pass(config, base_dir)
    } else {
        SafetyCubePass::default()
    };

    Ok(VerifyReport {
        project: config.project.name.clone(),
        sources: source_summaries,
        composition: composition_info,
        property_verdicts,
        counterexample_max_steps: max_steps,
        safety_cube_results: cube.results,
        safety_cube_notes: cube.notes,
    })
}

/// mununu#594 — the counterexample witness's step cap for this run: the config's (set in
/// `verify.toml`, or by the CLI flag / API field that override it), else the default.
fn counterexample_max_steps(config: &VerifyConfig) -> usize {
    config
        .counterexample_max_steps
        .unwrap_or(crate::verify::report::DEFAULT_COUNTEREXAMPLE_MAX_STEPS)
        .max(1)
}

/// The opt-in `safety_cube` pass — run the KMTS 3-valued safety cube (`AG ¬bad`) on every
/// source that carries a safety obligation:
///
/// - **`btor2`** sources — the file already *is* the BTOR2 (cube-only; skipped in
///   dispatch). Run [`crate::adapter::recoverability::verify_safety_scalable`]
///   (enumeration plus the emergent-K interpolation discovery) directly; one result per
///   source (`property = None`). A source with no `bad` node returns `Err` → skipped.
/// - **`sv-yosys`** (/ `yosys`) sources — route through [`verify_auto`], whose **slang**
///   front-end parses each `assert property` into a cube obligation *independently of
///   sv2v* (the sv2v flatten silently drops SVA — see the CLAUDE.md `mununu-sva` rule).
///   One result **per SVA assertion** (its slang name in `property`). These sources ALSO
///   compose normally — the cube is an additional per-assertion safety check.
///   **Requires slang** (a subprocess tool absent on bare hosts): when slang is missing
///   `verify_auto` errors and the source is skipped with a log line, so this path is validated in
///   the `mununu-sva` image, never on the host.
///
/// Best-effort and side-channel to property evaluation: an unreadable file, an absent
/// tool, a lift failure, or a `bad`-less design is skipped (a failed run is logged; the report
/// does not say it, mununu#1343), so the pass never aborts the run. Parameterised sources (`count >= 2`) are not expanded here.
fn run_safety_cube_pass(config: &VerifyConfig, base_dir: &Path) -> SafetyCubePass {
    let mut out = SafetyCubePass::default();
    for src in &config.sources {
        match src.adapter.as_str() {
            "btor2" => {
                for file in &src.files {
                    out.results
                        .push(btor2_safety_cube_result(src, file, base_dir));
                }
            }
            "sv-yosys" | "yosys" => sv_safety_cube_results(src, base_dir, &mut out),
            // Another adapter's source has no `bad` obligation and no SVA: not this pass's.
            _ => continue,
        }
    }
    out
}

/// What the safety-cube pass adds to the report.
#[derive(Debug, Default)]
struct SafetyCubePass {
    results: Vec<SafetyCubeResult>,
    notes: Vec<SafetyCubeNote>,
}

/// The row of a source the pass could not run on (mununu#1225, mununu#1343): `skipped`, with
/// the reason. It used to be no row and a line in the log.
fn skipped_cube_source(source_id: &str, file: &Path, reason: String) -> SafetyCubeResult {
    SafetyCubeResult {
        source_id: source_id.to_string(),
        file: file.display().to_string(),
        property: None,
        verdict: "skipped".to_string(),
        reason: Some(reason),
    }
}

/// The cube's row for one file of a `btor2` source: its verdict with the cube's own reason,
/// or a `skipped` row when the file cannot be read or is not a design with a `bad` property.
fn btor2_safety_cube_result(
    src: &crate::verify::config::SourceSection,
    file: &Path,
    base_dir: &Path,
) -> SafetyCubeResult {
    let content = match std::fs::read_to_string(base_dir.join(file)) {
        Ok(content) => content,
        Err(e) => {
            return skipped_cube_source(&src.id, file, format!("the file could not be read: {e}"));
        }
    };
    match crate::adapter::recoverability::verify_safety_cube(&content) {
        Ok((verdict, reason)) => SafetyCubeResult {
            source_id: src.id.clone(),
            file: file.display().to_string(),
            property: None,
            verdict: verdict.as_str().to_string(),
            reason,
        },
        Err(e) => skipped_cube_source(&src.id, file, e),
    }
}

/// Run the slang SVA front-end + cube ([`verify_auto`]) on one `sv-yosys` source and add its
/// per-assertion outcomes, each with the reason on its row, and the run's notes
/// (mununu#1343). A source that cannot be run (an unreadable file, an unreadable `resets`,
/// an absent or failed toolchain, no assertion) adds one `skipped` row with the reason.
fn sv_safety_cube_results(
    src: &crate::verify::config::SourceSection,
    base_dir: &Path,
    out: &mut SafetyCubePass,
) {
    use crate::adapter::slang::verify_auto::VerifyAutoOptions;
    use crate::planner::verify_auto;

    let Some(primary) = src.files.first() else {
        out.results.push(skipped_cube_source(
            &src.id,
            Path::new(""),
            "the source lists no file".to_string(),
        ));
        return;
    };
    // Stage every declared file as an in-memory SV source (name, content).
    let mut sources: Vec<(String, String)> = Vec::with_capacity(src.files.len());
    for f in &src.files {
        let body = match std::fs::read_to_string(base_dir.join(f)) {
            Ok(body) => body,
            Err(e) => {
                out.results.push(skipped_cube_source(
                    &src.id,
                    f,
                    format!("the file could not be read: {e}"),
                ));
                return;
            }
        };
        let name = f
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("source.sv")
            .to_string();
        sources.push((name, body));
    }
    let additional_sources: Vec<(String, String)> = sources.iter().skip(1).cloned().collect();
    let top = src
        .options
        .get("top")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let yopts = crate::adapter::yosys::YosysOptions {
        top,
        additional_sources,
        ..Default::default()
    };
    // mununu#1339 — the source declares its resets (`options.resets`); nothing is inferred.
    // An unreadable declaration is a validation issue (`ConfigIssue::SourceResetsUnreadable`),
    // refused on the CLI and over HTTP before this pass runs; the arm below is for a caller
    // that skipped the validation.
    let resets = match super::config::declared_resets(&src.options) {
        Ok(resets) => resets,
        Err(message) => {
            tracing::warn!(source = %src.id, %message, "sv-yosys source: unreadable `resets`");
            out.results.push(skipped_cube_source(
                &src.id,
                primary,
                format!("the source's `resets` option could not be read: {message}"),
            ));
            return;
        }
    };
    let opts = VerifyAutoOptions {
        resets,
        ..Default::default()
    };
    let report = match verify_auto(&sources, &yopts, &opts) {
        Ok(report) => report,
        Err(e) => {
            tracing::warn!(source = %src.id, message = %e.message, "sv-yosys source: no verdicts");
            out.results
                .push(skipped_cube_source(&src.id, primary, e.message));
            return;
        }
    };
    if report.properties.is_empty() && report.unsupported.is_empty() {
        out.results.push(skipped_cube_source(
            &src.id,
            primary,
            "the source has no assertion the run could check".to_string(),
        ));
    }
    out.results.extend(cube_rows(&src.id, primary, &report));
    out.notes
        .extend(report.notes.iter().map(|n| SafetyCubeNote {
            source_id: src.id.clone(),
            kind: n.kind.clone(),
            level: n.level.label().to_string(),
            summary: n.summary.clone(),
            detail: n.detail.clone(),
            property: n.property.clone(),
        }));
}

/// The rows of one `sv-yosys` source in the project report: every property of its
/// `sv verify-auto` run, and every assertion that run could not translate, which is a property of
/// the source that was not checked (mununu#1525; until then it was in neither list).
fn cube_rows(
    source_id: &str,
    file: &Path,
    report: &crate::adapter::slang::verify_auto::AutoVerifyReport,
) -> Vec<SafetyCubeResult> {
    use crate::adapter::slang::verify_auto::VerifyOutcome;
    let row = |name: &str, verdict: &str, reason: Option<String>| SafetyCubeResult {
        source_id: source_id.to_string(),
        file: file.display().to_string(),
        property: Some(name.to_string()),
        verdict: verdict.to_string(),
        reason,
    };
    report
        .properties
        .iter()
        .map(|p| {
            let reason = match &p.outcome {
                VerifyOutcome::Skipped { reason } => Some(reason.clone()),
                VerifyOutcome::Unknown { .. } => {
                    p.bottom_reason.as_ref().map(|r| r.tag().to_string())
                }
                VerifyOutcome::Holds | VerifyOutcome::Violated { .. } => None,
            };
            row(&p.name, p.outcome.label(), reason)
        })
        .chain(
            report
                .unsupported
                .iter()
                .map(|(name, why)| row(name, "skipped", Some(format!("not translated: {why}")))),
        )
        .collect()
}

// ---------------------------------------------------------------------------
// Inspection (alphabet + state-predicate introspection — plan Part 6 item 3)
// ---------------------------------------------------------------------------

/// Per-automaton snapshot produced by [`inspect_project`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutomatonInspection {
    /// Resolved automaton name (e.g. the CTXDSL identifier after
    /// adapter dispatch + assembly).
    pub name: String,
    /// Source id whose adapter emitted this automaton, when known.
    pub source_id: Option<String>,
    /// Alphabet (union of controllable + internal + uncontrollable
    /// labels) the automaton participates in.
    pub alphabet: Vec<String>,
    /// State names declared on this automaton.
    pub states: Vec<String>,
    /// Initial-state names.
    pub initial_states: Vec<String>,
}

/// Composition-level snapshot.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompositionInspection {
    /// Composition info (semantics, name, resolved members) as it
    /// appears in [`VerifyReport`].
    pub info: CompositionInfo,
    /// Union of every member's alphabet — the labels that can appear
    /// in property formulas referencing the composition.
    pub alphabet: Vec<String>,
    /// Names of the realized composition CLTS's states. Empty when
    /// the realiser does not eagerly materialise the composed CLTS
    /// (some compositions are evaluated symbolically).
    pub state_names: Vec<String>,
    /// Names of declared per-state predicates the composition
    /// exposes (from CTXDSL `predicates { … }` blocks). Useful as a
    /// "what can I write in a mu-calculus formula" list.
    pub predicate_names: Vec<String>,
}

/// Report produced by [`inspect_project`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct InspectionReport {
    pub project: String,
    pub sources: Vec<SourceSummary>,
    /// One entry per realized automaton (per-source + the composition
    /// member resolution).
    pub automata: Vec<AutomatonInspection>,
    /// Composition-level alphabet + state-predicate listing.
    pub composition: CompositionInspection,
}

/// Run the verify pipeline through realize, then return an
/// introspection report covering each realized automaton's alphabet,
/// states, and the composition-level alphabet + predicate listing.
///
/// **Skips property evaluation entirely** — use this to discover what
/// labels and state predicates the realized context exposes before
/// authoring property formulas. Closes plan Part 6 item 3 (and Part
/// 2 automation gap #2).
///
/// Reuses every step of [`verify_project`] up to and including the
/// realize step.
pub fn inspect_project(
    config: &VerifyConfig,
    base_dir: &Path,
) -> Result<InspectionReport, VerifyError> {
    // 1. Validate config.
    let issues = config.validate();
    if !issues.is_empty() {
        return Err(VerifyError::ConfigValidationFailed(issues));
    }

    // 2. Alphabet binding (same as verify_project).
    let binding =
        AlphabetBinding::from_config(config, base_dir).map_err(VerifyError::AlphabetBinding)?;
    let per_source_renamings = binding.per_source_renamings();
    // SV-side renaming table (identical for every `sv-rtl` / `sv-yosys`
    // source); `None` for Direct / Renamings bindings.
    let register_map_sv_renamings: Option<BTreeMap<String, String>> = match &binding {
        AlphabetBinding::RegisterMap { map, .. } => {
            Some(derive_sv_renamings_from_register_map(map))
        }
        _ => None,
    };

    // 3. Per-source dispatch + renaming + parameterised-instance
    // expansion (same as verify_project).
    let mut source_ctxdsls: Vec<SourceCtxdsl> = Vec::with_capacity(config.sources.len());
    let mut source_summaries: Vec<SourceSummary> = Vec::with_capacity(config.sources.len());
    for source in &config.sources {
        let primary_file = source
            .files
            .first()
            .expect("validator rejected empty files");
        let path = resolve_path(base_dir, primary_file);
        let raw_content =
            std::fs::read_to_string(&path).map_err(|source_err| VerifyError::SourceReadFailed {
                path: path.clone(),
                source: source_err,
            })?;
        let additional_files = read_additional_files(base_dir, source)?;
        let count = source.count.unwrap_or(1).max(1);
        let instances: Vec<(String, String)> = if count == 1 {
            vec![(source.id.clone(), raw_content.clone())]
        } else {
            (0..count)
                .map(|i| {
                    let instance_id = format!("{}_{}", source.id, i);
                    let substituted = raw_content.replace("{instance_id}", &instance_id);
                    (instance_id, substituted)
                })
                .collect()
        };
        for (instance_id, content) in instances {
            // Inspection never resolves properties (step 5 is a no-op),
            // so there are no clustered-COI inputs — pass the empty
            // default. The bit-blaster then skips the clustered-COI
            // comparison (legacy intrinsic-seed-only behaviour).
            let (raw_ctxdsl, partition_summary, warnings) = dispatch_adapter(
                &source.adapter,
                &instance_id,
                &path,
                &content,
                &additional_files,
                &source.options,
                base_dir,
                &ClusterCoiInputs::default(),
            )?;
            let mut rewritten = match per_source_renamings.get(&source.id) {
                Some(renamings) if !renamings.is_empty() => {
                    apply_renamings_to_ctxdsl(&raw_ctxdsl, renamings)
                }
                _ => raw_ctxdsl,
            };
            if let Some(rm_renamings) = register_map_sv_renamings.as_ref()
                && is_sv_adapter(&source.adapter)
                && !rm_renamings.is_empty()
            {
                rewritten = apply_renamings_to_ctxdsl(&rewritten, rm_renamings);
            }
            source_ctxdsls.push(SourceCtxdsl {
                source_id: instance_id.clone(),
                ctxdsl: rewritten,
            });
            source_summaries.push(SourceSummary {
                id: instance_id,
                adapter: source.adapter.clone(),
                automaton: None,
                partition_summary,
                warnings,
            });
        }
    }

    // 4. CompositionSpec.
    let composition = CompositionSpec {
        semantics: config.composition.semantics.clone(),
        members: config.composition.members.clone(),
        name: config.composition_name(),
    };

    // 5. NO property resolution — the whole point of inspection is to
    //    let the user discover what they CAN write in a property
    //    before authoring it.
    let resolved_properties: Vec<ResolvedProperty> = Vec::new();

    // 6. Assemble.
    let assembled = assemble_unified_ctxdsl(
        &config.project.name,
        &source_ctxdsls,
        &composition,
        &resolved_properties,
        &AutomatonDiscovery::FirstAutomaton,
    )
    .map_err(VerifyError::Assemble)?;
    let resolved_members =
        derive_resolved_member_names(&source_ctxdsls, &config.composition.members);
    for s in &mut source_summaries {
        s.automaton = resolved_members
            .iter()
            .find(|(k, _)| k.trim_end_matches(".*") == s.id)
            .and_then(|(_, names)| names.first().cloned());
    }
    let composition_info = CompositionInfo {
        semantics: composition.semantics.clone(),
        name: composition.name.clone(),
        members: composition
            .members
            .iter()
            .filter_map(|id| resolved_members.get(id).cloned())
            .flatten()
            .collect(),
    };

    // 7. Parse + realize.
    let (main_text, props_text) = split_main_and_props(&assembled);
    let main_doc = crate::context_dsl::parse(&main_text).map_err(|e| {
        VerifyError::AssembledCtxdslParseFailed {
            message: e.to_string(),
            snippet: snippet_around_error(&main_text, &e.to_string()),
        }
    })?;
    let sidecar_docs = if let Some(props) = props_text.as_deref() {
        let sidecar = crate::context_dsl::parse(props).map_err(|e| {
            VerifyError::AssembledCtxdslParseFailed {
                message: e.to_string(),
                snippet: snippet_around_error(props, &e.to_string()),
            }
        })?;
        vec![sidecar]
    } else {
        Vec::new()
    };
    let realized = crate::context_dsl::realize_context(&main_doc, &sidecar_docs).map_err(|e| {
        VerifyError::RealizeFailed {
            message: e.to_string(),
        }
    })?;

    // 8. Build the introspection report. Map every emitted automaton
    // back to its originating source. Wildcards (`<src>.*`) and bare
    // entries both contribute multiple automaton-to-source mappings.
    let source_by_automaton: BTreeMap<String, String> = resolved_members
        .iter()
        .flat_map(|(member_entry, names)| {
            let src = member_entry.trim_end_matches(".*").to_string();
            names.iter().map(move |n| (n.clone(), src.clone()))
        })
        .collect();
    let mut automata_inspections: Vec<AutomatonInspection> = Vec::new();
    for clts_name in realized.context.clts_names() {
        if let Some(clts) = realized.context.clts(&clts_name) {
            let mut alphabet = clts.alphabet();
            alphabet.sort();
            let states: Vec<String> = clts
                .states()
                .filter_map(|sid| clts.state_name(sid).map(String::from))
                .collect();
            let initial_states: Vec<String> = clts
                .initial_states()
                .iter()
                .filter_map(|sid| clts.state_name(*sid).map(String::from))
                .collect();
            automata_inspections.push(AutomatonInspection {
                name: clts_name.clone(),
                source_id: source_by_automaton.get(&clts_name).cloned(),
                alphabet,
                states,
                initial_states,
            });
        }
    }

    let composition_alphabet: Vec<String> = {
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for a in &automata_inspections {
            for lab in &a.alphabet {
                seen.insert(lab.clone());
            }
        }
        seen.into_iter().collect()
    };
    let composition_states: Vec<String> = realized
        .context
        .clts(&composition_info.name)
        .map(|c| {
            c.states()
                .filter_map(|sid| c.state_name(sid).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let predicate_names: Vec<String> = realized
        .predicates
        .values()
        .flat_map(|preds| preds.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    Ok(InspectionReport {
        project: config.project.name.clone(),
        sources: source_summaries,
        automata: automata_inspections,
        composition: CompositionInspection {
            info: composition_info,
            alphabet: composition_alphabet,
            state_names: composition_states,
            predicate_names,
        },
    })
}

// ---------------------------------------------------------------------------
// Adapter dispatch
// ---------------------------------------------------------------------------

/// Translate a single source file via the adapter named in the config.
///
/// Recognised adapter names:
///
/// - `"ctxdsl"` — pass-through; `content` is already CTXDSL.
/// - `"xstate"` — uses [`XStateAdapter`].
/// - `"sv-yosys"` — the **sole** SystemVerilog route (the native
///   `sv-rtl` parser path was removed in S.2b). KMTS SV via
///   [`crate::adapter::yosys::translate_sv`]
///   (sv2v→Yosys→BTOR2→bit-blast, carrying the MIG-1/MIG-2 soundness
///   fixes). The SV adapter has its own per-source sidecar conventions
///   (`.mununu.json` next to the `.sv` file). Requires `yosys` on PATH.
///   `multi_module = true` (+ optional `top`) asks for the per-module
///   composition: each instance lifted as the design elaborates it, the
///   top's own logic as a component of its own, composed on the top's nets.
/// - `"crewai"` — uses [`crate::adapter::crewai::CrewaiAdapter`].
///   Per-agent automata + sequential supervisor + asynchronous
///   composition. Options currently ignored.
/// - `"langgraph"` — uses
///   [`crate::adapter::langgraph::LangGraphAdapter`]. Nodes → states,
///   edges → `node_<from>_enter` transitions. Options currently
///   ignored.
/// - `"extraction"` — uses [`ExtractionAdapter`]. Options:
///   `mode = "fixed" | "vulnerable" | "both"` (default `"both"`).
/// - `"c-codesign"` — uses [`extract_c_via_llvm`] (LLVM IR via
///   clang), wraps each function's synthesised `automaton_ctxdsl`
///   into a `context FwSource { … }` block. Options:
///   `register_map = <PATH>` (required for `synthesize_automaton`),
///   `synthesize_automaton = bool` (default `true`),
///   `cmsis_stubs = bool` (default `true`), `include_paths =
///   [string]`, `defines = [string]`, `clang = <PATH>`.
///
/// Other adapters return [`VerifyError::UnknownAdapter`].
/// Phase A.3 step 3.6 — adapter dispatch returns both the CTXDSL text
/// **and** the partition summary the adapter populated on its
/// `AdapterOutput`. The orchestrator threads the summary onto the
/// source's `SourceSummary` so the `VerifyReport` surfaces COI
/// telemetry per source.
// R4W-2/R4W-3 added the clustered-COI inputs as an 8th argument; the
// dispatch context is a flat list of independent inputs (adapter name,
// ids, paths, options) rather than a cohesive struct, so an allow is the
// right call here — matching the precedent on the other multi-input
// dispatch / realize helpers in this crate.
/// What a source's translation hands the orchestrator: the CTXDSL text, the auto-partition
/// telemetry when the adapter ran it, and the adapter's warnings — what it did less than asked,
/// in its own words — which the per-source report carries (mununu#1106 item 3).
type Dispatched = (
    String,
    Option<crate::adapter::partition::PartitionSummary>,
    Vec<String>,
);

#[allow(clippy::too_many_arguments)]
fn dispatch_adapter(
    adapter: &str,
    source_id: &str,
    file_path: &Path,
    content: &str,
    additional_files: &[(PathBuf, String)],
    options: &std::collections::BTreeMap<String, toml::Value>,
    base_dir: &Path,
    // R4W-2/R4W-3 — manifest clustered-COI inputs (per-property seeds +
    // similarity floor) for the comparison telemetry. Consumed only by
    // the `sv-yosys` (BTOR2) route, which owns the dep graph; other
    // adapters ignore it. Empty default on the inspection path (no
    // property resolution there).
    cluster_coi: &ClusterCoiInputs,
) -> Result<Dispatched, VerifyError> {
    // mununu#1106 item 3 — the adapter's warnings travel with the CTXDSL: `to_pair` used to keep
    // the text and the partition summary and DROP `out.warnings`, so a construct an adapter
    // left out reached the log at best and the report never.
    let to_triple = |out: crate::adapter::AdapterOutput| {
        (
            out.ctxdsl,
            out.partition_summary,
            out.warnings.into_iter().map(|w| w.message).collect(),
        )
    };
    let err_for = |adapter: &str, source_id: &str, err: crate::adapter::AdapterError| {
        VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: adapter.to_string(),
            message: err.to_string(),
        }
    };

    match adapter {
        "ctxdsl" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            Ok((content.to_string(), None, Vec::new()))
        }
        "xstate" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            let opts = AdapterOptions::default();
            XStateAdapter::translate(content, &opts)
                .map(to_triple)
                .map_err(|err| err_for(adapter, source_id, err))
        }
        // The sole SystemVerilog route (S.2b removed the native `sv-rtl`
        // parser path). Runs the sv2v→Yosys-per-module→BTOR2→bit-blast
        // chain (`yosys::translate_sv`), carrying the MIG-1 (Ignored /
        // auto-COI) + MIG-2 (OOB-sink) soundness fixes. Single-module by
        // default. The source option `multi_module = true` (+ optional
        // `top`) asks for the per-module composition driven from the top
        // netlist.
        // Requires `yosys` on PATH; absence surfaces as an
        // `AdapterTranslationFailed` (locate_yosys error), not silently.
        // `"sv-yosys"`, by the constant the option's reader is keyed on (`multi_module = true`
        // is read for this adapter alone): the arm that reaches the reader and the reader name
        // the same adapter.
        crate::verify::config::PER_MODULE_COMPOSITION_ADAPTER => dispatch_sv_yosys(
            source_id,
            content,
            additional_files,
            options,
            base_dir,
            cluster_coi,
        ),
        "crewai" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            let opts = AdapterOptions::default();
            crate::adapter::crewai::CrewaiAdapter::translate(content, &opts)
                .map(to_triple)
                .map_err(|err| err_for(adapter, source_id, err))
        }
        "langgraph" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            let opts = AdapterOptions::default();
            crate::adapter::langgraph::LangGraphAdapter::translate(content, &opts)
                .map(to_triple)
                .map_err(|err| err_for(adapter, source_id, err))
        }
        "microcode" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            let opts = AdapterOptions::default();
            crate::adapter::microcode::MicrocodeAdapter::translate(content, &opts)
                .map(to_triple)
                .map_err(|err| err_for(adapter, source_id, err))
        }
        "extraction" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            let mode = options
                .get("mode")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let opts = AdapterOptions {
                mode,
                ..AdapterOptions::default()
            };
            crate::adapter::extraction::ExtractionAdapter::translate(content, &opts)
                .map(to_triple)
                .map_err(|err| err_for(adapter, source_id, err))
        }
        "c-codesign" => {
            warn_unused_additional_files(adapter, source_id, additional_files);
            // mununu#1405 — what the extraction dropped travels with the source, as every
            // other adapter's warnings do (mununu#1106 item 3).
            dispatch_c_codesign(source_id, file_path, options, base_dir)
                .map(|(ctxdsl, warnings)| (ctxdsl, None, warnings))
        }
        other => Err(VerifyError::UnknownAdapter {
            source_id: source_id.to_string(),
            adapter: other.to_string(),
        }),
    }
}

/// The `[[sources]].adapter` values the dispatch above routes — the candidates an "unknown
/// adapter" refusal lists (mununu#1121). Kept beside the match it mirrors.
pub const DISPATCH_ADAPTERS: &[&str] = &[
    "c-codesign",
    "crewai",
    "ctxdsl",
    "extraction",
    "langgraph",
    "microcode",
    "sv-yosys",
    "xstate",
];

/// Emit a `tracing::warn!` line per dropped additional file when a
/// single-file adapter is given more than one input. The verify
/// pipeline accepts the over-specified `files = [...]` list but only
/// the primary file reaches the adapter; this notice tells the user
/// the extras were dropped so they don't silently misinterpret the
/// model.
///
/// Today every adapter except `sv-yosys` is single-file; the framework
/// only honours multi-file on the `sv-yosys` multi-module path
/// (`multi_module = true`), where the additional files are the
/// submodule sources the top instantiates.
fn warn_unused_additional_files(
    adapter: &str,
    source_id: &str,
    additional_files: &[(PathBuf, String)],
) {
    if additional_files.is_empty() {
        return;
    }
    let names: Vec<String> = additional_files
        .iter()
        .map(|(p, _)| p.display().to_string())
        .collect();
    tracing::warn!(
        adapter,
        source_id,
        dropped = names.join(", ").as_str(),
        "verify: source's `files = [...]` listed {} additional file(s); adapter `{}` only consumes one — extras dropped: {}",
        additional_files.len(),
        adapter,
        names.join(", "),
    );
}

/// The SV peripheral adapter (`sv-yosys`) that consumes the
/// register-map SV-side renaming table. The KMTS route emits
/// `<signal>_<value>` labels (`adapter::btor2::bit_blast`), exactly the
/// shape the renaming derivation in
/// [`crate::verify::register_map_rewriter`] targets, so the firmware↔RTL
/// rendezvous reconciliation applies to it. (The native `sv-rtl` route
/// that previously also matched here was removed in S.2b.)
fn is_sv_adapter(adapter: &str) -> bool {
    adapter == "sv-yosys"
}

/// MIG-4 (S-track migration) — dispatch the `sv-yosys` KMTS route.
/// Runs the SV → (sv2v) → Yosys → BTOR2 → bit-blast chain via
/// [`crate::adapter::yosys::translate_sv`], which produces CTXDSL the
/// verify assembler ingests exactly like the native `sv-rtl` path's
/// output. The bit-blast lift carries the MIG-1 (Ignored / auto-COI)
/// and MIG-2 (OOB-sink over-approximation) soundness fixes, so this
/// route is a sound SV abstraction. `additional_files` are threaded as
/// Yosys additional sources (by basename) so multi-file designs
/// elaborate. Requires `yosys` on PATH.
///
/// R-MM-5b — multi-module composition route, behind the source option
/// `multi_module = true` (optional `top = "<module>"`; the top is
/// auto-detected from the netlist when omitted). The driver lifts each instance
/// of a submodule to a KMTS as the design elaborates it (mununu#1248), lifts
/// the top module's own logic as the top shell (mununu#1249), renames each
/// instance's ports to the connected nets, and synchronously fold-composes them
/// ([`crate::adapter::yosys::multi_module::compose_sv_multi_module`]); the
/// composed product is serialised back to CTXDSL
/// ([`crate::adapter::yosys::multi_module::clts_to_ctxdsl`], automaton
/// `Circuit` to match the single-module path's name so a property's `over`
/// binds identically) and re-enters the standard parse→realise→evaluate
/// pipeline. Composed valuations are all-numeric (R-MM-5b-i) so property
/// atoms like `<inst>__<sig> == k` bind to actual values. Properties come
/// from the verify manifest's `[[properties]]` (over the composed
/// automaton), so no property block is injected into the emitted CTXDSL.
fn dispatch_sv_yosys(
    source_id: &str,
    content: &str,
    additional_files: &[(PathBuf, String)],
    options: &std::collections::BTreeMap<String, toml::Value>,
    base_dir: &Path,
    cluster_coi: &ClusterCoiInputs,
) -> Result<Dispatched, VerifyError> {
    // mununu#1106 item 3 — what this route says it did less than asked, for the report.
    let mut carried: Vec<String> = Vec::new();
    // Additional SV sources (submodules / stub packages), by basename —
    // also the typedef / case-literal source for sidecar widening below.
    let additional_sources: Vec<(String, String)> = additional_files
        .iter()
        .filter_map(|(path, body)| {
            path.file_name()
                .and_then(|s| s.to_str())
                .map(|name| (name.to_string(), body.clone()))
        })
        .collect();

    // R4W-3.5 — `sidecar = "<file>.mununu.json"` (path relative to the
    // verify.toml's base_dir) supplies the per-signal abstractions.
    //
    // sidecar-audit F1 (2026-06-17) — the raw sidecar is run through the
    // SHARED widening (`sidecar_widening::widen_sidecar`) — the SAME
    // R-S5/R-S4/R-S3/R-S7 value widening the
    // CLI `context eval` loader applies — so a `verify.toml` and a
    // `context eval` produce an IDENTICAL abstraction for the same
    // sidecar. Before F1 the verify path consumed the raw sidecar, which
    // dropped the typedef `UNMATCHED_<n>` widening and could yield a coarser, bug-masking
    // abstraction than the eval route.
    let sidecar_json = match options.get("sidecar").and_then(|v| v.as_str()) {
        Some(rel) => {
            let path = resolve_path(base_dir, Path::new(rel));
            let raw =
                std::fs::read_to_string(&path).map_err(|source| VerifyError::SourceReadFailed {
                    path: path.clone(),
                    source,
                })?;
            // C0.1 (finding E3/O3): lint the sidecar before widening — hard-fail
            // on a removed `$schema`, warn on unknown fields (typo guard) — the
            // same check the CLI `load_annotation` path runs.
            let lint_warnings = crate::adapter::systemverilog::annotation::lint_annotation_json(
                &raw,
                &path.display().to_string(),
            )
            .map_err(|message| VerifyError::AdapterTranslationFailed {
                source_id: source_id.to_string(),
                adapter: "sv-yosys".to_string(),
                message,
            })?;
            // mununu#1267 — the lint leaves a text that does not parse to "the real
            // deserialize"; on this path that is the engine's readers, each of which reads
            // such a text as "nothing declared". Refused here, as on the CLI and the API.
            crate::adapter::systemverilog::annotation::refuse_unparsable_sidecar(
                &raw,
                &path.display().to_string(),
            )
            .map_err(|message| VerifyError::AdapterTranslationFailed {
                source_id: source_id.to_string(),
                adapter: "sv-yosys".to_string(),
                message,
            })?;
            for w in &lint_warnings {
                tracing::warn!(source_id, "{w}");
            }
            // mununu#1106 item 3 — the lint's findings ride with the source into the report.
            carried.extend(lint_warnings.iter().map(|w| w.to_string()));
            let widened = crate::adapter::systemverilog::sidecar_widening::widen_sidecar(
                &raw,
                content,
                &additional_sources,
            );
            for line in &widened.summary {
                tracing::info!(source_id, "sv-yosys sidecar widening: {line}");
            }
            // Use the widened sidecar when any value-widening stage fired;
            // otherwise the raw sidecar.
            Some(widened.widened_json.unwrap_or(raw))
        }
        None => None,
    };

    // R4W-2/R4W-3 — carry the manifest's per-property COI seeds + the
    // similarity floor into the bit-blaster so it can compute the
    // joint-vs-clustered cone comparison over its dep graph (surfaced on
    // `PartitionSummary::cluster_coi`). Empty seeds preserve the legacy
    // intrinsic-seed-only behaviour; a `None` floor uses the 0.5 default.
    // mununu#1349 — the source's declared resets (`options.resets`) reach the explicit lift
    // too, as they reach the safety-cube pass: the model holds them and starts from them, and
    // nothing is taken from an input's name. An unreadable declaration is refused by the
    // validation (`ConfigIssue::SourceResetsUnreadable`) before a run gets here.
    let resets = crate::verify::config::declared_resets(options).map_err(|message| {
        VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: crate::verify::config::PER_MODULE_COMPOSITION_ADAPTER.to_string(),
            message,
        }
    })?;
    let opts = AdapterOptions {
        property_seeds: cluster_coi.property_seeds.clone(),
        cluster_similarity_floor: cluster_coi.similarity_floor,
        sidecar_json,
        resets,
        ..AdapterOptions::default()
    };

    // Read by the one function the project validation reads it with, so the two cannot come to
    // read it differently.
    let is_multi_module = crate::verify::config::asks_for_per_module_composition(options);

    // IR-track P3.3 — predicate-cube verify path. When the (widened)
    // sidecar declares `predicates`, route a single-module SV source
    // through SV → BTOR2 → `predicate_cube_lift` (a 3-valued KMTS) instead
    // of the bit-blast path; `evaluate_one_property`'s 3-valued branch then
    // evaluates the realized cube. Multi-module cube *composition* is a
    // follow-up (composition's 3-valued-predicate merge is not yet wired),
    // so multi-module falls through to the bit-blast path below. An empty
    // `predicates` (every existing fixture) also falls through — the
    // bit-blast default is unchanged.
    if !is_multi_module
        && let Some(sc) = opts.sidecar_json.as_deref()
        && let Ok(ann) =
            serde_json::from_str::<crate::adapter::systemverilog::annotation::SvAnnotation>(sc)
        && !ann.predicates.is_empty()
    {
        let top = options
            .get("top")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        return dispatch_sv_predicate_cube(
            source_id,
            content,
            &ann,
            &opts,
            additional_sources.clone(),
            top,
        )
        .map(|(ctxdsl, partition, lift_warnings)| {
            // The sidecar lint's findings come first, then the lift's.
            carried.extend(lift_warnings);
            (ctxdsl, partition, carried)
        });
    }

    if is_multi_module {
        let top = options
            .get("top")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let yopts = crate::adapter::yosys::YosysOptions {
            top,
            per_module_btor: true,
            additional_sources,
            ..Default::default()
        };
        let comp =
            crate::adapter::yosys::multi_module::compose_sv_multi_module(content, &opts, &yopts)
                .map_err(|err| VerifyError::AdapterTranslationFailed {
                    source_id: source_id.to_string(),
                    adapter: "sv-yosys".to_string(),
                    message: err.to_string(),
                })?;
        // mununu#1249 — what the composition did with the top's netlist (the top's own logic,
        // the inputs read directly, an instance left out) rides with the source into the report.
        for note in &comp.notes {
            tracing::info!(source_id, "{note}");
        }
        carried.extend(comp.notes.iter().cloned());
        let ctxdsl = crate::adapter::yosys::multi_module::clts_to_ctxdsl(
            &comp.composed,
            "Circuit",
            source_id,
        )
        .map_err(|err| VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: "sv-yosys".to_string(),
            message: err.to_string(),
        })?;
        return Ok((ctxdsl, None, carried));
    }

    let yopts = crate::adapter::yosys::YosysOptions {
        additional_sources,
        ..Default::default()
    };
    crate::adapter::yosys::translate_sv(content, &opts, &yopts)
        .map(|out| {
            // C1.3 — surface the bit-blaster's AdapterWarnings on the
            // verify path, at the same `tracing::warn!` visibility as the
            // C0.1 sidecar lint above (the CLI defaults to the "info"
            // EnvFilter, so WARN is shown without RUST_LOG). Without this
            // the warnings (an unmatched sidecar signal name — the C1.3
            // typo guard — plus large-state-space / havoc / per-cluster
            // notes) are dropped here, never reaching a `mununu verify`
            // user editing a `sv discover` skeleton.
            for w in &out.warnings {
                tracing::warn!(source_id, "{}", w.message);
            }
            // mununu#1106 item 3 — and into the report, beside the source.
            let mut carried = carried;
            carried.extend(out.warnings.into_iter().map(|w| w.message));
            (out.ctxdsl, out.partition_summary, carried)
        })
        .map_err(|err| VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: "sv-yosys".to_string(),
            message: err.to_string(),
        })
}

/// IR-track P3.3 — the predicate-cube verify path for a single-module SV
/// source whose sidecar declares `predicates`. Lifts SV → one flattened
/// BTOR2 (sv2v + Yosys) → `predicate_cube_lift` (a 3-valued KMTS over the
/// `2^|P|` predicate cube), then emits CTXDSL (carrying transition
/// modality + the per-state `predicates_3v` Kleene labels) for the normal
/// assemble→realize→evaluate flow. `evaluate_one_property` detects the
/// realized KMTS (`has_3valued_predicates`) and evaluates it 3-valued.
///
/// SOUNDNESS: the lift uses `SmtAllPairs` may-edges (a sound over-approx)
/// together with `SmtPerTargetStandard` (∀∃) must-edges (a sound
/// under-approx), so a definite KleeneT/KleeneF transfers to the concrete
/// design; a KleeneBot is "needs refinement" (surfaced as `unknown_cells`,
/// never satisfied). This is a single-shot lift+evaluate — no CEGAR — so a
/// too-coarse predicate set yields ⊥ rather than a wrong verdict.
fn dispatch_sv_predicate_cube(
    source_id: &str,
    content: &str,
    ann: &crate::adapter::systemverilog::annotation::SvAnnotation,
    opts: &AdapterOptions,
    additional_sources: Vec<(String, String)>,
    top: Option<String>,
) -> Result<Dispatched, VerifyError> {
    use crate::adapter::btor2::kmts_lift::{
        MayEdgeInference, MustEdgeInference, PredicateCubeLiftOptions, PredicateSpec,
        lift_predicate_cube,
    };

    let translate_err = |message: String| VerifyError::AdapterTranslationFailed {
        source_id: source_id.to_string(),
        adapter: "sv-yosys-cube".to_string(),
        message,
    };

    let yopts = crate::adapter::yosys::YosysOptions {
        top,
        additional_sources,
        ..Default::default()
    };
    // mununu#1215 — the entry that returns what the lift decided: a module cut to free outputs
    // and the other decisions go beside the source in the report (`lift_lines` below).
    let (btor2, lift_lines) = crate::adapter::yosys::sv_to_btor2_with_lines(
        content,
        &yopts,
        crate::adapter::lift_decisions::LiftReader::Cegar,
    )
    .map_err(|err| translate_err(format!("SV → BTOR2: {}", err.message)))?;

    let predicates: Vec<PredicateSpec> = ann
        .predicates
        .iter()
        .map(|p| PredicateSpec {
            name: p.name.clone(),
            register: p.register.clone(),
            value: p.value,
        })
        .collect();

    let lift_opts = PredicateCubeLiftOptions {
        max_cube_count: 1024,
        max_input_bits: 8,
        must_edge_inference: MustEdgeInference::SmtPerTargetStandard,
        may_edge_inference: MayEdgeInference::SmtAllPairs,
        config_values: crate::adapter::btor2::r_s8_encoder::sidecar_config_values(opts),
        compound_exprs: std::collections::HashMap::new(),
        derived_predicates: Vec::new(),
        may_postimage: false,
        reachable_only: false,
    };
    // U.4 — route the verify-path lift through the single gated entry
    // (always Eager for this non-CEGAR path; the entry runs the compound
    // gate before dispatch).
    let result = lift_predicate_cube(
        predicates,
        &btor2,
        opts,
        &lift_opts,
        crate::adapter::btor2::cegar::LiftStrategy::Eager,
    )
    .map_err(|err| translate_err(format!("predicate-cube lift: {}", err.message)))?;
    for w in &result.warnings {
        tracing::warn!(source_id, "{}", w.message);
    }
    // mununu#1106 item 3 — the lift's warnings (a predicate it could not bind, an
    // unestablished initial cube, …) reach the report beside the source, not the log alone.
    let mut carried: Vec<String> = result.warnings.iter().map(|w| w.message.clone()).collect();
    for line in lift_lines {
        tracing::warn!(source_id, "{line}");
        carried.push(line);
    }

    // Automaton name = the SV module; the verify.toml property `over` must
    // reference it (the same name the module declares).
    let ctxdsl = crate::adapter::clts_to_ir::clts_to_ctxdsl(&result.clts, &ann.module, source_id)
        .map_err(|err| translate_err(format!("cube → CTXDSL: {}", err.message)))?;
    Ok((ctxdsl, None, carried))
}

/// Dispatch the `c-codesign` adapter — runs LLVM-IR extraction via
/// clang, then wraps the per-function synthesised automaton fragments
/// into a single `context FwSource { … }` block the verify assembler
/// can ingest.
fn dispatch_c_codesign(
    source_id: &str,
    file_path: &Path,
    options: &std::collections::BTreeMap<String, toml::Value>,
    base_dir: &Path,
) -> Result<(String, Vec<String>), VerifyError> {
    use crate::codesign::c_extract_llvm::{LlvmExtractOptions, extract_c_via_llvm};
    use crate::codesign::register_map::RegisterMap;

    let mut extract_opts = LlvmExtractOptions::default();

    if let Some(toml::Value::String(s)) = options.get("clang") {
        extract_opts.clang_path = Some(PathBuf::from(s));
    }
    if let Some(toml::Value::Array(arr)) = options.get("include_paths") {
        extract_opts.include_paths = arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| {
                let p = PathBuf::from(s);
                if p.is_absolute() { p } else { base_dir.join(p) }
            })
            .collect();
    }
    if let Some(toml::Value::Array(arr)) = options.get("defines") {
        extract_opts.defines = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
    }
    extract_opts.synthesize_automaton = options
        .get("synthesize_automaton")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    // `cmsis_stubs = true` prepends the bundled `cmsis-stubs/` include
    // path so firmware C files that `#include "mununu_annotations.h"`
    // or use the bundled CMSIS shims compile cleanly. Mirrors the
    // `mununu codesign extract-c --cmsis-stubs` CLI flag.
    let cmsis_stubs_enabled = options
        .get("cmsis_stubs")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if cmsis_stubs_enabled {
        extract_opts
            .include_paths
            .insert(0, locate_bundled_cmsis_stubs());
    }

    let mut register_map_unread: Option<String> = None;
    // Register map: load the JSON sidecar referenced by the source's
    // `register_map` option (set by the codesign-shorthand translator)
    // so accesses get matched and labelled.
    if let Some(toml::Value::String(rm_str)) = options.get("register_map") {
        let rm_path = {
            let p = PathBuf::from(rm_str);
            if p.is_absolute() { p } else { base_dir.join(p) }
        };
        // A non-JSON file (the SVD path; the translator records it
        // verbatim) is not read: the c-codesign adapter consumes JSON
        // register-map sidecars only. mununu#1405 — and says so, in
        // `register_map_unread`, instead of extracting with no map.
        let is_json = rm_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        if is_json {
            let bytes =
                std::fs::read(&rm_path).map_err(|e| VerifyError::AdapterTranslationFailed {
                    source_id: source_id.to_string(),
                    adapter: "c-codesign".to_string(),
                    message: format!(
                        "failed to read register-map sidecar {}: {e}",
                        rm_path.display()
                    ),
                })?;
            let rm: RegisterMap = serde_json::from_slice(&bytes).map_err(|e| {
                VerifyError::AdapterTranslationFailed {
                    source_id: source_id.to_string(),
                    adapter: "c-codesign".to_string(),
                    message: format!(
                        "failed to parse register-map sidecar {} as JSON: {e}",
                        rm_path.display()
                    ),
                }
            })?;
            extract_opts.register_map = Some(rm);
        } else {
            register_map_unread = Some(format!(
                "`register_map = \"{rm_str}\"` is not a `.json` register map, and this adapter reads no other kind"
            ));
        }
    } else {
        register_map_unread = Some("no `register_map` is set in the source's options".to_string());
    }

    let extraction = extract_c_via_llvm(file_path, &extract_opts).map_err(|err| {
        // mununu#1405 — the setting named is this surface's own (mununu#1106).
        let remedy = if err.wants_another_clang() {
            " Put a clang 15 or newer first on PATH, or give its path as `clang = \"<path>\"` in the source's `[sources.options]`."
        } else {
            ""
        };
        VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: "c-codesign".to_string(),
            message: format!("{err}{remedy}"),
        }
    })?;
    let why_no_automaton = if !extract_opts.synthesize_automaton {
        Some("`synthesize_automaton = false` is set in the source's options".to_string())
    } else {
        register_map_unread
    };
    c_codesign_context(source_id, &extraction, why_no_automaton)
}

/// The CTXDSL of a `c-codesign` source, from its extraction: the labels every function touches,
/// declared in the alphabet, then every function's automaton. With it, what the extraction
/// dropped (its warnings), for the source's `warnings` in the report.
///
/// mununu#1405 — an extraction with no automaton is refused here, saying what was extracted
/// and why nothing came of it (`setting` is the option that explains it, when one does). It
/// used to give a context with no automaton, and the assembler's "has no `automaton <name>`
/// declaration" said nothing of the firmware.
fn c_codesign_context(
    source_id: &str,
    extraction: &crate::codesign::c_extract_llvm::LlvmExtraction,
    setting: Option<String>,
) -> Result<(String, Vec<String>), VerifyError> {
    use crate::codesign::coupling::rendezvous_label_name;
    use std::collections::BTreeSet;

    // The refusal below says "no automaton" in this surface's words; the extraction's own
    // warning of it is not repeated among what was dropped.
    let warnings: Vec<String> = extraction
        .warnings
        .iter()
        .filter(|w| {
            !matches!(
                w,
                crate::codesign::c_extract_llvm::LlvmExtractWarning::NoAutomaton { .. }
            )
        })
        .map(|w| w.to_string())
        .collect();
    if extraction
        .functions
        .iter()
        .all(|f| f.automaton_ctxdsl.is_none())
    {
        let names: Vec<String> = extraction
            .functions
            .iter()
            .map(|f| format!("`{}`", f.name))
            .collect();
        let why = if names.is_empty() {
            "the file defines no function".to_string()
        } else if let Some(setting) = setting {
            format!(
                "{setting}, and an automaton is built from a function's accesses to the registers of the map"
            )
        } else {
            format!(
                "none of its {} function(s) ({}) reads or writes a register of the register map",
                names.len(),
                names.join(", ")
            )
        };
        let dropped = if warnings.is_empty() {
            String::new()
        } else {
            format!(". The extraction dropped: {}", warnings.join("; "))
        };
        return Err(VerifyError::AdapterTranslationFailed {
            source_id: source_id.to_string(),
            adapter: "c-codesign".to_string(),
            message: format!("the firmware gives no automaton to compose: {why}{dropped}"),
        });
    }

    let mut labels: BTreeSet<String> = BTreeSet::new();
    for f in &extraction.functions {
        for a in &f.accesses {
            labels.insert(rendezvous_label_name(
                &a.register,
                a.field.as_deref(),
                a.kind,
            ));
        }
    }

    let mut out = String::new();
    out.push_str("context FwSource {\n");
    if !labels.is_empty() {
        out.push_str("    alphabet {\n");
        for label in &labels {
            out.push_str(&format!("        label {label};\n"));
        }
        out.push_str("    }\n");
    }
    // Each function's `automaton_ctxdsl` already includes its own
    // `automata { automaton X { ... } }` wrapper, so we splice the
    // fragments in verbatim (no additional `automata { ... }` shell
    // — that would produce nested `automata { automata { ... } }`).
    for f in &extraction.functions {
        if let Some(frag) = &f.automaton_ctxdsl {
            for line in frag.lines() {
                out.push_str("    ");
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out.push_str("}\n");
    Ok((out, warnings))
}

// ---------------------------------------------------------------------------
// Property template resolution
// ---------------------------------------------------------------------------

/// R4W-2 / R4W-3 (R.4 clustered-COI wiring) — the clustered-COI inputs
/// the verify orchestrator threads from the manifest into the BTOR2
/// adapter: the harvested per-property COI seeds + the Jaccard
/// similarity floor. Both travel together to the
/// `sv-yosys` (BTOR2) route, which owns the dep graph the comparison is
/// computed over. Empty (`Default`) on the inspection path / for
/// adapters that don't compute clustered COI.
#[derive(Debug, Default, Clone)]
struct ClusterCoiInputs {
    /// R4W-2 — `(property_name, seed_atom_names)` per manifest property.
    property_seeds: Vec<(String, Vec<String>)>,
    /// R4W-3 — Jaccard floor override; `None` → adapter default (0.5).
    similarity_floor: Option<f64>,
}

impl ClusterCoiInputs {
    /// Build the clustered-COI inputs from the verify config: harvest
    /// each property's seeds and read the manifest's
    /// `cluster_similarity_floor` (already overridden by the CLI flag /
    /// API request field at this point, since both inject into the
    /// config before `verify_project` runs).
    fn from_config(config: &VerifyConfig) -> Self {
        Self {
            property_seeds: harvest_property_seeds(config),
            similarity_floor: config.cluster_similarity_floor,
        }
    }
}

/// R4W-2 (R.4 clustered-COI wiring) — resolve + parse each manifest
/// property and collect its COI seed atoms as
/// `(property_name, seed_atom_names)`.
///
/// The seeds feed [`crate::adapter::partition::coi::cluster_coi_report`]
/// in the BTOR2 bit-blaster (via [`AdapterOptions::property_seeds`]),
/// which owns the per-module dep graph the cones are walked over.
///
/// Best-effort telemetry: a property that fails to resolve (bad
/// template) or fails to parse (malformed formula) contributes no
/// seeds — its real error surfaces in step 5 / the eval phase, so this
/// pass never aborts the verify run. Returns an empty vec when the
/// manifest declares no properties.
fn harvest_property_seeds(config: &VerifyConfig) -> Vec<(String, Vec<String>)> {
    // Best-effort (see above): the configured catalog without the project's packs, whose paths
    // need the manifest directory this pass does not have; a seed it misses only widens a cone.
    // mununu#966 — the fallback to the built-in catalog is SAID (a deployment pack that does not
    // load used to vanish here; its real error still surfaces in the eval phase).
    let registry = TemplateRegistry::configured_default().unwrap_or_else(|why| {
        tracing::warn!(
            %why,
            "property seeds: the configured template catalog did not load; seeding from the \
             built-in catalog only (a template from a deployment pack contributes no seeds here)"
        );
        TemplateRegistry::builtin()
    });
    config
        .properties
        .iter()
        .filter_map(|p| {
            let (formula_text, _src) = resolve_property_formula(p, &registry, config).ok()?;
            let formula = crate::mu_calculus::parser::parse(&formula_text).ok()?;
            let atoms = crate::adapter::partition::coi::property_seed_atoms(&formula);
            Some((p.name.clone(), atoms.into_iter().collect()))
        })
        .collect()
}

/// mununu#595 — the assembled name of a conditional property's non-vacuity gate.
fn fair_gate_name(property: &str) -> String {
    format!("{property}__fair_path")
}

/// mununu#595 — the encoder's view of a property's declared assumptions, in declaration order.
/// The validator has already checked every name resolves and every entry is well-formed.
fn assumptions_for(
    p: &PropertySection,
    config: &VerifyConfig,
) -> Vec<crate::verify::fairness::Assumption> {
    p.assumptions
        .iter()
        .filter_map(|name| {
            config
                .assumptions
                .iter()
                .find(|a| &a.name == name)
                .and_then(|a| a.to_assumption())
        })
        .collect()
}

fn resolve_property_formula(
    p: &PropertySection,
    registry: &TemplateRegistry,
    config: &VerifyConfig,
) -> Result<(String, PropertyFormulaSource), VerifyError> {
    // mununu#595 — the fairness templates are expanded HERE, not by the registry: their body
    // depends on how many assumptions the property declares (one conjunct each), which a
    // `${PARAM}` pattern cannot express. The catalogue entry documents the zero-assumption
    // instance; the validator refuses that spelling on this path.
    if let Some(template_id) = p.template.as_deref()
        && crate::verify::config::FAIR_TEMPLATES.contains(&template_id)
    {
        use crate::verify::fairness::{fair_always_eventually, fair_response};
        let assumptions = assumptions_for(p, config);
        let arg = |k: &str| -> Result<String, VerifyError> {
            p.args
                .get(k)
                .cloned()
                .ok_or_else(|| VerifyError::TemplateInstantiationFailed {
                    property: p.name.clone(),
                    message: format!("template `{template_id}` requires argument `{k}`"),
                })
        };
        let formula = match template_id {
            "fair_response" => fair_response(&arg("TRIGGER")?, &arg("RESPONSE")?, &assumptions),
            _ => fair_always_eventually(&arg("TARGET")?, &assumptions),
        };
        return Ok((
            formula,
            PropertyFormulaSource::Template {
                id: template_id.to_string(),
                args: p.args.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            },
        ));
    }
    if let Some(template_id) = &p.template {
        let tref = TemplateRef {
            template: template_id.clone(),
            args: p.args.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        };
        let inst =
            registry
                .instantiate(&tref)
                .map_err(|e| VerifyError::TemplateInstantiationFailed {
                    property: p.name.clone(),
                    message: e.to_string(),
                })?;
        Ok((
            inst.formula,
            PropertyFormulaSource::Template {
                id: template_id.clone(),
                args: p.args.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            },
        ))
    } else if let Some(formula) = &p.formula {
        Ok((formula.clone(), PropertyFormulaSource::Inline))
    } else {
        // The validator rejects this case; defensive arm.
        Err(VerifyError::TemplateInstantiationFailed {
            property: p.name.clone(),
            message: "neither `template` nor `formula` was supplied".to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// Property evaluation
// ---------------------------------------------------------------------------

fn evaluate_one_property(
    realized: &crate::context_dsl::RealizedContext,
    name: &str,
    over: &str,
    formula_source: PropertyFormulaSource,
    formula_text: &str,
    counterexample_max_steps: usize,
) -> Result<PropertyVerdict, VerifyError> {
    // The property name in the assembled context isn't necessarily
    // unique relative to predicates/controllers — but our assembler
    // is the only writer, so the lookup is stable.
    let formula = realized
        .formula(name)
        .map_err(|e| VerifyError::EvaluationFailed {
            property: name.to_string(),
            message: e.to_string(),
        })?
        .ok_or_else(|| VerifyError::EvaluationFailed {
            property: name.to_string(),
            message: format!(
                "formula `{name}` not present in realized context (this is a bug in the assembler)"
            ),
        })?;
    let clts = realized.context.clts(over).ok_or_else(|| {
        let known: Vec<String> = realized.context.clts_names().into_iter().collect();
        VerifyError::UnknownAutomaton {
            property: name.to_string(),
            over: over.to_string(),
            known,
        }
    })?;
    let env = realized.environment_for(over);
    let options = EvaluationOptions::default();

    let total_states = clts.state_count();
    let initial_states: Vec<String> = clts
        .initial_states()
        .iter()
        .filter_map(|sid| clts.state_name(*sid).map(str::to_string))
        .collect();

    // IR-track P3.3 — route the verdict through the 3-valued (KleeneDom)
    // evaluator when the realized CLTS is a predicate-cube KMTS (carries
    // per-state 3-valued labels). The cube verify path (the predicate
    // branch in `dispatch_sv_yosys`) produces these; the bit-blast path
    // does not, so it stays on the 2-valued evaluator (`else` arm,
    // byte-for-byte unchanged).
    let (satisfied, satisfying_states, initial_satisfying, initial_verdict_summary, counterexample) =
        if clts.has_3valued_predicates() {
            use crate::mu_calculus::trit::Trit;
            // SOUNDNESS: the cube KMTS carries SmtAllPairs may-edges
            // (sound over-approx) + ∀∃ must-edges (sound under-approx), so
            // a definite KleeneT/KleeneF transfers to the concrete design
            // (Bruns–Godefroid CONCUR 2000). A KleeneBot is "needs
            // refinement" — surfaced via `unknown_cells`, never reported as
            // satisfied and never given a (spurious) counterexample.
            let tri =
                evaluate_tri_with_options(&formula.formula, clts, &env, &options).map_err(|e| {
                    VerifyError::EvaluationFailed {
                        property: name.to_string(),
                        message: e.to_string(),
                    }
                })?;
            let satisfying_states = (0..total_states)
                .filter(|i| matches!(tri.verdict_at(*i), Trit::True))
                .count();
            let initial_satisfying: Vec<String> = clts
                .initial_states()
                .iter()
                .filter_map(|sid| match tri.verdict_at(sid.index()) {
                    Trit::True => clts.state_name(*sid).map(str::to_string),
                    _ => None,
                })
                .collect();
            let mut summary = crate::verify::report::ThreeValuedSummary::default();
            for sid in clts.initial_states() {
                match tri.verdict_at(sid.index()) {
                    Trit::True => summary.true_cells += 1,
                    Trit::False => summary.false_cells += 1,
                    Trit::Unknown => summary.unknown_cells += 1,
                }
            }
            // The property holds iff every initial state is a definite
            // KleeneT. Any KleeneF (definite violation) or KleeneBot
            // (indefinite) ⇒ not satisfied. The 3-valued path emits no
            // counterexample witness — ⊥ is not a concrete violation, and a
            // definite F over the abstract cube has no single concrete
            // trace to walk (refine via more predicates or `btor2 cegar`).
            let satisfied = !initial_states.is_empty()
                && summary.false_cells == 0
                && summary.unknown_cells == 0;
            (
                satisfied,
                satisfying_states,
                initial_satisfying,
                summary,
                None,
            )
        } else {
            let result =
                evaluate_with_options(&formula.formula, clts, &env, &options).map_err(|e| {
                    VerifyError::EvaluationFailed {
                        property: name.to_string(),
                        message: e.to_string(),
                    }
                })?;
            let satisfying_states = (0..total_states)
                .filter(|i| result.get(*i).map(|b| *b).unwrap_or(false))
                .count();
            let initial_satisfying: Vec<String> = clts
                .initial_states()
                .iter()
                .filter_map(|sid| {
                    if result.get(sid.index()).map(|b| *b).unwrap_or(false) {
                        clts.state_name(*sid).map(str::to_string)
                    } else {
                        None
                    }
                })
                .collect();
            let satisfied =
                !initial_states.is_empty() && initial_satisfying.len() == initial_states.len();
            // IR-track P3.1 — derived 3-valued summary over the initial
            // states. The bit-blast model is exact for the explicit state
            // space, so every initial state is definite (no ⊥): T =
            // satisfying, F = the rest. No second eval — zero perf cost.
            let summary = crate::verify::report::ThreeValuedSummary {
                true_cells: initial_satisfying.len(),
                false_cells: initial_states.len() - initial_satisfying.len(),
                unknown_cells: 0,
            };
            let counterexample = if !satisfied {
                build_counterexample_witness(
                    clts,
                    &result,
                    &formula.formula,
                    &env,
                    &options,
                    counterexample_max_steps,
                )
            } else {
                None
            };
            (
                satisfied,
                satisfying_states,
                initial_satisfying,
                summary,
                counterexample,
            )
        };

    Ok(PropertyVerdict {
        name: name.to_string(),
        formula_source,
        formula: formula_text.to_string(),
        over: over.to_string(),
        outcome: if satisfied { "holds" } else { "violated" }.to_string(),
        total_states,
        satisfying_states,
        initial_states,
        initial_satisfying,
        initial_verdict_summary,
        counterexample,
        assumptions: Vec::new(),
        fair_path_exists: None,
    })
}

/// Construct a counterexample witness from a violating initial state.
///
/// Two strategies (mununu#594):
///
/// 1. **The safety shape, by shortest path.** When the formula is `nu X. (phi && [] X)` with
///    `X` not in `phi` — `AG phi`, which `never` and most `verify` properties are — a violation
///    is a path to a `!phi` state, and that is what the reader wants to see. `phi` is evaluated
///    on its own and a BFS from the violating initial state over every transition finds the
///    nearest `!phi` state; every state on that path can reach `!phi`, so the whole path is
///    violating. A 25-step chain shows its `Bad`; a product of unrelated components does not
///    spend the cap on their self-cycles.
/// 2. **The walk, otherwise.** Picks the first initial state that does not satisfy `result`,
///    then walks outgoing transitions for up to `max_steps`, preferring successors that also
///    violate the property, falling back to any unvisited successor. The cap is the config's
///    `counterexample_max_steps` (CLI `--counterexample-max-steps`), 20 by default.
///
/// Returns `None` when every initial state satisfies the property (the caller does not invoke
/// this then) or the composition has no initial states.
fn build_counterexample_witness<S, L>(
    clts: &crate::clts::Clts<S, L>,
    satisfaction: &bitvec::vec::BitVec<usize, bitvec::order::Lsb0>,
    formula: &crate::mu_calculus::Formula,
    env: &crate::mu_calculus::Environment,
    options: &EvaluationOptions,
    max_steps: usize,
) -> Option<TraceWitness>
where
    S: IdStorage,
    L: IdStorage,
{
    use std::collections::HashSet;

    let violating_initial = clts
        .initial_states()
        .iter()
        .copied()
        .find(|sid| !satisfaction.get(sid.index()).map(|b| *b).unwrap_or(false))?;

    let initial_state = clts.state_name(violating_initial)?.to_string();

    if let Some(bad) = safety_body_violations(formula, clts, env, options)
        && let Some(witness) =
            shortest_path_witness(clts, violating_initial, &initial_state, &bad, max_steps)
    {
        return Some(witness);
    }

    let mut steps: Vec<TraceStep> = Vec::new();
    let mut visited: HashSet<usize> = HashSet::new();
    visited.insert(violating_initial.index());
    let mut current = violating_initial;
    let mut termination = TraceTermination::Sink;
    let mut path_states_by_index: Vec<usize> = vec![violating_initial.index()];

    for _ in 0..max_steps {
        let outgoing = clts.outgoing(current);
        if outgoing.is_empty() {
            termination = TraceTermination::Sink;
            break;
        }

        // Prefer an unvisited violating successor.
        let mut pick = outgoing.iter().find(|t| {
            let idx = t.target().index();
            !visited.contains(&idx) && !satisfaction.get(idx).map(|b| *b).unwrap_or(true)
        });
        // Fallback to any unvisited successor.
        if pick.is_none() {
            pick = outgoing
                .iter()
                .find(|t| !visited.contains(&t.target().index()));
        }

        let Some(transition) = pick else {
            // Every successor visited — close the cycle on the first
            // outgoing edge.
            let first = &outgoing[0];
            let succ_idx = first.target().index();
            let succ_name = clts
                .state_name(first.target())
                .map(str::to_string)
                .unwrap_or_else(|| format!("state_{succ_idx}"));
            let label = format_transition_label(clts, first);
            steps.push(TraceStep {
                label,
                successor_state: succ_name,
            });
            let return_to_step = path_states_by_index
                .iter()
                .position(|&i| i == succ_idx)
                .unwrap_or(0);
            termination = TraceTermination::Cycle { return_to_step };
            break;
        };

        let succ = transition.target();
        let succ_idx = succ.index();
        let succ_name = clts
            .state_name(succ)
            .map(str::to_string)
            .unwrap_or_else(|| format!("state_{succ_idx}"));
        let label = format_transition_label(clts, transition);
        steps.push(TraceStep {
            label,
            successor_state: succ_name,
        });
        visited.insert(succ_idx);
        path_states_by_index.push(succ_idx);
        current = succ;
    }

    if steps.len() == max_steps && !matches!(termination, TraceTermination::Cycle { .. }) {
        termination = TraceTermination::LengthLimit;
    }

    Some(TraceWitness {
        initial_state,
        steps,
        termination,
        violating_state: None,
    })
}

/// mununu#594 — for the safety shape `nu X. (phi && [] X)` (`X` not free in `phi`), the states
/// where `phi` is FALSE — the ones a violation is a path to. `None` for any other shape.
fn safety_body_violations<S, L>(
    formula: &crate::mu_calculus::Formula,
    clts: &crate::clts::Clts<S, L>,
    env: &crate::mu_calculus::Environment,
    options: &EvaluationOptions,
) -> Option<bitvec::vec::BitVec<usize, bitvec::order::Lsb0>>
where
    S: IdStorage,
    L: IdStorage,
{
    use crate::mu_calculus::{ModalKind, Node};
    let Node::Nu { var, body } = formula.node(formula.root()) else {
        return None;
    };
    let Node::And(lhs, rhs) = formula.node(*body) else {
        return None;
    };
    // `phi && [] X` in either order. A guarded box (labels, controllability, `req_*` /
    // `forb_*`, a step bound) follows only some steps, so a state outside `phi` that the other
    // steps reach is no violation (mununu#1507).
    let phi = [(lhs, rhs), (rhs, lhs)]
        .into_iter()
        .find_map(|(cand, modal)| match formula.node(*modal) {
            Node::Modal {
                kind: ModalKind::Box,
                guard,
                target,
            } if *guard == crate::mu_calculus::Guard::default()
                && matches!(formula.node(*target), Node::Variable(v) if v == var) =>
            {
                Some(*cand)
            }
            _ => None,
        })?;
    if mentions_variable(formula, phi, *var) {
        return None;
    }
    // `phi` as a formula of its own: the same node arena, re-rooted.
    let phi_formula =
        crate::mu_calculus::Formula::new(phi, formula.nodes().to_vec(), formula.vars().to_vec());
    let holds = evaluate_with_options(&phi_formula, clts, env, options).ok()?;
    Some(!holds)
}

/// Does the subformula at `node` mention fixpoint variable `var`?
fn mentions_variable(
    formula: &crate::mu_calculus::Formula,
    node: crate::mu_calculus::NodeId,
    var: crate::mu_calculus::FormulaVarId,
) -> bool {
    use crate::mu_calculus::Node;
    match formula.node(node) {
        Node::True | Node::False | Node::Predicate(_) => false,
        Node::Variable(v) => *v == var,
        Node::Not(a) => mentions_variable(formula, *a, var),
        Node::And(a, b) | Node::Or(a, b) => {
            mentions_variable(formula, *a, var) || mentions_variable(formula, *b, var)
        }
        Node::Modal { target, .. } => mentions_variable(formula, *target, var),
        Node::Mu { body, .. } | Node::Nu { body, .. } => mentions_variable(formula, *body, var),
    }
}

/// mununu#594 — the shortest path (BFS over every transition, unbounded — the product is finite
/// and the search is cheap) from `start` to a state in `targets`, as a witness; `None` if none
/// is reachable (then the walk takes over). The printed steps are cut at `max_steps` with a
/// `LengthLimit` termination, but the witness names the state the path leads to either way.
/// The initial state itself in `targets` is a zero-step witness.
fn shortest_path_witness<S, L>(
    clts: &crate::clts::Clts<S, L>,
    start: crate::clts::StateId<S>,
    initial_state: &str,
    targets: &bitvec::vec::BitVec<usize, bitvec::order::Lsb0>,
    max_steps: usize,
) -> Option<TraceWitness>
where
    S: IdStorage,
    L: IdStorage,
{
    use std::collections::{HashMap, VecDeque};
    let is_target =
        |s: crate::clts::StateId<S>| targets.get(s.index()).map(|b| *b).unwrap_or(false);
    // predecessor map: state index → (previous state, the transition's label text)
    let mut prev: HashMap<usize, (crate::clts::StateId<S>, String)> = HashMap::new();
    let mut depth: HashMap<usize, usize> = HashMap::new();
    let mut queue = VecDeque::new();
    depth.insert(start.index(), 0);
    queue.push_back(start);
    let mut found = if is_target(start) { Some(start) } else { None };
    while found.is_none() {
        let Some(cur) = queue.pop_front() else {
            break;
        };
        let d = depth[&cur.index()];
        for t in clts.outgoing(cur).iter() {
            let succ = t.target();
            if depth.contains_key(&succ.index()) {
                continue;
            }
            depth.insert(succ.index(), d + 1);
            prev.insert(succ.index(), (cur, format_transition_label(clts, t)));
            if is_target(succ) {
                found = Some(succ);
                break;
            }
            queue.push_back(succ);
        }
    }
    let end = found?;
    // Rebuild the path end → start.
    let mut rev: Vec<TraceStep> = Vec::new();
    let mut cur = end;
    while cur != start {
        let (p, label) = prev.get(&cur.index())?.clone();
        rev.push(TraceStep {
            label,
            successor_state: clts
                .state_name(cur)
                .map(str::to_string)
                .unwrap_or_else(|| format!("state_{}", cur.index())),
        });
        cur = p;
    }
    rev.reverse();
    let violating_state = clts
        .state_name(end)
        .map(str::to_string)
        .unwrap_or_else(|| format!("state_{}", end.index()));
    let termination = if rev.len() > max_steps {
        rev.truncate(max_steps);
        TraceTermination::LengthLimit
    } else {
        TraceTermination::Sink
    };
    Some(TraceWitness {
        initial_state: initial_state.to_string(),
        steps: rev,
        termination,
        violating_state: Some(violating_state),
    })
}

/// Render one multi-label transition's label payload as a
/// comma-joined string (`label_a,label_b`). Falls back to `"?"` when
/// the label store cannot resolve the ID, which only happens if the
/// CLTS is malformed.
fn format_transition_label<S, L>(
    clts: &crate::clts::Clts<S, L>,
    transition: &crate::clts::Transition<S, L>,
) -> String
where
    S: IdStorage,
    L: IdStorage,
{
    let mut parts: Vec<String> = Vec::new();
    for lid in transition.labels() {
        if let Some(payload) = clts.label_payload(*lid) {
            for sym in payload {
                parts.push(sym.clone());
            }
        }
    }
    if parts.is_empty() {
        "?".to_string()
    } else {
        parts.join(",")
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn resolve_path(base_dir: &Path, p: &Path) -> std::path::PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

/// Read every entry in `source.files[1..]` and return `(path,
/// content)` pairs ready to hand to [`dispatch_adapter`]. The primary
/// file at `files[0]` is read separately by the orchestrator. Errors
/// (missing / unreadable files) propagate as `SourceReadFailed`.
fn read_additional_files(
    base_dir: &Path,
    source: &crate::verify::config::SourceSection,
) -> Result<Vec<(PathBuf, String)>, VerifyError> {
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for f in source.files.iter().skip(1) {
        let path = resolve_path(base_dir, f);
        let content =
            std::fs::read_to_string(&path).map_err(|err| VerifyError::SourceReadFailed {
                path: path.clone(),
                source: err,
            })?;
        out.push((path, content));
    }
    Ok(out)
}

/// Split the assembler's two-context output into `(main, props)`.
/// The assembler emits the main context first followed by an optional
/// `\ncontext <X>Props { ... }`. Parsing each separately keeps error
/// messages localised.
fn split_main_and_props(assembled: &str) -> (String, Option<String>) {
    if let Some(idx) = assembled.find("\ncontext ") {
        // Make sure the second `context` keyword is preceded by the
        // newline-then-keyword pattern the assembler emits.
        let main = assembled[..idx].to_string();
        let props = assembled[idx + 1..].to_string();
        (main, Some(props))
    } else {
        (assembled.to_string(), None)
    }
}

/// Derive each composition member's resolved automaton name by
/// running the same `FirstAutomaton` scan the assembler uses. Returns
/// a `source_id → automaton_name` map.
/// Resolve each `[composition].members` entry to its expanded list
/// of automaton names. Supports the `<source_id>.*` wildcard form
/// (one entry → every automaton the source emits) alongside the
/// legacy bare-source-id form (one entry → the first automaton).
///
/// Returned map is keyed by the **member entry as written in the
/// config** (so wildcards round-trip), with the value being the
/// possibly-multiple resolved automaton names in declaration order.
fn derive_resolved_member_names(
    sources: &[SourceCtxdsl],
    member_ids: &[String],
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    for mid in member_ids {
        let (src_id, expand_all) = match mid.strip_suffix(".*") {
            Some(id) => (id, true),
            None => (mid.as_str(), false),
        };
        let Some(src) = sources.iter().find(|s| s.source_id == src_id) else {
            continue;
        };
        // mununu#591 — the names a source REALIZES to, not the names it declares: a
        // parameterised automaton (`parameters { param i in R; }`) exists after realization only
        // as its instances (`Worker_0`, `Worker_1`), and a composition member must name one of
        // those. The parsed document gives the expansion; the textual scan of declared names is
        // the fallback for a source that does not parse here (the realization reports it).
        // Grouped by declaration: `w.*` is every instance of every automaton; bare `w` is "the
        // first automaton", which for a template means ALL of its instances (`Worker_0`,
        // `Worker_1`) — dropping all but one of a template's instances would be a silent and
        // surprising reading of "the first automaton".
        let Some(groups) = crate::verify::assemble::realized_automaton_groups(&src.ctxdsl) else {
            continue;
        };
        let names: Vec<String> = if expand_all {
            groups.into_iter().flatten().collect()
        } else {
            groups.into_iter().next().unwrap_or_default()
        };
        if names.is_empty() {
            continue;
        }
        out.insert(mid.clone(), names);
    }
    out
}

/// Resolve the bundled `cmsis-stubs/` directory. Tries the
/// workspace-relative path (dev / source builds) first, then a
/// `share/mununu/cmsis-stubs` fallback for installed binaries.
/// Returns the workspace-relative path as a non-existent fallback so
/// clang surfaces a clear "include not found" if neither candidate
/// is on disk.
fn locate_bundled_cmsis_stubs() -> PathBuf {
    let candidates: &[PathBuf] = &[
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("cmsis-stubs"),
        PathBuf::from("crates/mununu-core/cmsis-stubs"),
        PathBuf::from("../share/mununu/cmsis-stubs"),
    ];
    for candidate in candidates {
        if candidate.is_dir() {
            return candidate.clone();
        }
    }
    candidates[0].clone()
}

fn snippet_around_error(text: &str, _err: &str) -> String {
    let lines: Vec<&str> = text.lines().take(20).collect();
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// mununu#1525 — an `sv-yosys` source lists every property its run saw: an assertion that run
    /// could not translate is a `skipped` row with the reason. It was in neither list, so a
    /// project with one could say that all its properties hold.
    #[test]
    fn x1525_a_source_lists_the_assertions_its_run_could_not_translate() {
        let report = crate::adapter::slang::verify_auto::AutoVerifyReport {
            unsupported: vec![("m_sva_1".to_string(), "no such form".to_string())],
            ..Default::default()
        };
        let rows = cube_rows("rtl", Path::new("m.sv"), &report);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].property.as_deref(), Some("m_sva_1"));
        assert_eq!(rows[0].verdict, "skipped");
        assert_eq!(
            rows[0].reason.as_deref(),
            Some("not translated: no such form")
        );
    }
    use std::fs;
    use tempfile::tempdir;

    fn write_ctxdsl_source(dir: &Path, name: &str, content: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    const SIMPLE_LIGHT_CTXDSL: &str = r#"
context Light {
    alphabet { label tick_light; }
    automata {
        automaton Light {
            states { state green initial; state yellow; state red; }
            transitions {
                transition green -> yellow on label tick_light;
                transition yellow -> red on label tick_light;
                transition red -> green on label tick_light;
            }
        }
    }
}
"#;

    const SIMPLE_GATE_CTXDSL: &str = r#"
context Gate {
    alphabet { label tick_gate; }
    automata {
        automaton Gate {
            states { state closed initial; state open; }
            transitions {
                transition closed -> open on label tick_gate;
                transition open -> closed on label tick_gate;
            }
        }
    }
}
"#;

    fn build_two_source_config(dir: &Path) -> VerifyConfig {
        let _ = write_ctxdsl_source(dir, "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let _ = write_ctxdsl_source(dir, "gate.ctxdsl", SIMPLE_GATE_CTXDSL);
        let toml_src = r#"
[project]
name = "Demo"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[[sources]]
id = "gate"
adapter = "ctxdsl"
files = ["gate.ctxdsl"]

[alphabet]
strategy = "direct"

[composition]
semantics = "asynchronous"
members = ["light", "gate"]
name = "System"

[[properties]]
name = "no_deadlock"
template = "no_deadlock"
over = "System"

[[properties]]
name = "reach_self"
formula = "true"
over = "System"
"#;
        VerifyConfig::from_toml(toml_src).unwrap()
    }

    /// Safe capped counter — `a` caps at 4, so `bad = (a==5)` is unreachable. The safety
    /// cube decides Holds via the `{a==4, a==5}` eq-atoms alone (no cvc5 needed → the
    /// emergent-K discovery never fires → CI-safe without the subprocess tool).
    const CAPPED_SAFE_BTOR2: &str = "\
1 sort bitvec 1
2 sort bitvec 8
3 state 2 a
4 zero 2
5 init 2 3 4
6 one 2
7 constd 2 4
8 eq 1 3 7
9 add 2 3 6
10 ite 2 8 3 9
11 next 2 3 10
12 constd 2 5
13 eq 1 3 12
14 bad 13
";

    /// REPRODUCER of mununu#1398, without a tool. The model yosys writes for a register behind
    /// an asynchronous reset (`async2sync`): the storage cell has no name, and the register's
    /// name `a` is on the mux of the reset over it. With the reset undeclared the explicit
    /// lift has one unnamed cell and no state carries a value, so the atom `a == 1` names
    /// nothing. Before, it was false at every state: `never_rises` HELD for a signal that
    /// follows `go`. Now the project is refused, naming the atom. With the reset declared
    /// the name is the register's and both properties get the design's verdict.
    #[test]
    fn x1398_an_atom_no_state_carries_a_value_for_is_refused_not_decided() {
        const BEHIND_AN_ASYNC_RESET: &str = "1 sort bitvec 1\n2 input 1 go\n3 input 1 rst\n\
             4 state 1\n5 zero 1\n6 ite 1 3 5 4\n7 uext 1 6 0 a\n8 ite 1 3 5 2\n9 next 1 4 8\n";
        let project = r#"
[project]
name = "BehindAReset"

[[sources]]
id = "system"
adapter = "ctxdsl"
files = ["model.ctxdsl"]

[alphabet]
strategy = "direct"

[composition]
semantics = "synchronous"
members = ["system"]
name = "System"

[[properties]]
name = "can_rise"
formula = "mu X. ((a == 1) || (<> X))"
over = "Circuit"

[[properties]]
name = "never_rises"
formula = "nu X. ((!(a == 1)) && ([] X))"
over = "Circuit"
"#;
        let run = |resets: Vec<(String, u64)>| {
            let lifted = crate::adapter::btor2::bit_blast::translate(
                BEHIND_AN_ASYNC_RESET,
                &crate::adapter::AdapterOptions {
                    resets,
                    ..Default::default()
                },
            )
            .expect("the model lifts");
            let temp = tempdir().unwrap();
            std::fs::write(temp.path().join("model.ctxdsl"), &lifted.ctxdsl).unwrap();
            let config = VerifyConfig::from_toml(project).unwrap();
            verify_project(&config, temp.path()).map(|report| {
                report
                    .property_verdicts
                    .iter()
                    .map(|v| (v.name.clone(), v.outcome.clone()))
                    .collect::<Vec<_>>()
            })
        };
        let refusal = match run(Vec::new()) {
            Ok(verdicts) => panic!("decided on an atom that names nothing: {verdicts:?}"),
            Err(err) => err.to_string(),
        };
        assert!(
            refusal.contains("`a == 1`") && refusal.contains("`a`"),
            "the refusal names the atom and the variable: {refusal}"
        );
        assert_eq!(
            run(vec![("rst".to_string(), 0)]).expect("the declared reset is held"),
            [
                ("can_rise".to_string(), "holds".to_string()),
                ("never_rises".to_string(), "violated".to_string()),
            ]
        );
    }

    /// yosys's BTOR2 for `examples/verify/r46_synth_two_cones` (two 11-bit counters behind a
    /// reset, each with a 1-bit output that says its counter is at a value).
    const TWO_CONES: &str = r#"; BTOR description generated by Yosys 0.71+230 (git sha1 f144d5186, Release, Clang /usr/bin/clang++ 21.1.8) for module two_cones.
1 sort bitvec 1
2 input 1 a_en_i ; work.sv:17.23
3 input 1 b_en_i ; work.sv:18.23
4 input 1 clk_i ; work.sv:15.23
5 input 1 rst_ni ; work.sv:16.23
6 sort bitvec 11
7 const 6 00000000000
8 state 6
9 ite 6 5 8 7
10 const 6 11111111111
11 eq 1 9 10
12 output 11 a_max_o ; work.sv:19.23
13 state 6
14 ite 6 5 13 7
15 const 6 11111111110
16 eq 1 14 15
17 output 16 b_max_o ; work.sv:20.23
18 uext 6 9 0 cnt_a ; work.sv:22.16
19 uext 6 14 0 cnt_b ; work.sv:22.23
20 const 6 00000000001
21 add 6 9 20
22 ite 6 2 21 9
23 ite 6 5 22 7
24 next 6 8 23
25 const 6 00000000011
26 add 6 14 25
27 ite 6 3 26 14
28 ite 6 5 27 7
29 next 6 13 28
; end of yosys output
"#;

    /// mununu#1403 — two 11-bit counters behind a declared reset, jointly past the explicit
    /// lift's limit, so the project is verified per cluster; the text is yosys's for
    /// `examples/verify/r46_synth_two_cones`. Each property reads one counter through an
    /// expression atom. The cone of a cluster was seeded with the atom's text, which names
    /// nothing, so each cluster's model was one state with no register and the property over
    /// it was refused as reading a variable no state carries (before mununu#1398: VIOLATED on
    /// 0 of 1 states). The seeds are taken by the function the project path takes them with.
    #[test]
    fn x1403_a_cluster_of_a_property_over_a_register_holds_that_register() {
        let project = r#"
[project]
name = "TwoCones"

[[sources]]
id = "system"
adapter = "ctxdsl"
files = ["model.ctxdsl"]

[alphabet]
strategy = "direct"

[composition]
semantics = "synchronous"
members = ["system"]
name = "System"

[[properties]]
name = "a_max_reachable"
formula = "mu X. ((cnt_a == 2047) || (<> X))"
over = "Circuit__cl0"

[[properties]]
name = "b_max_reachable"
formula = "mu X. ((cnt_b == 2046) || (<> X))"
over = "Circuit__cl1"
"#;
        let config = VerifyConfig::from_toml(project).unwrap();
        let lifted = crate::adapter::btor2::bit_blast::translate(
            TWO_CONES,
            &crate::adapter::AdapterOptions {
                resets: vec![("rst_ni".to_string(), 1)],
                property_seeds: harvest_property_seeds(&config),
                ..Default::default()
            },
        )
        .expect("the model lifts");
        for cluster in ["Circuit__cl0", "Circuit__cl1"] {
            assert!(
                lifted.ctxdsl.contains(&format!("automaton {cluster} ")),
                "the two counters are two clusters"
            );
        }
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("model.ctxdsl"), &lifted.ctxdsl).unwrap();
        let verdicts: Vec<(String, String)> = verify_project(&config, temp.path())
            .expect("each cluster carries its counter")
            .property_verdicts
            .iter()
            .map(|v| (v.name.clone(), v.outcome.clone()))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("a_max_reachable".to_string(), "holds".to_string()),
                ("b_max_reachable".to_string(), "holds".to_string()),
            ]
        );
    }

    /// The verdicts of `project` (a `ctxdsl` project over `model.ctxdsl`) on the explicit lift
    /// of `btor2` behind the reset `rst_ni`, the seeds taken by the function the project path
    /// takes them with; a refusal is its message.
    fn verdicts_on_the_lift(btor2: &str, project: &str) -> Result<Vec<(String, String)>, String> {
        let config = VerifyConfig::from_toml(project).unwrap();
        let lifted = crate::adapter::btor2::bit_blast::translate(
            btor2,
            &crate::adapter::AdapterOptions {
                resets: vec![("rst_ni".to_string(), 1)],
                property_seeds: harvest_property_seeds(&config),
                ..Default::default()
            },
        )
        .expect("the model lifts");
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("model.ctxdsl"), &lifted.ctxdsl).unwrap();
        verify_project(&config, temp.path())
            .map(|report| {
                report
                    .property_verdicts
                    .iter()
                    .map(|v| (v.name.clone(), v.outcome.clone()))
                    .collect()
            })
            .map_err(|err| err.to_string())
    }

    /// A `ctxdsl` project over `model.ctxdsl` with the given `(name, formula, over)` properties.
    fn project_over_the_lift(properties: &[(&str, &str, &str)]) -> String {
        let mut project = String::from(
            r#"
[project]
name = "OverTheLift"

[[sources]]
id = "system"
adapter = "ctxdsl"
files = ["model.ctxdsl"]

[alphabet]
strategy = "direct"

[composition]
semantics = "synchronous"
members = ["system"]
name = "System"
"#,
        );
        for (name, formula, over) in properties {
            project.push_str(&format!(
                "\n[[properties]]\nname = \"{name}\"\nformula = \"{formula}\"\nover = \"{over}\"\n"
            ));
        }
        project
    }

    /// A 2-bit counter `cnt` behind the reset `rst_ni`, stepped by `en_i`, in yosys's shape
    /// (the register unnamed, its name on a `uext`). Its outputs are the cases of "what a
    /// property can name that is not a register": `hit_o` (1 bit, the state alone: `cnt == 3`),
    /// `both_o` (1 bit, reads an input: `hit_o & en_i`), `never_o` (1 bit, never 1) and `cnt_o`
    /// (2 bits).
    const COUNTER_WITH_OUTPUTS: &str = r#"1 sort bitvec 1
2 input 1 clk_i
3 input 1 en_i
4 input 1 rst_ni
5 sort bitvec 2
6 const 5 00
7 state 5
8 ite 5 4 7 6
9 const 5 11
10 eq 1 8 9
11 output 10 hit_o
12 and 1 10 3
13 output 12 both_o
14 output 8 cnt_o
15 const 1 0
16 and 1 10 15
17 output 16 never_o
18 uext 5 8 0 cnt
19 const 5 01
20 add 5 8 19
21 ite 5 3 20 8
22 ite 5 4 21 6
23 next 5 7 22
"#;

    /// mununu#1400 — a property of a project that names a 1-bit output of the lifted design.
    /// The output had no value in the model, so the atom was refused as an unregistered
    /// predicate (before mununu#1398: false at every state, and the reachability VIOLATED).
    /// One case per kind of output, each beside a comparison over the register so the model's
    /// values stay numbers: the bare atom, the atom compared with 1, an output that reads an
    /// input, and an output that is never 1 — a verdict (`violated`), not a refusal.
    #[test]
    fn x1400_a_one_bit_output_a_property_reads_has_a_value_in_every_state() {
        let project = project_over_the_lift(&[
            ("hit_reachable", "mu X. (hit_o || (<> X))", "Circuit"),
            (
                "hit_is_three",
                "nu X. (((!hit_o) || (cnt == 3)) && ([] X))",
                "Circuit",
            ),
            (
                "three_is_hit",
                "nu X. (((!(cnt == 3)) || (hit_o == 1)) && ([] X))",
                "Circuit",
            ),
            ("both_reachable", "mu X. (both_o || (<> X))", "Circuit"),
            (
                "both_only_at_three",
                "nu X. (((!both_o) || hit_o) && ([] X))",
                "Circuit",
            ),
            ("hit_always", "nu X. (hit_o && ([] X))", "Circuit"),
            ("never_reachable", "mu X. (never_o || (<> X))", "Circuit"),
        ]);
        let verdicts = verdicts_on_the_lift(COUNTER_WITH_OUTPUTS, &project)
            .expect("every atom names a 1-bit output or compares the register");
        let expected = [
            ("hit_reachable", "holds"),
            ("hit_is_three", "holds"),
            ("three_is_hit", "holds"),
            ("both_reachable", "holds"),
            ("both_only_at_three", "holds"),
            ("hit_always", "violated"),
            ("never_reachable", "violated"),
        ];
        assert_eq!(
            verdicts,
            expected.map(|(name, outcome)| (name.to_string(), outcome.to_string()))
        );
    }

    /// mununu#1400 — what is NOT read as true or false, each refused in the user's names: an
    /// output wider than one bit (no value is carried for it), and a register wider than one
    /// bit named bare (it has a value; the message shows the comparison to write).
    #[test]
    fn x1400_a_wider_signal_named_bare_is_refused_with_the_comparison_to_write() {
        let wide_output = verdicts_on_the_lift(
            COUNTER_WITH_OUTPUTS,
            &project_over_the_lift(&[("p", "mu X. (cnt_o || (<> X))", "Circuit")]),
        )
        .expect_err("a 2-bit output is not a truth");
        assert!(
            wide_output.contains("references predicate 'cnt_o'"),
            "{wide_output}"
        );
        let wide_register = verdicts_on_the_lift(
            COUNTER_WITH_OUTPUTS,
            &project_over_the_lift(&[("p", "mu X. (cnt || (<> X))", "Circuit")]),
        )
        .expect_err("a 2-bit register is not a truth");
        assert!(
            wide_register.contains("references predicate 'cnt'")
                && wide_register.contains("takes values other than 0 and 1")
                && wide_register.contains("`cnt == "),
            "{wide_register}"
        );
    }

    /// mununu#1400 — `examples/verify/r46_synth_two_cones` with its properties as shipped: each
    /// names the 1-bit output of one counter. The project is verified per cluster (22 state
    /// bits), and each cluster's model carries its own output.
    #[test]
    fn x1400_a_cluster_carries_the_one_bit_output_its_property_reads() {
        let project = project_over_the_lift(&[
            (
                "a_max_reachable",
                "mu X. (a_max_o || (<> X))",
                "Circuit__cl0",
            ),
            (
                "b_max_reachable",
                "mu X. (b_max_o || (<> X))",
                "Circuit__cl1",
            ),
        ]);
        assert_eq!(
            verdicts_on_the_lift(TWO_CONES, &project).expect("each cluster carries its output"),
            [
                ("a_max_reachable".to_string(), "holds".to_string()),
                ("b_max_reachable".to_string(), "holds".to_string()),
            ]
        );
    }

    #[test]
    fn safety_cube_pass_decides_btor2_source_when_enabled() {
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("design.btor2"), CAPPED_SAFE_BTOR2).unwrap();
        let toml_src = r#"
[project]
name = "CubeSmoke"
safety_cube = true

[[sources]]
id = "design"
adapter = "btor2"
files = ["design.btor2"]

[composition]
semantics = "asynchronous"
members = ["design"]
name = "System"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        assert!(
            config.project.safety_cube,
            "`[project] safety_cube = true` parses"
        );
        // End-to-end: `verify_project` treats the btor2 source as cube-only (not
        // composable → members = []), runs the cube on it, and reports the verdict.
        let report = verify_project(&config, temp.path()).expect("verify_project succeeds");
        assert_eq!(
            report.safety_cube_results.len(),
            1,
            "one btor2 source with a `bad` node ⇒ one cube result"
        );
        assert_eq!(report.safety_cube_results[0].source_id, "design");
        assert_eq!(
            report.safety_cube_results[0].verdict, "holds",
            "capped counter: bad (a==5) unreachable ⇒ safe"
        );
        assert!(
            report.property_verdicts.is_empty(),
            "a cube-only project has no mu-calculus property verdicts"
        );
    }

    #[test]
    #[ignore = "requires slang + sv2v + Yosys + z3 (use the mununu-sva docker image); run with --ignored"]
    fn e2e_sv_safety_cube_reports_slang_sva_verdict() {
        // `[project] safety_cube = true` routes an sv-yosys source through the slang SVA
        // front-end (verify_auto), so each `assert property` becomes a cube obligation —
        // independently of sv2v (which silently drops SVA). The one-hot state invariant
        // `$onehot0(state_q)` HOLDS, and it is reported per-assertion in
        // `safety_cube_results` (property = the slang assertion name).
        const SV: &str = r#"module onehot_fsm (input logic clk, input logic rst_ni, input logic go_i);
  localparam logic [2:0] S0 = 3'b001, S1 = 3'b010, S2 = 3'b100;
  logic [2:0] state_q, state_d;
  always_comb begin
    state_d = state_q;
    unique case (state_q)
      S0: if (go_i) state_d = S1;
      S1: state_d = S2;
      S2: state_d = S0;
      default: state_d = S0;
    endcase
  end
  always_ff @(posedge clk or negedge rst_ni) begin
    if (!rst_ni) state_q <= S0;
    else         state_q <= state_d;
  end
  OneHotState_A: assert property (@(posedge clk) disable iff (!rst_ni) $onehot0(state_q));
endmodule
"#;
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("onehot_fsm.sv"), SV).unwrap();
        let toml_src = r#"
[project]
name = "SvSafetyCube"
safety_cube = true

[[sources]]
id = "fsm"
adapter = "sv-yosys"
files = ["onehot_fsm.sv"]
options = { top = "onehot_fsm", resets = ["rst_ni=low"] }

[composition]
semantics = "asynchronous"
members = ["fsm"]
name = "System"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let report = verify_project(&config, temp.path()).expect("verify_project succeeds");
        // The design's single SVA assertion is reported per-property (slang names it
        // `<module>_sva_<index>`, e.g. `onehot_fsm_sva_0`) and the one-hot invariant HOLDS.
        let r = report
            .safety_cube_results
            .iter()
            .find(|r| r.source_id == "fsm")
            .unwrap_or_else(|| {
                panic!(
                    "the sv-yosys source's slang SVA assertion is reported; got {:?}",
                    report.safety_cube_results
                )
            });
        assert!(
            r.property.is_some(),
            "an sv-yosys safety-cube result carries the slang assertion name: {r:?}"
        );
        assert_eq!(
            r.verdict, "holds",
            "the one-hot state invariant HOLDS (slang SVA → cube): {r:?}"
        );
        // mununu#1343 — a decided row has no reason, and the run's notes reach the report
        // under the source's id.
        assert_eq!(r.reason, None, "{r:?}");
        assert!(
            report
                .safety_cube_notes
                .iter()
                .any(|n| n.source_id == "fsm" && !n.summary.is_empty()),
            "the run's notes are on the report: {:?}",
            report.safety_cube_notes
        );
        // A source the run refuses (its declared reset is no input of the design) has one
        // `skipped` row with the refusal, where it had no row.
        let refused = toml_src.replace("rst_ni=low", "no_such_input=low");
        let config = VerifyConfig::from_toml(&refused).unwrap();
        let pass = run_safety_cube_pass(&config, temp.path());
        assert_eq!(pass.results.len(), 1, "{:?}", pass.results);
        let row = &pass.results[0];
        assert_eq!(
            (row.source_id.as_str(), row.verdict.as_str(), &row.property),
            ("fsm", "skipped", &None),
            "{row:?}"
        );
        assert!(
            row.reason
                .as_deref()
                .is_some_and(|r| r.contains("no_such_input")),
            "{row:?}"
        );
    }

    #[test]
    fn safety_cube_pass_gives_a_skipped_row_with_a_reason_to_a_source_it_cannot_run() {
        let temp = tempdir().unwrap();
        // A `btor2` source with NO `bad` node, and one whose file is missing: each has one
        // `skipped` row with its reason (mununu#1225 — they used to have no row).
        let no_bad = "1 sort bitvec 8\n2 state 1 a\n3 zero 1\n4 init 1 2 3\n5 next 1 2 2\n";
        std::fs::write(temp.path().join("nobad.btor2"), no_bad).unwrap();
        let toml_src = r#"
[project]
name = "CubeSkip"
safety_cube = true

[[sources]]
id = "nobad"
adapter = "btor2"
files = ["nobad.btor2"]

[[sources]]
id = "absent"
adapter = "btor2"
files = ["absent.btor2"]

[composition]
semantics = "asynchronous"
members = ["nobad"]
name = "System"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let pass = run_safety_cube_pass(&config, temp.path());
        let rows: Vec<(&str, &str, Option<&str>)> = pass
            .results
            .iter()
            .map(|r| {
                (
                    r.source_id.as_str(),
                    r.verdict.as_str(),
                    r.reason.as_deref(),
                )
            })
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!((rows[0].0, rows[0].1), ("nobad", "skipped"));
        assert!(
            rows[0].2.is_some_and(|r| r.contains("no `bad` property")),
            "{rows:?}"
        );
        assert_eq!((rows[1].0, rows[1].1), ("absent", "skipped"));
        assert!(
            rows[1].2.is_some_and(|r| r.contains("could not be read")),
            "{rows:?}"
        );
    }

    /// mununu#1507 — a guarded box follows only some steps, so a state outside `phi` that the
    /// other steps reach is no violation, and the shortest path to one is no counterexample.
    #[test]
    fn x1507_a_guarded_safety_shape_has_no_violating_states() {
        use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx};
        let mut b = Clts::<DefaultStateIdx, DefaultLabelIdx>::builder();
        b.state("s0").initial("s0");
        let clts = b.build().unwrap();
        let env = crate::mu_calculus::Environment::new(1)
            .with_predicate("q", std::iter::once(false).collect());
        let violations = |text: &str| {
            let formula = crate::mu_calculus::parser::parse(text).unwrap();
            safety_body_violations(&formula, &clts, &env, &EvaluationOptions::default())
        };
        assert!(violations("nu X. (q && [] X)").is_some_and(|bad| bad[0]));
        for guard in ["req_next = {q}", "forb_cur = {q}", "ctrl = controllable"] {
            let text = format!("nu X. (q && [ ({guard}) ] X)");
            assert_eq!(violations(&text), None, "{text}");
        }
    }

    /// mununu#594 — the counterexample for a safety property is a SHORTEST PATH to a `!phi`
    /// state, the cap is configurable, and a truncated trace still names where it was going.
    /// The issue's 25-step chain ending in `Bad` under `never(Bad)`: at the default cap (20)
    /// the printed steps are cut but `violating_state` is `Bad`; at a raised cap the whole
    /// 26-step path is printed and ends in `Bad`. A second component with a free self-loop does
    /// not divert the path (the old walk spent its cap on such cycles).
    #[test]
    fn x594_safety_counterexample_is_a_shortest_path_with_a_configurable_cap() {
        let mut chain = String::from(
            "context Chain { automata { automaton C { controllable { } states { state S0 initial; ",
        );
        for i in 1..=25 {
            chain.push_str(&format!("state S{i}; "));
        }
        chain.push_str("state Bad; } transitions { ");
        for i in 0..25 {
            chain.push_str(&format!("transition S{i} -> S{} on label step; ", i + 1));
        }
        chain.push_str(
            "transition S25 -> Bad on label boom; transition Bad -> Bad on label stay; } } } }",
        );
        const NOISE: &str = "context Noise { automata { automaton N { controllable { } states { state N0 initial; state N1; } transitions { transition N0 -> N1 on label n_a; transition N1 -> N0 on label n_b; } } } }";
        let run = |max_steps: Option<usize>| {
            let temp = tempdir().unwrap();
            let _ = write_ctxdsl_source(temp.path(), "chain.ctxdsl", &chain);
            let _ = write_ctxdsl_source(temp.path(), "noise.ctxdsl", NOISE);
            let cap_line = max_steps
                .map(|n| format!("counterexample_max_steps = {n}\n"))
                .unwrap_or_default();
            let toml_src = format!(
                r#"
{cap_line}[project]
name = "Chain"
[[sources]]
id = "c"
adapter = "ctxdsl"
files = ["chain.ctxdsl"]
[[sources]]
id = "n"
adapter = "ctxdsl"
files = ["noise.ctxdsl"]
[alphabet]
strategy = "direct"
[composition]
semantics = "asynchronous"
members = ["c", "n"]
name = "Sys"
[[properties]]
name = "never_bad"
template = "never"
args = {{ BAD = "Bad" }}
over = "Sys"
"#
            );
            let config = VerifyConfig::from_toml(&toml_src).unwrap();
            verify_project(&config, temp.path()).expect("verify_project succeeds")
        };

        let report = run(None);
        assert_eq!(
            report.counterexample_max_steps, 20,
            "the default cap rides the report"
        );
        let v = &report.property_verdicts[0];
        assert!(!v.satisfied(), "Bad is reachable");
        let w = v.counterexample.as_ref().expect("a witness");
        assert_eq!(w.steps.len(), 20, "cut at the default cap");
        assert!(matches!(w.termination, TraceTermination::LengthLimit));
        assert!(
            w.violating_state
                .as_deref()
                .is_some_and(|s| s.contains("Bad")),
            "a truncated trace still names the violating state: {:?}",
            w.violating_state
        );
        assert!(
            w.steps.iter().all(|s| s.label == "step"),
            "the shortest path never spends a step on the noise component: {:?}",
            w.steps.iter().map(|s| s.label.as_str()).collect::<Vec<_>>()
        );

        let report = run(Some(40));
        assert_eq!(report.counterexample_max_steps, 40);
        let w = report.property_verdicts[0]
            .counterexample
            .as_ref()
            .expect("a witness");
        assert_eq!(
            w.steps.len(),
            26,
            "25 steps + boom: the whole shortest path"
        );
        assert!(w.steps.last().unwrap().successor_state.contains("Bad"));
        assert!(matches!(w.termination, TraceTermination::Sink));
    }

    /// mununu#595 — environment assumptions on the verify path. The issue's sanity model as a
    /// source: `M` may idle forever (`wait`), cycle `S0-b-S1-c-S0`, or `go` to `Goal`. Without an
    /// assumption `AF Goal` is trivially violated; under the declared ones the verdict is
    /// CONDITIONAL and comes with its non-vacuity gate, which catches the assumption no path can
    /// satisfy (`GF go`: `go` fires at most once).
    #[test]
    fn x595_a_property_under_assumptions_is_conditional_and_gated() {
        const M: &str = "context Fair { automata { automaton M { controllable { } states { state S0 initial; state S1; state Goal; } transitions { transition S0 -> S0 on label wait; transition S0 -> Goal on label go; transition S0 -> S1 on label b; transition S1 -> S0 on label c; transition Goal -> Goal on label g; } } } }";
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "m.ctxdsl", M);
        let toml_src = r#"
[project]
name = "Fair"
[[sources]]
id = "m"
adapter = "ctxdsl"
files = ["m.ctxdsl"]
[alphabet]
strategy = "direct"
[composition]
semantics = "asynchronous"
members = ["m"]
name = "Sys"
[[assumptions]]
name = "env_takes_go"
kind = "edge"
atom = "go"
[[assumptions]]
name = "env_takes_b"
kind = "edge"
atom = "b"
[[assumptions]]
name = "go_weakly_fair"
kind = "weak"
atom = "go"
[[properties]]
name = "plain"
template = "always_eventually"
args = { TARGET = "Goal" }
[[properties]]
name = "under_go"
template = "fair_always_eventually"
args = { TARGET = "Goal" }
assumptions = ["env_takes_go"]
[[properties]]
name = "under_b"
template = "fair_always_eventually"
args = { TARGET = "Goal" }
assumptions = ["env_takes_b"]
[[properties]]
name = "resp_under_weak_go"
template = "fair_response"
args = { TRIGGER = "S0", RESPONSE = "Goal" }
assumptions = ["go_weakly_fair"]
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        assert!(config.validate().is_empty(), "{:?}", config.validate());
        let report = verify_project(&config, temp.path()).expect("verify runs");
        let by = |n: &str| {
            report
                .property_verdicts
                .iter()
                .find(|v| v.name == n)
                .unwrap_or_else(|| panic!("{n} in {:?}", report.property_verdicts))
        };
        // No gate probe leaks into the report as a property of its own.
        assert_eq!(report.property_verdicts.len(), 4);
        assert!(
            !report
                .property_verdicts
                .iter()
                .any(|v| v.name.ends_with("__fair_path")),
            "the gate is folded into its property, not reported"
        );
        // Unconditional: `always_eventually` is AG EF, and Goal IS reachable from everywhere but
        // Goal is a sink, so … it holds; the point of the fixture is the conditional ones.
        let plain = by("plain");
        assert!(plain.assumptions.is_empty() && plain.fair_path_exists.is_none());
        // `GF go` is unsatisfiable: the property holds for nothing, and the gate says so.
        let under_go = by("under_go");
        assert_eq!(under_go.assumptions, vec!["env_takes_go".to_string()]);
        assert!(under_go.satisfied(), "A_C F Goal is vacuously true");
        assert_eq!(
            under_go.fair_path_exists,
            Some(false),
            "no fair path — VACUOUS"
        );
        assert!(
            under_go.formula.contains("labels = { go }"),
            "the body is the fair-EG encoding: {}",
            under_go.formula
        );
        // `GF b` is satisfiable and the fair cycle avoids Goal: a GENUINE violation.
        let under_b = by("under_b");
        assert!(!under_b.satisfied());
        assert_eq!(under_b.fair_path_exists, Some(true));
        // Weak fairness of `go` on M: the cycle disables `go` at S1 infinitely often, so a weakly
        // fair path avoids Goal — violated, non-vacuously.
        let resp = by("resp_under_weak_go");
        assert!(!resp.satisfied());
        assert_eq!(resp.fair_path_exists, Some(true));
        assert!(
            matches!(&resp.formula_source, PropertyFormulaSource::Template { id, .. } if id == "fair_response"),
            "sourced from the fair template: {:?}",
            resp.formula_source
        );
    }

    /// mununu#591 — a parameterised automaton as a `verify` source. The composition's members
    /// are resolved to the names the source REALIZES to: `w.*` is every instance (`Worker_0`,
    /// `Worker_1`), and bare `w` — "the first automaton" — is every instance of that template,
    /// never one of them. Before, both resolved to the declared `Worker`, which the expansion
    /// does not keep, and realization failed with `unknown member 'Worker'`.
    #[test]
    fn x591_a_parameterised_automaton_is_a_verify_source_by_its_instances() {
        const WORKERS: &str = r#"
context Workers {
    ranges { range Ws = 0 ..= 1; }
    automata {
        automaton Worker {
            parameters { param i in Ws; }
            controllable { }
            states { state Idle initial; state Busy; }
            transitions {
                transition Idle -> Busy on label start[i];
                transition Busy -> Idle on label done[i];
            }
        }
    }
}
"#;
        for members in ["[\"w.*\"]", "[\"w\"]"] {
            let temp = tempdir().unwrap();
            let _ = write_ctxdsl_source(temp.path(), "workers.ctxdsl", WORKERS);
            let toml_src = format!(
                r#"
[project]
name = "ParamWorkers"
[[sources]]
id = "w"
adapter = "ctxdsl"
files = ["workers.ctxdsl"]
[alphabet]
strategy = "direct"
[composition]
semantics = "asynchronous"
members = {members}
name = "Pool"
[[properties]]
name = "busy_reachable"
template = "reachable"
args = {{ TARGET = "Busy" }}
over = "Pool"
"#
            );
            let config = VerifyConfig::from_toml(&toml_src).unwrap();
            let report = verify_project(&config, temp.path())
                .unwrap_or_else(|e| panic!("members = {members}: verify_project fails: {e}"));
            assert_eq!(
                report.composition.members,
                vec!["Worker_0".to_string(), "Worker_1".to_string()],
                "members = {members}: both instances compose"
            );
            let v = report
                .property_verdicts
                .iter()
                .find(|v| v.name == "busy_reachable")
                .expect("the property is evaluated");
            assert!(
                v.satisfied(),
                "members = {members}: Busy is reachable in the pool"
            );
        }
    }

    #[test]
    fn inspect_project_reports_alphabet_states_and_predicates() {
        let temp = tempdir().unwrap();
        let config = build_two_source_config(temp.path());
        let inspection = inspect_project(&config, temp.path()).expect("inspection succeeded");
        assert_eq!(inspection.project, "Demo");
        assert_eq!(inspection.composition.info.name, "System");
        // Every source's automaton is in the per-automaton list, plus
        // the composed automaton itself.
        let names: Vec<_> = inspection
            .automata
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert!(names.contains(&"Light"));
        assert!(names.contains(&"Gate"));
        // Composition alphabet is the union of every member's alphabet.
        // Light fires `tick_light`; Gate fires `tick_gate`.
        assert!(
            inspection
                .composition
                .alphabet
                .iter()
                .any(|l| l == "tick_light")
        );
        assert!(
            inspection
                .composition
                .alphabet
                .iter()
                .any(|l| l == "tick_gate")
        );
    }

    #[test]
    fn inspect_project_runs_even_when_no_properties_declared() {
        // Sanity: `inspect_project` deliberately ignores `[[properties]]`
        // and never evaluates a formula. A config that would normally
        // declare properties should still inspect cleanly.
        let temp = tempdir().unwrap();
        let mut config = build_two_source_config(temp.path());
        config.properties.clear();
        let inspection = inspect_project(&config, temp.path()).expect("inspection succeeded");
        assert!(!inspection.automata.is_empty());
    }

    #[test]
    fn parameterised_count_expands_into_n_instances() {
        // Authoring a single `[[sources]]` with `count = 3` and a
        // file referencing `{instance_id}` expands to three
        // independent automata under the composition.
        let temp = tempdir().unwrap();
        let templated = r#"
context Worker_{instance_id} {
    alphabet { label tick_{instance_id}; }
    automata {
        automaton Worker_{instance_id} {
            states { state Idle initial; state Busy; }
            transitions {
                transition Idle -> Busy on label tick_{instance_id};
                transition Busy -> Idle on label tick_{instance_id};
            }
        }
    }
}
"#;
        let _ = write_ctxdsl_source(temp.path(), "worker.ctxdsl", templated);
        let toml_src = r#"
[project]
name = "Parameterised"

[[sources]]
id = "worker"
adapter = "ctxdsl"
files = ["worker.ctxdsl"]
count = 3

[alphabet]
strategy = "direct"

[composition]
semantics = "asynchronous"
members = ["worker_0", "worker_1", "worker_2"]
name = "PoolSystem"

[[properties]]
name = "alive"
formula = "true"
over = "PoolSystem"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let report = verify_project(&config, temp.path()).expect("verify pipeline succeeded");
        assert_eq!(report.sources.len(), 3);
        let ids: Vec<&str> = report.sources.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains(&"worker_0"));
        assert!(ids.contains(&"worker_1"));
        assert!(ids.contains(&"worker_2"));
        assert_eq!(
            report.composition.members,
            vec![
                "Worker_worker_0".to_string(),
                "Worker_worker_1".to_string(),
                "Worker_worker_2".to_string(),
            ]
        );
    }

    #[test]
    fn count_one_is_indistinguishable_from_omitted() {
        // Backwards-compat: `count = 1` (explicit) matches the
        // legacy single-instance behaviour. No expansion.
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "Singleton"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]
count = 1

[composition]
semantics = "asynchronous"
members = ["light"]
name = "S"

[[properties]]
name = "p"
formula = "true"
over = "S"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let report = verify_project(&config, temp.path()).expect("verify succeeded");
        assert_eq!(report.sources.len(), 1);
        assert_eq!(report.sources[0].id, "light");
    }

    #[test]
    fn count_zero_is_a_config_error() {
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "Zero"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]
count = 0

[composition]
semantics = "asynchronous"
members = ["light"]
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        match err {
            VerifyError::ConfigValidationFailed(issues) => {
                assert!(issues.iter().any(|i| matches!(
                    i,
                    crate::verify::config::ConfigIssue::SourceCountZero { source_id } if source_id == "light"
                )));
            }
            other => panic!("expected ConfigValidationFailed, got {other:?}"),
        }
    }

    #[test]
    fn additional_files_on_single_file_adapter_warn_but_succeed() {
        // The xstate adapter only consumes one file. If the user
        // over-specifies `files = ["a.xstate.json", "extra.xstate.json"]`,
        // the orchestrator reads both, dispatches only the primary,
        // and the warn helper logs the dropped extras. The verdict
        // should still match the primary-file-only result.
        let temp = tempdir().unwrap();
        let xstate = r#"{ "id": "primary", "initial": "s0", "states": { "s0": {} } }"#;
        let extra = r#"{ "id": "extra", "initial": "x0", "states": { "x0": {} } }"#;
        let _ = write_ctxdsl_source(temp.path(), "primary.xstate.json", xstate);
        let _ = write_ctxdsl_source(temp.path(), "extra.xstate.json", extra);
        let toml_src = r#"
[project]
name = "MultiFileWarn"

[[sources]]
id = "x"
adapter = "xstate"
files = ["primary.xstate.json", "extra.xstate.json"]

[composition]
semantics = "asynchronous"
members = ["x"]
name = "S"

[[properties]]
name = "p"
formula = "true"
over = "S"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let report = verify_project(&config, temp.path()).expect("multi-file dispatch succeeds");
        assert_eq!(report.sources.len(), 1);
        // The XState adapter consumed only the primary file — the
        // automaton in the composition came from `primary.xstate.json`.
        assert_eq!(report.sources[0].id, "x");
        let v = &report.property_verdicts[0];
        assert!(v.satisfied());
        // IR-track P3.1 — the 3-valued summary mirrors the 2-valued
        // result on the bit-blast path: every initial state is a
        // definite KleeneT (satisfying `true`), no KleeneBot.
        let s = &v.initial_verdict_summary;
        assert_eq!(s.true_cells, v.initial_satisfying.len());
        assert_eq!(s.true_cells + s.false_cells, v.initial_states.len());
        assert_eq!(s.unknown_cells, 0, "bit-blast verify path has no ⊥");
        assert_eq!(s.false_cells, 0, "satisfied ⇒ no violating initial state");
    }

    /// mununu#1267 — the sidecar a project source names is refused when it does not parse.
    /// The lint only reads key names, and every reader after it took such a text as "nothing
    /// declared": with `predicates` in it, the source would have gone down the bit-blast
    /// route with no word that the cube route was asked for. The refusal comes before the
    /// lift, so the test needs no yosys.
    #[test]
    fn x1267_a_project_sidecar_that_does_not_parse_fails_its_source() {
        let temp = tempdir().unwrap();
        write_ctxdsl_source(
            temp.path(),
            "cube_ctr.sv",
            "module cube_ctr (input logic clk);\nendmodule\n",
        );
        write_ctxdsl_source(
            temp.path(),
            "cube_ctr.mununu.json",
            "{ \"module\": \"cube_ctr\",\n  \"predicates\": [ { \"name\": \"cnt_zero\", \"register\": \"cnt\", \"value\": \"zero\" } ] }",
        );
        let toml_src = r#"
[project]
name = "CubeCtr"

[[sources]]
id = "ctr"
adapter = "sv-yosys"
files = ["cube_ctr.sv"]

[sources.options]
sidecar = "cube_ctr.mununu.json"

[composition]
semantics = "synchronous"
members = ["ctr"]
name = "Sys"

[[properties]]
name = "init_is_zero"
formula = "cnt_zero"
over = "cube_ctr"
"#;
        let config = VerifyConfig::from_toml(toml_src).expect("parse manifest");
        let err = verify_project(&config, temp.path())
            .expect_err("a sidecar no reader can parse fails the source");
        let VerifyError::AdapterTranslationFailed {
            source_id, message, ..
        } = &err
        else {
            panic!("the source's own failure, got {err:?}");
        };
        assert_eq!(source_id, "ctr");
        assert!(
            message.contains("cube_ctr.mununu.json` does not parse") && message.contains("line 2"),
            "{message}"
        );
    }

    /// IR-track P3.3 — a sidecar with `predicates` routes the SV source
    /// through the predicate-cube (3-valued KMTS) verify path:
    /// SV → BTOR2 → `predicate_cube_lift` → 3-valued evaluate. The cube has
    /// `2^|P|` cells (not the bit-blast explicit space), the formula binds
    /// to the declared `cnt_zero` predicate (the bit-blast path wouldn't
    /// define it), and the verdict is DEFINITE (no ⊥). yosys-gated.
    #[test]
    fn predicate_cube_sidecar_routes_verify_through_3valued_cube() {
        if !crate::adapter::yosys::yosys_can_read_slang() {
            eprintln!("skip: yosys with read_slang not installed");
            return;
        }
        let temp = tempdir().unwrap();
        // 2-bit up-counter; cnt inits to 0 under the default setundef -zero.
        let sv = "module cube_ctr (input logic clk, input logic rst);\n  \
            logic [1:0] cnt;\n  \
            always_ff @(posedge clk) cnt <= rst ? 2'd0 : cnt + 2'd1;\n\
            endmodule\n";
        let sidecar = r#"{
  "$schema": "mununu_sv_annotation_v1",
  "module": "cube_ctr",
  "source": "cube_ctr.sv",
  "predicates": [ { "name": "cnt_zero", "register": "cnt", "value": 0 } ]
}"#;
        write_ctxdsl_source(temp.path(), "cube_ctr.sv", sv);
        write_ctxdsl_source(temp.path(), "cube_ctr.mununu.json", sidecar);
        let toml_src = r#"
[project]
name = "CubeCtr"

[[sources]]
id = "ctr"
adapter = "sv-yosys"
files = ["cube_ctr.sv"]

[sources.options]
sidecar = "cube_ctr.mununu.json"

[composition]
semantics = "synchronous"
members = ["ctr"]
name = "Sys"

[[properties]]
name = "init_is_zero"
formula = "cnt_zero"
over = "cube_ctr"

[[properties]]
name = "always_zero"
formula = "nu X. (cnt_zero && [] X)"
over = "cube_ctr"
"#;
        let config = VerifyConfig::from_toml(toml_src).expect("parse manifest");
        let report = verify_project(&config, temp.path()).expect("cube verify runs");
        let verdict = |n: &str| {
            report
                .property_verdicts
                .iter()
                .find(|v| v.name == n)
                .unwrap_or_else(|| panic!("missing verdict for '{n}'"))
        };

        // The cube path ran: the predicate cube has 2^|P| = 2 cells (the
        // bit-blast path would enumerate the explicit register space). This
        // asserts the *plumbing* — routing + 3-valued eval + the
        // predicate-name resolution — not the lift's initial-state
        // soundness (the same `predicate_cube_lift` cegar uses, validated
        // by M.4); P3.4 re-validates per-fixture verdict polarity.
        let init = verdict("init_is_zero");
        assert_eq!(init.total_states, 2, "predicate cube has 2^|P| = 2 cells");
        // The bare atom `cnt_zero` binds to the cube's Kleene label and is
        // value-sensitive: it holds at exactly one of the two cells (not a
        // vacuous all-true / all-false fallthrough). The bit-blast path
        // would not even define `cnt_zero`.
        assert_eq!(
            init.satisfying_states, 1,
            "cnt_zero holds at exactly one cube cell (value-sensitive bind)"
        );
        // DEFINITE 3-valued verdict — no KleeneBot — the P3.3 done-criterion.
        assert_eq!(
            init.initial_verdict_summary.unknown_cells, 0,
            "the cube path produced a definite verdict (no ⊥)"
        );

        // □cnt_zero (νX. cnt_zero ∧ []X) holds nowhere — the counter leaves
        // 0, so the box modality over the cube's may-edges falsifies it.
        // Exercises the 3-valued modal evaluator over the lifted KMTS.
        let always = verdict("always_zero");
        assert_eq!(always.total_states, 2);
        assert_eq!(
            always.satisfying_states, 0,
            "□cnt_zero holds in no cube cell (counter advances off 0)"
        );
        assert_eq!(
            always.initial_verdict_summary.unknown_cells, 0,
            "definite verdict on the modal property"
        );
        assert!(!always.satisfied());
    }

    #[test]
    fn missing_additional_file_surfaces_as_source_read_failure() {
        // If the additional file doesn't exist on disk, the
        // orchestrator surfaces the same `SourceReadFailed` error as
        // a missing primary file — fail-fast, not silent.
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "MissingExtra"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl", "missing.ctxdsl"]

[composition]
semantics = "asynchronous"
members = ["light"]
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        match err {
            VerifyError::SourceReadFailed { path, .. } => {
                assert!(path.ends_with("missing.ctxdsl"));
            }
            other => panic!("expected SourceReadFailed, got {other:?}"),
        }
    }

    #[test]
    fn end_to_end_two_ctxdsl_sources_synchronous() {
        let temp = tempdir().unwrap();
        let config = build_two_source_config(temp.path());
        let report = verify_project(&config, temp.path()).expect("verify pipeline succeeded");

        assert_eq!(report.project, "Demo");
        assert_eq!(report.sources.len(), 2);
        assert_eq!(report.sources[0].id, "light");
        assert_eq!(report.sources[0].adapter, "ctxdsl");
        assert_eq!(report.sources[0].automaton.as_deref(), Some("Light"));
        assert_eq!(report.sources[1].automaton.as_deref(), Some("Gate"));
        assert_eq!(report.composition.name, "System");
        assert_eq!(report.composition.semantics, "asynchronous");
        assert_eq!(
            report.composition.members,
            vec!["Light".to_string(), "Gate".to_string()]
        );
        assert_eq!(report.property_verdicts.len(), 2);
        // `true` is satisfied everywhere; verdict.satisfied() should be true.
        let reach = report
            .property_verdicts
            .iter()
            .find(|v| v.name == "reach_self")
            .unwrap();
        assert!(reach.satisfied());
        assert!(reach.total_states > 0);
        match &reach.formula_source {
            PropertyFormulaSource::Inline => {}
            other => panic!("expected Inline, got {other:?}"),
        }
        // Template-sourced verdict carries the template id.
        let no_dl = report
            .property_verdicts
            .iter()
            .find(|v| v.name == "no_deadlock")
            .unwrap();
        match &no_dl.formula_source {
            PropertyFormulaSource::Template { id, .. } => assert_eq!(id, "no_deadlock"),
            other => panic!("expected Template, got {other:?}"),
        }
    }

    #[test]
    fn config_validation_failures_short_circuit() {
        // Build a config whose `[composition].members` references an unknown source id.
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "Bad"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[composition]
semantics = "synchronous"
members = ["light", "ghost"]
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        match err {
            VerifyError::ConfigValidationFailed(issues) => {
                assert!(issues.iter().any(|i| matches!(
                    i,
                    crate::verify::config::ConfigIssue::CompositionUnknownMember { id, .. } if id == "ghost"
                )));
            }
            other => panic!("expected ConfigValidationFailed, got {other:?}"),
        }
    }

    #[test]
    fn unknown_adapter_returns_dispatch_error() {
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "x.txt", "// not really anything");
        let toml_src = r#"
[project]
name = "X"

[[sources]]
id = "x"
adapter = "made-up-adapter"
files = ["x.txt"]

[composition]
semantics = "synchronous"
members = ["x"]

[[properties]]
name = "p"
formula = "true"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        assert!(matches!(
            err,
            VerifyError::UnknownAdapter { adapter, .. } if adapter == "made-up-adapter"
        ));
    }

    /// MIG-4 (S-track migration) — the `sv-yosys` KMTS route is a
    /// recognized adapter. CI-safe: the route calls `yosys`, but if
    /// yosys is absent the dispatch returns `AdapterTranslationFailed`
    /// (a locate_yosys error), NOT `UnknownAdapter` — so this holds
    /// regardless of whether yosys is installed. (When yosys IS present
    /// the route runs the full SV→BTOR2→bit-blast chain.)
    #[test]
    fn sv_yosys_adapter_route_is_recognized() {
        let result = dispatch_adapter(
            "sv-yosys",
            "src0",
            std::path::Path::new("work.sv"),
            "module m(input logic clk_i); endmodule",
            &[],
            &std::collections::BTreeMap::new(),
            std::path::Path::new("."),
            &ClusterCoiInputs::default(),
        );
        // Ok (yosys present) OR AdapterTranslationFailed (yosys absent)
        // both prove the route is wired; only UnknownAdapter fails.
        assert!(
            !matches!(result, Err(VerifyError::UnknownAdapter { .. })),
            "sv-yosys must be a recognized adapter route, not UnknownAdapter"
        );
    }

    /// mununu#1121 U2.10 seam — the candidate list the unknown-adapter message quotes
    /// ([`DISPATCH_ADAPTERS`]) is the dispatch's own arm list: every
    /// name in it dispatches (to a translation result or a translation failure on empty input),
    /// never to `UnknownAdapter`. `sv-yosys` has its own test above, and `c-codesign` runs
    /// clang on its input, so both are checked by name only.
    #[test]
    fn every_adapter_the_unknown_adapter_message_lists_is_one_the_dispatch_takes() {
        let listed = DISPATCH_ADAPTERS;
        assert!(listed.contains(&"sv-yosys") && listed.contains(&"c-codesign"));
        for &name in listed {
            if name == "sv-yosys" || name == "c-codesign" {
                continue;
            }
            let result = dispatch_adapter(
                name,
                "src0",
                std::path::Path::new("work.txt"),
                "",
                &[],
                &std::collections::BTreeMap::new(),
                std::path::Path::new("."),
                &ClusterCoiInputs::default(),
            );
            assert!(
                !matches!(result, Err(VerifyError::UnknownAdapter { .. })),
                "`{name}` is listed as dispatched but the dispatch does not know it"
            );
        }
        let unknown = dispatch_adapter(
            "made-up-adapter",
            "src0",
            std::path::Path::new("work.txt"),
            "",
            &[],
            &std::collections::BTreeMap::new(),
            std::path::Path::new("."),
            &ClusterCoiInputs::default(),
        );
        assert!(matches!(unknown, Err(VerifyError::UnknownAdapter { .. })));
    }

    #[test]
    fn source_read_failure_propagates() {
        let temp = tempdir().unwrap();
        // Reference a file that doesn't exist on disk.
        let toml_src = r#"
[project]
name = "X"

[[sources]]
id = "x"
adapter = "ctxdsl"
files = ["missing.ctxdsl"]

[composition]
semantics = "synchronous"
members = ["x"]
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        assert!(matches!(err, VerifyError::SourceReadFailed { .. }));
    }

    #[test]
    fn template_arg_collision_is_caught() {
        // Template ID exists but a required arg is missing.
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "X"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[composition]
semantics = "synchronous"
members = ["light"]
name = "Only"

[[properties]]
name = "p"
template = "reachable"
# TARGET arg deliberately omitted
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let err = verify_project(&config, temp.path()).unwrap_err();
        assert!(matches!(
            err,
            VerifyError::TemplateInstantiationFailed { .. }
        ));
    }

    /// The register-map SV-side rewriter gate ([`is_sv_adapter`]) admits
    /// the KMTS route (`sv-yosys`) — the sole SystemVerilog route after
    /// the S.2b native-parser excision. The rewriter targets the
    /// `<signal>_<value>` labels the KMTS bit-blaster emits, so the
    /// firmware↔RTL rendezvous reconciliation applies. (The native
    /// `sv-rtl` route that previously also matched here was removed.)
    /// The renaming derivation itself is unit-tested in
    /// `crate::verify::register_map_rewriter`; an end-to-end
    /// SV+register_map rewrite is a yosys-gated integration-test
    /// follow-up.
    #[test]
    fn is_sv_adapter_matches_only_the_kmts_route() {
        assert!(is_sv_adapter("sv-yosys"));
        assert!(!is_sv_adapter("sv-rtl"));
        assert!(!is_sv_adapter("ctxdsl"));
        assert!(!is_sv_adapter("c-codesign"));
        assert!(!is_sv_adapter("xstate"));
    }

    #[test]
    fn violated_property_emits_counterexample_witness() {
        // Pin a property to `false` so every initial state violates;
        // expect the orchestrator to attach a TraceWitness rooted at
        // a violating initial state.
        let temp = tempdir().unwrap();
        let _ = write_ctxdsl_source(temp.path(), "light.ctxdsl", SIMPLE_LIGHT_CTXDSL);
        let toml_src = r#"
[project]
name = "Bad"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[composition]
semantics = "synchronous"
members = ["light"]
name = "Sys"

[[properties]]
name = "impossible"
formula = "false"
over = "Sys"
"#;
        let config = VerifyConfig::from_toml(toml_src).unwrap();
        let report = verify_project(&config, temp.path()).expect("pipeline runs");
        assert_eq!(report.property_verdicts.len(), 1);
        let v = &report.property_verdicts[0];
        assert!(!v.satisfied(), "expected VIOLATED");
        let witness = v
            .counterexample
            .as_ref()
            .expect("violated verdicts carry a counterexample");
        assert!(
            !witness.initial_state.is_empty(),
            "initial_state should name a violating initial"
        );
        // The walk should produce at least one step or terminate at a sink.
        match &witness.termination {
            TraceTermination::Sink
            | TraceTermination::Cycle { .. }
            | TraceTermination::LengthLimit => {}
        }
    }

    #[test]
    fn satisfied_property_does_not_emit_counterexample() {
        let temp = tempdir().unwrap();
        let config = build_two_source_config(temp.path());
        let report = verify_project(&config, temp.path()).expect("pipeline runs");
        for v in &report.property_verdicts {
            assert!(v.satisfied());
            assert!(
                v.counterexample.is_none(),
                "satisfied verdicts should not carry a counterexample"
            );
        }
    }

    /// mununu#1106 item 3 — REPRODUCER: what an adapter says it left out of a source reaches
    /// the per-source report (`sources[].warnings`), not the log alone. The XState adapter
    /// drops a numeric context variable that has no bounds and says so in an `AdapterWarning`;
    /// on the parent `dispatch_adapter` kept the CTXDSL and the partition summary and dropped
    /// the warnings, so the report had no `warnings` key. Read through JSON so it names no
    /// field this change adds: it compiles on the parent and fails there.
    #[test]
    fn x1106_an_adapters_warning_about_a_dropped_variable_reaches_the_source_report() {
        let temp = tempdir().unwrap();
        let machine = r#"{
            "id": "m",
            "initial": "s0",
            "context": { "count": 0 },
            "states": { "s0": { "on": { "GO": "s1" } }, "s1": {} }
        }"#;
        let _ = write_ctxdsl_source(temp.path(), "m.json", machine);
        let config = VerifyConfig::from_toml(
            r#"
[project]
name = "Dropped"

[[sources]]
id = "m"
adapter = "xstate"
files = ["m.json"]

[alphabet]
strategy = "direct"

[composition]
semantics = "asynchronous"
members = ["m"]
name = "System"

[[properties]]
name = "trivial"
formula = "true"
over = "System"
"#,
        )
        .unwrap();
        let inspection = inspect_project(&config, temp.path()).expect("inspection succeeded");
        let json = serde_json::to_value(&inspection).expect("serializes");
        let source = &json["sources"][0];
        assert_eq!(source["id"], "m", "{json}");
        let warnings = source["warnings"]
            .as_array()
            .unwrap_or_else(|| panic!("the source report carries `warnings`: {source}"));
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().is_some_and(|w| w.contains("'count'"))),
            "{warnings:?}"
        );
        // The verify path carries the same.
        let report = verify_project(&config, temp.path()).expect("verify succeeded");
        let json = serde_json::to_value(&report).expect("serializes");
        assert!(
            json["sources"][0]["warnings"].as_array().is_some_and(|w| w
                .iter()
                .any(|w| w.as_str().is_some_and(|w| w.contains("'count'")))),
            "{}",
            json["sources"][0]
        );
    }

    /// The register map of the shipped UART codesign example.
    fn the_uart_register_map() -> crate::codesign::register_map::RegisterMap {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/industrial/codesign_uart/register_map.json");
        serde_json::from_slice(&std::fs::read(path).expect("the register map reads"))
            .expect("the register map parses")
    }

    /// A firmware of one function that makes one volatile access, written as `access`.
    fn firmware_ir(access: &str) -> String {
        format!("define void @poke(i32 %0) {{\n  {access}\n  ret void\n}}\n")
    }

    /// mununu#1405 at the seam between the C extraction and the assembler: an extraction with
    /// no automaton is refused saying what was extracted and why nothing came of it, and what
    /// an extraction dropped travels with the source. Fails on the parent, where the first
    /// three rows gave a context with no automaton (the assembler then said the source "has no
    /// `automaton <name> { ... }` declaration") and the warnings of the last were discarded.
    ///
    /// | the extraction | what the source gets |
    /// |---|---|
    /// | a function with no access to a register of the map | refused: the function named, the dropped access quoted |
    /// | no register map read | refused: the setting named |
    /// | no function | refused |
    /// | an automaton, and an access dropped | the context, and the warning |
    #[test]
    fn x1405_a_firmware_with_no_automaton_is_refused_saying_what_was_extracted() {
        use crate::codesign::c_extract_llvm::{
            LlvmExtractOptions, extract_from_ir_text_with_options,
        };
        let with_map = LlvmExtractOptions {
            register_map: Some(the_uart_register_map()),
            synthesize_automaton: true,
            ..Default::default()
        };
        let refusal = |ir: &str, opts: &LlvmExtractOptions, setting: Option<String>| -> String {
            let extraction = extract_from_ir_text_with_options(ir, opts).expect("the IR reads");
            match c_codesign_context("firmware", &extraction, setting) {
                Err(err) => err.to_string(),
                Ok((ctxdsl, _)) => panic!("a context where a refusal was due:\n{ctxdsl}"),
            }
        };
        const CTRL: &str = "store volatile i32 1, ptr inttoptr (i64 1073807360 to ptr), align 4";
        const ELSEWHERE: &str = "store volatile i32 1, ptr inttoptr (i64 4096 to ptr), align 4";

        let outside_the_map = refusal(&firmware_ir(ELSEWHERE), &with_map, None);
        assert!(
            outside_the_map.contains("gives no automaton to compose")
                && outside_the_map.contains("none of its 1 function(s) (`poke`)")
                && outside_the_map.contains("The extraction dropped: poke:")
                && outside_the_map.contains("does not match any register-map entry"),
            "{outside_the_map}"
        );

        let no_map = refusal(
            &firmware_ir(CTRL),
            &LlvmExtractOptions::default(),
            Some("no `register_map` is set in the source's options".to_string()),
        );
        assert!(
            no_map.contains(
                "no `register_map` is set in the source's options, and an automaton is built from"
            ),
            "{no_map}"
        );

        let no_function = refusal("target triple = \"x\"\n", &with_map, None);
        assert!(
            no_function.contains("the file defines no function"),
            "{no_function}"
        );

        let two =
            format!("define void @poke(i32 %0) {{\n  {CTRL}\n  {ELSEWHERE}\n  ret void\n}}\n");
        let extraction = extract_from_ir_text_with_options(&two, &with_map).expect("reads");
        let (ctxdsl, warnings) =
            c_codesign_context("firmware", &extraction, None).expect("an automaton");
        assert!(ctxdsl.contains("automaton Poke"), "{ctxdsl}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("access dropped"), "{warnings:?}");
    }
}

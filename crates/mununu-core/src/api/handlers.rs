//! HTTP handlers for REST API endpoints.
//!
//! This module provides async handlers that wrap existing CLI functions
//! and convert file-based operations to in-memory content processing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use axum::Json;
use tracing::info;

use crate::api::error::{ApiError, ApiResult};
use crate::api::graph::generate_graphs;
use crate::api::models::*;
use crate::api::ops::{
    compute_counterstrategy_result, known_automata, known_formulas, refused_formula,
    resolve_template_ref_for_cache,
};
use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, LabelId};
use crate::context::{ControllerSynthesisOptions, DiagnosticsOptions as ContextDiagnosticsOptions};
use crate::guard::sanitize_identifier;
use crate::mu_calculus::EvaluationOptions;

/// P22 — run a synchronous, CPU-heavy handler body on the blocking threadpool so
/// it does not stall a tokio worker. Verification (parse/realize/BMC/CEGAR/
/// synthesis) is CPU-bound and can run for seconds; on the async executor that
/// blocks every other request sharing the worker. The heavy body lives in a
/// sibling `*_impl` fn; this wrapper just moves it off-thread and flattens the
/// `JoinError` (task panic/cancel) into an `ApiError`.
///
/// mununu#1147 — the body runs under a run budget whose cancel flag goes up if this future is
/// dropped before the body returns (the request timed out, or the client went away): every seam
/// under it that polls the budget — the portfolio members, the planner's per-property budgets,
/// the subprocess helper that kills its child — stops instead of finishing for nobody. A body
/// that installs its own budget derives it with `Budget::child(&current(), …)` so the flag is
/// inherited, and tags it with the request field that set it (`SetBy::TimeoutField`, mununu#1197)
/// so a stop at that budget names the field.
async fn blocking<T, F>(f: F) -> ApiResult<T>
where
    F: FnOnce() -> ApiResult<T> + Send + 'static,
    T: Send + 'static,
{
    use crate::adapter::run_budget::{Budget, enter};
    let budget = Budget::unbounded();
    let mut armed = CancelOnDrop(Some(budget.clone()));
    let joined = tokio::task::spawn_blocking(move || {
        let _g = enter(&budget);
        f()
    })
    .await;
    armed.0 = None; // the body returned: nothing to cancel
    joined.map_err(|e| ApiError::Internal {
        message: format!("handler task panicked or was cancelled: {e}"),
        source: None,
    })?
}

/// mununu#1147 — cancels the budget it holds when dropped while still armed: [`blocking`]
/// disarms it after the body returns, so only an abandoned future (a timed-out request) cancels.
struct CancelOnDrop(Option<crate::adapter::run_budget::Budget>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(budget) = self.0.take() {
            budget.cancel();
        }
    }
}

/// mununu#865 — map a string option to its value. An unknown spelling is a 400 naming the field
/// and the accepted values, never a silent fall-through to the default (a typo used to select
/// the default engine policy without a word).
fn parse_choice<T: Clone>(
    field: &str,
    value: Option<&str>,
    default: T,
    choices: &[(&str, T)],
) -> ApiResult<T> {
    let Some(v) = value else {
        return Ok(default);
    };
    choices
        .iter()
        .find(|(name, _)| *name == v)
        .map(|(_, t)| t.clone())
        .ok_or_else(|| ApiError::BadRequest {
            message: format!(
                "{field}: unknown value `{v}`; accepted: {} (mununu#865)",
                choices
                    .iter()
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            details: None,
        })
}

/// mununu#865 — the must-edge policy strings every route accepts. `auto` is the per-property
/// resolution on `sv verify-auto` and `off` everywhere else, as on the CLI.
fn parse_must_edge(
    value: Option<&str>,
) -> ApiResult<crate::adapter::btor2::kmts_lift::MustEdgeInference> {
    use crate::adapter::btor2::kmts_lift::MustEdgeInference as M;
    parse_choice(
        "must_edge_inference",
        value,
        M::Off,
        &[
            ("auto", M::Off),
            ("off", M::Off),
            ("smt-per-target", M::SmtPerTarget),
            ("smt-per-target-standard", M::SmtPerTargetStandard),
            ("smt-hyper-must", M::SmtHyperMust),
        ],
    )
}

/// mununu#865 — the `engine` strings `verify_auto::engine_selection` knows; it maps anything else
/// to the default portfolio, so the routes check the spelling first.
fn check_verify_auto_engine(value: Option<&str>) -> ApiResult<()> {
    parse_choice(
        "engine",
        value.map(str::to_ascii_lowercase).as_deref(),
        (),
        &[
            ("explicit", ()),
            ("symbolic", ()),
            ("exact-symbolic", ()),
            ("portfolio-sequential", ()),
            ("portfolio-parallel", ()),
        ],
    )
}

/// Health check endpoint. `licence` is the constant summary (`open-source`, `Apache-2.0`): no
/// licence file is read, and the field stays so a client that reads it keeps finding it.
pub async fn health_check() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "mununu-api",
        "licence": crate::licence::summary(),
    }))
}

/// `GET /api/v1/licence` — the licence mununu is under, the same document `mununu licence
/// status --json` prints, with a note per setting of the removed licence file or usage ledger
/// this deployment still carries.
pub async fn licence_handler() -> Json<crate::licence::LicenceStatus> {
    Json(crate::licence::status())
}

/// List the property templates this deployment exposes (built-in, system, deployment packs), each
/// with its `origin`. `?domain=` keeps that domain's templates and the universal ones; an unknown
/// domain is a 400, not a silent full catalog.
pub async fn templates_handler(
    query: axum::extract::Query<TemplatesQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    // The op lives in `ops::templates` (mununu MCP: the same op behind the `templates` tool).
    crate::api::ops::templates(query.domain.as_deref()).map(Json)
}

/// Query parameters for the templates endpoint.
#[derive(Debug, serde::Deserialize)]
pub struct TemplatesQuery {
    pub domain: Option<String>,
}

/// Summarize context (automata, formulas, controllers)
pub async fn context_summarize_handler(
    Json(request): Json<ContextSummarizeRequest>,
) -> ApiResult<Json<ContextSummarizeResponse>> {
    blocking(move || context_summarize_handler_impl(request)).await
}

fn context_summarize_handler_impl(
    request: ContextSummarizeRequest,
) -> ApiResult<Json<ContextSummarizeResponse>> {
    let handler_start = Instant::now();
    // mununu#865 — the route answers JSON only; `table` used to be accepted and ignored.
    if request.format == crate::api::models::SummarizeFormat::Table {
        return Err(ApiError::BadRequest {
            message: "context/summarize returns JSON only; `format: table` is not supported \
                      (mununu#865)"
                .to_string(),
            details: None,
        });
    }

    // Cache parse + realize. Subsequent calls with identical content reuse the
    // realized result, sidestepping CLTS construction / abstraction unrolling.
    let t0 = Instant::now();
    let sidecar_strs: Vec<&str> = request
        .sidecars
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    let (entry, cache_hit) =
        crate::api::cache::get_or_realize(&request.context.content, &sidecar_strs).map_err(
            |e| ApiError::BadRequest {
                message: format!("Failed to parse/realize context: {}", e),
                details: Some(e.clone()),
            },
        )?;
    let realize_ms = t0.elapsed().as_millis();
    let context_doc = entry.context_doc.as_ref();
    let sidecar_docs = entry.sidecar_docs.as_ref();
    let realized = entry.realized.as_ref();
    info!(realize_ms, cache_hit, "summarize: parse+realize complete");

    // Build summary — include both direct automata and compositions
    let mut automata_names: Vec<String> = context_doc
        .automata
        .iter()
        .map(|a| a.name.name.clone())
        .collect();
    for doc in std::iter::once(context_doc).chain(sidecar_docs.iter()) {
        for comp in &doc.compositions {
            automata_names.push(comp.name.name.clone());
        }
    }

    let automata: Vec<AutomatonSummary> = automata_names
        .iter()
        .filter_map(|name| {
            realized.context.clts(name).map(|clts| AutomatonSummary {
                name: name.clone(),
                states_count: clts.states().count(),
                transitions_count: clts.states().map(|sid| clts.outgoing(sid).len()).sum(),
            })
        })
        .collect();

    // Report declared controllers (declarations only — no synthesis execution).
    // Per CLAUDE.md governance: "Never run controller synthesis in summary/informational
    // endpoints." Synthesis is expensive (state-space exploration) and belongs only in
    // the synthesis endpoint.
    let mut controllers = Vec::new();
    for rc in realized.controllers.values() {
        controllers.push(ControllerSummary {
            name: rc.name.clone(),
            source: rc.source.clone(),
            formula: rc.formula.clone(),
            realizable: false,
            states_count: 0,
            transitions_count: 0,
        });
    }

    let controllers_count = controllers.len();
    let summary = ContextSummary {
        context_name: context_doc.name.name.clone(),
        automata,
        formulas_count: realized.formulas.len(),
        refused_formulas: realized.refused_formulas.clone(),
        controllers_count: realized.controllers.len(),
        controllers,
    };
    let total_ms = handler_start.elapsed().as_millis();
    info!(
        realize_ms,
        total_ms,
        cache_hit,
        controllers = controllers_count,
        "summarize: complete"
    );

    Ok(Json(ContextSummarizeResponse {
        success: true,
        summary,
    }))
}

/// Resolve the requested controller mode from the API options.
///
/// Precedence:
/// 1. `controller_mode` (if `Some`) is parsed case-insensitively.
/// 2. Else, `extract_strategy = true` → `Functional` (legacy mapping).
/// 3. Else, `None`: synthesis chooses by the objective (mununu#1433,
///    [`ControllerMode::default_for`]) — `projection` for an objective with no least
///    fixpoint, `functional` for one with a least fixpoint.
///
/// The precedence itself is [`ControllerMode::requested`], shared with the CLI.
///
/// Accepted names: [`ControllerMode::names`] (`projection`, `functional`, `permissive`,
/// `signature-memory`, `product-game`, `parity-game`, `gr1`). The dashes may also
/// be underscores or removed (e.g., `parity_game` and `paritygame` work).
fn resolve_controller_mode(
    mode: &Option<String>,
    extract_strategy: bool,
) -> Result<Option<crate::context::ControllerMode>, ApiError> {
    use crate::context::ControllerMode;
    ControllerMode::requested(mode.as_deref(), extract_strategy).map_err(|other| {
        ApiError::BadRequest {
            message: format!("Unknown controller_mode '{other}'"),
            // mununu#1121 — generated from the enum, so the list cannot drift from the CLI's.
            details: Some(format!("Valid: {}", ControllerMode::names().join(", "))),
        }
    })
}

/// Synthesize controller from ctxdsl specification
pub async fn context_synthesize_handler(
    Json(request): Json<ContextSynthesizeRequest>,
) -> ApiResult<Json<ContextSynthesizeResponse>> {
    blocking(move || context_synthesize_handler_impl(request)).await
}

fn context_synthesize_handler_impl(
    request: ContextSynthesizeRequest,
) -> ApiResult<Json<ContextSynthesizeResponse>> {
    // 0.5 — `controller_mode: "gr1"` is the sound GR(1) pipeline over an LTL spec (formerly
    // `/context/synth`), answered in this route's response shape.
    if request.options.controller_mode.as_deref() == Some("gr1") {
        // mununu#1412 — the GR(1) game has its own move rules; the option is refused there
        // rather than accepted and ignored.
        if request.options.may_disable_all {
            return Err(ApiError::BadRequest {
                message: "`options.may_disable_all` is not available with `controller_mode: \
                          \"gr1\"`: the GR(1) game is solved over the specification's inputs \
                          and outputs, where the system always answers. Drop the option, or use \
                          one of the modes projection, functional, signature-memory, permissive."
                    .to_string(),
                details: None,
            });
        }
        let module = request
            .module
            .clone()
            .unwrap_or_else(|| "gr1_controller".to_string());
        let Json(g) = gr1_synthesize_handler_impl(Gr1SynthesizeRequest {
            context: request.context,
            adapter: request.adapter,
            module: Some(module.clone()),
        })?;
        let mut diagnostics = SynthesisDiagnostics {
            messages: g.notes,
            ..Default::default()
        };
        diagnostics.messages.push(format!(
            "GR(1) game: {} states, {} monitor bits",
            g.game_states, g.monitor_bits
        ));
        return Ok(Json(ContextSynthesizeResponse {
            success: true,
            outcome: g.outcome,
            realizable: Some(g.realizable),
            detail: None,
            controller_withheld: false,
            controller: None,
            controller_native: g.controller_sv.map(|content| FileContent {
                name: format!("{module}.sv"),
                content,
            }),
            diagnostics,
            counterstrategy: None,
            notes: Vec::new(),
        }));
    }
    if request.automaton.is_empty() {
        return Err(ApiError::BadRequest {
            message: "automaton is required (except with controller_mode \"gr1\")".to_string(),
            details: None,
        });
    }
    let handler_start = Instant::now();

    // Resolve formula name + synthesized template sidecar BEFORE cache lookup,
    // so the cache key covers the template-ref instantiation. Repeated requests
    // with identical context + identical template params hit the cache.
    let (formula_name, synth_sidecar) = resolve_template_ref_for_cache(
        &request.formula,
        &request.template_ref,
        &request.automaton,
    )?;
    let formula_name = formula_name.ok_or_else(|| ApiError::BadRequest {
        message: "either 'formula' or 'template_ref' must be provided".to_string(),
        details: None,
    })?;

    // Build sidecar string list: original sidecars + (optionally) synthesized template sidecar
    let mut sidecar_strs: Vec<&str> = request
        .sidecars
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    if let Some(ref s) = synth_sidecar {
        sidecar_strs.push(s.as_str());
    }

    let (entry, cache_hit) =
        crate::api::cache::get_or_realize(&request.context.content, &sidecar_strs).map_err(
            |e| ApiError::BadRequest {
                message: format!("Failed to parse/realize context: {}", e),
                details: Some(e.clone()),
            },
        )?;
    let realized = entry.realized.as_ref();
    info!(
        realize_ms = handler_start.elapsed().as_millis() as u64,
        cache_hit, "synthesize: parse+realize complete"
    );

    // Get formula
    let realized_formula = realized
        .formula(&formula_name)
        .map_err(refused_formula)?
        .ok_or_else(|| ApiError::BadRequest {
            message: format!("Unknown formula '{}'", formula_name),
            details: Some(known_formulas(realized, &formula_name)),
        })?;

    // Verify automaton exists
    if realized.context.clts(&request.automaton).is_none() {
        return Err(ApiError::BadRequest {
            message: format!("Unknown automaton '{}'", request.automaton),
            details: Some(known_automata(realized, &request.automaton)),
        });
    }

    let env = realized.environment_for(&request.automaton);

    // Build evaluation options
    let eval_options = EvaluationOptions::default();

    // Build diagnostics options
    let mut diagnostics = ContextDiagnosticsOptions::default();
    diagnostics.counterexample = request.options.diagnostics.counterexample;
    diagnostics.deadlock_traces = request.options.diagnostics.deadlock_traces;
    if let Some(max) = request.options.diagnostics.max_counter_traces {
        diagnostics.max_counter_traces = Some(max as usize);
    }

    let diagnostics_ref = Some(diagnostics);

    // mununu#1412 — the reading: the model's clause joined with the request (which may only
    // opt in). A conflict, or a mode the reading is not available in, is the caller's to fix.
    let may_disable_all = realized
        .may_disable_all_for(
            &request.automaton,
            &formula_name,
            request.options.may_disable_all,
        )
        .map_err(|e| ApiError::BadRequest {
            message: e.to_string(),
            details: None,
        })?;

    // Synthesize controller
    let synthesis = realized
        .context
        .synthesise_controller_with_options(
            &request.automaton,
            realized_formula.objective_for_synthesis(),
            &env,
            ControllerSynthesisOptions {
                evaluation: Some(&eval_options),
                diagnostics: diagnostics_ref.as_ref(),
                minimize: request.options.minimize,
                extract_strategy: request.options.extract_strategy,
                mode: resolve_controller_mode(
                    &request.options.controller_mode,
                    request.options.extract_strategy,
                )?,
                may_disable_all,
                surface: crate::context::SynthesisSurface::Api,
            },
        )
        .map_err(|e| match e {
            crate::context::ContextError::Unsupported(message) if may_disable_all => {
                ApiError::BadRequest {
                    message,
                    details: None,
                }
            }
            e => ApiError::Internal {
                message: format!("Controller synthesis failed: {}", e),
                source: None,
            },
        })?;

    // Convert controller to DSL if realizable
    let controller_content = if synthesis.realizable {
        let formula_raw = &realized_formula.raw;
        let content = serialize_controller_to_ctxdsl(
            &synthesis.controller,
            &request.automaton,
            &formula_name,
            formula_raw,
        )?;
        Some(FileContent {
            name: format!("{}_controller.ctxdsl", request.automaton),
            content,
        })
    } else {
        None
    };

    // Compute counterstrategy graph for unrealizable cases, unless the request switched the
    // diagnostic off (mununu#865: the flag used to be accepted and ignored; it defaults to on).
    // mununu#1412 — not under `may_disable_all`: the counterstrategy is computed on the default
    // game, where the environment may rely on the controller being made to move; the
    // diagnostics say it was not computed.
    // mununu#1427 — and not for an objective synthesis did not read (`formula()` is `None`):
    // there is no game the environment could be shown winning.
    let counterstrategy = match realized_formula.objective_for_synthesis().formula() {
        Some(objective)
            if !synthesis.realizable
                && request.options.diagnostics.counterstrategy
                && !may_disable_all =>
        {
            compute_counterstrategy_result(
                realized,
                &request.automaton,
                // mununu#1412: the objective the answer was computed on, so the environment's
                // strategy shown is against the same game.
                objective,
                &env,
                &eval_options,
                request.options.minimize,
            )?
        }
        _ => None,
    };

    // Convert diagnostics
    let mut diagnostics = convert_diagnostics(&synthesis.diagnostics);
    // mununu#1427: a run that did not decide has no losing game to explain.
    if may_disable_all
        && !synthesis.realizable
        && synthesis.not_decided.is_none()
        && request.options.diagnostics.counterstrategy
    {
        diagnostics.messages.push(
            "No counterstrategy graph is computed under may_disable_all: a mununu limitation \
             (the graph is built for the default reading only). The traces above are paths \
             through the states the controller cannot keep."
                .to_string(),
        );
    }

    // Emit controller in native format if requested
    let controller_native = if synthesis.realizable {
        match request.options.output_format.as_deref() {
            Some("xstate") => {
                use crate::adapter::xstate::emit_controller::controller_to_xstate_json;
                let json =
                    controller_to_xstate_json(&synthesis.controller, &request.automaton, true);
                Some(FileContent {
                    name: format!("{}_controller.json", request.automaton),
                    content: json,
                })
            }
            Some("systemverilog") | Some("sv") => {
                use crate::adapter::systemverilog::emit_controller::controller_to_systemverilog;
                let sv =
                    controller_to_systemverilog(&synthesis.controller, &request.automaton, true);
                Some(FileContent {
                    name: format!("{}_controller.sv", request.automaton),
                    content: sv,
                })
            }
            _ => None,
        }
    } else {
        None
    };

    Ok(Json(ContextSynthesizeResponse {
        success: true,
        outcome: synthesis.outcome().to_string(),
        realizable: synthesis.realizable_stated(),
        detail: synthesis.not_decided.clone(),
        controller_withheld: synthesis.withheld,
        controller: controller_content,
        controller_native,
        diagnostics,
        counterstrategy,
        notes: synthesis.diagnostics.notes.clone(),
    }))
}

/// The `controller_mode: "gr1"` form of `POST /api/v1/context/synth`: the sound GR(1)
/// synthesizer on the structured LTL spec, returning the realizability verdict plus (when
/// realizable) the controller SystemVerilog. See `crate::mu_calculus::gr1_build`.
fn gr1_synthesize_handler_impl(
    request: Gr1SynthesizeRequest,
) -> ApiResult<Json<Gr1SynthesizeResponse>> {
    let adapter = request.adapter.as_deref().unwrap_or("tlsf");
    if adapter != "tlsf" {
        return Err(ApiError::BadRequest {
            message: format!("GR(1) synthesis currently supports adapter 'tlsf', got '{adapter}'"),
            details: None,
        });
    }
    let ir = crate::adapter::tlsf::translate_to_ir(
        &request.context.content,
        &crate::adapter::AdapterOptions::default(),
    )
    .map_err(|e| ApiError::BadRequest {
        message: format!("TLSF translation failed: {e}"),
        details: None,
    })?;
    let module = request.module.as_deref().unwrap_or("gr1_controller");
    let synth = crate::adapter::gr1_synth::synthesise_gr1_from_ir(&ir, module).map_err(|e| {
        ApiError::BadRequest {
            message: e,
            details: None,
        }
    })?;
    Ok(Json(Gr1SynthesizeResponse {
        outcome: realizable_outcome(synth.realizable).to_string(),
        realizable: synth.realizable,
        controller_sv: synth.controller_sv,
        game_states: synth.n_game_states,
        monitor_bits: synth.n_monitor_bits,
        notes: synth.notes,
    }))
}

/// Import an external format (XState, SystemVerilog, TLSF, AIGER, Promela) into CTXDSL.
pub async fn context_import_handler(
    Json(request): Json<ContextImportRequest>,
) -> ApiResult<Json<ContextImportResponse>> {
    blocking(move || context_import_handler_impl(request)).await
}

fn context_import_handler_impl(
    request: ContextImportRequest,
) -> ApiResult<Json<ContextImportResponse>> {
    use crate::adapter::{AdapterOptions, FormatAdapter};

    // P3 (§Phase 11 slot-3 close follow-up, 2026-06-12) — thread
    // R-S2b.6 + R-S6.6 path-context options into the bit-blaster
    // (Verilator reset simulation + VCD trace mining
    // orchestrations) AND populate `sidecar_json` so the BTOR2
    // path can consume the sidecar's declarations (which today
    // only the SV adapter reads). Closes the parity gap surfaced
    // by the slot-3 close cadence checkpoint at
    // .claude/reviews/slot-3-close-cadence-2026-06-12.md
    // (R-S2b.6 + R-S6.6 unreachable from API before this wire-in).
    if let Some(sidecar) = request.sidecar.as_deref() {
        crate::adapter::systemverilog::annotation::refuse_removed_sidecar_keys(
            sidecar,
            "the request's `sidecar`",
        )
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    }
    let options = AdapterOptions {
        sidecar_json: request.sidecar.clone(),
        sv_source_path: request
            .sv_source_path
            .as_deref()
            .map(|p| confine_request_path("sv_source_path", p))
            .transpose()?,
        sidecar_path: request
            .sidecar_path
            .as_deref()
            .map(|p| confine_request_path("sidecar_path", p))
            .transpose()?,
        ..AdapterOptions::default()
    };

    // mununu#865 — under `auto`, the filename's extension picks the adapter (as the CLI's loader
    // does); `filename` used to be accepted and ignored, leaving content sniffing alone.
    let by_extension = if matches!(request.format.as_str(), "auto" | "") {
        request
            .filename
            .as_deref()
            .and_then(|f| crate::adapter::detect_format_by_extension(std::path::Path::new(f)))
            .map(|f| if f == "systemverilog" { "sv-yosys" } else { f })
    } else {
        None
    };
    let format = by_extension.unwrap_or(request.format.as_str());
    // mununu#1267 — the two routes whose engine reads the sidecar as a `.mununu.json` refuse
    // one that does not parse: every reader would take it as "nothing declared". The other
    // formats do not read this field as that schema.
    if matches!(format, "btor2" | "btor" | "sv-yosys" | "yosys")
        && let Some(sidecar) = request.sidecar.as_deref()
    {
        crate::adapter::systemverilog::annotation::refuse_unparsable_sidecar(
            sidecar,
            "the request's `sidecar`",
        )
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    }
    let result = match format {
        "tlsf" => crate::adapter::tlsf::TlsfAdapter::translate(&request.content, &options),
        "aiger" => crate::adapter::aiger::AigerAdapter::translate(&request.content, &options),
        "btor2" | "btor" => {
            crate::adapter::btor2::Btor2Adapter::translate(&request.content, &options)
        }
        "sv-yosys" | "yosys" => {
            // Yosys-driven SV elaboration via child process. Parity with the
            // CLI `--adapter sv-yosys` flag.
            confine_inline_includes(
                std::iter::once(("source", request.content.as_str())).chain(
                    request
                        .additional_sources
                        .iter()
                        .map(|f| (f.name.as_str(), f.content.as_str())),
                ),
            )?;
            let yopts = if !request.additional_sources.is_empty() {
                let mut additional = std::collections::HashMap::new();
                for src in &request.additional_sources {
                    additional.insert(src.name.clone(), src.content.clone());
                }
                crate::adapter::yosys::YosysOptions {
                    additional_sources: additional.into_iter().collect(),
                    ..Default::default()
                }
            } else {
                crate::adapter::yosys::YosysOptions {
                    ..Default::default()
                }
            };
            crate::adapter::yosys::translate_sv(&request.content, &options, &yopts)
        }
        "promela" => crate::adapter::promela::PromelaAdapter::translate(&request.content, &options),
        "xstate" => crate::adapter::xstate::XStateAdapter::translate(&request.content, &options),
        // The native `systemverilog` / `sv` parser route was removed in
        // S.2b. SystemVerilog is served exclusively by the `sv-yosys`
        // arm above (yosys-slang → BTOR2 → bit-blast).
        "extraction" | "espec" => {
            let mut opts = options.clone();
            opts.mode = Some("vulnerable".to_string());
            crate::adapter::extraction::ExtractionAdapter::translate(&request.content, &opts)
        }
        "crewai" => crate::adapter::crewai::CrewaiAdapter::translate(&request.content, &options),
        "langgraph" => {
            crate::adapter::langgraph::LangGraphAdapter::translate(&request.content, &options)
        }
        "microcode" => {
            crate::adapter::microcode::MicrocodeAdapter::translate(&request.content, &options)
        }
        "auto" | "" => crate::adapter::auto_translate(&request.content, &options),
        other => {
            return Err(ApiError::BadRequest {
                message: format!(
                    "Unknown format '{other}'. Supported: auto, tlsf, aiger, btor2, promela, xstate, sv-yosys, extraction, crewai, langgraph, microcode"
                ),
                details: None,
            });
        }
    };

    let output = result.map_err(|e| ApiError::BadRequest {
        message: format!("Adapter translation failed: {e}"),
        details: None,
    })?;

    let state_valuations = if output.state_valuations.is_empty() {
        None
    } else {
        serde_json::to_value(&output.state_valuations).ok()
    };
    let transition_observations = if output.transition_observations.is_empty() {
        None
    } else {
        serde_json::to_value(&output.transition_observations).ok()
    };

    // R.6.7 / V.6 (2026-06-09) — when the request declares
    // `predicates` AND `controllable_inputs`, post-process the
    // adapter output through `predicate_cube_lift` with the R.6.6
    // controllability-aware dispatch. Today only the `btor2` format
    // is wired through this path (the `sv-yosys` route returns
    // CTXDSL directly; routing it through predicate_cube_lift
    // requires a multi-step plumbing that lifts BTOR2 from the
    // slang-lift output — queued as a V.6 follow-up).
    //
    // Per CLAUDE.md §Surface Parity, this API surface mirrors the
    // CLI's `--controllable` + `--predicate` flags on
    // `mununu btor2 cegar`. The UI consumer (mununu-ui) renders
    // the lift summary in its dedicated workflow page.
    let is_btor2_format = matches!(request.format.as_str(), "btor2" | "btor");
    if !request.predicates.is_empty() && !request.controllable.is_empty() && is_btor2_format {
        return run_controllability_aware_lift(&request);
    }

    Ok(Json(ContextImportResponse {
        success: true,
        ctxdsl: output.ctxdsl,
        source_format: output.source_info.format.to_string(),
        warnings: output.warnings.iter().map(|w| w.message.clone()).collect(),
        signal_count: output.source_info.signal_count,
        state_count: output.source_info.state_count,
        property_count: output.source_info.property_count,
        state_valuations,
        transition_observations,
    }))
}

/// R.6.7 / V.6 (2026-06-09) — controllability-aware predicate-cube
/// lift entry point. Invoked from `context_import_handler` when the
/// request declares both `predicates` + `controllable_inputs`.
///
/// Today: BTOR2 input only. Returns a `ContextImportResponse` whose
/// `warnings` list captures the lift's `AdapterWarning`s + a
/// summary line counting `MayOnly` / `Sharp` / `MustHyperOnly`
/// transitions for UI rendering. The `ctxdsl` field carries a
/// human-readable summary line + the warnings as comments — full
/// CTXDSL emit from a `Clts` is a follow-up (the existing
/// `adapter::emit::emit` takes an `AdapterIR`, not a `Clts`).
fn run_controllability_aware_lift(
    request: &ContextImportRequest,
) -> ApiResult<Json<ContextImportResponse>> {
    use crate::adapter::AdapterOptions;
    use crate::adapter::btor2::kmts_lift::{
        MustEdgeInference, PredicateCubeLiftOptions, PredicateSpec, predicate_cube_lift,
    };
    use crate::clts::TransitionModality;

    let predicates: Vec<PredicateSpec> = request
        .predicates
        .iter()
        .map(|p| PredicateSpec {
            name: p.name.clone(),
            register: p.register.clone(),
            value: p.value,
        })
        .collect();

    let adapter_options = AdapterOptions {
        controllable_inputs: request.controllable.clone(),
        ..Default::default()
    };

    let lift_opts = PredicateCubeLiftOptions {
        // Reasonable defaults for an interactive UI workflow.
        max_cube_count: 1024,
        max_input_bits: 8,
        must_edge_inference: MustEdgeInference::Off,
        // SOUNDNESS: sampled may-relation, named (the default is now the sound all-pairs one).
        // This lift returns summary counts and a comment-only CTXDSL, never a verdict, and
        // all-pairs at this route's 1024-cube cap would be ~10^6 SMT calls per request.
        may_edge_inference: crate::adapter::btor2::kmts_lift::MayEdgeInference::Off,
        config_values: std::collections::HashMap::new(),
        compound_exprs: std::collections::HashMap::new(),
        derived_predicates: Vec::new(),
        may_postimage: false,
        reachable_only: false,
    };

    let lift_result =
        predicate_cube_lift(predicates, &request.content, &adapter_options, &lift_opts).map_err(
            |e| ApiError::BadRequest {
                message: format!("controllability-aware lift failed: {}", e.message),
                details: None,
            },
        )?;

    let mut mayonly = 0usize;
    let mut sharp = 0usize;
    let mut hyper_must = 0usize;
    for state in lift_result.clts.states() {
        for trans in lift_result.clts.outgoing(state) {
            match trans.modality() {
                TransitionModality::MayOnly => mayonly += 1,
                TransitionModality::Sharp => sharp += 1,
                TransitionModality::MustHyperOnly(_) => hyper_must += 1,
            }
        }
    }

    let alphabet = lift_result.clts.alphabet();
    let env_label_count = alphabet.iter().filter(|l| l.starts_with("env_c")).count();
    let ctrl_label_count = alphabet.iter().filter(|l| l.starts_with("ctrl_c")).count();

    let mut warnings: Vec<String> = lift_result
        .warnings
        .iter()
        .map(|w| w.message.clone())
        .collect();
    warnings.push(format!(
        "controllability-aware lift: cubes={}, may-only={}, definite={}, hyper-must={}, env_labels={}, ctrl_labels={}",
        lift_result.cube_count, mayonly, sharp, hyper_must, env_label_count, ctrl_label_count
    ));

    // Summary CTXDSL — the full Clts→CTXDSL emit is queued as a
    // follow-up. For the V.6 UI MVP we return a comment-only CTXDSL
    // carrying the lift summary, so the UI's Monaco editor +
    // existing graph view degrade gracefully (the warnings list +
    // numeric fields are the canonical summary).
    let summary_ctxdsl = format!(
        "// controllability-aware lift summary.\n\
         // cubes={}\n// may-only={}\n// definite={}\n// hyper-must={}\n\
         // env_labels={} (Uncontrollable)\n// ctrl_labels={} (Controllable)\n\
         // Full CTXDSL emit from the lifted KMTS is a follow-up;\n\
         // the structured lift fields (state_count, warnings) are\n\
         // the canonical summary for now.\n\
         context v6_controllability_kmts_summary {{\n\
         }}\n",
        lift_result.cube_count, mayonly, sharp, hyper_must, env_label_count, ctrl_label_count
    );

    Ok(Json(ContextImportResponse {
        success: true,
        ctxdsl: summary_ctxdsl,
        source_format: format!("{:?}", lift_result.source_info.format).to_lowercase(),
        warnings,
        signal_count: lift_result.source_info.signal_count,
        state_count: lift_result.cube_count,
        property_count: 0,
        state_valuations: None,
        transition_observations: None,
    }))
}

/// U.0 (slot 6) — run the CEGAR predicate-abstraction-refinement loop over
/// a BTOR2 design and return the per-iteration refinement trace + the final
/// 3-valued verdict. The API equivalent of `mununu btor2 cegar`, exposed so
/// the UI refinement-trace viewer can render the refinement story (which
/// predicates were added at each iteration, where KleeneBot drove a split,
/// and why the loop terminated). Heavy (Z3); UI calls it via the extended
/// timeout client.
pub async fn btor2_cegar_handler(
    Json(request): Json<Btor2CegarRequest>,
) -> ApiResult<Json<Btor2CegarResponse>> {
    blocking(move || btor2_cegar_handler_impl(request)).await
}

fn btor2_cegar_handler_impl(request: Btor2CegarRequest) -> ApiResult<Json<Btor2CegarResponse>> {
    if request.predicates.is_empty() {
        return Err(ApiError::BadRequest {
            message: "at least one predicate is required to bootstrap the cube space".to_string(),
            details: None,
        });
    }
    let params = CegarRunParams {
        btor2_content: &request.content,
        formula: &request.formula,
        predicates: &request.predicates,
        controllable_inputs: &request.controllable,
        predicate_source: request.predicate_source.as_deref(),
        max_iterations: request.max_iterations,
        must_edge_inference: request.must_edge_inference.as_deref(),
        may_edge_inference: request.may_edge_inference.as_deref(),
        config_values: &request.init_values,
        emit_ctxdsl: request.emit_ctxdsl,
        engine: request.engine.as_deref(),
    };
    Ok(Json(run_cegar_build_response(params)?))
}

/// Decide `bad`-reachability of a BTOR2 design with the multi-engine safety
/// portfolio (`POST /api/v1/btor2/verify`). Surface peer of the CLI
/// `mununu btor2 verify`: runs every available sound engine (exact ⊕ native ⊕
/// interpolation ⊕ btormc ⊕ Pono ⊕ rIC3) via the **parallel** driver — its wall-clock is bounded
/// by the slowest single engine, keeping the request within the extended client's
/// budget even when the subprocess members are present — and returns the merged
/// verdict + per-engine breakdown. A `"contradiction"` verdict means two sound
/// engines disagree (a soundness alarm), never a silent guess.
pub async fn btor2_verify_handler(
    Json(request): Json<Btor2VerifyRequest>,
) -> ApiResult<Json<Btor2VerifyResponse>> {
    blocking(move || btor2_verify_handler_impl(request)).await
}

fn btor2_verify_handler_impl(request: Btor2VerifyRequest) -> ApiResult<Json<Btor2VerifyResponse>> {
    use crate::adapter::reach_portfolio::ReachVerdict;

    let file = crate::adapter::btor2::parser::parse(&request.content).map_err(|e| {
        ApiError::BadRequest {
            message: format!("BTOR2 parse error: {e}"),
            details: None,
        }
    })?;
    // `engine: "cube"`: one safety engine instead of the portfolio (the CLI `--engine cube`).
    match request.engine.as_deref() {
        None | Some("portfolio") => {}
        Some("cube") => {
            use crate::adapter::recoverability::{SafetyEngine, verify_safety_with_engine};
            if !request.faults.is_empty() || request.target.is_some() || request.witness {
                return Err(ApiError::BadRequest {
                    message: "engine \"cube\" takes none of faults, target, witness".into(),
                    details: None,
                });
            }
            let (verdict, detail) = verify_safety_with_engine(&request.content, SafetyEngine::Cube)
                .map_err(|message| ApiError::BadRequest {
                    message,
                    details: None,
                })?;
            let by = |v: crate::verdict::PropertyVerdict| {
                if verdict == v {
                    vec!["cube".to_string()]
                } else {
                    Vec::new()
                }
            };
            return Ok(Json(Btor2VerifyResponse {
                outcome: verdict.as_str().to_string(),
                reachable_by: by(crate::verdict::PropertyVerdict::Violated),
                unreachable_by: by(crate::verdict::PropertyVerdict::Holds),
                contradiction: false,
                refused: Vec::new(),
                abstained: Vec::new(),
                undecided: Vec::new(),
                detail,
                fault: None,
                target: None,
                trace: None,
                trace_unavailable_within_k: None,
                trace_by: None,
                trace_shortest: None,
                trace_not_shortest_reason: None,
                trace_unavailable_reason: None,
                trace_replay_failed: Vec::new(),
            }));
        }
        Some(other) => {
            return Err(ApiError::BadRequest {
                message: format!("engine: expected \"portfolio\" or \"cube\", got \"{other}\""),
                details: None,
            });
        }
    }
    // `faults` + `target`: the k-fault adversary (the CLI `--fault … --target`).
    if let Some(target) = &request.target {
        if request.faults.is_empty() {
            return Err(ApiError::BadRequest {
                message: "target: needs `faults`".into(),
                details: None,
            });
        }
        let bad = |message: String| ApiError::BadRequest {
            message,
            details: None,
        };
        let spec = crate::adapter::btor2::fault::FaultSpec::parse_many(
            &request.faults,
            request.fault_warmup.unwrap_or(10),
        )
        .map_err(bad)?;
        // `timeout_ms` bounds the attack's trace search (it polls this thread's budget); a
        // child of the request's budget, so the request's cancel reaches it (mununu#1147).
        let budget = crate::adapter::run_budget::Budget::child(
            &crate::adapter::run_budget::current(),
            request.timeout_ms,
            crate::adapter::run_budget::SetBy::TimeoutField,
        );
        let _budget = crate::adapter::run_budget::enter(&budget);
        let o = crate::adapter::fault_adversary::verify_fault_reach(
            &request.content,
            &spec,
            Some(target),
            request.witness_max_k.unwrap_or(200),
        )
        .map_err(bad)?;
        return Ok(Json(Btor2VerifyResponse {
            outcome: o.verdict.to_string(),
            reachable_by: if o.verdict == "violated" {
                o.decided_by.clone()
            } else {
                Vec::new()
            },
            unreachable_by: if o.verdict == "holds" {
                o.decided_by.clone()
            } else {
                Vec::new()
            },
            contradiction: false,
            refused: Vec::new(),
            abstained: Vec::new(),
            undecided: Vec::new(),
            detail: None,
            fault: Some(o.fault),
            target: o.target,
            // An attack trace only when one was found (an empty `attack` trace on a `violated`
            // verdict used to ship when the search missed); otherwise the reason.
            trace: (o.verdict == "violated" && o.depth.is_some())
                .then(|| Trace::attack(o.depth, &o.attack)),
            trace_unavailable_within_k: None,
            trace_by: o.trace_by.map(str::to_string),
            trace_shortest: o.trace_shortest,
            trace_not_shortest_reason: o.trace_not_shortest_reason,
            // mununu#1259 — a miss at the depth bound closes with the request's own field.
            trace_unavailable_reason: crate::adapter::btor2::witness::close_bound_miss(
                o.trace_unavailable_reason,
                o.trace_unavailable_at_bound,
                Some("the request's `witness_max_k`"),
            ),
            trace_replay_failed: o.trace_replay_failed.iter().map(Into::into).collect(),
        }));
    }
    // `faults`: the fault-injection rewrite before any engine (the CLI `--fault`).
    let fault_label = (!request.faults.is_empty()).then(|| {
        crate::adapter::btor2::fault::FaultSpec::parse_many(
            &request.faults,
            request.fault_warmup.unwrap_or(10),
        )
        .map(|s| s.as_label())
        .unwrap_or_default()
    });
    let file = if request.faults.is_empty() {
        file
    } else {
        use crate::adapter::btor2::fault::{FaultSpec, inject_faults};
        let spec = FaultSpec::parse_many(&request.faults, request.fault_warmup.unwrap_or(10))
            .map_err(|message| ApiError::BadRequest {
                message: format!("faults: {message}"),
                details: None,
            })?;
        inject_faults(&file, &spec)
            .map_err(|message| ApiError::BadRequest {
                message: format!("faults: {message}"),
                details: None,
            })?
            .0
    };

    // mununu#1045 — `timeout_ms` (the CLI's `--timeout-ms`) bounds the whole request: the
    // portfolio's wall, and the `witness` re-derivation runs on what it left. Absent = the
    // previous unbounded behaviour.
    let deadline = request
        .timeout_ms
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    // N5.4 — with `witness` the members carry the deciding member's counterexample out of the
    // run (`ReachMembers::witness`); without it every member runs its default path, as before.
    let mut outcome = crate::adapter::reach_portfolio::decide_reach_portfolio_with_members(
        &file,
        request
            .timeout_ms
            .map(std::time::Duration::from_millis)
            .unwrap_or(crate::adapter::btormc::DEFAULT_TIMEOUT),
        None,
        crate::adapter::reach_portfolio::ReachMembers::shipped()
            .with_witness(request.witness)
            .with_wall_set_by(crate::adapter::run_budget::SetBy::TimeoutField),
    );
    // `witness`: on a violation, the reset → `bad` path the deciding member carried out (N5.4,
    // `trace_by`), else re-derived (the trace carriers again, then native BMC); without one,
    // `trace_unavailable_reason` says why.
    let witness = (request.witness && outcome.verdict == ReachVerdict::Reachable)
        .then(|| {
            crate::adapter::btor2::witness::witness_for_violation(
                &file,
                request.witness_max_k.unwrap_or(200),
                deadline,
                crate::adapter::run_budget::SetBy::TimeoutField,
                &outcome,
                false,
            )
        })
        // mununu#1076 — a fallback carrier that proved `bad` unreachable turns the verdict into
        // the contradiction (`unknown`, `contradiction: true`, both sides listed); no path ships.
        .map(|w| crate::adapter::btor2::witness::apply_fallback_contradiction(&mut outcome, w));
    let trace = witness
        .as_ref()
        .and_then(|w| w.trace.as_ref())
        .map(Trace::from_bmc);
    let trace_by = witness.as_ref().and_then(|w| w.by.map(str::to_string));
    let trace_shortest = witness.as_ref().and_then(|w| w.shortest);
    let trace_unavailable_within_k = witness.as_ref().and_then(|w| w.unavailable_within_k);
    // mununu#1259 — a miss at the depth bound closes with the request's own field.
    let trace_unavailable_reason = crate::adapter::btor2::witness::close_bound_miss(
        witness.and_then(|w| w.unavailable_reason),
        trace_unavailable_within_k.is_some(),
        Some("the request's `witness_max_k`"),
    );
    // mununu#1143 — listed with or without `witness`: the owned IC3 replays inside the engine.
    let trace_replay_failed = crate::api::models::TraceReplayFailureView::list(&outcome);
    Ok(Json(Btor2VerifyResponse {
        outcome: crate::verdict::PropertyVerdict::from(outcome.verdict)
            .as_str()
            .to_string(),
        reachable_by: outcome.reachable_by.iter().map(|s| s.to_string()).collect(),
        unreachable_by: outcome
            .unreachable_by
            .iter()
            .map(|s| s.to_string())
            .collect(),
        contradiction: outcome.verdict == ReachVerdict::Contradiction,
        refused: crate::api::models::MemberRefusalView::list(&outcome),
        abstained: crate::api::models::MemberRefusalView::list_abstained(&outcome),
        undecided: crate::api::models::MemberRefusalView::list_undecided(&outcome),
        detail: None,
        fault: fault_label,
        target: None,
        trace,
        trace_by,
        trace_shortest,
        // This path ships the member's own counterexample and does not re-derive the first one.
        trace_not_shortest_reason: None,
        trace_unavailable_within_k,
        trace_unavailable_reason,
        trace_replay_failed,
    }))
}

/// The `justice` form of `POST /api/v1/btor2/verify-liveness`: every `justice` line of the
/// design (BTOR2 or ASCII AIGER), decided by the exact fair-cycle fixpoint and/or l2s.
fn btor2_verify_justice_handler_impl(
    request: crate::api::models::Btor2VerifyJusticeRequest,
) -> ApiResult<Json<crate::api::models::Btor2VerifyJusticeResponse>> {
    use crate::adapter::justice::{JusticeOptions, JusticeRung, verify_justice_with};
    use crate::api::models::{Btor2JusticeEntry, Btor2VerifyJusticeResponse};
    use crate::verdict::PropertyVerdict;
    let bad_req = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    let rung = JusticeRung::parse(request.rung.as_deref().unwrap_or("both")).map_err(bad_req)?;
    let (btor2, converted) = if request.content.trim_start().starts_with("aag ") {
        let circuit = crate::adapter::aiger::parser::parse(&request.content)
            .map_err(|e| bad_req(format!("AIGER: {}", e.message)))?;
        (
            crate::adapter::aiger::to_btor2::circuit_to_btor2(&circuit),
            true,
        )
    } else if request.content.starts_with("aig ") {
        return Err(bad_req(
            "binary AIGER cannot travel in a JSON string — convert with `mununu btor2 from-aiger` and send the BTOR2"
                .to_string(),
        ));
    } else {
        (request.content.clone(), false)
    };
    let results = verify_justice_with(
        &btor2,
        &JusticeOptions {
            rung,
            budget_ms: request.timeout_ms,
            budget_set_by: crate::adapter::run_budget::SetBy::TimeoutField,
            parallel_rungs: request.parallel_rungs.unwrap_or(false),
        },
    )
    .map_err(bad_req)?;
    let worst = if results
        .iter()
        .any(|r| r.verdict == PropertyVerdict::Violated)
    {
        "violated"
    } else if results
        .iter()
        .any(|r| r.verdict == PropertyVerdict::Unknown)
    {
        "unknown"
    } else {
        "holds"
    };
    Ok(Json(Btor2VerifyJusticeResponse {
        outcome: worst.to_string(),
        converted_from_aiger: converted,
        justice: results
            .into_iter()
            .map(|r| Btor2JusticeEntry {
                index: r.index,
                size: r.size,
                outcome: r.verdict.as_str().to_string(),
                decided_by: r.decided_by,
                notes: r.notes,
            })
            .collect(),
    }))
}

pub async fn btor2_verify_liveness_handler(
    Json(request): Json<Btor2VerifyLivenessRequest>,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    blocking(move || btor2_verify_liveness_handler_impl(request)).await
}

fn btor2_verify_liveness_handler_impl(
    request: Btor2VerifyLivenessRequest,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    use crate::adapter::liveness_rescue::{parse_response_atom, response_liveness_rescue_atoms};

    let bad_req = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    // 0.5 — one liveness route: justice lines, a conjunction, a fairness-assumed response, or
    // one response.
    if request.justice {
        if request.request.is_some()
            || request.grant.is_some()
            || !request.responses.is_empty()
            || !request.fairness.is_empty()
        {
            return Err(bad_req(
                "justice decides the design's own justice lines; it takes no request / grant / \
                 responses / fairness"
                    .to_string(),
            ));
        }
        let Json(r) =
            btor2_verify_justice_handler_impl(crate::api::models::Btor2VerifyJusticeRequest {
                content: request.content,
                rung: request.rung,
                timeout_ms: request.timeout_ms,
                parallel_rungs: request.parallel_rungs,
            })?;
        return Ok(Json(Btor2VerifyLivenessResponse {
            lift_notes: Vec::new(),
            outcome: r.outcome,
            property: format!("justice ({} set(s))", r.justice.len()),
            decided_by: Vec::new(),
            justice: r.justice,
            converted_from_aiger: Some(r.converted_from_aiger),
            notes: Vec::new(),
        }));
    }
    if !request.responses.is_empty() {
        // mununu#865 — `grant` was not in the check, so it was silently ignored beside `responses`.
        if request.request.is_some() || request.grant.is_some() || !request.fairness.is_empty() {
            return Err(bad_req(
                "responses is a conjunction of its own; it takes no request / grant / fairness"
                    .to_string(),
            ));
        }
        return btor2_verify_liveness_all_handler_impl(Btor2VerifyLivenessAllRequest {
            content: request.content,
            responses: request.responses,
        });
    }
    let (Some(req_atom), Some(grant_atom)) = (request.request.clone(), request.grant.clone())
    else {
        return Err(bad_req(
            "give request and grant, responses, or justice".to_string(),
        ));
    };
    if !request.fairness.is_empty() {
        return btor2_verify_liveness_under_fairness_handler_impl(
            Btor2VerifyLivenessUnderFairnessRequest {
                content: request.content,
                request: req_atom,
                grant: grant_atom,
                fairness: request.fairness,
            },
        );
    }
    let ante = parse_response_atom(&req_atom).map_err(bad_req)?;
    let cons = parse_response_atom(&grant_atom).map_err(bad_req)?;

    let atoms = crate::adapter::liveness_rescue::request_grant_roles(&ante, &cons, &[]);
    let (verdict, outcome) = response_liveness_rescue_atoms(&request.content, &ante, &cons, false)
        .ok_or_else(|| {
            bad_req(crate::adapter::liveness_rescue::unbuilt_monitor_message(
                &request.content,
                &atoms,
            ))
        })?;

    Ok(Json(Btor2VerifyLivenessResponse {
        lift_notes: crate::api::models::lift_note_views(
            &crate::adapter::liveness_rescue::request_notes(&request.content, &atoms),
        ),
        outcome: crate::verdict::PropertyVerdict::from(verdict)
            .as_str()
            .to_string(),
        property: format!("AG(({req_atom}) -> AF ({grant_atom}))"),
        decided_by: outcome
            .reachable_by
            .iter()
            .chain(outcome.unreachable_by.iter())
            .map(|s| s.to_string())
            .collect(),
        justice: Vec::new(),
        converted_from_aiger: None,
        notes: crate::adapter::liveness_rescue::member_notes(&outcome),
    }))
}

/// The `responses` form of `POST /api/v1/btor2/verify-liveness`: the conjunction
/// `⋀ᵢ AG(aᵢ → AF bᵢ)`, one l2s query per conjunct.
fn btor2_verify_liveness_all_handler_impl(
    request: Btor2VerifyLivenessAllRequest,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    use crate::adapter::liveness_rescue::{
        parse_response_pairs, response_conjunction_property, response_liveness_rescue_conjunction,
    };

    let bad_req = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    let pairs = parse_response_pairs(&request.responses).map_err(bad_req)?;
    let property = response_conjunction_property(&request.responses);

    let atoms = crate::adapter::liveness_rescue::response_roles(&pairs);
    let (verdict, outcomes) = response_liveness_rescue_conjunction(&request.content, &pairs, false)
        .ok_or_else(|| {
            bad_req(crate::adapter::liveness_rescue::unbuilt_monitor_message(
                &request.content,
                &atoms,
            ))
        })?;

    Ok(Json(Btor2VerifyLivenessResponse {
        lift_notes: crate::api::models::lift_note_views(
            &crate::adapter::liveness_rescue::request_notes(&request.content, &atoms),
        ),
        outcome: crate::verdict::PropertyVerdict::from(verdict)
            .as_str()
            .to_string(),
        property,
        decided_by: outcomes
            .iter()
            .flat_map(|o| o.reachable_by.iter().chain(o.unreachable_by.iter()))
            .map(|s| s.to_string())
            .collect(),
        justice: Vec::new(),
        converted_from_aiger: None,
        notes: outcomes
            .iter()
            .enumerate()
            .flat_map(|(i, o)| {
                crate::adapter::liveness_rescue::member_notes(o)
                    .into_iter()
                    .map(move |n| format!("response #{i}: {n}"))
            })
            .collect(),
    }))
}

/// The `fairness` form of `POST /api/v1/btor2/verify-liveness` (mununu#477 Option B):
/// `(⋀ⱼ GF fairⱼ) → AG(request → AF grant)` via the Emerson–Lei fair-cycle l2s.
fn btor2_verify_liveness_under_fairness_handler_impl(
    request: Btor2VerifyLivenessUnderFairnessRequest,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    use crate::adapter::liveness_rescue::{
        parse_fairness_atoms, parse_response_atom, response_liveness_rescue_under_fairness,
    };

    let bad_req = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    let ante = parse_response_atom(&request.request).map_err(bad_req)?;
    let cons = parse_response_atom(&request.grant).map_err(bad_req)?;
    let fairness = parse_fairness_atoms(&request.fairness).map_err(bad_req)?;
    let atoms = crate::adapter::liveness_rescue::request_grant_roles(&ante, &cons, &fairness);

    let (verdict, outcome) =
        response_liveness_rescue_under_fairness(&request.content, &ante, &cons, &fairness, false)
            .ok_or_else(|| {
            bad_req(crate::adapter::liveness_rescue::unbuilt_monitor_message(
                &request.content,
                &atoms,
            ))
        })?;

    let property = if request.fairness.is_empty() {
        format!("AG(({}) -> AF ({}))", request.request, request.grant)
    } else {
        let fair_and = request
            .fairness
            .iter()
            .map(|f| format!("GF ({f})"))
            .collect::<Vec<_>>()
            .join(" && ");
        format!(
            "({fair_and}) -> AG(({}) -> AF ({}))",
            request.request, request.grant
        )
    };

    Ok(Json(Btor2VerifyLivenessResponse {
        lift_notes: crate::api::models::lift_note_views(
            &crate::adapter::liveness_rescue::request_notes(&request.content, &atoms),
        ),
        outcome: crate::verdict::PropertyVerdict::from(verdict)
            .as_str()
            .to_string(),
        property,
        decided_by: outcome
            .reachable_by
            .iter()
            .chain(outcome.unreachable_by.iter())
            .map(|s| s.to_string())
            .collect(),
        justice: Vec::new(),
        converted_from_aiger: None,
        notes: crate::adapter::liveness_rescue::member_notes(&outcome),
    }))
}

/// Decide recoverability `AG EF target` (`POST /api/v1/btor2/verify-recoverability`)
/// — "from every reachable state, can the design get back to `target`?", the
/// branching property SVA cannot state. Surface peer of the CLI
/// `mununu btor2 verify-recoverability`: decides it with the exact 3-valued engine
/// (sound at every alternation depth; `"unknown"` over the engine's cap). A malformed
/// target atom is a `BadRequest`.
pub async fn btor2_verify_recoverability_handler(
    Json(request): Json<Btor2VerifyRecoverabilityRequest>,
) -> ApiResult<Json<Btor2VerifyRecoverabilityResponse>> {
    blocking(move || btor2_verify_recoverability_handler_impl(request)).await
}

fn btor2_verify_recoverability_handler_impl(
    request: Btor2VerifyRecoverabilityRequest,
) -> ApiResult<Json<Btor2VerifyRecoverabilityResponse>> {
    use crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions;
    use crate::adapter::recoverability::{
        parse_config_value_specs, parse_extra_predicate, recoverability_property_str,
        verify_recoverability_explained, verify_recoverability_refined_explained,
    };

    let extra = request
        .predicates
        .iter()
        .map(|s| parse_extra_predicate(s))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    let config_specs =
        parse_config_value_specs(&request.partitions).map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    let pins = sorted_pins(&request.pins)?;
    let resets = declared_resets(&request.resets)?;
    let tied =
        crate::adapter::recoverability::apply_pins(&request.content, &resets, &pins, &config_specs)
            .map_err(|message| ApiError::BadRequest {
                message,
                details: None,
            })?;
    let (content, applied_pins) = (tied.btor2.as_str(), tied.applied.clone());
    // `refine`/`config_values`/`discover_assumptions` (refined-verdicts): canonical verdict PLUS a
    // diagnostic-only refinement. Either way the attribution rides along: who decided, and the
    // exact engine's abstention when the cube ladder was what did.
    let (verdict, refinement, attribution) =
        if request.refine || !config_specs.is_empty() || request.discover_assumptions {
            let (v, r, a) = verify_recoverability_refined_explained(
                content,
                &request.target,
                &extra,
                &config_specs,
                request.discover_assumptions,
            )
            .map_err(|message| ApiError::BadRequest {
                message,
                details: None,
            })?;
            (v, Some(r), Some(a))
        } else {
            let (v, a) = verify_recoverability_explained(
                content,
                &request.target,
                &extra,
                &ExactSymbolicOptions::default(),
            )
            .map_err(|message| ApiError::BadRequest {
                message,
                details: None,
            })?;
            (v, None, Some(a))
        };

    Ok(Json(Btor2VerifyRecoverabilityResponse {
        // A BTOR2 request has no lift; the notes it can owe are about the model's start
        // values (mununu#1285) and a constant of the request no value of its signal reaches
        // (mununu#1413).
        lift_notes: crate::api::models::lift_note_views(
            &crate::adapter::recoverability::request_notes(&tied, &resets, &request.target, &extra),
        ),
        outcome: verdict.as_str().to_string(),
        property: recoverability_property_str(&request.target),
        pins: applied_pins,
        refinement,
        engine: attribution.as_ref().map(|a| a.engine.as_str().to_string()),
        exact_abstention: attribution
            .as_ref()
            .and_then(|a| a.exact_abstention)
            .map(|k| k.label().to_string()),
        ladder_stop: attribution
            .as_ref()
            .and_then(|a| a.ladder_stop.as_ref())
            .map(|s| s.one_line()),
        // The btor2 model has no lift to name its cells: the default names still move the
        // verifier's cells out of `state`.
        trace: attribution
            .and_then(|a| a.trace)
            .map(|t| crate::trace::TraceNames::default().tidy(t)),
    }))
}

/// Auto-scan every FSM-like state register for a reachable illegal encoding
/// (`POST /api/v1/btor2/check-fsm`) — no user input. Surface peer of the CLI
/// `mununu btor2 check-fsm`: derives each narrow state register's legal encoding set
/// from the design and checks, from the reset state, whether any illegal encoding is
/// reachable via the word-level portfolio; a `"violated"` register has a reachable
/// illegal encoding (a bug). A malformed BTOR2 source is a `BadRequest`.
pub async fn btor2_check_fsm_handler(
    Json(request): Json<Btor2CheckFsmRequest>,
) -> ApiResult<Json<Btor2CheckFsmResponse>> {
    blocking(move || btor2_check_fsm_handler_impl(request)).await
}

fn btor2_check_fsm_handler_impl(
    request: Btor2CheckFsmRequest,
) -> ApiResult<Json<Btor2CheckFsmResponse>> {
    use crate::adapter::fsm_scan::fsm_encoding_scan;

    let resets = declared_resets(&request.resets)?;
    let findings =
        fsm_encoding_scan(&request.content, request.max_width, &resets).map_err(|message| {
            ApiError::BadRequest {
                message,
                details: None,
            }
        })?;

    let illegal_encodings_found = findings.iter().filter(|f| f.is_finding()).count();
    let registers = findings
        .iter()
        .map(|f| FsmRegisterFinding {
            register: f.register.clone(),
            kind: f.kind.as_str().to_string(),
            legal_encodings: f.legal_encodings.clone(),
            outcome: f.verdict.as_str().to_string(),
            illegal_encoding_reachable: f.is_finding(),
            notes: f.notes.clone(),
        })
        .collect();

    let liveness = if request.liveness {
        let terminal =
            crate::api::models::parse_terminal_states(&request.terminal).map_err(|message| {
                ApiError::BadRequest {
                    message,
                    details: None,
                }
            })?;
        crate::adapter::fsm_scan::fsm_liveness_scan(
            &request.content,
            request.max_width,
            &terminal,
            &resets,
        )
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?
        .iter()
        .map(crate::api::models::FsmLivenessView::from)
        .collect()
    } else {
        Vec::new()
    };

    Ok(Json(Btor2CheckFsmResponse {
        // A BTOR2 request has no lift; the one note it can owe is about the model's start
        // values (mununu#1285).
        lift_notes: crate::api::models::lift_note_views(
            &crate::adapter::fsm_scan::start_value_notes(
                &request.content,
                request.liveness,
                &resets,
            ),
        ),
        fsm_registers_checked: findings.iter().filter(|f| f.is_checked()).count(),
        illegal_encodings_found,
        registers,
        liveness,
    }))
}

/// Solve the two-player controllable-reachability game (`POST /api/v1/btor2/game`) and synthesize the
/// winner's strategy. Surface peer of the CLI `mununu btor2 game`: partitions the primary inputs into
/// controller-owned (`controllable`) vs environment-owned (the adversary), decides whether the controller
/// can force the design to `good` against every environment move, and returns `realizable` plus the
/// controller's Mealy strategy — or, when unrealizable, the environment's positional counterstrategy (the
/// witness for why no controller works, motivating an assume-guarantee assumption). A malformed BTOR2
/// source, an unresolvable `good` atom, or a `controllable` name that is not a primary input is a
/// `BadRequest`.
pub async fn btor2_game_handler(
    Json(request): Json<Btor2GameRequest>,
) -> ApiResult<Json<Btor2GameResponse>> {
    blocking(move || btor2_game_handler_impl(request)).await
}

fn btor2_game_handler_impl(request: Btor2GameRequest) -> ApiResult<Json<Btor2GameResponse>> {
    use crate::adapter::btor2::symbolic_bitblast::{
        exact_two_player_buchi_realizable, exact_two_player_buchi_strategy,
        exact_two_player_reach_realizable, exact_two_player_recurrence_stall_lasso,
        exact_two_player_strategy, game_sound_posture_model,
    };
    use crate::api::models::GameObjective;

    // assume_clock_reset: model the clock and the declared resets as a sound posture (not
    // adversarial) before solving; a declared reset is held either way (mununu#1342).
    let resets = declared_resets(&request.resets)?;
    let bad_request = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    let content = if request.assume_clock_reset {
        game_sound_posture_model(&request.content, &resets).map_err(bad_request)?
    } else {
        crate::adapter::btor2::reset_init::hold_declared_resets(&request.content, &resets, &[])
            .map_err(bad_request)?
            .btor2
    };
    let mut notes = crate::adapter::btor2::symbolic_bitblast::game_posture_notes(
        &resets,
        request.assume_clock_reset,
    );
    // `faults`: inject after the posture; the fault inputs join the controllable side.
    let (content, fault_inputs, fault_label) = if request.faults.is_empty() {
        (content, Vec::new(), None)
    } else {
        let bad = |message: String| ApiError::BadRequest {
            message,
            details: None,
        };
        let spec = crate::adapter::btor2::fault::FaultSpec::parse_many(
            &request.faults,
            request.fault_warmup.unwrap_or(10),
        )
        .map_err(bad)?;
        let file = crate::adapter::btor2::parser::parse(&content)
            .map_err(|e| bad(format!("BTOR2 parse error: {e}")))?;
        let (out, _) = crate::adapter::btor2::fault::inject_faults(&file, &spec).map_err(bad)?;
        (
            crate::adapter::btor2::emit::emit_btor2(&out),
            spec.input_names(),
            Some(spec.as_label()),
        )
    };
    let controllable: Vec<&str> = request
        .controllable
        .iter()
        .map(String::as_str)
        .chain(fault_inputs.iter().map(String::as_str))
        .collect();
    let recurrence = request.objective == GameObjective::Recurrence;
    // The VERDICT works on any resolvable target (state cell, combinational output, relation) for both
    // objectives and validates the partition. `reach` = force `good` once; `recurrence` = force `good`
    // infinitely often (Büchi).
    let realizable = if recurrence {
        exact_two_player_buchi_realizable(&content, &request.good, &controllable)
    } else {
        exact_two_player_reach_realizable(&content, &request.good, &controllable)
    }
    .map_err(|message| ApiError::BadRequest {
        message,
        details: None,
    })?;
    // mununu#1537 — a win that needs a state where every input breaks a `constraint`.
    let no_legal_input = crate::adapter::btor2::symbolic_bitblast::game_stuck_environment_note(
        &content,
        &request.good,
        recurrence,
        &controllable,
        realizable,
        fault_label.is_some(),
    );
    notes.extend(no_legal_input.clone());
    // STRATEGY extraction — the WINNER's strategy, best-effort (needs a STATE-register target, so it is
    // `null` for a combinational-output / relational `good` like a FIFO's `full_o`). `reach` = the
    // reachability attractor strategy (controller Mealy, or the env positional counterstrategy when
    // unrealizable); `recurrence` = the CONTROLLER's Büchi strategy when realizable (`null` when
    // unrealizable — the `stall_lasso` below is that case's witness).
    let (strategy, strategy_error) = if recurrence {
        match exact_two_player_buchi_strategy(&content, &request.good, &controllable) {
            Ok(s) => (s, None),
            Err(e) => (None, Some(e)),
        }
    } else {
        match exact_two_player_strategy(&content, &request.good, &controllable) {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        }
    };
    // Assumption discovery: for `reach` a SAFETY hold / conjunction (`A ⇒ G`); for `recurrence` a
    // FAIRNESS assumption `GF a → GF good` (the GR(1) 1-pair objective).
    let holds_under = if request.discover_assumptions {
        if recurrence {
            crate::adapter::recoverability::discover_game_fairness_assumption(
                &content,
                &request.good,
                &controllable,
            )
        } else {
            crate::adapter::recoverability::discover_game_env_assumption(
                &content,
                &request.good,
                &controllable,
            )
        }
    } else {
        Vec::new()
    };
    // ENVIRONMENT STARVATION LASSO — the actionable witness for an unrealizable RECURRENCE game (the
    // Büchi analog of the reach counterstrategy). Best-effort; `null` when there is no simple reachable
    // force-`¬good`-forever region. A malformed model here would already have failed the verdict above.
    let stall_lasso = if recurrence && !realizable {
        exact_two_player_recurrence_stall_lasso(&content, &request.good, &controllable)
            .ok()
            .flatten()
            .map(|l| Trace::from_stall_lasso(&l))
    } else {
        None
    };

    let (outcome, detail) = game_outcome(fault_label.is_some(), realizable);
    Ok(Json(Btor2GameResponse {
        outcome: outcome.to_string(),
        detail,
        realizable,
        good: request.good,
        objective: request.objective,
        controllable: request.controllable,
        holds_under,
        strategy,
        trace: stall_lasso,
        strategy_error,
        attack_exists: fault_label.as_ref().map(|_| realizable),
        fault: fault_label,
        notes,
        no_legal_input,
    }))
}

// --- SV-direct verbs: lift SV (yosys-slang) then decide, in one call. Surface peers
// of the CLI `sv verify-liveness` / `verify-recoverability`; they return
// the same `Btor2Verify*Response` shapes as the BTOR2-direct verbs. The lift needs
// yosys with the slang reader on the host (a missing tool → BadRequest). ---

/// `POST /api/v1/sv/verify-liveness` — lift SV and decide `AG(request → AF grant)`.
pub async fn sv_verify_liveness_handler(
    Json(request): Json<SvVerifyLivenessRequest>,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    blocking(move || sv_verify_liveness_handler_impl(request)).await
}

fn sv_verify_liveness_handler_impl(
    request: SvVerifyLivenessRequest,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    use crate::adapter::sv_verify::{sv_verify_liveness, sv_verify_liveness_under_fairness};

    let bad_req = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    if !request.responses.is_empty() {
        // mununu#865 — `grant` was not in the check, so it was silently ignored beside `responses`.
        if request.request.is_some() || request.grant.is_some() || !request.fairness.is_empty() {
            return Err(bad_req(
                "responses is a conjunction of its own; it takes no request / grant / fairness"
                    .to_string(),
            ));
        }
        return sv_verify_liveness_all_handler_impl(SvVerifyLivenessAllRequest {
            lift: request.lift,
            responses: request.responses,
        });
    }
    let (Some(req_atom), Some(grant_atom)) = (request.request.as_deref(), request.grant.as_deref())
    else {
        return Err(bad_req("give request and grant, or responses".to_string()));
    };
    let base = format!("AG(({req_atom}) -> AF ({grant_atom}))");
    let property = if request.fairness.is_empty() {
        base
    } else {
        let gf: Vec<String> = request
            .fairness
            .iter()
            .map(|f| format!("GF ({f})"))
            .collect();
        format!("({}) -> {base}", gf.join(" && "))
    };
    let lift = sv_lift_of(&request.lift)?;
    let crate::adapter::sv_verify::Lifted {
        lift_notes,
        result: (verdict, outcome),
    } = if request.fairness.is_empty() {
        sv_verify_liveness(&lift, req_atom, grant_atom)
    } else {
        sv_verify_liveness_under_fairness(&lift, req_atom, grant_atom, &request.fairness)
    }
    .map_err(bad_req)?;
    Ok(Json(Btor2VerifyLivenessResponse {
        lift_notes: crate::api::models::lift_note_views(&lift_notes),
        outcome: crate::verdict::PropertyVerdict::from(verdict)
            .as_str()
            .to_string(),
        property,
        decided_by: outcome
            .reachable_by
            .iter()
            .chain(outcome.unreachable_by.iter())
            .map(|s| s.to_string())
            .collect(),
        justice: Vec::new(),
        converted_from_aiger: None,
        notes: crate::adapter::liveness_rescue::member_notes(&outcome),
    }))
}

/// The `responses` form of `POST /api/v1/sv/verify-liveness`: the conjunction after the lift.
fn sv_verify_liveness_all_handler_impl(
    request: SvVerifyLivenessAllRequest,
) -> ApiResult<Json<Btor2VerifyLivenessResponse>> {
    use crate::adapter::liveness_rescue::response_conjunction_property;
    use crate::adapter::sv_verify::sv_verify_liveness_all;

    let property = response_conjunction_property(&request.responses);
    let lift = sv_lift_of(&request.lift)?;
    let crate::adapter::sv_verify::Lifted {
        lift_notes,
        result: (verdict, outcomes),
    } = sv_verify_liveness_all(&lift, &request.responses).map_err(|message| {
        ApiError::BadRequest {
            message,
            details: None,
        }
    })?;
    Ok(Json(Btor2VerifyLivenessResponse {
        lift_notes: crate::api::models::lift_note_views(&lift_notes),
        outcome: crate::verdict::PropertyVerdict::from(verdict)
            .as_str()
            .to_string(),
        property,
        decided_by: outcomes
            .iter()
            .flat_map(|o| o.reachable_by.iter().chain(o.unreachable_by.iter()))
            .map(|s| s.to_string())
            .collect(),
        justice: Vec::new(),
        converted_from_aiger: None,
        notes: outcomes
            .iter()
            .enumerate()
            .flat_map(|(i, o)| {
                crate::adapter::liveness_rescue::member_notes(o)
                    .into_iter()
                    .map(move |n| format!("response #{i}: {n}"))
            })
            .collect(),
    }))
}

/// `POST /api/v1/sv/verify-recoverability` — lift SV and decide `AG EF target`.
pub async fn sv_verify_recoverability_handler(
    Json(request): Json<SvVerifyRecoverabilityRequest>,
) -> ApiResult<Json<Btor2VerifyRecoverabilityResponse>> {
    blocking(move || sv_verify_recoverability_handler_impl(request)).await
}

fn sv_verify_recoverability_handler_impl(
    request: SvVerifyRecoverabilityRequest,
) -> ApiResult<Json<Btor2VerifyRecoverabilityResponse>> {
    use crate::adapter::recoverability::{
        parse_config_value_specs, parse_extra_predicate, recoverability_property_str,
    };
    use crate::adapter::sv_verify::{
        sv_verify_recoverability_explained, sv_verify_recoverability_refined_explained,
    };

    let property = recoverability_property_str(&request.target);
    let extra = request
        .predicates
        .iter()
        .map(|s| parse_extra_predicate(s))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    let config_specs =
        parse_config_value_specs(&request.partitions).map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
    let lift = sv_lift_of(&request.lift)?;
    let pins = sorted_pins(&request.pins)?;
    let resets = declared_resets(&request.resets)?;
    let (lift_notes, verdict, refinement, attribution, applied_pins) =
        if request.refine || !config_specs.is_empty() || request.discover_assumptions {
            let crate::adapter::sv_verify::Lifted {
                lift_notes,
                result: (v, r, a, p),
            } = sv_verify_recoverability_refined_explained(
                &lift,
                &request.target,
                &extra,
                &config_specs,
                request.discover_assumptions,
                &pins,
                &resets,
            )
            .map_err(|message| ApiError::BadRequest {
                message,
                details: None,
            })?;
            (lift_notes, v, Some(r), Some(a), p)
        } else {
            let crate::adapter::sv_verify::Lifted {
                lift_notes,
                result: (v, a, p),
            } = sv_verify_recoverability_explained(&lift, &request.target, &extra, &pins, &resets)
                .map_err(|message| ApiError::BadRequest {
                    message,
                    details: None,
                })?;
            (lift_notes, v, None, Some(a), p)
        };
    Ok(Json(Btor2VerifyRecoverabilityResponse {
        lift_notes: crate::api::models::lift_note_views(&lift_notes),
        outcome: verdict.as_str().to_string(),
        property,
        pins: applied_pins,
        refinement,
        engine: attribution.as_ref().map(|a| a.engine.as_str().to_string()),
        exact_abstention: attribution
            .as_ref()
            .and_then(|a| a.exact_abstention)
            .map(|k| k.label().to_string()),
        ladder_stop: attribution
            .as_ref()
            .and_then(|a| a.ladder_stop.as_ref())
            .map(|s| s.one_line()),
        // Tidied in `sv_verify` with the lift's names.
        trace: attribution.and_then(|a| a.trace),
    }))
}

/// `POST /api/v1/sv/check-fsm` — lift SV and auto-scan every FSM register for a
/// reachable illegal encoding. Surface peer of the CLI `sv check-fsm`; returns the same
/// [`Btor2CheckFsmResponse`] as the BTOR2-direct verb.
pub async fn sv_check_fsm_handler(
    Json(request): Json<SvCheckFsmRequest>,
) -> ApiResult<Json<Btor2CheckFsmResponse>> {
    blocking(move || sv_check_fsm_handler_impl(request)).await
}

fn sv_check_fsm_handler_impl(request: SvCheckFsmRequest) -> ApiResult<Json<Btor2CheckFsmResponse>> {
    use crate::adapter::sv_verify::sv_check_fsm;

    let lift = sv_lift_of(&request.lift)?;
    let bad_request = |message| ApiError::BadRequest {
        message,
        details: None,
    };
    let terminal = if request.liveness {
        Some(crate::api::models::parse_terminal_states(&request.terminal).map_err(bad_request)?)
    } else {
        None
    };
    // mununu#1189 — one lift for the whole response: with `liveness` its notes say what a free
    // net means for the inventory as well as for the encoding scan.
    let crate::adapter::sv_verify::Lifted {
        lift_notes,
        result:
            crate::adapter::sv_verify::FsmCheck {
                registers: findings,
                liveness,
            },
    } = sv_check_fsm(
        &lift,
        request.max_width,
        terminal.as_deref(),
        &declared_resets(&request.resets)?,
    )
    .map_err(bad_request)?;

    let illegal_encodings_found = findings.iter().filter(|f| f.is_finding()).count();
    let registers = findings
        .iter()
        .map(|f| FsmRegisterFinding {
            register: f.register.clone(),
            kind: f.kind.as_str().to_string(),
            legal_encodings: f.legal_encodings.clone(),
            outcome: f.verdict.as_str().to_string(),
            illegal_encoding_reachable: f.is_finding(),
            notes: f.notes.clone(),
        })
        .collect();

    let liveness = liveness
        .iter()
        .flatten()
        .map(crate::api::models::FsmLivenessView::from)
        .collect();

    Ok(Json(Btor2CheckFsmResponse {
        lift_notes: crate::api::models::lift_note_views(&lift_notes),
        fsm_registers_checked: findings.iter().filter(|f| f.is_checked()).count(),
        illegal_encodings_found,
        registers,
        liveness,
    }))
}

/// The core lift of an `sv` request's `lift` object; a malformed entry is a 400.
fn sv_lift_of(lift: &SvLiftRequest) -> ApiResult<crate::adapter::sv_verify::SvLift> {
    let core = lift.to_sv_lift().map_err(|message| ApiError::BadRequest {
        message,
        details: None,
    })?;
    confine_inline_includes(
        std::iter::once((core.primary_name.as_str(), core.source.as_str())).chain(
            core.additional_sources
                .iter()
                .chain(&core.lift_overrides)
                .map(|(n, c)| (n.as_str(), c.as_str())),
        ),
    )?;
    Ok(core)
}

/// mununu#994 — under a `[server] file_root`, the inline SV of a request may `include` only
/// files staged with it.
///
/// #935 confines every path a request NAMES; this is the half a request's CONTENT names. slang
/// resolves an absolute `` `include `` whatever its `-I` list says, and a failed parse quotes the
/// included text in the diagnostics an error response carries, so `` `include "/etc/…" `` read
/// a file outside the root back to the caller (reproduced on slang 11.0.448 in `mununu-sva`,
/// 2026-11-12). Without a `file_root` the server is a developer's own and takes the source as
/// given, as it takes paths.
fn confine_inline_includes<'a>(
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> ApiResult<()> {
    confine_includes_under(file_root()?.as_deref(), sources)
}

/// [`confine_inline_includes`] with the root passed in (the testable seam).
pub(crate) fn confine_includes_under<'a>(
    root: Option<&std::path::Path>,
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> ApiResult<()> {
    if root.is_none() {
        return Ok(());
    }
    let refused: Vec<String> = sources
        .into_iter()
        .flat_map(|(name, content)| {
            crate::adapter::yosys::source_manifest::unconfined_includes(content)
                .into_iter()
                .map(move |(line, arg)| format!("{name}:{line}: `include {arg}"))
        })
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(ApiError::BadRequest {
        message: format!(
            "a server with a file_root accepts an `include in inline source only as a quoted \
             relative path to a file sent with the request (no leading `/`, no `..`, no `<…>`, no \
             macro-built target); refused: {}",
            refused.join("; ")
        ),
        details: None,
    })
}

/// `sv cdc-lint` over HTTP — lift SV with merged clock domains and classify every clock-domain
/// crossing ([`crate::adapter::cdc_lint`]). Surface peer of the CLI `mununu sv cdc-lint`.
pub async fn sv_cdc_lint_handler(
    Json(request): Json<SvCdcLintRequest>,
) -> ApiResult<Json<SvCdcLintResponse>> {
    blocking(move || {
        use crate::adapter::sv_verify::sv_cdc_lint;
        let lift = sv_lift_of(&request.lift)?;
        let resets = declared_resets(&request.resets)?;
        let report = sv_cdc_lint(&lift, &resets).map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
        Ok(Json(SvCdcLintResponse::from(&report)))
    })
    .await
}

/// mununu#469 preflight (#469) — lift SV and report the partial-write
/// registers the verifier cannot keep faithfully, with no model checking. Surface
/// peer of the CLI `mununu sv lint`; read-only, changes no verdict.
pub async fn sv_lint_handler(
    Json(request): Json<SvLintRequest>,
) -> ApiResult<Json<SvLintResponse>> {
    blocking(move || sv_lint_handler_impl(request)).await
}

fn sv_lint_handler_impl(request: SvLintRequest) -> ApiResult<Json<SvLintResponse>> {
    use crate::adapter::sv_verify::{SvLintSignalKind, sv_lint_registers};

    let lift = sv_lift_of(&request.lift)?;

    let crate::adapter::sv_verify::Lifted {
        lift_notes,
        result: findings,
    } = sv_lint_registers(&lift).map_err(|message| ApiError::BadRequest {
        message,
        details: None,
    })?;

    let registers_flagged = findings
        .iter()
        .filter(|f| f.kind == SvLintSignalKind::Register)
        .count();
    let findings = findings
        .into_iter()
        .map(|f| SvLintFinding {
            signal: f.signal,
            kind: f.kind.as_str().to_string(),
            rule: f.rule.as_str().to_string(),
            detail: f.detail,
        })
        .collect::<Vec<_>>();

    Ok(Json(SvLintResponse {
        lift_notes: crate::api::models::lift_note_views(&lift_notes),
        signals_flagged: findings.len(),
        registers_flagged,
        findings,
    }))
}

/// #468 — apply a NAMED structural mutation and re-verify to check the property
/// verdicts FLIP (property adequacy), or (with `list`) enumerate the available
/// mutation targets. Surface peer of the CLI `mununu sv mutate`.
pub async fn sv_mutate_handler(
    Json(request): Json<SvMutateRequest>,
) -> ApiResult<Json<SvMutateResponse>> {
    blocking(move || sv_mutate_handler_impl(request)).await
}

/// `config_values` entries (`"signal=value"`) → the pinned inputs, shared by `sv/verify-auto`
/// and `sv/mutate` (mununu#725). H.J.b / mununu#459: a malformed entry is a 400 (mirrors
/// `params`), never a silent drop; a value that is not a decimal u64 (e.g. hex `0x1`) is rejected
/// by name. An unknown / non-input signal is caught downstream in `verify_auto` against the
/// model's real primary inputs.
/// `pins` entries as `(name, value)` pairs in name order (see [`parse_config_values`]).
fn sorted_pins(entries: &[String]) -> Result<Vec<(String, u64)>, ApiError> {
    let mut pins: Vec<(String, u64)> = parse_config_values(entries)?.into_iter().collect();
    pins.sort();
    Ok(pins)
}

/// `resets` / `gate_reset` of a request, shared by `sv/verify-auto` and `sv/mutate`: the
/// declared resets as `(signal, inactive value)`, and whether the request carried the older
/// gating switch at all (either value: it has no effect, and the report says so).
fn parse_resets(
    entries: &[String],
    gate_reset: Option<bool>,
) -> Result<(Vec<(String, u64)>, bool), ApiError> {
    crate::adapter::slang::verify_auto::parse_reset_declarations(entries, gate_reset == Some(false))
        .map(|resets| (resets, gate_reset.is_some()))
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })
}

/// mununu#1342 — the `resets` of a request on a verb with no older gating switch (`check-fsm`,
/// the CDC lint, the recoverability verbs, the game): the declared resets as `(signal, inactive
/// value)`, read by the one reader `sv verify-auto` uses.
fn declared_resets(entries: &[String]) -> Result<Vec<(String, u64)>, ApiError> {
    parse_resets(entries, None).map(|(resets, _)| resets)
}

fn parse_config_values(
    entries: &[String],
) -> Result<std::collections::HashMap<String, u64>, ApiError> {
    entries
        .iter()
        .map(|e| {
            let (name, val) = e.split_once('=').ok_or_else(|| ApiError::BadRequest {
                message: format!("malformed config_values entry '{e}'"),
                details: Some("expected \"SIGNAL=VALUE\"".into()),
            })?;
            let (name, val) = (name.trim(), val.trim());
            if name.is_empty() {
                return Err(ApiError::BadRequest {
                    message: format!("malformed config_values entry '{e}'"),
                    details: Some("SIGNAL must be non-empty".into()),
                });
            }
            let value = val.parse::<u64>().map_err(|_| ApiError::BadRequest {
                message: format!("malformed config_values entry '{e}'"),
                details: Some(format!(
                    "VALUE must be a decimal u64 (got '{val}'); hex/0x, signed, \
                     and non-numeric values are not accepted"
                )),
            })?;
            Ok((name.to_string(), value))
        })
        .collect()
}

fn sv_mutate_handler_impl(request: SvMutateRequest) -> ApiResult<Json<SvMutateResponse>> {
    use crate::adapter::btor2::mutate::{Mutation, list_targets};
    use crate::adapter::slang::verify_auto::{VerifyAutoOptions, engine_selection};
    use crate::planner::mutate_and_compare;

    let lift = sv_lift_of(&request.lift)?;
    let mut sources: Vec<(String, String)> = vec![(lift.primary_name.clone(), lift.source.clone())];
    sources.extend(lift.additional_sources.iter().cloned());
    // The overrides go to `mutate_and_compare` as verify-auto's own option (the lift only); the
    // yosys options carry the plain sources.
    let yopts = lift.yosys_options();
    let config_values = parse_config_values(&request.pins)?;
    let lift_overrides = lift.lift_overrides.clone();

    // `list` mode — lift once and enumerate the targets (no verification). The discovery lift
    // honours `lift_overrides` too (mununu#725 — it does not go through `verify_auto`).
    if request.list {
        let crate::adapter::sv_verify::Lifted {
            lift_notes,
            result: btor2,
        } = lift
            .lift_with_notes(crate::adapter::sv_verify::LiftReader::MutationTargets)
            .map_err(|message| ApiError::BadRequest {
                message: format!("sv mutate --list: {message}"),
                details: None,
            })?;
        let t = list_targets(&btor2).map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;
        return Ok(Json(SvMutateResponse {
            lift_notes: crate::api::models::lift_note_views(&lift_notes),
            mutation: None,
            outcome: None,
            targets: Some(SvMutateTargets {
                stick: t.stick,
                drop_reset: t.drop_reset,
                off_by_one: t.off_by_one,
                invert_cond: t.invert_cond,
            }),
            properties: Vec::new(),
            flipped: 0,
            unflipped: 0,
        }));
    }

    let mutation_spec = request
        .mutation
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest {
            message: "sv mutate: `mutation` is required (or set `list` to discover targets)"
                .to_string(),
            details: Some("expected \"stick:<reg>\" or \"drop-reset:<reg>\"".into()),
        })?;
    let mutation = Mutation::parse(mutation_spec).map_err(|message| ApiError::BadRequest {
        message,
        details: None,
    })?;

    let must_edge_inference = parse_must_edge(request.must_edge_inference.as_deref())?;
    check_verify_auto_engine(request.engine.as_deref())?;
    let (engine_symbolic, engine_exact, engine_portfolio) =
        engine_selection(request.engine.as_deref());
    // mununu#663 — absent / `"auto"` resolves the policy per property, as on `sv/verify-auto`.
    let must_edge_auto = matches!(request.must_edge_inference.as_deref(), None | Some("auto"));
    let (resets, gate_reset_switch_given) = parse_resets(&request.resets, request.gate_reset)?;
    let base_opts = VerifyAutoOptions {
        faults: crate::adapter::btor2::fault::FaultPosture::parse(
            &request.faults,
            request.fault_model.as_deref(),
            request.fault_warmup.unwrap_or(10),
        )
        .map_err(|message| ApiError::BadRequest {
            message: format!("sv mutate: {message}"),
            details: None,
        })?,
        must_edge_inference,
        must_edge_auto,
        resets,
        gate_reset_switch_given,
        symbolic_engine: engine_symbolic,
        exact_symbolic: engine_exact,
        portfolio: engine_portfolio,
        config_values,
        lift_overrides,
        ..Default::default()
    };

    let report = mutate_and_compare(&sources, &yopts, &base_opts, mutation).map_err(|e| {
        ApiError::BadRequest {
            message: format!("sv mutate: {}", e.message),
            details: None,
        }
    })?;

    Ok(Json(SvMutateResponse {
        lift_notes: crate::api::models::lift_note_views(&report.lift_notes),
        outcome: Some(report.outcome().to_string()),
        mutation: Some(report.mutation),
        targets: None,
        properties: report
            .properties
            .into_iter()
            .map(|p| SvMutatePropertyFlip {
                name: p.name,
                label: p.label,
                baseline: p.baseline,
                mutant: p.mutant,
                flipped: p.flipped,
            })
            .collect(),
        flipped: report.flipped,
        unflipped: report.unflipped,
    }))
}

/// cegar-extraction Stage 2 (2026-06-22) — SV-direct CEGAR in one call.
///
/// Lifts SystemVerilog to a single flattened BTOR2 (yosys-slang, the
/// same server-side pipeline `/context/import` already runs) and then
/// runs the *identical* predicate-abstraction refinement loop as
/// [`btor2_cegar_handler`], returning the same [`Btor2CegarResponse`].
/// Surface peer of the CLI `mununu sv cegar`; lets the extraction-tab SV
/// workflow run CEGAR end-to-end without a manual
/// `sv emit-btor2-per-module` step.
pub async fn sv_cegar_handler(
    Json(request): Json<SvCegarRequest>,
) -> ApiResult<Json<Btor2CegarResponse>> {
    blocking(move || sv_cegar_handler_impl(request)).await
}

fn sv_cegar_handler_impl(request: SvCegarRequest) -> ApiResult<Json<Btor2CegarResponse>> {
    use crate::adapter::yosys::YosysOptions;

    if request.predicates.is_empty() {
        return Err(ApiError::BadRequest {
            message: "at least one predicate is required to bootstrap the cube space".to_string(),
            details: None,
        });
    }

    // SV → single flattened BTOR2 (yosys-slang). The per-module
    // split is for composition; CEGAR's predicate-cube lift wants one
    // transition system, so the flattened shape is the right input.
    let crate::adapter::sv_verify::Lifted {
        lift_notes,
        result: btor2,
    } = sv_lift_of(&request.lift)?
        .lift_with_notes_under(crate::adapter::sv_verify::LiftReader::Cegar, |yopts| {
            YosysOptions { ..yopts }
        })
        .map_err(|message| ApiError::BadRequest {
            message,
            details: None,
        })?;

    let params = CegarRunParams {
        btor2_content: &btor2,
        formula: &request.formula,
        predicates: &request.predicates,
        controllable_inputs: &request.controllable,
        predicate_source: request.predicate_source.as_deref(),
        max_iterations: request.max_iterations,
        must_edge_inference: request.must_edge_inference.as_deref(),
        may_edge_inference: request.may_edge_inference.as_deref(),
        config_values: &request.init_values,
        emit_ctxdsl: request.emit_ctxdsl,
        engine: request.engine.as_deref(),
    };
    // The CEGAR builders are the `btor2` route's too, which lifts nothing: the lift's notes are
    // set here, on the one route that has a lift.
    let mut response = run_cegar_build_response(params)?;
    response.lift_notes = crate::api::models::lift_note_views(&lift_notes);
    Ok(Json(response))
}

/// XL.6a — `POST /api/v1/sv/extract-sva`. Runs the slang SVA front-end over the
/// SV source(s) and returns the translated mu-calculus property set (formulas +
/// recoverability companions + honestly-recorded unsupported assertions + the
/// `__past` shadows the formulas need). No model verification (that is
/// `/sv/verify-auto`). Surface peer of the CLI `mununu sv extract-sva`.
pub async fn sv_extract_sva_handler(
    Json(request): Json<SvExtractSvaRequest>,
) -> ApiResult<Json<SvExtractSvaResponse>> {
    blocking(move || sv_extract_sva_handler_impl(request)).await
}

fn sv_extract_sva_handler_impl(
    request: SvExtractSvaRequest,
) -> ApiResult<Json<SvExtractSvaResponse>> {
    use crate::adapter::slang::extract::extract_sva;
    use crate::adapter::slang::translate::SvaKind;

    fn kind_str(k: SvaKind) -> String {
        match k {
            SvaKind::Assert => "assert".to_string(),
            SvaKind::Assume => "assume".to_string(),
            SvaKind::Cover => "cover".to_string(),
        }
    }

    let mut sources: Vec<(String, String)> = vec![("top.sv".to_string(), request.source.clone())];
    for f in &request.additional_sources {
        sources.push((f.name.clone(), f.content.clone()));
    }
    confine_inline_includes(sources.iter().map(|(n, c)| (n.as_str(), c.as_str())))?;

    let report = extract_sva(&sources).map_err(|e| ApiError::BadRequest {
        message: format!("SVA extraction (slang): {}", e.message),
        details: None,
    })?;

    let response = SvExtractSvaResponse {
        translated: report
            .translated
            .iter()
            .map(|t| TranslatedAssertionView {
                name: t.name.clone(),
                kind: kind_str(t.kind),
                formula: t.formula.clone(),
                recoverability_companion: t.recoverability_companion.clone(),
                clocking_events: report.events_as_written(&t.name),
            })
            .collect(),
        unsupported: report
            .unsupported
            .iter()
            .map(|u| UnsupportedAssertionView {
                name: u.name.clone(),
                kind: u.kind.map(kind_str),
                reason: u.reason.clone(),
            })
            .collect(),
        required_shadows: report
            .required_shadows
            .iter()
            .map(|s| ShadowSignalView {
                base: s.base.clone(),
                width: s.width,
                depth: s.depth,
            })
            .collect(),
        immediate_assertions: report
            .immediate_assertions
            .iter()
            .map(|s| ImmediateAssertionView {
                kind: kind_str(s.kind),
                scope: s.scope.clone(),
                label: s.label.clone(),
                at: s.loc.as_ref().map(|l| format!("{}:{}", l.file, l.line)),
            })
            .collect(),
    };
    Ok(Json(response))
}

/// XL.6b — `POST /api/v1/sv/verify-auto`. Extract the design's SVA, lift, and
/// verify each property against the model with no sidecar (per-property
/// auto-seeded cube predicates → CEGAR). Surface peer of `mununu sv verify-auto`.
pub async fn sv_verify_auto_handler(
    Json(request): Json<SvVerifyAutoRequest>,
) -> ApiResult<Json<SvVerifyAutoResponse>> {
    blocking(move || sv_verify_auto_handler_impl(request)).await
}

/// Roadmap J2 — the plan of an `sv verify-auto` request: the same body, the lift and the planner's
/// cost estimate per property, and no engine. Surface peer of `mununu sv verify-auto --plan-only`.
pub async fn sv_plan_handler(
    Json(request): Json<SvVerifyAutoRequest>,
) -> ApiResult<Json<SvPlanResponse>> {
    blocking(move || {
        let (sources, yopts, opts) = sv_verify_auto_inputs(&request)?;
        let plan = crate::planner::plan_auto(&sources, &yopts, &opts).map_err(|e| {
            ApiError::BadRequest {
                message: format!("sv plan: {}", e.message),
                details: None,
            }
        })?;
        Ok(Json(SvPlanResponse::from(&plan)))
    })
    .await
}

/// `emit_testbench`: one replay testbench per counterexample, inline in its property row.
fn attach_testbenches(
    request: &SvVerifyAutoRequest,
    report: &crate::adapter::slang::verify_auto::AutoVerifyReport,
    response: &mut SvVerifyAutoResponse,
) -> ApiResult<()> {
    use crate::adapter::verilator::replay::{
        BenchRemedies, ReplayDesign, bench_clock, bench_refusal,
        counterexample_testbench_with_signals, gtkwave_save_with_signals, has_path, held_resets,
        run_replay, signal_names, step_signals,
    };
    use crate::trace::ReplayResultView;
    let names = &report.diagnostics.trace_names;
    let clock = bench_clock(
        request.tb_clock.as_deref(),
        &report.diagnostics.independent_clocks,
        names,
        &request.lift.source,
    )
    .ok_or_else(|| ApiError::BadRequest {
        message: "emit_testbench: no clock port found; name it with `tb_clock`".to_string(),
        details: None,
    })?;
    // mununu#1341 — every reset the run held, through the one conversion (`rst_n=1` is the
    // reset pinned INACTIVE: active is the other value).
    let (resets, unread_resets) = held_resets(&report.diagnostics.gated_resets);
    // mununu#1551 — the module the lift verified, never a guess.
    let top = names.top.as_deref().ok_or_else(|| ApiError::BadRequest {
        message: "emit_testbench: the lift names no top module; name it with `lift.top`"
            .to_string(),
        details: None,
    })?;
    let primary = request.lift.primary_name();
    let sources: Vec<String> = std::iter::once(primary)
        .chain(
            request
                .lift
                .additional_sources
                .iter()
                .map(|f| f.name.clone()),
        )
        .collect();
    // mununu#1323 — the request's sources are staged by name beside the Makefile, so each
    // name's own directory is where an `include of its neighbours resolves; the files the
    // bench compiles are the ones no other includes, packages first.
    let include_dirs = crate::adapter::verilator::replay::include_dirs(&sources, &[]);
    let texts = std::iter::once(request.lift.source.as_str()).chain(
        request
            .lift
            .additional_sources
            .iter()
            .map(|f| f.content.as_str()),
    );
    let listed: Vec<(String, &str)> = sources.iter().cloned().zip(texts).collect();
    let units = crate::adapter::verilator::replay::compile_units(&listed);
    let design = ReplayDesign {
        top,
        clock: &clock,
        resets: &resets,
        unread_resets: &unread_resets,
        free_start: &report.diagnostics.free_start_registers,
        sources: &units,
        include_dirs: &include_dirs,
        both_edges: report.one_step_per_clock_period(),
        ticks: &report.diagnostics.trace_names.ticks,
    };
    // mununu#1176 — whether a bench can be generated at all is a property of the request's
    // names, asked once; a row with a path to replay then carries the reason where it would
    // have carried the bench. The additional sources' names were checked at the lift;
    // `source_name` is not staged under its own name there, so it is first checked here. The
    // clock is the request's own `tb_clock` whenever it is outside a port name (the names the
    // search above tries are all inside it).
    let refusal = bench_refusal(&design).map(|r| {
        r.message(&BenchRemedies {
            sources: "name the sources with only those characters (`source_name`, \
                      `additional_sources[].name`)",
            clock: "set `tb_clock` to the name of the top module's clock port",
        })
    });
    for (idx, (row, p)) in response
        .properties
        .iter_mut()
        .zip(report.properties.iter())
        .enumerate()
    {
        let Some(cex) = &p.counterexample else {
            continue;
        };
        if let Some(why) = &refusal {
            if !has_path(cex) {
                continue;
            }
            if let Some(trace) = row.trace.as_mut() {
                trace.replay = Some(TraceReplay::without_bench(why, request.replay));
            }
            continue;
        }
        // mununu#1460 — the signals the row's property reads, as its trace lists them.
        let (signals, signal_names) = row
            .trace
            .as_ref()
            .map(|t| (step_signals(t), signal_names(t)))
            .unwrap_or_default();
        let Some(bench) = counterexample_testbench_with_signals(&design, cex, &signals) else {
            continue;
        };
        let gtkw = gtkwave_save_with_signals(&design, cex, &signal_names);
        // 2026-10-29 — `replay: true`: the bench and the sources go to a scratch directory, `make`
        // builds and runs it there, and the row carries the verdict; the directory itself is not
        // part of the response (the VCD is reported by size, the files by content).
        let result = request.replay.then(|| {
            // The scratch directory sits under the root every Verilator build of this process
            // uses (`MUNUNU_LIFT_STAGING_ROOT`, else the system temporary directory); a root
            // whose path has whitespace is refused there with the variable to set
            // (mununu#1176) and reaches the row as `replay: unavailable — …`.
            // One directory per CALL (mununu#1302): the row index and the property's name are
            // the same for two requests replaying the same row at once, and a name built from
            // them and the process id alone was one directory for both — one request's build
            // read the other's sources, or lost its files to the other's clean-up.
            let dir = crate::adapter::verilator::scratch_root()
                .map(|root| root.join(replay_scratch_name(idx, &p.name)));
            let at: Result<&std::path::Path, String> = dir.as_deref().map_err(Clone::clone);
            let staged: Result<&std::path::Path, String> = at.and_then(|dir| {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                let mut files: Vec<(String, &str)> =
                    vec![(sources[0].clone(), request.lift.source.as_str())];
                for f in &request.lift.additional_sources {
                    files.push((f.name.clone(), f.content.as_str()));
                }
                files.push(("tb.cpp".to_string(), bench.tb_cpp.as_str()));
                files.push(("Makefile".to_string(), bench.makefile.as_str()));
                files.push(("replay.gtkw".to_string(), gtkw.as_str()));
                for (name, content) in files {
                    let path = crate::adapter::staged_path(dir, &name).map_err(|e| e.message)?;
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    std::fs::write(&path, content)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                }
                Ok(dir)
            });
            let run = staged
                .map_err(crate::adapter::verilator::replay::ReplayStop::from)
                .and_then(|dir| run_replay(dir, true));
            if let Ok(dir) = &dir
                && crate::adapter::env_var::read("MUNUNU_KEEP_VERILATOR_TMP").is_none()
            {
                // Best effort: the scratch copy is not part of the response.
                let _ = std::fs::remove_dir_all(dir);
            }
            ReplayResultView::from_run(
                bench.checks,
                report.replay_expected_assertion(p).as_ref(),
                run,
            )
        });
        if let Some(trace) = row.trace.as_mut() {
            trace.replay = Some(TraceReplay {
                testbench: Some(TestbenchView {
                    tb_cpp: bench.tb_cpp,
                    makefile: bench.makefile,
                    checks: bench.checks,
                    skipped: bench.skipped,
                }),
                gtkw: Some(gtkw),
                dir: None,
                result,
                not_generated: None,
            });
        }
    }
    Ok(())
}

/// The sources, lift options and verify options one `sv verify-auto` request describes — shared by
/// the run (`POST /api/v1/sv/verify-auto`) and the plan (`POST /api/v1/sv/plan`, roadmap J2), so a
/// plan is computed for exactly the run the same body would start.
type VerifyAutoInputs = (
    Vec<(String, String)>,
    crate::adapter::yosys::YosysOptions,
    crate::adapter::slang::verify_auto::VerifyAutoOptions,
);

fn sv_verify_auto_inputs(request: &SvVerifyAutoRequest) -> ApiResult<VerifyAutoInputs> {
    use crate::adapter::slang::verify_auto::VerifyAutoOptions;

    let lift = sv_lift_of(&request.lift)?;
    let mut sources: Vec<(String, String)> = vec![(lift.primary_name.clone(), lift.source.clone())];
    sources.extend(lift.additional_sources.iter().cloned());
    // The overrides are verify-auto's own option (they replace sources for the lift only, while
    // the SVA is extracted from the originals), so the yosys options carry the plain sources.
    let yopts = lift.yosys_options();
    // mununu#663 — absent / `"auto"` resolves the policy per property (per-target must for
    // Liveness/Mixed-class formulas); an explicit `"off"` switches that resolution off.
    let must_edge_auto = matches!(request.must_edge_inference.as_deref(), None | Some("auto"));
    let must_edge_inference = parse_must_edge(request.must_edge_inference.as_deref())?;
    let config_values = parse_config_values(&request.pins)?;
    // H.H — parse `"signal<=value"` (or `"signal=value"`) counter-bound entries;
    // both spellings mean the inclusive upper bound `signal <= value`.
    let counter_bounds = crate::adapter::slang::verify_auto::parse_counter_bounds(
        &request.counter_bounds,
    )
    .map_err(|message| ApiError::BadRequest {
        message,
        details: None,
    })?;
    check_verify_auto_engine(request.engine.as_deref())?;
    let (engine_symbolic, engine_exact, engine_portfolio) =
        crate::adapter::slang::verify_auto::engine_selection(request.engine.as_deref());
    let assume_mode = match request.assumes.as_deref() {
        None => crate::adapter::slang::verify_auto::AssumeMode::Precondition,
        Some(m) => crate::adapter::slang::verify_auto::AssumeMode::parse(m).ok_or_else(|| {
            ApiError::BadRequest {
                message: format!("unknown assumes mode '{m}'"),
                details: Some("expected \"precondition\", \"check\" or \"ignore\"".into()),
            }
        })?,
    };
    let (resets, gate_reset_switch_given) = parse_resets(&request.resets, request.gate_reset)?;
    let opts = VerifyAutoOptions {
        max_iterations: request.max_iterations.unwrap_or(16),
        must_edge_inference,
        must_edge_auto,
        resets,
        gate_reset_switch_given,
        auto_stub_flops: request.auto_stub_flops.unwrap_or(true),
        config_values,
        counter_bounds,
        predicate_hints: request.predicate.clone(),
        // The deployment's catalog (`server --config`); a request cannot name server-local files.
        templates: request.templates.clone(),
        templates_files: Vec::new(),
        localize: request.localize,
        // Engine selection (`"explicit"` | `"symbolic"` | `"exact-symbolic"` |
        // `"portfolio-sequential"` | `"portfolio-parallel"`). Unspecified ⇒ the
        // default `portfolio-sequential`. `engine_selection` is the single place the
        // string→options mapping + default live (mirrors the CLI value-enum default).
        symbolic_engine: engine_symbolic,
        exact_symbolic: engine_exact,
        portfolio: engine_portfolio,
        rescue_bottom_safety: request.rescue.unwrap_or(true),
        rescue_bottom_liveness: request.rescue.unwrap_or(true),
        rescue_bottom_recoverability: request.rescue.unwrap_or(true),
        // `verify-auto` verifies the design as-lifted; mutation is the `sv mutate` verb's job.
        mutation: None,
        // mununu#677 — read by nothing; the 0.5 surface no longer carries the switch.
        antecedent_shadow: true,
        // mununu#629 — per-request antecedent constant propagation (default on).
        antecedent_propagate: request.antecedent_propagate.unwrap_or(true),
        // mununu#656 — per-request inputs-in-the-state (default on).
        input_state: request.input_state.unwrap_or(true),
        lift_overrides: lift.lift_overrides.clone(),
        // PR C — planner-only fields: a single API run re-plans its own rows and truncates
        replan_defer: false,
        breadcrumb_append: false,
        skip_rows: std::collections::HashSet::new(),
        only_rows: None,
        // J3 — the breadcrumb's content, checked before any lift; a refusal is a 400 below.
        resume_from: request.resume_from.clone(),
        // mununu#933 — `verify_auto` computes it from these inputs before dispatch.
        run_fingerprint: None,
        assume_mode,
        faults: crate::adapter::btor2::fault::FaultPosture::parse(
            &request.faults,
            request.fault_model.as_deref(),
            request.fault_warmup.unwrap_or(10),
        )
        .map_err(|message| ApiError::BadRequest {
            message: format!("sv verify-auto: {message}"),
            details: None,
        })?,
    };

    Ok((sources, yopts, opts))
}

fn sv_verify_auto_handler_impl(
    request: SvVerifyAutoRequest,
) -> ApiResult<Json<SvVerifyAutoResponse>> {
    use crate::planner::verify_auto;

    let (sources, yopts, opts) = sv_verify_auto_inputs(&request)?;
    let outcome = verify_auto(&sources, &yopts, &opts);
    // A deployment that still asks for the removed usage ledger is told in the server log,
    // where the failed write used to be reported; never the client.
    if let Some(note) = crate::licence::retired_ledger_note() {
        tracing::warn!("{note}");
    }
    let report = outcome.map_err(|e| ApiError::BadRequest {
        message: format!("verify-auto: {}", e.message),
        details: None,
    })?;

    // mununu#536 — ONE conversion, shared with the CLI's `--json`. This used to be ~90 lines
    // of hand-written field mapping that had already drifted from the CLI's independent
    // `serde_json::json!` literal; see the `From` impl's doc comment for why there is now
    // exactly one.
    let mut response = SvVerifyAutoResponse::from(&report);
    if request.replay && !request.emit_testbench {
        return Err(ApiError::BadRequest {
            message:
                "replay needs emit_testbench: the replay runs the testbench the request asks for"
                    .to_string(),
            details: None,
        });
    }
    if request.emit_testbench {
        attach_testbenches(&request, &report, &mut response)?;
    }
    // mununu#537 — check the caller's claims, if they made any. A malformed verdict spelling is
    // a 400, never a silently dropped claim: a claim that does not run gates on nothing.
    if let Some(req_exp) = &request.expectations {
        let expectations = req_exp
            .to_expectations()
            .map_err(|message| ApiError::BadRequest {
                message,
                details: None,
            })?;
        if !expectations.is_empty() {
            let result = crate::adapter::slang::expectations::evaluate(&report, &expectations);
            response.expectations = Some((&result).into());
        }
    }
    Ok(Json(response))
}

/// Shared parameters for the CEGAR run/report logic, sourced identically
/// from [`Btor2CegarRequest`] (raw BTOR2) and [`SvCegarRequest`] (SV
/// lifted to BTOR2 first).
struct CegarRunParams<'a> {
    btor2_content: &'a str,
    formula: &'a str,
    predicates: &'a [PredicateSpecRequest],
    controllable_inputs: &'a [String],
    predicate_source: Option<&'a str>,
    max_iterations: Option<usize>,
    must_edge_inference: Option<&'a str>,
    may_edge_inference: Option<&'a str>,
    config_values: &'a [String],
    emit_ctxdsl: bool,
    engine: Option<&'a str>,
}

/// R-F5.4.2b — the `engine=symbolic` path: evaluate the property over the
/// predicate-cube abstraction via the R-F5 symbolic BDD relation (no
/// per-cube-pair SMT), single-shot at the given predicate set. Returns the same
/// [`Btor2CegarResponse`] shape as the explicit path (empty `iterations`,
/// `terminated_with = "symbolic-single-shot"`, the `{T,F,⊥}` verdict summary).
fn run_symbolic_cegar_response(
    params: &CegarRunParams<'_>,
    predicates: &[crate::adapter::btor2::kmts_lift::PredicateSpec],
    formula: &crate::mu_calculus::Formula,
) -> Result<Btor2CegarResponse, ApiError> {
    use crate::adapter::AdapterOptions;
    use crate::adapter::btor2::cegar::config_values_to_sidecar_json;
    use crate::adapter::btor2::symbolic_bitblast::MustSemantics;
    use crate::adapter::btor2::symbolic_engine::{SymbolicCegarTermination, symbolic_cegar_refine};

    // Build the same config-values synthetic sidecar the explicit path uses, so
    // any non-derived `compound_predicates` become cube dimensions (R-F5.5a).
    // The cegar request has no explicit sidecar field, so today this is
    // equality-only unless config-values embed a compound — parity with the
    // explicit API path.
    let sidecar_json = config_values_to_sidecar_json(params.config_values).map_err(|message| {
        ApiError::BadRequest {
            message,
            details: None,
        }
    })?;
    let options = AdapterOptions {
        sidecar_json,
        ..AdapterOptions::default()
    };
    // R-F5.5b — the symbolic CEGAR loop (WP refinement on ⊥; no per-cube-pair SMT).
    let max_iterations = params.max_iterations.unwrap_or(16);
    let result = symbolic_cegar_refine(
        params.btor2_content,
        predicates,
        &options,
        formula,
        MustSemantics::ForallExists,
        max_iterations,
    )
    .map_err(|e| ApiError::BadRequest {
        message: format!("symbolic cube engine: {}", e.message),
        details: None,
    })?;

    let iterations = result
        .iterations
        .iter()
        .map(|it| CegarIterationView {
            iteration: it.iteration,
            predicate_count: it.predicate_count,
            had_failure_subgame: it.bottom > 0,
            // The symbolic MVP does not track which predicate closed each ⊥.
            predicates_added: Vec::new(),
            game_position_evaluations: 0,
            cells: CegarVerdictSummary {
                true_cells: it.definite_true,
                false_cells: it.definite_false,
                unknown_cells: it.bottom,
                unlifted_cells: 0,
                violation_at_reset: None,
            },
        })
        .collect();
    let terminated_with = match result.terminated_with {
        SymbolicCegarTermination::Converged => "converged",
        SymbolicCegarTermination::BoundedIterationsReached => "bounded-iterations-reached",
        SymbolicCegarTermination::PredicateSourceExhausted => "predicate-source-exhausted",
        SymbolicCegarTermination::BudgetExpired => "budget-expired",
    }
    .to_string();
    let v = &result.final_verdicts;

    Ok(Btor2CegarResponse {
        lift_notes: Vec::new(),
        success: true,
        iterations,
        final_predicates: result
            .final_predicates
            .iter()
            .map(|p| PredicateView {
                name: p.name.clone(),
                register: p.register.clone(),
                value: p.value,
            })
            .collect(),
        terminated_with,
        cells: CegarVerdictSummary {
            true_cells: v.definite_true,
            false_cells: v.definite_false,
            unknown_cells: v.bottom,
            unlifted_cells: 0,
            violation_at_reset: None,
        },
        lazy_lift_pending: false,
        approximant_reuse_enabled: false,
        warnings: vec![
            "engine=symbolic: BDD relation + WP refinement, no per-cube-pair SMT; \
             simple + non-derived-compound predicates + bare []/<> fragment only"
                .to_string(),
        ],
        violating_cells: Vec::new(),
        undecided_cells: Vec::new(),
        trace: None,
        refinement_candidates: Vec::new(),
        ctxdsl: None,
    })
}

/// Run the predicate-abstraction refinement loop over a BTOR2 design and
/// build the JSON response. Shared by `btor2_cegar_handler` (BTOR2-direct)
/// and `sv_cegar_handler` (SV lifted to BTOR2 first) so the two surfaces
/// stay byte-for-byte in lockstep on the CEGAR semantics + report shape.
fn run_cegar_build_response(params: CegarRunParams<'_>) -> Result<Btor2CegarResponse, ApiError> {
    use crate::adapter::AdapterOptions;
    use crate::adapter::btor2::cegar::{
        CegarOptions, CegarTermination, LiftStrategy, PredicateSource, cegar_refine_loop,
        config_values_to_sidecar_json,
    };
    use crate::adapter::btor2::kmts_lift::{MayEdgeInference, PredicateSpec};
    use crate::mu_calculus::trit::TritSet;
    use crate::mu_calculus::{Environment, parser as mu_parser};

    let predicates: Vec<PredicateSpec> = params
        .predicates
        .iter()
        .map(|p| PredicateSpec {
            name: p.name.clone(),
            register: p.register.clone(),
            value: p.value,
        })
        .collect();

    let formula = mu_parser::parse(params.formula).map_err(|e| ApiError::BadRequest {
        message: format!("formula parse error: {e}"),
        details: None,
    })?;

    // R-F5.4.2b — the symbolic engine short-circuits the explicit lift + CEGAR
    // loop: build the may/must relation as BDDs directly (no per-cube-pair SMT)
    // and evaluate. Single-shot at the given predicate set; simple equality
    // predicates + the bare `[]`/`<>` fragment only.
    let symbolic = parse_choice(
        "engine",
        params.engine.map(str::to_ascii_lowercase).as_deref(),
        false,
        &[("explicit", false), ("symbolic", true)],
    )?;
    if symbolic {
        // mununu#865 — the single-shot symbolic path builds its relation from the predicates
        // alone; these explicit-lift options used to be accepted and ignored there.
        // A value equal to the default is accepted (mununu-ui sends every field on every run).
        let mut unread = Vec::new();
        if !params.controllable_inputs.is_empty() {
            unread.push("controllable");
        }
        if !matches!(params.predicate_source, None | Some("wp")) {
            unread.push("predicate_source");
        }
        if !matches!(
            params.must_edge_inference,
            None | Some("off") | Some("auto")
        ) {
            unread.push("must_edge_inference");
        }
        if !matches!(params.may_edge_inference, None | Some("off")) {
            unread.push("may_edge_inference");
        }
        if params.emit_ctxdsl {
            unread.push("emit_ctxdsl");
        }
        if !unread.is_empty() {
            return Err(ApiError::BadRequest {
                message: format!(
                    "engine `symbolic` does not apply {}; remove them or use `explicit` (mununu#865)",
                    unread.join(", ")
                ),
                details: None,
            });
        }
        return run_symbolic_cegar_response(&params, &predicates, &formula);
    }

    // Environment is sized to the cube space (2^|predicates|), matching the
    // CLI `btor2 cegar` bootstrap.
    let env = Environment::new(1usize << predicates.len());

    let craig = parse_choice(
        "predicate_source",
        params.predicate_source,
        false,
        &[("wp", false), ("craig", true)],
    )?;
    let predicate_source = if craig {
        PredicateSource::CraigInterpolation
    } else {
        PredicateSource::WeakestPrecondition
    };
    let must_edge_inference = parse_must_edge(params.must_edge_inference)?;
    // M.6 parity (2026-06-20) — the may-edge inference policy is now an API
    // field (was CLI-only). `smt-all-pairs` selects the sound all-pairs
    // may-relation, matching `--may-edge-inference`; default is Off.
    // mununu#867 — the default is the sound all-pairs relation, as on the CLI. `off` (sampling)
    // is an under-approximation of the may relation: it simulates one canonical representative
    // per cube and can miss a may-successor, so a definite HOLDS on a box property over it is
    // not sound (the A.4 warning says so when a client asks for it).
    let may_edge_inference = parse_choice(
        "may_edge_inference",
        params.may_edge_inference,
        MayEdgeInference::SmtAllPairs,
        &[
            ("off", MayEdgeInference::Off),
            ("smt-all-pairs", MayEdgeInference::SmtAllPairs),
        ],
    )?;

    let cegar_opts = CegarOptions {
        max_iterations: params.max_iterations.unwrap_or(16),
        predicate_source,
        max_cube_count: 1024,
        capture_approximants: false,
        enable_approximant_reuse: false,
        smart_uf_cap: true,
        lift_strategy: LiftStrategy::Eager,
        must_edge_inference,
        may_edge_inference,
        // CTXDSL Phase 2 — capture the final cube model only when the
        // request opts in via `emit_ctxdsl`.
        emit_ctxdsl: params.emit_ctxdsl,
    };

    // M.6 parity (2026-06-20) — config-values symbolic init is now an API
    // field (was CLI-only). The shared `config_values_to_sidecar_json` helper
    // gives the CLI and the API one parse for the `REG=v1,v2,...` format; the
    // synthetic sidecar threads through to the predicate-cube lift's
    // `config_values` (R-S8 init expansion — e.g. the M.4 boot_fsm_ns hazard).
    let sidecar_json = config_values_to_sidecar_json(params.config_values).map_err(|message| {
        ApiError::BadRequest {
            message,
            details: None,
        }
    })?;
    let adapter_options = AdapterOptions {
        controllable_inputs: params.controllable_inputs.to_vec(),
        sidecar_json,
        ..Default::default()
    };

    let trace = cegar_refine_loop(
        &formula,
        params.btor2_content,
        predicates,
        &env,
        &adapter_options,
        &cegar_opts,
    )
    .map_err(|e| ApiError::BadRequest {
        message: format!("CEGAR refine loop: {}", e.message),
        details: None,
    })?;

    // A4 — the same tally as the CLI: unlifted cells (unsatisfiable, or not reachable from
    // the initial cubes) are ⊥ by construction and counted on their own.
    let summarize = |v: &TritSet, unlifted: &[usize]| -> CegarVerdictSummary {
        let (true_cells, false_cells, unknown_cells, unlifted_cells) =
            crate::adapter::btor2::cegar::tally_cells(v, unlifted);
        CegarVerdictSummary {
            true_cells,
            false_cells,
            unknown_cells,
            unlifted_cells,
            violation_at_reset: None,
        }
    };
    let pred_view = |p: &PredicateSpec| PredicateView {
        name: p.name.clone(),
        register: p.register.clone(),
        value: p.value,
    };

    // Track I.1 — viewer-shape a witness cell (cube index + predicate valuation).
    // Cap matches the CLI so a large cube does not flood the response; the
    // `verdict.{false,unknown}_cells` counts carry the full totals.
    const WITNESS_CELL_CAP: usize = 8;
    let cell_view =
        |c: &crate::adapter::btor2::cegar::WitnessCell| crate::api::models::WitnessCellView {
            cube_index: c.cube_index,
            valuation: c.valuation.iter().cloned().collect(),
        };

    // CTXDSL Phase 2 (2026-06-22) — opt-in model + formula CTXDSL. When the
    // request set `emit_ctxdsl`, the loop captured the final refined cube
    // `Clts` into `trace.final_clts`; serialize it together with the checked
    // formula (the original request string). Absent ⇒ `None` ⇒ the `ctxdsl`
    // response field is omitted.
    let ctxdsl = if params.emit_ctxdsl {
        match &trace.final_clts {
            Some(clts) => Some(
                crate::adapter::clts_to_ir::clts_to_ctxdsl_with_formula(
                    clts,
                    "lifted_kmts",
                    "cegar_model",
                    "checked_property",
                    params.formula,
                )
                .map_err(|e| ApiError::BadRequest {
                    message: format!("emit ctxdsl: {}", e.message),
                    details: None,
                })?,
            ),
            None => None,
        }
    } else {
        None
    };

    let iterations = trace
        .iterations
        .iter()
        .map(|it| CegarIterationView {
            iteration: it.iteration,
            predicate_count: it.predicates_at_start.len(),
            had_failure_subgame: it.failure_subgame.is_some(),
            predicates_added: it.predicates_added.iter().map(&pred_view).collect(),
            game_position_evaluations: it.game_position_evaluations,
            cells: summarize(&it.verdict, &it.unlifted_cells),
        })
        .collect();

    Ok(Btor2CegarResponse {
        lift_notes: Vec::new(),
        success: true,
        iterations,
        final_predicates: trace.final_predicates.iter().map(&pred_view).collect(),
        terminated_with: match trace.terminated_with {
            CegarTermination::Converged => "converged",
            CegarTermination::BoundedIterationsReached => "bounded-iterations-reached",
            CegarTermination::PredicateSourceExhausted => "predicate-source-exhausted",
            // mununu#504 — a NEW wire value. Distinct from "bounded-iterations-reached": that
            // means the refinement cap was reached, this means the wall clock ran out. They
            // suggest different remedies (more rounds vs more time), so a consumer must be able
            // to tell them apart.
            CegarTermination::BudgetExpired => "budget-expired",
        }
        .to_string(),
        cells: {
            // mununu#1106 — the final tally carries its reset-state reading.
            let mut cells = summarize(&trace.final_verdict, &trace.unlifted_cells);
            cells.violation_at_reset =
                trace
                    .violation_at_reset()
                    .map(|v| crate::api::models::ViolationAtResetView {
                        established: v.is_established(),
                        detail: v.to_string(),
                    });
            cells
        },
        lazy_lift_pending: trace.lazy_lift_pending,
        approximant_reuse_enabled: trace.approximant_reuse_enabled,
        warnings: trace.warnings.iter().map(|w| w.message.clone()).collect(),
        // Track I.1 — surface which cube valuations falsify / can't be decided.
        violating_cells: trace
            .violating_cells(WITNESS_CELL_CAP)
            .iter()
            .map(&cell_view)
            .collect(),
        undecided_cells: trace
            .undecided_cells(WITNESS_CELL_CAP)
            .iter()
            .map(&cell_view)
            .collect(),
        // Track I.1 (trace slice) — the reachability countertrace for a
        // violated verdict (None when not violated at the initial cell).
        trace: trace.counterexample.as_ref().map(Trace::from_cegar),
        // Track I.1 (undecided-explanation) — registers the failure subgame
        // flagged as load-bearing for the remaining ⊥ cells (empty ⇒ omitted).
        refinement_candidates: trace.init_refinement_candidates.clone(),
        ctxdsl,
    })
}

/// Generate graph data for visualization
pub async fn context_graphs_handler(
    Json(request): Json<ContextGraphsRequest>,
) -> ApiResult<Json<ContextGraphsResponse>> {
    blocking(move || context_graphs_handler_impl(request)).await
}

fn context_graphs_handler_impl(
    request: ContextGraphsRequest,
) -> ApiResult<Json<ContextGraphsResponse>> {
    let handler_start = Instant::now();

    // Cache parse + realize.
    let sidecar_strs: Vec<&str> = request
        .sidecars
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    let (entry, cache_hit) =
        crate::api::cache::get_or_realize(&request.context.content, &sidecar_strs).map_err(
            |e| ApiError::BadRequest {
                message: format!("Failed to parse/realize context: {}", e),
                details: Some(e.clone()),
            },
        )?;
    let context_doc = entry.context_doc.as_ref();
    let sidecar_docs = entry.sidecar_docs.as_ref();
    let realized = entry.realized.as_ref();
    info!(
        realize_ms = handler_start.elapsed().as_millis() as u64,
        cache_hit, "graphs: parse+realize complete"
    );

    // Generate graphs
    let (mut graphs, context_summary) = generate_graphs(
        context_doc,
        sidecar_docs,
        realized,
        request.automaton.as_deref(),
        &request.graph_types,
    )
    .map_err(|e| ApiError::Internal {
        message: format!("Failed to generate graphs: {}", e),
        source: None,
    })?;

    // Synthesize declared controllers and add their graphs. Every declared controller gets a
    // row in `controllers` saying what synthesis answered and what the closed-loop check of
    // its controller found (mununu#1433 review, mununu#1471): a controller that is not drawn
    // is never dropped in silence, and one that failed its check is not drawn at all.
    let mut controllers = Vec::new();
    if request.include_controllers {
        let eval_options = EvaluationOptions::default();
        for rc in realized.controllers.values() {
            let controller_name = format!("{}_controller", rc.name);
            let mut status = ControllerGraphStatus {
                controller: rc.name.clone(),
                source: rc.source.clone(),
                formula: rc.formula.clone(),
                outcome: "unknown".to_owned(),
                detail: None,
                drawn: false,
                controller_withheld: false,
                controller_mode: None,
                controller_check: None,
                controller_modes_failed: Vec::new(),
                notes: Vec::new(),
            };
            let (Some(rf), Some(source_clts)) = (
                realized.formulas.get(&rc.formula),
                realized.context.clts(&rc.source),
            ) else {
                // A refused formula keeps its reason (mununu#1437).
                status.detail = Some(match realized.formula(&rc.formula) {
                    Err(refused) => refused.to_string(),
                    Ok(_) => format!(
                        "the controller names formula `{}` over automaton `{}`, and the realised \
                         context does not have both",
                        rc.formula, rc.source
                    ),
                });
                controllers.push(status);
                continue;
            };
            let env = realized.environment_for(&rc.source);
            let started = Instant::now();
            let syn = match realized.context.synthesise_controller_with_options(
                &rc.source,
                rf.objective_for_synthesis(),
                &env,
                ControllerSynthesisOptions {
                    evaluation: Some(&eval_options),
                    diagnostics: None,
                    minimize: request
                        .minimize_controllers
                        .unwrap_or(rc.options.minimize()),
                    extract_strategy: false,
                    mode: None,
                    // mununu#1412 — the declaration's own clause: the graph shows the
                    // controller the model declares.
                    may_disable_all: rc.options.may_disable_all().unwrap_or(false),
                    surface: crate::context::SynthesisSurface::Model,
                },
            ) {
                Ok(syn) => syn,
                Err(e) => {
                    status.detail = Some(format!("controller synthesis failed: {e}"));
                    controllers.push(status);
                    continue;
                }
            };
            info!(
                controller = %rc.name,
                synth_ms = started.elapsed().as_millis() as u64,
                "graphs: controller synthesis + closed-loop check"
            );
            status.outcome = syn.outcome().to_owned();
            status.detail = syn.not_decided.clone();
            status.controller_withheld = syn.withheld;
            status.controller_mode = syn.diagnostics.controller_mode.map(str::to_owned);
            status.controller_check = syn
                .diagnostics
                .controller_check
                .as_ref()
                .map(|check| check.name().to_owned());
            status.controller_modes_failed = syn
                .diagnostics
                .controller_modes_failed
                .iter()
                .map(|mode| (*mode).to_owned())
                .collect();
            status.notes = syn.diagnostics.notes.clone();
            if syn.realizable {
                match crate::api::graph::controller_to_graph_elements(
                    &syn.controller,
                    source_clts,
                    &controller_name,
                ) {
                    Ok(elements) => {
                        let metadata = crate::api::graph::calculate_graph_metadata_pub(
                            &elements,
                            &controller_name,
                        );
                        graphs.push(GraphData {
                            automaton: controller_name,
                            graph_type: GraphTypeResponse::Controller,
                            elements,
                            metadata,
                        });
                        status.drawn = true;
                    }
                    Err(e) => {
                        status.detail = Some(format!("the controller could not be drawn: {e}"));
                    }
                }
            }
            controllers.push(status);
        }
    }

    Ok(Json(ContextGraphsResponse {
        success: true,
        context: context_summary,
        graphs,
        controllers,
    }))
}

/// Verify context by evaluating μ-calculus formulas over automata
pub async fn context_verify_handler(
    Json(request): Json<ContextVerifyRequest>,
) -> ApiResult<Json<ContextVerifyResponse>> {
    // The op lives in `ops::context_verify` — one body for this route and the MCP tool
    // `context_eval`, so the two cannot drift; this transport runs it on the blocking pool (so the
    // `TimeoutLayer` can fire and a slow model does not hold a worker) and wraps it in the JSON body.
    blocking(move || crate::api::ops::context_verify(request))
        .await
        .map(Json)
}

/// Convert controller diagnostics to API format
fn convert_diagnostics(
    diagnostics: &crate::context::ControllerDiagnostics,
) -> SynthesisDiagnostics {
    SynthesisDiagnostics {
        messages: diagnostics.messages.clone(),
        violating_initials: diagnostics.violating_initials.clone(),
        counterexample: diagnostics
            .counterexample_trace
            .as_ref()
            .map(|p| Trace::from_states(p, &[], None)),
        counterstrategy_traces: diagnostics
            .counterstrategy_traces
            .iter()
            .map(|p| Trace::from_states(p, &[], None))
            .collect(),
        deadlock_traces: diagnostics
            .deadlock_traces
            .iter()
            .map(|p| Trace::from_states(p, &[], None))
            .collect(),
        minimization: diagnostics
            .minimization
            .as_ref()
            .map(|m| MinimizationReport {
                removed_states: m.removed_states,
                removed_transitions: m.removed_transitions,
                merged_states: m.merged_states.clone(),
            }),
        proof_obligations: diagnostics
            .proof_obligations
            .iter()
            .map(|po| ProofObligation {
                state: po.state.clone(),
                detail: po.detail.clone(),
            })
            .collect(),
        lasso_traces: diagnostics
            .lasso_traces
            .iter()
            .map(|lt| lt.to_trace())
            .collect(),
        may_disable_all: diagnostics.may_disable_all,
        all_controllable_disabled: diagnostics.all_controllable_disabled.clone(),
        closed_loop_deadlocks: diagnostics.closed_loop_deadlocks.clone(),
        controller_mode: diagnostics.controller_mode.map(str::to_owned),
        controller_check: diagnostics
            .controller_check
            .as_ref()
            .map(|check| check.name().to_owned()),
        controller_modes_failed: diagnostics
            .controller_modes_failed
            .iter()
            .map(|mode| (*mode).to_owned())
            .collect(),
    }
}

/// Serialize controller CLTS to ctxdsl format
/// mununu#1121 U2.10 — `writeln!` into a `String` cannot fail; if it ever does, that is ours.
fn dsl_write_failed(e: std::fmt::Error) -> ApiError {
    ApiError::Internal {
        message: crate::adapter::owner::mununu_defect(&format!(
            "Failed to write controller DSL: {e}"
        )),
        source: None,
    }
}

fn serialize_controller_to_ctxdsl(
    controller: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    automaton: &str,
    formula: &str,
    raw_formula: &str,
) -> ApiResult<String> {
    use std::fmt::Write;

    let mut output = String::new();

    // Collect all labels
    let mut ordered_labels: BTreeMap<usize, LabelId<DefaultLabelIdx>> = BTreeMap::new();
    for state in controller.states() {
        for transition in controller.outgoing(state) {
            for label_id in transition.labels() {
                ordered_labels.entry(label_id.index()).or_insert(*label_id);
            }
        }
    }

    // Generate label names
    let mut label_names = HashMap::new();
    let mut label_entries = Vec::new();
    let mut seen_label_idents = HashSet::new();
    for (index, label_id) in ordered_labels {
        let mut payload = controller
            .label_payload(label_id)
            .map(|values| values.to_vec())
            .unwrap_or_default();
        payload.sort();
        let base = if payload.is_empty() {
            format!("label_{index}")
        } else {
            payload.join("_")
        };
        let mut ident = sanitize_identifier(&base);
        if ident.is_empty() {
            ident = format!("label_{index}");
        }
        let original_ident = ident.clone();
        if !seen_label_idents.insert(ident.clone()) {
            let mut counter = 1usize;
            loop {
                let candidate = format!("{original_ident}_{counter}");
                if seen_label_idents.insert(candidate.clone()) {
                    ident = candidate;
                    break;
                }
                counter += 1;
            }
        }
        label_names.insert(label_id, ident.clone());
        label_entries.push((label_id, ident, payload));
    }

    // Generate state names
    let mut state_idents = Vec::with_capacity(controller.state_count());
    let mut raw_state_names = Vec::with_capacity(controller.state_count());
    let mut seen_state_idents = HashSet::new();
    for state in controller.states() {
        let idx = state.index();
        if state_idents.len() <= idx {
            state_idents.resize(idx + 1, String::new());
            raw_state_names.resize(idx + 1, String::new());
        }
        let raw = controller
            .state_name(state)
            .map(|name| name.to_owned())
            .unwrap_or_else(|| format!("state_{idx}"));
        let mut ident = sanitize_identifier(&raw);
        if ident.is_empty() {
            ident = format!("state_{idx}");
        }
        let original_ident = ident.clone();
        if !seen_state_idents.insert(ident.clone()) {
            let mut counter = 1usize;
            loop {
                let candidate = format!("{original_ident}_{counter}");
                if seen_state_idents.insert(candidate.clone()) {
                    ident = candidate;
                    break;
                }
                counter += 1;
            }
        }
        state_idents[idx] = ident;
        raw_state_names[idx] = raw;
    }

    // Generate context and automaton identifiers
    let context_ident = sanitize_identifier(&format!("{}_{}_controller", automaton, formula));
    let automaton_ident = format!("{context_ident}_automaton");

    // mununu#1470 — the labels the controller holds and never enables. They are listed in the
    // automaton's own `alphabet { }` block with the labels of its moves (the ruling of
    // 2026-12-31; before, on a state no move reaches): composed with the plant as written, the
    // controller then stops them, as the check assumed, and it classifies none of its labels,
    // so the plant's `controllable { }` block still says who decides each.
    let withheld: Vec<String> = controller
        .symbols_on_no_transition()
        .into_iter()
        .map(|symbol| sanitize_identifier(&symbol))
        .collect();

    // Write header comment
    writeln!(
        output,
        "// Synthesised controller derived from automaton '{}' and formula '{}'",
        automaton, formula
    )
    .map_err(dsl_write_failed)?;

    // Write context declaration
    writeln!(output, "context {context_ident} {{").map_err(dsl_write_failed)?;

    // Write alphabet
    if !label_entries.is_empty() || !withheld.is_empty() {
        writeln!(output, "    alphabet {{").map_err(dsl_write_failed)?;
        for (_, ident, payload) in &label_entries {
            if payload.is_empty() {
                writeln!(output, "        label {ident};").map_err(dsl_write_failed)?;
            } else {
                writeln!(
                    output,
                    "        label {ident}; // original symbols: {}",
                    payload.join(", ")
                )
                .map_err(dsl_write_failed)?;
            }
        }
        for symbol in &withheld {
            writeln!(
                output,
                "        label {symbol}; // never enabled by the controller"
            )
            .map_err(dsl_write_failed)?;
        }
        writeln!(output, "    }}").map_err(dsl_write_failed)?;
    }

    // Write automata section
    writeln!(output, "    automata {{").map_err(dsl_write_failed)?;
    writeln!(output, "        automaton {automaton_ident} {{").map_err(dsl_write_failed)?;
    let carried: Vec<String> = label_entries
        .iter()
        .filter(|(_, _, payload)| !payload.is_empty())
        .map(|(_, ident, _)| format!("label {ident};"))
        .chain(
            withheld
                .iter()
                .map(|symbol| format!("label {symbol}; // never enabled by the controller")),
        )
        .collect();
    if !carried.is_empty() {
        writeln!(
            output,
            "            alphabet {{ // the labels the controller takes part in; it classifies none"
        )
        .map_err(dsl_write_failed)?;
        for line in &carried {
            writeln!(output, "                {line}").map_err(dsl_write_failed)?;
        }
        writeln!(output, "            }}").map_err(dsl_write_failed)?;
    }

    // Write states
    writeln!(output, "            states {{").map_err(dsl_write_failed)?;
    for state in controller.states() {
        let idx = state.index();
        let name = &state_idents[idx];
        let raw = &raw_state_names[idx];
        let mut line = format!("                state {name}");
        if controller.initial_states().contains(&state) {
            line.push_str(" initial");
        }
        line.push(';');
        if raw != name {
            line.push_str(" // original: ");
            line.push_str(raw);
        }
        writeln!(output, "{line}").map_err(dsl_write_failed)?;
    }
    writeln!(output, "            }}").map_err(dsl_write_failed)?;

    // Write transitions
    writeln!(output, "            transitions {{").map_err(dsl_write_failed)?;
    for state in controller.states() {
        let source_name = &state_idents[state.index()];
        for transition in controller.outgoing(state) {
            let target_name = &state_idents[transition.target().index()];
            let mut clauses = Vec::new();
            for label_id in transition.labels() {
                if let Some(name) = label_names.get(label_id) {
                    clauses.push(format!("label {name}"));
                }
            }
            let labels_clause = if clauses.is_empty() {
                "epsilon".to_owned()
            } else {
                clauses.join(", ")
            };
            let mut line = format!(
                "                transition {source} -> {target} on {labels};",
                source = source_name,
                target = target_name,
                labels = labels_clause
            );
            if transition.is_controllable(controller) {
                line.push_str(" // controllable");
            } else {
                line.push_str(" // uncontrollable");
            }
            writeln!(output, "{line}").map_err(dsl_write_failed)?;
        }
    }
    writeln!(output, "            }}").map_err(dsl_write_failed)?;
    writeln!(output, "        }}").map_err(dsl_write_failed)?;
    writeln!(output, "    }}").map_err(dsl_write_failed)?;

    // Write mu_formulas section
    writeln!(output, "    mu_formulas {{").map_err(dsl_write_failed)?;
    writeln!(
        output,
        "        formula {} {{",
        sanitize_identifier(formula)
    )
    .map_err(dsl_write_failed)?;
    writeln!(output, "            over {automaton_ident};").map_err(dsl_write_failed)?;
    writeln!(output, "            body = {raw_formula};").map_err(dsl_write_failed)?;
    writeln!(output, "        }}").map_err(dsl_write_failed)?;
    writeln!(output, "    }}").map_err(dsl_write_failed)?;
    writeln!(output, "}}").map_err(dsl_write_failed)?;

    Ok(output)
}

// ============================================================================
// Extraction Endpoints
// ============================================================================

/// List available domain profiles for extraction.
pub async fn extraction_domains_handler()
-> ApiResult<Json<super::models::ExtractionDomainsResponse>> {
    use crate::adapter::extraction::ast_extract::domain;

    let profiles = domain::available_profiles()
        .into_iter()
        .filter_map(|name| {
            let profile = domain::get_profile(name)?;
            Some(super::models::DomainProfileInfo {
                name: name.to_string(),
                language: profile.language.to_string(),
                description: profile.description.to_string(),
            })
        })
        .collect();

    Ok(Json(super::models::ExtractionDomainsResponse { profiles }))
}

/// Phase B — scan source for concurrency idioms and return findings
/// the caller can use to seed a `composition.instances[]` block. Pure
/// pass-through to `concurrency_detect::detect_concurrency`.
#[cfg(feature = "ast-extract")]
pub async fn extraction_propose_composition_handler(
    Json(request): Json<super::models::ProposeCompositionRequest>,
) -> ApiResult<Json<super::models::ProposeCompositionResponse>> {
    blocking(move || extraction_propose_composition_handler_impl(request)).await
}

#[cfg(feature = "ast-extract")]
fn extraction_propose_composition_handler_impl(
    request: super::models::ProposeCompositionRequest,
) -> ApiResult<Json<super::models::ProposeCompositionResponse>> {
    use crate::adapter::extraction::ast_extract::{concurrency_detect, parser};

    let lang_name = request
        .language
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest {
            message: "missing required field `language`".to_string(),
            details: Some("supported values: typescript, python, rust".to_string()),
        })?;
    let lang =
        parser::SourceLanguage::from_name(lang_name).ok_or_else(|| ApiError::BadRequest {
            message: format!("unknown language: {lang_name}"),
            details: Some("supported values: typescript, python, rust".to_string()),
        })?;

    let parsed = parser::parse_source(&request.source, lang).map_err(|e| ApiError::BadRequest {
        message: format!("parse error: {e}"),
        details: None,
    })?;

    let findings = concurrency_detect::detect_concurrency(&parsed);
    Ok(Json(super::models::ProposeCompositionResponse { findings }))
}

/// Stub when ast-extract feature is not enabled. Mirrors the pattern used
/// for `extraction_extract_handler` so route registration in `server.rs`
/// can stay unconditional.
#[cfg(not(feature = "ast-extract"))]
pub async fn extraction_propose_composition_handler(
    Json(_request): Json<super::models::ProposeCompositionRequest>,
) -> ApiResult<Json<super::models::ProposeCompositionResponse>> {
    Err(ApiError::BadRequest {
        message: "AST extraction not available. Build with --features ast-extract".to_string(),
        details: None,
    })
}

/// List the supported composition modes consumed by `composition.type`
/// in the extract config / espec. Static — derived from the
/// `CompositionSemantics` enum's variants and their soundness notes.
pub async fn extraction_composition_modes_handler()
-> ApiResult<Json<super::models::CompositionModesResponse>> {
    let modes = vec![
        super::models::CompositionModeInfo {
            name: "synchronous",
            description: "Shared-alphabet labels fire jointly across instances; \
                          independent labels collapse into a single joint step.",
        },
        super::models::CompositionModeInfo {
            name: "asynchronous",
            description: "Shared-alphabet labels fire jointly; independent labels \
                          interleave in either order without fairness constraints. \
                          Sound for safety; unsound for liveness without explicit \
                          fairness assumptions.",
        },
    ];
    Ok(Json(super::models::CompositionModesResponse { modes }))
}

/// Extract a model from source code using the AST-based extraction pipeline.
///
/// Requires the `ast-extract` feature flag.
#[cfg(feature = "ast-extract")]
pub async fn extraction_extract_handler(
    Json(request): Json<super::models::ExtractionExtractRequest>,
) -> ApiResult<Json<super::models::ExtractionExtractResponse>> {
    blocking(move || extraction_extract_handler_impl(request)).await
}

#[cfg(feature = "ast-extract")]
fn extraction_extract_handler_impl(
    request: super::models::ExtractionExtractRequest,
) -> ApiResult<Json<super::models::ExtractionExtractResponse>> {
    let language = request.language.as_deref().unwrap_or("typescript");

    let spec = crate::adapter::extraction::ast_extract::extract_from_source(
        &request.config,
        &request.source,
        language,
    )
    .map_err(|e| ApiError::BadRequest {
        message: format!("Extraction failed: {e}"),
        details: None,
    })?;

    let automata: Vec<super::models::ExtractionAutomatonInfo> = spec
        .model_config
        .automata
        .iter()
        .map(|a| super::models::ExtractionAutomatonInfo {
            id: a.id.clone(),
            state_count: a.states.len(),
            transition_count: a.transitions.len(),
        })
        .collect();

    let espec_json = serde_json::to_string_pretty(&spec).map_err(|e| ApiError::Internal {
        message: format!("Failed to serialize extraction result: {e}"),
        source: None,
    })?;

    Ok(Json(super::models::ExtractionExtractResponse {
        success: true,
        espec: espec_json,
        warnings: vec![],
        automata,
    }))
}

/// Stub handler when ast-extract feature is not enabled.
#[cfg(not(feature = "ast-extract"))]
pub async fn extraction_extract_handler(
    Json(_request): Json<super::models::ExtractionExtractRequest>,
) -> ApiResult<Json<super::models::ExtractionExtractResponse>> {
    Err(ApiError::BadRequest {
        message: "AST extraction not available. Build with --features ast-extract".to_string(),
        details: None,
    })
}

/// Validate an extraction spec against source code.
pub async fn extraction_validate_handler(
    Json(request): Json<ExtractionValidateRequest>,
) -> ApiResult<Json<ExtractionValidateResponse>> {
    blocking(move || extraction_validate_handler_impl(request)).await
}

fn extraction_validate_handler_impl(
    request: ExtractionValidateRequest,
) -> ApiResult<Json<ExtractionValidateResponse>> {
    use crate::adapter::extraction::validate;

    let report =
        validate::validate_spec_content(&request.spec, &request.source, request.drift_window)
            .map_err(|e| ApiError::BadRequest {
                message: format!("Validation failed: {e}"),
                details: None,
            })?;

    let anchors: Vec<AnchorResultApi> = report
        .anchors
        .iter()
        .map(|a| match a {
            validate::AnchorResult::Exact {
                spec_id,
                section,
                line,
                ..
            } => AnchorResultApi {
                id: spec_id.clone(),
                section: section.clone(),
                status: "exact".to_string(),
                line: Some(*line),
                found_line: Some(*line),
                message: None,
            },
            validate::AnchorResult::Drifted {
                spec_id,
                section,
                expected_line,
                found_line,
                ..
            } => AnchorResultApi {
                id: spec_id.clone(),
                section: section.clone(),
                status: "drifted".to_string(),
                line: Some(*expected_line),
                found_line: Some(*found_line),
                message: Some(format!(
                    "Drifted from line {} to {}",
                    expected_line, found_line
                )),
            },
            validate::AnchorResult::Mismatch {
                spec_id,
                section,
                expected_line,
                expected_pattern,
                actual_at_line,
            } => AnchorResultApi {
                id: spec_id.clone(),
                section: section.clone(),
                status: "mismatch".to_string(),
                line: Some(*expected_line),
                found_line: None,
                message: Some(format!(
                    "Expected '{}', found '{}'",
                    expected_pattern, actual_at_line
                )),
            },
            validate::AnchorResult::Error {
                spec_id,
                section,
                message,
            } => AnchorResultApi {
                id: spec_id.clone(),
                section: section.clone(),
                status: "error".to_string(),
                line: None,
                found_line: None,
                message: Some(message.clone()),
            },
        })
        .collect();

    let uncovered: Vec<UncoveredAccessApi> = report
        .uncovered
        .iter()
        .map(|u| UncoveredAccessApi {
            line: u.line,
            field: u.field.clone(),
            content: u.content.clone(),
        })
        .collect();

    Ok(Json(ExtractionValidateResponse {
        success: true,
        summary: ValidationSummaryApi {
            total: report.summary.total,
            exact: report.summary.exact,
            drifted: report.summary.drifted,
            mismatch: report.summary.mismatch,
            error: report.summary.error,
            uncovered_accesses: report.summary.uncovered_accesses,
        },
        anchors,
        uncovered,
        commit_match: report.commit_match,
    }))
}

/// List predicate names per automaton in a context.
pub async fn context_predicates_handler(
    Json(request): Json<ContextPredicatesRequest>,
) -> ApiResult<Json<ContextPredicatesResponse>> {
    blocking(move || context_predicates_handler_impl(request)).await
}

fn context_predicates_handler_impl(
    request: ContextPredicatesRequest,
) -> ApiResult<Json<ContextPredicatesResponse>> {
    let instant = Instant::now();

    // Cache parse + realize.
    let sidecar_strs: Vec<&str> = request
        .sidecars
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    let (entry, cache_hit) =
        crate::api::cache::get_or_realize(&request.context.content, &sidecar_strs).map_err(
            |e| ApiError::BadRequest {
                message: format!("Context parse/realize error: {e}"),
                details: None,
            },
        )?;
    let realized = entry.realized.as_ref();

    info!(
        elapsed_ms = instant.elapsed().as_millis() as u64,
        cache_hit, "predicates: realized"
    );

    let mut predicates: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();

    for aut_name in realized.context.clts_names() {
        if let Some(ref filter) = request.automaton
            && &aut_name != filter
        {
            continue;
        }
        let preds: Vec<String> = realized
            .predicate_names(&aut_name)
            .map(|set| {
                let mut v: Vec<String> = set.iter().map(|s| s.to_string()).collect();
                v.sort();
                v
            })
            .unwrap_or_default();
        predicates.insert(aut_name, preds);
    }

    Ok(Json(ContextPredicatesResponse {
        success: true,
        predicates,
    }))
}

// ---------------------------------------------------------------------------
// Template resolution helper for API handlers
// ---------------------------------------------------------------------------

/// Validate an assume/guarantee contract set's discharge graph.
///
/// Mirrors the `mununu contract validate` CLI subcommand. Accepts a
/// `ContractSet` JSON body, runs the §3.x SCC analysis, returns the
/// verdict.
pub async fn contract_validate_handler(
    Json(set): Json<crate::contract::ContractSet>,
) -> ApiResult<Json<crate::contract::discharge::DischargeVerdict>> {
    blocking(move || contract_validate_handler_impl(set)).await
}

fn contract_validate_handler_impl(
    set: crate::contract::ContractSet,
) -> ApiResult<Json<crate::contract::discharge::DischargeVerdict>> {
    let verdict = crate::contract::discharge::validate(&set);
    Ok(Json(verdict))
}

/// Request body for `POST /api/v1/contract/discover`.
#[derive(Debug, serde::Deserialize)]
pub struct ContractDiscoverRequest {
    pub interface: crate::contract::discover::BlackBoxInterface,
    #[serde(default)]
    pub force_controllable: Vec<String>,
    #[serde(default)]
    pub force_uncontrollable: Vec<String>,
    #[serde(default)]
    pub emit_fairness_gap: bool,
    /// Optional contract corpus root used to resolve
    /// `@mununu_interface contract://` URIs on the interface. Mirrors
    /// the CLI's `--corpus` flag for three-surface parity.
    #[serde(default)]
    pub corpus: Option<std::path::PathBuf>,
}

/// Run phase-1 contract discovery on a black-box interface description.
/// Mirrors `mununu contract discover`. The structured `tracing::warn!`
/// diagnostics still fire on the server side; the response carries the
/// full `Phase1Output` (labels + gap markers + corpus resolutions) for
/// the UI to render.
pub async fn contract_discover_handler(
    Json(request): Json<ContractDiscoverRequest>,
) -> ApiResult<Json<crate::contract::discover::Phase1Output>> {
    blocking(move || contract_discover_handler_impl(request)).await
}

fn contract_discover_handler_impl(
    request: ContractDiscoverRequest,
) -> ApiResult<Json<crate::contract::discover::Phase1Output>> {
    use crate::contract::discover::{DiscoverOptions, discover_phase1};
    use crate::corpus::Corpus;

    let force_c: Vec<&str> = request
        .force_controllable
        .iter()
        .map(|s| s.as_str())
        .collect();
    let force_u: Vec<&str> = request
        .force_uncontrollable
        .iter()
        .map(|s| s.as_str())
        .collect();
    let corpus = match &request.corpus {
        Some(root) => Some(Corpus::load(root).map_err(|e| ApiError::BadRequest {
            message: format!("failed to load corpus at {}: {e}", root.display()),
            details: None,
        })?),
        None => None,
    };
    let opts = DiscoverOptions {
        force_controllable: &force_c,
        force_uncontrollable: &force_u,
        emit_fairness_gap: request.emit_fairness_gap,
        corpus: corpus.as_ref(),
    };
    let output = discover_phase1(&request.interface, &opts);
    output.gaps.emit_diagnostics();
    Ok(Json(output))
}

/// Request body for `POST /api/v1/contract/query`.
#[derive(Debug, serde::Deserialize)]
pub struct ContractQueryRequest {
    /// `<domain>/<name>` identifier, e.g. `"rtl_protocol/axi4_slave"`.
    pub id: String,
    /// Filesystem path of the corpus root the server should load.
    pub corpus: std::path::PathBuf,
    /// Parameters to match against. Each value is a JSON value
    /// (number, string, bool, etc.).
    #[serde(default)]
    pub parameters: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Response from `POST /api/v1/contract/query`. The body carries the
/// ranked candidate list directly.
#[derive(Debug, serde::Serialize)]
pub struct ContractQueryResponse {
    pub candidates: Vec<crate::corpus::ContractEntry>,
}

/// Query the contract corpus (Document D task D2).
///
/// Loads the corpus rooted at `request.corpus`, runs the
/// `(domain, name, parameters)` query, and returns the ranked
/// candidate list.
pub async fn contract_query_handler(
    Json(request): Json<ContractQueryRequest>,
) -> ApiResult<Json<ContractQueryResponse>> {
    blocking(move || contract_query_handler_impl(request)).await
}

fn contract_query_handler_impl(
    request: ContractQueryRequest,
) -> ApiResult<Json<ContractQueryResponse>> {
    let (domain, name) = match request.id.split_once('/') {
        Some((d, n)) if !d.is_empty() && !n.is_empty() => (d.to_string(), n.to_string()),
        _ => {
            return Err(ApiError::BadRequest {
                message: format!(
                    "expected `<domain>/<name>`, got '{}' — example: rtl_protocol/axi4_slave",
                    request.id
                ),
                details: None,
            });
        }
    };

    let corpus = if request.corpus.exists() {
        crate::corpus::Corpus::load(&request.corpus).map_err(|e| ApiError::BadRequest {
            message: format!(
                "failed to load corpus from {}: {e}",
                request.corpus.display()
            ),
            details: None,
        })?
    } else {
        crate::corpus::Corpus::empty()
    };

    let candidates: Vec<crate::corpus::ContractEntry> = corpus
        .query(&domain, &name, &request.parameters)
        .into_iter()
        .cloned()
        .collect();

    Ok(Json(ContractQueryResponse { candidates }))
}

/// Request body for `POST /api/v1/contract/review`.
#[derive(Debug, serde::Deserialize)]
pub struct ContractReviewRequest {
    pub interface: crate::contract::discover::BlackBoxInterface,
    #[serde(default)]
    pub force_controllable: Vec<String>,
    #[serde(default)]
    pub force_uncontrollable: Vec<String>,
    #[serde(default)]
    pub emit_fairness_gap: bool,
    /// Optional contract corpus root used to resolve
    /// `@mununu_interface contract://` URIs into reference proposals.
    #[serde(default)]
    pub corpus: Option<std::path::PathBuf>,
}

/// HITL stage-4 review surface — Document A §A7 / Document D §D.8.
///
/// Wraps phase-2 discovery and adds a flat list of proposed clauses
/// extracted from `@mununu_assume` / `@mununu_guarantee` annotations
/// and resolved corpus references. The approve/edit/reject UX lives in
/// the CLI / UI surfaces.
pub async fn contract_review_handler(
    Json(request): Json<ContractReviewRequest>,
) -> ApiResult<Json<crate::contract::review::ReviewPackage>> {
    blocking(move || contract_review_handler_impl(request)).await
}

fn contract_review_handler_impl(
    request: ContractReviewRequest,
) -> ApiResult<Json<crate::contract::review::ReviewPackage>> {
    use crate::contract::discover::DiscoverOptions;
    use crate::contract::review::build_review_package;
    use crate::corpus::Corpus;

    let force_c: Vec<&str> = request
        .force_controllable
        .iter()
        .map(|s| s.as_str())
        .collect();
    let force_u: Vec<&str> = request
        .force_uncontrollable
        .iter()
        .map(|s| s.as_str())
        .collect();
    let corpus = match &request.corpus {
        Some(root) => Some(Corpus::load(root).map_err(|e| ApiError::BadRequest {
            message: format!("failed to load corpus at {}: {e}", root.display()),
            details: None,
        })?),
        None => None,
    };
    let opts = DiscoverOptions {
        force_controllable: &force_c,
        force_uncontrollable: &force_u,
        emit_fairness_gap: request.emit_fairness_gap,
        corpus: corpus.as_ref(),
    };
    let pkg = build_review_package(&request.interface, &opts);
    pkg.phase1.gaps.emit_diagnostics();
    Ok(Json(pkg))
}

// ============================================================================
// Codesign verify (Document C task C4)
// ============================================================================

/// Request body for `POST /api/v1/codesign/verify`.
#[derive(Debug, serde::Deserialize)]
pub struct CodesignVerifyRequest {
    /// Register-map sidecar contents as a parsed `RegisterMap` value.
    /// HTTP callers should JSON-encode the same shape that the CLI
    /// loads from `register_map.json` on disk.
    pub register_map: crate::codesign::register_map::RegisterMap,
    /// Firmware CTXDSL document text.
    pub firmware_ctxdsl: String,
    /// Formula name to evaluate.
    pub formula: String,
    /// Composition / automaton name to evaluate over. Defaults to the
    /// codesign composition emitted by the splicer
    /// (`<PERIPHERAL>System`).
    #[serde(default)]
    pub automaton: Option<String>,
    /// Optional override for the peripheral automaton name.
    #[serde(default)]
    pub peripheral_automaton: Option<String>,
    /// Optional override for the composition name.
    #[serde(default)]
    pub composition_name: Option<String>,
}

/// Response body for `POST /api/v1/codesign/verify`.
#[derive(Debug, serde::Serialize)]
pub struct CodesignVerifyResponse {
    /// The verdict envelope: `holds` iff every initial state satisfies the formula.
    pub outcome: String,
    /// Total number of states in the composed automaton/composition.
    pub total_states: usize,
    /// Number of states satisfying the formula.
    pub satisfying_states: usize,
    /// Initial state names.
    pub initial_states: Vec<String>,
    /// Subset of `initial_states` that satisfy the formula.
    pub initial_satisfying: Vec<String>,
    /// Composition shape used for evaluation.
    pub composition: CodesignCompositionInfo,
    /// The composed CTXDSL the verifier ran against — useful for the
    /// UI to render alongside the verdict.
    pub composed_ctxdsl: String,
}

/// Composition-shape report for the response.
#[derive(Debug, serde::Serialize)]
pub struct CodesignCompositionInfo {
    pub peripheral_automaton: String,
    pub composition_name: String,
    pub firmware_members: Vec<String>,
    pub automaton: String,
}

/// HW/SW codesign verification handler — Document C task C4.
///
/// Reads a register-map sidecar + firmware CTXDSL, splices the
/// coupling fragment into the firmware document, realises the
/// composed context, and evaluates the named formula. Returns the
/// verdict plus the composed CTXDSL so the UI can render both.
pub async fn codesign_verify_handler(
    Json(request): Json<CodesignVerifyRequest>,
) -> ApiResult<Json<CodesignVerifyResponse>> {
    blocking(move || codesign_verify_handler_impl(request)).await
}

fn codesign_verify_handler_impl(
    request: CodesignVerifyRequest,
) -> ApiResult<Json<CodesignVerifyResponse>> {
    use crate::codesign::compose::{ComposeOptions, compose_codesign_ctxdsl};
    use crate::context_dsl::{parse, realize_context};

    let opts = ComposeOptions {
        peripheral_automaton: request.peripheral_automaton.as_deref(),
        composition_name: request.composition_name.as_deref(),
        firmware_members_override: None,
    };
    let composed = compose_codesign_ctxdsl(&request.register_map, &request.firmware_ctxdsl, &opts)
        .map_err(|e| ApiError::BadRequest {
            message: format!("codesign compose failed: {e}"),
            details: None,
        })?;

    let context_doc = parse(&composed.ctxdsl).map_err(|e| ApiError::Internal {
        message: format!("composed CTXDSL failed to parse: {e}"),
        source: None,
    })?;
    let realized = realize_context(&context_doc, &[]).map_err(|e| ApiError::Internal {
        message: format!("composed CTXDSL failed to realise: {e}"),
        source: None,
    })?;

    let formula = realized
        .formula(&request.formula)
        .map_err(refused_formula)?
        .ok_or_else(|| ApiError::BadRequest {
            message: format!("unknown formula '{}' in composed context", request.formula),
            details: Some(known_formulas(&realized, &request.formula)),
        })?;

    let automaton_name = request
        .automaton
        .clone()
        .unwrap_or_else(|| composed.composition_name.clone());
    let clts = realized
        .context
        .clts(&automaton_name)
        .ok_or_else(|| ApiError::BadRequest {
            message: format!(
                "unknown automaton/composition '{automaton_name}' in composed context — expected one of: {}",
                realized.context.clts_names().join(", ")
            ),
            details: None,
        })?;

    let env = realized.environment_for(&automaton_name);
    let options = crate::mu_calculus::EvaluationOptions::default();
    let result = crate::mu_calculus::evaluate_with_options(&formula.formula, clts, &env, &options)
        .map_err(|e| ApiError::Internal {
            message: format!("μ-calculus evaluation failed: {e}"),
            source: None,
        })?;

    let total_states = clts.state_count();
    let satisfying_states = (0..total_states)
        .filter(|i| result.get(*i).map(|b| *b).unwrap_or(false))
        .count();
    let initial_states: Vec<String> = clts
        .initial_states()
        .iter()
        .filter_map(|sid| clts.state_name(*sid).map(str::to_string))
        .collect();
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
    let satisfied = !initial_states.is_empty() && initial_satisfying.len() == initial_states.len();

    Ok(Json(CodesignVerifyResponse {
        outcome: realizable_outcome(satisfied).to_string(),
        total_states,
        satisfying_states,
        initial_states,
        initial_satisfying,
        composition: CodesignCompositionInfo {
            peripheral_automaton: composed.peripheral_automaton,
            composition_name: composed.composition_name,
            firmware_members: composed.firmware_members,
            automaton: automaton_name,
        },
        composed_ctxdsl: composed.ctxdsl,
    }))
}

// ============================================================================
// Verify project (general N-source verification framework, A2.5)
// ============================================================================

/// Request body for `POST /api/v1/verify`.
///
/// HTTP variant accepts either a pre-parsed `config` JSON object or
/// raw `config_toml` text — the latter is what the UI sends after a
/// user drops a verify.toml file. Source files are read from disk
/// relative to `base_dir`. Inline-content sources (uploading the
/// whole project archive in the request body) remain a future
/// extension.
#[derive(Debug, serde::Deserialize)]
pub struct VerifyProjectRequest {
    /// Pre-parsed `verify.toml` payload. Mutually exclusive with
    /// `config_toml`.
    #[serde(default)]
    pub config: Option<crate::verify::config::VerifyConfig>,
    /// Raw verify.toml text. Parsed via
    /// [`crate::verify::config::VerifyConfig::from_toml`]. Mutually
    /// exclusive with `config`.
    #[serde(default)]
    pub config_toml: Option<String>,
    /// Directory the source paths in the config resolve against.
    /// Required — the server has no implicit "client working
    /// directory" the way the CLI does.
    pub base_dir: String,
    /// R4W-3 (R.4 clustered-COI) — Jaccard similarity floor for the
    /// clustered cone-of-influence comparison the BTOR2 (`sv-yosys`)
    /// route reports on each source's `partition_summary.cluster_coi`.
    /// Overrides any `cluster_similarity_floor` in the supplied config /
    /// config_toml. `None` (default) → the recommended `0.5`. The
    /// comparison itself rides the response's `VerifyReport` (no extra
    /// response field needed).
    #[serde(default)]
    pub cluster_similarity_floor: Option<f64>,
    /// mununu#594 — the counterexample witness's step cap. Overrides any
    /// `counterexample_max_steps` in the supplied config / config_toml;
    /// `None` → 20. The cap used rides the response's
    /// `VerifyReport::counterexample_max_steps`.
    #[serde(default)]
    pub counterexample_max_steps: Option<usize>,
}

/// HTTP handler for the general verify pipeline. Mirrors
/// `mununu verify` (CLI). Returns the structured
/// [`crate::verify::report::VerifyReport`] on success.
///
/// All structural errors (config validation, adapter dispatch
/// failures, parse + realize failures, evaluation failures) come back
/// as 400 Bad Request with the error message.
pub async fn verify_project_handler(
    Json(request): Json<VerifyProjectRequest>,
) -> ApiResult<Json<crate::verify::report::VerifyReport>> {
    blocking(move || verify_project_handler_impl(request)).await
}

fn verify_project_handler_impl(
    request: VerifyProjectRequest,
) -> ApiResult<Json<crate::verify::report::VerifyReport>> {
    let mut config = match (request.config, request.config_toml) {
        (Some(c), None) => c,
        (None, Some(toml_text)) => crate::verify::config::VerifyConfig::from_toml(&toml_text)
            .map_err(|e| ApiError::BadRequest {
                message: format!("failed to parse config_toml: {e}"),
                details: None,
            })?,
        (Some(_), Some(_)) => {
            return Err(ApiError::BadRequest {
                message: "supply exactly one of `config` or `config_toml`, not both".to_string(),
                details: None,
            });
        }
        (None, None) => {
            return Err(ApiError::BadRequest {
                message: "missing `config` or `config_toml` in request body".to_string(),
                details: None,
            });
        }
    };
    // R4W-3 — the request floor overrides any value in the config /
    // config_toml; absent leaves the manifest value (or its None
    // default → 0.5 at the bit-blast layer) in place.
    if request.cluster_similarity_floor.is_some() {
        config.cluster_similarity_floor = request.cluster_similarity_floor;
    }
    // mununu#594 — likewise for the counterexample step cap.
    if request.counterexample_max_steps.is_some() {
        config.counterexample_max_steps = request.counterexample_max_steps;
    }
    // mununu#935 — `base_dir` and every file path INSIDE the config are confined: the
    // orchestrator joins config paths onto `base_dir`, and an absolute one passes through the join.
    let root = file_root()?;
    let base_dir = confine_under(root.as_deref(), "base_dir", &request.base_dir)?;
    confine_config_paths(&mut config, root.as_deref(), &base_dir)?;
    // mununu#994 — and what the C sources' CONTENT names: an `#include` that could leave the root.
    confine_c_includes_under(root.as_deref(), &config, &base_dir)?;
    crate::verify::verify_project(&config, &base_dir)
        .map(Json)
        .map_err(|e| ApiError::BadRequest {
            message: e.to_string(),
            details: None,
        })
}

/// mununu#935 — a server-side path an API request names, confined to the deployment's
/// `[server] file_root` when one is set: the path (relative paths resolve against the root) must
/// exist and canonicalise to a location under the canonical root, so neither `..` nor a symlink
/// can leave it. Without a `file_root` the path is taken as given, as a developer's local server
/// always has.
pub(crate) fn confine_request_path(field: &str, raw: &str) -> Result<std::path::PathBuf, ApiError> {
    let root = file_root().map_err(|e| match e {
        ApiError::BadRequest { message, details } => ApiError::BadRequest {
            message: format!("`{field}`: {message}"),
            details,
        },
        other => other,
    })?;
    confine_under(root.as_deref(), field, raw)
}

/// The deployment's `[server] file_root`, `None` when unset.
fn file_root() -> Result<Option<std::path::PathBuf>, ApiError> {
    crate::deployment::current()
        .map(|cfg| cfg.file_root)
        .map_err(|e| ApiError::BadRequest {
            message: format!("the deployment configuration does not load: {e}"),
            details: None,
        })
}

/// mununu#935 — confine every server-side path a verify config names
/// ([`crate::verify::config::VerifyConfig::try_map_paths`]) to `root`, resolving a relative one
/// against the (already confined, canonical) `base_dir` the orchestrator will join it onto. Each
/// is rewritten to its canonical form — relative to `base_dir` when it lies under it, so the
/// report names files as the config did, absolute otherwise — so neither `..`, a symlink nor an
/// absolute path reaches a read outside the root. A config that names an executable
/// (`options.clang`) is refused under a root. Without a root nothing changes.
pub(crate) fn confine_config_paths(
    config: &mut crate::verify::config::VerifyConfig,
    root: Option<&std::path::Path>,
    base_dir: &std::path::Path,
) -> Result<(), ApiError> {
    if root.is_none() {
        return Ok(());
    }
    let exec = config.executable_options();
    if !exec.is_empty() {
        return Err(ApiError::BadRequest {
            message: format!(
                "{} names an executable for the server to run; a server with a file_root does not \
                 take one from a request (configure the tool on the server instead)",
                exec.join(", ")
            ),
            details: None,
        });
    }
    config.try_map_paths(|field, p| {
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            base_dir.join(p)
        };
        let raw = joined.to_string_lossy();
        let real = confine_under(root, field, &raw)?;
        Ok(match real.strip_prefix(base_dir) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_path_buf(),
            _ => real,
        })
    })
}

/// mununu#994 (the C half) — under a `[server] file_root`, every `#include` of the config's
/// `c-codesign` sources, and of the headers they reach under the root, must be a quoted or angled
/// relative path of plain components; anything else is a 400 naming each directive by file and
/// line. #935 / [`confine_config_paths`] confine the paths the config NAMES (so `files` and
/// `include_paths` are under the root when this runs); this is the half the files' content
/// names. Without a root nothing changes.
pub(crate) fn confine_c_includes_under(
    root: Option<&std::path::Path>,
    config: &crate::verify::config::VerifyConfig,
    base_dir: &std::path::Path,
) -> Result<(), ApiError> {
    let Some(root) = root else {
        return Ok(());
    };
    let onto_base = |p: &std::path::Path| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base_dir.join(p)
        }
    };
    let refused: Vec<String> = config
        .sources
        .iter()
        .filter(|s| s.adapter == "c-codesign")
        .flat_map(|s| {
            let files: Vec<std::path::PathBuf> = s.files.iter().map(|p| onto_base(p)).collect();
            let include_dirs: Vec<std::path::PathBuf> = s
                .options
                .get("include_paths")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .map(|p| onto_base(std::path::Path::new(p)))
                        .collect()
                })
                .unwrap_or_default();
            crate::codesign::include_scan::unconfined_c_includes_in_tree(
                &files,
                &include_dirs,
                root,
            )
        })
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(ApiError::BadRequest {
        message: format!(
            "a server with a file_root compiles a `c-codesign` source only when every `#include` \
             it reaches is a quoted or angled relative path of plain components (no leading `/`, \
             no `..`, no macro-built target); refused: {}",
            refused.join("; ")
        ),
        details: None,
    })
}

/// [`confine_request_path`] with the root passed in (the testable seam).
pub(crate) fn confine_under(
    root: Option<&std::path::Path>,
    field: &str,
    raw: &str,
) -> Result<std::path::PathBuf, ApiError> {
    let Some(root) = root else {
        return Ok(std::path::PathBuf::from(raw));
    };
    let bad = |message: String| ApiError::BadRequest {
        message,
        details: None,
    };
    use crate::deployment::{Escape, canonical_root, resolve_under};
    let root = canonical_root(root).map_err(|e| {
        bad(format!(
            "`{field}`: the server's file_root {} is unusable ({e})",
            root.display()
        ))
    })?;
    let p = std::path::Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    };
    resolve_under(&root, &joined).map_err(|escape| match escape {
        Escape::Unresolvable(e) => bad(format!("`{field}` `{raw}`: {e}")),
        Escape::Outside => bad(format!(
            "`{field}` `{raw}` is outside the server's file_root ({}); paths a request names must \
             lie under it",
            root.display()
        )),
    })
}

// ============================================================================
// Memory-check (B2b)
// ============================================================================

/// Request body for `POST /api/v1/memory/check`.
///
/// Mirrors [`VerifyProjectRequest`] in shape — either `config` or
/// `config_toml`, never both. The analysis is pure (it inspects only
/// the parsed config), so no `base_dir` is required.
#[derive(Debug, serde::Deserialize)]
pub struct MemoryCheckRequest {
    /// Pre-parsed `verify.toml` payload. Mutually exclusive with
    /// `config_toml`.
    #[serde(default)]
    pub config: Option<crate::verify::config::VerifyConfig>,
    /// Raw verify.toml text. Parsed via
    /// [`crate::verify::config::VerifyConfig::from_toml`]. Mutually
    /// exclusive with `config`.
    #[serde(default)]
    pub config_toml: Option<String>,
}

/// HTTP handler for `mununu memory check`. Returns the structured
/// [`crate::verify::memory_check::MemoryCheckReport`].
///
/// The handler is advisory — warnings appear in the response body
/// but never surface as 4xx. Callers (UI / CI) decide whether to
/// treat warnings as a gate.
pub async fn memory_check_handler(
    Json(request): Json<MemoryCheckRequest>,
) -> ApiResult<Json<crate::verify::memory_check::MemoryCheckReport>> {
    blocking(move || memory_check_handler_impl(request)).await
}

fn memory_check_handler_impl(
    request: MemoryCheckRequest,
) -> ApiResult<Json<crate::verify::memory_check::MemoryCheckReport>> {
    let config = match (request.config, request.config_toml) {
        (Some(c), None) => c,
        (None, Some(toml_text)) => crate::verify::config::VerifyConfig::from_toml(&toml_text)
            .map_err(|e| ApiError::BadRequest {
                message: format!("failed to parse config_toml: {e}"),
                details: None,
            })?,
        (Some(_), Some(_)) => {
            return Err(ApiError::BadRequest {
                message: "supply exactly one of `config` or `config_toml`, not both".to_string(),
                details: None,
            });
        }
        (None, None) => {
            return Err(ApiError::BadRequest {
                message: "missing `config` or `config_toml` in request body".to_string(),
                details: None,
            });
        }
    };
    Ok(Json(crate::verify::memory_check::check_memory_postures(
        &config,
    )))
}

// ============================================================================
// Codesign reconcile-labels (Doc C §C.5 hard gate)
// ============================================================================

/// Request body for `POST /api/v1/codesign/reconcile-labels`.
#[derive(Debug, serde::Deserialize)]
pub struct CodesignReconcileLabelsRequest {
    /// Firmware-side rendezvous labels (the C extraction's alphabet).
    pub firmware_labels: Vec<String>,
    /// Peripheral-side rendezvous labels (the SV extraction's
    /// alphabet — or, today, the alphabet derived from a register
    /// map by `coupling::register_map_labels`).
    pub peripheral_labels: Vec<String>,
}

/// Response body for `POST /api/v1/codesign/reconcile-labels`.
///
/// The handler always returns 200 OK with a populated body — the
/// `mismatch` field distinguishes the two outcomes:
///   - `mismatch == null`: alphabets agree; `shared` holds the
///     canonical sorted alphabet.
///   - `mismatch == { firmware_only, peripheral_only }`: at least one
///     side has labels the other doesn't. `shared` is empty.
#[derive(Debug, serde::Serialize)]
pub struct CodesignReconcileLabelsResponse {
    /// Shared canonical alphabet (sorted), or empty on mismatch.
    pub shared: Vec<String>,
    /// Mismatch report. `None` when the alphabets reconcile exactly.
    pub mismatch: Option<crate::codesign::reconcile::ReconcileMismatch>,
}

/// HW/SW codesign label-alphabet reconcile handler (Doc C §C.5).
///
/// Hard gate against silent over-approximation: refuses to compose
/// firmware ‖ peripheral when the two extractions disagree on the
/// rendezvous-label alphabet. The handler itself returns 200 OK and
/// reports the mismatch in the body; downstream orchestrators (the
/// future `verify-project` flow) consume the `mismatch` field and
/// fail their pipelines on a non-null value.
pub async fn codesign_reconcile_labels_handler(
    Json(request): Json<CodesignReconcileLabelsRequest>,
) -> ApiResult<Json<CodesignReconcileLabelsResponse>> {
    blocking(move || codesign_reconcile_labels_handler_impl(request)).await
}

fn codesign_reconcile_labels_handler_impl(
    request: CodesignReconcileLabelsRequest,
) -> ApiResult<Json<CodesignReconcileLabelsResponse>> {
    use crate::codesign::reconcile::{ReconcileError, reconcile_label_alphabets};
    use std::collections::BTreeSet;

    let firmware: BTreeSet<String> = request.firmware_labels.into_iter().collect();
    let peripheral: BTreeSet<String> = request.peripheral_labels.into_iter().collect();
    match reconcile_label_alphabets(&firmware, &peripheral) {
        Ok(r) => Ok(Json(CodesignReconcileLabelsResponse {
            shared: r.shared,
            mismatch: None,
        })),
        Err(ReconcileError::Mismatch(m)) => Ok(Json(CodesignReconcileLabelsResponse {
            shared: Vec::new(),
            mismatch: Some(m),
        })),
    }
}

/// Request body for `POST /api/v1/codesign/emit-chaotic-stub`.
#[derive(Debug, serde::Deserialize)]
pub struct CodesignEmitChaoticStubRequest {
    /// Parsed register-map JSON sidecar.
    pub register_map: crate::codesign::register_map::RegisterMap,
    /// Optional override for the peripheral automaton name. Defaults
    /// to the uppercased peripheral name from the sidecar. The
    /// context-block name is always `<AutomatonName>ChaoticStub`.
    #[serde(default)]
    pub peripheral_automaton: Option<String>,
    /// When true, refuse to emit and 400 if the register-map
    /// validator reports any issue.
    #[serde(default)]
    pub strict: bool,
}

/// Response body — just the emitted CTXDSL text.
#[derive(Debug, serde::Serialize)]
pub struct CodesignEmitChaoticStubResponse {
    /// The standalone CTXDSL document with its own `context { … }`
    /// wrapper, ready to drop into a `verify.toml` as a `ctxdsl`
    /// source.
    pub ctxdsl: String,
    /// Validation warnings surfaced by the register-map validator.
    /// Empty when the sidecar is well-formed.
    pub warnings: Vec<String>,
}

/// Emit a standalone chaotic-stub CTXDSL document from a register map.
/// Mirrors `mununu codesign emit-chaotic-stub` (CLI).
pub async fn codesign_emit_chaotic_stub_handler(
    Json(request): Json<CodesignEmitChaoticStubRequest>,
) -> ApiResult<Json<CodesignEmitChaoticStubResponse>> {
    blocking(move || codesign_emit_chaotic_stub_handler_impl(request)).await
}

fn codesign_emit_chaotic_stub_handler_impl(
    request: CodesignEmitChaoticStubRequest,
) -> ApiResult<Json<CodesignEmitChaoticStubResponse>> {
    use crate::codesign::coupling::{CouplingOptions, emit_chaotic_stub_ctxdsl};

    let issues = request.register_map.validate();
    let warnings: Vec<String> = issues.iter().map(|i| i.to_string()).collect();
    if request.strict && !warnings.is_empty() {
        return Err(ApiError::BadRequest {
            message: format!("strict mode: {} register-map issue(s)", warnings.len()),
            details: Some(warnings.join("; ")),
        });
    }
    let opts = CouplingOptions {
        peripheral_automaton: request.peripheral_automaton.as_deref(),
        ..Default::default()
    };
    let ctxdsl = emit_chaotic_stub_ctxdsl(&request.register_map, &opts);
    Ok(Json(CodesignEmitChaoticStubResponse { ctxdsl, warnings }))
}

/// mununu#1302 — the name of the scratch directory one replay of one row builds in: the row's
/// index and the property's name for whoever reads the directory listing, and
/// [`crate::adapter::per_call_tag`] so that two requests replaying the same row at once each
/// get their own.
fn replay_scratch_name(idx: usize, property: &str) -> String {
    format!(
        "mununu-replay-{}-{idx}-{}",
        crate::adapter::per_call_tag(),
        property.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
    )
}

#[cfg(test)]
mod replay_scratch_tests {
    use super::replay_scratch_name;

    /// mununu#1302 — two replays of the same row index and property name, as two concurrent
    /// requests over the same design make them, build in two directories; the name still says
    /// which row and property it is, and holds nothing a path cannot.
    #[test]
    fn x1302_two_replays_of_the_same_row_and_name_get_two_directories() {
        let names: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| s.spawn(|| replay_scratch_name(3, "a.b/never grant")))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("no panic"))
                .collect()
        });
        let distinct: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        for name in &names {
            assert!(name.starts_with("mununu-replay-"), "{name}");
            assert!(name.ends_with("-3-a_b_never_grant"), "{name}");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{name}"
            );
        }
    }
}

#[cfg(test)]
mod contract_handler_tests {
    use super::*;
    use crate::contract::{
        ClauseKind, ClauseProvenance, ContractClause, ContractSet, DischargeEdge,
        discharge::DischargeVerdict,
    };

    fn clause(id: &str, kind: ClauseKind) -> ContractClause {
        ContractClause {
            id: id.to_string(),
            kind,
            owner: "test".to_string(),
            description: None,
            provenance: ClauseProvenance::UserAuthored,
            mu_rank: None,
        }
    }

    #[tokio::test]
    async fn contract_validate_handler_returns_acyclic_for_linear_set() {
        let set = ContractSet {
            clauses: vec![
                clause("G_a", ClauseKind::Guarantee),
                clause("A_b", ClauseKind::Assumption),
            ],
            discharges: vec![DischargeEdge {
                discharger: "G_a".to_string(),
                dischargee: "A_b".to_string(),
            }],
            environment_assumptions: vec![],
        };
        let Json(verdict) = contract_validate_handler(Json(set)).await.unwrap();
        assert!(matches!(verdict, DischargeVerdict::Acyclic { .. }));
    }

    #[tokio::test]
    async fn contract_validate_handler_returns_circular_for_self_loop() {
        let set = ContractSet {
            clauses: vec![clause("X", ClauseKind::Guarantee)],
            discharges: vec![DischargeEdge {
                discharger: "X".to_string(),
                dischargee: "X".to_string(),
            }],
            environment_assumptions: vec![],
        };
        let Json(verdict) = contract_validate_handler(Json(set)).await.unwrap();
        assert!(matches!(verdict, DischargeVerdict::Circular { .. }));
    }

    /// 0.5 — GR(1) synthesis is `controller_mode: "gr1"` on the synthesis route (formerly
    /// `/context/synth`), answered in that route's response shape.
    #[tokio::test]
    async fn gr1_synthesis_runs_on_the_synth_route() {
        let req: ContextSynthesizeRequest = serde_json::from_value(serde_json::json!({
            "context": {
                "name": "rg.tlsf",
                "content": "INFO { TITLE: \"rg\"; DESCRIPTION: \"rg\"; SEMANTICS: Mealy; \
                            TARGET: Mealy; }\nMAIN { INPUTS { req; } OUTPUTS { grant; } \
                            ASSUMPTIONS { G F req; } GUARANTEES { G (req -> F grant); \
                            G (grant -> X !grant); } }"
            },
            "options": { "controller_mode": "gr1" }
        }))
        .expect("request deserializes without an automaton");
        let Json(resp) = context_synthesize_handler(Json(req)).await.unwrap();
        assert_eq!(
            resp.realizable,
            Some(true),
            "request_grant realizable via the API"
        );
        assert_eq!(resp.outcome, "holds");
        assert!(
            resp.diagnostics
                .messages
                .iter()
                .any(|m| m.contains("2 monitor bits")),
            "{:?}",
            resp.diagnostics.messages
        );
        let sv = resp
            .controller_native
            .expect("controller SV emitted")
            .content;
        assert!(sv.contains("module gr1_controller"));
    }

    /// mununu#1412 — the readers of a formula under synthesis that this crate holds: the
    /// synthesis route and the controller graphs of a `controllers { }` block both read the game
    /// objective of an `ltl` body, and the verify route still reads every path. One model
    /// through the three.
    #[tokio::test]
    async fn x1412_the_synth_route_and_the_controller_graphs_read_the_ltl_game_objective() {
        const MODEL: &str = r#"
context interlock {
    automata {
        automaton Plant {
            controllable { label fire; label hold; }
            states { state Armed initial; state Firing; }
            transitions {
                transition Armed -> Armed on label wait;
                transition Armed -> Armed on label hold;
                transition Armed -> Firing on label fire;
                transition Firing -> Armed on label cease;
            }
        }
    }
    mu_formulas {
        formula never_fires { over Plant; body = ltl G (!Firing); }
        formula never_fires_as_written { over Plant; body = nu X. ((!Firing) && [] X); }
    }
    controllers {
        controller hold { source Plant; satisfying never_fires; }
    }
}
"#;
        let synth = |formula: &str| -> ContextSynthesizeRequest {
            serde_json::from_value(serde_json::json!({
                "context": { "name": "interlock.ctxdsl", "content": MODEL },
                "automaton": "Plant",
                "formula": formula,
            }))
            .expect("the request deserializes")
        };
        let Json(game) = context_synthesize_handler(Json(synth("never_fires")))
            .await
            .unwrap();
        assert_eq!(
            game.realizable,
            Some(true),
            "{:?}",
            game.diagnostics.messages
        );

        // The negative control: the same property with the plain box withholds nothing, and the
        // answer says so in the words a user can act on.
        let Json(plain) = context_synthesize_handler(Json(synth("never_fires_as_written")))
            .await
            .unwrap();
        assert_eq!(plain.realizable, Some(false));
        assert!(
            plain
                .diagnostics
                .messages
                .iter()
                .any(|m| m.contains("restricts no controllable move")
                    && m.contains("[(ctrl = controllable)] X")),
            "{:?}",
            plain.diagnostics.messages
        );

        // mununu#1410 (e) — the same explanation is a typed note of the response, and the
        // run-level verdict carries it like any other caveat: no rule of its own.
        let carried = |response: &ContextSynthesizeResponse| -> Vec<String> {
            let doc = serde_json::to_value(response).expect("the response serialises");
            crate::run_verdict::RunVerdict::derive(
                &doc,
                &crate::run_verdict::DeclaredInputs::not_rtl(),
            )
            .notes
        };
        assert_eq!(
            plain
                .notes
                .iter()
                .map(|n| n.kind.as_str())
                .collect::<Vec<_>>(),
            vec![crate::context::NOTE_NO_CONTROLLABLE_STEP]
        );
        let lines = carried(&plain);
        assert!(
            lines.iter().any(|l| l.starts_with("no-controllable-step: ")
                && l.contains("[(ctrl = controllable)] X")),
            "{lines:?}"
        );
        // A realizable game has nothing to explain.
        assert!(game.notes.is_empty() && carried(&game).is_empty());
        // Under the opt-in, the reading is a note of the answer.
        let mut idle = synth("never_fires");
        idle.options.may_disable_all = true;
        let Json(idle) = context_synthesize_handler(Json(idle)).await.unwrap();
        assert_eq!(idle.realizable, Some(true));
        let lines = carried(&idle);
        assert!(
            lines.iter().any(|l| l.starts_with("may-disable-all: ")),
            "{lines:?}"
        );

        let graphs: ContextGraphsRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "interlock.ctxdsl", "content": MODEL },
            "include_controllers": true,
        }))
        .expect("the request deserializes");
        let Json(resp) = context_graphs_handler(Json(graphs)).await.unwrap();
        assert!(
            resp.graphs.iter().any(|g| g.automaton == "hold_controller"
                && g.graph_type == GraphTypeResponse::Controller),
            "the declared controller has a graph: {:?}",
            resp.graphs.iter().map(|g| &g.automaton).collect::<Vec<_>>()
        );

        let verify: ContextVerifyRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "interlock.ctxdsl", "content": MODEL },
            "automaton": "Plant",
            "formula": "never_fires",
        }))
        .expect("the request deserializes");
        let Json(checked) = context_verify_handler(Json(verify)).await.unwrap();
        assert_eq!(
            checked.results[0].initial_violating,
            vec!["Armed".to_string()],
            "model checking reads every path: the plant can fire"
        );
    }

    /// mununu#1433 — the synth route: with no `controller_mode` the mode follows the
    /// objective and the controller enforces it; `"projection"` by name builds the winning
    /// region, which fails the check and is withheld with the typed note, whose remedy is the
    /// request option; the controller graph of
    /// a `controller` declaration is the default mode's.
    #[tokio::test]
    async fn x1433_the_synth_route_defaults_to_a_controller_that_enforces() {
        const MODEL: &str = r#"
context cyc {
    alphabet { label start; label finish; label stall; label fa; label fx; label fy; label tick; }
    automata {
        automaton Ctl {
            controllable { label finish; label stall; }
            states { state Idle initial; state Work; state Stuck; }
            transitions {
                transition Idle -> Work on label start;
                transition Work -> Idle on label finish;
                transition Work -> Stuck on label stall;
                transition Stuck -> Stuck on label stall;
            }
        }
        automaton Blind {
            controllable { label fa; label fx; label fy; }
            states { state LA initial; state LL; state LR; state LG; state LB; }
            transitions {
                transition LA -> LL on label fa;
                transition LA -> LR on label fa;
                transition LL -> LG on label fx;
                transition LL -> LB on label fy;
                transition LR -> LB on label fx;
                transition LR -> LG on label fy;
                transition LG -> LG on label tick;
                transition LB -> LB on label tick;
            }
        }
    }
    mu_formulas {
        formula resp { over Ctl; body = ltl G (Work -> F Idle); }
        formula safe { over Ctl; body = ltl G (!Stuck); }
        formula blind { over Blind; body = ltl G (!LB); }
    }
    controllers {
        controller c_resp { source Ctl; satisfying resp; }
        controller c_blind { source Blind; satisfying blind; }
    }
}
"#;
        let run = |formula: &'static str, options: serde_json::Value| {
            let request: ContextSynthesizeRequest = serde_json::from_value(serde_json::json!({
                "context": { "name": "cyc.ctxdsl", "content": MODEL },
                "automaton": "Ctl",
                "formula": formula,
                "options": options,
            }))
            .expect("the request deserializes");
            context_synthesize_handler(Json(request))
        };
        let dsl = |response: &ContextSynthesizeResponse| {
            response
                .controller
                .as_ref()
                .expect("a controller")
                .content
                .clone()
        };

        let Json(default) = run("resp", serde_json::json!({})).await.expect("runs");
        assert_eq!(default.realizable, Some(true));
        assert!(!default.controller_withheld);
        assert_eq!(
            default.diagnostics.controller_mode.as_deref(),
            Some("functional")
        );
        assert_eq!(
            default.diagnostics.controller_check.as_deref(),
            Some("enforces")
        );
        assert!(default.notes.is_empty(), "{:?}", default.notes);
        assert!(
            !dsl(&default).contains("Work -> Stuck"),
            "{}",
            dsl(&default)
        );
        let json = serde_json::to_value(&default).expect("serialises");
        assert!(json.get("notes").is_none(), "{json}");
        assert!(json.get("controller_withheld").is_none(), "{json}");

        let Json(named) = run(
            "resp",
            serde_json::json!({ "controller_mode": "projection" }),
        )
        .await
        .expect("runs");
        // mununu#1471 — the winning region fails the check and is withheld: not decided, no
        // `realizable`, no controller.
        assert_eq!(named.realizable, None);
        assert!(named.controller_withheld);
        assert_eq!(named.outcome, "unknown");
        assert!(named.controller.is_none() && named.controller_native.is_none());
        let json = serde_json::to_value(&named).expect("serialises");
        assert!(json.get("realizable").is_none(), "{json}");
        assert_eq!(json["controller_withheld"], true, "{json}");
        assert_eq!(
            named.diagnostics.controller_check.as_deref(),
            Some("violates")
        );
        assert_eq!(
            named
                .notes
                .iter()
                .map(|n| (n.kind.as_str(), n.level.as_str()))
                .collect::<Vec<_>>(),
            vec![(
                crate::context::NOTE_CONTROLLER_DOES_NOT_ENFORCE,
                crate::run_verdict::SOUNDNESS_CAVEAT
            )]
        );
        let detail = &named.notes[0].detail;
        assert!(
            detail.contains("leave `options.controller_mode` out of the request"),
            "{detail}"
        );
        assert!(detail.starts_with("Not decided"), "{detail}");
        assert!(!detail.contains("--controller-mode"), "{detail}");
        assert_eq!(named.detail.as_deref(), Some(detail.as_str()));
        assert!(named.diagnostics.messages.contains(detail));

        // The legacy flag still asks for `functional`; a safety objective keeps `projection`.
        let Json(legacy) = run("resp", serde_json::json!({ "extract_strategy": true }))
            .await
            .expect("runs");
        assert_eq!(
            legacy.diagnostics.controller_mode.as_deref(),
            Some("functional")
        );
        let Json(safe) = run("safe", serde_json::json!({})).await.expect("runs");
        assert_eq!(
            (
                safe.diagnostics.controller_mode.as_deref(),
                safe.diagnostics.controller_check.as_deref()
            ),
            (Some("projection"), Some("enforces"))
        );

        // The graph of the declared controller: the default mode's, so no move into `Stuck`.
        let request: ContextGraphsRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "cyc.ctxdsl", "content": MODEL },
            "include_controllers": true,
        }))
        .expect("the request deserializes");
        let Json(graphs) = context_graphs_handler(Json(request)).await.expect("runs");
        let controller = graphs
            .graphs
            .iter()
            .find(|g| g.automaton == "c_resp_controller")
            .expect("the controller graph");
        // Three moves: `start`, `finish`, and the loop of `Stuck` (winning, never entered).
        // The winning region has a fourth, `Work -> Stuck`.
        let edges = controller
            .elements
            .iter()
            .filter(|e| {
                matches!(
                    e.data,
                    crate::api::models::GraphElementData::Edge { label: Some(_), .. }
                )
            })
            .count();
        assert_eq!(edges, 3, "{:?}", controller.elements);

        // mununu#1471 — each declared controller has a row with its check; one that failed
        // is withheld and not drawn (the route used to drop the check and draw it).
        let row = |name: &str| {
            graphs
                .controllers
                .iter()
                .find(|c| c.controller == name)
                .unwrap_or_else(|| panic!("a row for `{name}`: {:?}", graphs.controllers))
        };
        let resp = row("c_resp");
        assert_eq!(
            (
                resp.outcome.as_str(),
                resp.drawn,
                resp.controller_withheld,
                resp.controller_mode.as_deref(),
                resp.controller_check.as_deref()
            ),
            ("holds", true, false, Some("functional"), Some("enforces"))
        );
        let blind = row("c_blind");
        assert_eq!(
            (
                blind.outcome.as_str(),
                blind.drawn,
                blind.controller_withheld,
                blind.controller_check.as_deref()
            ),
            ("unknown", false, true, Some("violates"))
        );
        assert_eq!(
            blind.controller_modes_failed.first().map(String::as_str),
            Some("projection")
        );
        assert!(
            blind
                .notes
                .iter()
                .any(|n| n.kind == crate::context::NOTE_CONTROLLER_DOES_NOT_ENFORCE),
            "{:?}",
            blind.notes
        );
        assert!(
            blind
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("No mode builds")),
            "{:?}",
            blind.detail
        );
        assert!(
            !graphs
                .graphs
                .iter()
                .any(|g| g.automaton.contains("c_blind")),
            "a withheld controller is not drawn"
        );
    }

    /// mununu#1427 — the synth route: recurrence and response are games; an `ltl` shape with
    /// no game reading is `outcome: "unknown"` with the reason in `detail`, no controller and
    /// no counterstrategy; an unrealizable answer the opt-in would change names the request
    /// option; a `controller` declared over a shape that is not read has no graph.
    #[tokio::test]
    async fn x1427_the_synth_route_reports_not_decided() {
        const MODEL: &str = r#"
context mixed {
    alphabet { label tick; label bad; label back; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad;
                transition Bad -> Ok on label back;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = ltl G (!Bad); }
        formula recur { over M; body = ltl G F Ok; }
        formula respond { over M; body = ltl G (Bad -> F Ok); }
        formula two { over M; body = ltl (G (Ok || Bad)) && (F Ok); }
    }
    controllers {
        controller c_two { source M; satisfying two; }
        controller c_recur { source M; satisfying recur; }
    }
}
"#;
        let run_verdict = |response: &ContextSynthesizeResponse| {
            let doc = serde_json::to_value(response).expect("the response serialises");
            crate::run_verdict::RunVerdict::derive(
                &doc,
                &crate::run_verdict::DeclaredInputs::not_rtl(),
            )
        };
        let run = |formula: &'static str, options: serde_json::Value| {
            let request: ContextSynthesizeRequest = serde_json::from_value(serde_json::json!({
                "context": { "name": "mixed.ctxdsl", "content": MODEL },
                "automaton": "M",
                "formula": formula,
                "options": options,
            }))
            .expect("the request deserializes");
            context_synthesize_handler(Json(request))
        };

        // `Bad` is left by the environment's `back`: both liveness games are won by default.
        for formula in ["recur", "respond"] {
            let Json(won) = run(formula, serde_json::json!({})).await.unwrap();
            assert_eq!(
                (won.outcome.as_str(), won.realizable, &won.detail),
                ("holds", Some(true), &None),
                "{formula}: {:?}",
                won.diagnostics.messages
            );
            assert!(serde_json::to_value(&won).unwrap().get("detail").is_none());
        }

        // Not read: not decided, in both readings, whatever the diagnostics asked for.
        for options in [
            serde_json::json!({}),
            serde_json::json!({ "may_disable_all": true }),
            serde_json::json!({ "controller_mode": "functional" }),
        ] {
            let Json(open) = run("two", options.clone()).await.unwrap();
            assert_eq!(
                (open.outcome.as_str(), open.realizable),
                ("unknown", None),
                "{options}"
            );
            let detail = open.detail.as_deref().expect("the reason");
            assert!(
                detail.contains("mununu limitation")
                    && detail.contains("`G F b` and `G (b -> F c)`")
                    && detail.contains("[(ctrl = controllable)]"),
                "{detail}"
            );
            assert!(open.controller.is_none() && open.counterstrategy.is_none());
            assert_eq!(open.diagnostics.messages, [detail]);
            // The run-level verdict of the response: `unknown` with the reason, no
            // `realizable`, and the reason as a typed note carried like any other.
            assert_eq!(
                open.notes
                    .iter()
                    .map(|n| n.kind.as_str())
                    .collect::<Vec<_>>(),
                vec![crate::context::NOTE_OBJECTIVE_NOT_READ]
            );
            assert_eq!(open.notes[0].detail, detail);
            let verdict = run_verdict(&open);
            assert_eq!(
                (verdict.outcome.as_str(), verdict.strict_outcome.as_str()),
                ("unknown", "unknown"),
                "{options}"
            );
            assert_eq!(verdict.realizable, None, "{options}");
            assert_eq!(verdict.reason.as_deref(), Some(detail));
            assert!(
                verdict
                    .notes
                    .iter()
                    .any(|l| l.starts_with("objective-not-read: ")),
                "{:?}",
                verdict.notes
            );
        }

        // Unrealizable by default (`bad` is the only move of `Ok`, and withholding it would
        // stop the plant), realizable if the controller may stop it: the API's own name.
        let Json(lost) = run("safe", serde_json::json!({})).await.unwrap();
        assert_eq!(
            (lost.outcome.as_str(), lost.realizable),
            ("violated", Some(false))
        );
        let hint = lost
            .diagnostics
            .messages
            .iter()
            .find(|m| m.contains("A controller exists if it may stop the plant"))
            .unwrap_or_else(|| panic!("{:?}", lost.diagnostics.messages));
        assert!(
            hint.contains("set `options.may_disable_all` to `true` in the request")
                && hint.contains("in Ok ")
                && !hint.contains("--may-disable-all")
                && !hint.contains("`controller` block"),
            "{hint}"
        );
        // The same hint is a typed note, and the verdict carries it: still `violated`.
        assert_eq!(
            lost.notes
                .iter()
                .map(|n| n.kind.as_str())
                .collect::<Vec<_>>(),
            vec![crate::context::NOTE_MAY_DISABLE_ALL_WOULD_CHANGE]
        );
        assert_eq!(&lost.notes[0].detail, hint);
        let verdict = run_verdict(&lost);
        assert_eq!(
            (verdict.outcome.as_str(), verdict.realizable),
            ("violated", Some(false))
        );
        assert!(
            verdict
                .notes
                .iter()
                .any(|l| l.starts_with("may-disable-all-would-change: ")
                    && l.contains("set `options.may_disable_all` to `true` in the request")),
            "{:?}",
            verdict.notes
        );

        // A declared controller over a shape that is not read has no graph; the game has one.
        let graphs: ContextGraphsRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "mixed.ctxdsl", "content": MODEL },
            "include_controllers": true,
        }))
        .expect("the request deserializes");
        let Json(resp) = context_graphs_handler(Json(graphs)).await.unwrap();
        let names: Vec<&String> = resp.graphs.iter().map(|g| &g.automaton).collect();
        assert!(
            names.iter().any(|n| *n == "c_recur_controller")
                && !names.iter().any(|n| *n == "c_two_controller"),
            "{names:?}"
        );
    }

    /// The maintainer's ruling of 2026-12-31 — the synth route solves an objective with a
    /// plain diamond as written and says, in the typed note `plain-diamond` that the verdict
    /// carries, that it asks for a possible run; the controllable-box form has no such note.
    #[tokio::test]
    async fn the_synth_route_says_that_a_plain_diamond_asks_for_a_possible_run() {
        const MODEL: &str = r#"
context plain_diamond {
    alphabet { label go; label slip; label stay; }
    automata {
        automaton P {
            controllable { label go; }
            states { state Start initial; state Goal; state Trap; }
            transitions {
                transition Start -> Goal on label go;
                transition Start -> Trap on label slip;
                transition Goal -> Goal on label stay;
                transition Trap -> Trap on label stay;
            }
        }
    }
    mu_formulas {
        formula may_reach { over P; body = mu X. (Goal || <> X); }
        formula must_reach { over P; body = mu X. (Goal || ([(ctrl = controllable)] X && <> true)); }
    }
}
"#;
        let run = |formula: &'static str| {
            let request: ContextSynthesizeRequest = serde_json::from_value(serde_json::json!({
                "context": { "name": "plain_diamond.ctxdsl", "content": MODEL },
                "automaton": "P",
                "formula": formula,
            }))
            .expect("the request deserializes");
            context_synthesize_handler(Json(request))
        };
        let Json(may) = run("may_reach").await.unwrap();
        assert_eq!(may.realizable, Some(true));
        let kinds: Vec<&str> = may.notes.iter().map(|n| n.kind.as_str()).collect();
        assert_eq!(kinds, vec![crate::context::NOTE_PLAIN_DIAMOND]);
        assert!(may.diagnostics.messages.contains(&may.notes[0].detail));
        let verdict = crate::run_verdict::RunVerdict::derive(
            &serde_json::to_value(&may).expect("the response serialises"),
            &crate::run_verdict::DeclaredInputs::not_rtl(),
        );
        assert_eq!(
            (verdict.outcome.as_str(), verdict.strict_outcome.as_str()),
            ("holds", "holds")
        );
        assert!(
            verdict
                .notes
                .iter()
                .any(|l| l.starts_with("plain-diamond: ") && l.contains("possible run")),
            "{:?}",
            verdict.notes
        );
        let Json(must) = run("must_reach").await.unwrap();
        assert_eq!(must.realizable, Some(false));
        assert!(must.notes.is_empty(), "{:?}", must.notes);
    }

    /// The maintainer's ruling of 2026-12-31 — the controller text of the synth route
    /// (`controller.content`) lists the labels the controller takes part in in the
    /// automaton's own `alphabet { }` block, the one it never enables included, and has no
    /// made-up state. Pasted beside its plant as written and composed with it, the model
    /// realizes with no mununu#592 note, the objective holds over every path, and the label
    /// the plant declares controllable is controllable in the composition.
    #[tokio::test]
    async fn the_synth_route_writes_a_controller_that_composes_with_its_plant_as_written() {
        const AUTOMATA: &str = r#"
        automaton Gate {
            controllable { label serve; label defer; }
            states { state Idle initial; state Choose; state Served; state Lost; }
            transitions {
                transition Idle -> Choose on label req;
                transition Choose -> Served on label serve;
                transition Choose -> Lost on label defer;
                transition Served -> Idle on label done;
                transition Lost -> Lost on label done;
            }
        }
"#;
        const ALPHABET: &str = "alphabet { label req; label serve; label defer; label done; }";
        let model = format!(
            "context gate {{ {ALPHABET} automata {{ {AUTOMATA} }} mu_formulas {{ \
             formula safe {{ over Gate; body = ltl G (!Lost); }} }} }}"
        );
        let request: ContextSynthesizeRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "gate.ctxdsl", "content": model },
            "automaton": "Gate",
            "formula": "safe",
        }))
        .expect("the request deserializes");
        let Json(response) = context_synthesize_handler(Json(request)).await.unwrap();
        assert_eq!(response.realizable, Some(true));
        let text = response.controller.expect("a controller").content;
        assert!(!text.contains("withheld_labels"), "{text}");
        assert!(
            text.contains("label defer; // never enabled by the controller"),
            "{text}"
        );
        // The automaton, verbatim.
        let automata = text.find("automata {").expect("an automata block");
        let start = automata + text[automata..].find("automaton ").expect("an automaton");
        let rest = &text[start..];
        let open = rest.find('{').expect("its block");
        let name = rest["automaton ".len()..open].trim();
        let mut depth = 0usize;
        let mut end = rest.len();
        for (at, c) in rest.char_indices().skip(open) {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = at + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let composed = format!(
            "context gate {{ {ALPHABET} automata {{ {AUTOMATA} {} }} \
             composition {{ asynchronous sys {{ members [Gate, {name}]; }} }} \
             mu_formulas {{ \
             formula every_path {{ over sys; body = ltl G (!Lost); }} \
             formula serve_is_the_controllers {{ over sys; \
             body = mu X. (<(labels = {{serve}}, ctrl = controllable)> true || <> X); }} }} }}",
            &rest[..end]
        );
        let doc = crate::context_dsl::parse(&composed).unwrap_or_else(|e| panic!("{e:?}"));
        let realized = crate::context_dsl::realize::realize(&doc, &[])
            .unwrap_or_else(|e| panic!("{e:?}\n{composed}"));
        assert!(
            !realized.notes.iter().any(|n| n.contains("mununu#592")),
            "{:?}",
            realized.notes
        );
        let env = realized.environment_for("sys");
        let sys = realized.context.clts("sys").expect("the composition");
        for formula in ["every_path", "serve_is_the_controllers"] {
            let f = &realized.formulas[formula];
            let sat = realized
                .context
                .evaluate_mu("sys", &f.formula, &env, None)
                .unwrap_or_else(|e| panic!("{formula}: {e}"));
            assert!(
                sys.initial_states()
                    .iter()
                    .all(|s| sat.get(s.index()).is_some_and(|bit| *bit)),
                "{formula} over the plant composed with the written controller"
            );
        }
    }

    /// mununu#1412 — `options.may_disable_all` on the synth route: absent, the default reading
    /// and none of the new fields; `true`, the controller that idles, with the states where it
    /// disables everything; a `controller` clause is honoured without the option and its
    /// `false` is not overridden; `parity-game` and `gr1` refuse the option as a bad request;
    /// the controller graph of a declaration follows the declaration's clause.
    #[tokio::test]
    async fn x1412_the_synth_route_takes_may_disable_all_and_never_overrides_the_model() {
        const MODEL: &str = r#"
context mixed {
    alphabet { label tick; label bad; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad;
                transition Bad -> Bad on label tick;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula declared { over M; body = ltl G (!Bad); }
        formula strict { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula never { over M; body = nu X. (Bad && [(ctrl = controllable)] X); }
    }
    controllers {
        controller idler { source M; satisfying declared; may_disable_all = true; }
        controller mover { source M; satisfying strict; may_disable_all = false; }
    }
}
"#;
        let synth = |formula: &str, options: serde_json::Value| -> ContextSynthesizeRequest {
            serde_json::from_value(serde_json::json!({
                "context": { "name": "mixed.ctxdsl", "content": MODEL },
                "automaton": "M",
                "formula": formula,
                "options": options,
            }))
            .expect("the request deserializes")
        };
        let run = |formula: &'static str, options: serde_json::Value| {
            context_synthesize_handler(Json(synth(formula, options)))
        };

        let Json(default) = run("safe", serde_json::json!({})).await.unwrap();
        assert_eq!(default.realizable, Some(false));
        let json = serde_json::to_value(&default.diagnostics).unwrap();
        assert!(json.get("may_disable_all").is_none(), "{json}");
        assert!(json.get("all_controllable_disabled").is_none(), "{json}");

        let Json(opt_in) = run("safe", serde_json::json!({ "may_disable_all": true }))
            .await
            .unwrap();
        assert_eq!(
            opt_in.realizable,
            Some(true),
            "{:?}",
            opt_in.diagnostics.messages
        );
        assert!(opt_in.diagnostics.may_disable_all);
        assert_eq!(opt_in.diagnostics.all_controllable_disabled, vec!["Ok"]);
        // `Ok` has no environment move: withholding `bad` there is a full stop.
        assert_eq!(opt_in.diagnostics.closed_loop_deadlocks, vec!["Ok"]);

        // The model's clause, with no option in the request.
        let Json(declared) = run("declared", serde_json::json!({})).await.unwrap();
        assert!(declared.realizable == Some(true) && declared.diagnostics.may_disable_all);

        // The model says `false`; the request may not override it.
        let Err(conflict) = run("strict", serde_json::json!({ "may_disable_all": true })).await
        else {
            panic!("a request may not override the model's `false`");
        };
        let text = format!("{conflict:?}");
        assert!(
            matches!(conflict, ApiError::BadRequest { .. })
                && text.contains("mover")
                && text.contains("may_disable_all = false;"),
            "{text}"
        );

        for mode in ["parity-game", "gr1"] {
            let Err(refused) = run(
                "safe",
                serde_json::json!({ "may_disable_all": true, "controller_mode": mode }),
            )
            .await
            else {
                panic!("{mode} refuses the option");
            };
            assert!(
                matches!(refused, ApiError::BadRequest { .. })
                    && format!("{refused:?}").contains("functional"),
                "{mode}: {refused:?}"
            );
        }

        // Unrealizable under the opt-in: the counterstrategy graph is not computed, and the
        // diagnostics say so.
        let Json(lost) = run("never", serde_json::json!({ "may_disable_all": true }))
            .await
            .unwrap();
        assert!(lost.realizable == Some(false) && lost.counterstrategy.is_none());
        assert!(
            lost.diagnostics
                .messages
                .iter()
                .any(|m| m.contains("No counterstrategy graph is computed under may_disable_all")),
            "{:?}",
            lost.diagnostics.messages
        );

        let graphs: ContextGraphsRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "mixed.ctxdsl", "content": MODEL },
            "include_controllers": true,
        }))
        .expect("the request deserializes");
        let Json(resp) = context_graphs_handler(Json(graphs)).await.unwrap();
        let names: Vec<&String> = resp.graphs.iter().map(|g| &g.automaton).collect();
        assert!(
            names.iter().any(|n| *n == "idler_controller")
                && !names.iter().any(|n| *n == "mover_controller"),
            "the idler is realizable under its clause, the mover is not: {names:?}"
        );
    }
}

#[cfg(test)]
mod controller_mode_tests {
    use super::*;
    use crate::context::ControllerMode;

    #[test]
    fn resolve_names_no_mode_by_default_so_the_objective_chooses() {
        assert_eq!(resolve_controller_mode(&None, false).unwrap(), None);
    }

    #[test]
    fn resolve_legacy_extract_strategy_maps_to_functional() {
        assert_eq!(
            resolve_controller_mode(&None, true).unwrap(),
            Some(ControllerMode::Functional)
        );
    }

    #[test]
    fn resolve_explicit_mode_wins_over_extract_strategy() {
        assert_eq!(
            resolve_controller_mode(&Some("projection".into()), true).unwrap(),
            Some(ControllerMode::Projection)
        );
    }

    #[test]
    fn resolve_accepts_all_modes_case_insensitive() {
        let cases = [
            ("projection", ControllerMode::Projection),
            ("Functional", ControllerMode::Functional),
            ("PERMISSIVE", ControllerMode::Permissive),
            ("signature-memory", ControllerMode::SignatureMemory),
            ("signature_memory", ControllerMode::SignatureMemory),
            ("SignatureMemory", ControllerMode::SignatureMemory),
            ("product-game", ControllerMode::ProductGame),
            ("parity-game", ControllerMode::ParityGame),
            ("ParityGame", ControllerMode::ParityGame),
        ];
        for (name, expected) in cases {
            assert_eq!(
                resolve_controller_mode(&Some(name.into()), false).unwrap(),
                Some(expected),
                "name `{name}` should map to {expected:?}"
            );
        }
    }

    #[test]
    fn resolve_rejects_unknown_mode() {
        let err = resolve_controller_mode(&Some("strict".into()), false).unwrap_err();
        match err {
            ApiError::BadRequest { message, .. } => {
                assert!(message.contains("Unknown controller_mode"));
                assert!(message.contains("strict"));
            }
            _ => panic!("expected BadRequest, got {err:?}"),
        }
    }
}

#[cfg(test)]
mod choice_parsing_tests {
    use super::*;

    /// mununu#865 — a known spelling maps, an absent one is the default, and anything else is a
    /// 400 naming the field and the accepted values (a typo used to select the default).
    #[test]
    fn a_string_option_maps_known_values_and_refuses_the_rest() {
        use crate::adapter::btor2::kmts_lift::MustEdgeInference as M;
        assert_eq!(parse_must_edge(None).ok(), Some(M::Off));
        assert_eq!(parse_must_edge(Some("auto")).ok(), Some(M::Off));
        assert_eq!(
            parse_must_edge(Some("smt-hyper-must")).ok(),
            Some(M::SmtHyperMust)
        );
        match parse_must_edge(Some("smt-hypermust")) {
            Err(ApiError::BadRequest { message, .. }) => assert!(
                message.contains("must_edge_inference") && message.contains("smt-hyper-must"),
                "{message}"
            ),
            other => panic!("a typo is refused: {other:?}"),
        }
        assert!(check_verify_auto_engine(None).is_ok());
        assert!(check_verify_auto_engine(Some("Exact-Symbolic")).is_ok());
        assert!(check_verify_auto_engine(Some("portfolio")).is_err());
    }
}

#[cfg(test)]
mod composition_modes_handler_tests {
    use super::*;

    /// Smoke test for the new `/api/v1/extraction/composition-modes`
    /// endpoint. Confirms both modes are present, in the expected order,
    /// with non-empty descriptions.
    #[tokio::test]
    async fn composition_modes_handler_returns_both_modes() {
        let response = extraction_composition_modes_handler()
            .await
            .expect("handler should not error");
        let Json(body) = response;
        assert_eq!(body.modes.len(), 2);
        assert_eq!(body.modes[0].name, "synchronous");
        assert_eq!(body.modes[1].name, "asynchronous");
        assert!(!body.modes[0].description.is_empty());
        assert!(!body.modes[1].description.is_empty());
        // The async description carries the soundness caveat — sound for
        // safety / unsound for liveness — which is the key thing UI users
        // need to see when picking a mode.
        assert!(body.modes[1].description.contains("liveness"));
    }
}

#[cfg(all(test, feature = "ast-extract"))]
mod compositional_extract_handler_tests {
    use super::*;
    use crate::api::models::ExtractionExtractRequest;

    /// End-to-end smoke test for the existing `/api/v1/extraction/extract`
    /// endpoint with a compositional config. The endpoint passes the
    /// schema through to `extract_from_source`, so the new
    /// `composition.instances` + `composition.shared` fields flow through
    /// transparently — but a regression here would be invisible without
    /// an explicit test, so we add one.
    #[tokio::test]
    async fn extraction_extract_handler_handles_composition() {
        let config = serde_json::json!({
            "$schema": "extraction_config_v1",
            "domain": "mcp_server",
            "language": "typescript",
            "source": { "file": "test.ts" },
            "targets": [
                {
                    "class": "Worker",
                    "state_fields": ["state"],
                    "methods": { "include": ["save"] }
                }
            ],
            "composition": {
                "type": "asynchronous",
                "name": "race",
                "instances": [
                    { "of": "Worker", "as": "worker_a" },
                    { "of": "Worker", "as": "worker_b" }
                ],
                "shared": ["ev_save"]
            }
        });
        let source = "class Worker {\n    private state: boolean = false;\n    public save(): void { this.state = true; }\n}\n";
        let req = ExtractionExtractRequest {
            config: config.to_string(),
            source: source.to_string(),
            language: Some("typescript".to_string()),
        };
        let response = extraction_extract_handler(Json(req))
            .await
            .expect("handler should succeed");
        let Json(body) = response;
        assert!(body.success);
        // The espec response carries the JSON-serialized
        // ExtractionSpec; deserialize and assert the composition shape.
        let spec: serde_json::Value =
            serde_json::from_str(&body.espec).expect("espec should be valid JSON");
        let automata = spec["model_config"]["automata"]
            .as_array()
            .expect("automata should be an array");
        assert_eq!(automata.len(), 2, "expected 2 instance automata");
        assert_eq!(automata[0]["id"], "worker_a");
        assert_eq!(automata[1]["id"], "worker_b");
        let comp = &spec["model_config"]["composition"];
        assert_eq!(comp["type"], "asynchronous");
        let members = comp["members"]
            .as_array()
            .expect("members should be an array");
        assert_eq!(members.len(), 2);
        assert_eq!(members[0], "worker_a");
        assert_eq!(members[1], "worker_b");
    }

    // ---- verify_project_handler --------------------------------------

    #[tokio::test]
    async fn verify_project_handler_accepts_config_toml() {
        let tmp = tempfile::tempdir().unwrap();
        // Minimal hand-authored CTXDSL source — exercises the
        // `ctxdsl` adapter pass-through path so the handler test
        // doesn't depend on clang / yosys / etc.
        let ctxdsl = r#"
context Light {
    alphabet { label tick; }
    automata {
        automaton Light {
            states { state lit initial; state dim; }
            transitions {
                transition lit -> dim on label tick;
                transition dim -> lit on label tick;
            }
        }
    }
}
"#;
        std::fs::write(tmp.path().join("light.ctxdsl"), ctxdsl).unwrap();

        let toml = r#"
[project]
name = "ConfigTomlPath"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[composition]
semantics = "asynchronous"
members = ["light"]
name = "Sys"

[[properties]]
name = "alive"
formula = "true"
over = "Sys"
"#;
        let request = VerifyProjectRequest {
            config: None,
            config_toml: Some(toml.to_string()),
            base_dir: tmp.path().to_string_lossy().to_string(),
            cluster_similarity_floor: None,

            counterexample_max_steps: None,
        };
        let Json(report) = verify_project_handler(Json(request))
            .await
            .expect("verify_project should succeed");
        assert_eq!(report.project, "ConfigTomlPath");
        assert_eq!(report.property_verdicts.len(), 1);
        assert!(report.property_verdicts[0].satisfied());
    }

    #[tokio::test]
    async fn verify_project_handler_rejects_both_config_and_config_toml() {
        let cfg = crate::verify::config::VerifyConfig::from_toml(
            r#"
[project]
name = "X"
[[sources]]
id = "x"
adapter = "ctxdsl"
files = ["x.ctxdsl"]
[composition]
semantics = "asynchronous"
members = ["x"]
"#,
        )
        .unwrap();
        let request = VerifyProjectRequest {
            config: Some(cfg),
            config_toml: Some("[project]\nname = \"Y\"\n".to_string()),
            base_dir: ".".to_string(),
            cluster_similarity_floor: None,

            counterexample_max_steps: None,
        };
        let err = verify_project_handler(Json(request)).await.unwrap_err();
        match err {
            ApiError::BadRequest { message, .. } => {
                assert!(message.contains("exactly one"), "got: {message}");
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn context_import_handler_accepts_crewai_format() {
        let crew = r#"{
            "name": "Mini",
            "agents": [{ "role": "Solo" }],
            "tasks": [{ "agent": "Solo" }]
        }"#;
        let request = ContextImportRequest {
            content: crew.to_string(),
            format: "crewai".to_string(),
            filename: Some("mini.crewai.json".to_string()),
            sidecar: None,
            additional_sources: Vec::new(),
            ..Default::default()
        };
        let Json(out) = context_import_handler(Json(request))
            .await
            .expect("crewai dispatch should succeed");
        assert!(out.ctxdsl.contains("Agent_Solo"));
        // CrewAI currently rides the XState SourceFormat variant until
        // `SourceFormat::Crewai` lands.
        assert_eq!(out.source_format, "XState");
    }

    /// mununu#1267, mununu#1263 — the import route and a `.mununu.json` sidecar. What varies
    /// is the format the request resolves to: the two whose engine reads the sidecar refuse
    /// one that does not parse (by name, and by the filename's extension under `auto`); a
    /// format that does not read the field as that schema is not refused for it. A sidecar
    /// that parses and asks for a reset simulation with no `sv_source_path` gets the warning
    /// in the response.
    #[tokio::test]
    async fn x1267_context_import_refuses_a_sidecar_its_engine_cannot_parse() {
        const HOLD: &str = "1 sort bitvec 3\n2 state 1 cnt\n3 next 1 2 2\n";
        const BAD: &str =
            r#"{ "module": "m", "signals": [ { "name": "cnt", "bounded_init": "three" } ] }"#;
        let request = |format: &str, filename: Option<&str>, content: &str, sidecar: &str| {
            ContextImportRequest {
                content: content.to_string(),
                format: format.to_string(),
                filename: filename.map(str::to_string),
                sidecar: Some(sidecar.to_string()),
                ..Default::default()
            }
        };
        for (format, filename, content) in [
            ("btor2", None, HOLD),
            ("btor", None, HOLD),
            ("auto", Some("hold.btor2"), HOLD),
            ("sv-yosys", None, "module m; endmodule"),
            ("yosys", None, "module m; endmodule"),
        ] {
            let err = context_import_handler(Json(request(format, filename, content, BAD)))
                .await
                .expect_err("a sidecar no reader can parse is refused");
            let ApiError::BadRequest { message, .. } = err else {
                panic!("{format}: a bad request, got {err:?}");
            };
            assert!(
                message.contains("the request's `sidecar`") && message.contains("does not parse"),
                "{format}: {message}"
            );
        }

        let crew = r#"{ "process": "sequential", "agents": [{ "role": "Solo" }],
                        "tasks": [{ "agent": "Solo" }] }"#;
        let Json(_taken) = context_import_handler(Json(request("crewai", None, crew, BAD)))
            .await
            .expect("a format that does not read the sidecar is not refused for it");

        let asks = r#"{ "module": "m", "simulate_reset": { "clock_signal": "clk",
                        "reset_signal": "rst", "reset_asserted": 1, "hold_cycles": 1 } }"#;
        let Json(out) = context_import_handler(Json(request("btor2", None, HOLD, asks)))
            .await
            .expect("a sidecar that parses is taken");
        let said: Vec<&String> = out
            .warnings
            .iter()
            .filter(|w| w.contains("simulate_reset"))
            .collect();
        assert_eq!(said.len(), 1, "{:?}", out.warnings);
        assert!(
            said[0].contains("did not run") && said[0].contains("sv_source_path"),
            "{}",
            said[0]
        );
    }

    #[tokio::test]
    async fn context_import_handler_accepts_langgraph_format() {
        let graph = r#"{
            "name": "Linear",
            "entry_point": "a",
            "nodes": [
                { "id": "a" },
                { "id": "b" }
            ],
            "edges": [{ "from": "a", "to": "b" }]
        }"#;
        let request = ContextImportRequest {
            content: graph.to_string(),
            format: "langgraph".to_string(),
            filename: Some("graph.langgraph.json".to_string()),
            sidecar: None,
            additional_sources: Vec::new(),
            ..Default::default()
        };
        let Json(out) = context_import_handler(Json(request))
            .await
            .expect("langgraph dispatch should succeed");
        assert!(out.ctxdsl.contains("automaton Linear"));
    }

    /// R.6.7 / V.6 (2026-06-09) — API surface for the
    /// controllability-aware predicate-cube lift. When the request
    /// declares `predicates` + `controllable_inputs` + `format == "btor2"`,
    /// the handler routes through `predicate_cube_lift` + returns
    /// a summary CTXDSL + the lift's `AdapterWarning`s + a summary
    /// line counting cube / mayonly / sharp / hyper-must / env-label /
    /// ctrl-label counts.
    #[tokio::test]
    async fn context_import_handler_routes_through_controllability_aware_lift() {
        use crate::api::models::PredicateSpecRequest;
        // V.6 AMBA arbiter BTOR2 (inline; matches
        // examples/verify/v6_controllability_kmts/source/amba_arbiter.btor2).
        let btor2 = "\
1 sort bitvec 1
2 sort bitvec 2
3 input 1 req_0
4 input 1 req_1
5 input 1 ctrl_g0
6 input 1 ctrl_g1
7 state 2 burst
8 state 1 grant_0
9 state 1 grant_1
10 zero 1
11 zero 2
12 init 1 8 10
13 init 1 9 10
14 init 2 7 11
15 one 1
16 const 2 11
17 const 2 01
18 const 2 10
19 const 2 00
20 next 1 8 5
21 next 1 9 6
22 or 1 5 6
23 eq 1 7 19
24 sub 2 7 17
25 ite 2 23 16 24
26 ite 2 22 25 7
27 next 2 7 26
";

        let request = ContextImportRequest {
            content: btor2.to_string(),
            format: "btor2".to_string(),
            filename: Some("amba_arbiter.btor2".to_string()),
            sidecar: None,
            additional_sources: Vec::new(),
            predicates: vec![PredicateSpecRequest {
                name: "burst_zero".to_string(),
                register: "burst".to_string(),
                value: 0,
            }],
            controllable: vec!["ctrl_g0".to_string(), "ctrl_g1".to_string()],
            sv_source_path: None,
            sidecar_path: None,
        };

        let Json(out) = context_import_handler(Json(request))
            .await
            .expect("V.6 controllability-aware lift via API should succeed");

        // The handler returns a summary CTXDSL + the lift's
        // [R.6.7 V.6 ...] summary line in `warnings`.
        assert!(
            out.ctxdsl.contains("controllability-aware lift summary"),
            "summary CTXDSL must contain the V.6 marker; got: {}",
            out.ctxdsl
        );
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("controllability-aware lift: cubes=")),
            "warnings must contain the lift summary line; got: {:?}",
            out.warnings
        );
        // Single predicate ⇒ 2 cubes (matches `cube_count` in the
        // existing V.6 integration test
        // `v6_amba_arbiter_lift_produces_expected_cube_count`).
        assert_eq!(out.state_count, 2);
    }

    /// U.0 (slot 6) — the `/api/v1/btor2/cegar` endpoint runs the CEGAR
    /// loop end-to-end and returns the refinement trace the UI viewer
    /// renders: per-iteration records + a terminated_with reason + the
    /// final 3-valued verdict cell counts.
    #[tokio::test]
    async fn btor2_cegar_handler_returns_refinement_trace() {
        use crate::api::models::PredicateSpecRequest;
        // Reuse the V.6 AMBA arbiter (a burst counter → MayOnly edges
        // under the `burst==0` predicate abstraction).
        let btor2 = "\
1 sort bitvec 1
2 sort bitvec 2
3 input 1 req_0
4 input 1 req_1
5 input 1 ctrl_g0
6 input 1 ctrl_g1
7 state 2 burst
8 state 1 grant_0
9 state 1 grant_1
10 zero 1
11 zero 2
12 init 1 8 10
13 init 1 9 10
14 init 2 7 11
15 one 1
16 const 2 11
17 const 2 01
18 const 2 10
19 const 2 00
20 next 1 8 5
21 next 1 9 6
22 or 1 5 6
23 eq 1 7 19
24 sub 2 7 17
25 ite 2 23 16 24
26 ite 2 22 25 7
27 next 2 7 26
";

        let request = Btor2CegarRequest {
            content: btor2.to_string(),
            formula: "nu X. < true > X".to_string(),
            predicates: vec![PredicateSpecRequest {
                name: "burst_zero".to_string(),
                register: "burst".to_string(),
                value: 0,
            }],
            controllable: vec!["ctrl_g0".to_string(), "ctrl_g1".to_string()],
            predicate_source: None,
            max_iterations: Some(4),
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec![],
            emit_ctxdsl: false,
            engine: None,
        };

        let Json(out) = btor2_cegar_handler(Json(request))
            .await
            .expect("CEGAR endpoint should run end-to-end");

        assert!(out.success);
        // iteration 0 is always present (the initial evaluation).
        assert!(
            !out.iterations.is_empty(),
            "trace must record at least the initial iteration"
        );
        assert_eq!(out.iterations[0].iteration, 0);
        assert!(
            matches!(
                out.terminated_with.as_str(),
                "converged" | "bounded-iterations-reached" | "predicate-source-exhausted"
            ),
            "unexpected terminated_with: {}",
            out.terminated_with
        );
        // Single predicate ⇒ 2 cubes; the verdict summary covers every cube.
        let total = out.cells.true_cells + out.cells.false_cells + out.cells.unknown_cells;
        assert_eq!(
            total, 2,
            "verdict summary must cover both cubes; got {total}"
        );
        // The final predicate set includes at least the bootstrap predicate.
        assert!(!out.final_predicates.is_empty());
        // CTXDSL Phase 2 — emit_ctxdsl defaulted false ⇒ no ctxdsl field.
        assert!(
            out.ctxdsl.is_none(),
            "ctxdsl must be omitted when emit_ctxdsl=false"
        );
    }

    /// R-F5.4.2b + R-F5.5b — `engine: "symbolic"` runs the R-F5 BDD engine with
    /// the symbolic CEGAR loop and returns the standard [`Btor2CegarResponse`]
    /// shape: per-iteration records, a `terminated_with` reason, and the
    /// `{T,F,⊥}` verdict over the feasible cubes. `EF(cnt==0)` on this
    /// monotone counter is definite everywhere (T at cnt==0, F elsewhere), so
    /// it converges at iteration 0.
    #[tokio::test]
    async fn btor2_cegar_handler_symbolic_engine_cegar() {
        use crate::api::models::PredicateSpecRequest;
        // 2-bit saturating counter with an enable.
        let btor2 = "\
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
";
        let request = Btor2CegarRequest {
            content: btor2.to_string(),
            formula: "mu X. p or <> X".to_string(), // EF (cnt==0), bare diamond
            predicates: vec![PredicateSpecRequest {
                name: "p".to_string(),
                register: "cnt".to_string(),
                value: 0,
            }],
            controllable: vec![],
            predicate_source: None,
            max_iterations: None,
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec![],
            emit_ctxdsl: false,
            engine: Some("symbolic".to_string()),
        };

        let Json(out) = btor2_cegar_handler(Json(request))
            .await
            .expect("symbolic CEGAR endpoint should run");

        assert!(out.success);
        // The loop records at least the initial evaluation (iteration 0).
        assert!(!out.iterations.is_empty(), "loop records iteration 0");
        assert_eq!(out.iterations[0].iteration, 0);
        // Definite everywhere ⇒ converged, no ⊥.
        assert_eq!(out.terminated_with, "converged");
        assert_eq!(out.cells.unknown_cells, 0);
        // One predicate (cnt==0) ⇒ 2 feasible cubes ({cnt==0}, {cnt!=0}).
        let total = out.cells.true_cells + out.cells.false_cells + out.cells.unknown_cells;
        assert_eq!(total, 2, "verdict covers both feasible cubes; got {total}");
        assert!(out.cells.true_cells >= 1);
        assert!(
            out.warnings.iter().any(|w| w.contains("symbolic")),
            "symbolic path surfaces its caveat"
        );
    }

    /// CTXDSL Phase 2 (2026-06-22) — `emit_ctxdsl: true` returns the final
    /// refined cube model + the checked formula as a self-contained CTXDSL
    /// document in the response's `ctxdsl` field.
    #[tokio::test]
    async fn btor2_cegar_handler_emit_ctxdsl_returns_model_and_formula() {
        use crate::api::models::PredicateSpecRequest;
        let btor2 = "\
1 sort bitvec 2
2 state 2 burst
3 zero 2
4 init 2 2 3
5 const 2 01
6 sub 2 2 5
7 next 2 2 6
";
        let request = Btor2CegarRequest {
            content: btor2.to_string(),
            formula: "nu X. ([] X)".to_string(),
            predicates: vec![PredicateSpecRequest {
                name: "burst_zero".to_string(),
                register: "burst".to_string(),
                value: 0,
            }],
            controllable: vec![],
            predicate_source: None,
            max_iterations: Some(2),
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec![],
            emit_ctxdsl: true,
            engine: None,
        };
        let Json(out) = btor2_cegar_handler(Json(request))
            .await
            .expect("CEGAR endpoint runs with emit_ctxdsl");
        let ctxdsl = out
            .ctxdsl
            .expect("emit_ctxdsl=true ⇒ response carries the model CTXDSL");
        assert!(ctxdsl.contains("context "), "ctxdsl:\n{ctxdsl}");
        assert!(
            ctxdsl.contains("automaton lifted_kmts {"),
            "ctxdsl:\n{ctxdsl}"
        );
        assert!(ctxdsl.contains("mu_formulas {"), "ctxdsl:\n{ctxdsl}");
        assert!(
            ctxdsl.contains("formula checked_property {"),
            "ctxdsl:\n{ctxdsl}"
        );
        assert!(
            ctxdsl.contains("body = nu X. ([] X);"),
            "formula body must round-trip verbatim; ctxdsl:\n{ctxdsl}"
        );
    }

    /// M.6 parity (2026-06-20) — the CEGAR endpoint now accepts `config_values`
    /// (R-S8 symbolic init) and `may_edge_inference`, both previously CLI-only.
    /// A well-formed request with both set runs end-to-end.
    #[tokio::test]
    async fn btor2_cegar_handler_accepts_config_values_and_may_edge() {
        use crate::api::models::PredicateSpecRequest;
        let btor2 = "\
1 sort bitvec 2
2 state 2 burst
3 zero 2
4 init 2 2 3
5 const 2 01
6 sub 2 2 5
7 next 2 2 6
";
        let request = Btor2CegarRequest {
            content: btor2.to_string(),
            formula: "nu X. < true > X".to_string(),
            predicates: vec![PredicateSpecRequest {
                name: "burst_zero".to_string(),
                register: "burst".to_string(),
                value: 0,
            }],
            controllable: vec![],
            predicate_source: None,
            max_iterations: Some(4),
            must_edge_inference: None,
            may_edge_inference: Some("smt-all-pairs".to_string()),
            init_values: vec!["burst=0,1,2,3".to_string()],
            emit_ctxdsl: false,
            engine: None,
        };
        let Json(out) = btor2_cegar_handler(Json(request))
            .await
            .expect("CEGAR endpoint should accept config_values + may_edge_inference");
        assert!(out.success);
        assert!(!out.iterations.is_empty());
    }

    /// M.6 parity — a malformed `config_values` entry is a 400, not a panic.
    #[tokio::test]
    async fn btor2_cegar_handler_rejects_malformed_config_values() {
        use crate::api::models::PredicateSpecRequest;
        let btor2 = "1 sort bitvec 1\n2 state 1 r\n3 zero 1\n4 init 1 2 3\n5 next 1 2 3\n";
        let request = Btor2CegarRequest {
            content: btor2.to_string(),
            formula: "nu X. < true > X".to_string(),
            predicates: vec![PredicateSpecRequest {
                name: "r_zero".to_string(),
                register: "r".to_string(),
                value: 0,
            }],
            controllable: vec![],
            predicate_source: None,
            max_iterations: Some(2),
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec!["this is not valid".to_string()],
            emit_ctxdsl: false,
            engine: None,
        };
        let err = btor2_cegar_handler(Json(request))
            .await
            .expect_err("malformed config_values must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    /// mununu#459 — a `sv verify-auto` `config_values` entry whose VALUE is not a decimal u64
    /// (e.g. hex `0x1`) is a 400 that names the value, returned BEFORE the (heavy) lift — never a
    /// silent drop that verifies a different question than the one asked. (Unknown / non-input
    /// SIGNAL names are caught downstream against the model's real inputs; see
    /// `verify_auto::tests::config_pins_partition_applied_vs_unusable`.)
    /// 0.5 renamed `config_values` to `pins`. A client still sending the old key must get an
    /// error, not a run with its pins silently ignored (the mununu#459 class).
    #[test]
    fn an_sv_verify_auto_request_with_the_pre_0_5_key_is_refused() {
        use crate::api::models::SvVerifyAutoRequest;
        let err = serde_json::from_value::<SvVerifyAutoRequest>(serde_json::json!({
            "lift": {"source": "module m(input logic clk); endmodule\n"},
            "config_values": ["rst=1"],
        }))
        .expect_err("an unknown key is refused");
        assert!(err.to_string().contains("config_values"), "{err}");
    }

    #[test]
    fn sv_verify_auto_handler_rejects_hex_config_value() {
        use crate::api::models::SvVerifyAutoRequest;
        let request: SvVerifyAutoRequest = serde_json::from_value(serde_json::json!({
            "lift": {"source": "module m(input logic clk, input logic rst); endmodule\n"},
            "pins": ["rst=0x1"],
        }))
        .expect("request deserializes");
        let err = sv_verify_auto_handler_impl(request)
            .expect_err("a hex config_values value must be rejected, not silently dropped");
        match err {
            ApiError::BadRequest { details, .. } => assert!(
                details.as_deref().is_some_and(|d| d.contains("decimal")),
                "the 400 must explain the value is not a decimal u64: {details:?}"
            ),
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    /// mununu#725 — `POST /api/v1/sv/mutate` carries the lift-posture fields of
    /// `sv/verify-auto` (`lift_overrides`, `config_values`, `cutpoint`); a hex
    /// `config_values` value is a 400 BEFORE the lift, through the same parser.
    #[test]
    fn sv_mutate_handler_accepts_the_lift_posture_fields_and_rejects_hex_config_value() {
        use crate::api::models::SvMutateRequest;
        let request: SvMutateRequest = serde_json::from_value(serde_json::json!({
            "lift": {
                "source": "module m(input logic clk, input logic rst_ni); endmodule\n",
                "lift_overrides": [{"name": "prim_assert.sv", "content": "// shim\n"}],
                "cutpoints": ["must_refresh"],
            },
            "mutation": "stick:q",
            "pins": ["rst_ni=0x1"],
        }))
        .expect("request deserializes");
        assert_eq!(request.lift.cutpoints, vec!["must_refresh".to_string()]);
        assert_eq!(request.lift.lift_overrides.len(), 1);
        let err = sv_mutate_handler_impl(request)
            .expect_err("a hex config_values value must be rejected before the lift");
        match err {
            ApiError::BadRequest { details, .. } => assert!(
                details.as_deref().is_some_and(|d| d.contains("decimal")),
                "the 400 must explain the value is not a decimal u64: {details:?}"
            ),
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    /// cegar-extraction Stage 2 — the SV-direct CEGAR endpoint rejects an
    /// empty predicate set BEFORE invoking the (heavy) slang lift, so
    /// the guard is testable without the toolchain present.
    #[tokio::test]
    async fn sv_cegar_handler_rejects_empty_predicates() {
        let request = SvCegarRequest {
            lift: SvLiftRequest {
                source: "module m(input logic clk); endmodule\n".to_string(),
                ..Default::default()
            },
            formula: "nu X. < true > X".to_string(),
            predicates: vec![],
            controllable: vec![],
            predicate_source: None,
            max_iterations: Some(2),
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec![],
            emit_ctxdsl: false,
            engine: None,
        };
        let err = sv_cegar_handler(Json(request))
            .await
            .expect_err("empty predicates must be rejected before the lift");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    /// cegar-extraction Stage 2 — the SV-direct CEGAR endpoint lifts a real
    /// SV design (yosys-slang → flattened BTOR2) and runs the CEGAR loop
    /// end-to-end, returning the same trace shape as `/btor2/cegar`. Gated
    /// on the yosys toolchain (skips when absent, matching the yosys-test
    /// convention).
    #[tokio::test]
    async fn sv_cegar_handler_lifts_sv_and_runs_cegar() {
        // Skip when no yosys with `read_slang` is on PATH (CI-without-toolchain, a brew 0.59).
        if !crate::adapter::yosys::yosys_can_read_slang() {
            eprintln!("skip: yosys with read_slang not installed");
            return;
        }
        // A 2-bit down-counter register `burst`; clk/rst become inputs.
        let sv = "\
module ctr (input logic clk, input logic rst);
  logic [1:0] burst;
  always_ff @(posedge clk) begin
    if (rst) burst <= 2'd0;
    else burst <= burst - 2'd1;
  end
endmodule
";
        let request = SvCegarRequest {
            lift: SvLiftRequest {
                source: sv.to_string(),
                ..Default::default()
            },
            formula: "nu X. < true > X".to_string(),
            predicates: vec![PredicateSpecRequest {
                name: "burst_zero".to_string(),
                register: "burst".to_string(),
                value: 0,
            }],
            controllable: vec![],
            predicate_source: None,
            max_iterations: Some(4),
            must_edge_inference: None,
            may_edge_inference: None,
            init_values: vec![],
            emit_ctxdsl: false,
            engine: None,
        };
        let Json(out) = sv_cegar_handler(Json(request))
            .await
            .expect("SV-direct CEGAR should lift + run end-to-end");
        assert!(out.success);
        assert!(
            !out.iterations.is_empty(),
            "trace must record at least the initial iteration"
        );
        assert_eq!(out.iterations[0].iteration, 0);
        // Single predicate ⇒ 2 cubes; the verdict covers every cube.
        let total = out.cells.true_cells + out.cells.false_cells + out.cells.unknown_cells;
        assert_eq!(total, 2, "verdict must cover both cubes; got {total}");
        assert!(!out.final_predicates.is_empty());
    }

    /// R.6.7 / V.6 — when only `predicates` is set (no
    /// `controllable_inputs`), the controllability-aware path does
    /// not fire; the legacy BTOR2 adapter runs.
    #[tokio::test]
    async fn context_import_handler_skips_v6_path_without_controllable_inputs() {
        use crate::api::models::PredicateSpecRequest;
        let btor2 = "1 sort bitvec 1\n2 state 1 reg_a\n3 zero 1\n4 init 1 2 3\n5 next 1 2 3\n";
        let request = ContextImportRequest {
            content: btor2.to_string(),
            format: "btor2".to_string(),
            filename: Some("trivial.btor2".to_string()),
            sidecar: None,
            additional_sources: Vec::new(),
            predicates: vec![PredicateSpecRequest {
                name: "p".to_string(),
                register: "reg_a".to_string(),
                value: 0,
            }],
            controllable: Vec::new(), // <-- empty disables V.6 path
            sv_source_path: None,
            sidecar_path: None,
        };
        let Json(out) = context_import_handler(Json(request))
            .await
            .expect("legacy BTOR2 import should succeed");
        // Legacy BTOR2 adapter output — no V.6 summary marker.
        assert!(
            !out.ctxdsl.contains("controllability-aware lift summary"),
            "V.6 marker must NOT appear when controllable_inputs is empty; got: {}",
            out.ctxdsl
        );
    }

    #[tokio::test]
    async fn verify_project_handler_rejects_missing_config_and_toml() {
        let request = VerifyProjectRequest {
            config: None,
            config_toml: None,
            base_dir: ".".to_string(),
            cluster_similarity_floor: None,

            counterexample_max_steps: None,
        };
        let err = verify_project_handler(Json(request)).await.unwrap_err();
        match err {
            ApiError::BadRequest { message, .. } => {
                assert!(message.contains("missing"), "got: {message}");
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    // ---- memory_check_handler -----------------------------------------

    #[tokio::test]
    async fn memory_check_handler_accepts_config_toml_and_surfaces_warnings() {
        let toml_text = r#"
[project]
name = "MC"

[[sources]]
id = "mem"
adapter = "ctxdsl"
files = ["m.ctxdsl"]

[sources.memory_abstraction]
kind = "tracked_addresses"
tracked = ["x"]

[composition]
semantics = "asynchronous"
members = ["mem"]

[[properties]]
name = "p"
formula = "mem.x.fresh"
"#;
        let request = MemoryCheckRequest {
            config: None,
            config_toml: Some(toml_text.to_string()),
        };
        let Json(report) = memory_check_handler(Json(request))
            .await
            .expect("memory check should succeed");
        assert_eq!(report.postures.len(), 1);
        assert!(report.warnings.iter().any(|w| matches!(
            w,
            crate::verify::memory_check::MemoryCheckWarning::ValueMentionOnTrackedAddressesPosture { .. }
        )));
    }

    #[tokio::test]
    async fn memory_check_handler_rejects_both_config_and_config_toml() {
        let cfg = crate::verify::config::VerifyConfig::from_toml(
            r#"
[project]
name = "X"
[[sources]]
id = "x"
adapter = "ctxdsl"
files = ["x.ctxdsl"]
[composition]
semantics = "asynchronous"
members = ["x"]
"#,
        )
        .unwrap();
        let request = MemoryCheckRequest {
            config: Some(cfg),
            config_toml: Some("ignored".to_string()),
        };
        let err = memory_check_handler(Json(request)).await.unwrap_err();
        match err {
            ApiError::BadRequest { message, .. } => {
                assert!(message.contains("exactly one"), "got: {message}");
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn memory_check_handler_rejects_missing_config_and_toml() {
        let request = MemoryCheckRequest {
            config: None,
            config_toml: None,
        };
        let err = memory_check_handler(Json(request)).await.unwrap_err();
        match err {
            ApiError::BadRequest { message, .. } => {
                assert!(message.contains("missing"), "got: {message}");
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    /// The safety-portfolio endpoint decides a small reachable counter (the exact
    /// engine is enough — btormc/Pono may be absent) and reports the deciding engine.
    #[tokio::test]
    async fn btor2_verify_handler_decides_reachable_counter() {
        // 3-bit counter incrementing to `ones`; `bad = (c == 7)` is reachable.
        let btor2 = "1 sort bitvec 3\n2 zero 1\n3 state 1\n4 init 1 3 2\n5 one 1\n\
                     6 add 1 3 5\n7 next 1 3 6\n8 ones 1\n9 sort bitvec 1\n\
                     10 eq 9 3 8\n11 bad 10\n";
        let request = Btor2VerifyRequest {
            content: btor2.to_string(),
            faults: vec![],
            fault_warmup: None,
            target: None,
            witness: false,
            witness_max_k: None,
            timeout_ms: None,
            engine: None,
        };
        let Json(out) = btor2_verify_handler(Json(request))
            .await
            .expect("verify runs");
        // Canonical verdict: `bad` reachable ⇒ the safety property is VIOLATED. The
        // reachability detail (which engine found it) stays in `reachable_by`.
        assert_eq!(out.outcome, "violated", "outcome: {out:?}");
        // Which member decides first is a race (N5.5: ic3 and sat-bmc run beside exact and can
        // win on a loaded host), so the handler test holds the verdict and that a shipped member
        // decided it; exact deciding the counter alone is the exact engine's own test.
        assert!(
            !out.reachable_by.is_empty()
                && out.reachable_by.iter().all(|m| {
                    [
                        "exact", "native", "interp", "sat-bmc", "ic3", "btormc", "pono", "ric3",
                        "ric3-bmc",
                    ]
                    .contains(&m.as_str())
                }),
            "a shipped member decides the small reachable counter: {out:?}"
        );
        assert!(
            !out.contradiction,
            "no sound engine should disagree: {out:?}"
        );
    }

    /// 0.5 — `engine: "cube"` is the former `btor2 verify-safety` route on the same endpoint: the
    /// cube reports itself as the decider, never `exact`; an unknown engine name is a 400.
    #[tokio::test]
    async fn btor2_verify_handler_routes_the_cube_engine() {
        let btor2 = "1 sort bitvec 3\n2 zero 1\n3 state 1\n4 init 1 3 2\n5 one 1\n\
                     6 add 1 3 5\n7 next 1 3 6\n8 ones 1\n9 sort bitvec 1\n\
                     10 eq 9 3 8\n11 bad 10\n";
        let request = |engine: &str| Btor2VerifyRequest {
            content: btor2.to_string(),
            faults: vec![],
            fault_warmup: None,
            target: None,
            witness: false,
            witness_max_k: None,
            timeout_ms: None,
            engine: Some(engine.to_string()),
        };
        let Json(out) = btor2_verify_handler(Json(request("cube")))
            .await
            .expect("the cube runs");
        assert_ne!(out.outcome, "holds", "bad is reachable: {out:?}");
        assert!(!out.reachable_by.contains(&"exact".to_string()), "{out:?}");
        if out.outcome == "violated" {
            assert_eq!(out.reachable_by, vec!["cube".to_string()], "{out:?}");
        }
        let err = btor2_verify_handler(Json(request("bogus")))
            .await
            .expect_err("an unknown engine is refused");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    /// Malformed BTOR2 is a `BadRequest`, not a 500 — the parse guard runs before
    /// any engine work.
    #[tokio::test]
    async fn btor2_verify_handler_rejects_malformed_btor2() {
        let request = Btor2VerifyRequest {
            content: "this is not btor2".to_string(),
            faults: vec![],
            fault_warmup: None,
            target: None,
            witness: false,
            witness_max_k: None,
            timeout_ms: None,
            engine: None,
        };
        let err = btor2_verify_handler(Json(request))
            .await
            .expect_err("malformed BTOR2 must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    /// mununu#1045 → N5.4 — the API peer of `--timeout-ms --witness`: the request's wall bounds
    /// the call, and the trace is the deciding member's own, carried out of the portfolio and
    /// named by `trace_by` — here a counterexample 40 steps deep ships although the native
    /// re-derivation bound is 5 (before N5.4 this request shipped `trace: null`, "no path within
    /// 5 cycles"). No member's witness failed to replay.
    #[tokio::test]
    async fn btor2_verify_handler_ships_the_carried_trace_and_names_the_member() {
        // `cnt == 40` is 40 steps deep; the witness bound is 5.
        let btor2 = "1 sort bitvec 8\n2 sort bitvec 1\n3 state 1 cnt\n4 zero 1\n5 init 1 3 4\n\
                     6 one 1\n7 add 1 3 6\n8 next 1 3 7\n9 constd 1 40\n10 eq 2 3 9\n11 bad 10\n";
        let request = Btor2VerifyRequest {
            content: btor2.to_string(),
            faults: vec![],
            fault_warmup: None,
            target: None,
            witness: true,
            witness_max_k: Some(5),
            timeout_ms: Some(60_000),
            engine: None,
        };
        let Json(resp) = btor2_verify_handler(Json(request)).await.unwrap();
        assert_eq!(resp.outcome, "violated");
        assert!(
            resp.trace_replay_failed.is_empty(),
            "{:?}",
            resp.trace_replay_failed
        );
        let trace = resp.trace.expect("a carried trace (the deciding member's)");
        assert_eq!(trace.steps.len(), 41, "reset .. the frame where cnt == 40");
        let by = resp.trace_by.expect("the member that carried it");
        assert!(
            ["sat-bmc", "ic3", "btormc", "ric3", "ric3-bmc"].contains(&by.as_str()),
            "{by}"
        );
        assert_eq!(resp.trace_unavailable_within_k, None);
        assert_eq!(resp.trace_unavailable_reason, None);
    }

    // A 4-state staller: st 0=idle,1=req,3=stuck; 2=grant unreachable. req -> stuck ->
    // stuck forever ⇒ AG((st==1) → AF (st==2)) is VIOLATED.
    const LIVENESS_STALLER: &str = "\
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

    #[tokio::test]
    async fn btor2_verify_liveness_handler_decides_violated_staller() {
        let request = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            request: Some("st == 1".to_string()),
            grant: Some("st == 2".to_string()),
            ..Default::default()
        };
        let Json(out) = btor2_verify_liveness_handler(Json(request))
            .await
            .expect("verify-liveness runs");
        assert_eq!(out.outcome, "violated", "response: {out:?}");
        assert!(out.property.contains("AF"), "property echoed: {out:?}");
    }

    #[tokio::test]
    async fn btor2_verify_liveness_handler_rejects_relational_atom() {
        let request = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            request: Some("st == 1".to_string()),
            grant: Some("x == y".to_string()), // relational — out of the response fragment
            ..Default::default()
        };
        let err = btor2_verify_liveness_handler(Json(request))
            .await
            .expect_err("relational atom must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    #[tokio::test]
    async fn btor2_verify_liveness_all_handler_decides_violated_conjunction() {
        // The staller violates `st == 1 => st == 2`; a conjunction containing it is
        // violated regardless of the second (trivially-holding) conjunct.
        let request = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            responses: vec![
                "st == 1 => st == 2".to_string(),
                "st == 0 => st == 0".to_string(),
            ],
            ..Default::default()
        };
        let Json(out) = btor2_verify_liveness_handler(Json(request))
            .await
            .expect("verify-liveness --response runs");
        assert_eq!(out.outcome, "violated", "response: {out:?}");
        assert!(out.property.contains("&&"), "conjunction echoed: {out:?}");
    }

    /// mununu#1410 — a `violated` whose run may start from a register with no start value is a
    /// strict `unknown` on every form of the liveness route that takes atoms, and the note
    /// names the register; the same design with the register initialised keeps it strictly.
    #[tokio::test]
    async fn x1410_a_liveness_violated_from_a_free_start_is_a_strict_unknown_on_every_form() {
        use crate::run_verdict::{DeclaredInputs, RunVerdict, verb_for_cli};
        // `st` never changes: a request at its start value starves.
        const FREE: &str = "1 sort bitvec 1\n2 state 1 st\n3 next 1 2 2\n";
        let started = format!("{FREE}4 one 1\n5 init 1 2 4\n");
        let verb = verb_for_cli("btor2 verify-liveness").expect("a verdict verb");
        for (content, strict) in [(FREE, "unknown"), (started.as_str(), "violated")] {
            let pair = |fairness: &[&str]| Btor2VerifyLivenessRequest {
                content: content.to_string(),
                request: Some("st == 1".to_string()),
                grant: Some("st == 0".to_string()),
                fairness: fairness.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            };
            let (one, fair) = (pair(&[]), pair(&["st == 1"]));
            let all = Btor2VerifyLivenessRequest {
                content: content.to_string(),
                responses: vec!["st == 1 => st == 0".to_string()],
                ..Default::default()
            };
            for (form, request) in [("one", one), ("fairness", fair), ("responses", all)] {
                let Json(out) = btor2_verify_liveness_handler(Json(request))
                    .await
                    .unwrap_or_else(|e| panic!("{form}: {e:?}"));
                assert_eq!(out.outcome, "violated", "{form}: {out:?}");
                let report = serde_json::to_value(&out).expect("json");
                let v = RunVerdict::derive(&report, &DeclaredInputs::rtl(verb, &[], &[]));
                assert_eq!(v.strict_outcome.as_str(), strict, "{form}: {out:?}");
                assert_eq!(
                    report["lift_notes"].as_array().is_some_and(|notes| notes
                        .iter()
                        .any(|n| n["kind"] == "property-reads-free-start"
                            && n["items"] == serde_json::json!(["st"]))),
                    strict == "unknown",
                    "{form}: {out:?}"
                );
            }
        }
    }

    /// 0.5 — one liveness route: a fairness-assumed response and the conflicting combinations.
    #[tokio::test]
    async fn the_merged_liveness_route_takes_fairness_and_refuses_conflicts() {
        let fair = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            request: Some("st == 1".to_string()),
            grant: Some("st == 2".to_string()),
            fairness: vec!["st == 0".to_string()],
            ..Default::default()
        };
        let Json(out) = btor2_verify_liveness_handler(Json(fair))
            .await
            .expect("fairness runs");
        assert!(out.property.starts_with("(GF (st == 0))"), "{out:?}");
        let both = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            request: Some("st == 1".to_string()),
            grant: Some("st == 2".to_string()),
            responses: vec!["st == 1 => st == 2".to_string()],
            ..Default::default()
        };
        assert!(btor2_verify_liveness_handler(Json(both)).await.is_err());
        let justice_with_atoms = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            request: Some("st == 1".to_string()),
            justice: true,
            ..Default::default()
        };
        assert!(
            btor2_verify_liveness_handler(Json(justice_with_atoms))
                .await
                .is_err()
        );
        let none = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            ..Default::default()
        };
        assert!(btor2_verify_liveness_handler(Json(none)).await.is_err());
    }

    #[tokio::test]
    async fn btor2_verify_liveness_all_handler_rejects_missing_arrow() {
        let request = Btor2VerifyLivenessRequest {
            content: LIVENESS_STALLER.to_string(),
            responses: vec!["st == 1 st == 2".to_string()], // no `=>`
            ..Default::default()
        };
        let err = btor2_verify_liveness_handler(Json(request))
            .await
            .expect_err("a response without `=>` must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    /// mununu#1384 — `ladder_stop` crosses the API when the cube ladder answers `unknown`, with
    /// and without `refine`; and under `refine` a target that is not a register comparison is the
    /// bad request it is without it (it was a 200 with `unknown`).
    #[tokio::test]
    async fn x1384_the_recoverability_response_says_where_the_ladder_stopped() {
        const MEM_READ: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 sort array 2 1\n\
                                4 state 3 mem\n5 zero 1\n6 state 1 st\n7 init 1 6 5\n\
                                9 next 3 4 4\n10 input 3 seed\n11 init 3 4 10\n\
                                12 input 2 a\n13 read 1 4 12\n14 next 1 6 13\n";
        let request = |target: &str, refine: bool| Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: MEM_READ.to_string(),
            target: target.to_string(),
            predicates: Vec::new(),
            refine,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        for refine in [false, true] {
            let Json(out) = btor2_verify_recoverability_handler(Json(request("st != 0", refine)))
                .await
                .expect("verify-recoverability runs");
            assert_eq!(out.outcome, "unknown", "refine={refine}: {out:?}");
            assert_eq!(
                out.engine.as_deref(),
                Some("cube-ladder"),
                "refine={refine}"
            );
            let stop = out.ladder_stop.as_deref().unwrap_or_default();
            assert!(
                stop.contains("uses another operator"),
                "refine={refine}: {stop}"
            );
            let refused =
                btor2_verify_recoverability_handler(Json(request("not an atom", refine))).await;
            assert!(
                matches!(&refused, Err(ApiError::BadRequest { message, .. })
                    if message.contains("not a register-comparison atom")),
                "refine={refine}: {:?}",
                refused.map(|Json(out)| out.outcome)
            );
        }
    }

    // The staller's `stuck` state is an absorbing trap ⇒ AG EF (st==0) is VIOLATED
    // (from stuck you can never get back to idle).
    #[tokio::test]
    async fn btor2_verify_recoverability_handler_detects_absorbing_trap() {
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: LIVENESS_STALLER.to_string(),
            target: "st == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect("verify-recoverability runs");
        assert_eq!(out.outcome, "violated", "response: {out:?}");
        assert_eq!(out.property, "AG EF (st == 0)");
        assert!(out.refinement.is_none(), "no refinement without `refine`");
        // The attribution rides along: a 2-bit trap is the exact engine's, on either ladder stage,
        // and the exact engine did not abstain — so no `exact_abstention`.
        let engine = out.engine.as_deref().expect("the verb names who decided");
        assert!(
            engine == "exact" || engine == "exact-reach-restricted",
            "a 2-bit staller is the exact engine's: {engine}"
        );
        assert!(out.exact_abstention.is_none(), "response: {out:?}");
    }

    /// A declared reset establishes the post-reset start state. The trap `st == 3` is reachable
    /// only as an initial state (from reset the design stays at 0), so with the start state free
    /// `AG EF (st == 0)` is refuted from a state the design never occupies. mununu#1342 — a pin
    /// on the reset is a tie and writes no start state: that refutation is what it gives.
    #[tokio::test]
    async fn a_declared_reset_starts_recoverability_from_the_reset_state() {
        const TRAP_ONLY_AT_POWER_UP: &str = "1 sort bitvec 1\n2 input 1 rst_n\n3 sort bitvec 2\n\
4 state 3 st\n5 zero 3\n6 const 3 11\n7 eq 1 4 6\n8 ite 3 7 6 5\n9 ite 3 2 8 5\n10 next 3 4 9\n";
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: vec!["rst_n=low".to_string()],
            content: TRAP_ONLY_AT_POWER_UP.to_string(),
            target: "st == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect("runs");
        assert_eq!(
            out.outcome, "holds",
            "from reset the trap is unreachable: {out:?}"
        );
        assert!(out.pins.is_empty(), "a declared reset is no pin: {out:?}");
        let pinned = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: TRAP_ONLY_AT_POWER_UP.to_string(),
            target: "st == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: vec!["rst_n=1".to_string()],
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(pinned))
            .await
            .expect("runs");
        assert_eq!(
            out.outcome, "violated",
            "a pin writes no start state: `st` may start in the trap: {out:?}"
        );
    }

    /// mununu#1342 — no verb takes an input for a reset unless the request declares it. The
    /// fixtures read `rst_req`, a functional request input whose mux has the shape the old
    /// inference took for an active-low reset (`ite(rst_req, …, 0)`): it was held at 1 on
    /// `check-fsm` and in the game posture, and a `--pin` on it wrote a post-reset start state.
    /// What varies is the reader; on each the input is now free until declared, and declared it
    /// is held. The requests are built from JSON, so the test builds against the parent too.
    #[tokio::test]
    async fn x1342_an_input_named_like_a_reset_is_free_on_every_reader_until_it_is_declared() {
        // `check-fsm`: once `busy` is set (by `go`, while `rst_req` is high), `r2` steps
        // 0 → 1 → 2 → 3 (illegal: `r2 | 1` from 2) whenever `rst_req` is low; with `busy`
        // clear it loads 0 there; it holds while `rst_req` is high. Declared, the reset phase
        // leaves `busy` at its initializer and `r2` at 0, and the run holds `rst_req` high
        // (mununu#1448: the declared reset is applied until the design settles, so a fixture
        // whose "reset" level walks the register to 3 would start there).
        const FSM: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_req\n4 input 1 go\n\
5 state 1 busy\n6 zero 1\n7 init 1 5 6\n8 or 1 5 4\n9 ite 1 3 8 5\n10 next 1 5 9\n\
11 state 2 r2\n12 zero 2\n13 init 2 11 12\n14 one 2\n15 constd 2 2\n16 eq 1 11 12\n\
17 eq 1 11 14\n18 or 2 11 14\n19 ite 2 17 15 18\n20 ite 2 16 14 19\n21 ite 2 5 20 12\n\
22 ite 2 3 11 21\n23 next 2 11 22\n";
        let fsm = |resets: &[&str]| {
            serde_json::from_value::<Btor2CheckFsmRequest>(serde_json::json!({
                "content": FSM, "resets": resets,
            }))
            .expect("a check-fsm request")
        };
        let r2 = |out: &Btor2CheckFsmResponse| {
            out.registers
                .iter()
                .find(|r| r.register == "r2")
                .map(|r| r.outcome.clone())
        };
        let Json(free) = btor2_check_fsm_handler(Json(fsm(&[]))).await.expect("runs");
        assert_eq!(
            r2(&free).as_deref(),
            Some("violated"),
            "`rst_req` is free: `r2` reaches 3: {free:?}"
        );
        let Json(held) = btor2_check_fsm_handler(Json(fsm(&["rst_req=low"])))
            .await
            .expect("runs");
        assert_eq!(
            r2(&held).as_deref(),
            Some("holds"),
            "declared, it is held: {held:?}"
        );

        // `verify-recoverability`: `q` has no start value and holds while `rst_req` is high. A
        // pin is a tie: `q` may start at 1 and stay there. Declared, the run starts from the
        // state the reset leaves, 0.
        const REC: &str = "1 sort bitvec 1\n2 input 1 rst_req\n3 state 1 q\n4 zero 1\n5 ite 1 2 3 4\n6 next 1 3 5\n";
        let rec = |pins: &[&str], resets: &[&str]| {
            serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
                "content": REC, "target": "q == 0", "pins": pins, "resets": resets,
            }))
            .expect("a recoverability request")
        };
        let Json(pinned) = btor2_verify_recoverability_handler(Json(rec(&["rst_req=1"], &[])))
            .await
            .expect("runs");
        assert_eq!(
            pinned.outcome, "violated",
            "a pin writes no start: {pinned:?}"
        );
        let Json(declared) = btor2_verify_recoverability_handler(Json(rec(&[], &["rst_req=low"])))
            .await
            .expect("runs");
        assert_eq!(declared.outcome, "holds", "{declared:?}");
        // A partition over the declared reset is refused: the reset is held, nothing is left to
        // partition over (it used to decide every cell on the same model).
        let over_reset =
            serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
                "content": REC, "target": "q == 0", "resets": ["rst_req=low"],
                "partitions": ["rst_req=0,1"],
            }))
            .expect("a recoverability request");
        assert!(
            matches!(
                btor2_verify_recoverability_handler(Json(over_reset)).await,
                Err(ApiError::BadRequest { .. })
            ),
            "a partition over a declared reset is a bad request"
        );

        // `game` with the clock-and-reset posture: `st' = rst_req ? c : 0`. Free, the environment
        // holds `rst_req` low and the controller never sets `st`.
        const GAME: &str = "1 sort bitvec 1\n2 input 1 c\n3 input 1 rst_req\n4 state 1 st\n\
5 zero 1\n6 init 1 4 5\n7 ite 1 3 2 5\n8 next 1 4 7\n";
        let game = |resets: &[&str]| {
            serde_json::from_value::<Btor2GameRequest>(serde_json::json!({
                "content": GAME, "good": "st == 1", "controllable": ["c"],
                "assume_clock_reset": true, "resets": resets,
            }))
            .expect("a game request")
        };
        let Json(free) = btor2_game_handler(Json(game(&[]))).await.expect("runs");
        assert!(!free.realizable, "the environment holds `rst_req` low");
        let Json(held) = btor2_game_handler(Json(game(&["rst_req=low"])))
            .await
            .expect("runs");
        assert!(held.realizable, "declared, it is the posture's");
    }

    /// mununu#1431 — what the start state of a run under a declared reset means changed for a
    /// register with a declaration initializer: it starts at the value the reset gives it. One
    /// fixture through the place every reader holds a declared reset at
    /// (`hold_declared_resets`: `check-fsm`, the CDC lint and the routes below call it) and
    /// through the two `btor2` verdict routes that take a declaration; the `sv` routes read
    /// the same model after the lift, in the image.
    ///
    /// `q` has the initializer 0; the reset loads 3; out of reset it counts up to 2 and stops,
    /// and it never leaves 3. From the initializer `q` is never 3; from the reset it is always 3.
    #[tokio::test]
    async fn x1431_every_reader_of_the_start_state_starts_the_register_at_its_reset_value() {
        const U1: &str = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 rst_n\n4 input 1 step\n\
5 sort bitvec 2\n6 const 5 00\n7 state 5 q\n8 init 5 7 6\n10 const 5 11\n11 const 5 01\n\
12 add 5 7 11\n13 const 5 10\n14 ult 1 7 13\n15 and 1 4 14\n16 ite 5 15 12 7\n\
17 ite 5 3 16 10\n18 next 5 7 17\n";

        // The one place every reader holds a declared reset.
        let held = crate::adapter::btor2::reset_init::hold_declared_resets(
            U1,
            &[("rst_n".into(), 1)],
            &[],
        )
        .expect("the declaration names an input")
        .btor2;
        let file = crate::adapter::btor2::parser::parse(&held).expect("parses");
        let starts = crate::adapter::btor2::bit_blast::start_constants(&file);
        assert_eq!(
            starts
                .get(&7)
                .map(|v| v.to_biguint().to_string())
                .as_deref(),
            Some("3"),
            "`q` starts at its reset value:\n{held}"
        );

        // `verify-recoverability`: `AG EF (q == 3)`. Declared, the run starts at 3 and stays
        // (it was `violated`: from the initializer 0, `q` never reaches 3). Pinned, the run
        // starts at the initializer: `violated`, and the note names the pin.
        let rec = |pins: &[&str], resets: &[&str]| {
            serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
                "content": U1, "target": "q == 3", "pins": pins, "resets": resets,
            }))
            .expect("a recoverability request")
        };
        let Json(declared) = btor2_verify_recoverability_handler(Json(rec(&[], &["rst_n=low"])))
            .await
            .expect("runs");
        assert_eq!(declared.outcome, "holds", "{declared:?}");
        let Json(pinned) = btor2_verify_recoverability_handler(Json(rec(&["rst_n=1"], &[])))
            .await
            .expect("runs");
        assert_eq!(
            pinned.outcome, "violated",
            "a pin writes no start: {pinned:?}"
        );
        // The same with the target the initializer satisfies for ever: a HOLDS that is not a
        // result about the design after reset, said in a note the strict reading takes.
        let below = serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
            "content": U1, "target": "q != 3", "pins": ["rst_n=1"],
        }))
        .expect("a recoverability request");
        let Json(pinned) = btor2_verify_recoverability_handler(Json(below))
            .await
            .expect("runs");
        assert_eq!(pinned.outcome, "holds", "{pinned:?}");
        let body = serde_json::to_value(&pinned).expect("serialises");
        assert!(
            body["lift_notes"]
                .as_array()
                .is_some_and(|notes| notes
                    .iter()
                    .any(|n| n["kind"]
                        == crate::adapter::btor2::held_in_reset::RESET_TIED_NOT_DECLARED)),
            "{body}"
        );

        // `game`: `good` is `q == 3`. From the reset the design is there and stays; from the
        // initializer it never is, whatever `step` does.
        let game = |resets: &[&str]| {
            serde_json::from_value::<Btor2GameRequest>(serde_json::json!({
                "content": U1, "good": "q == 3", "controllable": ["step"],
                "assume_clock_reset": true, "resets": resets,
            }))
            .expect("a game request")
        };
        let Json(declared) = btor2_game_handler(Json(game(&["rst_n=low"])))
            .await
            .expect("runs");
        assert!(declared.realizable, "from the reset `q` is 3 and stays");
    }

    /// The fixtures of the two mununu#1448 tests. `q` has the initializer 0; the reset loads
    /// 3; out of reset it counts up to 2 and stops, and it never leaves 3. In
    /// `synchronised` the reset reaches `q` through two flops; in `scan_mux` through a mux
    /// that `test_mode` selects.
    fn x1448_fixtures() -> (String, String) {
        const COUNTER: &str = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 rst_n\n4 input 1 step\n\
5 sort bitvec 2\n6 const 5 00\n7 state 5 q\n8 init 5 7 6\n10 const 5 11\n11 const 5 01\n\
12 add 5 7 11\n13 const 5 10\n14 ult 1 7 13\n15 and 1 4 14\n16 ite 5 15 12 7\n";
        let synchronised = format!(
            "{COUNTER}20 state 1 s1\n21 state 1 s2\n22 one 1\n23 init 1 20 22\n\
24 init 1 21 22\n25 next 1 20 3\n26 next 1 21 20\n27 ite 5 21 16 10\n28 next 5 7 27\n"
        );
        let scan_mux = format!(
            "{COUNTER}20 input 1 test_mode\n21 input 1 scan_rst_n\n22 ite 1 20 21 3\n\
23 ite 5 22 16 10\n24 next 5 7 23\n"
        );
        (synchronised, scan_mux)
    }

    /// mununu#1448, the reproducer — through the two `btor2` verdict routes that take a
    /// declaration, with requests built from JSON so the test builds against the parent too.
    /// `verify-recoverability`, `AG EF (q == 3)`, with `test_mode` pinned to 0: the run starts
    /// at 3 and stays (it was `violated`: the start state was built before the pin was tied,
    /// so `q` did not start at its reset value, and with the scan path pinned off nothing
    /// brings it to 3). `game`, `good` = `q == 3`, behind the synchroniser: from the settled
    /// reset the design is there and stays (it was unrealisable: the run started at the
    /// initializer with the reset still in the synchroniser).
    #[tokio::test]
    async fn x1448_a_pin_is_tied_and_the_reset_goes_through_before_the_run_starts() {
        let (synchronised, scan_mux) = x1448_fixtures();
        let rec = serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
            "content": scan_mux, "target": "q == 3", "pins": ["test_mode=0"],
            "resets": ["rst_n=low"],
        }))
        .expect("a recoverability request");
        let Json(pinned) = btor2_verify_recoverability_handler(Json(rec))
            .await
            .expect("runs");
        assert_eq!(pinned.outcome, "holds", "{pinned:?}");

        let game = serde_json::from_value::<Btor2GameRequest>(serde_json::json!({
            "content": synchronised, "good": "q == 3", "controllable": ["step"],
            "assume_clock_reset": true, "resets": ["rst_n=low"],
        }))
        .expect("a game request");
        let Json(declared) = btor2_game_handler(Json(game)).await.expect("runs");
        assert!(
            declared.realizable,
            "from the settled reset `q` is 3 and stays"
        );
    }

    /// mununu#1448 — what the start state of a run under a declared reset means changed again:
    /// it is the state the reset leaves once the design has settled, with the pins tied
    /// first. Two fixtures through the place every reader holds a declared reset at
    /// (`hold_declared_resets`: `check-fsm`, the CDC lint and the routes call it) and through
    /// `verify-recoverability`; the two verdict routes are in the test above, and the `sv`
    /// routes read the same model after the lift, in the image
    /// (`e2e_x1448_the_reset_is_applied_until_the_design_settles`).
    #[tokio::test]
    async fn x1448_every_reader_of_the_start_state_starts_from_the_settled_reset() {
        let (synchronised, scan_mux) = x1448_fixtures();
        let start_of_q = |model: &str, pins: &[(String, u64)]| -> Option<String> {
            let held = crate::adapter::btor2::reset_init::hold_declared_resets(
                model,
                &[("rst_n".into(), 1)],
                pins,
            )
            .expect("the declaration names an input")
            .btor2;
            let file = crate::adapter::btor2::parser::parse(&held).expect("parses");
            crate::adapter::btor2::bit_blast::start_constants(&file)
                .get(&7)
                .map(|v| v.to_biguint().to_string())
        };
        // The one place every reader holds a declared reset.
        assert_eq!(
            start_of_q(&synchronised, &[]).as_deref(),
            Some("3"),
            "the reset goes through the two flops before the run starts"
        );
        assert_eq!(
            start_of_q(&scan_mux, &[("test_mode".into(), 0)]).as_deref(),
            Some("3"),
            "the pin is tied before the reset is applied"
        );
        assert_eq!(
            start_of_q(&scan_mux, &[]),
            None,
            "with the select free the reset phase does not decide: any value"
        );

        // `verify-recoverability`, `AG EF (q == 3)`, with the select free: `q` starts at any
        // value, and the report says which register the declared reset left open. (The
        // verdict is `holds`: with `test_mode` free the run can assert the scan reset.)
        let rec = |model: &str| {
            serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
                "content": model, "target": "q == 3", "resets": ["rst_n=low"],
            }))
            .expect("a recoverability request")
        };
        let Json(free) = btor2_verify_recoverability_handler(Json(rec(&scan_mux)))
            .await
            .expect("runs");
        assert_eq!(free.outcome, "holds", "{free:?}");
        let body = serde_json::to_value(&free).expect("serialises");
        assert!(
            body["lift_notes"]
                .as_array()
                .is_some_and(|notes| notes.iter().any(|n| {
                    n["kind"] == "free-start-values"
                        && n["summary"]
                            .as_str()
                            .is_some_and(|s| s.contains("the declared reset"))
                })),
            "{body}"
        );
        let Json(behind) = btor2_verify_recoverability_handler(Json(rec(&synchronised)))
            .await
            .expect("runs");
        assert_eq!(behind.outcome, "holds", "{behind:?}");
    }

    /// mununu#1468, the reproducer, and the sweep of the readers of the reset phase: one
    /// fixture through the `btor2` routes that hold a declared reset, with requests built from
    /// JSON so the test builds against the parent too. The fixture: `st`, a 2-bit register
    /// the reset clears; `t`, a toggle with an initializer that runs while the reset is held
    /// (the design does not settle); `stuck`, a register nothing resets or initialises; `mem`,
    /// a memory the reset writes.
    ///
    /// | reader | what it says | before |
    /// |---|---|---|
    /// | `verify-recoverability`, target over `stuck` | `violated`; `reset-not-settled` and `property-reads-free-start` in `lift_notes`; strict `unknown` | `violated`, neither note, strict `violated` |
    /// | `verify-recoverability`, target over `st` | no `property-reads-free-start`: the reset writes `st` | the same |
    /// | `check-fsm` | `reset-not-settled` in `lift_notes` | no note |
    /// | `game` (`st != 3`) | realizable from the reset state; it carries no note of the phase (open) | the same |
    /// | `verify-recoverability` behind a divider-gated copy of the reset, the wrong level | `unknown` (`held-in-reset`) | `holds` |
    /// | the same, the right level | `holds` | `holds` |
    #[tokio::test]
    async fn x1468_every_btor2_reader_of_the_reset_phase_says_how_it_ended() {
        const FIXTURE: &str = "1 sort bitvec 1\n2 input 1 rst_n\n3 input 1 go\n4 sort bitvec 2\n\
5 state 4 st\n6 zero 4\n7 one 4\n8 add 4 5 7\n9 constd 4 2\n10 ult 1 5 9\n11 and 1 3 10\n\
12 ite 4 11 8 5\n13 ite 4 2 12 6\n14 next 4 5 13\n15 state 1 t\n16 zero 1\n17 init 1 15 16\n\
18 not 1 15\n19 next 1 15 18\n20 state 1 stuck\n21 or 1 20 3\n22 next 1 20 21\n\
23 sort array 4 4\n24 state 23 mem\n25 init 23 24 6\n26 ones 4\n27 write 23 24 7 26\n\
28 ite 23 2 24 27\n29 next 23 24 28\n";
        let rec = |model: &str, target: &str, reset: &str| {
            serde_json::from_value::<Btor2VerifyRecoverabilityRequest>(serde_json::json!({
                "content": model, "target": target, "resets": [reset],
            }))
            .expect("a recoverability request")
        };
        let kinds = |body: &serde_json::Value| -> Vec<String> {
            body["lift_notes"]
                .as_array()
                .map(|notes| {
                    notes
                        .iter()
                        .filter_map(|n| n["kind"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let strict = |body: &serde_json::Value| -> String {
            let verb = crate::run_verdict::verb_for_cli("btor2 verify-recoverability")
                .expect("a verdict verb");
            crate::run_verdict::RunVerdict::derive(
                body,
                &crate::run_verdict::DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]),
            )
            .strict_outcome
            .as_str()
            .to_string()
        };

        let Json(open) =
            btor2_verify_recoverability_handler(Json(rec(FIXTURE, "stuck == 0", "rst_n=low")))
                .await
                .expect("runs");
        assert_eq!(open.outcome, "violated", "{open:?}");
        let body = serde_json::to_value(&open).expect("serialises");
        let noted = kinds(&body);
        for kind in ["reset-not-settled", "property-reads-free-start"] {
            assert!(noted.iter().any(|k| k == kind), "`{kind}`: {noted:?}");
        }
        assert_eq!(strict(&body), "unknown", "{body}");

        let Json(reset) =
            btor2_verify_recoverability_handler(Json(rec(FIXTURE, "st == 0", "rst_n=low")))
                .await
                .expect("runs");
        let body = serde_json::to_value(&reset).expect("serialises");
        let noted = kinds(&body);
        assert!(noted.iter().any(|k| k == "reset-not-settled"), "{noted:?}");
        assert!(
            !noted.iter().any(|k| k == "property-reads-free-start"),
            "{noted:?}"
        );

        let fsm = serde_json::from_value::<Btor2CheckFsmRequest>(serde_json::json!({
            "content": FIXTURE, "resets": ["rst_n=low"],
        }))
        .expect("a check-fsm request");
        let Json(scan) = btor2_check_fsm_handler(Json(fsm)).await.expect("runs");
        let body = serde_json::to_value(&scan).expect("serialises");
        assert!(
            kinds(&body).iter().any(|k| k == "reset-not-settled"),
            "{body}"
        );

        let game = serde_json::from_value::<Btor2GameRequest>(serde_json::json!({
            "content": FIXTURE, "good": "st != 3", "controllable": ["go"],
            "assume_clock_reset": true, "resets": ["rst_n=low"],
        }))
        .expect("a game request");
        let Json(game) = btor2_game_handler(Json(game)).await.expect("runs");
        assert!(game.realizable, "from the reset state `st` is 0");

        // `div <= div + 1; if (div == 0) rst_s <= rst_n;`, and `cnt` is cleared while
        // `!rst_s`, counts under `en` otherwise.
        const DIVIDER: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst_n\n4 input 1 en\n\
5 state 2 div\n6 one 2\n7 add 2 5 6\n8 next 2 5 7\n9 zero 2\n10 eq 1 5 9\n11 state 1 rst_s\n\
12 ite 1 10 3 11\n13 next 1 11 12\n30 state 2 cnt\n31 zero 2\n32 one 2\n33 add 2 30 32\n\
34 ite 2 4 33 30\n35 ite 2 11 34 31\n36 next 2 30 35\n";
        let Json(wrong) =
            btor2_verify_recoverability_handler(Json(rec(DIVIDER, "cnt == 0", "rst_n=high")))
                .await
                .expect("runs");
        assert_eq!(wrong.outcome, "unknown", "{wrong:?}");
        let body = serde_json::to_value(&wrong).expect("serialises");
        assert!(kinds(&body).iter().any(|k| k == "held-in-reset"), "{body}");
        let Json(right) =
            btor2_verify_recoverability_handler(Json(rec(DIVIDER, "cnt == 0", "rst_n=low")))
                .await
                .expect("runs");
        assert_eq!(right.outcome, "holds", "{right:?}");
    }

    /// A trap only the reset clears: with `rst_n` free every state recovers by pulsing it, so
    /// `AG EF (trapped == 0)` holds; pinned inactive (`pins: ["rst_n=1"]`), one `go` traps the
    /// design for good. The pin reaches the canonical verdict, not only a partition cell, and is
    /// echoed; the refutation carries its trace; a pin that names no input is refused.
    #[tokio::test]
    async fn a_pinned_reset_decides_recoverability_out_of_reset() {
        const RESET_ONLY_ESCAPE: &str = "1 sort bitvec 1\n2 input 1 rst_n\n3 input 1 go\n\
4 state 1 trapped\n5 zero 1\n6 init 1 4 5\n7 or 1 4 3\n8 ite 1 2 7 5\n9 next 1 4 8\n";
        let request = |pins: &[&str]| Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: RESET_ONLY_ESCAPE.to_string(),
            target: "trapped == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: pins.iter().map(|p| p.to_string()).collect(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let Json(free) = btor2_verify_recoverability_handler(Json(request(&[])))
            .await
            .expect("runs");
        assert_eq!(free.outcome, "holds", "the reset escape: {free:?}");
        assert!(free.pins.is_empty());
        assert!(free.trace.is_none(), "a HOLDS has no counterexample");
        let Json(pinned) = btor2_verify_recoverability_handler(Json(request(&["rst_n=1"])))
            .await
            .expect("runs");
        assert_eq!(
            pinned.outcome, "violated",
            "out of reset the trap is closed: {pinned:?}"
        );
        assert_eq!(pinned.pins, ["rst_n=1"]);
        // The refutation carries the exact engine's witness: reset into the trap, then the cycle
        // the run stays in, where the target `trapped == 0` never holds again.
        let trace = pinned
            .trace
            .as_ref()
            .expect("a refuted AG EF carries its witness");
        let loop_start = trace.loop_start.expect("the witness ends in a cycle");
        let trapped = |step: &crate::trace::TraceStep| {
            step.state
                .iter()
                .find(|c| c.register == "trapped")
                .and_then(|c| c.value)
        };
        assert!(
            trace.steps[loop_start..]
                .iter()
                .all(|s| trapped(s) == Some(1)),
            "{trace:?}"
        );
        assert!(
            btor2_verify_recoverability_handler(Json(request(&["rst=1"])))
                .await
                .is_err(),
            "a pin that names no input must not leave the reset free"
        );
    }

    /// `refine: true` carries a structured refinement alongside the verdict (refined-verdicts
    /// Phase 0). A stuck-at-0 flag can never recover to 1, so the target is flagged `vacuous`.
    #[tokio::test]
    async fn btor2_verify_recoverability_refine_flags_vacuous_target() {
        const STUCK: &str =
            "1 sort bitvec 1\n2 state 1 flag\n3 zero 1\n4 init 1 2 3\n5 next 1 2 3\n";
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: STUCK.to_string(),
            target: "flag == 1".to_string(),
            predicates: Vec::new(),
            refine: true,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect("verify-recoverability --refine runs");
        assert_ne!(out.outcome, "holds");
        let refinement = out.refinement.expect("refine returns a refinement");
        let vac = refinement.vacuous.expect("unreachable target is vacuous");
        assert!(vac.good_unreachable);
    }

    /// `config_values` carries a config-partition (refined-verdicts capability A): `busy` recovers
    /// unless `mode == 3`, so the partition holds for mode ∈ {0,1,2} and violates for mode == 3.
    #[tokio::test]
    async fn btor2_verify_recoverability_config_values_partitions_the_verdict() {
        const MODE_DEP: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 start\n4 input 2 mode\n\
5 state 1 busy\n6 zero 1\n7 init 1 5 6\n8 const 2 11\n9 eq 1 4 8\n10 not 1 5\n11 and 1 3 10\n\
12 and 1 5 9\n13 or 1 11 12\n14 next 1 5 13\n";
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: MODE_DEP.to_string(),
            target: "busy == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: vec!["mode=0,1,2,3".to_string()],
            discover_assumptions: false,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect("verify-recoverability --partition runs");
        let part = out
            .refinement
            .and_then(|r| r.config_partition)
            .expect("config_values yields a config_partition");
        assert_eq!(part.holds.len(), 3, "mode ∈ {{0,1,2}} HOLD");
        assert_eq!(part.violated, vec![vec![("mode".to_string(), 3)]]);
    }

    #[tokio::test]
    async fn btor2_verify_recoverability_discover_assumptions_finds_enabling_hold() {
        // IDLE(0) --go--> WORK(1); WORK --en=0--> FAULT(2, absorbing) / --en=1--> IDLE. Free-input the
        // FAULT trap is reachable ⇒ VIOLATED; held `en==1` keeps it unreachable ⇒ a non-vacuous HOLDS.
        const EN_TRAP: &str = "1 sort bitvec 2\n2 sort bitvec 1\n3 input 2 en\n4 input 2 go\n\
5 state 1 st\n6 zero 1\n7 init 1 5 6\n8 one 1\n9 constd 1 2\n10 eq 2 5 6\n11 eq 2 5 8\n\
13 ite 1 4 8 6\n14 ite 1 3 6 9\n15 ite 1 11 14 9\n16 ite 1 10 13 15\n17 next 1 5 16\n";
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: EN_TRAP.to_string(),
            target: "st == 0".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: true,
        };
        let Json(out) = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect("verify-recoverability --discover-assumptions runs");
        assert_eq!(
            out.outcome, "violated",
            "canonical verdict is unchanged (conditional-only)"
        );
        let holds_under = out.refinement.map(|r| r.holds_under).unwrap_or_default();
        assert!(
            holds_under
                .iter()
                .any(|a| a.phi == "en == 1" && a.non_vacuous),
            "discovers the enabling assumption en == 1: {holds_under:?}"
        );
    }

    #[tokio::test]
    async fn btor2_verify_recoverability_handler_rejects_malformed_target() {
        let request = Btor2VerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            content: LIVENESS_STALLER.to_string(),
            target: "definitely not an atom".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let err = btor2_verify_recoverability_handler(Json(request))
            .await
            .expect_err("malformed target must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    // A 3-bit sparse FSM (enum Idle=1, Busy=2, Done=4) with a COMPUTED illegal-encoding
    // bug: from Busy, `go` assigns `st + 3` (= 5 = 3'b101), outside the enum. The
    // auto-scan discovers `st`, derives legal {1,2,4}, and reports the reachable illegal
    // encoding 5 — no user input.
    const ILLEGAL_ENCODING_FSM: &str = "\
1 sort bitvec 3
2 sort bitvec 1
3 state 1 st
4 constd 1 1
5 init 1 3 4
6 input 2 go
7 constd 1 2
8 constd 1 4
9 constd 1 3
10 eq 2 3 4
11 eq 2 3 7
12 eq 2 3 8
13 add 1 3 9
14 ite 1 6 13 8
15 ite 1 6 7 4
16 ite 1 12 4 4
17 ite 1 11 14 16
18 ite 1 10 15 17
19 next 1 3 18
";

    #[tokio::test]
    async fn btor2_check_fsm_handler_reports_the_illegal_encoding() {
        let request = Btor2CheckFsmRequest {
            resets: Vec::new(),
            content: ILLEGAL_ENCODING_FSM.to_string(),
            max_width: crate::adapter::fsm_scan::DEFAULT_FSM_MAX_WIDTH,
            liveness: false,
            terminal: vec![],
        };
        let Json(out) = btor2_check_fsm_handler(Json(request))
            .await
            .expect("check-fsm runs");
        assert_eq!(out.fsm_registers_checked, 1, "response: {out:?}");
        assert_eq!(out.illegal_encodings_found, 1);
        let st = &out.registers[0];
        assert_eq!(st.register, "st");
        assert_eq!(st.legal_encodings, vec![1, 2, 4]);
        assert_eq!(st.outcome, "violated");
        assert!(st.illegal_encoding_reachable);
    }

    #[tokio::test]
    async fn btor2_check_fsm_handler_rejects_malformed_btor2() {
        let request = Btor2CheckFsmRequest {
            resets: Vec::new(),
            content: "this is not btor2".to_string(),
            max_width: crate::adapter::fsm_scan::DEFAULT_FSM_MAX_WIDTH,
            liveness: false,
            terminal: vec![],
        };
        let err = btor2_check_fsm_handler(Json(request))
            .await
            .expect_err("malformed BTOR2 must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    // Two-player game verb: `st' = c` (controller wins) and `st' = c & ¬e` (environment blocks) — the
    // same known-answer 1-bit games as tests/exact_two_player_strategy.rs, over the HTTP handler.
    const GAME_CTRL: &str = "1 sort bitvec 1\n2 input 1 c\n3 input 1 e\n4 state 1 st\n5 zero 1\n6 init 1 4 5\n7 next 1 4 2\n";
    const GAME_ENVBLK: &str = "1 sort bitvec 1\n2 input 1 c\n3 input 1 e\n4 state 1 st\n5 zero 1\n6 init 1 4 5\n7 not 1 3\n8 and 1 2 7\n9 next 1 4 8\n";
    // Reset-artifact game `st' = rst ? 0 : c`: with `rst` adversarial the env holds reset → unrealizable;
    // `assume_clock_reset` pins the reset inactive → the functional game `st'=c` is realizable.
    const GAME_RESET: &str = "1 sort bitvec 1\n2 input 1 c\n3 input 1 rst\n4 state 1 st\n5 zero 1\n6 init 1 4 5\n7 ite 1 3 5 2\n8 next 1 4 7\n";
    // Saturating 1-bit buffer `count' = (c∧¬e) ∨ (count∧¬(e∧¬c))`: recurrence `GF(count==1)` (ctrl=c) is
    // unrealizable (env pops forever), but realizable under the fairness assumption `GF(e==0)`.
    const GAME_BUFFER: &str = "1 sort bitvec 1\n2 input 1 c\n3 input 1 e\n4 state 1 count\n5 zero 1\n6 init 1 4 5\n7 not 1 3\n8 and 1 2 7\n9 not 1 2\n10 and 1 3 9\n11 not 1 10\n12 and 1 4 11\n13 or 1 8 12\n14 next 1 4 13\n";
    // TWOGATE: two independent env gates (e1,e2) to `st==2`; recurrence needs BOTH `GF(e1==0)` and
    // `GF(e2==0)` — no single fairness suffices ⇒ the conjunctive fallback.
    const GAME_TWOGATE: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 c\n4 input 1 e1\n5 input 1 e2\n6 state 2 st\n7 zero 2\n8 init 2 6 7\n9 one 2\n10 constd 2 2\n11 not 1 4\n12 and 1 3 11\n13 not 1 5\n14 and 1 3 13\n15 eq 1 6 7\n16 eq 1 6 9\n17 ite 2 12 9 7\n18 ite 2 14 10 9\n19 ite 2 16 18 7\n20 ite 2 15 17 19\n21 next 2 6 20\n";

    /// `assume_clock_reset` over HTTP: the reset-adversarial game is unrealizable raw, but realizable when
    /// the reset is modeled as a posture (the modeling-artifact fix).
    #[tokio::test]
    async fn btor2_game_handler_assume_clock_reset_removes_reset_artifact() {
        let raw = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_RESET.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(raw)).await.expect("game runs");
        assert!(
            !out.realizable,
            "reset-adversarial ⇒ spuriously unrealizable"
        );
        let posture = |resets: &[&str]| Btor2GameRequest {
            resets: resets.iter().map(|r| r.to_string()).collect(),
            content: GAME_RESET.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: true,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(posture(&["rst=high"])))
            .await
            .expect("game runs");
        assert!(
            out.realizable,
            "the declared reset as posture ⇒ the controller wins st'=c"
        );
        assert_eq!(
            out.notes,
            ["the declared reset(s) are held inactive from the state they leave: rst=0"]
        );
        // mununu#1342 — no reset declared: none is held or inferred, `rst` stays the
        // environment's, and the response says so with the remedy.
        let Json(out) = btor2_game_handler(Json(posture(&[])))
            .await
            .expect("game runs");
        assert!(!out.realizable, "the environment holds `rst`: {out:?}");
        assert!(
            out.notes.len() == 1
                && out.notes[0].starts_with("no reset was declared")
                && out.notes[0].contains("`--reset SIGNAL=low|high`"),
            "{:?}",
            out.notes
        );
    }

    #[tokio::test]
    async fn btor2_game_handler_realizable_returns_controller_strategy() {
        use crate::adapter::btor2::symbolic_bitblast::TwoPlayerStrategy;
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_CTRL.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(out.realizable, "st'=c: the controller wins");
        assert!(matches!(
            out.strategy,
            Some(TwoPlayerStrategy::ControllerStrategy(_))
        ));
    }

    #[tokio::test]
    async fn btor2_game_handler_unrealizable_returns_counterstrategy() {
        use crate::adapter::btor2::symbolic_bitblast::TwoPlayerStrategy;
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_ENVBLK.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(!out.realizable, "st'=c&¬e: the environment wins");
        assert!(matches!(
            out.strategy,
            Some(TwoPlayerStrategy::EnvironmentCounterstrategy(_))
        ));
    }

    /// `--discover-assumptions` over HTTP: the unrealizable ENVBLK game returns a `holds_under` carrying
    /// the enabling environment assumption `e == 0` (CONDITIONAL — `realizable` stays false).
    #[tokio::test]
    async fn btor2_game_handler_discovers_env_assumption() {
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_ENVBLK.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: true,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(
            !out.realizable,
            "canonical realizable stays false (conditional-only)"
        );
        assert!(
            out.holds_under
                .iter()
                .any(|a| a.phi == "e == 0" && a.non_vacuous),
            "holds_under carries the enabling assumption e==0: {:?}",
            out.holds_under
        );
    }

    /// `objective: "recurrence"` over HTTP: the Büchi game on `st'=c` is realizable (the controller keeps
    /// `st==1` forever), the objective is echoed, and the CONTROLLER's Büchi strategy is returned (a
    /// `controller_strategy` over the `st` register — force `good` infinitely often).
    #[tokio::test]
    async fn btor2_game_handler_recurrence_realizable_emits_controller_strategy() {
        use crate::adapter::btor2::symbolic_bitblast::TwoPlayerStrategy;
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_CTRL.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Recurrence,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(out.realizable, "st'=c: the controller forces st=1 i.o.");
        assert_eq!(out.objective, crate::api::models::GameObjective::Recurrence);
        match out.strategy {
            Some(TwoPlayerStrategy::ControllerStrategy(m)) => {
                assert_eq!(
                    m.state_register, "st",
                    "strategy indexed by the state register"
                );
            }
            other => {
                panic!("realizable recurrence must emit a controller Büchi strategy, got {other:?}")
            }
        }
    }

    /// `objective: "recurrence"` + `discover_assumptions` over HTTP: the unrealizable buffer recurrence
    /// game returns a `holds_under` carrying the FAIRNESS assumption `GF(e == 0)` (CONDITIONAL —
    /// `realizable` stays false).
    #[tokio::test]
    async fn btor2_game_handler_discovers_fairness_assumption() {
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_BUFFER.to_string(),
            good: "count == 1".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: true,
            objective: crate::api::models::GameObjective::Recurrence,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(
            !out.realizable,
            "recurrence is unrealizable without a fairness assumption"
        );
        assert!(
            out.holds_under.iter().any(|a| a.phi == "GF(e == 0)"
                && a.kind == crate::verdict::AssumptionKind::InputFairness
                && a.non_vacuous),
            "holds_under carries the fairness assumption GF(e==0): {:?}",
            out.holds_under
        );
    }

    /// `objective: "recurrence"` + `discover_assumptions` over HTTP on TWOGATE: no single fairness
    /// suffices, so the discovery falls through to a CONJUNCTION `GF(e1==0) && GF(e2==0)`
    /// (`InputFairnessConjunction`).
    #[tokio::test]
    async fn btor2_game_handler_discovers_fairness_conjunction() {
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_TWOGATE.to_string(),
            good: "st == 2".to_string(),
            controllable: vec!["c".to_string()],
            discover_assumptions: true,
            objective: crate::api::models::GameObjective::Recurrence,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let Json(out) = btor2_game_handler(Json(request)).await.expect("game runs");
        assert!(!out.realizable, "no single fairness rescues TWOGATE");
        assert!(
            out.holds_under.iter().any(|a| a.phi.contains("GF(e1 == 0)")
                && a.phi.contains("GF(e2 == 0)")
                && a.kind == crate::verdict::AssumptionKind::InputFairnessConjunction),
            "holds_under carries the fairness conjunction: {:?}",
            out.holds_under
        );
    }

    #[tokio::test]
    async fn btor2_game_handler_rejects_unknown_controllable_input() {
        let request = Btor2GameRequest {
            resets: Vec::new(),
            content: GAME_CTRL.to_string(),
            good: "st == 1".to_string(),
            controllable: vec!["nope".to_string()], // not a primary input
            discover_assumptions: false,
            objective: crate::api::models::GameObjective::Reach,
            assume_clock_reset: false,
            faults: vec![],
            fault_warmup: None,
        };
        let err = btor2_game_handler(Json(request))
            .await
            .expect_err("an unknown controllable input must be rejected");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    // SV-direct verbs validate the atoms BEFORE the (toolchain-gated) SV→BTOR2 lift,
    // so the guard is a BadRequest reachable in make-ci without yosys. The full
    // lift → verdict path is covered by the mununu-sva e2e suite.
    #[tokio::test]
    async fn sv_verify_liveness_handler_rejects_malformed_atom_before_lift() {
        let request = SvVerifyLivenessRequest {
            lift: SvLiftRequest {
                source: "module m; endmodule".to_string(),
                ..Default::default()
            },
            request: Some("x == y".to_string()), // relational — rejected before the lift
            grant: Some("st == 1".to_string()),
            ..Default::default()
        };
        let err = sv_verify_liveness_handler(Json(request))
            .await
            .expect_err("relational request atom must be rejected pre-lift");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }

    #[tokio::test]
    async fn sv_verify_recoverability_handler_rejects_malformed_target_before_lift() {
        let request = SvVerifyRecoverabilityRequest {
            accept_stopped: Vec::new(),
            resets: Vec::new(),
            lift: SvLiftRequest {
                source: "module m; endmodule".to_string(),
                ..Default::default()
            },
            target: "not an atom !!".to_string(),
            predicates: Vec::new(),
            refine: false,
            pins: Vec::new(),
            partitions: Vec::new(),
            discover_assumptions: false,
        };
        let err = sv_verify_recoverability_handler(Json(request))
            .await
            .expect_err("malformed target must be rejected pre-lift");
        assert!(matches!(err, ApiError::BadRequest { .. }));
    }
}

#[cfg(test)]
mod context_sanity_tests {
    use super::*;

    /// `sanity: true` on `/context/eval` returns the structural report beside the verdicts.
    #[test]
    fn context_verify_reports_sanity_on_request() {
        let content = "context m {\n  alphabet { label go; label unused; }\n  automata {\n    automaton A {\n      alphabet { label go; label unused; }\n      states { state Init initial; state Done; }\n      transitions { transition Init -> Done on label go; }\n    }\n  }\n  mu_formulas { formula r { over A; body = mu X. (Done || <> X); } }\n}\n";
        let request: ContextVerifyRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "m.ctxdsl", "content": content },
            "sanity": true
        }))
        .expect("request");
        let resp = crate::api::ops::context_verify(request).expect("verifies");
        assert_eq!(resp.sanity.len(), 1);
        let rep = &resp.sanity[0];
        assert_eq!(rep.automaton, "A");
        assert_eq!(rep.deadlocks.len(), 1, "{rep}");
        assert_eq!(rep.labels_never_fired, vec!["unused".to_string()]);
    }

    /// mununu#1414 — a violated "the target stays reachable" invariant names, in the response,
    /// one reachable state from which the target is unreachable, with a shortest path to it; a
    /// formula that holds carries no witness, and the verdicts are what they were.
    #[test]
    fn x1414_context_verify_names_the_trap_state_of_a_violated_invariant() {
        let content = "context m {\n  alphabet { label go; label slip; label ok; }\n  automata {\n    automaton A {\n      states { state Init initial; state Work; state Stuck; state Done; }\n      transitions {\n        transition Init -> Work on label go;\n        transition Work -> Done on label ok;\n        transition Work -> Stuck on label slip;\n        transition Done -> Init on label go;\n      }\n    }\n  }\n  mu_formulas {\n    formula always_can_finish { over A; body = nu Y. ((mu X. (Done || <> X)) && [] Y); }\n    formula can_finish { over A; body = mu X. (Done || <> X); }\n  }\n}\n";
        let request: ContextVerifyRequest = serde_json::from_value(serde_json::json!({
            "context": { "name": "m.ctxdsl", "content": content }
        }))
        .expect("request");
        let resp = crate::api::ops::context_verify(request).expect("verifies");
        let by_name = |n: &str| {
            resp.results
                .iter()
                .find(|r| r.formula_name == n)
                .unwrap_or_else(|| panic!("result for {n}"))
        };
        let violated = by_name("always_can_finish");
        assert_eq!(violated.outcome, "violated");
        let w = violated.witness.as_ref().expect("a witness");
        assert_eq!(w.state, "Stuck");
        assert!(w.deadlock);
        assert_eq!(w.path_text(), "Init -go-> Work -slip-> Stuck");
        let json = serde_json::to_value(violated).expect("serializes");
        assert_eq!(json["witness"]["kind"], "target-unreachable");
        assert_eq!(json["witness"]["path"]["kind"], "finite");
        assert_eq!(json["witness"]["path"]["steps"][2]["state_name"], "Stuck");

        let holds = by_name("can_finish");
        assert_eq!(holds.outcome, "holds");
        assert!(holds.witness.is_none());
        assert!(
            serde_json::to_value(holds)
                .expect("serializes")
                .get("witness")
                .is_none(),
            "the key is absent when there is nothing to show"
        );
    }

    /// mununu#1437 — a file with one formula outside the `ltl` fragment (`refused`) and one
    /// inside it, on every route that reads a formula of a context: the supported one is
    /// answered, the refused one gives its reason, and a summary lists it.
    #[test]
    fn x1437_every_context_route_answers_beside_a_refused_formula() {
        fn request<T: serde::de::DeserializeOwned>(extra: serde_json::Value) -> T {
            let content = "context m { alphabet { label go; } automata { automaton A { controllable { label go; } states { state Init initial; state Done; } transitions { transition Init -> Done on label go; transition Done -> Init on label go; } } } mu_formulas { formula good { over A; body = ltl G F Done; } formula refused { over A; body = ltl F G Done; } } controllers { controller c { source A; satisfying refused; } } }";
            let mut body = serde_json::json!({
                "context": { "name": "m.ctxdsl", "content": content }
            });
            for (key, value) in extra.as_object().expect("an object") {
                body[key] = value.clone();
            }
            serde_json::from_value(body).expect("request")
        }
        let refusal = |err: ApiError| match err {
            ApiError::BadRequest { message, details } => {
                assert!(
                    message.starts_with("formula 'refused' cannot be evaluated: LTL"),
                    "{message}"
                );
                details
            }
            other => panic!("a 400: {other:?}"),
        };
        use crate::api::ops::context_verify;

        let eval = context_verify(request(serde_json::json!({ "formula": "good" })))
            .expect("the supported formula is evaluated");
        assert_eq!(eval.results.len(), 1);
        let asked = context_verify(request(serde_json::json!({ "formula": "refused" })));
        refusal(asked.expect_err("the refused formula is asked for"));
        // "Every formula" is not answered with some of them; the details say what to do.
        let all = context_verify(request(serde_json::json!({})));
        let details = refusal(all.expect_err("every formula is asked for"));
        assert!(details.is_some_and(|d| d.contains("name one in `formula` (good)")));

        let synth = |formula: &str| {
            super::context_synthesize_handler_impl(request(
                serde_json::json!({ "automaton": "A", "formula": formula }),
            ))
        };
        let _ = synth("good").expect("the supported formula is synthesised");
        refusal(synth("refused").expect_err("the refused formula is asked for"));

        let summary = super::context_summarize_handler_impl(request(serde_json::json!({})))
            .expect("summarized")
            .0
            .summary;
        let graphs = super::context_graphs_handler_impl(request(
            serde_json::json!({ "include_controllers": true }),
        ))
        .expect("drawn")
        .0;
        for listed in [&summary, &graphs.context] {
            assert_eq!(
                listed.refused_formulas.keys().collect::<Vec<_>>(),
                ["refused"]
            );
        }
    }

    /// mununu#994 — under a `file_root`, an inline source's `` `include `` may name only a file
    /// sent with the request; the refusal names each directive by source and line. Without a
    /// root the source is taken as given. On the parent the absolute include went through to
    /// slang, whose diagnostic quotes the included file's text in the error body.
    #[test]
    fn an_inline_include_outside_the_request_is_refused_under_a_file_root() {
        let root = tempfile::tempdir().expect("root");
        let top = "module m;\n`include \"defs.vh\"\n`include \"/etc/hostname\"\nendmodule\n";
        let extra = "`include \"../outside.vh\"\n";
        let sources = [("m.sv", top), ("defs.vh", extra)];
        let err = super::confine_includes_under(Some(root.path()), sources)
            .expect_err("refused under a root");
        let ApiError::BadRequest { message, .. } = err else {
            panic!("a 400: {err:?}")
        };
        assert!(
            message.contains("m.sv:3: `include \"/etc/hostname\""),
            "{message}"
        );
        assert!(
            message.contains("defs.vh:1: `include \"../outside.vh\""),
            "{message}"
        );
        assert!(
            !message.contains("m.sv:2"),
            "a relative include is fine: {message}"
        );
        assert!(
            super::confine_includes_under(Some(root.path()), [("m.sv", "`include \"a.vh\"\n")])
                .is_ok()
        );
        assert!(super::confine_includes_under(None, sources).is_ok());
    }

    /// mununu#994 (the C half) — under a `file_root`, a `c-codesign` source's `#include`s, and
    /// those of the headers it reaches under the root, may name only relative files; the refusal
    /// names each directive by file and line, including one in a header reached through the
    /// config's `include_paths`. Without a root the sources are taken as given. On the parent the
    /// absolute include went through to clang, whose diagnostic quotes the included file's text
    /// in the report's error.
    #[test]
    fn a_c_include_outside_the_root_is_refused_under_a_file_root() {
        let root = tempfile::tempdir().expect("root");
        let base = root.path().join("proj");
        std::fs::create_dir_all(base.join("inc")).expect("mkdir");
        std::fs::write(
            base.join("firmware.c"),
            "#include <stdint.h>\n#include \"board.h\"\nint main(void) { return 0; }\n",
        )
        .expect("write");
        std::fs::write(
            base.join("inc/board.h"),
            "#include \"regs.h\"\n#include \"/etc/hostname\"\n",
        )
        .expect("write");
        std::fs::write(base.join("inc/regs.h"), "#include \"../../escape.h\"\n").expect("write");
        let toml = r#"
[project]
name = "fw"

[[sources]]
id = "fw"
adapter = "c-codesign"
files = ["firmware.c"]
options = { include_paths = ["inc"] }

[[sources]]
id = "periph"
adapter = "sv-yosys"
files = ["uart.sv"]

[composition]
semantics = "asynchronous"
members = ["fw", "periph"]
name = "Sys"

[[properties]]
name = "init_reachable"
template = "reachable"
over = "Sys"
"#;
        let config = crate::verify::config::VerifyConfig::from_toml(toml).expect("config");
        let err = super::confine_c_includes_under(Some(root.path()), &config, &base)
            .expect_err("refused under a root");
        let ApiError::BadRequest { message, .. } = err else {
            panic!("a 400: {err:?}")
        };
        assert!(
            message.contains(&format!(
                "{}:2: #include \"/etc/hostname\"",
                base.join("inc").join("board.h").display()
            )),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "{}:1: #include \"../../escape.h\"",
                base.join("inc").join("regs.h").display()
            )),
            "{message}"
        );
        assert!(!message.contains("firmware.c:"), "{message}");
        assert!(super::confine_c_includes_under(None, &config, &base).is_ok());
        std::fs::write(base.join("inc/board.h"), "#include \"regs.h\"\n").expect("write");
        std::fs::write(base.join("inc/regs.h"), "#define REG 1\n").expect("write");
        assert!(super::confine_c_includes_under(Some(root.path()), &config, &base).is_ok());
    }

    /// mununu#935 — under a `file_root`, a request path must canonicalise inside it: `..` and a
    /// symlink out are refused, a relative path resolves against the root, and without a root
    /// the path is taken as given.
    #[test]
    fn request_paths_are_confined_to_the_file_root() {
        let outer = tempfile::tempdir().expect("tempdir");
        std::fs::write(outer.path().join("secret.sv"), "module s; endmodule").expect("secret");
        let root = outer.path().join("work");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("d.sv"), "module d; endmodule").expect("design");
        let inside = super::confine_under(Some(&root), "sv_source_path", "d.sv").expect("inside");
        assert!(inside.ends_with("d.sv"), "{inside:?}");
        let abs = root.join("d.sv");
        assert!(super::confine_under(Some(&root), "f", abs.to_str().expect("utf8")).is_ok());
        for escape in ["../secret.sv", "/etc/hosts"] {
            let err = super::confine_under(Some(&root), "sv_source_path", escape)
                .expect_err("escapes the root");
            assert!(format!("{err}").contains("sv_source_path"), "{err}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outer.path().join("secret.sv"), root.join("link.sv"))
                .expect("symlink");
            assert!(
                super::confine_under(Some(&root), "f", "link.sv").is_err(),
                "a symlink out of the root is refused"
            );
        }
        assert_eq!(
            super::confine_under(None, "f", "/anything").expect("no root"),
            std::path::PathBuf::from("/anything")
        );
    }

    /// mununu#935 — the file paths INSIDE a verify config are confined too: every field
    /// `try_map_paths` visits refuses `..`, an absolute path and a symlink out of the root; one
    /// inside stays relative to `base_dir`, so the report names it as the config did; an
    /// executable option is refused under a root. Negative control: with no root the config is
    /// untouched, escapes included — the developer's local server keeps its behaviour.
    #[test]
    fn config_paths_are_confined_to_the_file_root() {
        use crate::verify::config::VerifyConfig;
        let outer = tempfile::tempdir().expect("tempdir");
        std::fs::write(outer.path().join("secret.json"), "{}").expect("secret");
        let root = outer.path().join("work");
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("inc")).expect("project dir");
        for f in ["a.btor2", "sidecar.json", "rm.json", "pack.json"] {
            std::fs::write(proj.join(f), "x").expect("file");
        }
        let root = root.canonicalize().expect("canonical root");
        let base = super::confine_under(Some(&root), "base_dir", "proj").expect("base_dir");
        let secret = outer.path().join("secret.json");
        let secret = secret.to_str().expect("utf8");
        // TOML literal strings ('…'): a Windows path's backslashes are not escapes there.
        let config = |file: &str, sidecar: &str, inc: &str, rm: &str, pack: &str, clang: bool| {
            let clang = if clang { "clang = \"/bin/sh\"\n" } else { "" };
            VerifyConfig::from_toml(&format!(
                "[project]\nname = \"p\"\n[templates]\nfiles = ['{pack}']\n\
                 [alphabet]\nstrategy = \"register_map\"\nregister_map = '{rm}'\n\
                 [[sources]]\nid = \"a\"\nadapter = \"btor2\"\nfiles = ['{file}']\n\
                 [sources.options]\nsidecar = '{sidecar}'\ninclude_paths = ['{inc}']\n\
                 register_map = '{rm}'\n{clang}\
                 [composition]\nsemantics = \"synchronous\"\nmembers = [\"a\"]\n"
            ))
            .expect("config parses")
        };
        let ok = || {
            config(
                "a.btor2",
                "sidecar.json",
                "inc",
                "rm.json",
                "pack.json",
                false,
            )
        };

        let mut inside = ok();
        super::confine_config_paths(&mut inside, Some(&root), &base).expect("all inside");
        assert_eq!(inside, ok(), "paths inside the root stay as written");

        let escapes: [(&str, VerifyConfig); 6] = [
            (
                "sources[0].files[0]",
                config(
                    "../../secret.json",
                    "sidecar.json",
                    "inc",
                    "rm.json",
                    "pack.json",
                    false,
                ),
            ),
            (
                "sources[0].options.sidecar",
                config("a.btor2", secret, "inc", "rm.json", "pack.json", false),
            ),
            (
                "sources[0].options.include_paths[0]",
                config(
                    "a.btor2",
                    "sidecar.json",
                    "../..",
                    "rm.json",
                    "pack.json",
                    false,
                ),
            ),
            (
                "alphabet.register_map",
                config("a.btor2", "sidecar.json", "inc", secret, "pack.json", false),
            ),
            (
                "templates.files[0]",
                config("a.btor2", "sidecar.json", "inc", "rm.json", secret, false),
            ),
            (
                "sources[0].options.clang",
                config(
                    "a.btor2",
                    "sidecar.json",
                    "inc",
                    "rm.json",
                    "pack.json",
                    true,
                ),
            ),
        ];
        for (field, mut cfg) in escapes {
            let untouched = cfg.clone();
            let err = super::confine_config_paths(&mut cfg, Some(&root), &base)
                .expect_err("escapes the root");
            // `register_map` sits in two places; the alphabet one is visited first.
            assert!(format!("{err}").contains(field), "{field}: {err}");
            let mut no_root = untouched.clone();
            super::confine_config_paths(&mut no_root, None, &base).expect("no root");
            assert_eq!(no_root, untouched, "{field}: no root, no rewrite");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(secret, proj.join("link.btor2")).expect("symlink");
            let mut cfg = config(
                "link.btor2",
                "sidecar.json",
                "inc",
                "rm.json",
                "pack.json",
                false,
            );
            let err = super::confine_config_paths(&mut cfg, Some(&root), &base)
                .expect_err("a symlink out of the root is refused");
            assert!(format!("{err}").contains("sources[0].files[0]"), "{err}");
        }
    }

    /// mununu#1106 — REPRODUCER: a `btor2 cegar` VIOLATED tally over a design whose memory
    /// `init` did not encode (the mununu#1061 fixture with a 2-bit `init` on a 1-bit-element
    /// memory, so every initial cube is kept on doubt — mununu#1085) carries its reset-state
    /// reading in `cells.violation_at_reset`: `established: false`, the doubt named. On the
    /// parent the summary had no such key and the definite VIOLATED stood beside the warning.
    /// Built from JSON and read as JSON, so it names no API this change adds.
    #[test]
    fn x1106_a_cegar_violation_over_doubt_kept_initial_cubes_says_it_is_not_established_at_reset() {
        let btor2 = "1 sort bitvec 1\n2 sort array 1 1\n3 zero 1\n15 sort bitvec 2\n16 zero 15\n\
4 state 2 v\n5 init 2 4 16\n6 state 1 ptr\n7 init 1 6 3\n8 read 1 4 6\n9 output 8 out_valid\n\
10 state 1 fresh\n11 init 1 10 3\n12 next 2 4 4\n13 next 1 6 6\n14 next 1 10 10\n";
        let request: Btor2CegarRequest = serde_json::from_value(serde_json::json!({
            "content": btor2,
            "formula": "nu X. (not out_valid and [] X)",
            "predicates": [
                { "name": "out_valid", "register": "out_valid", "value": 1 },
                { "name": "fresh", "register": "fresh", "value": 1 }
            ],
            "max_iterations": 2
        }))
        .expect("a cegar request");
        let response = btor2_cegar_handler_impl(request).expect("the handler answers");
        let json = serde_json::to_value(response.0).expect("serializes");
        let cells = &json["cells"];
        assert!(
            cells["false_cells"].as_u64().unwrap_or(0) > 0,
            "the formula is falsified somewhere in the cube: {cells}"
        );
        let var = &cells["violation_at_reset"];
        assert!(
            var.is_object(),
            "the summary carries its reset-state reading: {cells}"
        );
        assert_eq!(var["established"], false, "{var}");
        let detail = var["detail"].as_str().unwrap_or("");
        assert!(
            detail.contains("NOT established at a reset state")
                && detail.contains("a memory `init` did not encode"),
            "{detail}"
        );
        assert!(
            json["warnings"].as_array().is_some_and(|w| w
                .iter()
                .any(|w| w.as_str().is_some_and(|s| s.contains("[mununu#1085]")))),
            "the lift's doubt warning is beside it: {}",
            json["warnings"]
        );
    }
}

#[cfg(test)]
mod cancel_tests {
    //! mununu#1147 — a request dropped past its timeout cancels the work it started.

    /// REPRODUCER — the blocking body polls the run budget; when the future is dropped (here by
    /// `tokio::time::timeout`, the layer's effect) the body sees the cancel within a short grace
    /// and stops. Fails on the parent: the body ran under no budget and never stopped.
    #[tokio::test]
    async fn x1147_a_dropped_request_cancels_its_blocking_work() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let stopped = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&stopped);
        let fut = super::blocking(move || {
            let t0 = std::time::Instant::now();
            while !crate::adapter::run_budget::expired() {
                if t0.elapsed() > std::time::Duration::from_secs(5) {
                    return Ok::<(), super::ApiError>(());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            seen.store(true, Ordering::Relaxed);
            Ok(())
        });
        let timed_out = tokio::time::timeout(std::time::Duration::from_millis(100), fut).await;
        assert!(
            timed_out.is_err(),
            "the body outlives the request's timeout"
        );
        let t0 = std::time::Instant::now();
        while !stopped.load(Ordering::Relaxed) && t0.elapsed() < std::time::Duration::from_secs(2) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            stopped.load(Ordering::Relaxed),
            "the dropped request's body saw the cancel within 2 s"
        );
    }

    /// A body that returns normally is not cancelled afterwards: a sibling body sharing nothing
    /// is unaffected, and the budget of a finished body is left alone.
    #[tokio::test]
    async fn a_finished_body_is_not_cancelled() {
        let r =
            super::blocking(|| Ok::<bool, super::ApiError>(crate::adapter::run_budget::expired()))
                .await;
        assert_eq!(r.ok(), Some(false), "the body ran under a live budget");
    }
}

#[cfg(test)]
mod lift_notes_tests {
    //! mununu#1181 — every `sv` route that lifts under `merge_clock_domains` says so in its
    //! response. Each row builds its request from JSON, as a client does, runs the route's
    //! blocking body and reads the serialised response.

    use super::*;
    use serde_json::{Value, json};

    /// Two clock domains: `seen` on `clk_a`, the three-state `st` on `clk_b`.
    const TWO_CLOCKS: &str = "\
module top(input logic clk_a, input logic clk_b, input logic rst, input logic req,
           output logic gnt);
  logic seen;
  logic [1:0] st;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk_b)
    if (rst) st <= 2'd0;
    else case (st)
      2'd0: st <= seen ? 2'd1 : 2'd0;
      2'd1: st <= 2'd2;
      default: st <= 2'd0;
    endcase
  assign gnt = (st == 2'd2);
  a_st_bounded: assert property (@(posedge clk_b) st != 2'd3);
endmodule
";

    fn lift_of(source: &str, merge: bool) -> Value {
        json!({ "source": source, "top": "top", "merge_clock_domains": merge })
    }

    fn request<T: serde::de::DeserializeOwned>(lift: &Value, rest: Value) -> T {
        let mut body = rest;
        body["lift"] = lift.clone();
        serde_json::from_value(body).expect("a request the route accepts")
    }

    /// What a route answered: its serialised response, or the text of its refusal.
    type Answer = Result<Value, String>;

    /// The text a client reads in a refusal: the message, and the details when there are any.
    fn refusal_text(error: ApiError) -> String {
        match error {
            ApiError::BadRequest {
                message,
                details: Some(details),
            } => format!("{message}\n{details}"),
            other => other.to_string(),
        }
    }

    fn body<T: serde::Serialize>(response: ApiResult<Json<T>>) -> Answer {
        let Json(response) = response.map_err(refusal_text)?;
        Ok(serde_json::to_value(&response).expect("a response serialises"))
    }

    /// One row per `sv` route that lifts and is not `sv/verify-auto` (whose `notes` carried the
    /// caveat before) or `sv/cdc-lint` (which lists the domains it lints): the route's name and
    /// its answer to `lift`.
    fn every_route(lift: &Value) -> Vec<(&'static str, Answer)> {
        let mut rows = Vec::new();
        let mut row = |route: &'static str, answer: Answer| rows.push((route, answer));
        row(
            "sv/verify-liveness (request / grant)",
            body(sv_verify_liveness_handler_impl(request(
                lift,
                json!({ "request": "seen == 1", "grant": "st == 2" }),
            ))),
        );
        row(
            "sv/verify-liveness (responses)",
            body(sv_verify_liveness_handler_impl(request(
                lift,
                json!({ "responses": ["seen == 1 => st == 2"] }),
            ))),
        );
        row(
            "sv/verify-recoverability",
            body(sv_verify_recoverability_handler_impl(request(
                lift,
                json!({ "target": "st == 0" }),
            ))),
        );
        row(
            "sv/verify-recoverability (refine)",
            body(sv_verify_recoverability_handler_impl(request(
                lift,
                json!({ "target": "st == 0", "refine": true }),
            ))),
        );
        row(
            "sv/check-fsm",
            body(sv_check_fsm_handler_impl(request(lift, json!({})))),
        );
        row(
            "sv/check-fsm (liveness)",
            body(sv_check_fsm_handler_impl(request(
                lift,
                json!({ "liveness": true }),
            ))),
        );
        row(
            "sv/lint",
            body(sv_lint_handler_impl(request(lift, json!({})))),
        );
        row(
            "sv/mutate (list)",
            body(sv_mutate_handler_impl(request(
                lift,
                json!({ "list": true }),
            ))),
        );
        row(
            "sv/mutate (run)",
            body(sv_mutate_handler_impl(request(
                lift,
                json!({ "mutation": "stick:st", "engine": "exact-symbolic" }),
            ))),
        );
        row(
            "sv/cegar",
            body(sv_cegar_handler_impl(request(
                lift,
                json!({
                    "formula": "nu X. < true > X",
                    "predicates": [{ "name": "st_zero", "register": "st", "value": 0 }],
                    "max_iterations": 2,
                }),
            ))),
        );
        // `sv/plan` has no blocking body of its own: these are its three steps.
        let plan_request: SvVerifyAutoRequest = request(lift, json!({}));
        let plan = sv_verify_auto_inputs(&plan_request)
            .map_err(refusal_text)
            .and_then(|(sources, yopts, opts)| {
                crate::planner::plan_auto(&sources, &yopts, &opts).map_err(|e| e.message)
            })
            .map(|plan| {
                serde_json::to_value(SvPlanResponse::from(&plan)).expect("a plan serialises")
            });
        row("sv/plan", plan);
        rows
    }

    /// The same rows where every route is expected to lift: a refusal fails the test.
    fn every_response(lift: &Value) -> Vec<(&'static str, Value)> {
        every_route(lift)
            .into_iter()
            .map(|(route, answer)| {
                let response = answer.unwrap_or_else(|refusal| panic!("{route}: {refusal}"));
                (route, response)
            })
            .collect()
    }

    /// REPRODUCER and the class's enumerating test at the API. A two-clock design lifted under
    /// `merge_clock_domains` steps both domains together, an under-approximation no verdict on
    /// it transfers from; every route says so with the `clock-domains-merged` soundness caveat
    /// in `lift_notes`. Fails on the parent, where no row carried it: the routes lifted through
    /// entries that drop the clock domains. The same routes on the design with one clock carry
    /// no `clock-*` note (other notes, such as the registers that start at any value, are not
    /// about clocks and may be there).
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1181_every_sv_route_reports_the_merged_clock_domains() {
        let merged = every_response(&lift_of(TWO_CLOCKS, true));
        let silent: Vec<&str> = merged
            .iter()
            .filter(|(_, response)| {
                !response["lift_notes"].as_array().is_some_and(|notes| {
                    notes.iter().any(|n| {
                        n["kind"] == "clock-domains-merged" && n["level"] == "soundness-caveat"
                    })
                })
            })
            .map(|(route, _)| *route)
            .collect();
        assert!(
            silent.is_empty(),
            "these routes lifted two clock domains onto one clock and their response does not \
             say so: {silent:?}\n{merged:#?}"
        );

        let one_clock = TWO_CLOCKS.replace("clk_b", "clk_a").replace(
            "input logic clk_a, input logic clk_a,",
            "input logic clk_a,",
        );
        // Since mununu#1283 / #1285 a route's `lift_notes` may carry notes that are not about
        // clocks (the registers that start at any value, the `x` constants read as free); the
        // one-clock design says nothing about its CLOCKS, which is every kind named `clock-*`.
        for merge in [false, true] {
            for (route, response) in every_response(&lift_of(&one_clock, merge)) {
                let clock_notes: Vec<&Value> = response["lift_notes"]
                    .as_array()
                    .map(|notes| {
                        notes
                            .iter()
                            .filter(|n| n["kind"].as_str().is_some_and(|k| k.starts_with("clock-")))
                            .collect()
                    })
                    .unwrap_or_default();
                assert!(
                    clock_notes.is_empty(),
                    "{route} (merge_clock_domains: {merge}): a design on one input clock has \
                     nothing to say about its clocks: {clock_notes:#?}"
                );
            }
        }
    }

    /// mununu#1324 — the two-clock design with `clk_b` an inverted copy of `clk_a`: both edges of
    /// one input, through a copy.
    fn inverted_copy_design() -> String {
        TWO_CLOCKS
            .replace(
                "input logic clk_a, input logic clk_b,",
                "input logic clk_a,",
            )
            .replace("  logic seen;\n", "  wire clk_b = ~clk_a;\n  logic seen;\n")
    }

    /// mununu#1324 — the change of meaning swept through every reader of the clock domains, on
    /// the real lift: a flop on an inverted copy of the input is the input's other edge. By
    /// default every route lifts the design with one step per clock period and says so in a
    /// `clock-both-edges` note (mununu#1256; before it, every route refused the design as both
    /// edges of `clk_a`); `sv/cdc-lint` lists the copy under the input with how it was
    /// written and reports no crossing between the two flops. Under `merge_clock_domains` every
    /// route's first lift note is the caveat that neither verdict transfers, with the copy's
    /// entry among its items; `sv/verify-auto`'s own `notes` say the same. Before this change
    /// the routes refused "2 clock domains" offering the flag, lifted under it with "a VIOLATED
    /// is a run where they tick together", and the lint reported one crossing.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1324_every_sv_route_reads_an_inverted_copy_as_the_other_edge_of_its_clock() {
        const ENTRY: &str =
            "clk_a (negedge, 1 cell, written as `posedge clk_b`: an inverted copy of `clk_a`)";
        let design = inverted_copy_design();
        let lift = lift_of(&design, false);
        // mununu#1256 — both edges of `clk_a` and no other clock: every route lifts the design
        // with one step per clock period and says so in an informational note; none merges.
        let note_of = |route: &str, notes: &Value| -> Value {
            let notes = notes.as_array().cloned().unwrap_or_default();
            assert!(
                !notes.iter().any(|n| n["kind"] == "clock-domains-merged"),
                "{route}: a merge reported without the opt-in: {notes:?}"
            );
            notes
                .into_iter()
                .find(|n| n["kind"] == "clock-both-edges")
                .unwrap_or_else(|| panic!("{route}: no `clock-both-edges` note"))
        };
        let mut period_notes: Vec<(&str, Value)> = every_response(&lift)
            .into_iter()
            .map(|(route, response)| (route, note_of(route, &response["lift_notes"])))
            .collect();
        let auto = body(sv_verify_auto_handler_impl(request(&lift, json!({}))))
            .unwrap_or_else(|refusal| panic!("sv/verify-auto: {refusal}"));
        period_notes.push(("sv/verify-auto", note_of("sv/verify-auto", &auto["notes"])));
        for (route, note) in &period_notes {
            assert_eq!(note["level"], "info", "{route}: {note:#}");
            assert_eq!(note["items"][0], "clk_a", "{route}: {note:#}");
            assert!(
                note["summary"]
                    .as_str()
                    .is_some_and(|s| s.contains("one model step is one period of the clock")),
                "{route}: {note:#}"
            );
        }
        let cdc = |merge: bool| -> Value {
            let cdc_request: SvCdcLintRequest = request(&lift_of(&design, merge), json!({}));
            sv_lift_of(&cdc_request.lift)
                .map_err(refusal_text)
                .and_then(|lift| crate::adapter::sv_verify::sv_cdc_lint(&lift, &[]))
                .map(|report| {
                    serde_json::to_value(SvCdcLintResponse::from(&report))
                        .expect("a lint serialises")
                })
                .unwrap_or_else(|refusal| panic!("sv/cdc-lint: {refusal}"))
        };
        for merge in [false, true] {
            let report = cdc(merge);
            let domains: Vec<(String, bool, Vec<String>)> = report["domains"]
                .as_array()
                .expect("domains")
                .iter()
                .map(|d| {
                    (
                        d["net"].as_str().unwrap_or("").to_string(),
                        d["posedge"].as_bool().unwrap_or(true),
                        d["through"]
                            .as_array()
                            .map(|t| {
                                t.iter()
                                    .filter_map(|x| x.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    )
                })
                .collect();
            assert_eq!(
                domains,
                vec![
                    (
                        "clk_a".to_string(),
                        false,
                        vec!["posedge clk_b".to_string()]
                    ),
                    ("clk_a".to_string(), true, vec![])
                ],
                "sv/cdc-lint (merge {merge}): {report:#}"
            );
            assert_eq!(
                report["crossings"].as_array().map(Vec::len),
                Some(0),
                "sv/cdc-lint (merge {merge}): a path to the other edge of the same clock is not a crossing: {report:#}"
            );
        }

        let merged = lift_of(&design, true);
        let mut notes: Vec<(&str, Value)> = every_response(&merged)
            .into_iter()
            .map(|(route, response)| (route, response["lift_notes"][0].clone()))
            .collect();
        let auto = body(sv_verify_auto_handler_impl(request(&merged, json!({}))))
            .unwrap_or_else(|refusal| panic!("sv/verify-auto: {refusal}"));
        let caveat = auto["notes"]
            .as_array()
            .and_then(|n| {
                n.iter()
                    .find(|n| n["kind"] == "clock-domains-merged")
                    .cloned()
            })
            .unwrap_or_else(|| panic!("sv/verify-auto: no caveat in {auto:#}"));
        notes.push(("sv/verify-auto", caveat));
        for (route, note) in &notes {
            assert_eq!(note["kind"], "clock-domains-merged", "{route}: {note:#}");
            assert_eq!(note["level"], "soundness-caveat", "{route}: {note:#}");
            let summary = note["summary"].as_str().unwrap_or("");
            assert!(
                summary.ends_with("neither verdict transfers to the design."),
                "{route}: {summary}"
            );
            assert!(
                note["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|i| i.as_str() == Some(ENTRY))),
                "{route}: {note:#}"
            );
            let detail = note["detail"].as_str().unwrap_or("");
            assert!(
                detail.contains("both edges of one clock")
                    && detail.contains("no flag of this verb"),
                "{route}: {detail}"
            );
        }
    }

    /// mununu#1338 — on the real lift and the default portfolio: an unpacked array of 13 words on a
    /// 4-bit index. Before, the BTOR2 array had 16 slots and a value written at index 13 was
    /// read back: the property that it is HELD. The language ignores the write and reads `x`
    /// there, so the row is now VIOLATED with a `verdict-over-x` note, the in-range twin HOLDS
    /// as before, and the `memory-past-the-end` note says what the pass did.
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_x1338_a_value_written_past_the_array_is_not_read_back() {
        let design = "\
module top(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);
  logic [7:0] mem [0:12];
  always_ff @(posedge clk) if (we) mem[idx] <= wd;
  assign rd = mem[idx];
  a_past_the_end_reads_back: assert property (@(posedge clk) (we && idx == 4'd13 && wd == 8'd5) |=> (idx != 4'd13 || rd == 8'd5));
  a_in_range_reads_back: assert property (@(posedge clk) (we && idx == 4'd3 && wd == 8'd5) |=> (idx != 4'd3 || rd == 8'd5));
endmodule
";
        let auto = body(sv_verify_auto_handler_impl(request(
            &lift_of(design, false),
            // The default portfolio: the model keeps the memory as an array, which the exact
            // engine refuses ("state has non-bitvec sort", measured 2026-12-17).
            json!({}),
        )))
        .unwrap_or_else(|refusal| panic!("{refusal}"));
        let row = |label: &str| -> Value {
            auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["label"] == label)
                .unwrap_or_else(|| panic!("no `{label}` row: {auto:#}"))
                .clone()
        };
        let past_the_end = row("a_past_the_end_reads_back");
        assert_eq!(
            past_the_end["outcome"], "violated",
            "a write past the end is ignored and the read there is any value: {past_the_end:#}"
        );
        let in_range = row("a_in_range_reads_back");
        assert_eq!(
            in_range["outcome"], "holds",
            "a word of the array is read back: {in_range:#}"
        );
        let notes = auto["notes"].as_array().expect("notes");
        let memory = notes
            .iter()
            .find(|n| n["kind"] == "memory-past-the-end")
            .unwrap_or_else(|| panic!("no `memory-past-the-end` note: {auto:#}"));
        assert!(
            memory["summary"]
                .as_str()
                .is_some_and(|s| s.starts_with("1 memory(ies)") && s.contains("1 write(s)")),
            "{memory:#}"
        );
        assert!(
            notes.iter().any(|n| n["kind"] == "x-read-as-free"),
            "the free read is counted among the x constants: {notes:#?}"
        );
        let name = past_the_end["name"].as_str().expect("name");
        assert!(
            notes
                .iter()
                .any(|n| n["kind"] == "verdict-over-x" && n["property"] == name),
            "the violated row's verdict needs the free value at a particular one: {notes:#?}"
        );
        assert_eq!(
            auto["diagnostics"]["memory_range"]["guarded"], 1,
            "the tally reaches the response: {:#}",
            auto["diagnostics"]
        );
    }

    /// mununu#1341 and mununu#1347 end to end: `sv/verify-auto` with `emit_testbench` and
    /// `replay`, the counterexample replayed on the RTL under Verilator. No test ran a replay
    /// through a verb before this one.
    ///
    /// | the design | on the parent | now |
    /// |---|---|---|
    /// | two declared resets, each the reset of one counter | the bench drove `clr` only: `a` stayed in reset, MISMATCH (2) from cycle 1 | both driven: MATCH, and the design's assertion fires |
    /// | no reset; `c` is never initialised and the trace starts it at a value of its own | `c = 0x0, trace says 0x3`: MISMATCH at cycle 0, no reason | the bench writes the start value: MATCH, and the log says one register was written |
    #[test]
    #[ignore = "requires yosys-slang + verilator (mununu-sva docker image); run with --ignored"]
    fn e2e_x1341_x1347_the_replay_starts_the_rtl_where_the_trace_starts() {
        let replayed = |design: &str, resets: Value| -> Value {
            let auto = body(sv_verify_auto_handler_impl(request(
                &lift_of(design, false),
                json!({ "resets": resets, "emit_testbench": true, "replay": true }),
            )))
            .unwrap_or_else(|refusal| panic!("{refusal}"));
            let row = auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["outcome"] == "violated")
                .unwrap_or_else(|| panic!("no violated row: {auto:#}"))
                .clone();
            let replay = row["trace"]["replay"].clone();
            assert!(replay.is_object(), "the row carries a replay: {row:#}");
            replay
        };

        let two_resets = "\
module top(input logic clk, input logic rst_n, input logic clr, input logic go, output logic [1:0] a, output logic [1:0] b);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) a <= 2'd0; else if (go) a <= a + 2'd1;
  always_ff @(posedge clk or posedge clr) if (clr) b <= 2'd1; else if (go) b <= b + 2'd1;
  a_b_below_three: assert property (@(posedge clk) b != 2'd3);
endmodule
";
        let replay = replayed(two_resets, json!(["rst_n=low", "clr=high"]));
        let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
        assert!(
            bench.contains("dut->rst_n = 0;") && bench.contains("dut->clr = 1;"),
            "both resets are asserted:\n{bench}"
        );
        let result = &replay["result"];
        assert_eq!(result["outcome"], "match", "{result:#}");
        assert!(
            result["checks"].as_u64().is_some_and(|n| n >= 2),
            "{result:#}"
        );
        assert_eq!(
            result["assertion"], "fired",
            "the row's own assertion fails under Verilator (mununu#1255): {result:#}"
        );

        let no_reset = "\
module top(input logic clk, input logic go, output logic [1:0] c);
  always_ff @(posedge clk) if (go) c <= c + 2'd1;
  a_c_below_three: assert property (@(posedge clk) c != 2'd3);
endmodule
";
        let replay = replayed(no_reset, json!([]));
        let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
        assert!(
            bench.contains("// starts at any value: the trace's"),
            "the free register's start value is written:\n{bench}"
        );
        let result = &replay["result"];
        assert_eq!(result["outcome"], "match", "{result:#}");
        assert!(
            result["log"].as_str().is_some_and(
                |log| log.contains("start values written from the trace: 1 register(s)")
            ),
            "{result:#}"
        );
    }

    /// mununu#1460 and mununu#1475 end to end: the bench reads the signals the property reads
    /// and starts where the trace starts.
    ///
    /// | the design | on the parent | now |
    /// |---|---|---|
    /// | `assign y = q + d`, `q == 2 \|-> y != 9` | the failing cycle's `d` was never driven: the design's assertion did not fire, and `y` was not compared | `d = 7` is on the port before the edge: `y` is compared at every step and the assertion fires |
    /// | `b` behind an asynchronous reset the run does not declare, `b != 5` | the register started at 0 under Verilator: the assertion did not fire | the bench writes `b` from the trace's step 0: it fires |
    #[test]
    #[ignore = "requires yosys-slang + verilator (mununu-sva docker image); run with --ignored"]
    fn e2e_x1460_the_bench_reads_the_signals_and_the_failing_cycles_inputs() {
        let replayed = |design: &str| -> Value {
            let auto = body(sv_verify_auto_handler_impl(request(
                &lift_of(design, false),
                json!({ "resets": ["rst_n=low"], "emit_testbench": true, "replay": true }),
            )))
            .unwrap_or_else(|refusal| panic!("{refusal}"));
            let row = auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["outcome"] == "violated")
                .unwrap_or_else(|| panic!("no violated row: {auto:#}"))
                .clone();
            let replay = row["trace"]["replay"].clone();
            assert!(replay.is_object(), "the row carries a replay: {row:#}");
            replay
        };

        let comb = "\
module top(input logic clk, input logic rst_n, input logic [3:0] d, output logic [3:0] q, output logic [3:0] y);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= 4'd0; else q <= q + 4'd1;
  assign y = q + d;
  a_y: assert property (@(posedge clk) q == 4'd2 |-> y != 4'd9);
endmodule
";
        let replay = replayed(comb);
        let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
        assert!(
            bench.contains("check(2, \"y\", (uint64_t)dut->rootp->top__DOT__y, 9ull);"),
            "the signal is compared at the failing cycle:\n{bench}"
        );
        let result = &replay["result"];
        assert_eq!(result["outcome"], "match", "{result:#}");
        assert_eq!(result["assertion"], "fired", "{result:#}");

        let unnamed = "\
module top(input logic clk, input logic rst_n, input logic clr_n, output logic armed, output logic [3:0] b);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) armed <= 1'b0; else armed <= 1'b1;
  always_ff @(posedge clk or negedge clr_n) if (!clr_n) b <= 4'd0; else b <= 4'd3;
  a_not_five: assert property (@(posedge clk) b != 4'd5);
endmodule
";
        let replay = replayed(unnamed);
        let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
        assert!(
            bench.contains("dut->rootp->top__DOT__b = 5ull; // starts at any value: the trace's"),
            "the register behind `b` starts where the trace starts:\n{bench}"
        );
        let result = &replay["result"];
        assert_eq!(result["outcome"], "match", "{result:#}");
        assert_eq!(result["assertion"], "fired", "{result:#}");
    }

    /// mununu#1207 end to end: the registers of a nested generate loop and of an instance
    /// array are compared under Verilator through its own names for
    /// them, and the report uses one name for each.
    ///
    /// | | on the parent | now |
    /// |---|---|---|
    /// | `g$0.h$0.r` … `u$1.cnt` | "not an RTL signal", never compared | compared at every cycle |
    /// | the source map | `no declaration for g[0].h[0].r, …` beside a trace of `g$0.h$0.r` | the trace's names, placed |
    #[test]
    #[ignore = "requires yosys-slang + verilator (mununu-sva docker image); run with --ignored"]
    fn e2e_x1207_registers_under_generate_scopes_are_replayed_on_the_rtl() {
        let design = "\
module sub (input logic clk, input logic rst_n, input logic go, output logic [1:0] cnt);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) cnt <= '0; else if (go) cnt <= cnt + 2'd1;
endmodule
module top (input logic clk, input logic rst_n, input logic go, output logic [1:0] q);
  logic [1:0] c [2];
  sub u [2] (.clk(clk), .rst_n(rst_n), .go(go), .cnt(c));
  for (genvar i = 0; i < 2; i++) begin : g
    for (genvar j = 0; j < 2; j++) begin : h
      logic r;
      always_ff @(posedge clk or negedge rst_n) if (!rst_n) r <= 1'b0; else if (go) r <= ~r;
    end
  end
  if (1) begin : blk
    logic [1:0] s;
    always_ff @(posedge clk or negedge rst_n) if (!rst_n) s <= '0; else if (go) s <= s + 2'd1;
  end
  assign q = blk.s;
  p_small: assert property (@(posedge clk) disable iff (!rst_n) q != 2'd3);
endmodule
";
        let auto = body(sv_verify_auto_handler_impl(request(
            &lift_of(design, false),
            json!({ "resets": ["rst_n=low"], "emit_testbench": true, "replay": true }),
        )))
        .unwrap_or_else(|refusal| panic!("{refusal}"));
        let row = auto["properties"]
            .as_array()
            .expect("properties")
            .iter()
            .find(|p| p["outcome"] == "violated")
            .unwrap_or_else(|| panic!("no violated row: {auto:#}"))
            .clone();
        let replay = &row["trace"]["replay"];
        let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
        for member in [
            "top__DOT__g__BRA__0__KET____DOT__h__BRA__1__KET____DOT__r",
            "top__DOT__g__BRA__1__KET____DOT__h__BRA__0__KET____DOT__r",
            "top__DOT__u__BRA__0__KET____DOT__cnt",
            "top__DOT__u__BRA__1__KET____DOT__cnt",
        ] {
            assert!(bench.contains(member), "{member} is compared:\n{bench}");
        }
        let skipped = replay["testbench"]["skipped"].as_array().expect("skipped");
        assert!(
            !skipped
                .iter()
                .any(|s| s.as_str().is_some_and(|s| s.contains("not an RTL signal"))),
            "no register of the design is called that: {skipped:#?}"
        );
        let steps = row["trace"]["steps"].as_array().expect("steps").len() as u64;
        let result = &replay["result"];
        assert_eq!(result["outcome"], "match", "{result:#}");
        assert_eq!(result["mismatches"], 0, "{result:#}");
        assert!(
            result["checks"].as_u64().is_some_and(|n| n >= 6 * steps),
            "the six registers under an index, at each of {steps} states: {result:#}"
        );
        assert_eq!(result["assertion"], "fired", "{result:#}");
        assert!(result["note"].is_null(), "{result:#}");
        // One name per register in the whole report.
        let text = auto.to_string();
        // The one bracketed spelling is the waveform's own name in `replay.gtkw`.
        assert!(
            text.contains("TOP.top.g[0].h[0].r"),
            "the scene names the wave"
        );
        let text = text.replace("TOP.top.g[0].h[0].r", "");
        let second = text.find("g[0].h[0].r").map(|i| {
            let from = text[..i]
                .char_indices()
                .rev()
                .nth(160)
                .map_or(0, |(j, _)| j);
            let to = text[i..]
                .char_indices()
                .nth(120)
                .map_or(text.len(), |(j, _)| i + j);
            text[from..to].to_string()
        });
        assert!(
            text.contains("g$0.h$0.r") && second.is_none(),
            "the trace's spelling, and no second one: {second:?}"
        );
        let notes = auto["notes"].to_string();
        assert!(
            !notes.contains("no declaration for g"),
            "the generate registers are placed in the source: {notes}"
        );
    }

    /// mununu#1551 — the bench is for the module and the clock the lift verified, over how each
    /// is known. Before the fix only the case that names its top had a bench that ran: two
    /// were for a module called `top`, one drove a port the top does not have, and one was
    /// refused for having no clock.
    ///
    /// | case | what a guess would name |
    /// |---|---|
    /// | the only module, its name not given | no module of the design |
    /// | the top beside the module it instantiates, in a file called after the latter | another module |
    /// | the top beside an unused module called `top`, its name given | (given: no guess) |
    /// | the clock `clk_i`, with `clk` in a comment | a port the top does not have |
    /// | the clock `tick` | none of the usual names |
    #[test]
    #[ignore = "requires yosys-slang + verilator (mununu-sva docker image); run with --ignored"]
    fn e2e_x1551_the_bench_is_for_the_top_and_the_clock_the_lift_found() {
        let counter = |module: &str, clock: &str| {
            format!(
                "module {module}(input logic {clock}, input logic rst_n, output logic [1:0] q);\n\
                 always_ff @(posedge {clock} or negedge rst_n)\n\
                 if (!rst_n) q <= '0; else q <= q + 2'd1;\n\
                 p_small: assert property (@(posedge {clock}) disable iff (!rst_n) q != 2'd3);\n\
                 endmodule\n"
            )
        };
        let wrapped = "\
module sub(input logic clk, input logic rst_n, output logic [1:0] n);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) n <= '0; else n <= n + 2'd1;
endmodule
module outer(input logic clk, input logic rst_n, output logic [1:0] q);
  sub u_sub(.clk(clk), .rst_n(rst_n), .n(q));
  p_small: assert property (@(posedge clk) disable iff (!rst_n) q != 2'd3);
endmodule
";
        let unused = format!(
            "{}module top(input logic clk, output logic o); assign o = clk; endmodule\n",
            counter("fifo", "clk")
        );
        for (what, lift, top, clock) in [
            (
                "the only module",
                json!({ "source": counter("fifo", "clk") }),
                "fifo",
                "clk",
            ),
            (
                "a file named after the submodule",
                json!({ "source": wrapped, "source_name": "sub.sv" }),
                "outer",
                "clk",
            ),
            (
                "the top given",
                json!({ "source": unused, "top": "fifo" }),
                "fifo",
                "clk",
            ),
            (
                "a comment that says clk",
                json!({ "source": format!("// the clk port\n{}", counter("top", "clk_i")) }),
                "top",
                "clk_i",
            ),
            (
                "a clock of another name",
                json!({ "source": counter("top", "tick") }),
                "top",
                "tick",
            ),
        ] {
            let auto = body(sv_verify_auto_handler_impl(request(
                &lift,
                json!({ "resets": ["rst_n=low"], "emit_testbench": true, "replay": true }),
            )))
            .unwrap_or_else(|refusal| panic!("{what}: {refusal}"));
            let row = auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["outcome"] == "violated")
                .unwrap_or_else(|| panic!("{what}: no violated row: {auto:#}"));
            let replay = &row["trace"]["replay"];
            let bench = replay["testbench"]["tb_cpp"].as_str().expect("a bench");
            assert!(bench.contains(&format!("V{top}.h")), "{what}:\n{bench}");
            assert!(
                bench.contains(&format!("dut->{clock} = ")),
                "{what}:\n{bench}"
            );
            let result = &replay["result"];
            assert_eq!(result["outcome"], "match", "{what}: {result:#}");
            assert!(
                result["checks"].as_u64().is_some_and(|n| n >= 4),
                "{what}: {result:#}"
            );
            assert_eq!(result["assertion"], "fired", "{what}: {result:#}");
        }
    }

    /// mununu#1339 — `sv/mutate` runs the preparation `sv/verify-auto` runs, so a request that
    /// still carries the deprecated `gate_reset` is told it has no effect, in `lift_notes`
    /// (the response's only notes); a request without it is told nothing of the kind. What
    /// varies is the value sent: absent, `true`, `false`.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1339_sv_mutate_says_that_the_gating_switch_is_ignored() {
        let lift = lift_of(TWO_CLOCKS, true);
        let run = |gate_reset: Option<bool>| -> bool {
            let mut rest = json!({ "mutation": "stick:st", "engine": "exact-symbolic" });
            if let Some(value) = gate_reset {
                rest["gate_reset"] = json!(value);
            }
            let response = body(sv_mutate_handler_impl(request(&lift, rest)))
                .unwrap_or_else(|refusal| panic!("gate_reset {gate_reset:?}: {refusal}"));
            response["lift_notes"]
                .as_array()
                .is_some_and(|notes| notes.iter().any(|n| n["kind"] == "gate-reset-ignored"))
        };
        assert!(
            !run(None),
            "no switch in the request, yet the note is there"
        );
        for sent in [true, false] {
            assert!(
                run(Some(sent)),
                "`gate_reset: {sent}` was sent and nothing says it is ignored"
            );
        }
    }

    /// The reader each row of [`every_route`] hands its lift: the seam from the verb to the rule
    /// its cut notes state (mununu#1189). A row added to the table without a reader here fails
    /// the tests that walk it.
    fn reader_of(route: &str) -> crate::adapter::lift_decisions::LiftReader {
        use crate::adapter::lift_decisions::LiftReader;
        match route {
            "sv/verify-liveness (request / grant)" | "sv/verify-liveness (responses)" => {
                LiftReader::ResponseLiveness
            }
            "sv/verify-recoverability" | "sv/verify-recoverability (refine)" => {
                LiftReader::Recoverability
            }
            "sv/check-fsm" => LiftReader::FsmEncoding,
            "sv/check-fsm (liveness)" => LiftReader::FsmLiveness,
            "sv/lint" => LiftReader::Lint,
            "sv/mutate (list)" => LiftReader::MutationTargets,
            "sv/mutate (run)" => LiftReader::Mutation,
            "sv/cegar" => LiftReader::Cegar,
            "sv/plan" => LiftReader::Plan,
            other => panic!("no reader is recorded for the route `{other}`"),
        }
    }

    /// The `detail` of the one note of `kind` in a response's `lift_notes`.
    fn lift_note_detail(route: &str, response: &Value, kind: &str) -> String {
        response["lift_notes"]
            .as_array()
            .and_then(|notes| notes.iter().find(|n| n["kind"] == kind))
            .and_then(|note| note["detail"].as_str())
            .unwrap_or_else(|| panic!("{route}: no `{kind}` note in {response:#}"))
            .to_string()
    }

    /// One clock, and three decisions for the lift to make: `vendor_cell` has no body, the
    /// request cuts `busy`, and it sets `LIMIT`.
    const CUT_DESIGN: &str = "\
module vendor_cell(input logic d, output logic q);
endmodule
module top #(parameter int LIMIT = 2)
           (input logic clk, input logic rst, input logic req, output logic gnt);
  logic seen, held, busy;
  logic [1:0] st;
  vendor_cell u_cell(.d(req), .q(held));
  assign busy = seen & held;
  always_ff @(posedge clk)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk)
    if (rst) st <= 2'd0;
    else case (st)
      2'd0: st <= busy ? 2'd1 : 2'd0;
      2'd1: st <= 2'd2;
      default: st <= 2'd0;
    endcase
  assign gnt = (st == LIMIT);
  a_st_bounded: assert property (@(posedge clk) st != 2'd3);
endmodule
";

    /// REPRODUCER of mununu#1217, on the real lift, through every route. A cut point that names
    /// no net of the design — a name of nothing, a bit-select of a net (a cut is a whole net),
    /// a name outside the net grammar — is refused by every `sv` route, with the name and the
    /// request field. Fails on the parent, where each route lifted the design with nothing cut
    /// there and listed the name in its `control-slice` note. The name of a net (`busy`) is
    /// the row of `e2e_x1189_every_sv_route_reports_the_cuts_and_the_parameters_of_its_lift`.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1217_every_sv_route_refuses_a_cut_point_that_names_no_net() {
        for (cut, says) in [
            ("bsy", "`bsy` (no net of the design ends in that name)"),
            ("st[0]", "`st[0]` (nets of that name: `st`)"),
            ("busy;x", "the cut point `busy;x` is not accepted"),
        ] {
            let lift = json!({"source": CUT_DESIGN, "top": "top", "cutpoints": ["busy", cut]});
            let mut answers = every_route(&lift);
            answers.push((
                "sv/verify-auto",
                body(sv_verify_auto_handler_impl(request(&lift, json!({})))),
            ));
            let cdc_request: SvCdcLintRequest = request(&lift, json!({}));
            answers.push((
                "sv/cdc-lint",
                sv_lift_of(&cdc_request.lift)
                    .map_err(refusal_text)
                    .and_then(|lift| crate::adapter::sv_verify::sv_cdc_lint(&lift, &[]))
                    .map(|report| {
                        serde_json::to_value(SvCdcLintResponse::from(&report))
                            .expect("a lint serialises")
                    }),
            ));
            for (route, answer) in answers {
                match answer {
                    Ok(response) => {
                        panic!("{route} × `{cut}`: lifted with nothing cut there: {response:#}")
                    }
                    Err(refusal) => assert!(
                        refusal.contains(says) && refusal.contains("`lift.cutpoints`"),
                        "{route} × `{cut}`: {refusal}"
                    ),
                }
            }
        }
    }

    /// REPRODUCER of mununu#1189 and the decision × route table on the real lift. A lift that
    /// cut a module, was asked to cut a net and was given a parameter says so in the response
    /// of every route: three notes in `lift_notes`, each with what it applies to. Fails on the
    /// parent, where `lift_notes` held the clock notes alone and these routes returned none.
    /// `sv/verify-auto` (its `notes`) and `sv/cdc-lint` (its lines) are the last two rows. The
    /// fourth decision, a retried lift, needs a design the yosys backend refuses the first
    /// time; the table test `x1189_every_reader_reports_every_lift_decision` covers it.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1189_every_sv_route_reports_the_cuts_and_the_parameters_of_its_lift() {
        use crate::adapter::lift_decisions::{
            BLACKBOX_CUT, CONTROL_SLICE, EVERY_RUN_AND_MORE, LIFT_OVERRIDE, LiftDecisions,
            LiftReader, PARAMETER_OVERRIDE, cdc_lint_lift_lines,
        };
        // mununu#1214 — and it replaces the text of `top.sv` for the lift (by the same text:
        // the report says a source was replaced, whatever the replacement is).
        let lift = json!({
            "source": CUT_DESIGN,
            "top": "top",
            "params": ["LIMIT=2"],
            "cutpoints": ["busy"],
            "lift_overrides": [{"name": "top.sv", "content": CUT_DESIGN}],
        });
        let want = [
            (LIFT_OVERRIDE, "scope-caveat", "top.sv"),
            (PARAMETER_OVERRIDE, "scope-caveat", "LIMIT=2"),
            (CONTROL_SLICE, "soundness-caveat", "busy"),
            (BLACKBOX_CUT, "soundness-caveat", "vendor_cell"),
        ];
        // The decisions a note list does not report, as `(kind, why)`.
        let missing = |notes: &Value| -> Vec<&'static str> {
            want.iter()
                .filter(|(kind, level, item)| {
                    !notes.as_array().is_some_and(|notes| {
                        notes
                            .iter()
                            .filter(|n| n["kind"] == *kind)
                            .map(|n| (n["level"] == *level, n["items"] == json!([item])))
                            .eq([(true, true)])
                    })
                })
                .map(|(kind, _, _)| *kind)
                .collect()
        };

        let responses = every_response(&lift);
        let mut silent: Vec<(&str, Vec<&str>)> = responses
            .iter()
            .map(|(route, response)| (*route, missing(&response["lift_notes"])))
            .collect();
        let auto = body(sv_verify_auto_handler_impl(request(&lift, json!({}))))
            .unwrap_or_else(|refusal| panic!("sv/verify-auto: {refusal}"));
        silent.push(("sv/verify-auto", missing(&auto["notes"])));
        silent.retain(|(_, kinds)| !kinds.is_empty());
        assert!(
            silent.is_empty(),
            "these routes lifted a model with free nets, a set parameter and a replaced source, \
             and their response does not carry one note of each of these kinds with the level \
             and the item it applies to: {silent:?}"
        );
        // mununu#1214 — `sv/verify-auto` also carries the names as a typed field.
        assert_eq!(
            auto["diagnostics"]["replaced_sources"],
            json!(["top.sv"]),
            "{:#}",
            auto["diagnostics"]
        );

        // The seam from the verb to its reader: on this one-clock design each route's two cut
        // notes make the over-approximation claim and state the rule of the reader that route
        // is, and the routes between them reach every reader.
        let mut reached: Vec<LiftReader> = Vec::new();
        for (route, response) in &responses {
            let reader = reader_of(route);
            for cut in [CONTROL_SLICE, BLACKBOX_CUT] {
                let detail = lift_note_detail(route, response, cut);
                assert!(
                    detail.contains(EVERY_RUN_AND_MORE) && detail.contains(reader.on_a_free_net()),
                    "{route} × {cut}: not the rule of {reader:?}: {detail}"
                );
            }
            if !reached.contains(&reader) {
                reached.push(reader);
            }
        }
        // The two readers that are not behind an `sv/` route write lines, not `lift_notes`:
        // the model load (`POST /translate`, the CLI loader, `verify project`) and `sv discover`
        // (CLI). `x1215_every_lift_entry_reports_a_cut_module_or_refuses_it` walks those.
        let lines_only = [LiftReader::Model, LiftReader::StateCells];
        for reader in LiftReader::ALL {
            assert_eq!(
                reached.contains(&reader),
                !lines_only.contains(&reader),
                "{reader:?}: every reader is behind a route here or writes lines elsewhere"
            );
        }

        // `sv/cdc-lint` has no blocking body of its own: these are its three steps. Its notes
        // are lines, so the row is the lines the lint's builder gives for the same decisions.
        let cdc_request: SvCdcLintRequest = request(&lift, json!({}));
        let cdc = sv_lift_of(&cdc_request.lift)
            .map_err(refusal_text)
            .and_then(|lift| crate::adapter::sv_verify::sv_cdc_lint(&lift, &[]))
            .map(|report| {
                serde_json::to_value(SvCdcLintResponse::from(&report)).expect("a lint serialises")
            })
            .unwrap_or_else(|refusal| panic!("sv/cdc-lint: {refusal}"));
        let lines = cdc_lint_lift_lines(&LiftDecisions {
            cut_modules: &["vendor_cell".to_string()],
            cut_points: &["busy".to_string()],
            replaced_sources: &["top.sv".to_string()],
            params: &[("LIMIT".to_string(), "2".to_string())],
            ..Default::default()
        });
        assert_eq!(lines.len(), 4, "one line per decision");
        for line in lines {
            assert!(
                cdc["notes"]
                    .as_array()
                    .is_some_and(|notes| notes.iter().any(|n| *n == json!(line))),
                "sv/cdc-lint does not report: {line}\n{cdc:#}"
            );
        }
    }

    /// The review's case on the real lift (mununu#1189): two clock domains merged and a cut point
    /// in one request. The merge takes runs away from the model and the cut adds some, so no
    /// route's `control-slice` note makes the over-approximation claim: each names the
    /// `clock-domains-merged` note, which leads the same list, and states its reader's rule for
    /// such a model. `sv/verify-auto`, whose note is its own, is the last row.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1189_under_merged_clock_domains_no_route_claims_a_cut_transfers() {
        use crate::adapter::lift_decisions::{
            CLOCK_DOMAINS_MERGED, CONTROL_SLICE, EVERY_RUN_AND_MORE,
        };
        use crate::adapter::slang::verify_auto_text::CUT_HOLDS_TRANSFERS;
        let mut lift = lift_of(TWO_CLOCKS, true);
        lift["cutpoints"] = json!(["gnt"]);
        for (route, response) in every_response(&lift) {
            assert_eq!(
                response["lift_notes"][0]["kind"], CLOCK_DOMAINS_MERGED,
                "{route}: the clock note leads: {response:#}"
            );
            let reader = reader_of(route);
            let detail = lift_note_detail(route, &response, CONTROL_SLICE);
            assert!(
                !detail.contains(EVERY_RUN_AND_MORE),
                "{route}: the claim is made under a merge: {detail}"
            );
            assert!(
                detail.contains(&format!("note `{CLOCK_DOMAINS_MERGED}`"))
                    && detail.contains(reader.on_a_free_net_under_a_clock_note()),
                "{route}: not the rule of {reader:?} under a clock note: {detail}"
            );
        }

        // `sv/verify-auto` builds its own `control-slice` note, in `notes`: the same request.
        let auto = body(sv_verify_auto_handler_impl(request(&lift, json!({}))))
            .unwrap_or_else(|refusal| panic!("sv/verify-auto: {refusal}"));
        let note_of = |kind: &str| -> String {
            auto["notes"]
                .as_array()
                .and_then(|notes| notes.iter().find(|n| n["kind"] == kind))
                .and_then(|note| note["detail"].as_str())
                .unwrap_or_else(|| panic!("sv/verify-auto: no `{kind}` note in {auto:#}"))
                .to_string()
        };
        note_of(CLOCK_DOMAINS_MERGED);
        let detail = note_of(CONTROL_SLICE);
        assert!(
            !detail.contains(CUT_HOLDS_TRANSFERS)
                && detail.contains(&format!("note `{CLOCK_DOMAINS_MERGED}`")),
            "sv/verify-auto: the claim is made under a merge: {detail}"
        );
    }

    /// mununu#1332 — on the real lift: a cube run (`engine: symbolic`) under
    /// `merge_clock_domains` with a property the cube cannot seed (a relational atom over an
    /// input is unseedable, `seed_from_formula`; an atom-less formula would be folded to a
    /// constant before any engine, mununu#722) and the exact engine rescues. The
    /// `exact-skip-rescue` note, which joins `notes` after the rebuild, ends by naming the
    /// `clock-domains-merged` caveat, as `coverage-summary` and `abstraction-posture` do; with a
    /// cut point in the same request each names both caveats; on one clock none carries a
    /// pointer; no other note ever does. Before this change the rescue note said "a definite
    /// verdict transfers to the RTL" beside the caveat.
    #[test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    fn e2e_x1332_a_rescued_property_under_merged_clocks_defers_to_the_caveats() {
        use crate::adapter::slang::verify_auto_text::{
            TRANSFER_CLAIM_DEFERRED, TRANSFER_CLAIMING_NOTES,
        };
        let design = TWO_CLOCKS
            .replace(
                "input logic req,",
                "input logic req, input logic [1:0] mode,",
            )
            .replace(
                "endmodule",
                "  a_mode_tautology: assert property (@(posedge clk_a) (mode > 2'd1) |-> (mode >= 2'd2));\nendmodule",
            );
        assert_ne!(
            design, TWO_CLOCKS,
            "the design gained the input and the property"
        );
        let one_clock = design
            .replace(
                "input logic clk_a, input logic clk_b,",
                "input logic clk_a,",
            )
            .replace("posedge clk_b", "posedge clk_a");
        struct Case<'a> {
            case: &'a str,
            source: &'a str,
            merge: bool,
            cuts: Vec<&'a str>,
            /// How every claiming note ends; `None` when no note may carry a pointer.
            tail: Option<&'a str>,
        }
        let cases = [
            Case {
                case: "merged",
                source: &design,
                merge: true,
                cuts: Vec::new(),
                tail: Some("`clock-domains-merged` caveat of this report."),
            },
            Case {
                case: "merged, one net cut",
                source: &design,
                merge: true,
                cuts: vec!["gnt"],
                tail: Some("`clock-domains-merged` and `control-slice` caveats of this report."),
            },
            Case {
                case: "one clock",
                source: &one_clock,
                merge: false,
                cuts: Vec::new(),
                tail: None,
            },
        ];
        for Case {
            case,
            source,
            merge,
            cuts,
            tail,
        } in cases
        {
            let mut lift = lift_of(source, merge);
            if !cuts.is_empty() {
                lift["cutpoints"] = json!(cuts);
            }
            let auto = body(sv_verify_auto_handler_impl(request(
                &lift,
                json!({"engine": "symbolic"}),
            )))
            .unwrap_or_else(|refusal| panic!("{case}: {refusal}"));
            let notes = auto["notes"].as_array().expect("notes");
            let rescue = notes
                .iter()
                .find(|n| n["kind"] == "exact-skip-rescue")
                .unwrap_or_else(|| panic!("{case}: the exact engine rescued nothing: {auto:#}"));
            // The note names the row by its name; the row is the labelled tautology, HOLDS.
            let rescued = auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["label"] == "a_mode_tautology")
                .unwrap_or_else(|| panic!("{case}: no `a_mode_tautology` row: {auto:#}"));
            assert_eq!(rescued["outcome"], "holds", "{case}: {rescued:#}");
            let name = rescued["name"].as_str().expect("name");
            assert!(
                rescue["summary"]
                    .as_str()
                    .is_some_and(|s| s.contains(name) && s.contains("HOLDS")),
                "{case}: {rescue:#}"
            );
            for n in notes {
                let kind = n["kind"].as_str().unwrap_or("");
                let detail = n["detail"].as_str().unwrap_or("");
                let claims = TRANSFER_CLAIMING_NOTES.contains(&kind);
                match tail {
                    Some(tail) => assert_eq!(
                        detail.matches(TRANSFER_CLAIM_DEFERRED).count() == 1
                            && detail.ends_with(tail),
                        claims,
                        "{case} / {kind}: {detail}"
                    ),
                    None => assert!(
                        !detail.contains(TRANSFER_CLAIM_DEFERRED),
                        "{case} / {kind}: {detail}"
                    ),
                }
            }
        }
    }

    /// mununu#1326 — on the real lift and the exact engine: a dynamic part-select that can run
    /// past its vector (`vec[idx*4 +: 4]` on 13 words, a 4-bit `idx`) reads the bits past the
    /// end as a free value. The property that says they are zero at `idx == 13` is VIOLATED,
    /// with a `verdict-over-x` note on its row and an `x-read-as-free` note counting the one
    /// free cell; the property over an in-range read HOLDS as before. Before this change the
    /// lift wrote the read with zero fill and the first property HELD: a verdict over an
    /// implementation the source does not pick.
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_x1326_a_read_past_the_vector_is_a_free_value_not_zero() {
        let design = "\
module top(input logic clk, input logic [3:0] idx, input logic we, input logic [3:0] wd, output logic [3:0] rd);
  logic [51:0] vec;
  always_ff @(posedge clk) if (we) vec[idx*4 +: 4] <= wd;
  assign rd = vec[idx*4 +: 4];
  a_zero_past_the_end: assert property (@(posedge clk) (idx == 4'd13 && vec == 52'd0) |-> rd == 4'd0);
  a_in_range_reads_the_word: assert property (@(posedge clk) (idx == 4'd0 && vec == 52'd0) |-> rd == 4'd0);
endmodule
";
        let auto = body(sv_verify_auto_handler_impl(request(
            &lift_of(design, false),
            json!({"engine": "exact-symbolic"}),
        )))
        .unwrap_or_else(|refusal| panic!("{refusal}"));
        let row = |label: &str| -> Value {
            auto["properties"]
                .as_array()
                .expect("properties")
                .iter()
                .find(|p| p["label"] == label)
                .unwrap_or_else(|| panic!("no `{label}` row: {auto:#}"))
                .clone()
        };
        let past_the_end = row("a_zero_past_the_end");
        assert_eq!(
            past_the_end["outcome"], "violated",
            "the bits past the end are any value, so they are not always zero: {past_the_end:#}"
        );
        let in_range = row("a_in_range_reads_the_word");
        assert_eq!(
            in_range["outcome"], "holds",
            "an in-range read is the word: {in_range:#}"
        );
        let notes = auto["notes"].as_array().expect("notes");
        let x_free = notes
            .iter()
            .find(|n| n["kind"] == "x-read-as-free")
            .unwrap_or_else(|| panic!("no `x-read-as-free` note: {auto:#}"));
        assert!(
            x_free["summary"]
                .as_str()
                .is_some_and(|s| s.starts_with("1 `x` constant(s) of the design (4 bit(s))")),
            "{x_free:#}"
        );
        let name = past_the_end["name"].as_str().expect("name");
        assert!(
            notes
                .iter()
                .any(|n| n["kind"] == "verdict-over-x" && n["property"] == name),
            "the violated row's verdict needs the free value at a particular one: {notes:#?}"
        );
        assert!(
            !notes
                .iter()
                .any(|n| n["kind"] == "verdict-over-x" && n["property"] == in_range["name"]),
            "the in-range row's cone has no free cell: {notes:#?}"
        );
    }

    /// mununu#1235 — a design the lift refuses, with its one assertion taken out: the run has no
    /// property and stops before the lift. The response says so (`diagnostics.not_lifted`, a
    /// `design-not-lifted` note) and describes no model: no posture note. With the assertion
    /// the same design is refused by the lift, so the first answer is not "this design lifts".
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_x1235_a_run_with_no_property_says_the_design_was_not_lifted() {
        let no_property: String = TWO_CLOCKS
            .lines()
            .filter(|line| !line.contains("assert property"))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_ne!(no_property, TWO_CLOCKS, "the assertion was taken out");

        let answer = body(sv_verify_auto_handler_impl(request(
            &lift_of(&no_property, false),
            json!({}),
        )))
        .expect("a run with no property is not refused: it does not reach the lift");
        assert_eq!(answer["properties"].as_array().map(Vec::len), Some(0));
        let reason = answer["diagnostics"]["not_lifted"]
            .as_str()
            .unwrap_or_else(|| panic!("diagnostics says the design was not lifted: {answer:#}"));
        assert_eq!(
            reason,
            crate::adapter::slang::verify_auto::NOT_LIFTED_NO_PROPERTY
        );
        let kinds: Vec<&str> = answer["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .filter_map(|n| n["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"design-not-lifted"), "{kinds:?}");
        assert!(!kinds.contains(&"abstraction-posture"), "{kinds:?}");

        // The control: with its assertion the design reaches the lift, and the report names its
        // two clocks (mununu#1487).
        let answer = body(sv_verify_auto_handler_impl(request(
            &lift_of(TWO_CLOCKS, false),
            json!({}),
        )))
        .expect("lifted, each clock ticking on its own");
        assert_eq!(answer["properties"].as_array().map(Vec::len), Some(1));
        assert!(answer["diagnostics"]["not_lifted"].is_null(), "{answer:#}");
        assert_eq!(
            answer["diagnostics"]["independent_clocks"],
            json!(["clk_a", "clk_b"])
        );
    }

    /// Without the opt-in every route of the table but one refuses the two-clock design, naming
    /// its clocks and the flag its own request takes (`lift.merge_clock_domains`). The one is
    /// `sv/plan`: it plans `sv verify-auto`, which gives each clock its own tick (mununu#1487).
    #[test]
    #[ignore = "requires yosys-slang (mununu-sva docker image); run with --ignored"]
    fn e2e_x1181_without_the_opt_in_a_two_clock_design_is_still_refused() {
        let rows = every_route(&lift_of(TWO_CLOCKS, false));
        assert_eq!(rows.len(), 11, "the routes and modes of the reporting test");
        for (route, answer) in rows {
            let refusal = match answer {
                Ok(plan) if route == "sv/plan" => {
                    let notes = plan["lift_notes"].to_string();
                    assert!(notes.contains("clocks-tick-independently"), "{plan:#}");
                    continue;
                }
                Err(refusal) if route == "sv/plan" => panic!("{route}: refused: {refusal}"),
                Err(refusal) => refusal,
                Ok(response) => {
                    panic!("{route}: lifted two clock domains without the opt-in: {response:#}")
                }
            };
            assert!(
                refusal.contains("clk_a")
                    && refusal.contains("clk_b")
                    && refusal.contains("--merge-clock-domains")
                    && refusal.contains("lift.merge_clock_domains"),
                "{route}: {refusal}"
            );
            // Each of these routes takes `lift.merge_clock_domains`: none is told it has no
            // opt-in (the wording of the lifts that return the model alone).
            assert!(
                !refusal.contains(crate::adapter::yosys::MERGE_NOT_OFFERED_HERE),
                "{route}: {refusal}"
            );
        }
    }
}

#[cfg(test)]
mod reset_request_tests {
    use super::*;

    /// mununu#1339 — the older gating switch on a request, every value: absent it is not
    /// noted; `true` (the old default, "find the reset and hold it") and `false` are noted;
    /// `false` beside a declaration is refused.
    #[test]
    fn x1339_a_request_with_the_gating_switch_is_marked_for_the_note() {
        let declared = vec!["rst_ni=low".to_string()];
        let pins = vec![("rst_ni".to_string(), 1)];
        for (gate_reset, given) in [(None, false), (Some(true), true)] {
            let (resets, switch) = parse_resets(&declared, gate_reset).expect("accepted");
            assert_eq!((resets, switch), (pins.clone(), given), "{gate_reset:?}");
            let (resets, switch) = parse_resets(&[], gate_reset).expect("accepted");
            assert_eq!((resets, switch), (Vec::new(), given), "{gate_reset:?}");
        }
        let (resets, switch) = parse_resets(&[], Some(false)).expect("accepted");
        assert_eq!((resets, switch), (Vec::new(), true));
        assert!(matches!(
            parse_resets(&declared, Some(false)),
            Err(ApiError::BadRequest { .. })
        ));
    }
    /// mununu#1413 — the fixture of the reproducer: a 2-bit register `st`, an input `req` and
    /// an output `idle`.
    const X1413_MODEL: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 req\n\
        4 state 2 st\n5 zero 2\n6 init 2 4 5\n7 one 2\n8 eq 1 4 5\n9 ite 2 3 7 4\n\
        10 ite 2 8 9 5\n11 next 2 4 10\n12 output 8 idle\n";

    fn x1413_bad_request<T: std::fmt::Debug>(result: ApiResult<T>, case: &str) -> String {
        match result {
            Err(ApiError::BadRequest { message, .. }) => message,
            other => panic!("{case}: a 400 was due, got {other:?}"),
        }
    }

    /// mununu#1413 — every `btor2` property route that takes an atom answers 400 for a name
    /// the design lacks, with the name and the candidates (the output `idle` among them), and
    /// decides the same request spelt right. Before, the recoverability route answered 200
    /// `unknown` with a `ladder_stop` that said nothing in the request could change it, and
    /// the liveness routes a 400 that named neither the atom nor a candidate.
    #[test]
    fn x1413_every_btor2_property_route_answers_400_for_a_name_the_design_lacks() {
        let recoverability = |target: &str, predicates: &[&str], refine: bool| {
            btor2_verify_recoverability_handler_impl(
                serde_json::from_value(serde_json::json!({
                    "content": X1413_MODEL,
                    "target": target,
                    "predicates": predicates,
                    "refine": refine,
                }))
                .expect("the request deserialises"),
            )
        };
        for refine in [false, true] {
            let Json(ok) = recoverability("idle == 1", &[], refine).expect("the control decides");
            assert_ne!(ok.outcome, "unknown", "refine={refine}");
            let message = x1413_bad_request(recoverability("idel == 1", &[], refine), "target");
            assert!(
                message.starts_with("recoverability target `idel == 1` names `idel`")
                    && message.contains("Did you mean `idle`?")
                    && message.contains("idle, req, st"),
                "refine={refine}: {message}"
            );
            let message = x1413_bad_request(
                recoverability("st == 0", &["p:stt == 1"], refine),
                "predicate",
            );
            assert!(
                message.starts_with("predicate `stt == 1` names `stt`"),
                "{message}"
            );
            for banned in ["adapter/", "::", "nothing in the design"] {
                assert!(!message.contains(banned), "`{banned}` in: {message}");
            }
        }

        let liveness = |body: serde_json::Value| {
            let mut body = body;
            body["content"] = serde_json::json!(X1413_MODEL);
            btor2_verify_liveness_handler_impl(
                serde_json::from_value(body).expect("the request deserialises"),
            )
        };
        let Json(ok) = liveness(serde_json::json!({"request": "st == 1", "grant": "st == 0"}))
            .expect("the control decides");
        assert_eq!(ok.outcome, "holds");
        for (case, body, role) in [
            (
                "request",
                serde_json::json!({"request": "stt == 1", "grant": "st == 0"}),
                "request atom",
            ),
            (
                "grant",
                serde_json::json!({"request": "st == 1", "grant": "stt == 1"}),
                "grant atom",
            ),
            (
                "fairness",
                serde_json::json!({"request": "st == 1", "grant": "st == 0",
                    "fairness": ["stt == 1"]}),
                "fairness atom",
            ),
            (
                "responses",
                serde_json::json!({"responses": ["stt == 1 => st == 0"]}),
                "response antecedent",
            ),
        ] {
            let message = x1413_bad_request(liveness(body), case);
            assert!(
                message.starts_with(&format!("{role} `stt == 1` names `stt`"))
                    && message.contains("Did you mean `st`?")
                    && message.contains("idle, req, st"),
                "{case}: {message}"
            );
        }
    }

    /// mununu#1413 — a constant the signal cannot hold: the verdict is the one computed, and
    /// the response carries a `constant-out-of-range` note a program can read.
    #[test]
    fn x1413_a_constant_past_the_signals_width_is_a_typed_note_beside_the_verdict() {
        let Json(response) = btor2_verify_recoverability_handler_impl(
            serde_json::from_value(serde_json::json!({
                "content": X1413_MODEL, "target": "st == 7",
            }))
            .expect("deserialises"),
        )
        .expect("the route decides");
        assert_eq!(response.outcome, "violated");
        let note = response
            .lift_notes
            .iter()
            .find(|n| n.kind == "constant-out-of-range")
            .expect("the note");
        assert_eq!(note.level, "scope-caveat");
        assert_eq!(
            note.items,
            vec![
                "signal=st",
                "width=2",
                "constant=7",
                "comparison=never true"
            ]
        );

        let Json(response) = btor2_verify_liveness_handler_impl(
            serde_json::from_value(serde_json::json!({
                "content": X1413_MODEL, "request": "st == 1", "grant": "st == 7",
            }))
            .expect("deserialises"),
        )
        .expect("the route decides");
        assert_eq!(response.outcome, "violated");
        assert!(
            response
                .lift_notes
                .iter()
                .any(|n| n.kind == "constant-out-of-range"
                    && n.summary.starts_with("The grant atom `st == 7`")),
            "{:?}",
            response.lift_notes
        );

        let Json(response) = btor2_verify_recoverability_handler_impl(
            serde_json::from_value(serde_json::json!({
                "content": X1413_MODEL, "target": "st == 3",
            }))
            .expect("deserialises"),
        )
        .expect("the route decides");
        assert!(
            response
                .lift_notes
                .iter()
                .all(|n| n.kind != "constant-out-of-range")
        );
    }
}

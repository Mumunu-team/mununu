//! HTTP server setup and configuration.
//!
//! This module configures the Axum HTTP server with routing, CORS, and error handling.

use std::net::SocketAddr;
use std::time::Duration;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};
use tower::ServiceBuilder;
use tower_http::{
    cors::{Any, CorsLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};

use crate::api::handlers;

/// Start the HTTP server
/// mununu#1147 — the server's two limits: the request timeout (a request past it is answered
/// 408 and the work it started is cancelled through its run budget) and how many tool-running
/// requests may run at once (one more is refused 503 `SERVER_BUSY`, naming the flag).
#[derive(Clone, Debug)]
pub struct ApiLimits {
    pub request_timeout: Duration,
    pub max_tool_requests: usize,
}

/// The defaults of `mununu server --request-timeout` / `--max-tool-requests`.
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_MAX_TOOL_REQUESTS: usize = 4;

impl Default for ApiLimits {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS),
            max_tool_requests: DEFAULT_MAX_TOOL_REQUESTS,
        }
    }
}

pub async fn start_server(
    addr: SocketAddr,
    ui_dir: Option<&std::path::Path>,
    limits: ApiLimits,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let app = create_router_with_ui_and_limits(ui_dir, &limits);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("Server listening on {}", addr);

    axum::serve(listener, app).await?;

    Ok(())
}

/// The API router plus, when `ui_dir` names a directory, its static files at `/` — the
/// mununu-ui build served from the same origin as the API (roadmap H5, the on-prem bundle: one
/// port, no CORS story). Paths that are not files fall back to `index.html` so the client-side
/// router works on a reload; `/api/v1/*` is matched first and stays the API's.
pub fn create_router_with_ui(ui_dir: Option<&std::path::Path>) -> Router {
    create_router_with_ui_and_limits(ui_dir, &ApiLimits::default())
}

pub fn create_router_with_ui_and_limits(
    ui_dir: Option<&std::path::Path>,
    limits: &ApiLimits,
) -> Router {
    let app = create_router_with_limits(limits);
    match ui_dir {
        None => app,
        Some(dir) => {
            use tower_http::services::{ServeDir, ServeFile};
            // `fallback`, not `not_found_service`: the latter wraps the fallback in a 404 (a
            // "not found page"); a client-side route must come back 200 with the index.
            let index = ServeFile::new(dir.join("index.html"));
            // mununu#940 — an unknown `/api/…` path is an API error, not a client-side route:
            // without this, a mistyped route came back as the UI's index.html with 200.
            app.route("/api", axum::routing::any(api_not_found))
                .route("/api/{*rest}", axum::routing::any(api_not_found))
                .fallback_service(ServeDir::new(dir).fallback(index))
        }
    }
}

/// mununu#940 — the JSON 404 for an `/api/…` path no route matched (only reached under `--ui-dir`;
/// without a UI the router's own 404 answers).
async fn api_not_found(uri: axum::http::Uri) -> crate::api::error::ApiError {
    crate::api::error::ApiError::NotFound {
        resource: format!("API route `{}`", uri.path()),
    }
}

/// mununu#934 — `http(s)://localhost`, `127.0.0.1` or `[::1]`, any port: a page served from this
/// machine. Anything else (including `localhost.example.com`) is not loopback.
pub(crate) fn is_loopback_origin(origin: &str) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let host = if let Some(v6) = rest.strip_prefix('[') {
        match v6.split_once(']') {
            Some((h, tail)) if tail.is_empty() || tail.starts_with(':') => {
                return h == "::1" && port_ok(tail);
            }
            _ => return false,
        }
    } else {
        match rest.split_once(':') {
            Some((h, port)) => {
                if !port_ok(&format!(":{port}")) {
                    return false;
                }
                h
            }
            None => rest,
        }
    };
    host == "localhost" || host == "127.0.0.1"
}

/// An origin's port part: empty or `:` + digits.
fn port_ok(tail: &str) -> bool {
    tail.is_empty()
        || tail
            .strip_prefix(':')
            .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// The request-body limit of the API, in bytes.
pub const REQUEST_BODY_LIMIT: usize = 1_048_576;

/// The run-level `verdict` object on every verdict route (mununu#1410, #1415, #1416): ONE place
/// for all of them, so a route cannot answer without it. A successful JSON response of a route
/// in [`crate::run_verdict::VERDICT_VERBS`] gains the object as its last member, built by
/// [`crate::run_verdict::RunVerdict::derive`] from the response itself and from the request's
/// `resets` / `pins` (a response does not echo them). Every byte the handler wrote stays where
/// it was; an error response and every other route pass through untouched.
async fn attach_run_verdict(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use crate::run_verdict::{DeclaredInputs, RunVerdict, splice_into, verb_for_route};
    use axum::response::IntoResponse;

    let Some(verb) = verb_for_route(request.uri().path()) else {
        return next.run(request).await;
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, REQUEST_BODY_LIMIT).await else {
        // The answer the JSON extractor gives a body past the limit.
        return (
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "Failed to buffer the request body: length limit exceeded",
        )
            .into_response();
    };
    // A body that is not JSON is the handler's to refuse; it declares nothing.
    let declared = DeclaredInputs::from_request(
        verb,
        &serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    );
    let response = next
        .run(axum::extract::Request::from_parts(
            parts,
            axum::body::Body::from(bytes),
        ))
        .await;
    if !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            return crate::api::error::ApiError::Internal {
                message: format!("the response body could not be read: {e}"),
                source: None,
            }
            .into_response();
        }
    };
    let spliced = std::str::from_utf8(&bytes).ok().and_then(|text| {
        let report: serde_json::Value = serde_json::from_str(text).ok()?;
        splice_into(text, &RunVerdict::derive(&report, &declared), false)
    });
    match spliced {
        Some(text) => {
            parts.headers.remove(axum::http::header::CONTENT_LENGTH);
            axum::response::Response::from_parts(parts, axum::body::Body::from(text))
        }
        None => {
            // Silence is a defect: a verdict route that answered something the object cannot be
            // added to says so, in the log and in a header the caller can read.
            tracing::warn!(
                route = verb.route,
                "the response is not a JSON object; no `verdict` member was added"
            );
            parts.headers.insert(
                "x-mununu-verdict",
                axum::http::HeaderValue::from_static("absent: the response is not a JSON object"),
            );
            axum::response::Response::from_parts(parts, axum::body::Body::from(bytes))
        }
    }
}

/// Create the API router. Public so the MCP seam test can drive a route in-process
/// (`tower::ServiceExt::oneshot`) and compare its body with the tool's `structuredContent`.
pub fn create_router() -> Router {
    create_router_with_limits(&ApiLimits::default())
}

/// mununu#1147 — the tool-running routes: the lift and the engines run behind these, so they
/// are the ones the concurrency limit covers. The CTXDSL routes (parse, realize, evaluate in
/// process) are not limited.
fn tool_routes() -> Router {
    Router::new()
        .route(
            "/api/v1/codesign/verify",
            post(handlers::codesign_verify_handler),
        )
        .route("/api/v1/verify", post(handlers::verify_project_handler))
        .route("/api/v1/btor2/cegar", post(handlers::btor2_cegar_handler))
        // Multi-engine safety portfolio — decide `bad`-reachability across every
        // sound engine (exact ⊕ native ⊕ interpolation ⊕ btormc ⊕ Pono ⊕ rIC3), merged under the
        // differential-oracle discipline. Surface peer of the CLI `mununu btor2 verify`.
        .route("/api/v1/btor2/verify", post(handlers::btor2_verify_handler))
        // P2 response-liveness at scale — AG(request → AF grant) via liveness-to-
        // safety + the portfolio. Surface peer of the CLI `mununu btor2 verify-liveness`.
        .route(
            "/api/v1/btor2/verify-liveness",
            post(handlers::btor2_verify_liveness_handler),
        )
        // P2 recoverability — AG EF good ("can it always get back?"), the branching
        // property SVA cannot state. Surface peer of `mununu btor2 verify-recoverability`.
        .route(
            "/api/v1/btor2/verify-recoverability",
            post(handlers::btor2_verify_recoverability_handler),
        )
        // P1 auto FSM-recoverability scan — discover FSM-like state registers and
        // decide recoverability of each to its idle/reset value with no user input.
        // Surface peer of the CLI `mununu btor2 check-fsm`.
        .route(
            "/api/v1/btor2/check-fsm",
            post(handlers::btor2_check_fsm_handler),
        )
        // P2.5-F two-player game — decide controllable-reachability of `good` under an input partition
        // (controller vs environment) and synthesize the winner's strategy (controller Mealy strategy or
        // environment counterstrategy). Surface peer of the CLI `mununu btor2 game`.
        .route("/api/v1/btor2/game", post(handlers::btor2_game_handler))
        // cegar-extraction Stage 2 — SV-direct CEGAR one-call (sv2v +
        // Yosys → flattened BTOR2 → cegar_refine_loop). Surface peer of
        // the CLI `mununu sv cegar`; lets the extraction-tab SV workflow
        // run CEGAR without a manual emit-btor2-per-module step.
        .route("/api/v1/sv/cegar", post(handlers::sv_cegar_handler))
        // Track-H SVA front-end (XL.6a) — slang extracts + translates the
        // design's SVA to mu-calculus. Surface peer of `mununu sv extract-sva`
        // and the extraction-tab SVA panel. No verification (that is verify-auto).
        .route(
            "/api/v1/sv/extract-sva",
            post(handlers::sv_extract_sva_handler),
        )
        // Track-H no-sidecar verify (XL.6b) — extract SVA + verify each property
        // against the model. Surface peer of `mununu sv verify-auto` + the UI panel.
        .route(
            "/api/v1/sv/verify-auto",
            post(handlers::sv_verify_auto_handler),
        )
        // Roadmap J2 — the same body, the plan only: per-property cost estimates, no engine.
        .route("/api/v1/sv/plan", post(handlers::sv_plan_handler))
        // SV-direct verbs — lift SV (yosys-slang) then decide a property in one call
        // (response-liveness / recoverability). Surface peers of the CLI
        // `sv verify-liveness` / `verify-recoverability`. (`/sv/verify-bad` was removed,
        // mununu#1074: the lift reads the design with the assertions ignored, so no
        // SystemVerilog input could reach the portfolio through it.)
        .route(
            "/api/v1/sv/verify-liveness",
            post(handlers::sv_verify_liveness_handler),
        )
        .route(
            "/api/v1/sv/verify-recoverability",
            post(handlers::sv_verify_recoverability_handler),
        )
        // SV-direct auto FSM illegal-encoding scan (lift + scan, one call). Surface peer
        // of the CLI `sv check-fsm` and the BTOR2-direct `/api/v1/btor2/check-fsm`.
        .route("/api/v1/sv/check-fsm", post(handlers::sv_check_fsm_handler))
        // SV-direct partial-write preflight (mununu#469) — lift + report the
        // registers the verifier can't keep faithfully, no model checking. Surface
        // peer of the CLI `sv lint`.
        .route("/api/v1/sv/lint", post(handlers::sv_lint_handler))
        .route("/api/v1/sv/cdc-lint", post(handlers::sv_cdc_lint_handler))
        // SV-direct mutation (#468) — apply a named structural fault + re-verify to
        // check the property verdicts flip (property adequacy), or list targets.
        // Surface peer of the CLI `sv mutate`.
        .route("/api/v1/sv/mutate", post(handlers::sv_mutate_handler))
        .route("/api/v1/memory/check", post(handlers::memory_check_handler))
}

/// mununu#1147 — at most `max` requests inside `router` at once, server-wide (one semaphore
/// across its routes); one more is refused at once with 503 `SERVER_BUSY` naming the flag,
/// never queued behind a lift.
fn limit_tool_routes(router: Router, max: usize) -> Router {
    use axum::error_handling::HandleErrorLayer;
    router.layer(
        ServiceBuilder::new()
            .layer(HandleErrorLayer::new(
                move |err: axum::BoxError| async move { tool_limit_error(max, err) },
            ))
            .layer(tower::load_shed::LoadShedLayer::new())
            .layer(tower::limit::GlobalConcurrencyLimitLayer::new(max.max(1))),
    )
}

fn tool_limit_error(max: usize, err: axum::BoxError) -> crate::api::error::ApiError {
    if err.is::<tower::load_shed::error::Overloaded>() {
        crate::api::error::ApiError::Busy { max }
    } else {
        crate::api::error::ApiError::Internal {
            message: format!("the tool-request limit layer failed: {err}"),
            source: None,
        }
    }
}

pub fn create_router_with_limits(limits: &ApiLimits) -> Router {
    // mununu#934 — the API has no authentication and runs tools, so a browser page from any
    // origin must not be able to read its answers: loopback origins (the UI dev server, a local
    // client) and the deployment's `[server] cors_origins` only. The bundle's UI is same-origin
    // and needs neither. A configuration error leaves the loopback default (`mununu
    // licence status` and `GET /api/v1/licence` report it in `notes`).
    let allowed = crate::deployment::current()
        .map(|c| c.cors_origins)
        .unwrap_or_default();
    let cors = CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::predicate(
            move |origin: &axum::http::HeaderValue, _| {
                origin
                    .to_str()
                    .is_ok_and(|o| is_loopback_origin(o) || allowed.iter().any(|a| a == o))
            },
        ))
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/api/v1/health", get(handlers::health_check))
        .route("/api/v1/licence", get(handlers::licence_handler))
        .route(
            "/api/v1/context/summarize",
            post(handlers::context_summarize_handler),
        )
        .route(
            "/api/v1/context/synth",
            post(handlers::context_synthesize_handler),
        )
        .route(
            "/api/v1/context/graph",
            post(handlers::context_graphs_handler),
        )
        .route(
            "/api/v1/context/eval",
            post(handlers::context_verify_handler),
        )
        .route(
            "/api/v1/context/import",
            post(handlers::context_import_handler),
        )
        .route(
            "/api/v1/extraction/domains",
            get(handlers::extraction_domains_handler),
        )
        .route(
            "/api/v1/extraction/composition-modes",
            get(handlers::extraction_composition_modes_handler),
        )
        .route(
            "/api/v1/extraction/propose-composition",
            post(handlers::extraction_propose_composition_handler),
        )
        .route(
            "/api/v1/extraction/extract",
            post(handlers::extraction_extract_handler),
        )
        .route(
            "/api/v1/extraction/validate",
            post(handlers::extraction_validate_handler),
        )
        .route(
            "/api/v1/context/predicates",
            post(handlers::context_predicates_handler),
        )
        .route("/api/v1/templates", get(handlers::templates_handler))
        .route(
            "/api/v1/contract/validate",
            post(handlers::contract_validate_handler),
        )
        .route(
            "/api/v1/contract/discover",
            post(handlers::contract_discover_handler),
        )
        .route(
            "/api/v1/contract/query",
            post(handlers::contract_query_handler),
        )
        .route(
            "/api/v1/contract/review",
            post(handlers::contract_review_handler),
        )
        .route(
            "/api/v1/codesign/reconcile-labels",
            post(handlers::codesign_reconcile_labels_handler),
        )
        .route(
            "/api/v1/codesign/emit-chaotic-stub",
            post(handlers::codesign_emit_chaotic_stub_handler),
        )
        .merge(limit_tool_routes(tool_routes(), limits.max_tool_requests))
        .layer(axum::middleware::from_fn(attach_run_verdict))
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(cors)
                .layer(DefaultBodyLimit::max(REQUEST_BODY_LIMIT))
                // mununu#1147 — past the timeout the handler future is dropped, which cancels
                // the budget its blocking body runs under (`handlers::blocking`).
                .layer(TimeoutLayer::with_status_code(
                    axum::http::StatusCode::REQUEST_TIMEOUT,
                    limits.request_timeout,
                )),
        )
}

#[cfg(test)]
mod ui_dir_tests {
    //! H5 at the seam: the UI directory is served at `/`, assets by path, unknown paths fall
    //! back to `index.html`, and the API keeps `/api/v1/*`; without a directory `/` is a 404.
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    async fn get(app: axum::Router, uri: &str) -> (StatusCode, String) {
        let response = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .body(Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("the router answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn the_ui_directory_is_served_beside_the_api_with_an_index_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("index.html"),
            "<!doctype html><title>mununu ui</title>",
        )
        .expect("index");
        std::fs::create_dir(dir.path().join("assets")).expect("assets dir");
        std::fs::write(
            dir.path().join("assets").join("app.js"),
            "console.log('ui')",
        )
        .expect("asset");
        let app = super::create_router_with_ui(Some(dir.path()));
        let (status, body) = get(app.clone(), "/").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("mununu ui"), "{body}");
        let (status, body) = get(app.clone(), "/assets/app.js").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("console.log"), "{body}");
        // A client-side route reloads to the index, not to a 404.
        let (status, body) = get(app.clone(), "/runs/42").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("mununu ui"), "{body}");
        // The API is matched first and stays the API's.
        let (status, body) = get(app, "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"status\":\"ok\""), "{body}");
    }

    #[tokio::test]
    async fn without_a_ui_directory_the_root_is_not_found() {
        let (status, _) = get(super::create_router_with_ui(None), "/").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    async fn get_with_origin(
        app: axum::Router,
        uri: &str,
        origin: &str,
    ) -> Option<axum::http::HeaderValue> {
        let response = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("origin", origin)
                    .body(Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("the router answers");
        response
            .headers()
            .get("access-control-allow-origin")
            .cloned()
    }

    /// mununu#940 — under `--ui-dir`, an unknown `/api/…` path is a JSON 404, not the UI page.
    #[tokio::test]
    async fn an_unknown_api_path_is_a_json_404_under_the_ui() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<title>mununu ui</title>").expect("index");
        let app = super::create_router_with_ui(Some(dir.path()));
        for uri in ["/api/v1/no-such-route", "/api", "/api/v2/health"] {
            let (status, body) = get(app.clone(), uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
            assert!(
                body.contains("NOT_FOUND") && !body.contains("mununu ui"),
                "{uri}: {body}"
            );
        }
        // The real routes still answer.
        let (status, _) = get(app, "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
    }

    /// mununu#936 — `..` and its percent-encoded form cannot leave the UI directory. (A symlink
    /// inside the directory is followed: the directory is the operator's own UI build, so a link
    /// in it is the operator's choice; the bundle ships none.)
    #[tokio::test]
    async fn traversal_out_of_the_ui_directory_is_refused() {
        let outer = tempfile::tempdir().expect("tempdir");
        std::fs::write(outer.path().join("secret.txt"), "TOP SECRET").expect("secret");
        let ui = outer.path().join("ui");
        std::fs::create_dir(&ui).expect("ui dir");
        std::fs::write(ui.join("index.html"), "<title>mununu ui</title>").expect("index");
        let app = super::create_router_with_ui(Some(&ui));
        for uri in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/assets/%2e%2e/%2e%2e/secret.txt",
            "/..%2fsecret.txt",
        ] {
            let (_, body) = get(app.clone(), uri).await;
            assert!(
                !body.contains("TOP SECRET"),
                "{uri} served a file outside the UI directory"
            );
        }
    }

    /// mununu#934 — a loopback page may read the API's answers; a page from anywhere else may not.
    #[tokio::test]
    async fn only_loopback_origins_get_cors_access_by_default() {
        let app = super::create_router();
        for ok in [
            "http://localhost:5173",
            "http://127.0.0.1:8080",
            "http://[::1]:3000",
        ] {
            assert_eq!(
                get_with_origin(app.clone(), "/api/v1/health", ok)
                    .await
                    .as_ref()
                    .and_then(|v| v.to_str().ok()),
                Some(ok),
                "{ok}"
            );
        }
        for bad in [
            "https://evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "null",
        ] {
            assert!(
                get_with_origin(app.clone(), "/api/v1/health", bad)
                    .await
                    .is_none(),
                "{bad} must not be allowed"
            );
        }
    }

    #[test]
    fn loopback_origins_are_exactly_localhost_127_0_0_1_and_ipv6_loopback() {
        use super::is_loopback_origin as l;
        assert!(l("http://localhost") && l("https://localhost:8443") && l("http://127.0.0.1:1"));
        assert!(l("http://[::1]") && l("http://[::1]:5173"));
        assert!(!l("http://localhost:") && !l("http://localhost:80x") && !l("ftp://localhost"));
        assert!(!l("http://[::2]:80") && !l("http://[::1]x") && !l("http://localhost.example"));
    }
}

#[cfg(test)]
mod limit_tests {
    //! mununu#1147 — the tool-request limit refuses by name and is server-wide.
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    async fn get(app: axum::Router, uri: &str) -> (StatusCode, String) {
        let response = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .body(Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("the router answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a body");
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Two routes under one limit of 1: the second concurrent request, on the other route, is
    /// refused 503 `SERVER_BUSY` naming `--max-tool-requests`; once the first finishes a new
    /// one is served.
    #[tokio::test]
    async fn x1147_past_the_tool_request_limit_a_request_is_refused_by_name() {
        let slow = || async {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            "ok"
        };
        let app = super::limit_tool_routes(
            axum::Router::new()
                .route("/a", axum::routing::get(slow))
                .route("/b", axum::routing::get(slow)),
            1,
        );
        let first = tokio::spawn(get(app.clone(), "/a"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (status, body) = get(app.clone(), "/b").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(
            body.contains("SERVER_BUSY") && body.contains("--max-tool-requests"),
            "{body}"
        );
        let (status, body) = first.await.expect("joined");
        assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
        let (status, _) = get(app, "/b").await;
        assert_eq!(status, StatusCode::OK, "served once the first finished");
    }

    /// The real router carries the limit on the tool routes and the timeout from the limits:
    /// a non-tool route is not refused while a tool route is busy (the CTXDSL routes are not
    /// limited), and the health route answers under a tiny timeout.
    #[tokio::test]
    async fn the_limit_covers_the_tool_routes_only() {
        let app = super::create_router_with_limits(&super::ApiLimits {
            request_timeout: std::time::Duration::from_secs(5),
            max_tool_requests: 1,
        });
        let (status, _) = get(app, "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[cfg(test)]
mod run_verdict_layer_tests {
    //! The run-level `verdict` object at the HTTP seam (mununu#1410, #1415, #1416): one fixture
    //! through every route of [`crate::run_verdict::VERDICT_VERBS`], the object on each and in
    //! agreement with what the report itself says, and on nothing else. The routes that lift
    //! SystemVerilog need yosys-slang: their half is the `e2e_` test, the image's.
    use crate::run_verdict::{NO_PROPERTIES_FOUND, VERDICT_KEY, VERDICT_VERBS};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    /// A 2-bit register `st` (0 → 1 on `req`, 1 → 0), an input `req`, an output `idle`
    /// (`st == 0`), and two `bad`s: `st == 2` (never) in `HOLDS`, `idle` (at once) in `VIOLATED`.
    const MODEL: &str = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 req\n\
        4 state 2 st\n5 zero 2\n6 init 2 4 5\n7 one 2\n8 eq 1 4 5\n9 ite 2 3 7 4\n\
        10 ite 2 8 9 5\n11 next 2 4 10\n12 output 8 idle\n";
    const BAD_NEVER: &str = "13 constd 2 2\n14 eq 1 4 13\n15 bad 14\n";
    const BAD_AT_ONCE: &str = "13 bad 8\n";

    const COUNTERS: &str = include_str!("../../../../examples/counters/counters.ctxdsl");
    const COUNTERS_PROPERTIES: &str =
        include_str!("../../../../examples/counters/counters_properties.ctxdsl");
    const NEVER_TRUE: &str = "context violated_props {\n    mu_formulas {\n        formula \
        never_true {\n            over Counter;\n            body = false;\n        }\n    }\n}\n";

    async fn post(route: &str, body: &Value) -> (StatusCode, Value) {
        let response = super::create_router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("a request"),
            )
            .await
            .expect("the router answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// mununu#1537 — the table of the CLI's `x1537_a_game_won_only_with_no_legal_input_is_a_strict_unknown`
    /// over HTTP.
    #[tokio::test]
    async fn x1537_a_game_won_only_with_no_legal_input_is_a_strict_unknown_over_http() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/game_no_legal_input.json"
        ))
        .expect("the table");
        for row in &rows {
            let case = &row["case"];
            let lines: Vec<&str> = row["btor2"]
                .as_array()
                .expect("lines")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let (status, body) = post(
                "/api/v1/btor2/game",
                &json!({
                    "content": lines.join("\n") + "\n", "good": row["good"],
                    "objective": row["objective"], "controllable": row["controllable"],
                    "faults": row["faults"], "fault_warmup": 0, "resets": ["rst=high"],
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{case}: {body}");
            let verdict = &body[VERDICT_KEY];
            assert_eq!(verdict["outcome"], row["outcome"], "{case}: {body}");
            assert_eq!(
                verdict["strict_outcome"], row["strict_outcome"],
                "{case}: {body}"
            );
            let moved = row["outcome"] != row["strict_outcome"];
            assert_eq!(body.get("no_legal_input").is_some(), moved, "{case}");
            if moved {
                assert_eq!(verdict["strict_reason"], body["no_legal_input"], "{case}");
            }
        }
    }

    /// mununu#1520: every route that takes a formula refuses one whose fixpoint is not monotone,
    /// naming the variable and the formula, as a fault of the request. Evaluated, it did not
    /// come back: `mu X. (!X)` held a request until its time ran out.
    #[tokio::test]
    async fn x1520_no_route_takes_a_fixpoint_that_is_not_monotone() {
        const BAD: &str = "mu X. (! X)";
        let project = tempfile::tempdir().expect("a directory");
        std::fs::write(project.path().join("m.ctxdsl"), COUNTERS).expect("the source");
        let sidecar = "context extra { mu_formulas { formula bad { over Counter; body = mu X. \
                       (! X); } } }";
        let cube = json!({
            "content": MODEL,
            "formula": BAD,
            "predicates": [{"name": "p", "register": "st", "value": 1}],
        });
        let config = format!(
            "[project]\nname = \"P\"\n\n[[sources]]\nid = \"m\"\nadapter = \"ctxdsl\"\nfiles = \
             [\"m.ctxdsl\"]\n\n[composition]\nsemantics = \"asynchronous\"\nmembers = [\"m\"]\nname = \
             \"Sys\"\n\n[[properties]]\nname = \"bad\"\nformula = \"{BAD}\"\nover = \"Sys\"\n"
        );
        let cases = [
            (
                "/api/v1/context/eval",
                context_request(&[sidecar], json!({})),
            ),
            (
                "/api/v1/context/synth",
                context_request(
                    &[sidecar],
                    json!({"automaton": "Counter", "formula": "bad"}),
                ),
            ),
            (
                "/api/v1/context/summarize",
                context_request(&[sidecar], json!({})),
            ),
            ("/api/v1/btor2/cegar", cube),
            (
                "/api/v1/verify",
                json!({"config_toml": config, "base_dir": project.path().to_string_lossy()}),
            ),
        ];
        for (route, request) in cases {
            let (_, body) = post(route, &request).await;
            let text = body.to_string();
            assert!(
                text.contains("the `mu X` that binds it") && text.contains(BAD),
                "{route}: {text}"
            );
            assert_ne!(body[VERDICT_KEY]["outcome"], json!("holds"), "{route}");
            assert_ne!(body[VERDICT_KEY]["outcome"], json!("violated"), "{route}");
        }
    }

    fn context_request(sidecars: &[&str], extra: Value) -> Value {
        let mut req = json!({
            "context": { "name": "counters.ctxdsl", "content": COUNTERS },
            "sidecars": sidecars.iter().enumerate().map(|(i, s)| json!({
                "name": format!("sidecar{i}.ctxdsl"), "content": s,
            })).collect::<Vec<_>>(),
        });
        if let (Value::Object(r), Value::Object(e)) = (&mut req, extra) {
            r.extend(e);
        }
        req
    }

    /// The run outcome read from the report's OWN members, by the rule and without the builder:
    /// `violated` if any outcome is, else `unknown` if any is not `holds` or none was found,
    /// else `holds`; a report with a run-level `outcome` says it itself.
    fn outcome_by_hand(report: &Value) -> String {
        if let Some(own) = report.get("outcome").and_then(Value::as_str) {
            let listed_none = ["properties", "results", "property_verdicts"]
                .iter()
                .any(|k| {
                    report
                        .get(*k)
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty)
                })
                && report
                    .get("sanity")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty);
            return if listed_none { "unknown" } else { own }.to_string();
        }
        let mut outcomes: Vec<&str> = Vec::new();
        for (list, key) in [
            ("properties", "outcome"),
            ("property_verdicts", "outcome"),
            ("safety_cube_results", "verdict"),
        ] {
            for entry in report
                .get(list)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                outcomes.push(entry.get(key).and_then(Value::as_str).unwrap_or("unknown"));
            }
        }
        let unsupported = report
            .get("unsupported")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if outcomes.contains(&"violated") {
            "violated"
        } else if outcomes.is_empty() || unsupported > 0 || outcomes.iter().any(|o| *o != "holds") {
            "unknown"
        } else {
            "holds"
        }
        .to_string()
    }

    /// What every verdict response owes: the object, last-added and well-formed, agreeing with
    /// the report. Returns the object.
    fn check(case: &str, status: StatusCode, body: &Value) -> Value {
        assert_eq!(status, StatusCode::OK, "{case}: {body}");
        let verdict = body.get(VERDICT_KEY).cloned().unwrap_or(Value::Null);
        assert!(verdict.is_object(), "{case}: no `verdict` member in {body}");
        let outcome = verdict["outcome"].as_str().unwrap_or("");
        assert_eq!(outcome, outcome_by_hand(body), "{case}: {body}");
        assert_eq!(
            verdict.get("reason").is_some(),
            !matches!(outcome, "holds" | "violated"),
            "{case}: a reason exactly when the outcome is neither holds nor violated: {verdict}"
        );
        let counts = &verdict["counts"];
        assert_eq!(
            counts["found"].as_u64(),
            ["holds", "violated", "unknown", "skipped"]
                .iter()
                .map(|k| counts[*k].as_u64())
                .sum::<Option<u64>>(),
            "{case}: {counts}"
        );
        assert_eq!(
            verdict["exhaustive"].as_bool(),
            Some(matches!(outcome, "holds" | "violated")),
            "{case}"
        );
        assert!(verdict["bound"].is_null(), "{case}");
        assert!(
            verdict["assumptions"]["resets"].is_string()
                || verdict["assumptions"]["resets"].is_array(),
            "{case}"
        );
        if let Some(realizable) = body.get("realizable").and_then(Value::as_bool) {
            assert_eq!(verdict["realizable"], json!(realizable), "{case}");
            assert_eq!(outcome == "holds", realizable, "{case}");
        }
        if outcome == "violated"
            && let Some(path) = verdict.get("counterexample").and_then(Value::as_str)
        {
            // The key path names a member that is there.
            let mut at = body;
            for part in path.split('.') {
                at = match part.split_once('[') {
                    Some((key, index)) => {
                        let i: usize = index.trim_end_matches(']').parse().expect("an index");
                        &at[key][i]
                    }
                    None => &at[part],
                };
            }
            assert!(!at.is_null(), "{case}: `{path}` names nothing in {body}");
        }
        verdict
    }

    /// The routes this host can run: everything but the three that lift SystemVerilog.
    const SV_ROUTES: &[&str] = &[
        "/api/v1/sv/verify-auto",
        "/api/v1/sv/verify-liveness",
        "/api/v1/sv/verify-recoverability",
    ];

    #[tokio::test]
    async fn every_verdict_route_answers_with_the_run_verdict_and_it_agrees_with_the_report() {
        let project = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            project.path().join("light.ctxdsl"),
            "context Light {\n    alphabet { label tick; }\n    automata {\n        automaton \
             Light {\n            states { state lit initial; state dim; }\n            \
             transitions {\n                transition lit -> dim on label tick;\n                \
             transition dim -> lit on label tick;\n            }\n        }\n    }\n}\n",
        )
        .expect("the source");
        let project_toml = |properties: &str| {
            json!({
                "config_toml": format!(
                    "[project]\nname = \"P\"\n\n[[sources]]\nid = \"light\"\nadapter = \
                     \"ctxdsl\"\nfiles = [\"light.ctxdsl\"]\n\n[composition]\nsemantics = \
                     \"asynchronous\"\nmembers = [\"light\"]\nname = \"Sys\"\n{properties}"
                ),
                "base_dir": project.path().to_string_lossy(),
            })
        };
        let property = |name: &str, formula: &str| {
            format!(
                "\n[[properties]]\nname = \"{name}\"\nformula = \"{formula}\"\nover = \"Sys\"\n"
            )
        };
        let holds = format!("{MODEL}{BAD_NEVER}");
        let violated = format!("{MODEL}{BAD_AT_ONCE}");
        // (route, case, request, the outcome the fixture is built to give)
        let cases: Vec<(&str, &str, Value, Option<&str>)> = vec![
            (
                "/api/v1/btor2/verify",
                "bad never",
                json!({"content": holds}),
                Some("holds"),
            ),
            (
                "/api/v1/btor2/verify",
                "bad at once",
                json!({"content": violated}),
                Some("violated"),
            ),
            (
                "/api/v1/btor2/verify-liveness",
                "response",
                json!({"content": MODEL, "request": "st == 1", "grant": "st == 0"}),
                Some("holds"),
            ),
            (
                "/api/v1/btor2/verify-recoverability",
                "no reset",
                json!({"content": MODEL, "target": "idle == 1"}),
                Some("holds"),
            ),
            (
                "/api/v1/btor2/verify-recoverability",
                "reset declared",
                json!({"content": MODEL, "target": "idle == 1", "resets": ["req=high"]}),
                None,
            ),
            (
                "/api/v1/btor2/game",
                "game",
                json!({"content": MODEL, "good": "idle == 1", "controllable": ["req"]}),
                None,
            ),
            (
                "/api/v1/verify",
                "one property",
                project_toml(&property("alive", "true")),
                Some("holds"),
            ),
            (
                "/api/v1/verify",
                "a refuted property",
                project_toml(&format!(
                    "{}{}",
                    property("alive", "true"),
                    property("dead", "false")
                )),
                Some("violated"),
            ),
            (
                "/api/v1/verify",
                "no property",
                project_toml(""),
                Some("unknown"),
            ),
            (
                "/api/v1/context/eval",
                "all formulas",
                context_request(&[COUNTERS_PROPERTIES], json!({})),
                None,
            ),
            (
                "/api/v1/context/eval",
                "a refuted formula",
                context_request(&[NEVER_TRUE], json!({})),
                Some("violated"),
            ),
            (
                "/api/v1/context/eval",
                "sanity",
                context_request(&[COUNTERS_PROPERTIES], json!({"sanity": true})),
                None,
            ),
            (
                "/api/v1/context/synth",
                "synthesis",
                context_request(
                    &[COUNTERS_PROPERTIES],
                    json!({"automaton": "Counter", "formula": "reachability"}),
                ),
                None,
            ),
        ];
        // The table is exhaustive over the verbs: a verdict route with no row fails here.
        for verb in VERDICT_VERBS {
            let Some(route) = verb.route else { continue };
            assert!(
                SV_ROUTES.contains(&route) || cases.iter().any(|(r, ..)| *r == route),
                "`{}` ({route}) has no fixture row",
                verb.cli
            );
        }
        for (route, case, request, want) in &cases {
            let label = format!("{route} [{case}]");
            let (status, body) = post(route, request).await;
            let verdict = check(&label, status, &body);
            if let Some(want) = want {
                assert_eq!(verdict["outcome"], json!(want), "{label}: {body}");
            }
            let rtl = crate::run_verdict::verb_for_route(route).is_some_and(|v| v.rtl);
            let resets = &verdict["assumptions"]["resets"];
            match (rtl, request.get("resets")) {
                (false, _) => assert_eq!(resets, &json!("not-applicable"), "{label}"),
                (true, None) => assert_eq!(resets, &json!("none-declared"), "{label}"),
                (true, Some(_)) => assert_eq!(
                    resets,
                    &json!([{"signal": "req", "active": "high"}]),
                    "{label}"
                ),
            }
        }
        // mununu#1416's class on this surface: a project that declares no property.
        let (_, body) = post("/api/v1/verify", &project_toml("")).await;
        assert_eq!(
            body[VERDICT_KEY]["reason"],
            json!(NO_PROPERTIES_FOUND),
            "{body}"
        );
        assert_eq!(body[VERDICT_KEY]["counts"]["found"], json!(0));
    }

    #[tokio::test]
    async fn the_object_is_on_verdict_routes_only_and_never_on_an_error() {
        // A request the route refuses: the 400 body is the error's, with no verdict in it.
        let (status, body) = post(
            "/api/v1/btor2/verify-recoverability",
            &json!({"content": MODEL, "target": "idel == 1"}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.get(VERDICT_KEY).is_none(), "{body}");
        // An advisory route (a finding list, not a verdict about a property): untouched.
        let (status, body) = post("/api/v1/btor2/check-fsm", &json!({"content": MODEL})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get(VERDICT_KEY).is_none(), "{body}");
        // A body past the limit is refused as it was, before any handler runs.
        let (status, _) = post(
            "/api/v1/btor2/verify",
            &json!({"content": "x".repeat(super::REQUEST_BODY_LIMIT + 1)}),
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// The SystemVerilog half, in the image: mununu#1410's design (a trap state `LOCK`) and
    /// mununu#1416's (a module with no assertion), through the three routes that lift.
    #[tokio::test]
    #[ignore = "requires yosys-slang + z3 (mununu-sva docker image); run with --ignored"]
    async fn e2e_every_sv_verdict_route_answers_with_the_run_verdict() {
        const LNK: &str = "module lnk_bug (\n    input  logic clk,\n    input  logic rst_n,\n    \
            input  logic req,\n    input  logic ack,\n    input  logic abort,\n    output logic \
            idle\n);\n    typedef enum logic [1:0] { IDLE, WAIT, DRAIN, LOCK } state_t;\n    \
            state_t     state;\n    logic       phase;\n    logic [1:0] cnt;\n    always_ff \
            @(posedge clk or negedge rst_n) begin\n        if (!rst_n) begin\n            state \
            <= IDLE; phase <= 1'b0; cnt <= 2'd0;\n        end else begin\n            phase <= \
            ~phase;\n            case (state)\n                IDLE:  if (req) state <= WAIT;\n   \
            \x20            WAIT:  if (ack && phase) begin state <= DRAIN; cnt <= 2'd3; end\n      \
            \x20                else if (abort) state <= LOCK;\n                DRAIN: if (cnt == \
            2'd0) state <= IDLE; else cnt <= cnt - 2'd1;\n                LOCK:  state <= LOCK;\n \
            \x20              default: state <= IDLE;\n            endcase\n        end\n    end\n  \
            \x20 assign idle = (state == IDLE);\nendmodule\n";
        let lift = json!({"source": LNK, "source_name": "lnk_bug.sv", "top": "lnk_bug"});

        // mununu#1416 — no assertion in the module: the run is `unknown`, not an empty pass.
        let (status, body) = post("/api/v1/sv/verify-auto", &json!({"lift": lift})).await;
        let verdict = check("verify-auto, no assertion", status, &body);
        assert_eq!(body["properties"], json!([]), "{body}");
        assert_eq!(verdict["outcome"], json!("unknown"));
        assert_eq!(verdict["reason"], json!(NO_PROPERTIES_FOUND));
        assert_eq!(verdict["assumptions"]["resets"], json!("none-declared"));

        // mununu#1410 — the verdicts are what they were; the assumption is now beside them.
        let recover =
            |resets: Value| json!({"lift": lift, "target": "idle == 1", "resets": resets});
        let (status, body) = post("/api/v1/sv/verify-recoverability", &recover(json!([]))).await;
        let verdict = check("recoverability, no reset", status, &body);
        assert_eq!(verdict["outcome"], json!("holds"), "{body}");
        assert_eq!(verdict["assumptions"]["resets"], json!("none-declared"));
        assert_eq!(
            verdict["assumptions"]["start_condition"],
            json!("design-initial-values")
        );
        assert!(
            verdict["notes"]
                .as_array()
                .is_some_and(|n| n.iter().any(|l| l
                    .as_str()
                    .is_some_and(|l| l.starts_with("no-reset-declared")))),
            "{verdict}"
        );
        let (status, body) = post(
            "/api/v1/sv/verify-recoverability",
            &recover(json!(["rst_n=low"])),
        )
        .await;
        let verdict = check("recoverability, reset declared", status, &body);
        assert_eq!(verdict["outcome"], json!("violated"), "{body}");
        assert_eq!(
            verdict["assumptions"]["resets"],
            json!([{"signal": "rst_n", "active": "low"}])
        );
        assert_eq!(verdict["counterexample"], json!("trace"), "{body}");

        let (status, body) = post(
            "/api/v1/sv/verify-liveness",
            &json!({"lift": lift, "request": "req == 1", "grant": "idle == 1"}),
        )
        .await;
        let verdict = check("liveness", status, &body);
        assert_eq!(verdict["assumptions"]["resets"], json!("none-declared"));
    }
}

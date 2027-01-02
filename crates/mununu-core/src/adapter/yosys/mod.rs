//! Yosys child-process driver — elaborates SystemVerilog to BTOR2.
//!
//! # Architecture (per §13.4 of the RTL roadmap)
//!
//! Yosys is invoked **as a child process** via [`std::process::Command`].
//! No linking. No FFI. Yosys is ISC-licensed; the integration is license-clean
//! for any mununu downstream license.
//!
//! ```text
//!   .sv source ─► tempdir/work.sv
//!                       │
//!                       ▼  yosys -p "read_slang --ignore-assertions ...; hierarchy -top X; ...; chformal -lower; write_btor ..."
//!                       │
//!                  tempdir/design.btor
//!                       │
//!                       ▼  super::btor2::parser::parse(...)
//!                  Btor2File ─► AdapterIR ─► CTXDSL
//! ```
//!
//! # Hard rules
//!
//! - **Never enable Yosys's optional Verific frontend.** It is commercial and
//!   would taint the binary. The driver passes `-p` and, only when
//!   `MUNUNU_YOSYS_SLANG_PLUGIN` names one, `-m <plugin>`. The front end is
//!   yosys-slang's `read_slang` (N1, 2026-11-04) — built into yosys ≥ 0.71 and the
//!   pinned `mununu-sva` image; `read_verilog` after sv2v survives only as the
//!   dev-only differential oracle of `test_support` builds ([`SvFrontend::Verilog`]).
//! - **No persistent state in the working tree.** The driver writes only to
//!   a per-call tempdir which is removed (or kept for inspection if
//!   `MUNUNU_KEEP_YOSYS_TMP=1` is set).
//!
//! # Phase 1 scope
//!
//! - Single SV file or multiple SV files passed as `additional_sources`.
//! - User specifies the top module via [`YosysOptions::top`] or it is inferred
//!   from the file name (best-effort).
//! - Multi-clock SVA, classes, and Verific-only constructs are out of scope —
//!   Yosys errors will surface with a layer-tagged context (`adapter/yosys: ...`).

/// N0.2 — the content-addressed cache of the lift's raw tool outputs (`MUNUNU_LIFT_CACHE_DIR`).
pub mod lift_cache;
/// R-MM (KMTS multi-module composition) — netlist-driven driver.
pub mod multi_module;
pub mod netlist;
pub mod source_manifest;

use crate::adapter::lift_decisions::{LiftDecisions, LiftReader, lift_decision_notes, note_line};
use crate::adapter::{
    AdapterError, AdapterErrorKind, AdapterOptions, AdapterOutput, FormatAdapter, SourceFormat,
    SourceInfo,
};
#[cfg(feature = "test_support")]
use lift_cache::Sv2vManifest;
use lift_cache::{
    AttemptManifest, CachedLift, LIFT_CACHE_FORMAT, LiftCache, LiftCacheKey, LiftCacheOutcome,
    LiftManifest, ToolIdentity, collect_include_files, file_stamp, frontend_from_tag, frontend_tag,
    key_include_directives, resolve_binary,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Per-invocation wall-clock cap for the per-module BTOR2 emission path
/// ([`translate_sv_per_module`]). That path runs one FULL yosys elaboration PER
/// submodule (re-reading the whole source set each time) and is designed for the
/// SMALL multi-module fixtures the M.0–M.4 milestones use, where each call is
/// sub-second. On a large real design a single call can thrash for minutes (or
/// exhaust memory); this bound turns that into a clean, explained failure instead
/// of an indefinite hang. Generous (60×+ the expected per-call time) so it never
/// trips on the fixtures the feature actually targets.
const PER_MODULE_YOSYS_TIMEOUT: Duration = Duration::from_secs(60);

/// The RTL front end of the SV → BTOR2 lift. The product has one: yosys-slang's `read_slang`
/// (N1, 2026-11-04) — a full SystemVerilog front end, built into yosys ≥ 0.71 and the pinned
/// `mununu-sva` image (`MUNUNU_YOSYS_SLANG_PLUGIN` names a plugin to load on a yosys without
/// it). `Verilog` — yosys `read_verilog` after sv2v — is the dev-only differential oracle of
/// `test_support` builds (two lifts of one source, the verdicts compared); the CLI and the API
/// never produce it, and a product build refuses it with a reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SvFrontend {
    /// yosys-slang's `read_slang`: the product front end.
    #[default]
    Slang,
    /// `read_verilog` after sv2v: the dev-only oracle (`test_support`); refused elsewhere.
    #[doc(hidden)]
    Verilog,
}

impl SvFrontend {
    /// Human-readable lift label for `ModelDiagnostics::frontend`.
    pub fn lift_label(self) -> &'static str {
        match self {
            SvFrontend::Slang => "yosys-slang (read_slang)",
            SvFrontend::Verilog => "read_verilog + sv2v",
        }
    }
}

/// Yosys-specific options.
#[derive(Debug, Clone, Default)]
pub struct YosysOptions {
    /// Top-level module (if empty, the driver lets Yosys auto-detect).
    pub top: Option<String>,
    /// Additional SV source files to compile alongside the primary input.
    pub additional_sources: Vec<(String, String)>,
    /// Extra on-disk include-search directories, forwarded to the RTL
    /// front-end as `-I<dir>` flags (`read_slang`). This lets a caller resolve
    /// `` `include "frag.vh" `` directives against the *original* source
    /// tree WITHOUT having to pass every include fragment as a compiled
    /// `additional_sources` entry — passing a mid-module fragment as a
    /// standalone source makes the parser compile it in isolation, which
    /// fails (`syntax error, unexpected TOK_ELSE/TOK_ENDMODULE`). The
    /// per-design source-manifest lift (multi-file AssertLLM2 corpus)
    /// populates this so only real compilation units are read while
    /// includes still resolve.
    ///
    /// **Default**: empty (only the staging tempdir + primary source dir
    /// are searched, the historical behaviour). Populated from the CLI
    /// `--include-dir` flag; no API/UI analog (those pass source *content*
    /// by name, so an on-disk search directory is a local-filesystem-only
    /// concept — the flat name-staging of `additional_sources` already
    /// resolves cross-file includes on those surfaces).
    pub extra_include_dirs: Vec<PathBuf>,
    /// Module-parameter overrides applied BEFORE elaboration sizes the design — slang
    /// `-G <name>=<value>` at read time (slang elaborates then). Each entry is `(lhs, value)`
    /// where `lhs` is a bare parameter name `NAME` (applied to the top module) or a scoped
    /// `MODULE.NAME` (applied by its bare name — `-G` is top-scoped). This lets a caller shrink
    /// a parameterised timing interval so the design's counters get smaller — a 20000-cycle
    /// power-up wait sizing a 15-bit counter becomes a 10-bit counter at `INIT_WAIT=4` —
    /// without a wrapper module (which would rename the SVA atoms and break binding).
    ///
    /// SOUNDNESS / scope: the verdict is scoped to the overridden parameters
    /// (echoed in the transcript + JSON report). A parameter the design does not
    /// carry is an ERROR surfaced from the lift — never a silent drop (contrast
    /// `--pin`, mununu#459); the name is validated upstream against the slang AST
    /// (`read_slang` itself would ignore an unknown `-G`).
    ///
    /// **Default**: empty. Populated from the CLI `--param NAME=VALUE` flag / the
    /// API `params` field. The dev-only `read_verilog` oracle applies them as
    /// `chparam` passes before `hierarchy`.
    pub params: Vec<(String, String)>,
    /// Optional original path of the primary SV source. Used only to
    /// rewrite the `source_file` field of any auto-emitted black-box
    /// sidecar (Document B task B3) — yosys sees the SV as `work.sv` inside a per-call staging
    /// directory (mununu#1138), so without this hint the sidecars would name `work.sv`. The user
    /// expects the path of the file they actually invoked mununu on.
    pub primary_source_path: Option<String>,
    /// The RTL front end: [`SvFrontend::Slang`] (the default and the only product front
    /// end); [`SvFrontend::Verilog`] is the dev-only oracle of `test_support` builds.
    pub frontend: SvFrontend,
    /// When `true`, the per-submodule BTOR2 emission path is engaged
    /// (R.0b — KMTS pivot). Each submodule reachable from the top is
    /// emitted as its own BTOR2 file by running Yosys once per
    /// submodule with `hierarchy -top <m>` (no `flatten`). The R.2
    /// KMTS lifter consumes the per-submodule outputs; the top-level
    /// netlist drives composition (per
    /// [`docs/design/native-sv-abstraction.md`](../../docs/design/native-sv-abstraction.md)
    /// §3 and §4).
    ///
    /// This is *independent* of the legacy single-BTOR2 path: callers
    /// that set this opt out of the existing `translate_sv` and use
    /// [`translate_sv_per_module`] instead.
    pub per_module_btor: bool,
    /// When set, the per-submodule BTOR2 files are persisted to this
    /// directory (one `<module_name>.btor2` per submodule) for
    /// downstream consumption / inspection. The directory is created
    /// if missing. When `None` (default), the per-submodule files live
    /// in a transient per-call tempdir and are dropped after the
    /// per-module translation completes — the [`AdapterOutput`]s still
    /// carry the CLTS, sidecars, and partition summaries the BTOR2
    /// adapter produced.
    pub per_module_output_dir: Option<PathBuf>,
    /// Control-slice cut points: net names to replace with a free
    /// `$anyseq` input in the SV → BTOR2 lift (Yosys `cutpoint w:<net>`),
    /// spliced after `proc`/`write_json` and before `flatten`. The net's
    /// datapath fanin then drops out via cone-of-influence — the sound,
    /// netlist-level way to shrink a wide FSM's cone so `--engine
    /// exact-symbolic` fits (the `control_slice.py` prototype done in the
    /// engine; here `cutpoint` handles reg/wire/width/multi-driver
    /// uniformly, no source rewriting).
    ///
    /// **SOUNDNESS — this is an OVER-APPROXIMATION.** A freed net becomes
    /// nondeterministic, which only *adds* transitions. A definite HOLDS
    /// therefore transfers to the concrete RTL (safety + over-approx =
    /// sound).
    ///
    /// That claim was **false in practice until mununu#498**: `cutpoint`
    /// emits the freed net as a Yosys `$anyseq`, which BTOR2 encodes as a
    /// `state` with no `next` line, and the engines read such a state as a
    /// *held register* pinned to its (absent, therefore zero) init. The
    /// freed net was nailed to 0 — an UNDER-approximation, the exact
    /// opposite of what this paragraph promises, so a cut could turn a
    /// concretely-false safety property into `HOLDS`. A `state` with no
    /// `next` is now classified as a free input at the STS-IR seam
    /// (`BtorSts::states_with_next`), and
    /// `e2e_cutpoint_stays_an_over_approximation_no_verdict_flips` pins the
    /// guarantee end-to-end: no property may change verdict when a cut is
    /// applied to the reduced `mini_fetch` FSM.
    ///
    /// A definite VIOLATED is sound only when the counterexample
    /// is guard-independent — the canonical case being an *orphaned* FSM
    /// state (in-degree 0), which no freed guard can make reachable, so
    /// `AG EF <orphaned-state>` stays soundly VIOLATED. A general VIOLATED
    /// under cut points may be spurious; verify-auto surfaces a
    /// `control-slice` ScopeCaveat note when this vector is non-empty.
    ///
    /// Names are validated to a safe identifier charset before being
    /// interpolated into the Yosys `-p` script (no injection). Default:
    /// empty (no cut points).
    pub cutpoint_signals: Vec<String>,
    /// mununu#1214 — the sources whose text the request replaced for the lift, by name
    /// (`--lift-override`, `lift.lift_overrides`). Set by
    /// `slang::verify_auto::apply_lift_overrides`, which also puts the replacement texts in
    /// place; the lift reads it only to report it (`lift_decisions`). Default: empty.
    pub replaced_sources: Vec<String>,
    /// When `true`, a design whose flops sit in more than one clock domain (distinct clock nets,
    /// or both edges of one net) is lifted anyway, every domain stepping on the one implicit
    /// clock of the BTOR2 model. **SOUNDNESS:** the domains only ever tick together, so a
    /// crossing defect that needs one domain to tick while the other does not (a lost pulse, an
    /// incoherent multi-bit bus) is invisible and a HOLDS does not transfer. For several input
    /// clocks or a gated clock that is an under-approximation of the interleavings and a
    /// VIOLATED transfers; for a divided clock, a constant, a clock with no driver in the lifted
    /// design or both edges of one clock, lockstep is not a run of the design and neither verdict
    /// transfers (mununu#1202; `MergedClockShape` words the report's caveat by the shape).
    /// Roadmap B2: it also lets through a design whose one domain is a
    /// DERIVED clock (gated, divided, muxed — [`ClockDomain::derived_from`]), which the model then
    /// ticks on every step. Default `false`: such a
    /// design is refused at lift time ([`clock_domains_with_hierarchy`]). It also lets through a clock the
    /// lifted design holds no driver for (mununu#1148, mununu#1180).
    ///
    /// mununu#1181 — every verb that takes the opt-in reports what it merged: the lift result
    /// carries the domains ([`SvLiftResult::clock_domains`]) and the caller turns them into the
    /// `clock-domains-merged` caveat and the clock-root notes
    /// ([`lift_clock_notes`](crate::adapter::slang::verify_auto::lift_clock_notes)). The entry
    /// that returns the model alone ([`sv_to_btor2`]) has nowhere to carry them and refuses the
    /// opt-in. The policy test `every_lift_that_can_merge_clock_domains_reports_them` lists the
    /// callers of the entry that can merge.
    pub merge_clock_domains: bool,
}

/// SV-via-Yosys adapter — wraps the BTOR2 path with a Yosys subprocess.
pub struct YosysAdapter;

impl FormatAdapter for YosysAdapter {
    fn detect(_content: &str) -> bool {
        // Detection of "this is SV that should go through Yosys" happens at
        // the format-routing layer (CLI flag `--frontend yosys`, or the
        // `.sv`/`.v` extension when the user opts into the Yosys path).
        // The bare-content detector returns false so auto_translate does
        // not accidentally route plain SV here.
        false
    }

    fn translate(content: &str, options: &AdapterOptions) -> Result<AdapterOutput, AdapterError> {
        translate_sv(content, options, &YosysOptions::default())
    }
}

/// Translate SystemVerilog source to AdapterOutput by invoking Yosys and
/// reading back the BTOR2.
/// The flattened-design artifacts produced by [`run_sv_flatten_btor2`]:
/// the BTOR2 text, the pre-flatten hierarchy JSON (empty when Yosys did
/// not emit it), and the staged primary-source path (for rewriting
/// tempdir paths back to the user's invocation path).
struct SvFlattenArtifacts {
    btor2: String,
    hier_json: String,
    staged_primary: String,
    /// The front end that produced this BTOR2 — `ModelDiagnostics::frontend`.
    frontend_used: SvFrontend,
    /// `Some(reason)` when the first yosys run died in the BTOR backend with a
    /// topological loop and the script succeeded on a second run with `opt_clean`
    /// before `write_btor` (see [`backend_loop_retry_script`]).
    backend_retry: Option<String>,
    /// The clock domains of the flattened design ([`clock_domains_with_hierarchy`]); more than one only when
    /// [`YosysOptions::merge_clock_domains`] let the lift through.
    clock_domains: Vec<ClockDomain>,
    /// The flattened netlist the clock-domain scan read (yosys `write_json` of a copy cleaned
    /// by `opt_clean` with the named nets kept: every storage cell of the model is in it).
    flat_netlist_json: String,
    /// What the lift cache did for this lift (N0.2): `Off`, `Hit`, `Miss` or `Bypassed(why)`.
    cache: LiftCacheOutcome,
    /// mununu#1315 — what the unobservable-cell pass did to the lift's free cells
    /// ([`lift_model_passes`]); `None` when the lift had none.
    dead_free_cells: Option<crate::adapter::btor2::dead_free_cells::DeadFreeCells>,
    /// mununu#1338 — the lift's `dump A:top t:$mem_v2 %i`, the memories' shapes the range pass reads
    /// (`memory_range::parse_memory_dump`); empty when the design has none. Cached with the
    /// lift, since the pass runs on a cache hit too.
    memory_dump: String,
    /// mununu#1338 — what the range pass did to the memories ([`lift_model_passes`]).
    memory_range: Option<crate::adapter::btor2::memory_range::MemoryRangeGuards>,
}

/// Run the flattened Yosys script and return the design's BTOR2 text plus the
/// hierarchy snapshot. Shared by [`translate_sv`] (which bit-blasts the BTOR2) and
/// [`sv_discover_state_cells`] (which only reads the BTOR2's named state cells), so
/// the staging + Yosys-invocation logic lives in one place.
/// Net-type keywords that yosys `read_verilog` / the slang lowering reject in a
/// PORT header (`input tri0 baud8x`). A net type on a *port* only governs that
/// port's EXTERNAL resolution (a shared bus with pulls / wired-logic across
/// modules); verifying the module in isolation, an input is havoc'd and an
/// output is driven by the module's own logic, so dropping the qualifier is
/// SOUND — and for inputs it is *exact* (mununu havocs every input regardless of
/// net type). Without this the whole design is rejected at parse.
const PORT_NET_TYPE_KEYWORDS: &[&str] = &[
    "tri0", "tri1", "triand", "trior", "trireg", "wand", "wor", "supply0", "supply1", "uwire",
    "tri",
];

/// Drop a rejected net-type qualifier that directly follows a port direction
/// keyword (`input`/`output`/`inout`) — an A2 lift-widening normalization.
///
/// SCOPE: **ports only.** INTERNAL net-type declarations are left untouched:
/// their pull (`tri0` reads 0 undriven) and wired-resolution (`wand`/`wor`)
/// semantics DO affect the modeled behaviour, and stripping them soundly depends
/// on how an undriven net is read (`0` matches `tri0` but not `tri1`) —
/// a separate, gated follow-up. Port stripping needs no such gate because a port
/// net type is invisible to isolated single-module verification.
///
/// Tokenizes past `//`/`/* */` comments and `"…"` strings so a `tri0` inside a
/// comment/string is never rewritten, and skips escaped identifiers (`\tri0`).
/// A no-op (clone) when there is no such qualifier — safe to run on every staged
/// source. `input`/`output`/`inout` are reserved keywords (never identifiers),
/// so a net-type word immediately after one is unambiguously a port qualifier.
pub(crate) fn strip_port_net_types(src: &str) -> String {
    const DIRECTIONS: &[&str] = &["input", "output", "inout"];
    let bytes = src.as_bytes();
    // (start, end) byte spans of identifier/keyword words that lie in CODE
    // (outside comments/strings, not escaped identifiers).
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if c == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            // A leading backslash makes it an escaped identifier (a NAME) — skip.
            if start == 0 || bytes[start - 1] != b'\\' {
                words.push((start, i));
            }
        } else {
            i += 1;
        }
    }
    let mut removals: Vec<(usize, usize)> = Vec::new();
    for w in words.windows(2) {
        let d = &src[w[0].0..w[0].1];
        let n = &src[w[1].0..w[1].1];
        if DIRECTIONS.contains(&d) && PORT_NET_TYPE_KEYWORDS.contains(&n) {
            removals.push((w[1].0, w[1].1));
        }
    }
    if removals.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut last = 0;
    for (s, e) in removals {
        out.push_str(&src[last..s]);
        // Swallow the whitespace after the removed keyword so `input tri0 x`
        // collapses to `input x`, not `input  x`.
        let mut e2 = e;
        while e2 < bytes.len() && (bytes[e2] == b' ' || bytes[e2] == b'\t') {
            e2 += 1;
        }
        last = e2;
    }
    out.push_str(&src[last..]);
    out
}

/// The SV → flattened-BTOR2 lift: yosys-slang's `read_slang` (N1, 2026-11-04 — before it, an
/// `Auto` order tried `read_verilog`(+sv2v) first and fell back to slang on error, so every
/// OpenTitan lift ran yosys twice and the netlist came from sv2v's rewritten text while the
/// properties came from slang's AST of the original). One grammar, one lift, no fallback.
///
/// N0.2 — under `MUNUNU_LIFT_CACHE_DIR` the lift is looked up before a tool runs and stored
/// after; see [`run_sv_flatten_btor2_with`].
fn run_sv_flatten_btor2(
    content: &str,
    yopts: &YosysOptions,
    opt_in: MergeOptIn,
) -> Result<SvFlattenArtifacts, AdapterError> {
    run_sv_flatten_btor2_with(content, yopts, LiftCache::from_env().as_ref(), opt_in)
}

/// [`run_sv_flatten_btor2`] against an explicit lift cache (`None` = off) — N0.2. A hit returns
/// the stored raw tool outputs with mununu's post-processing (clock domains, the multi-clock
/// refusal) re-run on them; a miss runs the tools and stores the result; a cache that cannot be
/// used for this lift, or must not be ([`observed_tool_run`]), is bypassed, with the reason on
/// the artifacts — never a failure.
fn run_sv_flatten_btor2_with(
    content: &str,
    yopts: &YosysOptions,
    cache: Option<&LiftCache>,
    opt_in: MergeOptIn,
) -> Result<SvFlattenArtifacts, AdapterError> {
    let key = lift_cache_use(cache, content, yopts);
    if let (Some(c), Ok(Some(k))) = (cache, &key)
        && let Some(hit) = c.lookup(k)
        // mununu#1256, mununu#1487 — an entry holds the first run's model, which for a design
        // on both edges of one clock or on several independent clocks is the lockstep one
        // (`--merge-clock-domains` reads it). The model of such a design needs the second tool
        // run, so the lift runs.
        && !cached_lift_needs_the_second_run(&hit, yopts, opt_in)
    {
        tracing::info!(target: "mununu::lift_cache", index = k.index(), "lift cache hit");
        let mut artifacts = artifacts_from_cached(hit, yopts, opt_in)?;
        // mununu#1318 — a stored lift is checked like a fresh one: the entry was written by
        // whatever plugin ran then.
        refuse_partial_writes_split_by_the_plugin(&partial_writes_split_by_the_plugin(
            &artifacts.hier_json,
        ))?;
        lift_model_passes(&mut artifacts);
        return Ok(artifacts);
    }
    let mut artifacts = run_sv_flatten_btor2_concrete(content, yopts, opt_in)?;
    // mununu#1318 — before the model reaches any verb: a plugin that split a register on a
    // partial write left bits with no reset value and no hold, and the x reading would make a
    // free value of them with nothing in the report to say so.
    refuse_partial_writes_split_by_the_plugin(&partial_writes_split_by_the_plugin(
        &artifacts.hier_json,
    ))?;
    let second_run = artifacts.clock_domains.iter().any(|d| {
        matches!(
            d.root,
            ClockRoot::InputBothEdges { .. } | ClockRoot::InputTicked
        )
    });
    artifacts.cache = match &key {
        Ok(None) => LiftCacheOutcome::Off,
        // mununu#1256, mununu#1487 — the cache's key does not carry `--merge-clock-domains` or
        // the verb, and under them the same sources lift to another model, so the model of a
        // second run is never stored.
        Ok(Some(_)) if second_run => LiftCacheOutcome::Bypassed(
            "a design clocked on both edges of one clock, or on several clocks, is lifted by a \
             second tool run, which the cache does not hold"
                .to_string(),
        ),
        Ok(Some(_)) => LiftCacheOutcome::Miss,
        Err(reason) => LiftCacheOutcome::Bypassed(reason.clone()),
    };
    if let (Some(c), Ok(Some(k))) = (cache, &key)
        && !second_run
    {
        match c.store(k, &cached_lift_of(&artifacts)) {
            Ok(()) => tracing::info!(
                target: "mununu::lift_cache",
                index = k.index(),
                "lift cache miss: the lift is stored"
            ),
            Err(e) => tracing::warn!(
                target: "mununu::lift_cache",
                index = k.index(),
                "lift cache miss: the lift could not be stored ({e})"
            ),
        }
    }
    lift_model_passes(&mut artifacts);
    Ok(artifacts)
}

/// mununu#1315 — a free cell of the lift no named net, register, output or constraint can
/// observe, for any of its values in any state, is replaced by a constant before any reader
/// sees the model: every `sv` verb, its `x` count, the shadow dump and every engine read the
/// same lift (mununu#1328 — before, only `sv verify-auto` ran the pass, and the other verbs
/// counted the raw lift's cells). Runs on a cache hit too: the cache stores the lift as the
/// tools made it, so the two variables of the pass (`MUNUNU_DEAD_CELL_RLIMIT`,
/// `MUNUNU_DEAD_CELL_CAP`) are not part of its key. Exact: a removal needs the proof over all
/// states, so no verdict moves ([`crate::adapter::btor2::dead_free_cells`]).
fn lift_model_passes(artifacts: &mut SvFlattenArtifacts) {
    let (rewritten, dead_free_cells, memory_range) = lift_model_passes_from(
        &artifacts.btor2,
        &artifacts.memory_dump,
        "the flattened lift",
    );
    artifacts.btor2 = rewritten;
    artifacts.dead_free_cells = dead_free_cells;
    artifacts.memory_range = memory_range;
}

/// The passes over one lifted model, the one place every lift that writes a model runs them —
/// the flattened lift, each per-instance lift, the top shell of the composition — in the one
/// order: first the memory range pass (mununu#1338: an access past the end of an unpacked
/// array is a dropped write or a free read, the read's free value a cell like the x reading's),
/// then the unobservable-cell pass (mununu#1315), which sees that cell and removes it when
/// nothing observes it. Returns the model and the two tallies.
fn lift_model_passes_from(
    btor2: &str,
    memory_dump: &str,
    lift: &str,
) -> (
    String,
    Option<crate::adapter::btor2::dead_free_cells::DeadFreeCells>,
    Option<crate::adapter::btor2::memory_range::MemoryRangeGuards>,
) {
    use crate::adapter::btor2::memory_range;
    let memories = memory_range::parse_memory_dump(memory_dump);
    let (guarded, memory_range) = memory_range::guard_accesses_past_the_end(btor2, &memories);
    if let Some(g) = &memory_range {
        tracing::info!(
            target: "mununu::memory_range",
            lift,
            memories = g.memories,
            guarded = g.guarded,
            reads = g.reads,
            writes = g.writes,
            unmatched = g.unmatched.len(),
            "memory range pass"
        );
    }
    let (rewritten, dead_free_cells) = unobservable_cells_removed_from(&guarded, lift);
    (rewritten, dead_free_cells, memory_range)
}

/// The pass over one BTOR2 text, traced; the one place every lift that writes a model runs it —
/// the flattened lift, each per-instance lift, the top shell of the composition. mununu#1326 —
/// the per-module lift runs it too: the x reading of a dynamic select that cannot run past its
/// vector leaves a free cell nothing observes, and a per-module model is bit-blasted, where a
/// free cell of the read's width is 2^width more input combinations against the explicit
/// reader's cap. The per-module verbs return models and nothing about the lift (mununu#1181), so
/// the tally has no field there; a kept or stopped cell leaves the model as it was.
fn unobservable_cells_removed_from(
    btor2: &str,
    lift: &str,
) -> (
    String,
    Option<crate::adapter::btor2::dead_free_cells::DeadFreeCells>,
) {
    let started = std::time::Instant::now();
    let (rewritten, tally) = crate::adapter::btor2::dead_free_cells::remove_unobservable(btor2);
    if let Some(t) = &tally {
        tracing::info!(
            target: "mununu::dead_free_cells",
            lift,
            checked = t.checked,
            removed = t.removed,
            kept = t.kept,
            stopped = t.stopped,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "unobservable-cell pass"
        );
    }
    (rewritten, tally)
}

/// What this lift does with the cache: `Ok(None)` when the cache is off, `Ok(Some(key))` to
/// look the lift up and store it, `Err(why)` for a bypass (logged at `warn`): the lift runs its
/// tools and neither reads nor writes the cache.
fn lift_cache_use(
    cache: Option<&LiftCache>,
    content: &str,
    yopts: &YosysOptions,
) -> Result<Option<LiftCacheKey>, String> {
    let Some(c) = cache else { return Ok(None) };
    observed_tool_run()
        .map_or_else(|| lift_cache_key(content, yopts), Err)
        .map(Some)
        .inspect_err(|reason| {
            tracing::warn!(
                target: "mununu::lift_cache",
                dir = %c.dir().display(),
                "lift cache bypassed: {reason}"
            );
        })
}

/// `MUNUNU_KEEP_YOSYS_TMP` (`1` / `true`): a lift's staging directory is kept.
fn keep_yosys_tmp() -> bool {
    crate::adapter::env_var::read("MUNUNU_KEEP_YOSYS_TMP")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// `MUNUNU_DEBUG_YOSYS_SCRIPT` (set): the script of each yosys run is printed on stderr.
fn debug_yosys_script() -> bool {
    crate::adapter::env_var::read("MUNUNU_DEBUG_YOSYS_SCRIPT").is_some()
}

/// A variable that shows a lift's tool run, and the function that says whether it is in force.
type ToolRunObserver = (&'static str, fn() -> bool);

/// The variables that show a lift's tool run, each with its reader. A cache hit runs no tool:
/// it has no staging directory to keep and no script to print. So a lift under one of these
/// does not use the cache (mununu#1232 — before it, the variable did nothing on a hit and
/// nothing said so). A variable that shows what a tool run did belongs in this table.
const TOOL_RUN_OBSERVERS: [ToolRunObserver; 2] = [
    ("MUNUNU_KEEP_YOSYS_TMP", keep_yosys_tmp),
    ("MUNUNU_DEBUG_YOSYS_SCRIPT", debug_yosys_script),
];

/// `Some(why)` when a variable of [`TOOL_RUN_OBSERVERS`] is in force: the reason this lift
/// bypasses the cache, in the words of [`LiftCacheOutcome::Bypassed`].
fn observed_tool_run() -> Option<String> {
    let (name, _) = TOOL_RUN_OBSERVERS.iter().find(|(_, in_force)| in_force())?;
    Some(format!(
        "`{name}` is set and shows a tool run, so the tools ran and the lift cache was neither \
         read nor written; unset it to use the cache"
    ))
}

/// The cache key of this lift: the manifest of what it would tell its tools (N0.2). `Err` names
/// why none can be built (no yosys, an include tree over the walk cap, …) — a bypass.
fn lift_cache_key(content: &str, yopts: &YosysOptions) -> Result<LiftCacheKey, String> {
    let yosys = locate_yosys().map_err(|e| e.message)?;
    let banner = yosys_banner(&yosys).map_err(|e| e.message)?;
    // The binary's size and mtime beside its banner: a yosys rebuilt at the same version
    // banner is another tool (mununu#956).
    let bin = resolve_binary(&yosys)
        .ok_or_else(|| format!("cannot resolve the yosys binary `{}`", yosys.display()))?;
    let manifest = lift_manifest(
        content,
        yopts,
        ToolIdentity {
            path: yosys.display().to_string(),
            identity: format!("{banner}\n{}", file_stamp(&bin)?),
        },
    )?;
    LiftCacheKey::new(&manifest)
}

/// What this lift would tell its tools, planned by [`plan_lift`] against a placeholder staging
/// directory — the same planner the run executes, so the key cannot drift from the run.
/// `yosys` is the located binary's identity.
fn lift_manifest(
    content: &str,
    yopts: &YosysOptions,
    yosys: ToolIdentity,
) -> Result<LiftManifest, String> {
    let dir = Path::new("/mununu-lift-cache/staging");
    let plan = plan_lift(content, yopts, dir).map_err(|e| e.message)?;
    let staged: Vec<(String, String)> = plan
        .staged
        .iter()
        .map(|(p, text)| {
            let rel = p.strip_prefix(dir).unwrap_or(p);
            (rel.to_string_lossy().into_owned(), text.clone())
        })
        .collect();
    // The directories a tool may read `include`d files from: the script's `-I` dirs (and the
    // oracle's sv2v dirs).
    #[allow(unused_mut)]
    let mut include_dirs: Vec<PathBuf> = yopts.extra_include_dirs.clone();
    #[cfg(feature = "test_support")]
    let sv2v = match &plan.sv2v {
        Some(s) => {
            include_dirs.extend(
                s.include_dirs
                    .iter()
                    .filter(|d| d.as_path() != dir)
                    .cloned(),
            );
            Some(Sv2vManifest {
                tool: ToolIdentity {
                    path: s.bin.display().to_string(),
                    identity: sv2v_version(&s.bin).map_err(|e| e.message)?,
                },
                argv: sv2v_args(&s.sources, &s.include_dirs),
            })
        }
        None => None,
    };
    #[cfg(not(feature = "test_support"))]
    let sv2v = None;
    let plugin = plan
        .plugin
        .as_deref()
        .map(|arg| ToolIdentity::of_plugin(arg, Path::new(&yosys.path)))
        .transpose()?;
    Ok(LiftManifest {
        format: LIFT_CACHE_FORMAT,
        crate_version: env!("CARGO_PKG_VERSION"),
        yosys,
        attempt: AttemptManifest {
            frontend: frontend_tag(plan.frontend_used),
            script: plan.script,
            cwd_in_staging_dir: plan.yosys_cwd.is_some(),
            plugin,
            sv2v,
        },
        include_dirs: include_dirs
            .iter()
            .map(|d| {
                absolute_include_dir(d)
                    .map(|a| a.display().to_string())
                    .map_err(|e| e.message)
            })
            .collect::<Result<_, _>>()?,
        include_files: {
            let mut files = collect_include_files(&include_dirs)?;
            let walked: Vec<String> = files
                .iter()
                .filter_map(|(_, c)| c.strip_prefix("t:").map(str::to_string))
                .collect();
            let texts: Vec<&str> = staged
                .iter()
                .map(|(_, t)| t.as_str())
                .chain(walked.iter().map(String::as_str))
                .collect();
            key_include_directives(&texts, &mut files)?;
            files
        },
        staged,
    })
}

/// The artifacts of a cache hit: the stored raw outputs, with everything mununu derives from
/// them computed afresh — so a change to that code applies to hits as to misses.
fn artifacts_from_cached(
    hit: CachedLift,
    yopts: &YosysOptions,
    opt_in: MergeOptIn,
) -> Result<SvFlattenArtifacts, AdapterError> {
    let frontend_used = frontend_from_tag(&hit.frontend_used).ok_or_else(|| AdapterError {
        kind: AdapterErrorKind::ParseError,
        // mununu#1121 — `LiftCache::lookup` already treats such an entry as a miss, so a hit
        // that reaches here is ours, not the user's; say so rather than send them to the cache.
        message: format!(
            "adapter/yosys: lift cache entry names an unknown front end `{}` (expected one of: {}); \
             the cache lookup treats such an entry as a miss, so reaching this is a mununu defect \
             (please report)",
            hit.frontend_used,
            lift_cache::FRONTEND_TAGS.join(", ")
        ),
        location: None,
    })?;
    // mununu#1198 — a stored netlist the scan cannot read is not "no storage cell on any
    // clock": the hit is refused before the multi-clock refusal is asked anything, under the
    // opt-in too (its `clock-domains-merged` note is written from these domains). Only the
    // flattened netlist is read again here, by the scan itself; `LiftCache::lookup` is what
    // checks both snapshots of an entry.
    // mununu#1217 — a stored lift is checked like a fresh one: an entry written before the
    // check holds the design with nothing cut at a name of no net.
    refuse_cut_points_on_no_net(
        &hit.hier_json,
        &yopts.cutpoint_signals,
        Path::new(STAGED_HIER_JSON),
    )?;
    let clock_domains = clock_domains_with_hierarchy(&hit.flat_netlist_json, &hit.hier_json)
        .map_err(|damage| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: crate::adapter::owner::mununu_defect(&format!(
                "adapter/yosys: the lift cache entry's flattened netlist snapshot cannot be used \
                 ({damage}); the cache lookup treats such an entry as a miss, so the clock check \
                 was reached without a netlist to run on"
            )),
            location: None,
        })?;
    refuse_merged_clock_domains(&clock_domains, yopts, opt_in)?;
    Ok(SvFlattenArtifacts {
        btor2: hit.btor2,
        hier_json: hit.hier_json,
        staged_primary: hit.staged_primary,
        frontend_used,
        backend_retry: hit.backend_retry,
        clock_domains,
        flat_netlist_json: hit.flat_netlist_json,
        cache: LiftCacheOutcome::Hit,
        dead_free_cells: None,
        memory_dump: hit.memory_dump,
        memory_range: None,
    })
}

/// The raw outputs and process facts of a successful lift, as the cache stores them.
fn cached_lift_of(a: &SvFlattenArtifacts) -> CachedLift {
    CachedLift {
        btor2: a.btor2.clone(),
        hier_json: a.hier_json.clone(),
        flat_netlist_json: a.flat_netlist_json.clone(),
        staged_primary: a.staged_primary.clone(),
        frontend_used: frontend_tag(a.frontend_used).to_string(),
        backend_retry: a.backend_retry.clone(),
        memory_dump: a.memory_dump.clone(),
    }
}

/// Everything one lift will do, decided before any tool runs: the files to stage, where
/// yosys runs and with which plugin, the exact script (and, for the dev-only oracle, the sv2v
/// invocation). [`run_sv_flatten_btor2_concrete`] executes it against a real staging directory; the
/// lift cache renders it against a placeholder one (N0.2, [`lift_manifest`]), so the cache key
/// is exactly what runs and cannot drift from it.
/// mununu#1138 — the names of the lift's outputs inside the staging directory, as the script
/// writes them (relative: yosys runs there) and as the run reads them (`dir.join(..)`).
const STAGED_BTOR: &str = "design.btor";
const STAGED_HIER_JSON: &str = "hier.json";

/// mununu#1138 — a path as a yosys-native command (`write_json`, `write_btor`, `read_verilog`)
/// takes it: quoted as one token when it carries whitespace (measured: yosys's own commands
/// strip the quotes; `read_slang` does not, so its paths are never quoted and never carry a
/// space — the staged ones are relative, the caller's include directories are links it names).
fn yosys_path_arg(path: &Path) -> String {
    let text = path.display().to_string();
    if text.chars().any(char::is_whitespace) {
        format!("\"{text}\"")
    } else {
        text
    }
}

/// mununu#1138 — the caller's include directories as the staging directory will hold them:
/// `(dir/inc<i>, the directory made absolute without resolving links — [`absolute_include_dir`],
/// every relative form included)`. Empty where symbolic links are not available (then the
/// absolute path is written, see [`script_include_dirs`]).
fn plan_include_links(
    dir: &Path,
    include_dirs: &[PathBuf],
) -> Result<Vec<(PathBuf, PathBuf)>, AdapterError> {
    if !cfg!(unix) {
        return Ok(Vec::new());
    }
    include_dirs
        .iter()
        .enumerate()
        .map(|(i, d)| Ok((dir.join(format!("inc{i}")), absolute_include_dir(d)?)))
        .collect()
}

/// What the script writes for the caller's include directories: the links' names relative to
/// the staging directory yosys runs in (`inc0`, `inc1`, …), or, without links, the directories
/// made absolute without resolving them.
fn script_include_dirs(dir: &Path, include_links: &[(PathBuf, PathBuf)]) -> Vec<PathBuf> {
    include_links
        .iter()
        .map(|(link, _)| {
            link.strip_prefix(dir)
                .map(Path::to_path_buf)
                .unwrap_or_else(|_| link.clone())
        })
        .collect()
}

/// mununu#1138 — create the planned include links inside the staging directory.
#[cfg(unix)]
fn stage_include_links(include_links: &[(PathBuf, PathBuf)]) -> Result<(), AdapterError> {
    for (link, target) in include_links {
        std::os::unix::fs::symlink(target, link).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys: could not stage the include directory `{}` as the link `{}`: \
                 {e}; the lift needs symbolic links in its staging root (set \
                 `MUNUNU_LIFT_STAGING_ROOT` to a directory on a filesystem that has them) and \
                 no additional source named `{}`",
                target.display(),
                link.display(),
                link.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            location: None,
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn stage_include_links(_include_links: &[(PathBuf, PathBuf)]) -> Result<(), AdapterError> {
    Ok(())
}

struct LiftPlan {
    /// The staged primary, `<dir>/work.sv`.
    primary: PathBuf,
    /// `(path under the staging dir, content)` — the primary first, each already through
    /// `strip_port_net_types`.
    staged: Vec<(PathBuf, String)>,
    /// The oracle's sv2v pass (`test_support` only; the product plans none).
    #[cfg(feature = "test_support")]
    sv2v: Option<Sv2vPlan>,
    /// yosys runs inside the staging directory (mununu#1138 for every lift; the oracle did so
    /// since mununu#806, when it reads sv2v's output by its bare name — the names it mints
    /// depend on it). Always `Some`; the field stays an `Option` for the manifest's rule.
    yosys_cwd: Option<PathBuf>,
    /// mununu#1138 — `(link under the staging directory, the caller's include directory, made
    /// absolute without resolving links)`: the script names the link (`-Iinc0`), so no caller
    /// path reaches `read_slang`, which takes a path as one unquoted token. On a platform
    /// without symbolic links the absolute path is written instead (`include_links` is empty).
    include_links: Vec<(PathBuf, PathBuf)>,
    /// The `-m` argument loading a slang plugin, when `MUNUNU_YOSYS_SLANG_PLUGIN` names one.
    plugin: Option<String>,
    script: String,
    frontend_used: SvFrontend,
    btor_path: PathBuf,
    hier_json_path: PathBuf,
}

/// The sv2v pass of a [`LiftPlan`]: binary, inputs, include dirs, output file (the oracle).
#[cfg(feature = "test_support")]
struct Sv2vPlan {
    bin: PathBuf,
    sources: Vec<PathBuf>,
    include_dirs: Vec<PathBuf>,
    out: PathBuf,
}

/// Plan one concrete lift of `content` staged under `dir` (which need not exist: the lift
/// cache plans against a placeholder). Touches no file; locates the tools it would run.
fn plan_lift(content: &str, yopts: &YosysOptions, dir: &Path) -> Result<LiftPlan, AdapterError> {
    // Security gate (OWASP command injection): every value below is interpolated unquoted into
    // the one `-p` script, so each is checked against its grammar before any text is built.
    validate_lift_inputs(yopts)?;
    let primary = dir.join("work.sv");
    // A2 — strip yosys/slang-rejected net-type qualifiers on port headers
    // (`input tri0 x`) so the design parses; sound (a port net type is invisible
    // to isolated single-module verification). No-op on sources without them.
    let mut staged = vec![(primary.clone(), strip_port_net_types(content))];
    for (name, src) in &yopts.additional_sources {
        staged.push((
            crate::adapter::staged_path(dir, name)?,
            strip_port_net_types(src),
        ));
    }
    let sources: Vec<PathBuf> = staged.iter().map(|(p, _)| p.clone()).collect();
    // mununu#1326 — the techmap [`READ_X_AS_FREE`] names, beside the sources (not one of them).
    staged.push((
        dir.join(STAGED_SHIFTX_TECHMAP),
        SHIFTX_X_TECHMAP.to_string(),
    ));

    // The front end (N1): yosys-slang's `read_slang`, built into yosys ≥ 0.71 and the pinned
    // image; `MUNUNU_YOSYS_SLANG_PLUGIN` names a plugin to load on a yosys without it. The
    // `read_verilog` + sv2v path is the dev-only oracle of `test_support` builds — a product
    // build refuses it here, with the reason, never with a silent swap.
    let slang_plugin = slang_plugin_arg();
    #[cfg(not(feature = "test_support"))]
    if yopts.frontend == SvFrontend::Verilog {
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: "adapter/yosys: the read_verilog + sv2v lift is the dev-only differential \
                      oracle of `test_support` builds; the product lifts with yosys-slang"
                .into(),
            location: None,
        });
    }
    let frontend_used = yopts.frontend;
    #[cfg(feature = "test_support")]
    let (sv2v, sources) = {
        let (sv2v, _oracle_cwd, sources) = plan_oracle_sv2v(sources, yopts, dir)?;
        (sv2v, sources)
    };
    // mununu#1138 — yosys runs INSIDE the staging directory and every staged path in the
    // script is relative to it (`work.sv`, `-I.`, `hier.json`, `clocks.json`, `design.btor`).
    // The staging directory lives under the system temp dir, whose path is the operator's (a
    // `TMPDIR` with a space), and `read_slang` takes a path as one unquoted token — a quoted
    // one reaches slang verbatim, quotes included (measured on the issue) — so no staged path
    // may carry a space, whatever the temp dir is. The oracle's sv2v output was already read
    // this way (mununu#806).
    let yosys_cwd: Option<PathBuf> = Some(dir.to_path_buf());
    let sources: Vec<PathBuf> = sources
        .iter()
        .map(|p| {
            p.strip_prefix(dir)
                .map(Path::to_path_buf)
                .unwrap_or_else(|_| p.clone())
        })
        .collect();

    let btor_path = dir.join(STAGED_BTOR);
    let hier_json_path = dir.join(STAGED_HIER_JSON);
    // mununu#1138 — a caller include directory is staged as a link inside the staging
    // directory and the script names the link, so the caller's path (whatever it carries)
    // never reaches `read_slang`; `plan_include_links` says what the script writes.
    let include_links = plan_include_links(dir, &yopts.extra_include_dirs)?;
    let script_include_dirs: Vec<PathBuf> = if include_links.is_empty() {
        yopts
            .extra_include_dirs
            .iter()
            .map(|d| absolute_include_dir(d))
            .collect::<Result<_, _>>()?
    } else {
        script_include_dirs(dir, &include_links)
    };
    let slang_read = || {
        (
            vec![read_slang_cmd(
                &sources,
                yopts.top.as_deref(),
                &yopts.params,
                &script_include_dirs,
            )],
            String::new(),
        )
    };
    #[cfg(feature = "test_support")]
    let (read_cmds, chparam) = if frontend_used == SvFrontend::Verilog {
        (
            oracle_read_cmds(&sources, &script_include_dirs),
            build_chparam_passes(&yopts.params, yopts.top.as_deref()),
        )
    } else {
        slang_read()
    };
    #[cfg(not(feature = "test_support"))]
    let (read_cmds, chparam) = slang_read();
    let script = build_script(
        &read_cmds,
        &chparam,
        yopts.top.as_deref(),
        Path::new(STAGED_BTOR),
        Path::new(STAGED_HIER_JSON),
        &yopts.cutpoint_signals,
    );
    Ok(LiftPlan {
        primary,
        staged,
        #[cfg(feature = "test_support")]
        sv2v,
        yosys_cwd,
        include_links,
        plugin: slang_plugin,
        script,
        frontend_used,
        btor_path,
        hier_json_path,
    })
}

/// The oracle's sv2v pass, planned (`test_support`): for [`SvFrontend::Verilog`], sv2v combines
/// the staged sources into `preprocessed.sv`, which yosys reads by its bare name from inside
/// the staging directory (mununu#806); for the product front end nothing changes.
#[cfg(feature = "test_support")]
#[allow(clippy::type_complexity)]
fn plan_oracle_sv2v(
    sources: Vec<PathBuf>,
    yopts: &YosysOptions,
    dir: &Path,
) -> Result<(Option<Sv2vPlan>, Option<PathBuf>, Vec<PathBuf>), AdapterError> {
    if yopts.frontend != SvFrontend::Verilog {
        return Ok((None, None, sources));
    }
    let bin = locate_sv2v()?;
    let preprocessed = dir.join("preprocessed.sv");
    // Include-search path, in priority order: the staging tempdir itself (every
    // `additional_sources` entry is written there, so an `\`include "X.sv"` whose target is a
    // staged source resolves — sv2v does not search the including file's own directory), the
    // parent dir of the primary source on disk (header files beside the `.sv` the user invoked
    // us on), then the caller-supplied include dirs.
    let mut include_dirs: Vec<PathBuf> = vec![dir.to_path_buf()];
    include_dirs.extend(yopts.primary_source_path.as_ref().and_then(|p| {
        let abs = Path::new(p)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(p));
        abs.parent().map(Path::to_path_buf)
    }));
    include_dirs.extend(yopts.extra_include_dirs.iter().cloned());
    let plan = Sv2vPlan {
        bin,
        sources,
        include_dirs,
        out: preprocessed,
    };
    // yosys reads the single combined Verilog-2005 file by its bare name, from inside the
    // staging directory (mununu#806).
    Ok((
        Some(plan),
        Some(dir.to_path_buf()),
        vec![PathBuf::from("preprocessed.sv")],
    ))
}

/// The oracle's read commands: one `read_verilog -formal -sv` per source (`test_support`).
#[cfg(feature = "test_support")]
fn oracle_read_cmds(sources: &[PathBuf], extra_include_dirs: &[PathBuf]) -> Vec<String> {
    let extra_inc: String = extra_include_dirs
        .iter()
        .map(|d| format!(" -I{}", d.display()))
        .collect();
    sources
        .iter()
        .map(|p| format!("read_verilog -formal -sv{extra_inc} {}", yosys_path_arg(p)))
        .collect()
}

/// Write a plan's staged files and include links, and run the oracle's sv2v pass when the plan
/// has one: everything a yosys run of the plan's script reads.
fn stage_lift(plan: &LiftPlan) -> Result<(), AdapterError> {
    for (path, text) in &plan.staged {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        write_file(path, text)?;
    }
    stage_include_links(&plan.include_links)?;
    #[cfg(feature = "test_support")]
    if let Some(s) = &plan.sv2v {
        run_sv2v(&s.bin, &s.sources, &s.include_dirs, &s.out)?;
    }
    Ok(())
}

/// The full yosys log of a lift, beside its BTOR2 (the failure path reads its `error:` lines).
fn lift_log_path(plan: &LiftPlan) -> PathBuf {
    plan.btor_path.with_file_name("yosys.log")
}

/// One yosys run of `script` for a staged plan: the plan's own script, or its retry
/// ([`backend_loop_retry_script`]).
///
/// `-q` keeps the console to warnings and errors — and silences sv-elab's diagnostics, which
/// go through yosys's `log()`, so a failed `read_slang` reached the report as nothing but
/// "Design elaboration failed; see full log for details" (2026-11-04: seven corpus designs,
/// no reason named). `-l` keeps the full log beside the BTOR2 and the failure path reads it.
fn run_lift_script(
    yosys: &Path,
    plan: &LiftPlan,
    script: &str,
) -> Result<std::process::Output, AdapterError> {
    let mut yosys_cmd = Command::new(yosys);
    if debug_yosys_script() {
        eprintln!(
            "MUNUNU_DEBUG yosys cwd={:?}\nMUNUNU_DEBUG script={script}",
            plan.yosys_cwd
        );
    }
    if let Some(cwd) = &plan.yosys_cwd {
        yosys_cmd.current_dir(cwd);
    }
    if let Some(plugin) = &plan.plugin {
        yosys_cmd.arg("-m").arg(plugin);
    }
    yosys_cmd
        .arg("-l")
        .arg(lift_log_path(plan))
        .arg("-q")
        .arg("-p")
        .arg(script);
    // N0.2 — the lift cache's manifest renders this invocation as the script text, the
    // plugin identity and the cwd rule. An argument or environment variable added here
    // that the script text does not carry needs `lift_cache::LIFT_CACHE_FORMAT` bumped,
    // or entries stored before the change would be served after it (`-l` only adds a
    // log the cache never stores, and changes no output).
    // mununu#504 — bounded. This ran as a bare `.output()`, i.e. forever. The lift precedes
    // every property, so a hung yosys emits ZERO output and the whole run reads as absent —
    // one of the two ways a consumer loses a full gate run. `run_yosys` below has used this
    // same helper for the per-module path all along.
    let outcome = match crate::adapter::lift_timeout() {
        Some(t) => crate::adapter::run_with_timeout(&mut yosys_cmd, None, t),
        // mununu#1196 — with the wall turned off the tool is still waited on through the
        // helper: no deadline, and a cancelled run ends it.
        None => crate::adapter::run_to_end(&mut yosys_cmd).map(Some),
    }
    .map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("adapter/yosys: failed to spawn yosys: {e}"),
        location: None,
    })?;
    let (status, stdout_s, stderr_s) = lift_timeout_outcome(outcome, "yosys")?;
    Ok(std::process::Output {
        status,
        stdout: stdout_s.into_bytes(),
        stderr: stderr_s.into_bytes(),
    })
}

fn run_sv_flatten_btor2_concrete(
    content: &str,
    yopts: &YosysOptions,
    opt_in: MergeOptIn,
) -> Result<SvFlattenArtifacts, AdapterError> {
    let yosys = locate_yosys()?;
    let tmp = TempDir::new("mununu-yosys")?;
    let plan = plan_lift(content, yopts, tmp.path())?;
    stage_lift(&plan)?;

    let mut output = run_lift_script(&yosys, &plan, &plan.script)?;
    // The script whose run the model came from: the plan's, or its retry.
    let mut ran_script = plan.script.clone();
    let mut backend_retry = None;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        // The BTOR backend walks the netlist cell by cell and reports a "topological loop" where
        // `check` sees none: yosys-slang's `$buf` cells chain wide vectors bit-wise through
        // other cells (OpenTitan csrng, 2026-10-22: 4,035 `$buf` cells, the loop through the
        // command arbiter's grant vector). `opt_clean` folds the buffers into connections and
        // the backend's walk terminates; the named nets are marked `keep` first
        // ([`KEEP_NAMED_NETS`], mununu#1229), so it removes nothing the backend would have
        // written and the model is the same design. Retried once, and only on that error, so
        // every lift that succeeds on its first run is byte-identical.
        if let Some(retry) = backend_loop_retry_script(&plan.script, &stderr) {
            let second = run_lift_script(&yosys, &plan, &retry)?;
            if second.status.success() {
                backend_retry = Some(format!(
                    "the BTOR backend reported a topological loop ({}); the lift succeeded with \
                     `opt_clean` before `write_btor`",
                    first_line(&stderr)
                ));
                output = second;
                ran_script = retry;
            }
        }
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let log_errors = yosys_log_errors(&lift_log_path(&plan));
        if let Some(message) = unread_construct_refusal(&stdout, &stderr) {
            return Err(AdapterError {
                kind: AdapterErrorKind::UnsupportedConstruct,
                message,
                location: None,
            });
        }
        let hint = read_slang_hint(&format!("{stderr}\n{log_errors}"));
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys: yosys exited with status {}{hint} \nstdout:\n{stdout}\nstderr:\n{stderr}{log_errors}",
                output.status
            ),
            location: None,
        });
    }

    let btor2 = std::fs::read_to_string(&plan.btor_path).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: yosys ran but did not produce {} ({e})",
            plan.btor_path.display()
        ),
        location: None,
    })?;

    // The hierarchy snapshot (port directions + blackbox scan) and the flattened netlist (the
    // clock-domain scan) are written by every script `build_script` renders. One that is
    // missing after yosys succeeded is a lift that went wrong, not an empty design: read as
    // empty, it switched off the multi-clock refusal and the black-box scan silently, and the
    // lift cache stored that (mununu#957). So did one that was there and was not a netlist —
    // truncated, or JSON of another shape (mununu#1198). A lift error instead — never cached.
    //
    // The BTOR2 model has ONE implicit clock: every `next` fires on it. A design whose flops sit
    // in two domains was lifted as if they ticked together — silently, because the old refusal
    // matched clock-shaped input NAMES (`clk`, `clk_i`, …) and `clk_src`/`clk_dst` passed.
    let (hier_json, flat_netlist_json, mut clock_domains) =
        scan_lifted_clocks(&plan.hier_json_path, &clock_json_path(&plan.btor_path))?;
    // mununu#1217 — before anything is returned (or cached): every report of this lift lists
    // the cut points as cut.
    refuse_cut_points_on_no_net(&hier_json, &yopts.cutpoint_signals, &plan.hier_json_path)?;
    // mununu#1256 — both edges of one input clock and nothing else: a second run of the script
    // that succeeded, with every flop enabled on its clock's level before its edge, and the
    // two edges composed into one step per period. The domains become the one such a model has.
    let mut btor2 = btor2;
    match both_edges_lift(&clock_domains, yopts, &flat_netlist_json) {
        BothEdgesLift::NotThisShape => {}
        BothEdgesLift::Refused(why) => {
            return Err(both_edges_refusal(&clock_domains, &why));
        }
        BothEdgesLift::Compose {
            clock,
            rising_cells,
            falling_cells,
        } => {
            let model =
                lift_one_step_per_period(&yosys, &plan, &ran_script, &clock, &clock_domains)?;
            btor2 = model.btor2;
            // mununu#1387 — the one domain is on the rising edge: a name of the falling
            // domain keeps its net and says the other edge.
            let mut names: Vec<ClockName> = clock_domains
                .iter()
                .flat_map(|d| {
                    d.names.iter().map(|n| ClockName {
                        rising: n.rising == d.posedge,
                        ..n.clone()
                    })
                })
                .collect();
            names.sort();
            names.dedup();
            clock_domains = vec![ClockDomain {
                names,
                net: clock,
                posedge: true,
                cells: rising_cells,
                root: ClockRoot::InputBothEdges {
                    falling_cells,
                    fall_inputs: model.fall_inputs,
                },
                through: Vec::new(),
                passes: Vec::new(),
            }];
        }
    }
    // mununu#1487 — several independent input clocks: the same second run with the level of
    // each clock input read as "this clock ticks at this step".
    match per_clock_lift(&clock_domains, yopts, &flat_netlist_json, opt_in) {
        PerClockLift::NotThisShape => {}
        PerClockLift::Refused(why) => return Err(per_clock_refusal(&clock_domains, &why)),
        PerClockLift::Tick => {
            // The first run's model never reads a clock unless the design does, so it says who
            // reads one as data; in the second run's model every register reads its clock.
            no_register_reads_a_clock_as_data(&btor2, &clock_domains)
                .map_err(|why| per_clock_refusal(&clock_domains, &why))?;
            btor2 = lift_with_edge_enables(
                &yosys,
                &plan,
                &ran_script,
                &clock_domains,
                &tick_enable_map(),
                &|why| per_clock_refusal(&clock_domains, &why),
            )?;
            for d in &mut clock_domains {
                d.root = ClockRoot::InputTicked;
            }
        }
    }
    refuse_merged_clock_domains(&clock_domains, yopts, opt_in)?;
    // mununu#1338 — after the snapshots: a lift with no snapshots is refused as such first.
    let memory_dump = read_memory_dump(&plan.btor_path)?;

    Ok(SvFlattenArtifacts {
        btor2,
        hier_json,
        // mununu#1138 — the name yosys saw (relative to its working directory, the staging dir).
        staged_primary: plan
            .primary
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        frontend_used: plan.frontend_used,
        backend_retry,
        clock_domains,
        flat_netlist_json,
        cache: LiftCacheOutcome::Off,
        dead_free_cells: None,
        memory_dump,
        memory_range: None,
    })
}

/// The two snapshots a lift script wrote, read back, and the clock domains of the lifted design:
/// `(hierarchy snapshot, flattened netlist, domains)`. The one reader behind every lift that
/// returns a model — the flattened lift, each module of the per-module lift and the per-module
/// lift's scan of the composed design (mununu#1191) — so the three judge a snapshot, and name a
/// damaged one, the same way.
fn scan_lifted_clocks(
    hier_json_path: &Path,
    clocks_json_path: &Path,
) -> Result<(String, String, Vec<ClockDomain>), AdapterError> {
    let hier_json = read_lift_snapshot(hier_json_path, "hierarchy")?;
    let flat_netlist_json = read_lift_snapshot(clocks_json_path, "flattened netlist")?;
    let clock_domains =
        clock_domains_with_hierarchy(&flat_netlist_json, &hier_json).map_err(|damage| {
            lift_snapshot_error(clocks_json_path, "flattened netlist", &damage.to_string())
        })?;
    Ok((hier_json, flat_netlist_json, clock_domains))
}

/// A JSON snapshot the lift's script writes, read back; missing or empty is a lift error that
/// names the file (mununu#957), and so is one that is not a netlist (mununu#1198): every reader
/// downstream answers "nothing found" for a text it cannot parse. [`snapshot_modules`] is the
/// one judge of the text, the empty one included.
fn read_lift_snapshot(path: &Path, what: &str) -> Result<String, AdapterError> {
    match std::fs::read_to_string(path) {
        Ok(text) => match snapshot_modules(&text) {
            Ok(_) => Ok(text),
            Err(damage) => Err(lift_snapshot_error(path, what, &damage.to_string())),
        },
        Err(e) => Err(lift_snapshot_error(path, what, &e.to_string())),
    }
}

/// mununu#1198 — why a snapshot the lift's script wrote with `write_json` cannot be read as a
/// netlist. yosys writes an object whose `modules` is an object holding at least the top
/// module, and every module in it carries a `cells` object (empty for a module with no cell).
/// A text that is anything else was truncated or damaged after yosys wrote it, or is not what
/// yosys wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotDamage {
    /// No text at all (an empty file, an empty field of a cache entry).
    Empty,
    /// Not JSON (a truncated file); the parser's message.
    NotJson(String),
    /// JSON with no `modules` object, or with an empty one.
    NoModules,
    /// The named module has no `cells` object.
    ModuleWithoutCells(String),
}

impl std::fmt::Display for SnapshotDamage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotDamage::Empty => f.write_str("it is empty"),
            SnapshotDamage::NotJson(e) => write!(f, "it is not JSON: {e}"),
            SnapshotDamage::NoModules => f.write_str("it holds no module"),
            SnapshotDamage::ModuleWithoutCells(module) => {
                write!(f, "its module `{module}` has no list of cells")
            }
        }
    }
}

/// The `modules` of a `write_json` snapshot (module name → body), or why the text is not one.
/// The one test of "is this a netlist" for the fresh lift ([`read_lift_snapshot`]), the lift
/// cache's lookup and the clock scan ([`clock_domains_with_hierarchy`]), so the three cannot
/// disagree on a text (mununu#1198).
pub(crate) fn snapshot_modules(
    text: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, SnapshotDamage> {
    if text.trim().is_empty() {
        return Err(SnapshotDamage::Empty);
    }
    let root = serde_json::from_str::<serde_json::Value>(text)
        .map_err(|e| SnapshotDamage::NotJson(e.to_string()))?;
    let modules = match root {
        serde_json::Value::Object(mut root) => match root.remove("modules") {
            Some(serde_json::Value::Object(modules)) if !modules.is_empty() => modules,
            _ => return Err(SnapshotDamage::NoModules),
        },
        _ => return Err(SnapshotDamage::NoModules),
    };
    match modules
        .iter()
        .find(|(_, body)| !body.get("cells").is_some_and(|c| c.is_object()))
    {
        Some((name, _)) => Err(SnapshotDamage::ModuleWithoutCells(name.clone())),
        None => Ok(modules),
    }
}

fn lift_snapshot_error(path: &Path, what: &str, why: &str) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: crate::adapter::owner::mununu_defect(&format!(
            "adapter/yosys: yosys ran but its {what} snapshot {} cannot be used ({why}); without \
             it the multi-clock refusal and the black-box scan would be skipped (please include \
             the yosys log)",
            path.display()
        )),
        location: None,
    }
}

/// Whether the surface behind a lift offers its caller `--merge-clock-domains`. It decides how
/// the last sentence of a clock refusal starts ([`merge_opt_in_remedy`]): a remedy names a fix
/// that exists where the refusal is read, or says there is none there (failure-paths rule 5,
/// mununu#1106).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergeOptIn {
    /// [`sv_to_btor2_with_blackboxes`]: every verb and route that lifts through it takes the
    /// flag (API `lift.merge_clock_domains`) and reports the domains.
    Offered,
    /// [`sv_to_btor2_per_clock`]: as [`Self::Offered`], and the caller reads a model with one
    /// free tick per clock (mununu#1487), so several independent input clocks are not refused.
    OfferedPerClock,
    /// The entries that return the model alone ([`sv_to_btor2`], [`sv_discover_state_cells`],
    /// [`translate_sv`], and the per-module lift's two, [`translate_sv_per_module`] and
    /// [`translate_sv_per_module_with_connectivity`]): `sv discover`, `sv cegar` and
    /// `sv emit-btor2-per-module` on the command line, `POST /translate` with `sv-yosys`,
    /// `verify project` (with `multi_module` or without), `context import`. None of them takes
    /// the flag, and the entries refuse it ([`refuse_merge_without_domains`]).
    NotOffered,
}

/// What a clock refusal says first on a surface that does not take `--merge-clock-domains`
/// ([`MergeOptIn::NotOffered`]): there is no such fix here, and whose limit that is
/// (failure-paths rule 5). The sentence naming the verbs that do take the flag follows it.
pub(crate) const MERGE_NOT_OFFERED_HERE: &str =
    "this operation has no opt-in to lift the design as it is (a mununu limitation); elsewhere, ";

/// The last sentence of a clock refusal: where the opt-in is. `accepts` is what the flag
/// accepts and `report` what the report then does. Follows a `; `.
///
/// The verbs are written out in the text, not joined from a list, so that the policy tests read
/// them from the source: `every_flag_a_message_names_is_on_the_verb_that_produced_it` checks
/// that each verb named here takes the flag, and
/// `the_clock_refusal_names_every_verb_that_takes_the_merge_flag` that none is left out.
/// `sv cdc-lint` takes the flag and is not named: the lint reads the clock domains with or
/// without it, so it never refuses.
fn merge_opt_in_remedy(opt_in: MergeOptIn, accepts: &str, report: &str) -> String {
    let here = match opt_in {
        MergeOptIn::Offered | MergeOptIn::OfferedPerClock => "",
        MergeOptIn::NotOffered => MERGE_NOT_OFFERED_HERE,
    };
    format!(
        "{here}`--merge-clock-domains` on `sv verify-auto` / `sv verify-liveness` / \
         `sv verify-recoverability` / `sv cegar` / `sv check-fsm` / `sv lint` / \
         `sv mutate` (API `lift.merge_clock_domains`) accepts {accepts} explicitly, and the \
         report then {report}."
    )
}

/// The multi-clock refusal: more than one domain is an error unless
/// [`YosysOptions::merge_clock_domains`] accepts the under-approximation. Applied to a fresh
/// lift and to a cache hit alike (N0.2), since the cache stores the netlist, not the decision.
pub(crate) fn refuse_merged_clock_domains(
    domains: &[ClockDomain],
    yopts: &YosysOptions,
    opt_in: MergeOptIn,
) -> Result<(), AdapterError> {
    if yopts.merge_clock_domains {
        // mununu#1181 — the opt-in accepts every shape below, on every verb that takes it: the
        // caller holds the domains ([`SvLiftResult::clock_domains`]) and reports them.
        return Ok(());
    }
    // mununu#1324 / mununu#1256 — both edges of one input clock, written directly (`posedge clk`
    // and `negedge clk`) or through an inverted copy (`posedge clk_n` with `clk_n = ~clk`, keyed
    // on `clk`'s falling edge by the scan). The two edges never fall at the same instant, so no
    // model that steps every cell at once carries both: the flag is not offered — under it the
    // lift carries the `clock-domains-merged` caveat that neither verdict transfers. The
    // flattened lift composes the two edges before it asks here ([`both_edges_lift`]), so what
    // reaches this branch is a lift that does not: one module of the per-module lift, the top
    // shell, the composed design's scan.
    if both_edges_of_one_input(domains).is_some() {
        return Err(both_edges_refusal(domains, NOT_THE_FLATTENED_LIFT));
    }
    // Roadmap B2 — one domain on a DERIVED clock: the census of 2026-11-11 found gated, divided
    // and muxed clocks on 19 corpus designs. The multi-clock test below never fires on a design
    // whose every flop sits on `gclk = clk & en`, and the lift used to tick `gclk` on every step,
    // so `en` never gated anything (measured: `next(c) = c + 1` with `gclk` computed and unread).
    if let Some(d) = domains.iter().find(|d| d.derived_from().is_some()) {
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: format!(
                "adapter/yosys: the clock net `{}` is derived from logic (driven by `{}`: a \
                 gated, divided or muxed clock); the model has one implicit clock that ticks on \
                 every step, so lifting it would ignore the logic that gates or divides the \
                 clock and every verdict could be wrong. Clock domains: {}. Model the gating as \
                 a clock enable (`if (en) q <= d;` on the root clock); {}",
                d.net,
                d.derived_from().unwrap_or("logic"),
                describe_clock_domains(domains),
                merge_opt_in_remedy(
                    opt_in,
                    "the lockstep model",
                    "says so in a `clock-domains-merged` note"
                )
            ),
            location: None,
        });
    }
    // mununu#1148 — a clock the lifted design holds no driver for (a black box's output, a cut
    // net, no driver at all) is refused the same way: whether ticking it on every step is right
    // (an independent source) or hides gating, division or a clock that never runs is not in
    // the model. `--merge-clock-domains` accepts the lockstep reading, and the verb's report
    // then names the root in a note (`clock-rooted-at-black-box`, `clock-undriven`,
    // `clock-constant`, `clock-multi-driven`). Before this the cut shape was refused as
    // "derived from logic" and the stub shape lifted silently; mununu#1180 added the constant,
    // the port of unknown direction and the several-driver shapes, which lifted silently too.
    if let Some(d) = domains.iter().find(|d| d.is_free_source()) {
        let (what, why, remedy) = free_source_wording(d);
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: format!(
                "adapter/yosys: {} is {what}; {why}, so no verdict on the {} storage cell(s) it \
                 clocks would transfer on its own. Clock domains: {}. {remedy}; {}",
                d.subject(),
                d.cells,
                describe_clock_domains(domains),
                merge_opt_in_remedy(opt_in, "the lockstep model", "names the root in a note")
            ),
            location: None,
        });
    }
    // mununu#1487 — one free tick per clock: no domain is merged with another.
    if !domains.is_empty() && domains.iter().all(ClockDomain::has_its_own_tick) {
        return Ok(());
    }
    if domains.len() > 1 {
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: format!(
                "adapter/yosys: the design has {} clock domains ({}); the model has one implicit \
                 clock, so lifting it would step every domain together and hide every crossing \
                 defect. {}Run `mununu sv cdc-lint` to classify the crossings, or verify each \
                 domain on its own; {}",
                domains.len(),
                describe_clock_domains(domains),
                if independent_input_clocks(domains) {
                    "`sv verify-auto` checks such a design with each clock ticking on its own, \
                     when its storage is flops alone and `--fault` on `sv verify-auto` is not \
                     given. "
                } else {
                    ""
                },
                merge_opt_in_remedy(
                    opt_in,
                    "that under-approximation",
                    "says so in a `clock-domains-merged` note"
                )
            ),
            location: None,
        });
    }
    Ok(())
}

/// mununu#1324 — the first input clock (by net) that has cells on both its edges among
/// `domains`: the net and its rising and falling domains. The scan keys a copy of an input
/// through inverters and buffers on the input and the edge of it, so `posedge clk_n` with
/// `clk_n = ~clk` is `clk`'s falling edge here.
pub(crate) fn both_edges_of_one_input(
    domains: &[ClockDomain],
) -> Option<(&str, &ClockDomain, &ClockDomain)> {
    domains
        .iter()
        .filter(|d| d.root == ClockRoot::Input && d.posedge)
        .find_map(|rising| {
            domains
                .iter()
                .find(|d| d.root == ClockRoot::Input && !d.posedge && d.net == rising.net)
                .map(|falling| (rising.net.as_str(), rising, falling))
        })
}

/// Why a both-edges design reaches the refusal from a lift other than the flattened one.
const NOT_THE_FLATTENED_LIFT: &str = "this operation lifts the design module by module, and \
     the module-by-module lift does not compose the two edges";

/// mununu#1256 — the refusal of a design on both edges of one input clock that the lift cannot
/// give one step per clock period: `why` is the reason, a clause.
fn both_edges_refusal(domains: &[ClockDomain], why: &str) -> AdapterError {
    let edges = match both_edges_of_one_input(domains) {
        Some((net, rising, falling)) => format!(
            "`{net}` ({}; {})",
            describe_clock_domains(std::slice::from_ref(rising)),
            describe_clock_domains(std::slice::from_ref(falling)),
        ),
        None => "one clock".to_string(),
    };
    AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: the design clocks storage cells on both edges of {edges}. The two \
             edges of one clock never fall at the same instant, so the model needs one step per \
             clock period with the two edges in order, and {why} — a mununu limitation \
             (nothing to change in the design; no flag of this verb changes it; mununu#1256). \
             Clock domains: {}",
            describe_clock_domains(domains),
        ),
        location: None,
    }
}

/// mununu#1256 — what the flattened lift does with the scanned domains of a design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BothEdgesLift {
    /// Not both edges of one input clock, or `--merge-clock-domains` asked for the lockstep
    /// model: the lift goes on as it was.
    NotThisShape,
    /// Both edges of one input clock and nothing else: compose the two edges.
    Compose {
        clock: String,
        rising_cells: usize,
        falling_cells: usize,
    },
    /// Both edges of one input clock, and something the composition does not cover (a clause).
    Refused(String),
}

/// The decision, from the scan alone (pure: the seam the lift and the cache's lookup share).
///
/// The cases of the dimension "what else the design holds": nothing else — composed; another
/// clock domain (a second input clock, a derived or a free-source clock) — refused, the model
/// of one period of `clk` says nothing of when the other clock ticks; storage the per-edge
/// enable does not reach (a memory with a write port or a clocked read port, a latch) —
/// refused by type. Enumerated by `x1256_the_both_edges_decision_covers_every_shape`.
pub(crate) fn both_edges_lift(
    domains: &[ClockDomain],
    yopts: &YosysOptions,
    flat_netlist_json: &str,
) -> BothEdgesLift {
    if yopts.merge_clock_domains {
        return BothEdgesLift::NotThisShape;
    }
    let Some((net, rising, falling)) = both_edges_of_one_input(domains) else {
        return BothEdgesLift::NotThisShape;
    };
    if domains.len() != 2 {
        return BothEdgesLift::Refused(
            "this design has another clock domain beside them, which a model of one period of \
             this clock does not place"
                .to_string(),
        );
    }
    let other = storage_without_an_edge_enable(flat_netlist_json);
    if !other.is_empty() {
        return BothEdgesLift::Refused(format!(
            "this design holds storage the lift cannot enable per edge ({}: a memory with a \
             write port or a clocked read port, or a latch)",
            quoted_list(&other)
        ));
    }
    BothEdgesLift::Compose {
        clock: net.to_string(),
        rising_cells: rising.cells,
        falling_cells: falling.cells,
    }
}

/// mununu#1487 — what the flattened lift does with a design on several input clocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PerClockLift {
    /// Not several independent input clocks with one edge each, or the caller does not read a
    /// ticked model: the lift goes on, and the refusals of the one-clock model decide.
    NotThisShape,
    /// Every clock gets its own free tick.
    Tick,
    /// Independent input clocks, and something the ticks do not cover (a clause).
    Refused(String),
}

/// Whether the domains are two or more top-level input clocks with one edge each: the shape a
/// free tick per clock models. Both edges of one of them (two domains on one net), a derived
/// clock and a free-source clock are not.
fn independent_input_clocks(domains: &[ClockDomain]) -> bool {
    let nets: std::collections::BTreeSet<&str> = domains.iter().map(|d| d.net.as_str()).collect();
    domains.len() > 1
        && nets.len() == domains.len()
        && domains.iter().all(|d| d.root == ClockRoot::Input)
}

/// The decision, from the scan alone (pure: the seam the lift and the cache's lookup share).
/// Enumerated by `x1487_the_per_clock_decision_covers_every_shape`.
pub(crate) fn per_clock_lift(
    domains: &[ClockDomain],
    yopts: &YosysOptions,
    flat_netlist_json: &str,
    opt_in: MergeOptIn,
) -> PerClockLift {
    if yopts.merge_clock_domains
        || opt_in != MergeOptIn::OfferedPerClock
        || !independent_input_clocks(domains)
    {
        return PerClockLift::NotThisShape;
    }
    let other = storage_without_an_edge_enable(flat_netlist_json);
    if other.is_empty() {
        PerClockLift::Tick
    } else {
        PerClockLift::Refused(format!(
            "this design holds storage the lift cannot enable per clock ({}: a memory with a \
             write port or a clocked read port, or a latch)",
            quoted_list(&other)
        ))
    }
}

/// mununu#1487 — the refusal of a design on several input clocks that the lift cannot give one
/// tick per clock: `why` is the reason, a clause.
fn per_clock_refusal(domains: &[ClockDomain], why: &str) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: the design has {} independent clocks ({}). The model lets each of \
             them tick on its own, and {why} — a mununu limitation (mununu#1487). Run `mununu sv \
             cdc-lint` to classify the crossings, or verify each domain on its own; {}",
            domains.len(),
            describe_clock_domains(domains),
            merge_opt_in_remedy(
                MergeOptIn::OfferedPerClock,
                "the model in which every clock ticks together",
                "says so in a `clock-domains-merged` note"
            )
        ),
        location: None,
    }
}

/// `Err` (a clause) when a register or an assumption of the design reads the value of one of
/// the clocks, on the first run's model.
///
/// SOUNDNESS: in the ticked model the value of a clock input at a step says whether the clock
/// ticks there, not the level the design's wire has, so nothing may read it as data: a register
/// that does is refused here, and a property over a net that does is withheld by the caller
/// (`slang::tick_rows`). Pinned by `x1487_who_reads_the_clock_as_data`.
fn no_register_reads_a_clock_as_data(btor2: &str, domains: &[ClockDomain]) -> Result<(), String> {
    for d in domains {
        if crate::adapter::btor2::tick_model::readers_of_clock(btor2, &d.net)?.state {
            return Err(format!(
                "the design also reads `{}` as data (its value reaches a register or an \
                 assumption), which a model with one tick per clock has no value for",
                d.net
            ));
        }
    }
    Ok(())
}

/// The cell types of the flattened netlist that hold state and are not flops the script's
/// per-edge enable reaches ([`EDGE_ENABLED_TYPES`], which `dffunmap` lowers every flop type
/// to): a memory with a write port or a clocked read port, a
/// latch, an `$sr`, a `$ff`. Sorted, each once. An unreadable netlist lists nothing: the scan
/// read it before this is asked.
fn storage_without_an_edge_enable(flat_netlist_json: &str) -> Vec<String> {
    let Ok(modules) = snapshot_modules(flat_netlist_json) else {
        return Vec::new();
    };
    let has_one = |cell: &serde_json::Value, name: &str| -> bool {
        cell.get("parameters")
            .and_then(|p| p.get(name))
            .and_then(|v| v.as_str())
            .is_some_and(|bits| bits.contains('1'))
    };
    let mut out = std::collections::BTreeSet::new();
    for body in modules.values() {
        let Some(cells) = body.get("cells").and_then(|c| c.as_object()) else {
            continue;
        };
        for cell in cells.values() {
            let Some(t) = cell.get("type").and_then(|t| t.as_str()) else {
                continue;
            };
            let holds_state = match t {
                "$memwr" | "$memwr_v2" => true,
                "$memrd" | "$memrd_v2" => has_one(cell, "CLK_ENABLE"),
                "$mem" | "$mem_v2" => has_one(cell, "WR_PORTS") || has_one(cell, "RD_CLK_ENABLE"),
                "$dlatch" | "$adlatch" | "$dlatchsr" | "$sr" | "$ff" | "$anyinit" => true,
                _ => false,
            };
            if holds_state {
                out.insert(t.to_string());
            }
        }
    }
    out.into_iter().collect()
}

/// Whether a cache entry is of a design the flattened lift runs the tool twice for
/// ([`both_edges_lift`], [`per_clock_lift`]): the entry's model is then not the one to return.
/// An entry whose netlist cannot be scanned is
/// left to the hit path, which refuses it by name.
fn cached_lift_needs_the_second_run(
    hit: &CachedLift,
    yopts: &YosysOptions,
    opt_in: MergeOptIn,
) -> bool {
    clock_domains_with_hierarchy(&hit.flat_netlist_json, &hit.hier_json)
        .map(|domains| {
            both_edges_lift(&domains, yopts, &hit.flat_netlist_json) != BothEdgesLift::NotThisShape
                || per_clock_lift(&domains, yopts, &hit.flat_netlist_json, opt_in)
                    != PerClockLift::NotThisShape
        })
        .unwrap_or(false)
}

/// The techmap rules of the second run: every flop takes its `D` only while its clock is at the
/// level it has before the cell's edge (low before a rising edge, high before a falling one),
/// and keeps its value otherwise. The enable reads the cell's own clock net, so a cell on an
/// inverted copy of the clock is enabled on the copy's level. `_TECHMAP_REPLACE_` keeps the
/// cell's name; the start value is on the `Q` wire, outside the cell.
///
/// One rule per flop type `dffunmap` leaves. A `$dff` becomes a cell that updates on every
/// model step. A flop with an asynchronous reset, load, or set and clear keeps its type, so
/// `async2sync`, which runs after, still models that control on every step.
///
/// SOUNDNESS: the rules run BEFORE `async2sync`, where `Q` is the value the register shows.
/// `async2sync` splits the register into a stored bit and `Q = reset ? value : stored`; an
/// enable placed after it kept the stored bit, so a reset asserted at the edge where the
/// register holds was lost (mununu#1530: a strict `holds` on a property the design violates).
/// Pinned on every flop type and both edges by
/// `e2e_x1530_an_asynchronous_control_acts_at_the_edge_where_the_register_holds`.
const EDGE_ENABLE_MAP: &str = "(* techmap_celltype = \"$dff\" *)\n\
module _mununu_edge_enable_dff_ (CLK, D, Q);\n\
  parameter WIDTH = 1;\n\
  parameter CLK_POLARITY = 1'b1;\n\
  input CLK;\n\
  input [WIDTH-1:0] D;\n\
  output [WIDTH-1:0] Q;\n\
  wire en = CLK_POLARITY ? ~CLK : CLK;\n\
  \\$ff #(.WIDTH(WIDTH)) _TECHMAP_REPLACE_ (.D(en ? D : Q), .Q(Q));\n\
endmodule\n\
(* techmap_celltype = \"$adff\" *)\n\
module _mununu_edge_enable_adff_ (CLK, ARST, D, Q);\n\
  parameter WIDTH = 1;\n\
  parameter CLK_POLARITY = 1'b1;\n\
  parameter ARST_POLARITY = 1'b1;\n\
  parameter ARST_VALUE = 0;\n\
  input CLK, ARST;\n\
  input [WIDTH-1:0] D;\n\
  output [WIDTH-1:0] Q;\n\
  wire en = CLK_POLARITY ? ~CLK : CLK;\n\
  \\$adff #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY), .ARST_POLARITY(ARST_POLARITY), \
.ARST_VALUE(ARST_VALUE)) _TECHMAP_REPLACE_ (.CLK(CLK), .ARST(ARST), .D(en ? D : Q), .Q(Q));\n\
endmodule\n\
(* techmap_celltype = \"$aldff\" *)\n\
module _mununu_edge_enable_aldff_ (CLK, ALOAD, AD, D, Q);\n\
  parameter WIDTH = 1;\n\
  parameter CLK_POLARITY = 1'b1;\n\
  parameter ALOAD_POLARITY = 1'b1;\n\
  input CLK, ALOAD;\n\
  input [WIDTH-1:0] AD, D;\n\
  output [WIDTH-1:0] Q;\n\
  wire en = CLK_POLARITY ? ~CLK : CLK;\n\
  \\$aldff #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY), .ALOAD_POLARITY(ALOAD_POLARITY)) \
_TECHMAP_REPLACE_ (.CLK(CLK), .ALOAD(ALOAD), .AD(AD), .D(en ? D : Q), .Q(Q));\n\
endmodule\n\
(* techmap_celltype = \"$dffsr\" *)\n\
module _mununu_edge_enable_dffsr_ (CLK, SET, CLR, D, Q);\n\
  parameter WIDTH = 1;\n\
  parameter CLK_POLARITY = 1'b1;\n\
  parameter SET_POLARITY = 1'b1;\n\
  parameter CLR_POLARITY = 1'b1;\n\
  input CLK;\n\
  input [WIDTH-1:0] SET, CLR, D;\n\
  output [WIDTH-1:0] Q;\n\
  wire en = CLK_POLARITY ? ~CLK : CLK;\n\
  \\$dffsr #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY), .SET_POLARITY(SET_POLARITY), \
.CLR_POLARITY(CLR_POLARITY)) _TECHMAP_REPLACE_ (.CLK(CLK), .SET(SET), .CLR(CLR), \
.D(en ? D : Q), .Q(Q));\n\
endmodule\n";

/// What [`EDGE_ENABLE_MAP`] enables a cell on: the level its clock has before the cell's edge.
const ENABLE_BEFORE_THE_EDGE: &str = "wire en = CLK_POLARITY ? ~CLK : CLK;";

/// mununu#1487 — [`EDGE_ENABLE_MAP`] with each cell enabled on the level its clock has AFTER
/// the cell's edge: the value of a clock input at a step then reads as "this clock ticks here"
/// (1 for a rising-edge clock, 0 for a falling-edge one).
fn tick_enable_map() -> String {
    EDGE_ENABLE_MAP.replace(
        ENABLE_BEFORE_THE_EDGE,
        "wire en = CLK_POLARITY ? CLK : ~CLK;",
    )
}

/// The file [`EDGE_ENABLE_MAP`] is staged as, in the directory yosys runs in.
const EDGE_ENABLE_MAP_FILE: &str = "mununu_edge_enable.v";

/// The flop types the per-edge enable is spliced in on: every clocked flop `dffunmap` leaves
/// (it lowers the `…e` and `$sdff…` types to these). [`EDGE_ENABLE_MAP`] has one rule for each.
const EDGE_ENABLED_TYPES: [&str; 4] = ["$dff", "$adff", "$aldff", "$dffsr"];

/// `script` with the per-edge enable spliced in before `async2sync`, after a `dffunmap` of its
/// own ([`EDGE_ENABLE_MAP`] says why there). One iteration: the rules for the asynchronous
/// types write the type they match. `None` when the script has no `async2sync` step.
fn edge_enable_script(script: &str) -> Option<String> {
    const BEFORE: &str = "; async2sync; ";
    let idx = script.rfind(BEFORE)? + "; ".len();
    let types = EDGE_ENABLED_TYPES.map(|t| format!("t:{t}")).join(" ");
    Some(format!(
        "{}dffunmap; techmap -max_iter 1 -map {EDGE_ENABLE_MAP_FILE} {types}; {}",
        &script[..idx],
        &script[idx..]
    ))
}

/// mununu#1256 — the second run and the composition: the model with one step per period of
/// `clock`. The second run takes the clock snapshot again (its script is the first's with one
/// pass added after the snapshot), and the snapshot is read back: the model is composed only
/// when it shows the domains the decision was made on. Every failure is the both-edges refusal
/// with its reason.
fn lift_one_step_per_period(
    yosys: &Path,
    plan: &LiftPlan,
    ran_script: &str,
    clock: &str,
    domains: &[ClockDomain],
) -> Result<crate::adapter::btor2::both_edges::ClockCycleModel, AdapterError> {
    let refused = |why: String| both_edges_refusal(domains, &why);
    let per_edge =
        lift_with_edge_enables(yosys, plan, ran_script, domains, EDGE_ENABLE_MAP, &refused)?;
    crate::adapter::btor2::both_edges::compose_clock_cycle(&per_edge, clock)
        .map_err(|why| refused(format!("the two edges could not be composed ({why})")))
}

/// The second run of the script that succeeded, with every flop enabled by the rules `map`
/// ([`EDGE_ENABLE_MAP`], [`tick_enable_map`]): the model it writes. `refused` words a failure as
/// the refusal of the shape the run is for.
fn lift_with_edge_enables(
    yosys: &Path,
    plan: &LiftPlan,
    ran_script: &str,
    domains: &[ClockDomain],
    map: &str,
    refused: &dyn Fn(String) -> AdapterError,
) -> Result<String, AdapterError> {
    const SECOND_RUN: &str = "the second run of the tool, which enables each cell on its own edge,";
    let script = edge_enable_script(ran_script).ok_or_else(|| {
        refused(
            "the lift's script has no step to enable the cells per edge after (a mununu \
             defect, please report)"
                .to_string(),
        )
    })?;
    let dir = plan
        .yosys_cwd
        .clone()
        .or_else(|| plan.btor_path.parent().map(Path::to_path_buf))
        .ok_or_else(|| {
            refused("the lift has no staging directory (a mununu defect, please report)".into())
        })?;
    std::fs::write(dir.join(EDGE_ENABLE_MAP_FILE), map).map_err(|e| {
        refused(format!(
            "the per-edge enable rule could not be staged ({e})"
        ))
    })?;
    let output = run_lift_script(yosys, plan, &script)
        .map_err(|e| refused(format!("{SECOND_RUN} did not finish ({})", e.message)))?;
    if !output.status.success() {
        return Err(refused(format!(
            "{SECOND_RUN} failed ({}{})",
            first_line(&String::from_utf8_lossy(&output.stderr)),
            yosys_log_errors(&lift_log_path(plan))
        )));
    }
    let (_hier, _flat, second) =
        scan_lifted_clocks(&plan.hier_json_path, &clock_json_path(&plan.btor_path))?;
    if second != domains {
        return Err(refused(format!(
            "{SECOND_RUN} lifted other clock domains than the first ({}; a mununu defect, \
             please report)",
            describe_clock_domains(&second)
        )));
    }
    std::fs::read_to_string(&plan.btor_path)
        .map_err(|e| refused(format!("{SECOND_RUN} left no model ({e})")))
}

/// mununu#1148 / mununu#1180 — what a free-source clock root is, and what the user can do about
/// it, in the words of the refusal. One exhaustive match: a new root kind is a compile error
/// here, not an "undriven" by default. Starts lower-case, the remedy has no final stop.
fn free_source_wording(d: &ClockDomain) -> (String, &'static str, &'static str) {
    // Why the lockstep model says nothing about the cells on such a clock.
    const FREE: &str = "the model has one implicit clock that ticks on every step, which is \
                        right for an independent source and neither an over- nor an \
                        under-approximation of a clock that is gated, divided or never runs";
    const NEVER_TICKS: &str = "the model has one implicit clock that ticks on every step and \
                               would update them on every one, which is neither an over- nor an \
                               under-approximation of cells that never update on a clock \
                               edge";
    match &d.root {
        ClockRoot::BlackBox(t) => (
            format!("the output of black box `{t}`, whose body is not in the lifted design"),
            FREE,
            "provide the source of the cell that drives the clock, or model its gating as a \
             clock enable on the root clock",
        ),
        ClockRoot::BlackBoxPort(types) => (
            format!(
                "on a port of black box {} and the lifted design does not say that any of them \
                 drives it (an `inout` port, or a module with no declaration): one of them may \
                 drive the clock, or nothing does",
                quoted_list(types)
            ),
            FREE,
            "give the port a direction in the black box's declaration (`output` if it drives \
             the clock, `input` if it reads it), provide the source of the cell that drives the \
             clock, or connect the clock in the RTL",
        ),
        ClockRoot::MultiDriven(types) => (
            format!(
                "driven by more than one cell ({}); which one the design resolves to is not in \
                 the lifted netlist",
                quoted_list(types)
            ),
            FREE,
            "leave one driver on the clock net in the RTL",
        ),
        ClockRoot::Constant { value, .. } => (
            format!(
                "tied to constant {value}, which has no edge: the storage cells on it never \
                 update on a clock edge in the design"
            ),
            NEVER_TICKS,
            "connect the clock in the RTL",
        ),
        ClockRoot::Cut => (
            "a cut net (the output of a declared or empty black box, or a cut point: \
             `--cutpoint` on the `sv` verbs that take it)"
                .to_string(),
            FREE,
            "provide the black box's source, or remove the cut point from the clock net",
        ),
        // `is_free_source` excludes an input and a derived clock; the arms are spelled out so
        // the match stays exhaustive.
        ClockRoot::Undriven
        | ClockRoot::Input
        | ClockRoot::InputBothEdges { .. }
        | ClockRoot::InputTicked
        | ClockRoot::Derived(_) => (
            "undriven: no cell or input drives it, so its flops never tick".to_string(),
            FREE,
            "connect the clock in the RTL",
        ),
    }
}

/// The yosys BTOR backend's loop diagnostic, as its first line reads (the "Active cells" list
/// that follows is yosys-internal cell names, useless to a reader).
fn first_line(stderr: &str) -> &str {
    stderr
        .lines()
        .find(|l| l.contains("topological loop"))
        .unwrap_or("")
        .trim()
}

/// The yosys pass that marks every net with a source-level name `keep`. It goes before every
/// `opt_clean` the lift runs, so that the cleaned design holds what the BTOR2 backend writes
/// and nothing less (mununu#1229).
///
/// `write_btor` writes the cone of the output ports AND of every wire whose name does not start
/// with `$`: a named wire becomes a named node and pulls its drivers in. A bare `opt_clean`
/// keeps the output ports' cone alone. So a register that only an assertion reads, or that
/// nothing reads, is in the model and was not in the cleaned copy (measured 2026-11-23 in
/// `mununu-sva`: a named flop read by nothing is written with its `next`; a flop whose output
/// net was cut away, a memory nothing reads and a register whose only name starts with `$` are
/// not). The selection is "every wire, minus the `$`-named ones", which is that rule; a keep on
/// the storage cells themselves would count a flop the model has dropped.
const KEEP_NAMED_NETS: &str = "setattr -set keep 1 w:* w:$* %d";

/// The pass every script that writes BTOR2 runs RIGHT AFTER `proc` (mununu#1303). `proc` leaves
/// DEAD undefs in the mux trees it builds for `if (!rst) q <= 0; else case (q) …` — the inner
/// mux's else branch is an `x` that is selected only when the outer mux overrides it — and the x
/// reading ([`READ_X_AS_FREE`]) would make a free cell and an `x-read-as-free` note out of an `x`
/// the design cannot observe and never wrote. `opt_muxtree` removes the branches a select signal
/// makes unreachable and reads no `x` as a don't-care, so a live `'x` (a `default: q <= 'x`)
/// stays any value. Measured 2026-12-09 in `mununu-sva`: a sync-reset case with no `x` in the
/// source made 1 free cell, 0 with the pass; the same with `default: q <= 'x` made 2, 1 with it.
/// (`opt_expr -mux_undef` would fold the live one too.)
///
/// The pass runs inside a `keep` bracket because its roots are CELLS, PORTS and `keep` wires: a
/// `$mux` whose output reaches only a named wire through a connection has no root, the pass
/// finds every port of it dead and removes the cell, the wire is left undriven (yosys: `No
/// driver for signal …`) and `setundef -anyseq` then reads it as an ANONYMOUS free input — the
/// #507 refusal of every property over it, with the cause unattributed. sv2v's width conversion
/// of `assign r = c ? K : a[2:1]` is such a connection (measured 2026-12-10 on the
/// minted-expression oracle: `r3` lost its mux; read_slang inserts an extension cell, a root,
/// and never showed it), and after `dffunmap` the same happened to a register (3 states → 1,
/// "No driver for signal \\b_q"). The bracket marks every named wire `keep`
/// ([`KEEP_NAMED_NETS`]: the nets the backend writes and a property or a minted expression reads
/// after the lift) for the pass and unmarks them after it, except the wires the design marked
/// itself (`(* keep *)`, saved first in the `mununu_user_keep` selection), so the hierarchy
/// snapshot written next carries the design's `keep`s and no other and `opt_clean` later (the
/// clock snapshot's copy, the backend-loop retry) removes what it removed before. The readers
/// the pass does not see are covered: a property or a minted atom resolved after the lift reads
/// a NAMED net (kept); `write_btor` writes every named wire (kept); `expose -evert` in the top
/// shell turns named wires into ports (kept before it runs); `async2sync`, `chformal -lower`,
/// `memory_collect`, `cutpoint` and `delete` rewrite cells that exist at this point, whose
/// inputs are roots already; a `$`-named wire no cell reads is dead for the backend as well.
/// `select` is design-wide, so where the pass runs before `flatten` the wires of every module
/// are marked. Measured 2026-12-10 in `mununu-sva` on every fixture of
/// `x1303_no_lift_script_leaves_a_signal_undriven`: no `No driver`, the same dead undefs removed
/// (2 → 1 states on the partial case, 3 → 2 on the full case), a user `(* keep *)` the only
/// `keep` left in the hierarchy JSON.
///
/// The bracket also merges duplicate compares before the pass (mununu#1315). yosys-slang, not
/// `proc`, lowers a case arm whose body holds a nested `if` as `arm = $mux(cond', body, x)` on the
/// `$pmux`'s arm, where `cond'` is a SECOND cell computing the same compare as the arm's select
/// bit; `opt_muxtree` reasons on signal identity, so it cannot see the guard's select is the
/// arm's condition, and the guard's `x` survived as one `mununu_x_*` cell per such arm — 209 of
/// OpenTitan edn's 219, none written by the design, every `unique case (state_q)` of its FSMs
/// WITH a `default:` and `state_d = state_q` pre-assigned. `opt_merge` on the compare and logic
/// cell types alone ([`MERGEABLE_COMPARE_CELLS`]), confined to the cells that feed a mux select
/// ([`MERGE_IN_SELECT_CONES`]), makes the two cells one, and `opt_muxtree` then removes the arm
/// by its own criterion. Before the merge, the `x` constants in THOSE
/// cells' inputs become free cells of their own, named like the x reading's (the late
/// [`READ_X_AS_FREE`] marks them free-before and leaves their names), because `opt_merge` reads
/// two cells with equal connections as one and `1'x == 1'x`: an unrestricted merge folded eight
/// undriven `$buf(x)` nets of edn into ONE free value and two registers written `'x` into one —
/// an under-approximation (the design has every pair of values) — and a type-restricted merge
/// without the early step still folds two `a & 1'bx` from two source sites. Measured 2026-12-11
/// in `mununu-sva` (the lift's own script replayed): edn 219 → 12 free cells (6 once the
/// example's shim drives its hookup nets), csrng 497 → 45 on the engine's own dump,
/// the small OpenTitan corpus 25 / 15 / 24 / 38 / 98 / 50 / 13 / 77 / 31 → 0 / 1 / 0 / 0 / 0 / 0
/// / 0 / 0 / 3, every register count unchanged, the hierarchy snapshot's net names and ports
/// identical. What stays: a `$pmux` whose arms cover the select's values (dead by value
/// coverage, not by a signal), a written `'x`, the live else of a `unique case` over an enum
/// with fewer encodings than 2^n, a nested `if` on a variable assigned earlier in the same
/// block (its guard feeds a SELECT port, outside the mux-tree analysis), an index that can run
/// past its array, and the assertion shim's undriven nets. `opt_expr -mux_bool` before the pass
/// dissolves the trees the pass needs (edn 12 → 131) and is not used.
///
/// The merge is confined to what `opt_muxtree` reads: the input cones of every `$mux` and
/// `$pmux` through their `S` port, walked through the compare and logic types alone and
/// intersected with them ([`MERGE_IN_SELECT_CONES`]). A compare whose result is data — an output
/// `assign`, a flop's D — is never merged: `opt_merge` rewires the duplicate's output nets onto
/// the survivor's, so a kept net of one statement becomes an alias of another statement's signal,
/// and the cone of a property and the slice of its counterexample, which name the lines of every
/// net on a signal, then list a line the property never reads — `assign grant_a = (state_q ==
/// LANE_A)` entered the cone of a property over `state_q`
/// (`e2e_the_slice_of_a_counterexample_names_the_lines_that_decided_it`, `lane_arbiter.sv:60`,
/// 2026-12-11). Inside the select cones the same aliasing stands and is accepted: a condition two
/// control statements compute verbatim is one signal, and a public net of the second names its
/// line beside the first's. Measured 2026-12-11 in `mununu-sva`: the seventeen shapes of the
/// battery give the confined merge the same counts as the type-wide one; `lane_arbiter`'s three
/// output compares keep their cells (20 compare and logic cells after the bracket, 16 type-wide,
/// 28 without the merge).
const DEAD_MUX_BRANCHES: &str = "select -set mununu_user_keep w:* a:keep %i; setattr -set keep 1 w:* w:$* %d; setattr -set mununu_free_before_x 1 t:$anyseq; setundef -anyseq t:$eq t:$ne t:$logic_not t:$not t:$and t:$or t:$xor t:$xnor t:$reduce_or t:$reduce_and t:$reduce_xor t:$reduce_bool t:$logic_and t:$logic_or t:$lt t:$le t:$gt t:$ge; rename -enumerate -pattern mununu_x_% t:$anyseq a:mununu_free_before_x %d; select -set mununu_cmp t:$eq t:$ne t:$logic_not t:$not t:$and t:$or t:$xor t:$xnor t:$reduce_or t:$reduce_and t:$reduce_xor t:$reduce_bool t:$logic_and t:$logic_or t:$lt t:$le t:$gt t:$ge; select -set mununu_merge t:$mux t:$pmux %u %ci*:+$mux,$pmux[S]:+$eq,$ne,$logic_not,$not,$and,$or,$xor,$xnor,$reduce_or,$reduce_and,$reduce_xor,$reduce_bool,$logic_and,$logic_or,$lt,$le,$gt,$ge @mununu_cmp %i; opt_merge @mununu_merge; opt_muxtree; setattr -unset keep w:* @mununu_user_keep %d";

/// The cell types the bracket merges (mununu#1315): compares and pure logic, whose output is a
/// function of their inputs alone. Never a `$buf` (yosys-slang drives an undriven or x-assigned
/// net with `$buf(x)`), a `$mux` / `$pmux` (an `x` arm), a flop (a free start value), a memory or
/// an `$anyseq` (a free input): two of those with equal connections are two free values.
pub(crate) const MERGEABLE_COMPARE_CELLS: &str = "t:$eq t:$ne t:$logic_not t:$not t:$and t:$or t:$xor t:$xnor t:$reduce_or t:$reduce_and t:$reduce_xor t:$reduce_bool t:$logic_and t:$logic_or t:$lt t:$le t:$gt t:$ge";

/// Where the bracket merges (mununu#1315): the cells of [`MERGEABLE_COMPARE_CELLS`] in the input
/// cones of the mux selects — every `$mux` / `$pmux` entered through its `S` port only, the cone
/// walked through those types and no other (a flop, a `$buf`, an arithmetic cell ends it),
/// intersected with the set `mununu_cmp` of those cells. The `%u` folds the two type patterns
/// into one stack entry before `%ci*` (which expands the top entry only; `select` unions what is
/// left on the stack, so without it the mux cells themselves would be merged — s8 of the
/// battery, two registers written `'x`, gave 1).
pub(crate) const MERGE_IN_SELECT_CONES: &str = "select -set mununu_merge t:$mux t:$pmux %u %ci*:+$mux,$pmux[S]:+$eq,$ne,$logic_not,$not,$and,$or,$xor,$xnor,$reduce_or,$reduce_and,$reduce_xor,$reduce_bool,$logic_and,$logic_or,$lt,$le,$gt,$ge @mununu_cmp %i";

/// The bracket frees the `x` constants of exactly the cells it may merge, and merges no other
/// type (checked when the crate compiles: the early free and the merge set name
/// [`MERGEABLE_COMPARE_CELLS`] verbatim, and the merge runs on [`MERGE_IN_SELECT_CONES`]'s set).
const _: () = {
    const fn contains(hay: &str, needle: &str) -> bool {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        if n.len() > h.len() {
            return false;
        }
        let mut i = 0;
        while i + n.len() <= h.len() {
            let mut k = 0;
            while k < n.len() && h[i + k] == n[k] {
                k += 1;
            }
            if k == n.len() {
                return true;
            }
            i += 1;
        }
        false
    }
    const fn with(pass: &str, cells: &str) -> bool {
        // "<pass> <cells>;" — the selection is the whole argument list of the pass.
        let (p, c) = (pass.as_bytes(), cells.as_bytes());
        let h = DEAD_MUX_BRANCHES.as_bytes();
        let mut i = 0;
        while i + p.len() + c.len() + 1 < h.len() {
            let mut k = 0;
            while k < p.len() && h[i + k] == p[k] {
                k += 1;
            }
            if k == p.len() && h[i + k] == b' ' {
                let mut m = 0;
                while m < c.len() && h[i + k + 1 + m] == c[m] {
                    m += 1;
                }
                if m == c.len() && h[i + k + 1 + m] == b';' {
                    return true;
                }
            }
            i += 1;
        }
        false
    }
    assert!(with("setundef -anyseq", MERGEABLE_COMPARE_CELLS));
    assert!(with("select -set mununu_cmp", MERGEABLE_COMPARE_CELLS));
    assert!(contains(DEAD_MUX_BRANCHES, MERGE_IN_SELECT_CONES));
    assert!(contains(
        DEAD_MUX_BRANCHES,
        "a:mununu_free_before_x %d; select -set mununu_cmp"
    ));
    assert!(contains(
        DEAD_MUX_BRANCHES,
        "@mununu_cmp %i; opt_merge @mununu_merge"
    ));
};

/// The lift script with [`KEEP_NAMED_NETS`] and `opt_clean` spliced in before `write_btor`,
/// when `stderr` is the BTOR backend's `Found topological loop` error — `None` for any other
/// failure (those are not retried). `opt_clean` folds `$buf` cells into connections and drops
/// unused cells; with the named nets kept first, "unused" is what the backend would not have
/// written either, so the retried model is the same design. Without the keep pass the retry
/// dropped every register no output port reads (mununu#1229: 16 of the 222 of OpenTitan
/// `csrng` and 234 named nodes of its BTOR2, by hand in `mununu-sva` on 2026-11-23; the loop
/// is broken with or without it). The splice is textual on the one `write_btor` command the
/// script ends with.
fn backend_loop_retry_script(script: &str, stderr: &str) -> Option<String> {
    if !stderr.contains("Found topological loop") {
        return None;
    }
    let idx = script.rfind("; write_btor ")?;
    Some(format!(
        "{}; {KEEP_NAMED_NETS}; opt_clean{}",
        &script[..idx],
        &script[idx..]
    ))
}

/// A named state cell discovered in a flattened SV design — the
/// post-`flatten` dotted-instance name (`u_chan0.prediv_q`) the
/// bit-blaster sees, plus its register width. Surfaced by
/// [`sv_discover_state_cells`] so authors can populate a sidecar's
/// `signals[]` without a manual Yosys netlist dump (sidecar-audit C1.1 /
/// finding E1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvStateCell {
    /// The cell's Yosys symbol (e.g. `u_chan0.prediv_q`).
    pub name: String,
    /// The register's bit width.
    pub width: u32,
}

/// What [`sv_discover_state_cells`] found: the registers of the lifted model, and what the
/// lift did that the list depends on.
#[derive(Debug, Clone)]
pub struct SvDiscovery {
    /// The named registers. Sorted by name; deduped.
    pub cells: Vec<SvStateCell>,
    /// mununu#1215 — one line per decision of the lift (a module with no body cut to free
    /// outputs, an `x` constant read as free, a second run of the script): the list above is
    /// that of the model these describe.
    pub lift_notes: Vec<String>,
}

/// Drive the slang lift → Yosys-flatten → BTOR2 and return the design's named state
/// cells (sidecar-audit C1.1 / finding E1). Unlike [`translate_sv`], this
/// does NOT bit-blast, so it succeeds on cap-busting designs — exactly the
/// case where the author needs the dotted state-cell names to write a
/// param-concretization sidecar. Cells without a Yosys symbol (synthetic
/// `chformal`-lowered flops) are skipped.
///
/// mununu#1215 — the lift's decisions come back beside the cells
/// ([`SvDiscovery::lift_notes`]); before, a design with a module cut to free outputs gave a
/// list with nothing to say it was partial.
pub fn sv_discover_state_cells(
    content: &str,
    yopts: &YosysOptions,
) -> Result<SvDiscovery, AdapterError> {
    refuse_merge_without_domains(yopts)?;
    let lifted = run_sv_flatten_btor2(content, yopts, MergeOptIn::NotOffered)?.into_lift_result();
    let cells = state_cells_of(&lifted.btor2)?;
    let lift_notes = lift_lines(LiftReader::StateCells, &lifted, yopts);
    Ok(SvDiscovery { cells, lift_notes })
}

/// The named registers of a lifted model, sorted and deduped.
///
/// SOUNDNESS: a `state` with no `next` and no `init` is not a register: it is a value the
/// model picks at every step (the output of a module with no body, a cut point, an `x`
/// constant of the design — `parser::nextless_states_as_inputs`). Listing one as a cell would
/// offer it to a sidecar as a register to abstract (mununu#1215: the output of a cut module was
/// listed, and after mununu#1216 every `x` constant would have been). They are left out, and
/// the lift notes say what they are.
fn state_cells_of(btor2: &str) -> Result<Vec<SvStateCell>, AdapterError> {
    use super::btor2::ast::Node;
    let file = super::btor2::parser::parse(btor2).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("adapter/yosys: discover could not parse the BTOR2: {e}"),
        location: None,
    })?;
    let file = super::btor2::parser::nextless_states_as_inputs(file);
    // mununu#1398 — the register's name, not a value's: this list is of registers to name in
    // a sidecar, and no reset is declared to it. Since mununu#1346 the value walk
    // (`collect_symbols`) does not follow the mux of an undeclared reset, so every register
    // behind an asynchronous reset was left out of the list with nothing said; the
    // register-naming walk follows that mux.
    let symbols = super::btor2::parser::canonical_register_names(&file);
    let mut cells: Vec<SvStateCell> = file
        .lines
        .iter()
        .filter_map(|line| match &line.node {
            Node::State { sort, .. } => {
                let name = symbols.get(&line.nid)?.clone();
                let width = super::btor2::parser::bv_width(&file, *sort)?;
                Some(SvStateCell { name, width })
            }
            _ => None,
        })
        .collect();
    cells.sort_by(|a, b| a.name.cmp(&b.name));
    cells.dedup();
    Ok(cells)
}

/// mununu#1215 — what a lift decided, as lines, for an entry whose output carries lines: the
/// clock notes, then one line per decision ([`lift_decision_notes`]), worded for `reader`.
fn lift_lines(reader: LiftReader, lifted: &SvLiftResult, yopts: &YosysOptions) -> Vec<String> {
    lift_decision_notes(reader, LiftDecisions::of_lift(lifted, yopts))
        .iter()
        .map(note_line)
        .collect()
}

/// Lift a SystemVerilog design to the explicit model (the flattened BTOR2, bit-blasted).
///
/// mununu#1215 — what the lift decided is in the output's `warnings`, one per decision
/// ([`lift_lines`], reader [`LiftReader::Model`]): a module with no body cut to free outputs,
/// an `x` constant read as free, a second run of the script. Every caller shows the warnings
/// where its user reads the result (the CLI prints them, `POST /api/v1/translate` returns
/// them, `verify project` puts them beside the source).
pub fn translate_sv(
    content: &str,
    options: &AdapterOptions,
    yopts: &YosysOptions,
) -> Result<AdapterOutput, AdapterError> {
    refuse_merge_without_domains(yopts)?;
    let artifacts = run_sv_flatten_btor2(content, yopts, MergeOptIn::NotOffered)?;
    let hier_json = artifacts.hier_json.clone();
    let staged_primary = artifacts.staged_primary.clone();
    let lifted = artifacts.into_lift_result();
    let btor = &lifted.btor2;

    // Document B task B1: capture the top module's port directions
    // from the pre-flatten hierarchy snapshot, feed them through the
    // BTOR2 reader so it can classify inputs by direction instead of
    // defaulting every input to `Uncontrollable`. Falls back to the
    // historical behaviour if the hierarchy file isn't readable.
    let top_directions: std::collections::HashMap<
        String,
        crate::controllability::BoundaryDirection,
    > = if hier_json.is_empty() {
        Default::default()
    } else {
        parse_top_module_port_directions(&hier_json, yopts.top.as_deref())
    };

    let btor_options = if top_directions.is_empty() {
        options.clone()
    } else {
        crate::adapter::AdapterOptions {
            port_directions: top_directions,
            ..options.clone()
        }
    };

    // Hand the BTOR2 to the BTOR2 adapter.
    let mut out = super::btor2::Btor2Adapter::translate(btor, &btor_options).map_err(|mut e| {
        e.message = format!("adapter/yosys: BTOR2 reader failed: {}", e.message);
        e
    })?;

    // Re-tag the source format so users see this as the SV-via-Yosys path.
    out.source_info = SourceInfo {
        format: SourceFormat::SystemVerilog,
        ..out.source_info
    };

    // Document B task B2 + B3 (yosys half): scan the pre-flatten
    // hierarchy snapshot for `(* blackbox *)` modules and auto-emit
    // `BlackBoxInterface.json` + `GapMarkerReport.json` sidecars for
    // each. The hierarchy file is best-effort — if yosys did not
    // produce it, we proceed without sidecars rather than failing the
    // whole translation.
    if !hier_json.is_empty() {
        let mut blackboxes = parse_blackbox_modules(&hier_json);
        // Rewrite the staged name back to the user's primary source path when known. Yosys
        // saw the SV as `work.sv` inside the staging directory (mununu#1138); the user expects
        // to see the path they actually invoked mununu on.
        if let Some(real_path) = yopts.primary_source_path.as_ref() {
            for bb in blackboxes.iter_mut() {
                if let Some(ref src) = bb.source_file
                    && src == &staged_primary
                {
                    bb.source_file = Some(real_path.clone());
                }
            }
        }
        if !blackboxes.is_empty() {
            let opts = crate::contract::discover::DiscoverOptions {
                force_controllable: &[],
                force_uncontrollable: &[],
                emit_fairness_gap: false,
                corpus: None,
            };
            let sidecars = crate::contract::discover::build_blackbox_sidecars(&blackboxes, &opts);
            out.sidecars.extend(sidecars);
        }
    }

    // mununu#1215 — what the lift decided, where the caller's user reads the result.
    out.warnings.extend(
        lift_lines(LiftReader::Model, &lifted, yopts)
            .into_iter()
            .map(|message| crate::adapter::AdapterWarning {
                kind: crate::adapter::WarningKind::ApproximateTranslation,
                message: format!("adapter/yosys: {message}"),
                location: None,
            }),
    );

    // mununu#988 — the lift dropped every immediate assertion (`--ignore-assertions`, see
    // `read_slang_command`): say so, or a design whose only checks are immediate ones lifts to a
    // model with no property and no word about why.
    let immediates = source_manifest::immediate_assertion_lines(content);
    if !immediates.is_empty() {
        let listed: Vec<String> = immediates
            .iter()
            .map(|(kw, line)| format!("{kw} at line {line}"))
            .collect();
        out.warnings.push(crate::adapter::AdapterWarning {
            kind: crate::adapter::WarningKind::UnsupportedConstruct,
            message: format!(
                "adapter/yosys: {} immediate assertion(s) dropped by the lift ({}); the model \
                 carries no property for them. Write them as concurrent `assert property` / \
                 `assume property` and run `mununu sv verify-auto` to have them checked",
                immediates.len(),
                listed.join(", ")
            ),
            location: None,
        });
    }

    Ok(out)
}

/// Run the flattened Yosys script and return *just* the design's BTOR2 text: one flattened
/// transition system, not the per-module split. `verify project` lifts a SystemVerilog source
/// for the predicate cube with it. `sv cegar` and `POST /api/v1/sv/cegar` lift with
/// [`sv_to_btor2_with_blackboxes`], which also returns what the lift did. Thin wrapper over
/// [`run_sv_flatten_btor2`]; for multi-module *composition* use [`translate_sv_per_module`]
/// instead.
///
/// mununu#1181 — this entry returns the model and nothing about the lift, so it cannot say that
/// clock domains were merged: it refuses [`YosysOptions::merge_clock_domains`]. A verb that
/// takes the opt-in lifts with [`sv_to_btor2_with_blackboxes`] and reports the domains.
///
/// mununu#1215 — for the same reason it refuses a design the lift cut a module of: the outputs
/// of a module with no body are free in the model, and this entry cannot say so
/// ([`refuse_cut_modules_unreported`]). No surface lifts through it today.
pub fn sv_to_btor2(content: &str, yopts: &YosysOptions) -> Result<String, AdapterError> {
    refuse_merge_without_domains(yopts)?;
    let artifacts = run_sv_flatten_btor2(content, yopts, MergeOptIn::NotOffered)?;
    refuse_cut_modules_unreported(
        "a lift that returns the model alone",
        &blackboxed_module_names(&artifacts.hier_json),
    )?;
    Ok(artifacts.btor2)
}

/// mununu#1215 — the flattened model with what the lift decided as lines, worded for `reader`:
/// for a caller that carries lines beside its result and takes no clock opt-in (`verify
/// project`'s predicate-cube source). Like the other entries that do not return the clock
/// domains it refuses the merge opt-in, and its default refusal of a multi-clock design does
/// not offer a flag its caller lacks.
pub(crate) fn sv_to_btor2_with_lines(
    content: &str,
    yopts: &YosysOptions,
    reader: LiftReader,
) -> Result<(String, Vec<String>), AdapterError> {
    refuse_merge_without_domains(yopts)?;
    let lifted = run_sv_flatten_btor2(content, yopts, MergeOptIn::NotOffered)?.into_lift_result();
    let lines = lift_lines(reader, &lifted, yopts);
    Ok((lifted.btor2, lines))
}

/// The modules of a `read_slang --keep-hierarchy` snapshot that have no body, by their type:
/// the reader names a module after its instance (`<type>$<top>.<path>`), and a refusal names
/// what the user wrote. Sorted, each once.
fn cut_module_types(hier_json: &str, top: Option<&str>) -> Vec<String> {
    let types: std::collections::BTreeSet<String> = blackboxed_module_names(hier_json)
        .into_iter()
        .map(|name| match top {
            Some(top) => slang_module_type(&name, top).to_string(),
            None => name,
        })
        .collect();
    types.into_iter().collect()
}

/// mununu#1215 — the refusal of a lift that has nowhere to say a module was cut: `what` (the
/// operation, in the user's words) does not lift a design that instantiates a module with no
/// body. The names are the modules; the remedy is the user's.
///
/// SOUNDNESS: the alternative is a model in which every output of those modules is free and
/// nothing says so; whoever reads a result on it takes an over-approximation for the design.
/// mununu#1318 — the registers a yosys-slang plugin split on a partial write under an
/// asynchronous reset, by name, read from the hierarchy snapshot right after `read_slang`.
///
/// The plugin of oss-cad-suite 2026-08-24 (sv-elab before its PR #397, merged 2026-10-18)
/// lowered `if (!rst_n) q <= '0; else q[11:8] <= val;` as a 4-bit flop named `$driver$q[11:8]`
/// and drove the twelve bits the else branch never writes with `$buf(x)`: their reset value
/// and their hold were gone, and the x reading (mununu#1216) then made a fresh free value of
/// them at every step — a wrong verdict on every property over those bits, with no message.
/// The shape in the snapshot: a flop cell named `$driver$<reg>[hi:lo]` (the plugin's name for
/// the driver of a PARTIAL range of a variable) while `<reg>`'s own net has `x` bits beside the
/// flop's. The lift writes the snapshot before `opt_clean`, so there the `x` is the input of a
/// `$buf` cell whose output is the net's bit (`$buf(12'x) -> a_q[7:0], a_q[15:12]`); a snapshot
/// taken after `opt_clean` has the `x` inlined as a bit of the net. Both are read: a bit is `x`
/// when it is the constant or when a chain of `$buf` cells carries the constant to it. A plugin
/// that lifts the register whole names the cell `$driver$<reg>` and leaves no `x` bit (the
/// 2026-12-10 suite). A wire the design itself drives with a partial `'x`
/// (`assign w[3:0] = 'x;`) has `x` bits and no `$driver$w[…]` cell, so it is not this shape.
/// Independent of any version string: a user's own install can pair any yosys with any plugin,
/// and `YOSYS_MIN_VERSION` reads the yosys banner alone.
pub(crate) fn partial_writes_split_by_the_plugin(hier_json: &str) -> Vec<String> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(hier_json) else {
        return Vec::new();
    };
    let Some(modules) = doc.get("modules").and_then(|m| m.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (module, body) in modules {
        let (Some(cells), Some(nets)) = (
            body.get("cells").and_then(|c| c.as_object()),
            body.get("netnames").and_then(|n| n.as_object()),
        ) else {
            continue;
        };
        let x_bits = bits_a_buf_chain_drives_with_x(cells);
        for (cell_name, cell) in cells {
            let ty = cell.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if !ty.starts_with('$') || !ty.contains("dff") {
                continue;
            }
            // `$driver$<reg>[hi:lo]` — a flop for part of a variable.
            let Some(rest) = cell_name.strip_prefix("$driver$") else {
                continue;
            };
            let Some((reg, range)) = rest.rsplit_once('[') else {
                continue;
            };
            if !range.ends_with(']') || !range.contains(':') {
                continue;
            }
            let has_x_bit = nets
                .get(reg)
                .and_then(|n| n.get("bits"))
                .and_then(|b| b.as_array())
                .is_some_and(|bits| {
                    bits.iter().any(|b| {
                        b.as_str() == Some("x") || b.as_u64().is_some_and(|id| x_bits.contains(&id))
                    })
                });
            if has_x_bit {
                let shown = if modules.len() > 1 {
                    format!("{module}.{reg}")
                } else {
                    reg.to_string()
                };
                if !out.contains(&shown) {
                    out.push(shown);
                }
            }
        }
    }
    out.sort();
    out
}

/// The bit ids a chain of `$buf` cells drives from the `x` constant (mununu#1318): before
/// `opt_clean` the snapshot carries `x` as a cell input, not as a bit of the net it reaches.
fn bits_a_buf_chain_drives_with_x(
    cells: &serde_json::Map<String, serde_json::Value>,
) -> std::collections::HashSet<u64> {
    let port = |cell: &serde_json::Value, name: &str| -> Vec<serde_json::Value> {
        cell.get("connections")
            .and_then(|c| c.get(name))
            .and_then(|p| p.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let bufs: Vec<(Vec<serde_json::Value>, Vec<serde_json::Value>)> = cells
        .values()
        .filter(|cell| cell.get("type").and_then(|t| t.as_str()) == Some("$buf"))
        .map(|cell| (port(cell, "A"), port(cell, "Y")))
        .collect();
    let mut x_bits = std::collections::HashSet::new();
    loop {
        let before = x_bits.len();
        for (a, y) in &bufs {
            for (from, to) in a.iter().zip(y) {
                let is_x = from.as_str() == Some("x")
                    || from.as_u64().is_some_and(|id| x_bits.contains(&id));
                if is_x && let Some(id) = to.as_u64() {
                    x_bits.insert(id);
                }
            }
        }
        if x_bits.len() == before {
            return x_bits;
        }
    }
}

/// mununu#1318 — the refusal of a lift whose plugin split a partial write (see
/// [`partial_writes_split_by_the_plugin`]): the model would hold a free value where the design
/// holds its reset value, on every verb, with nothing in the report to say so.
fn refuse_partial_writes_split_by_the_plugin(split: &[String]) -> Result<(), AdapterError> {
    if split.is_empty() {
        return Ok(());
    }
    Err(AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: this yosys-slang plugin split a register on a partial write under an \
             asynchronous reset ({}): the bits the write leaves untouched lost their reset value \
             and their hold, and the model would read them as any value at every step. Use the \
             yosys-slang of oss-cad-suite 2026-12-10 or newer (the `mununu-sva` image carries \
             it; the plugin fixed this in sv-elab PR #397), or assign the whole register before \
             the partial write (`q <= q;` at the top of the else branch) so every bit has a \
             driver",
            split.join(", ")
        ),
        location: None,
    })
}

fn refuse_cut_modules_unreported(what: &str, cut: &[String]) -> Result<(), AdapterError> {
    if cut.is_empty() {
        return Ok(());
    }
    Err(AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: {what} does not lift a design that instantiates a module with no \
             body ({}): the outputs of such a module would be free values in the model, and \
             this operation has no report to say so in. Add the source of each module to the \
             sources, or run a verb that reports the cut (`mununu sv verify-auto`, `mununu sv \
             lint`)",
            cut.join(", ")
        ),
        location: None,
    })
}

/// mununu#1181 — the refusal of every lift entry that returns a model and not its clock domains
/// ([`sv_to_btor2`], [`sv_discover_state_cells`], [`translate_sv`], and since mununu#1191 the
/// per-module lift's [`translate_sv_per_module`] and
/// [`translate_sv_per_module_with_connectivity`]): asked to merge clock domains, it would lift
/// an under-approximation nobody downstream can report, so it refuses before any tool runs. No surface passes the opt-in to one of them today; a caller that starts
/// to is a defect of mununu, and this is where it stops.
fn refuse_merge_without_domains(yopts: &YosysOptions) -> Result<(), AdapterError> {
    if !yopts.merge_clock_domains {
        return Ok(());
    }
    Err(AdapterError {
        kind: AdapterErrorKind::IrConsistencyError,
        message: crate::adapter::owner::mununu_defect(
            "adapter/yosys: a lift that returns the model alone was asked to merge clock \
             domains; it has no report to say so in, so it does not lift",
        ),
        location: None,
    })
}

/// Like [`sv_to_btor2`] but additionally returns the names of modules the lift
/// could **not model** because they were instantiated with no body in the
/// source set. Two flavours, both reported:
///
/// 1. Modules Yosys auto-declared `(* blackbox *)`, whose outputs
///    `cutpoint -blackbox` replaced with free inputs.
/// 2. **Undefined-module cells** — an instance whose module type has no
///    definition (e.g. OpenTitan's `prim_sparse_fsm_flop`, instantiated by the
///    `PRIM_FLOP_SPARSE_FSM` macro). Yosys leaves these as dangling cell
///    references (not blackbox *modules*), so `flatten` cannot inline them and
///    any register they drive vanishes from the lifted model entirely.
///
/// Both are sound (an unmodeled driver becomes free / undefined, never a
/// fabricated definite value), but a register hidden behind one is **not**
/// modeled as a state cell, so it cannot be abstracted or verified.
/// [`verify_auto`](crate::adapter::slang::verify_auto) surfaces this list as a
/// diagnostic so the cut is visible rather than silent, and the user can
/// provide the missing module source.
pub fn sv_to_btor2_with_blackboxes(
    content: &str,
    yopts: &YosysOptions,
) -> Result<SvLiftResult, AdapterError> {
    Ok(run_sv_flatten_btor2(content, yopts, MergeOptIn::Offered)?.into_lift_result())
}

/// mununu#1487 — [`sv_to_btor2_with_blackboxes`] for a caller that reads a model with one free
/// tick per clock: a design on several independent input clocks lifts to one in which each
/// clock input says, at every step, whether that clock ticks, and its domains come back as
/// [`ClockRoot::InputTicked`]. Every other design lifts as it does there. The caller samples
/// each property on its own clock ([`crate::adapter::btor2::tick_model`]).
pub(crate) fn sv_to_btor2_per_clock(
    content: &str,
    yopts: &YosysOptions,
) -> Result<SvLiftResult, AdapterError> {
    Ok(run_sv_flatten_btor2(content, yopts, MergeOptIn::OfferedPerClock)?.into_lift_result())
}

impl SvFlattenArtifacts {
    /// The lift's result with what it decided: the shape every reporting entry returns or
    /// reads its notes from.
    fn into_lift_result(self) -> SvLiftResult {
        SvLiftResult {
            blackboxed_modules: blackboxed_module_names(&self.hier_json),
            btor2: self.btor2,
            frontend_used: self.frontend_used,
            backend_retry: self.backend_retry,
            clock_domains: self.clock_domains,
            flat_netlist_json: self.flat_netlist_json,
            lift_cache: self.cache,
            dead_free_cells: self.dead_free_cells,
            memory_range: self.memory_range,
        }
    }
}

/// The SV → BTOR2 lift result: the BTOR2 text, the modules the lift could not
/// model (blackboxed / undefined cells), and the front end that produced it.
pub struct SvLiftResult {
    pub btor2: String,
    pub blackboxed_modules: Vec<String>,
    /// The front end used: `Slang` on every product lift; `Verilog` only from the dev-only
    /// oracle, whose sv2v pass rewrites the source before yosys reads it (the netlist's `src`
    /// lines are then sv2v's output's, not the RTL's — the source map is declared unavailable).
    pub frontend_used: SvFrontend,
    /// `Some(reason)` when the BTOR backend's topological-loop error made the lift rerun its
    /// script with `opt_clean` before `write_btor` (the model is the same design).
    pub backend_retry: Option<String>,
    /// The flattened design's clock domains; more than one only under
    /// [`YosysOptions::merge_clock_domains`].
    pub clock_domains: Vec<ClockDomain>,
    /// The flattened netlist (yosys `write_json`, after `flatten` + `opt_clean` with the named
    /// nets kept, before `async2sync`): every storage cell of the model is in it and still
    /// carries its own clock, which `sv cdc-lint` reads.
    pub flat_netlist_json: String,
    /// What the lift cache (`MUNUNU_LIFT_CACHE_DIR`, N0.2) did for this lift: `Off` when unset,
    /// `Hit` (no tool ran), `Miss` (the tools ran, the result is stored) or `Bypassed(why)`.
    pub lift_cache: LiftCacheOutcome,
    /// mununu#1315 — what the unobservable-cell pass did to the lift's free cells: checked,
    /// removed (replaced by a constant: no kept node can observe them in any state), kept,
    /// undecided. `None` when the lift had no free cell. The `x-not-observable` note is built
    /// from it; the `x` count of the lift counts the cells that stayed.
    pub dead_free_cells: Option<crate::adapter::btor2::dead_free_cells::DeadFreeCells>,
    /// mununu#1338 — what the memory range pass did (`None` when the design has no memory the
    /// pass had to guard).
    pub memory_range: Option<crate::adapter::btor2::memory_range::MemoryRangeGuards>,
}

/// One clock domain of a flattened design: a clock net and the edge its storage cells fire on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockDomain {
    /// The net's name (a public name when the net has one).
    pub net: String,
    pub posedge: bool,
    /// How many storage cells (flops and memory ports) fire on it.
    pub cells: usize,
    /// mununu#1148 — what drives the net, from one walk ([`ClockRoot`]). A derived clock and a
    /// free-source root (a black box, a cut net, no driver) are both refused like a second
    /// domain unless `--merge-clock-domains` ([`refuse_merged_clock_domains`]); the description
    /// and, under the opt-in, a note in the verb's report name the root (mununu#1181: every
    /// verb that takes the opt-in).
    pub root: ClockRoot,
    /// mununu#1324 — for an [`ClockRoot::Input`] or [`ClockRoot::Derived`] root: the clock
    /// nets of the design on which the cells of this domain are written when that net is not
    /// the root's own net (the input; the derived driver's output), or not its edge — a copy
    /// through inverters and buffers, each as `posedge clk_n`, sorted. `posedge clk_n` with
    /// `clk_n = ~clk` is the falling edge of `clk`: the scan keys the domain on the source and
    /// the edge of it (`net` = `clk`, `posedge` = `false`), and this list says how the design
    /// wrote it. Empty for a cell clocked by the source net directly and for every free-source
    /// root (a black box, a cut, no driver: its cells keep the net they are written on; such a
    /// root claims no transfer whatever the edge).
    pub through: Vec<String>,
    /// mununu#1324 — for a [`ClockRoot::Derived`] root whose driver is one [`CLOCK_GATES`]
    /// cell: for each clock of the list one of the gate's inputs is a copy of (through inverters
    /// and buffers; a bit of a wide gate is paired with the same bit of its inputs), the edge of
    /// that clock the cells of this domain fire on while the gate passes it, as `negedge clk`
    /// (this domain's edge on the gate's output, flipped once per inverter between the input
    /// and the clock), sorted. The caveat's reader (`MergedClockShape`) compares it with the
    /// clock's own listed edge: a different edge is a lockstep that is not a run of the design
    /// (`g = ~clk & en` with `posedge g` beside `posedge clk`; `negedge g` with `g = clk & en`;
    /// `posedge gn` with `gn = ~g`), the same edge is consistent, never established (the gate
    /// may never pass). An input that is a copy of a net no listed domain is on (the enable, a
    /// latch output) is not recorded. Empty for every other root and driver (`$mux`, `$xor`, a
    /// divider flop: the edge of the output is not that of an input).
    pub passes: Vec<String>,
    /// mununu#1387 — every public name a net of this domain's clock carries in the flattened
    /// design, by its last component: the clock's own net, a copy of it through inverters and
    /// buffers, and the same net under the name a module port or an instance gives it
    /// (`u_chk.clk` is listed as `clk`). A property's clocking event is resolved through this
    /// list ([`ClockName`]), never by comparing names with [`Self::net`].
    pub names: Vec<ClockName>,
}

/// mununu#1387 — one name of a clock net ([`ClockDomain::names`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClockName {
    /// The last component of the net's name in the flattened design (`clk` for `u_chk.clk`):
    /// what a clocking event's signal is known by.
    pub name: String,
    /// Whether a RISING edge of this name is the domain's edge. `false` for a name whose
    /// falling edge is: `clk_n = ~clk` on a domain keyed on the rising edge of `clk`.
    pub rising: bool,
    /// Another net of the design carries the same last name and is not on a clock the scan
    /// lists (a data signal, a bus, a constant, a clock no storage cell is on). The name alone
    /// then does not say which net an event means.
    pub shared: bool,
}

/// mununu#1148 — what drives a clock net, after the walk through inverters and buffers
/// (`ClockDrivers::root_of`). Enumerated from the netlist shapes the lift's script produces
/// (`defect-classes.md` → `clock-net-driver`); the model ticks every clock on every step, so each
/// kind but `Input` is an abstraction decision the report must name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClockRoot {
    /// A top-level input: the design's clock.
    Input,
    /// mununu#1256 — a top-level input with storage cells on BOTH of its edges, lifted as one
    /// step per clock period ([`crate::adapter::btor2::both_edges`]): the one domain of such a
    /// lift, `cells` the cells on the rising edge. Never the root of a scanned domain — the
    /// scan lists the two edges as two [`ClockRoot::Input`] domains, and the flattened lift
    /// replaces them with this one once it has composed the two edges.
    InputBothEdges {
        /// The cells on the falling edge.
        falling_cells: usize,
        /// The named inputs the falling-edge cells read: each has a second copy in the model,
        /// `name$fall`, its value when the clock falls.
        fall_inputs: Vec<String>,
    },
    /// mununu#1487 — a top-level input that is one of several independent clocks, each with its
    /// own free tick in the model: the input's value at a step says whether its cells step
    /// there. Never the root of a scanned domain: the flattened lift writes it, on every domain
    /// of the design, once it has the model with the ticks.
    InputTicked,
    /// No driver in the netlist: the flops on it never tick in the real design; the model ticks
    /// them on every step.
    Undriven,
    /// mununu#1180 — the clock pin is tied to a constant (`CLK: ["0"]`; measured 2026-11-22: a
    /// wire tied low, a sub-instance's clock port tied to `1'b1`). A constant has no edge, so
    /// the cells never tick in the real design; the model ticks them on every step. `value` is
    /// the bit yosys wrote (`0`, `1`, `x` or `z`); a constant is not a net, so `register` names
    /// one storage cell on it (the first by name) for the message to point at.
    Constant { value: String, register: String },
    /// A yosys primitive (`$`-cell type): a gated, divided or muxed clock, logic the one-clock
    /// model cannot carry (refused unless `--merge-clock-domains`).
    Derived(String),
    /// The output of a black box the flattened netlist still holds under its own type: a
    /// `(* mununu_missing_module *)` stub deleted after the hierarchy snapshot, whose declared
    /// `output` port the net is on (the directions come from that snapshot: yosys writes none
    /// for a cell of unknown type, measured 2026-11-20), or a cell with `port_directions` (a
    /// hand-written fixture). The cell type.
    BlackBox(String),
    /// mununu#1180 — the net is on a port of one or more black boxes and the lifted design does
    /// not say that any of them drives it: an `inout` port, or a cell of a module with no
    /// declaration (no port directions anywhere). One of them may drive the clock, or nothing
    /// does. The cell types, sorted; before, the last cell read was named as the driver, a
    /// cell that only reads the net included.
    BlackBoxPort(Vec<String>),
    /// mununu#1180 — more than one cell output on the bit (measured: two stubs' outputs on one
    /// net; a `$and` and a stub's output). Which one the real design resolves to is not in the
    /// lifted netlist. The driver cell types, sorted; before, the last cell read won silently.
    MultiDriven(Vec<String>),
    /// A cut net (`$anyseq`): `cutpoint -blackbox` on a declared or empty black box (a PLL, a
    /// clock gate under `--empty-blackboxes`, a pad's `inout` port) or `--cutpoint` on the net.
    /// The design's own cell is gone, so its type is unknown; the net is a free source, not
    /// logic.
    Cut,
}

/// `` `a`, `b` `` — cell types as a message lists them.
pub(crate) fn quoted_list(types: &[String]) -> String {
    types
        .iter()
        .map(|t| format!("`{t}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl ClockDomain {
    /// The `$`-cell type a derived clock is driven by (`None` for every other root).
    pub fn derived_from(&self) -> Option<&str> {
        match &self.root {
            ClockRoot::Derived(t) => Some(t.as_str()),
            _ => None,
        }
    }

    /// How a message names this clock: its net, or — a constant is no net — a storage cell
    /// clocked by it.
    pub fn subject(&self) -> String {
        match &self.root {
            ClockRoot::Constant { register, .. } => format!("the clock of `{register}`"),
            _ => format!("the clock net `{}`", self.net),
        }
    }

    /// mununu#1487 — whether the model has a tick of its own for this clock.
    pub fn has_its_own_tick(&self) -> bool {
        matches!(self.root, ClockRoot::InputTicked)
    }

    /// mununu#1148 — a root the model ticks every step without one driver it can read: a black
    /// box, a cut net, no driver at all, a constant, or several drivers (mununu#1180). Spelled
    /// out per kind, so a new root kind is a compile error here.
    pub fn is_free_source(&self) -> bool {
        match self.root {
            ClockRoot::Input
            | ClockRoot::InputBothEdges { .. }
            | ClockRoot::InputTicked
            | ClockRoot::Derived(_) => false,
            ClockRoot::BlackBox(_)
            | ClockRoot::BlackBoxPort(_)
            | ClockRoot::MultiDriven(_)
            | ClockRoot::Constant { .. }
            | ClockRoot::Cut
            | ClockRoot::Undriven => true,
        }
    }
}

/// `clk_a (posedge, 3 cells), clk_b (posedge, 1 cell)`.
pub fn describe_clock_domains(domains: &[ClockDomain]) -> String {
    // mununu#1324 — how the design wrote a copy of the source net: `, written as `posedge
    // clk_n`: an inverted copy of `clk``; nothing for a cell on the source net itself.
    let written_as = |d: &ClockDomain| -> String {
        if d.through.is_empty() {
            return String::new();
        }
        let edge = if d.posedge { "posedge" } else { "negedge" };
        let inverted = d.through.iter().filter(|t| !t.starts_with(edge)).count();
        let what = if inverted == d.through.len() {
            "an inverted copy"
        } else if inverted == 0 {
            "a copy"
        } else {
            "copies"
        };
        format!(
            ", written as {}: {what} of `{}`",
            d.through
                .iter()
                .map(|t| format!("`{t}`"))
                .collect::<Vec<_>>()
                .join(", "),
            d.net
        )
    };
    domains
        .iter()
        .map(|d| {
            format!(
                "{} ({}, {} cell{}{})",
                d.net,
                if d.posedge { "posedge" } else { "negedge" },
                d.cells,
                if d.cells == 1 { "" } else { "s" },
                match &d.root {
                    ClockRoot::Input | ClockRoot::InputTicked => written_as(d),
                    ClockRoot::InputBothEdges { falling_cells, .. } => format!(
                        ", and {falling_cells} on its falling edge: one step per clock period"
                    ),
                    ClockRoot::Undriven => ", undriven".to_string(),
                    // mununu#1324 — a gated clock names the edge of each listed clock its
                    // cells fire on while the gate passes it, and how the design wrote a copy
                    // of its output: `g (negedge, 1 cell, derived: driven by `$and`, on
                    // `negedge clk` while the gate passes, written as `posedge gn`: an
                    // inverted copy of `g`)`.
                    ClockRoot::Derived(t) => format!(
                        ", derived: driven by `{t}`{}{}",
                        if d.passes.is_empty() {
                            String::new()
                        } else {
                            format!(
                                ", on {} while the gate passes",
                                d.passes
                                    .iter()
                                    .map(|p| format!("`{p}`"))
                                    .collect::<Vec<_>>()
                                    .join(" and ")
                            )
                        },
                        written_as(d)
                    ),
                    ClockRoot::Constant { value, register } =>
                        format!(", tied to constant {value}: never ticks; clocks `{register}`"),
                    ClockRoot::BlackBox(t) => format!(", rooted at black box `{t}`"),
                    ClockRoot::BlackBoxPort(types) => format!(
                        ", on a port of black box {}, which may drive it",
                        quoted_list(types)
                    ),
                    ClockRoot::MultiDriven(types) => {
                        format!(", driven by more than one cell: {}", quoted_list(types))
                    }
                    ClockRoot::Cut => {
                        ", rooted at a cut net (a black-box output or a cut point)".to_string()
                    }
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The post-flatten netlist snapshot the clock-domain scan reads, beside the BTOR2 output.
fn clock_json_path(btor_out: &Path) -> PathBuf {
    btor_out.with_file_name("clocks.json")
}

/// Bit id → a net name for one module of a yosys `write_json` netlist; a bit of a multi-bit net
/// is `name[i]`.
///
/// mununu#1231 — a bit with several names (after `flatten`, a top-level clock port and the
/// clock port of each instance it feeds) is named as the user wrote it at the top: a public
/// name before a `hide_name` one, then a port of the module, then a name with no instance
/// path, then the shorter, then the first in name order. Before, between two public names the
/// first one read stayed, and a clock `zclk` came out as `a_first.ck` in the multi-clock
/// refusal, the `clock-domains-merged` note and `sv cdc-lint`. A total order, so the choice
/// does not depend on the order the snapshot lists the names in.
pub(crate) fn net_names(body: &serde_json::Value) -> HashMap<i64, String> {
    let ports = body.get("ports").and_then(|p| p.as_object());
    // Hidden, not a port, under an instance, length: smaller is better.
    type Rank = (bool, bool, bool, usize);
    let mut names: HashMap<i64, (Rank, String)> = HashMap::new();
    if let Some(nets) = body.get("netnames").and_then(|n| n.as_object()) {
        for (name, net) in nets {
            let hidden = net.get("hide_name").and_then(|h| h.as_i64()) == Some(1);
            let Some(bits) = net.get("bits").and_then(|b| b.as_array()) else {
                continue;
            };
            let not_a_port = !ports.is_some_and(|p| p.contains_key(name));
            let under_an_instance = name.contains('.');
            for (i, bit) in bits.iter().enumerate() {
                let Some(id) = bit.as_i64() else { continue };
                let label = if bits.len() == 1 {
                    name.clone()
                } else {
                    format!("{name}[{i}]")
                };
                let rank = (hidden, not_a_port, under_an_instance, label.len());
                let better = match names.get(&id) {
                    None => true,
                    Some((was, old)) => (rank, &label) < (*was, old),
                };
                if better {
                    names.insert(id, (rank, label));
                }
            }
        }
    }
    names.into_iter().map(|(id, (_, n))| (id, n)).collect()
}

/// The top-level alias of every hierarchical net in the flattened netlist (`flat_netlist_json`)
/// that carries the same bits and the same leaf name as a top-level net: a checker bound with
/// `bind m m_sva u_sva (.*)` gives the design's `state_q` a second name, `u_sva.state_q`, and the
/// BTOR2 state can come out under either. Only names change; the bits are identical by
/// construction. Display only ([`crate::trace::TraceNames`]): the lifted model keeps its names.
pub fn trace_aliases(flat_netlist_json: &str) -> std::collections::BTreeMap<String, String> {
    let mut aliases = std::collections::BTreeMap::new();
    let Ok(json) = serde_json::from_str::<serde_json::Value>(flat_netlist_json) else {
        return aliases;
    };
    let Some(modules) = json.get("modules").and_then(|m| m.as_object()) else {
        return aliases;
    };
    let top = modules
        .values()
        .find(|m| m.get("attributes").and_then(|a| a.get("top")).is_some());
    let Some(nets) = top
        .or_else(|| {
            (modules.len() == 1)
                .then(|| modules.values().next())
                .flatten()
        })
        .and_then(|m| m.get("netnames"))
        .and_then(|n| n.as_object())
    else {
        return aliases;
    };
    let public = |net: &serde_json::Value| net.get("hide_name").and_then(|h| h.as_i64()) != Some(1);
    let top_level: HashMap<(&str, String), &str> = nets
        .iter()
        .filter(|(name, net)| !name.contains('.') && public(net))
        .map(|(name, net)| ((name.as_str(), net["bits"].to_string()), name.as_str()))
        .collect();
    for (name, net) in nets {
        let Some((_, leaf)) = name.rsplit_once('.') else {
            continue;
        };
        if let Some(alias) = top_level.get(&(leaf, net["bits"].to_string())) {
            aliases.insert(name.clone(), (*alias).to_string());
        }
    }
    aliases
}

/// Where each design signal lives in the RTL (2026-10-29), from yosys's `src` attributes in the
/// flattened netlist (`flat_netlist_json`): a net's declaration and, for a register, the `always`
/// block(s) of the flop(s) that drive it (the cell's `src`, joined through the `Q` bits). Ports are
/// `input` / `output`, a net a flop drives is a `register`; other nets are left out, as are
/// yosys-internal (`$…`, hidden) names. Only `--frontend slang` stamps the original file and line
/// (sv2v rewrites the source first); the caller declares the map unavailable on that path.
pub fn cell_sources(flat_netlist_json: &str) -> Vec<crate::trace::CellSource> {
    use crate::trace::{CellSource, SourceLoc};
    let Ok(json) = serde_json::from_str::<serde_json::Value>(flat_netlist_json) else {
        return Vec::new();
    };
    let Some(modules) = json.get("modules").and_then(|m| m.as_object()) else {
        return Vec::new();
    };
    let top = modules
        .values()
        .find(|m| m.get("attributes").and_then(|a| a.get("top")).is_some())
        .or_else(|| {
            (modules.len() == 1)
                .then(|| modules.values().next())
                .flatten()
        });
    let Some(top) = top else {
        return Vec::new();
    };
    let Some(nets) = top.get("netnames").and_then(|n| n.as_object()) else {
        return Vec::new();
    };
    let public = |name: &str, net: &serde_json::Value| {
        !name.starts_with('$') && net.get("hide_name").and_then(|h| h.as_i64()) != Some(1)
    };
    let src_of = |v: &serde_json::Value| {
        v.get("attributes")
            .and_then(|a| a.get("src"))
            .and_then(|s| s.as_str())
            .and_then(SourceLoc::parse_yosys_src)
    };
    // Every public net carrying a bit.
    let mut by_bit: HashMap<i64, Vec<&str>> = HashMap::new();
    for (name, net) in nets {
        if !public(name, net) {
            continue;
        }
        for b in net
            .get("bits")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(b) = b.as_i64() {
                by_bit.entry(b).or_default().push(name.as_str());
            }
        }
    }
    // The registers: the `Q` bits of every storage cell, with the cell's `src`.
    const FLOPS: [&str; 14] = [
        "$dff",
        "$dffe",
        "$adff",
        "$adffe",
        "$sdff",
        "$sdffe",
        "$sdffce",
        "$aldff",
        "$aldffe",
        "$dffsr",
        "$dffsre",
        "$dlatch",
        "$adlatch",
        "$dlatchsr",
    ];
    let mut assigned: std::collections::BTreeMap<&str, Vec<SourceLoc>> =
        std::collections::BTreeMap::new();
    for cell in top
        .get("cells")
        .and_then(|c| c.as_object())
        .into_iter()
        .flat_map(|c| c.values())
    {
        let ty = cell.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if !FLOPS.contains(&ty) {
            continue;
        }
        let loc = src_of(cell);
        for b in cell
            .get("connections")
            .and_then(|c| c.get("Q"))
            .and_then(|q| q.as_array())
            .into_iter()
            .flatten()
        {
            let Some(b) = b.as_i64() else {
                continue;
            };
            for n in by_bit.get(&b).into_iter().flatten() {
                let e = assigned.entry(n).or_default();
                if let Some(l) = &loc
                    && !e.contains(l)
                {
                    e.push(l.clone());
                }
            }
        }
    }
    let ports = top.get("ports").and_then(|p| p.as_object());
    let direction = |name: &str| {
        ports
            .and_then(|p| p.get(name))
            .and_then(|p| p.get("direction"))
            .and_then(|d| d.as_str())
    };
    let mut out = Vec::new();
    for (name, net) in nets {
        if !public(name, net) {
            continue;
        }
        let kind = match (direction(name), assigned.contains_key(name.as_str())) {
            (Some("input"), _) => "input",
            (_, true) => "register",
            (Some("output"), false) => "output",
            _ => continue,
        };
        out.push(CellSource {
            // The name the model and every trace carry for it (mununu#1207: a register under
            // a generate loop was `g[0].r` here and `g$0.r` in the trace, so one report used
            // two names and the trace's cell found no source).
            cell: crate::adapter::btor2::parser::flat_name(name),
            kind: kind.to_string(),
            declared: src_of(net),
            assigned: assigned.remove(name.as_str()).unwrap_or_default(),
        });
    }
    out
}

/// The lift stages the primary source as `work.sv` in its temp directory, so yosys's `src`
/// attributes name that file; the report names the file the user invoked mununu on. `primary`
/// is the primary source's name as the caller gave it (a path on the CLI, `source_name` or
/// `<top>.sv` over HTTP); its basename replaces `work.sv` in every location.
pub fn name_staged_primary(sources: &mut [crate::trace::CellSource], primary: &str) {
    let file = std::path::Path::new(primary)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(primary)
        .to_string();
    for s in sources {
        for loc in s.declared.iter_mut().chain(s.assigned.iter_mut()) {
            if loc.file == "work.sv" {
                loc.file = file.clone();
            }
        }
    }
}

/// The clock domains of a flattened design, from a `write_json` snapshot taken after `flatten`
/// and before `async2sync`, on a copy cleaned by `opt_clean` (`design -save` / `-load` around it,
/// so the lifted model is untouched). The cleaning matters: right after `flatten` a sub-instance's
/// clock port is still its own wire connected to the parent's (`u_dec.clk_i` beside `clk_i`), and
/// yosys-slang routes nets through `$buf` cells; uncleaned, one clock reads as two domains
/// (OpenTitan `prim_esc_sender`, measured 2026-10-23). What the cleaning keeps matters as much:
/// the copy's named nets are marked `keep` first ([`KEEP_NAMED_NETS`]), so it holds every
/// storage cell the BTOR2 holds — also one no output port reads. Until mununu#1229 the copy
/// held the output ports' cone alone, and a domain whose storage only an assertion read was
/// not counted. A domain is a distinct (clock net, edge)
/// a storage cell fires on — the `CLK` pin of a flop (`$dff`, `$adff`, `$dffe`, `$sdff`, `$aldff`, `$dffsr`, … with `CLK_POLARITY`)
/// and every clocked port of a memory (`$mem_v2` `RD_CLK` / `WR_CLK` where the port's
/// `*_CLK_ENABLE` bit is set). A clock pin tied to a constant is a domain of its own, named
/// `1'b0` / `1'b1` (mununu#1180: it was dropped as "not a net", so flops that never tick lifted
/// with nothing said). Sorted by net, then edge.
///
/// This form has no hierarchy snapshot, so a black box of unknown type has no port directions:
/// a net on its ports is [`ClockRoot::BlackBoxPort`]. Tests only: a product caller would get
/// the classification without the stubs' declarations (what `sv cdc-lint` did before
/// mununu#1180), so the lift and the lint call [`clock_domains_with_hierarchy`].
#[cfg(test)]
pub(crate) fn clock_domains(flat_json: &str) -> Vec<ClockDomain> {
    clock_domains_with_hierarchy(flat_json, "").expect("the test's netlist is a snapshot")
}

/// The clock domains of a flattened netlist, read with the lift's hierarchy snapshot (`write_json` before `delete
/// =A:mununu_missing_module`): a deleted stub's declared port directions are read from it, so
/// the stub whose `output` the clock net is on is the driver and one that only reads the net is
/// not (mununu#1180; measured 2026-11-22 — the snapshot keeps the stub module with its ports,
/// the flattened netlist keeps the cell under the same type name, parametrised or not). An
/// empty or unreadable hierarchy snapshot leaves every direction unknown.
///
/// `Ok` with no domain is a design with no storage cell. A flattened netlist that is not one
/// ([`snapshot_modules`]) is an `Err`: it answered with no domain too until mununu#1198, so a
/// truncated snapshot read as a combinational design and the multi-clock refusal was skipped
/// with nothing said.
pub fn clock_domains_with_hierarchy(
    flat_json: &str,
    hier_json: &str,
) -> Result<Vec<ClockDomain>, SnapshotDamage> {
    let modules = snapshot_modules(flat_json)?;
    let declared = declared_port_directions(hier_json);
    // A yosys parameter is a binary string, most significant bit first.
    let param_bit = |cell: &serde_json::Value, name: &str, i: usize| -> Option<bool> {
        let bits = cell.get("parameters")?.get(name)?.as_str()?;
        let b = bits.as_bytes();
        (i < b.len()).then(|| b[b.len() - 1 - i] == b'1')
    };
    let mut count: std::collections::BTreeMap<(String, bool), usize> = Default::default();
    let mut roots: std::collections::BTreeMap<(String, bool), ClockRoot> = Default::default();
    // mununu#1324 — per input-rooted domain, the design's clock nets its cells are written on
    // when they are a copy of the input (through inverters and buffers), as `posedge clk_n`.
    let mut through: std::collections::BTreeMap<
        (String, bool),
        std::collections::BTreeSet<String>,
    > = Default::default();
    // mununu#1324 — per gate-driven domain, (clock net, edge of it the cells fire on while the
    // gate passes that clock) for every input of the gate that is a copy of a net; filtered to
    // the nets the list has a domain on once the list is known.
    let mut phases: std::collections::BTreeMap<
        (String, bool),
        std::collections::BTreeSet<(String, bool)>,
    > = Default::default();
    // mununu#1387 — per body with a storage cell: every public net name by its last component,
    // with the domain key a cell on its RISING edge would have (`None`: not a one-bit net).
    let mut named: Vec<(String, Option<(String, bool)>)> = Vec::new();
    for body in modules.values() {
        let names = net_names(body);
        let drivers = clock_drivers(body, &declared);
        let cells_before: usize = count.values().sum();
        // One storage cell (`storage`: a name to point at) fires on `bit` at `edge`.
        let mut fires_on = |bit: &serde_json::Value, edge: bool, storage: &str| {
            let net = match (bit.as_i64(), bit.as_str()) {
                (Some(id), _) => names
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("net#{id}")),
                // `"0"` / `"1"` / `"x"` / `"z"`: a constant, not a net.
                (None, Some(value)) => format!("1'b{value}"),
                (None, None) => return,
            };
            // mununu#1324 — a cell clocked by a copy of a top-level input (a chain of inverters
            // and buffers, nothing else: `ClockDrivers::root_of` ends at the input only then)
            // is keyed on the input and on the edge of the input it fires on — flipped once
            // per inverter on the way. `posedge clk_n` with `clk_n = ~clk` is `negedge clk`.
            // A cell clocked by such a copy of a DERIVED clock's output is keyed the same way,
            // on the driver's output net and on the edge of it: `posedge gn` with `gn = ~g`,
            // `g = clk & en`, is `negedge g` — with the enable high, the falling edge of `clk`,
            // never its rising one — and the merged-shape reader
            // (`MergedClockShape::of`) claims no transfer for a derived domain on its driver's
            // falling edge beside another domain, or for domains on different edges.
            //
            // SOUNDNESS: an inverter's output has an edge exactly when its input has the other
            // one, a buffer's exactly when its input has the same one, so a cell on such a copy
            // is a cell on the input's edge: the model's one step is the same step for both.
            // Holds for one inverter, two inverters, a buffered copy, a `negedge` cell on an
            // inverted copy, the copy through a module port after `flatten`, and `clk ^ 1'b1`
            // (which yosys folds into `$not`), and for an inverted gated clock (`inv_derived`:
            // `g (negedge, …, derived, written as `posedge gn`)`) and a `negedge` cell on a gate's
            // output (`neg_gate`) — pinned by
            // `x1324_a_copy_of_an_input_through_inverters_is_keyed_on_the_input_and_its_edge`
            // on the netlists the lift's script wrote, and by
            // `x1324_a_derived_clock_on_the_falling_edge_of_its_driver_claims_no_transfer` for
            // what the caveat then says: the edge is compared with the clock's own cells
            // through the gate's PHASE (`passes`, read off the one gate: `CLOCK_GATES`), so
            // `posedge g` with `g = ~clk & en` is the same case with the inverter before the
            // gate (Verilator with the gate passing, 200 random cycles: `inv_derived`,
            // `neg_gate` and `pre_inv_gate` never fail the assertion beside `posedge clk`;
            // `pre_inv_neg_q`, the same gate beside `negedge clk`, fails at t = 40 and keeps
            // the conditional caveat). It is NOT claimed for anything else: a `$xor` with a
            // signal, a `$mux` or a gate end
            // the walk as the derived root whose output the cell is keyed on, a black box or a
            // cut as their own root with the cell on its own net and edge (such a root claims no
            // transfer whatever the edge), and no edge of an input is inferred — pinned by
            // `x1324_parity_is_established_only_along_inverters_and_buffers`.
            // The same walk serves `sv cdc-lint` (`clock_bits_behind_inputs`), so the lint and
            // the lift agree on what is one clock.
            let name_of = |id: i64| {
                names
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("net#{id}"))
            };
            let (key, written_as) = match bit.as_i64().map(|id| drivers.root_of(id)) {
                Some(ClockWalk {
                    root: root @ (ClockRoot::Input | ClockRoot::Derived(_)),
                    end,
                    inverted,
                }) => {
                    let source = name_of(end);
                    let source_edge = edge != inverted;
                    let copy = (source != net || source_edge != edge)
                        .then(|| format!("{} {net}", if edge { "posedge" } else { "negedge" }));
                    // mununu#1324 — behind one `$and` / `$or` (`CLOCK_GATES`): each input that
                    // is a copy of a net, with the edge of that net this cell fires on while
                    // the gate passes it — this cell's edge on the gate's output, flipped once
                    // per inverter between the input and the net. SOUNDNESS: see `CLOCK_GATES`;
                    // the walk from an input stops where `root_of` stops, so a gate of a gate
                    // is related to the inner gate's output, never through it.
                    if matches!(&root, ClockRoot::Derived(t) if CLOCK_GATES.contains(&t.as_str())) {
                        for input in drivers.gate_inputs.get(&end).into_iter().flatten() {
                            let walk = drivers.root_of(*input);
                            if matches!(walk.root, ClockRoot::Input | ClockRoot::Derived(_)) {
                                phases
                                    .entry((source.clone(), source_edge))
                                    .or_default()
                                    .insert((name_of(walk.end), source_edge != walk.inverted));
                            }
                        }
                    }
                    ((source, source_edge), copy)
                }
                _ => ((net, edge), None),
            };
            *count.entry(key.clone()).or_default() += 1;
            if let Some(copy) = written_as {
                through.entry(key.clone()).or_default().insert(copy);
            }
            match (bit.as_i64(), bit.as_str()) {
                (Some(id), _) => {
                    roots.entry(key).or_insert_with(|| drivers.root_of(id).root);
                }
                (None, Some(value)) => {
                    // The storage cell named is the first by name, whatever the cell order.
                    let first = match roots.get(&key) {
                        Some(ClockRoot::Constant { register, .. })
                            if register.as_str() <= storage =>
                        {
                            register.clone()
                        }
                        _ => storage.to_string(),
                    };
                    roots.insert(
                        key,
                        ClockRoot::Constant {
                            value: value.to_string(),
                            register: first,
                        },
                    );
                }
                (None, None) => {}
            }
        };
        // `snapshot_modules` returned no module without its `cells`.
        let Some(cells) = body.get("cells").and_then(|c| c.as_object()) else {
            continue;
        };
        for (cell_name, cell) in cells {
            let ty = cell.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let conns = cell.get("connections");
            if ty.starts_with("$mem") {
                for (clk, en, pol) in [
                    ("RD_CLK", "RD_CLK_ENABLE", "RD_CLK_POLARITY"),
                    ("WR_CLK", "WR_CLK_ENABLE", "WR_CLK_POLARITY"),
                ] {
                    let Some(bits) = conns.and_then(|c| c.get(clk)).and_then(|b| b.as_array())
                    else {
                        continue;
                    };
                    for (i, bit) in bits.iter().enumerate() {
                        if param_bit(cell, en, i) != Some(true) {
                            continue;
                        }
                        let edge = param_bit(cell, pol, i).unwrap_or(true);
                        fires_on(bit, edge, cell_name.trim_start_matches('\\'));
                    }
                }
                continue;
            }
            let Some(bit) = conns
                .and_then(|c| c.get("CLK"))
                .and_then(|b| b.as_array())
                .and_then(|b| b.first())
            else {
                continue;
            };
            // A flop is named by the net it drives (`q`, not `$procdff$12`).
            let register = conns
                .and_then(|c| c.get("Q"))
                .and_then(|q| q.as_array())
                .and_then(|q| q.first())
                .and_then(|b| b.as_i64())
                .and_then(|id| names.get(&id))
                .map(|n| match n.rfind('[') {
                    Some(i) if n.ends_with(']') => n[..i].to_string(),
                    _ => n.clone(),
                })
                .unwrap_or_else(|| cell_name.clone());
            // A flop with no `CLK_POLARITY` is read as posedge. yosys writes the parameter
            // on every flop, so the default is reached only by a hand-made netlist.
            let edge = param_bit(cell, "CLK_POLARITY", 0).unwrap_or(true);
            fires_on(bit, edge, &register);
        }
        // A body no storage cell is in (a stub's declaration) names no net of the model.
        if count.values().sum::<usize>() > cells_before {
            named.extend(public_names_with_rising_key(body, &names, &drivers));
        }
    }
    // mununu#1324 — a phase is kept only on a net the list has a domain on: against that
    // domain's own cells the claim is checkable (`CLOCK_GATES`); against the enable, a latch
    // output or a clock no cell is on there is nothing to compare it with.
    let listed: std::collections::BTreeSet<&str> = count.keys().map(|k| k.0.as_str()).collect();
    let passes: std::collections::BTreeMap<(String, bool), Vec<String>> = phases
        .iter()
        .map(|(key, phases)| {
            (
                key.clone(),
                phases
                    .iter()
                    .filter(|(net, _)| listed.contains(net.as_str()))
                    .map(|(net, posedge)| {
                        format!("{} {net}", if *posedge { "posedge" } else { "negedge" })
                    })
                    .collect(),
            )
        })
        .collect();
    Ok(count
        .iter()
        .map(|((net, posedge), cells)| ClockDomain {
            root: roots
                .get(&(net.clone(), *posedge))
                .cloned()
                .unwrap_or(ClockRoot::Undriven),
            through: through
                .remove(&(net.clone(), *posedge))
                .map(|t| t.into_iter().collect())
                .unwrap_or_default(),
            passes: passes
                .get(&(net.clone(), *posedge))
                .cloned()
                .unwrap_or_default(),
            names: clock_names_of(net, *posedge, &named, &listed),
            net: net.clone(),
            posedge: *posedge,
            cells: *cells,
        })
        .collect())
}

/// mununu#1387 — every public net name of `body` by its last component, with the domain key a
/// storage cell on the RISING edge of that net would get from the scan: the source net and the
/// edge of it for a copy of an input or of a derived clock's output through inverters and
/// buffers, the net itself otherwise. `None` for a name that is not one bit of one net (a bus,
/// a constant). Hidden names (`$…`) are not names a user writes and are left out.
///
/// SOUNDNESS: the key is the one `fires_on` gives a cell (the same walk, `root_of`), so a name
/// resolves to a domain exactly when a cell clocked by that net would be counted in it. Pinned
/// by `x1387_every_name_of_a_clock_net_is_listed_with_its_edge`.
fn public_names_with_rising_key(
    body: &serde_json::Value,
    names: &HashMap<i64, String>,
    drivers: &ClockDrivers,
) -> Vec<(String, Option<(String, bool)>)> {
    let mut out = Vec::new();
    let Some(nets) = body.get("netnames").and_then(|n| n.as_object()) else {
        return out;
    };
    for (name, net) in nets {
        if net.get("hide_name").and_then(|h| h.as_i64()) == Some(1) {
            continue;
        }
        let name = name.trim_start_matches('\\');
        let last = name.rsplit('.').next().unwrap_or(name).to_string();
        let one_bit = net
            .get("bits")
            .and_then(|b| b.as_array())
            .filter(|b| b.len() == 1)
            .and_then(|b| b[0].as_i64());
        let key = one_bit.map(|id| {
            let name_of = |id: i64| {
                names
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("net#{id}"))
            };
            let walk = drivers.root_of(id);
            match walk.root {
                ClockRoot::Input | ClockRoot::Derived(_) => (name_of(walk.end), !walk.inverted),
                _ => (name_of(id), true),
            }
        });
        out.push((last, key));
    }
    out
}

/// mununu#1387 — the names of the domain (`net`, `posedge`) among `named`
/// ([`public_names_with_rising_key`]); `listed` is every net the scan has a domain on.
fn clock_names_of(
    net: &str,
    posedge: bool,
    named: &[(String, Option<(String, bool)>)],
    listed: &std::collections::BTreeSet<&str>,
) -> Vec<ClockName> {
    let on_a_listed_clock =
        |key: &Option<(String, bool)>| matches!(key, Some((n, _)) if listed.contains(n.as_str()));
    let mut out: Vec<ClockName> = named
        .iter()
        .filter_map(|(name, key)| match key {
            Some((n, rising_is_source_rising)) if n == net => Some(ClockName {
                name: name.clone(),
                rising: *rising_is_source_rising == posedge,
                shared: named
                    .iter()
                    .any(|(other, k)| other == name && !on_a_listed_clock(k)),
            }),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// mununu#1180 — module → (port → `input` / `output` / `inout`) for every module the hierarchy
/// snapshot declares; the clock scan looks a black box of unknown type up here. Empty for an
/// empty or unreadable snapshot: the directions are then unknown, which the scan reports as
/// such ([`ClockRoot::BlackBoxPort`]) rather than guessing.
fn declared_port_directions(hier_json: &str) -> HashMap<String, HashMap<String, String>> {
    let mut out = HashMap::new();
    let Ok(root) = serde_json::from_str::<serde_json::Value>(hier_json) else {
        return out;
    };
    let Some(modules) = root.get("modules").and_then(|m| m.as_object()) else {
        return out;
    };
    for (name, body) in modules {
        let Some(ports) = body.get("ports").and_then(|p| p.as_object()) else {
            continue;
        };
        let dirs: HashMap<String, String> = ports
            .iter()
            .filter_map(|(port, p)| {
                let d = p.get("direction").and_then(|d| d.as_str())?;
                Some((port.clone(), d.to_string()))
            })
            .collect();
        out.insert(name.trim_start_matches('\\').to_string(), dirs);
    }
    out
}

/// Roadmap B2 — who drives each bit of one flattened module, for tracing a clock to its root.
struct ClockDrivers {
    /// bit → every cell output on it: (driver cell type, the input bit it passes through for
    /// an inverter or buffer). More than one entry is a bit with several drivers (mununu#1180:
    /// a map of one driver per bit kept the last cell read, silently).
    driver: HashMap<i64, Vec<(String, Option<i64>)>>,
    /// mununu#1148 / mununu#1180 — bit → the black-box types that have it on a port that may
    /// drive it and is not known to: an `inout` port, or any port of a cell with no directions
    /// in the netlist or in the hierarchy snapshot (yosys writes none for a cell of unknown
    /// type). A bit with a real driver, or a top-level input, is never read as one.
    candidate: HashMap<i64, std::collections::BTreeSet<String>>,
    /// The module's top-level input (and `inout`) bits: a clock the design receives.
    inputs: std::collections::HashSet<i64>,
    /// mununu#1324 — output bit of a [`CLOCK_GATES`] cell → the input bits of the same index on
    /// its `A` and `B` ports (a wide gate pairs bit `i` of `Y` with bit `i` of each input, as
    /// the pass-through cells do; one bit's clock is never paired with another's).
    gate_inputs: HashMap<i64, Vec<i64>>,
}

/// Single-input cells whose output ticks exactly when their input does: an inverted or buffered
/// clock is the same clock (its edge flips, which [`clock_domains_with_hierarchy`] reads from the cell's
/// polarity, not from the net).
const CLOCK_PASS_THROUGH: &[&str] = &["$not", "$buf", "$pos", "$_NOT_", "$_BUF_"];

/// mununu#1324 — the members of [`CLOCK_PASS_THROUGH`] that invert: each one on the way from
/// a clock net to its root swaps which edge of the root the net's cells fire on. The others
/// (`$buf`, `$pos`, `$_BUF_`) keep it. Nothing else establishes a parity: a `$xor` with a
/// signal, a `$mux`, a gate end the walk as [`ClockRoot::Derived`].
const CLOCK_INVERTERS: &[&str] = &["$not", "$_NOT_"];

/// mununu#1324 — the two-input gates whose output can make an edge only at an instant one of
/// their inputs makes the same edge (`$and`: the output after an edge is at most each input
/// after it; `$or`: the output before an edge is at least each input before it). For a flop
/// clocked by such a gate's output, the walk ([`ClockDrivers::root_of`]) stops at the gate
/// (the domain is `derived`), and [`clock_domains_with_hierarchy`] then reads each INPUT of that
/// one cell through inverters and buffers: an input that is a copy of a listed clock says on
/// which edge of that clock the flop fires while the gate passes it ([`ClockDomain::passes`]).
///
/// SOUNDNESS: the claim is made for ONE cell and stops there. If an input is a copy of a
/// listed clock with the wrong parity for the edge the cells fire on, the output cannot make
/// that edge at the instant the clock makes its listed one, whatever the other inputs do at
/// that instant — one such input is enough (`clk & ~clk2` with all three listed is no
/// transfer). It does not extend through a second gate: a term of the inner gate can rise at
/// the same instant, so a gate of a gate is related only to the inner gate's output net (where
/// the walk ends), never to the clock behind it. An inverting gate (`$_NAND_`, `$_NOR_`) would
/// need the output's own inversion folded in; the lift's script emits `$and` / `$or` with a
/// `$not` (which the walk reads), so none is listed here and a flop behind one keeps the
/// conditional caveat. `$xor` with a signal, `$mux`, a divider flop: the output's edge is not an
/// input's, nothing is recorded.
const CLOCK_GATES: &[&str] = &["$and", "$or", "$_AND_", "$_OR_"];

/// mununu#1324 — where [`ClockDrivers::root_of`] ended: the root, the bit it stopped at (the
/// input's bit for [`ClockRoot::Input`]) and whether an odd number of inverters lies between the
/// clock net and that bit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClockWalk {
    pub(crate) root: ClockRoot,
    pub(crate) end: i64,
    pub(crate) inverted: bool,
}

fn clock_drivers(
    body: &serde_json::Value,
    declared: &HashMap<String, HashMap<String, String>>,
) -> ClockDrivers {
    let mut driver: HashMap<i64, Vec<(String, Option<i64>)>> = HashMap::new();
    let mut candidate: HashMap<i64, std::collections::BTreeSet<String>> = HashMap::new();
    let mut gate_inputs: HashMap<i64, Vec<i64>> = HashMap::new();
    let inputs: std::collections::HashSet<i64> = body
        .get("ports")
        .and_then(|p| p.as_object())
        .into_iter()
        .flat_map(|ports| ports.values())
        .filter(|p| {
            matches!(
                p.get("direction").and_then(|d| d.as_str()),
                Some("input") | Some("inout")
            )
        })
        .flat_map(|p| {
            p.get("bits")
                .and_then(|b| b.as_array())
                .into_iter()
                .flatten()
        })
        .filter_map(|b| b.as_i64())
        .collect();
    let Some(cells) = body.get("cells").and_then(|c| c.as_object()) else {
        return ClockDrivers {
            driver,
            candidate,
            inputs,
            gate_inputs,
        };
    };
    for cell in cells.values() {
        let ty = cell.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let Some(conns) = cell.get("connections").and_then(|c| c.as_object()) else {
            continue;
        };
        let dirs = cell.get("port_directions").and_then(|d| d.as_object());
        let input_a = conns.get("A").and_then(|a| a.as_array());
        if CLOCK_GATES.contains(&ty) {
            let input_b = conns.get("B").and_then(|b| b.as_array());
            for (i, y) in conns
                .get("Y")
                .and_then(|y| y.as_array())
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(out) = y.as_i64() else { continue };
                let same_bit = |port: Option<&Vec<serde_json::Value>>| {
                    port.and_then(|p| p.get(i)).and_then(|b| b.as_i64())
                };
                gate_inputs.insert(
                    out,
                    [same_bit(input_a), same_bit(input_b)]
                        .into_iter()
                        .flatten()
                        .collect(),
                );
            }
        }
        for (port, bits) in conns {
            // The direction of this port, from the cell itself, else — a black box of unknown
            // type (a deleted `(* mununu_missing_module *)` stub) — from the module the
            // hierarchy snapshot declared. A `$`-cell without `port_directions` (a hand-written
            // fixture) names its outputs `Y` / `Q` as the yosys cell library does.
            let direction = match dirs.and_then(|d| d.get(port)).and_then(|d| d.as_str()) {
                Some(d) => Some(d),
                None if ty.starts_with('$') => Some(if port == "Y" || port == "Q" {
                    "output"
                } else {
                    "input"
                }),
                None => declared
                    .get(ty.trim_start_matches('\\'))
                    .and_then(|ports| ports.get(port))
                    .map(String::as_str),
            };
            for (i, bit) in bits.as_array().into_iter().flatten().enumerate() {
                let Some(id) = bit.as_i64() else { continue };
                match direction {
                    Some("output") => {
                        let through = CLOCK_PASS_THROUGH
                            .contains(&ty)
                            .then(|| input_a.and_then(|a| a.get(i)).and_then(|b| b.as_i64()))
                            .flatten();
                        driver
                            .entry(id)
                            .or_default()
                            .push((ty.to_string(), through));
                    }
                    Some("input") => {}
                    // `inout`, or no direction anywhere: the port may drive the bit. Only a
                    // black box has such a port (a `$`-cell's are all known).
                    _ => {
                        candidate.entry(id).or_default().insert(ty.to_string());
                    }
                }
            }
        }
    }
    ClockDrivers {
        driver,
        candidate,
        inputs,
        gate_inputs,
    }
}

impl ClockDrivers {
    /// mununu#1148 — what drives `bit`, after any inverters and buffers: the one walk every
    /// classification comes from, so a new netlist shape fails to match here, not in a sibling.
    ///
    /// SOUNDNESS: the model has one implicit clock that ticks on every step. A `Derived` root is
    /// logic the model would ignore (refused). A `BlackBox`, `BlackBoxPort`, `MultiDriven`,
    /// `Cut` or `Undriven` root is ticked every step too: right for an independent source (a
    /// PLL), and for a cell that gates or divides its input, or a net nothing drives, neither
    /// an over- nor an under-approximation of the real design — the scan names the kind and
    /// the report says so (no transfer is claimed for the flops on it). A `Constant` clock (the
    /// scan's, not this walk's: a constant is no net) is the same decision: the model updates
    /// on every step cells that never update on a clock edge in the design.
    ///
    /// SOUNDNESS: a top-level input, or one known driver, wins over a port of unknown direction
    /// on the same bit (an `inout` of a stub, a port of a module nothing declares): the port is
    /// read as a reader — a pad on the clock is the common shape — and the driver it may be is
    /// dropped. For an input the lockstep reading is the input posture every model has; with a
    /// known driver the root is that driver's, itself refused or noted (`Derived`, `BlackBox`,
    /// `Cut`). Not measured against the missing module's real direction: a stub whose `inout`
    /// does drive a top-level clock input lifts by default as an input clock, and no report
    /// names the stub. Pinned by `x1180_an_input_wins_over_a_port_of_unknown_direction`.
    ///
    /// mununu#1324 — the walk also says where it ended and whether an odd number of inverters
    /// lies on the way: the parity is established only along a chain of [`CLOCK_PASS_THROUGH`]
    /// cells, which is the only way the walk reaches an input, so a flop on `posedge clk_n`
    /// with `clk_n = ~clk` is keyed on the falling edge of `clk` and a flop behind anything
    /// else is not keyed onto an input's edge at all.
    fn root_of(&self, bit: i64) -> ClockWalk {
        let mut at = bit;
        let mut inverted = false;
        let ended = |root: ClockRoot, end: i64, inverted: bool| ClockWalk {
            root,
            end,
            inverted,
        };
        // A pass-through chain longer than the design has cells is a combinational loop; the
        // bound keeps the walk finite and reports the loop's cell as the driver.
        for _ in 0..=self.driver.len() {
            let drivers = self.driver.get(&at).map(Vec::as_slice).unwrap_or(&[]);
            match drivers {
                [] => {
                    // SOUNDNESS: the input is tested before the candidate ports, and the
                    // single-driver arms below never read them — the precedence stated above.
                    let root = if self.inputs.contains(&at) {
                        ClockRoot::Input
                    } else if let Some(types) = self.candidate.get(&at) {
                        ClockRoot::BlackBoxPort(types.iter().cloned().collect())
                    } else {
                        ClockRoot::Undriven
                    };
                    return ended(root, at, inverted);
                }
                [(ty, Some(next))] if CLOCK_PASS_THROUGH.contains(&ty.as_str()) => {
                    inverted ^= CLOCK_INVERTERS.contains(&ty.as_str());
                    at = *next;
                }
                [(ty, _)] if ty == "$anyseq" => return ended(ClockRoot::Cut, at, inverted),
                [(ty, _)] if ty.starts_with('$') => {
                    return ended(ClockRoot::Derived(ty.clone()), at, inverted);
                }
                [(ty, _)] => return ended(ClockRoot::BlackBox(ty.clone()), at, inverted),
                // mununu#1180 — several cell outputs on one bit. Two cut black boxes on one
                // net are two `$anyseq` cells (measured): still a cut net. Anything else is
                // named with every driver, sorted, so the answer does not follow the cell
                // order of the netlist.
                many if many.iter().all(|(ty, _)| ty == "$anyseq") => {
                    return ended(ClockRoot::Cut, at, inverted);
                }
                many => {
                    let types: std::collections::BTreeSet<String> =
                        many.iter().map(|(ty, _)| ty.clone()).collect();
                    return ended(
                        ClockRoot::MultiDriven(types.into_iter().collect()),
                        at,
                        inverted,
                    );
                }
            }
        }
        let root = match self.driver.get(&at).and_then(|d| d.first()) {
            Some((ty, _)) => ClockRoot::Derived(ty.clone()),
            None => ClockRoot::Undriven,
        };
        ended(root, at, inverted)
    }
}

/// mununu#1324 — for `sv cdc-lint`: the clock bits of `body`'s storage cells that are a copy of
/// a top-level input through inverters and buffers, each mapped to the input's bit. The lint
/// treats both edges of one net as one clock, so the parity is not returned: a flop on
/// `posedge clk_n` with `clk_n = ~clk` is on `clk`'s clock, and its paths from a flop on
/// `posedge clk` are same-clock paths, not crossings. A bit the walk cannot take to an input
/// (a `$xor`, a `$mux`, a gate, a black box, a cut) is not in the map and keeps its own class.
pub(crate) fn clock_bits_behind_inputs(body: &serde_json::Value) -> HashMap<i64, i64> {
    let drivers = clock_drivers(body, &HashMap::new());
    let mut out = HashMap::new();
    let Some(cells) = body.get("cells").and_then(|c| c.as_object()) else {
        return out;
    };
    for cell in cells.values() {
        let Some(conns) = cell.get("connections") else {
            continue;
        };
        for pin in ["CLK", "RD_CLK", "WR_CLK"] {
            for bit in conns
                .get(pin)
                .and_then(|b| b.as_array())
                .into_iter()
                .flatten()
                .filter_map(|b| b.as_i64())
            {
                let walk = drivers.root_of(bit);
                if walk.root == ClockRoot::Input && walk.end != bit {
                    out.insert(bit, walk.end);
                }
            }
        }
    }
    out
}

/// Scan the pre-flatten hierarchy JSON for cells whose `type` references a
/// module with no definition in the design (instantiated, no body) and is not a
/// Yosys built-in (`$...`) cell. These dangling cell references are NOT declared
/// blackbox *modules*, so [`parse_blackbox_modules`] misses them, yet they are
/// the dominant real-world "cut FSM" cause (OpenTitan's `prim_sparse_fsm_flop`).
/// Returned sorted + deduped.
fn parse_undefined_module_cells(hier_json: &str) -> Vec<String> {
    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let Some(modules) = root.get("modules").and_then(|m| m.as_object()) else {
        return Vec::new();
    };
    let defined: std::collections::HashSet<&str> = modules.keys().map(String::as_str).collect();
    instantiated_cell_types(hier_json)
        .iter()
        .filter(|ty| !defined.contains(ty.as_str()))
        .cloned()
        .collect::<std::collections::BTreeSet<String>>()
        .into_iter()
        .collect()
}

/// Every non-built-in cell TYPE instantiated anywhere in the elaborated design (`modules[*].cells
/// [*].type`, `$…` Yosys primitives excluded).
fn instantiated_cell_types(hier_json: &str) -> std::collections::BTreeSet<String> {
    let mut types = std::collections::BTreeSet::new();
    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return types,
    };
    let Some(modules) = root.get("modules").and_then(|m| m.as_object()) else {
        return types;
    };
    for body in modules.values() {
        let Some(cells) = body.get("cells").and_then(|c| c.as_object()) else {
            continue;
        };
        for cell in cells.values() {
            if let Some(ty) = cell.get("type").and_then(|t| t.as_str())
                && !ty.starts_with('$')
            {
                types.insert(ty.to_string());
            }
        }
    }
    types
}

/// The modules the lift could not model, for `verify_auto`'s `blackboxed_modules` diagnostic:
/// the `(* blackbox *)`-marked modules that are actually INSTANTIATED under the top (mununu#724
/// — yosys marks any bodiless module blackbox, including an empty `module` that only carries
/// `@mununu_guarantee` comments and nothing instantiates; reporting it was a false soundness
/// caveat), plus the instantiated cell types with no definition at all. Sorted, deduped.
pub(crate) fn blackboxed_module_names(hier_json: &str) -> Vec<String> {
    let instantiated = instantiated_cell_types(hier_json);
    let mut names: std::collections::BTreeSet<String> = parse_blackbox_modules(hier_json)
        .into_iter()
        .map(|b| b.name)
        .filter(|name| instantiated.contains(name))
        .collect();
    names.extend(parse_undefined_module_cells(hier_json));
    names.into_iter().collect()
}

/// The module attribute that marks a stub standing in for a module the source set lacks.
/// sv-elab refuses an instantiation with no definition (2026-11-04); `read_verilog` lifted it
/// with the cell undefined, and yosys's BTOR backend made the cell's outputs anonymous inputs —
/// free, non-deliberate leaves that `violation-over-free-leaves` withholds a VIOLATED over. A
/// stub carrying this attribute (empty, with the module's ports) gets exactly that: the read keeps
/// it as a black box (`--empty-blackboxes`), the hierarchy snapshot names it in
/// `blackboxed_modules`, and the script deletes the module before the BTOR2 is written, so the
/// parent's cell is undefined again. Measured 2026-11-04: two anonymous inputs, no next-less
/// state — the old reader's shape to the byte; without the attribute the same stub is a
/// deliberate `(* blackbox *)` cut (`cutpoint -blackbox`, next-less states, verdict kept).
pub const MISSING_MODULE_ATTR: &str = "mununu_missing_module";

/// One model of the per-module lift, as returned by [`translate_sv_per_module`]: the
/// elaboration of one or more instances of a module, as the design instantiates them.
///
/// Instances of one module type whose elaborations are the same model share one output; a type
/// whose instances differ (a parameter override, a `defparam`, a type parameter, a generate
/// choice) has one output per distinct elaboration (mununu#1248).
#[derive(Debug, Clone)]
pub struct PerModuleOutput {
    /// The module type (`producer`) when every instance of the type is this one model; for a
    /// type whose instances differ, the first of [`Self::instance_modules`]
    /// (`child$top.u_a`). Also the stem of the persisted file.
    pub module_name: String,
    /// The module type the instances are instances of (`child`), whichever of the two
    /// [`Self::module_name`] is.
    pub module_type: String,
    /// The modules of the hierarchy snapshot this model is the elaboration of, sorted: one per
    /// instance, named `<type>$<instance path>` by the reader. For a design with no
    /// submodule it is the top itself.
    pub instance_modules: Vec<String>,
    /// `Some(..)` when `yopts.per_module_output_dir` was set (the BTOR2 file persists); `None`
    /// when the per-call staging directory is in use.
    pub btor2_path: Option<PathBuf>,
    pub output: AdapterOutput,
}

impl PerModuleOutput {
    /// The hierarchical paths of the instances this model is the elaboration of
    /// (`top.u_a`), in the order of [`Self::instance_modules`]. Empty for a module that is not
    /// an instance of another: a design with no submodule.
    pub fn instance_paths(&self) -> Vec<&str> {
        instance_paths_of(&self.module_type, &self.instance_modules)
    }
}

/// The instance path of each `<type>$<instance path>` module name of one module type; a name
/// that is not one (the type itself: a module that is nobody's instance) has none.
fn instance_paths_of<'a>(module_type: &str, instance_modules: &'a [String]) -> Vec<&'a str> {
    instance_modules
        .iter()
        .filter_map(|module| module.strip_prefix(module_type)?.strip_prefix('$'))
        .collect()
}

/// Translate a SystemVerilog design into one [`AdapterOutput`] per *distinct elaboration of a
/// submodule*: the reader keeps the module boundaries, each instance's module is emitted as its
/// own BTOR2 and read back through the BTOR2 adapter, and instances whose BTOR2 is the same
/// model are grouped ([`group_instance_models`]).
///
/// Strategy: two passes of yosys over ONE read of the design.
///
/// 1. **Discovery pass.** `read_slang --keep-hierarchy`, `hierarchy -check -top <top>`, `proc`
///    and `write_json`. The snapshot has one module per instance, named
///    `<type>$<instance path>`, elaborated as the design instantiates it. The pass runs even
///    when there is only one module in the design (the list is then the top alone).
/// 2. **Per-instance emission pass.** For each instance's module, the same read, then
///    `hierarchy -check -top <type>$<instance path>`, `flatten` (the instances below it), and
///    the `async2sync; chformal -lower; dffunmap; <the x reading>; write_btor` tail of the
///    single-BTOR2 path ([`READ_X_AS_FREE`], mununu#1216). mununu#1248 — the pass used to read the sources again with
///    `--top <type>`, which elaborates the type as a top of its own, at its DEFAULT parameters:
///    an instance the design overrides was lifted as another module.
///
/// The cost is one yosys run per instance, each re-reading the whole source set. Each run is
/// capped at [`PER_MODULE_YOSYS_TIMEOUT`] and fails with an error rather than hanging.
///
/// mununu#1191 — each model is one instance's module lifted as a design of its own, so its
/// clocks are scanned as the flattened lift scans a design's, and a module the flattened lift
/// would refuse as a top is refused here in the same words ([`refuse_module_clocks`],
/// [`PerModuleUse::Standalone`]). Like every entry that returns models alone, it refuses
/// [`YosysOptions::merge_clock_domains`]. A model reaches the caller's directory only once
/// every instance has lifted and passed its clock scan (the files are written after the
/// grouping, below).
pub fn translate_sv_per_module(
    content: &str,
    options: &AdapterOptions,
    yopts: &YosysOptions,
) -> Result<Vec<PerModuleOutput>, AdapterError> {
    translate_sv_per_module_impl(content, options, yopts, PerModuleUse::Standalone)
        .map(|lift| lift.outputs)
}

/// Per-module port-direction map: `module → (port → direction)`, keyed by the module names of
/// the hierarchy snapshot (under the slang reader, one `<type>$<instance path>` per instance).
pub type PortDirectionsPerModule =
    HashMap<String, HashMap<String, crate::controllability::BoundaryDirection>>;

/// What the per-module composition is given (R-MM, mununu#1249): the per-instance models, the
/// top module's netlist read as the instances' connectivity and as what feeds each instance
/// input, the port directions, and — when the top has logic of its own — the top shell, the
/// top lifted with its instances everted ([`build_top_shell_script`]).
pub struct ConnectedLift {
    /// One model per distinct elaboration, as [`translate_sv_per_module`] returns them.
    pub outputs: Vec<PerModuleOutput>,
    /// Each instance of the top with its ports resolved to the named nets of the top.
    pub connectivity: Vec<InstanceConnections>,
    /// `module → (port → direction)`, every module of the snapshot (the top included).
    pub directions: PortDirectionsPerModule,
    /// What feeds each instance input: a port of the top, another instance, or the top's own
    /// logic ([`classify_top_connections`]).
    pub top_connections: TopConnections,
    /// The top shell's model: `Some` when the top holds a cell of its own
    /// ([`TopConnections::needs_shell`]), its driven instance inputs surfaced as valuations
    /// under their everted names ([`everted_port_name`]).
    pub shell: Option<AdapterOutput>,
    /// What makes a component not input-enabled, one entry each: a model (by name) or the shell
    /// ([`TOP_SHELL_COMPONENT`]) whose BTOR2 holds a `constraint` line (an assumption), which the
    /// reader drops a step for. The composition's removal of dead product states relies on every
    /// component being input-enabled (mununu#1249). The lift's read ignores assertions, so today
    /// no model has one; the sidecar's narrowed inputs are the composition's own check.
    pub constrained: Vec<String>,
}

/// The name the top shell is composed and reported under (mununu#1249).
pub const TOP_SHELL_COMPONENT: &str = "the top module's own logic";

/// Whether a BTOR2 text holds a `constraint` line: `<nid> constraint <signal>`.
pub(crate) fn btor2_has_constraint(btor2: &str) -> bool {
    btor2
        .lines()
        .filter(|line| !line.trim_start().starts_with(';'))
        .any(|line| line.split_whitespace().nth(1) == Some("constraint"))
}

/// R-MM — Like [`translate_sv_per_module`] but additionally returns the
/// top module's instance connectivity + per-module port directions, parsed
/// from the same discovery-pass hierarchy snapshot the per-module emission
/// already produces (no extra Yosys invocation). This is the netlist input
/// the KMTS multi-module composition driver (R-MM-4d) needs to wire the
/// per-module KMTSes together: an [`InstanceConnections`] (keyed by *instance*,
/// carrying the port→net map) names the instance's module, which is one of the
/// [`PerModuleOutput::instance_modules`] of exactly one output (mununu#1248: the
/// model of THAT instance, not of its type), and a key of the directions (so each
/// connected port is classified as a reader input vs a driver output).
///
/// Unlike the plain entry, this path **surfaces net-driving combinational
/// outputs** (R-MM-4b) in every per-module lift — the driver needs those
/// output values to synthesise the `<net>_<v>` rendezvous labels. The
/// surface set is computed from the connectivity + directions (output ports
/// that drive a connected net), so single-module designs / parse misses
/// surface nothing.
///
/// mununu#1191 — the models are composed into ONE design, so the clocks of that design are
/// scanned first, as the flattened lift scans them, and refused in its words
/// ([`scan_composed_design_clocks`]); each module as lifted is then scanned too
/// ([`refuse_module_clocks`], [`PerModuleUse::Composed`]). It also lifts the top shell (mununu#1249): the top's own
/// logic, which the instances' composition alone would leave out, scanned like a module of the
/// composed design.
pub fn translate_sv_per_module_with_connectivity(
    content: &str,
    options: &AdapterOptions,
    yopts: &YosysOptions,
) -> Result<ConnectedLift, AdapterError> {
    let lift = translate_sv_per_module_impl(content, options, yopts, PerModuleUse::Composed)?;
    let connectivity = parse_instance_connections(&lift.hier_body, yopts.top.as_deref());
    let directions = parse_port_directions_per_module(&lift.hier_body, yopts.top.as_deref());
    Ok(ConnectedLift {
        outputs: lift.outputs,
        connectivity,
        directions,
        top_connections: lift.top_connections,
        shell: lift.shell,
        constrained: lift.constrained,
    })
}

/// What [`translate_sv_per_module_impl`] produces: the models, the discovery snapshot they were
/// enumerated from, and the top's own part of the design when the caller composes.
struct PerModuleLift {
    outputs: Vec<PerModuleOutput>,
    hier_body: String,
    top_connections: TopConnections,
    shell: Option<AdapterOutput>,
    /// [`ConnectedLift::constrained`].
    constrained: Vec<String>,
}

/// R-MM-4d — Output ports that drive a connected net: a port `P` of an instance's
/// module `M` such that `direction(M, P) == Output` and `P` appears in the
/// instance's `port_to_net`. These are surfaced as per-state
/// valuations (R-MM-4b) so the driver can synthesise their rendezvous
/// labels.
fn net_driving_output_ports(
    connectivity: &[InstanceConnections],
    directions: &PortDirectionsPerModule,
) -> Vec<String> {
    use crate::controllability::BoundaryDirection;
    let mut out: std::collections::HashSet<String> = std::collections::HashSet::new();
    for inst in connectivity {
        let Some(dirs) = directions.get(&inst.module_type) else {
            continue;
        };
        for port in inst.port_to_net.keys() {
            if matches!(dirs.get(port), Some(BoundaryDirection::Output)) {
                out.insert(port.clone());
            }
        }
    }
    out.into_iter().collect()
}

/// Shared body for [`translate_sv_per_module`] +
/// [`translate_sv_per_module_with_connectivity`]: runs the two-pass Yosys
/// flow and returns the per-module outputs alongside the raw discovery-pass
/// hierarchy JSON (so the connectivity wrapper can parse it without a
/// second Yosys run). Under [`PerModuleUse::Composed`], net-driving output
/// ports (computed from the connectivity + directions in the same hier.json)
/// are surfaced as per-state valuations in every per-module lift.
fn translate_sv_per_module_impl(
    content: &str,
    options: &AdapterOptions,
    yopts: &YosysOptions,
    usage: PerModuleUse,
) -> Result<PerModuleLift, AdapterError> {
    // mununu#1181 / mununu#1191 — both entries return models and nothing about the lift.
    refuse_merge_without_domains(yopts)?;
    // mununu#1217 — no script of this lift has a cut pass: a cut point here was dropped unsaid.
    if !yopts.cutpoint_signals.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: crate::adapter::owner::mununu_limitation(
                &format!(
                    "adapter/yosys: the per-module lift cuts no net, and {} cut point(s) were \
                     given ({})",
                    yopts.cutpoint_signals.len(),
                    yopts.cutpoint_signals.join(", ")
                ),
                Some(usage.flattened_instead()),
            ),
            location: None,
        });
    }
    let yosys = locate_yosys()?;
    let plugin = slang_plugin_arg();
    let tmp = TempDir::new("mununu-yosys-per-module")?;
    let primary = tmp.path().join("work.sv");
    // A2 — strip yosys/slang-rejected net-type qualifiers on port headers
    // (`input tri0 x`) so the design parses; sound (a port net type is invisible
    // to isolated single-module verification). No-op on sources without them.
    write_file(&primary, &strip_port_net_types(content))?;
    // mununu#1326 — the techmap the scripts' x reading names ([`READ_X_AS_FREE`]).
    write_file(&tmp.path().join(STAGED_SHIFTX_TECHMAP), SHIFTX_X_TECHMAP)?;

    // mununu#1138 — the scripts name the staged files relative to the staging directory,
    // which yosys runs inside of (see `plan_lift`).
    let mut sources = vec![PathBuf::from("work.sv")];
    for (name, src) in &yopts.additional_sources {
        let p = crate::adapter::staged_path(tmp.path(), name)?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        write_file(&p, &strip_port_net_types(src))?;
        sources.push(
            p.strip_prefix(tmp.path())
                .map(Path::to_path_buf)
                .unwrap_or(p),
        );
    }

    // Pass 1 — discovery. Use `hierarchy -auto-top` when the caller did
    // not provide one (matches the legacy build_script).
    let hier_json_path = tmp.path().join(STAGED_HIER_JSON);
    let discovery_script = build_discovery_script(
        &sources,
        yopts.top.as_deref(),
        Path::new(STAGED_HIER_JSON),
        &yopts.params,
    );
    run_yosys(
        &yosys,
        &discovery_script,
        PER_MODULE_YOSYS_TIMEOUT,
        usage,
        plugin.as_deref(),
        &hier_json_path.with_file_name("yosys-discovery.log"),
        tmp.path(),
    )?;

    let hier_body = std::fs::read_to_string(&hier_json_path).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: per-module discovery pass succeeded but hierarchy snapshot {} is unreadable ({e})",
            hier_json_path.display()
        ),
        location: None,
    })?;
    // mununu#1318 — the per-module lift reads the plugin's snapshot before any instance is
    // lifted: a register split on a partial write is refused here, by name.
    refuse_partial_writes_split_by_the_plugin(&partial_writes_split_by_the_plugin(&hier_body))?;
    // mununu#1198 — a snapshot that is not a netlist is reported as that. Left to the readers
    // below it would be "no non-blackbox modules", which blames the design for what the
    // snapshot lacks.
    let snapshot = match snapshot_modules(&hier_body) {
        Ok(modules) => modules,
        Err(damage) => {
            return Err(AdapterError {
                kind: AdapterErrorKind::ParseError,
                message: crate::adapter::owner::mununu_defect(&format!(
                    "adapter/yosys: the per-module discovery pass succeeded but its hierarchy \
                     snapshot {} cannot be used ({damage})",
                    hier_json_path.display()
                )),
                location: None,
            });
        }
    };
    // The top every instance path starts at: the caller's, or the one the reader marked.
    let top_name: Option<String> = yopts
        .top
        .clone()
        .or_else(|| marked_top(&snapshot).map(str::to_string));
    // mununu#1215 — the per-module lift writes one model per instance and has no report: a
    // design with a module that has no body is refused here, by the module's name, before any
    // instance is lifted. The whole snapshot is read, so a bodiless module directly under
    // the top (left out of the models with nothing said) and one below a lifted instance
    // (the second pass died in yosys on the cell, with the script as the message) are both
    // refused.
    refuse_cut_modules_unreported(
        "the per-module lift",
        &cut_module_types(&hier_body, top_name.as_deref()),
    )?;
    // mununu#1248 — the snapshot is read as the reader wrote it: one module per instance.
    let instance_modules = enumerate_submodules(&hier_body, yopts.top.as_deref());
    if instance_modules.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: "adapter/yosys: per-module emission found no non-blackbox modules in the hierarchy snapshot".into(),
            location: None,
        });
    }

    // Per-module port directions: parse the discovery snapshot once;
    // every instance's module has its directions in the same JSON document.
    let directions_per_module = parse_port_directions_per_module(&hier_body, yopts.top.as_deref());

    // R-MM-4d — when surfacing for composition, compute the net-driving
    // output ports from the connectivity + directions (same hier.json) so
    // each per-module lift surfaces them (R-MM-4b) for the driver's
    // rendezvous-label synthesis.
    let surface_outputs: Vec<String> = if usage == PerModuleUse::Composed {
        let connectivity = parse_instance_connections(&hier_body, yopts.top.as_deref());
        net_driving_output_ports(&connectivity, &directions_per_module)
    } else {
        Vec::new()
    };

    // mununu#1191 — the models are composed into one design: scan that design's clocks before
    // any instance is lifted, so a design the flattened lift refuses is refused here first, in
    // the flattened lift's words.
    if usage == PerModuleUse::Composed {
        scan_composed_design_clocks(&yosys, plugin.as_deref(), &sources, yopts, tmp.path())?;
    }

    // mununu#1249 — the top module's own logic, as one more component of the composition: what
    // feeds each instance input is read from the same snapshot, and when the top holds a cell of
    // its own, the top is lifted with its instances everted — after the composed design's scan
    // (the shell's clocks are among that design's) and before the instances: a top whose logic
    // the composition cannot carry is refused before any instance is lifted.
    let top_connections = classify_top_connections(&hier_body, top_name.as_deref());
    let mut constrained: Vec<String> = Vec::new();
    let shell = if usage == PerModuleUse::Composed {
        lift_top_shell(
            &yosys,
            plugin.as_deref(),
            tmp.path(),
            &sources,
            top_name.as_deref(),
            yopts,
            options,
            &directions_per_module,
            &top_connections,
            &mut constrained,
        )?
    } else {
        None
    };

    // Pass 2 — per-instance emission. yosys writes each instance's BTOR2 under a neutral name
    // inside the staging directory it runs in (mununu#1138); the name a model is kept under is
    // only known once the instances are grouped.
    let mut staged: Vec<(String, String)> = Vec::with_capacity(instance_modules.len());
    for (index, instance_module) in instance_modules.iter().enumerate() {
        // The name comes from yosys's hierarchy of the user's design and reaches
        // `hierarchy -top` unquoted (the same gate as `validate_lift_inputs`).
        if !is_valid_instance_module_name(instance_module) {
            return Err(refuse_lift_input(
                "a module of the design's hierarchy",
                instance_module,
                "a module name and its instance path (letters, digits, `_`, `$`, `.`, `[`, `]`, \
                 `-`, not starting with a digit)",
                "rename the module, the instance or the generate block — an escaped identifier \
                 cannot be named in the per-module lift script today (a mununu limitation)",
            ));
        }
        let staged_btor = staged_instance_file(index, "btor2");
        let script = build_per_instance_script(
            &sources,
            yopts.top.as_deref(),
            instance_module,
            Path::new(&staged_btor),
            &yopts.params,
        );
        run_yosys(
            &yosys,
            &script,
            PER_MODULE_YOSYS_TIMEOUT,
            usage,
            plugin.as_deref(),
            &tmp.path().join(staged_instance_file(index, "yosys.log")),
            tmp.path(),
        )?;

        // mununu#1191 — the instance's clocks, read from the snapshots its script wrote, before
        // its model is read: the BTOR2 has ONE implicit clock, whoever lifted it.
        let (_hier, _flat, clock_domains) = scan_lifted_clocks(
            &tmp.path().join(staged_instance_file(index, "hier.json")),
            &tmp.path().join(staged_instance_file(index, "clocks.json")),
        )?;
        // Named for the user as the module type and the instance path (`child`, `top.u_c`); a
        // snapshot with no marked top has only the module's own name.
        let (module_type, instance_path) = match top_name.as_deref() {
            Some(top) => {
                let ty = slang_module_type(instance_module, top);
                let path = instance_paths_of(ty, std::slice::from_ref(instance_module))
                    .first()
                    .copied()
                    .unwrap_or(instance_module.as_str());
                (ty, path)
            }
            None => (instance_module.as_str(), instance_module.as_str()),
        };
        refuse_module_clocks(module_type, instance_path, &clock_domains, yopts, usage)?;

        let btor_path = tmp.path().join(&staged_btor);
        let btor = std::fs::read_to_string(&btor_path).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys: per-module pass for '{instance_module}' produced no BTOR2 at {} ({e})",
                btor_path.display()
            ),
            location: None,
        })?;
        // mununu#1326 — the same pass the flattened lift runs, on this instance's model, before
        // it is persisted or read.
        let memory_dump = read_memory_dump(&btor_path)?;
        let (btor, _dead, _memories) = lift_model_passes_from(
            &btor,
            &memory_dump,
            &format!("the per-module lift of {instance_module}"),
        );
        staged.push((instance_module.clone(), btor));
    }

    // Choose output directory for the persisted BTOR2 files. mununu#1138 — a caller's directory
    // is made absolute first (a relative `--output-dir build/`, or the CLI's default — the
    // source's parent, empty for a bare file name — resolves against mununu's working
    // directory, not the staging directory yosys ran in).
    let out_dir = match &yopts.per_module_output_dir {
        Some(dir) => {
            let abs = per_module_output_dir(dir)?;
            std::fs::create_dir_all(&abs).map_err(io_err)?;
            Some(abs)
        }
        None => None,
    };

    // One model per distinct elaboration; each goes through the BTOR2 adapter once.
    let mut outputs = Vec::new();
    for group in group_instance_models(&staged, top_name.as_deref()) {
        let first = group.members[0];
        let (first_module, btor) = &staged[first];
        let module_name = group.name;
        if btor2_has_constraint(btor) {
            constrained.push(format!("`{module_name}` (a `constraint` line)"));
        }

        // A persisted model is written under its final name, with the yosys log of the run
        // that produced it beside it (`<name>.yosys.log`).
        let btor2_path = match &out_dir {
            Some(dir) => {
                let path = dir.join(format!("{module_name}.btor2"));
                write_file(&path, btor)?;
                std::fs::copy(
                    tmp.path().join(staged_instance_file(first, "yosys.log")),
                    dir.join(format!("{module_name}.yosys.log")),
                )
                .map_err(io_err)?;
                Some(path)
            }
            None => None,
        };

        // Per-module port-direction context (Document B task B1 — same
        // mechanism as `translate_sv`, scoped to the module's boundary). The members of a
        // group are the same BTOR2, so they have the same ports.
        let mut btor_options = match directions_per_module.get(first_module) {
            Some(directions) if !directions.is_empty() => crate::adapter::AdapterOptions {
                port_directions: directions.clone(),
                ..options.clone()
            },
            _ => options.clone(),
        };
        // R-MM-4d — surface net-driving outputs for composition (each
        // module's lift picks up only its own from the design-wide union).
        if !surface_outputs.is_empty() {
            btor_options.surface_output_ports = surface_outputs.clone();
        }

        let mut out =
            super::btor2::Btor2Adapter::translate(btor, &btor_options).map_err(|mut e| {
                e.message = format!(
                    "adapter/yosys: per-module BTOR2 reader failed for '{module_name}': {}",
                    e.message
                );
                e
            })?;
        out.source_info = SourceInfo {
            format: SourceFormat::SystemVerilog,
            ..out.source_info
        };

        outputs.push(PerModuleOutput {
            module_name,
            module_type: group.module_type,
            instance_modules: group.members.iter().map(|&i| staged[i].0.clone()).collect(),
            btor2_path,
            output: out,
        });
    }
    outputs.sort_by(|a, b| a.module_name.cmp(&b.module_name));

    Ok(PerModuleLift {
        outputs,
        hier_body,
        top_connections,
        shell,
        constrained,
    })
}

/// How the per-module lift's models are used by the entry that asked for them. It decides what
/// the clock scan of one module refuses ([`refuse_module_clocks`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PerModuleUse {
    /// [`translate_sv_per_module`]: each model is returned as a design of its own.
    Standalone,
    /// [`translate_sv_per_module_with_connectivity`]: the models are composed along the top's
    /// connectivity, and the clocks of the design they are composed into are scanned once,
    /// before any module is lifted ([`scan_composed_design_clocks`]).
    Composed,
}

impl PerModuleUse {
    /// mununu#1251 — what a message of the per-module lift says to do instead, in the names of
    /// the surface that asked for the lift: the CLI verb `sv emit-btor2-per-module`
    /// ([`Self::Standalone`]) has no option that changes the lift, so it names the verbs that
    /// lift flattened; a `verify` project source with `multi_module = true` ([`Self::Composed`])
    /// has the option itself. Neither names the other's, or anything that is not on a surface.
    pub(crate) fn flattened_instead(self) -> &'static str {
        match self {
            PerModuleUse::Standalone => {
                "`sv verify-auto` and `sv lint` lift the same design flattened, as one module"
            }
            PerModuleUse::Composed => {
                "`multi_module = false` on the source lifts the design flattened, as one module"
            }
        }
    }
}

/// The two snapshots of [`scan_composed_design_clocks`], relative to the staging directory. The
/// `-` keeps them apart from every module's files.
const DESIGN_SCAN_HIER_JSON: &str = "design-scan.hier.json";
const DESIGN_SCAN_CLOCKS_JSON: &str = "design-scan.clocks.json";

/// mununu#1191 — the clock scan of the design the per-module models are composed into: one
/// yosys run of the flattened lift's script up to its clock snapshot
/// ([`build_clock_scan_script`]; no BTOR2 is written), then the flattened lift's reader and its
/// refusal, word for word ([`MergeOptIn::NotOffered`]: the surface that composes modules has no
/// opt-in to merge domains). The read is the discovery pass's read without `--keep-hierarchy`;
/// no cut points, because the per-module lift takes none.
fn scan_composed_design_clocks(
    yosys: &Path,
    plugin: Option<&str>,
    sources: &[PathBuf],
    yopts: &YosysOptions,
    staging: &Path,
) -> Result<(), AdapterError> {
    let script = build_clock_scan_script(
        &[read_slang_cmd(
            sources,
            yopts.top.as_deref(),
            &yopts.params,
            &[],
        )],
        "",
        yopts.top.as_deref(),
        Path::new(DESIGN_SCAN_HIER_JSON),
        Path::new(DESIGN_SCAN_CLOCKS_JSON),
        &[],
    );
    run_yosys(
        yosys,
        &script,
        PER_MODULE_YOSYS_TIMEOUT,
        // Only the composed use scans the design's clocks and lifts the top shell.
        PerModuleUse::Composed,
        plugin,
        &staging.join("design-scan.yosys.log"),
        staging,
    )?;
    let (_hier, _flat, clock_domains) = scan_lifted_clocks(
        &staging.join(DESIGN_SCAN_HIER_JSON),
        &staging.join(DESIGN_SCAN_CLOCKS_JSON),
    )?;
    refuse_merged_clock_domains(&clock_domains, yopts, MergeOptIn::NotOffered)
}

/// mununu#1191 — the clock refusal of ONE instance's module of the per-module lift, from the
/// domains of the module as it was lifted (a design of its own, elaborated as the design
/// instantiates it, mununu#1248). The words are the flattened lift's
/// ([`refuse_merged_clock_domains`]) with the module named ([`module_clock_refusal`]).
///
/// SOUNDNESS: under [`PerModuleUse::Standalone`] the model returned IS the module as a design
/// of its own, so everything the flattened lift refuses of a top is refused: two domains, a
/// derived clock, a free-source root. Under [`PerModuleUse::Composed`] a module whose every
/// domain is rooted at one of its own inputs passes, however many such domains it has: whether
/// two clock ports are two clocks is decided by the design that instantiates the module (the
/// parent may tie both to one clock), and [`scan_composed_design_clocks`] has already refused
/// the design if they are. A root that is NOT an input of the module (derived, constant,
/// undriven, cut, a black box, several drivers) is refused in both uses: the model would tick
/// a clock on every step that the lifted netlist gates, divides or never runs. Since
/// mununu#1248 the instance is lifted as the design elaborates it, so under
/// [`PerModuleUse::Composed`] such a root is one the design scan has already refused; the
/// refusal here is the same answer, named for the instance.
fn refuse_module_clocks(
    module: &str,
    instance: &str,
    domains: &[ClockDomain],
    yopts: &YosysOptions,
    usage: PerModuleUse,
) -> Result<(), AdapterError> {
    let every_root_is_an_input = domains.iter().all(|d| matches!(d.root, ClockRoot::Input));
    if usage == PerModuleUse::Composed && every_root_is_an_input {
        return Ok(());
    }
    refuse_merged_clock_domains(domains, yopts, MergeOptIn::NotOffered).map_err(|mut e| {
        e.message = module_clock_refusal(module, instance, usage, &e.message);
        e
    })
}

/// What [`module_clock_refusal`] says after the flattened lift's words when the module is one
/// of a composed design: why the module was refused although the design's clocks were accepted,
/// whose limit that is, and the fix that exists on the surface that composes modules
/// (`verify project`: the source option `multi_module`).
const COMPOSED_MODULE_REMEDY: &str = "The per-module lift lifts each instance's module on its \
    own, and a clock it cannot follow from the module's own ports is refused there (a mununu \
    limitation). `multi_module = false` on the source lifts the flattened design instead.";

/// The flattened lift's clock refusal (`flattened`, as [`refuse_merged_clock_domains`] words
/// it), re-addressed to one instance's module of the per-module lift: the module type and the
/// instance path (`top.u_c`; mununu#1248, two instances of one type can be two models) are
/// named first, and a composed use says after it what to do there ([`COMPOSED_MODULE_REMEDY`]).
fn module_clock_refusal(
    module: &str,
    instance: &str,
    usage: PerModuleUse,
    flattened: &str,
) -> String {
    let rest = flattened
        .strip_prefix("adapter/yosys: ")
        .unwrap_or(flattened);
    match usage {
        PerModuleUse::Standalone => format!(
            "adapter/yosys: module `{module}` (instance `{instance}`), lifted as a design of its \
             own: {rest}"
        ),
        PerModuleUse::Composed => format!(
            "adapter/yosys: module `{module}` (instance `{instance}`), lifted on its own as the \
             design instantiates it: {rest} {COMPOSED_MODULE_REMEDY}"
        ),
    }
}

/// The name of an instance's file inside the staging directory (`instance-3.btor2`): neutral,
/// because the name a model is kept under depends on the grouping.
fn staged_instance_file(index: usize, extension: &str) -> String {
    format!("instance-{index}.{extension}")
}

/// mununu#1191 — the two snapshots of one instance's clock scan, named after its staged model
/// (`instance-3.btor2` → `instance-3.hier.json`, `instance-3.clocks.json`): the names the
/// script writes and the names [`translate_sv_per_module_impl`] reads back.
fn staged_snapshot_names(btor_out: &Path) -> (PathBuf, PathBuf) {
    (
        btor_out.with_extension("hier.json"),
        btor_out.with_extension("clocks.json"),
    )
}

/// The instance modules that are one model, and the name the model is kept under.
#[derive(Debug, PartialEq, Eq)]
struct InstanceModelGroup {
    name: String,
    /// The module type of the members ([`slang_module_type`]).
    module_type: String,
    /// Indices into the list that was grouped, ascending.
    members: Vec<usize>,
}

/// mununu#1248 — group the per-instance BTOR2 texts (`(instance module, BTOR2)`, in the sorted
/// order of [`enumerate_submodules`]) into distinct models. Two instances are one model when
/// they are instances of one module type and their BTOR2 is the same text once the comment
/// lines are dropped (yosys names the module only in the header comment; measured 2026-11-24
/// on yosys 0.68+120: two instances with equal parameters give identical text otherwise).
///
/// A type whose instances are all one model keeps the type as its name, so a design that
/// instantiates every module uniformly has the names it had. A type whose instances differ has
/// one group per elaboration, named after the group's first instance module. No two models
/// share a name: a type read out of an instance module's name has no `.` and an instance
/// module's name has one ([`slang_module_type`]); a name used whole is a module's own, and
/// module names are distinct. With no `top` (a snapshot with no marked top) every module is its
/// own type.
///
/// A text that differs for a reason that is not a difference of the model only makes one group
/// more; each group is still the elaboration of its own members.
fn group_instance_models(
    staged: &[(String, String)],
    top: Option<&str>,
) -> Vec<InstanceModelGroup> {
    let model_text = |btor: &str| -> Vec<String> {
        btor.lines()
            .filter(|line| !line.starts_with(';'))
            .map(str::to_string)
            .collect()
    };
    // (type, text) → members, in order of first appearance.
    let mut groups: Vec<(&str, Vec<String>, Vec<usize>)> = Vec::new();
    for (index, (instance_module, btor)) in staged.iter().enumerate() {
        let ty = top.map_or(instance_module.as_str(), |top| {
            slang_module_type(instance_module, top)
        });
        let text = model_text(btor);
        match groups
            .iter_mut()
            .find(|(group_ty, group_text, _)| *group_ty == ty && *group_text == text)
        {
            Some((_, _, members)) => members.push(index),
            None => groups.push((ty, text, vec![index])),
        }
    }
    let groups_of_type = |ty: &str| -> usize {
        groups
            .iter()
            .filter(|(group_ty, ..)| *group_ty == ty)
            .count()
    };
    groups
        .iter()
        .map(|(ty, _, members)| InstanceModelGroup {
            name: if groups_of_type(ty) == 1 {
                (*ty).to_string()
            } else {
                staged[members[0]].0.clone()
            },
            module_type: (*ty).to_string(),
            members: members.clone(),
        })
        .collect()
}

/// Build the `chparam -set <name> <value> <module>` passes for the requested
/// parameter overrides, to run immediately BEFORE `hierarchy` (so overrides size
/// the design before elaboration). Each `(lhs, value)` is a bare `NAME` (→ the
/// `top` module) or a scoped `MODULE.NAME` (→ that module). Integer values pass
/// through; anything else is emitted as a quoted string literal. Returns the
/// passes joined with `; ` plus a trailing `; ` (so it prefixes the hierarchy
/// pass), or "" when there are no params.
///
/// A bare `NAME` with no `top` (auto-top) emits `chparam -set NAME VALUE` with no
/// module selection — yosys applies it to whichever module carries the parameter,
/// and ERRORS ("Can't find object for defparam") if none does. That error
/// propagates out of the lift (never a silent drop). Naming a `MODULE.NAME` or
/// passing `--top` makes the target explicit. The dev-only oracle's mechanism (`test_support`).
#[cfg(feature = "test_support")]
fn build_chparam_passes(params: &[(String, String)], top: Option<&str>) -> String {
    if params.is_empty() {
        return String::new();
    }
    let passes: Vec<String> = params
        .iter()
        .map(|(lhs, value)| {
            let (module, name) = match lhs.split_once('.') {
                Some((m, n)) => (Some(m), n),
                None => (top, lhs.as_str()),
            };
            // Integer values pass through; anything else is a quoted string literal.
            let val = if value.parse::<i64>().is_ok() {
                value.clone()
            } else {
                format!("\"{}\"", value.replace('"', "\\\""))
            };
            match module {
                Some(m) => format!("chparam -set {name} {val} {m}"),
                None => format!("chparam -set {name} {val}"),
            }
        })
        .collect();
    format!("{}; ", passes.join("; "))
}

/// The one read both passes of the per-module lift start from. mununu#981 — `read_slang`
/// flattens the elaborated design into the top by default; `--keep-hierarchy` keeps one module
/// per instance, named `<type>$<instance path>`, each elaborated as the design instantiates it.
/// mununu#1248 — the request's parameter overrides (`-G`) apply here, to the design's top, in
/// both passes: the emission pass no longer reads the sources again with each module as a top
/// of its own.
fn keep_hierarchy_read(
    sources: &[PathBuf],
    top: Option<&str>,
    params: &[(String, String)],
) -> String {
    format!(
        "{} --keep-hierarchy",
        read_slang_cmd(sources, top, params, &[])
    )
}

/// Yosys discovery-pass script: read sources, set up hierarchy,
/// elaborate processes, dump hierarchy snapshot. Stops before
/// `flatten` / `async2sync` because the per-instance emission pass
/// repeats those steps with a different top.
fn build_discovery_script(
    sources: &[PathBuf],
    top: Option<&str>,
    hier_json_out: &Path,
    params: &[(String, String)],
) -> String {
    let read = keep_hierarchy_read(sources, top, params);
    let hier = match top {
        Some(t) => format!("hierarchy -check -top {t}"),
        None => "hierarchy -check -auto-top".to_string(),
    };
    format!(
        "{read}; {hier}; proc; write_json {}",
        yosys_path_arg(hier_json_out)
    )
}

/// Per-instance emission script: the read of the discovery pass, then the same chain as
/// `build_script` with the instance's module (`<type>$<instance path>`, or the top of a design
/// with no submodule) as the top — the module as the design elaborates it for that instance.
///
/// `flatten` runs first, within the instance's scope: BTOR2 has no notion of sub-module
/// references, so the instances below it are inlined, and a per-signal reset-value override
/// (`setattr … w:<name>`) then selects a nested signal under its flattened name (`u_l.q`), as it
/// did when the reader flattened the module itself. (Measured 2026-11-24, yosys 0.68+120:
/// flatten before `proc` and after it give the same BTOR2 on a two-level design.)
///
/// The "no flatten" rule of the KMTS-pipeline frontend applies at the
/// *discovery* boundary (so the enumeration sees real module
/// boundaries) and at *cross-submodule composition* (driven by the
/// top-level netlist, not by Yosys).
///
/// mununu#1191 — the script also writes the two snapshots the clock scan reads, as
/// [`build_script`] does: the module's hierarchy after `proc` and its flattened, cleaned
/// netlist ([`clock_snapshot_passes`]), both under the staged file's name with `.hier.json`
/// and `.clocks.json` in place of `.btor2`, relative to yosys's working directory, the staging
/// directory ([`staged_snapshot_names`]).
#[allow(clippy::too_many_arguments)]
fn build_per_instance_script(
    sources: &[PathBuf],
    top: Option<&str>,
    instance_module: &str,
    btor_out: &Path,
    params: &[(String, String)],
) -> String {
    let read = keep_hierarchy_read(sources, top, params);
    let (hier_json, clocks_json) = staged_snapshot_names(btor_out);
    format!(
        // `memory_collect` normalizes memory read/write accesses into `$mem` cells
        // (fixing an internal yosys assert on some fifo styles when a raw `$mem`
        // reaches `write_btor`) while KEEPING the memory as a BTOR2 array — the
        // bit-blaster resolves array sorts, so this stays scalable (no map-to-flops
        // explosion). Unlike `memory`/`memory -nomap`, it runs NO internal `opt_clean`,
        // so it does not drop dead registers (which would change memory-free lifts).
        // No-op when the design has no memories.
        "{read}; hierarchy -check -top {instance_module}; flatten; proc; {DEAD_MUX_BRANCHES}; write_json {}; memory_collect; {}; async2sync; chformal -lower; dffunmap; {READ_X_AS_FREE}; {}; write_btor {}",
        yosys_path_arg(&hier_json),
        clock_snapshot_passes(&clocks_json),
        memory_dump_command(btor_out),
        yosys_path_arg(btor_out)
    )
}

/// mununu#1249 — the separator between an instance name and a port name in the names the top
/// shell gives its instances' ports (`u_b__d`): what yosys's `expose -evert -sep` is given, and
/// the separator the composition already uses for an instance's signals (`<instance>__<signal>`).
const SHELL_PORT_SEPARATOR: &str = "__";

/// The name the top shell gives a port of one of its instances (`u_b__d`): the everted port in
/// the shell's BTOR2, and the name of the net the shell and the instance meet on in the
/// composition when the top's own logic feeds the port.
pub fn everted_port_name(instance: &str, port: &str) -> String {
    format!("{instance}{SHELL_PORT_SEPARATOR}{port}")
}

/// The staged file of the top shell's lift (`instance-shell.btor2`), beside the instances'.
fn staged_shell_file(extension: &str) -> String {
    format!("instance-shell.{extension}")
}

/// mununu#1249 — the top shell's script: the read of the discovery pass, the top as the design
/// elaborates it, and `expose -evert`, which turns every instance's output ports into inputs of
/// the top, its input ports into outputs of the top, both named `<instance>__<port>`, and
/// removes the instance. What remains is the top's own logic — its cells, registers and
/// constants — between the ports of the top and the ports of its instances; the rest of the
/// chain is the per-instance one. (Measured 2026-12-09, yosys 0.68+120: the everted ports are
/// named with the separator, the top's own registers stay states, and the top's own nets are
/// outputs under their names.)
fn build_top_shell_script(
    sources: &[PathBuf],
    top: &str,
    btor_out: &Path,
    params: &[(String, String)],
) -> String {
    let read = keep_hierarchy_read(sources, Some(top), params);
    // The clock snapshots (mununu#1191) are taken of the shell as it is lifted, after the
    // eversion: the design's clocks were scanned before this script runs, and the shell's are
    // read back like an instance's.
    let (hier_json, clocks_json) = staged_snapshot_names(btor_out);
    format!(
        "{read}; hierarchy -check -top {top}; proc; {DEAD_MUX_BRANCHES}; expose -evert -sep {SHELL_PORT_SEPARATOR} {top}; opt_clean; write_json {}; memory_collect; {}; async2sync; chformal -lower; dffunmap; {READ_X_AS_FREE}; {}; write_btor {}",
        yosys_path_arg(&hier_json),
        clock_snapshot_passes(&clocks_json),
        memory_dump_command(btor_out),
        yosys_path_arg(btor_out)
    )
}

/// mununu#1249 — lift the top shell: the top module's own logic, as one component of the
/// composition. `None` when the top holds only instances and the wires between them (nothing of
/// its own to model). A top whose own logic feeds more instance inputs than one component can
/// carry ([`COMB_SPLIT_CAP`]: each driven input is a surfaced output, and each one doubles the
/// component's states) is refused before yosys runs, naming the inputs and the flattened lift.
/// The shell's clocks are read back and refused as an instance's of the composed design are
/// (mununu#1191, [`refuse_module_clocks`]): the design's own scan ran first, and a clock the
/// shell cannot follow from its ports — every instance output is one of them after the eversion
/// — is a clock the design's scan already judged.
#[allow(clippy::too_many_arguments)]
fn lift_top_shell(
    yosys: &Path,
    plugin: Option<&str>,
    staging: &Path,
    sources: &[PathBuf],
    top: Option<&str>,
    yopts: &YosysOptions,
    options: &AdapterOptions,
    directions: &PortDirectionsPerModule,
    connections: &TopConnections,
    constrained: &mut Vec<String>,
) -> Result<Option<AdapterOutput>, AdapterError> {
    use super::btor2::bit_blast::COMB_SPLIT_CAP;
    if !connections.needs_shell() {
        return Ok(None);
    }
    let Some(top) = top else {
        return Err(AdapterError {
            kind: AdapterErrorKind::IrConsistencyError,
            message: crate::adapter::owner::mununu_defect(
                "adapter/yosys: the top module has logic of its own to compose, and the hierarchy \
                 snapshot marks no top module to lift it from",
            ),
            location: None,
        });
    };
    let driven = connections.driven_everted_ports();
    if driven.len() > COMB_SPLIT_CAP {
        let fed: Vec<String> = connections
            .driven_by_top
            .iter()
            .map(|(instance, port)| format!("{instance}.{port}"))
            .collect();
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: crate::adapter::owner::technique_limit(
                &format!(
                    "adapter/yosys: the per-module composition cannot carry the top module's own \
                     logic here: it feeds {} instance inputs ({}) and the top's component holds \
                     at most {COMB_SPLIT_CAP}, each one doubling its states",
                    fed.len(),
                    fed.join(", ")
                ),
                "`multi_module = false` on the source lifts the design flattened, as one module, \
                 which has no such limit",
            ),
            location: None,
        });
    }
    let staged_btor = staged_shell_file("btor2");
    let script = build_top_shell_script(sources, top, Path::new(&staged_btor), &yopts.params);
    run_yosys(
        yosys,
        &script,
        PER_MODULE_YOSYS_TIMEOUT,
        // Only the composed use scans the design's clocks and lifts the top shell.
        PerModuleUse::Composed,
        plugin,
        &staging.join(staged_shell_file("yosys.log")),
        staging,
    )?;
    let (_hier, _flat, clock_domains) = scan_lifted_clocks(
        &staging.join(staged_shell_file("hier.json")),
        &staging.join(staged_shell_file("clocks.json")),
    )?;
    refuse_module_clocks(top, top, &clock_domains, yopts, PerModuleUse::Composed)?;
    let btor_path = staging.join(&staged_btor);
    let btor = std::fs::read_to_string(&btor_path).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: the top shell pass for '{top}' produced no BTOR2 at {} ({e})",
            btor_path.display()
        ),
        location: None,
    })?;
    // mununu#1326 — the same pass the flattened and the per-instance lifts run, on the top's own
    // model, before the reader takes it: a composition whose top holds a dead free cell would
    // have carried it as input combinations of the shell's bit-blasted model.
    let memory_dump = read_memory_dump(&btor_path)?;
    let (btor, _dead, _memories) =
        lift_model_passes_from(&btor, &memory_dump, &format!("the top shell of {top}"));
    if btor2_has_constraint(&btor) {
        constrained.push(format!("`{TOP_SHELL_COMPONENT}` (a `constraint` line)"));
    }
    let btor_options = AdapterOptions {
        surface_output_ports: driven,
        port_directions: directions.get(top).cloned().unwrap_or_default(),
        ..options.clone()
    };
    let mut out =
        super::btor2::Btor2Adapter::translate(&btor, &btor_options).map_err(|mut e| {
            e.message = format!(
                "adapter/yosys: the BTOR2 reader failed on the top shell of '{top}': {}",
                e.message
            );
            e
        })?;
    out.source_info = SourceInfo {
        format: SourceFormat::SystemVerilog,
        ..out.source_info
    };
    Ok(Some(out))
}

/// The prefix of the name the lift gives each state that stands for an `x` constant of the
/// design ([`READ_X_AS_FREE`]). A net of the design with such a name would be counted as one;
/// yosys numbers past a name already taken, so the model is the same either way.
pub(crate) const X_STATE_PREFIX: &str = "mununu_x_";

/// mununu#1216 — how the lift reads an `x` constant left in the design after `proc` (an
/// assigned `'x`, a `default: … = 'x` branch, a reset value of `'x`): as ANY value, a fresh one
/// at every step. `setundef -anyseq` puts an `$anyseq` cell in its place, which `write_btor`
/// writes as a `state` with no `next` and no `init`; every engine reads that as a free value at
/// each step (`parser::nextless_states_as_inputs`, `parser::nextless_states_free`).
///
/// SOUNDNESS: the language leaves the value open, and a synthesis tool may pick a different one
/// at each use, so "any value at every step" is every run of every implementation: an
/// OVER-approximation of the one that is built. `setundef -zero`, the reading until #1216, was
/// one implementation among them with nothing said: a property that fails for another value was
/// reported as holding. There is no option for a narrower reading; a design that means a value
/// assigns it, and an environment that pins one says so with an `assume`.
///
/// Every script that writes BTOR2 runs [`DEAD_MUX_BRANCHES`] RIGHT AFTER `proc` (mununu#1303),
/// never here: the undefs `proc` leaves in dead branches of its mux trees must go before this
/// reading makes free cells of them, and the pass run after `dffunmap` left a partially written
/// 16-bit register and its fully written neighbour undriven (measured 2026-12-10: 3 states → 1,
/// yosys "No driver for signal \\b_q"), which this reading then turned into free inputs — a
/// register discovered no more, a fully written register flagged as a partial write, a minted
/// cone with a free input in it. Right after `proc` the same designs keep every register, and
/// the hierarchy and clock snapshots written after it see the same non-mux cells, ports,
/// instances and flip-flop clocks (measured on `producer_consumer_top` and on a gated-clock
/// design).
///
/// The cells already free before the pass (a `--cutpoint`, a black box's outputs) are marked
/// first, so the `rename` names only the ones the pass adds: [`X_STATE_PREFIX`] and a number.
/// The names are how the report counts them (`lift_decisions::x_constants`): they are in the
/// BTOR2 itself, so a lift read from the cache says the same.
///
/// mununu#1326 / mununu#1344 — a dynamic part-select that can run past its vector (`vec[idx*8
/// +: 8]` on a 104-bit `vec` with a 4-bit `idx`) is a `$shiftx` cell on both front ends
/// (yosys-slang and `read_verilog`; a packed-ARRAY element read, `mem[idx]` on `logic
/// [12:0][7:0] mem`, is a `$bmux` tree under yosys-slang, whose out-of-range leaves are `x`
/// constants already). The language says the bits past the end are `x`; `write_btor` writes a
/// `$shiftx` as a shift with ZERO fill, so until this pass every verb read them as 0 — one
/// implementation among them with nothing said (the class of #1216 again, on a cell instead of
/// a constant). The pass runs [`SHIFTX_X_TECHMAP`] on every `$shiftx`: the cell becomes
/// `(shift(A, B) & shift(ones, B)) | ({Y_WIDTH{1'bx}} & ~shift(ones, B))` — the exact per-bit
/// range mask, the in-range bits as before, the out-of-range bits an `x` constant that `setundef
/// -anyseq` then reads as one free cell per cell, named like every other. Every `$shiftx` is
/// read this way, the one yosys-slang lowers a part-select WRITE with included — the written
/// word placed at `idx*8` in a vector-wide value (A_WIDTH < Y_WIDTH), whose out-of-range bits
/// the `$bwmux` beside it masks with the shifted window: its free cell is dead, and the
/// unobservable-cell pass removes it on every lift that writes a model (the flattened lift,
/// each per-instance lift, the top shell of a composition), one proof over all states per
/// cell. Until mununu#1344 the reading left such a placement as a plain zero-filling `$shift`
/// when a `$bwmux`'s `B` alone read it — exact only under the premise that the `$bwmux`'s `S`
/// is the placement's own window, which the select could not check: a `$bwmux` whose `S` is a
/// free input, or a second `$bwmux` on `B` with its own `S`, read the bits past the end as 0
/// with nothing said (hand RTLIL; yosys-slang gives `S` the window on every write shape
/// measured). The premise bought one proof per write, measured at ≤136 ms each — 32 placements
/// of 104 bits on one design, all proven dead, 4,351 ms for the whole pass (2026-12-16,
/// `mununu-sva`, `remove_unobservable` as shipped) — so it is gone. A placement the pass cannot
/// prove dead (a lift with more free cells than `MUNUNU_DEAD_CELL_CAP`, 1,024 by default, a
/// proof past its rlimit, a cone the check cannot encode) keeps its free cell, counted in
/// `x-read-as-free`, the stop named in the `x-not-observable` note: an over-approximation,
/// said (pinned on a lifted placement by
/// `x1344_a_placement_the_pass_does_not_prove_dead_keeps_its_cell_and_the_note_names_the_stop`). A select that CANNOT run past its vector (`vec[idx*8 +: 8]` on 128
/// bits with a 4-bit `idx`) gets the same cell — its index is a 32- or 33-bit signed value on
/// both front ends, so no width test tells it apart — and the pass removes that cell too.
/// `read_verilog` lowers the write with `$shift` cells and has nothing to read; a part-select
/// WIDER than its vector is refused by slang (`-Wrange-width-oob`) and read past the end as `x`
/// by the oracle. Measured 2026-12-15/16 in `mununu-sva` (yosys 0.71+230, slang 12.1.0): the
/// aligned, misaligned (`vec[idx +: 4]` over 13 bits), signed-index and in-range shapes each
/// give exactly one free cell of the read's width on both front ends and, under yosys-slang,
/// one more of the vector's width for the write placement, which the pass removes; a write with
/// no dynamic read that one cell, removed; a same-width read wired to a `$bwmux`'s `B` (an
/// RTLIL fixture) the same one cell as without the `$bwmux`; a widening placement, alone or
/// shared with any reader, one cell at the yosys level; the packed-array read the one it had; a
/// single-bit `vec[idx]` one 1-bit cell on both front ends (the write is a `$demux`); a
/// descending `vec[idx*8+7 -: 8]` and a non-zero-based `logic [111:8] vec` one cell on the
/// oracle and two more under yosys-slang — the placement, and the `x` constant slang pads the
/// vector's missing low bits with (`{ vec, 7'x }` for the descending select, `{ vec, 8'x }` for
/// the non-zero-based vector) — both removed as unobservable; register counts unchanged;
/// csrng's full lift gains one free cell (its one narrowing `$shiftx`, 448 → 32 bits) and one
/// dead placement cell the pass removes, edn none.
///
/// SOUNDNESS: the same direction as the `x` reading — every run of every implementation is in
/// the model (over-approximation), no cell exact under a premise — for the cases of
/// `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend` and of
/// `x1326_the_x_reading_leaves_no_shiftx_and_reads_every_cell_as_a_read`; a dead placement
/// cell leaves the model only by a proof (`remove_unobservable`), and a cell the proof does not
/// reach stays, counted.
const READ_X_AS_FREE: &str = "techmap -map mununu_shiftx_x.v t:$shiftx; setattr -set \
     mununu_free_before_x 1 t:$anyseq; setundef -anyseq; rename -enumerate -pattern mununu_x_% \
     t:$anyseq a:mununu_free_before_x %d";

/// mununu#1326 — the staged name of [`SHIFTX_X_TECHMAP`], which [`READ_X_AS_FREE`] names
/// relative to the staging directory yosys runs inside of; every staging that runs a script
/// with the reading writes it ([`plan_lift`], the per-module lift).
pub(crate) const STAGED_SHIFTX_TECHMAP: &str = "mununu_shiftx_x.v";

/// mununu#1326 — the techmap of a `$shiftx` cell that [`READ_X_AS_FREE`] runs once, over every
/// `$shiftx`: the data as a zero-filling `$shift`, the range mask as the same shift of all ones,
/// and an `x` constant on every bit the mask leaves out. A plain `techmap` of the cell gives one
/// `x` per shift stage (415 free cells on the fixture); `+/shiftx2mux.v` is not shipped by the
/// pinned yosys. Until mununu#1344 a first run with `SHIFTX_WRITE_PLACEMENT` defined turned a
/// widening write placement into a plain `$shift` — exact under a premise the select could not
/// check; the dead cell the x fill makes of it is the unobservable-cell pass's to remove.
const SHIFTX_X_TECHMAP: &str = r#"(* techmap_celltype = "$shiftx" *)
module _mununu_shiftx_x (A, B, Y);
  parameter A_SIGNED = 0;
  parameter B_SIGNED = 0;
  parameter A_WIDTH = 1;
  parameter B_WIDTH = 1;
  parameter Y_WIDTH = 1;
  input [A_WIDTH-1:0] A;
  input [B_WIDTH-1:0] B;
  output [Y_WIDTH-1:0] Y;
  wire [Y_WIDTH-1:0] data, mask;
  \$shift #(.A_SIGNED(0), .B_SIGNED(B_SIGNED), .A_WIDTH(A_WIDTH), .B_WIDTH(B_WIDTH), .Y_WIDTH(Y_WIDTH)) d (.A(A), .B(B), .Y(data));
  \$shift #(.A_SIGNED(0), .B_SIGNED(B_SIGNED), .A_WIDTH(A_WIDTH), .B_WIDTH(B_WIDTH), .Y_WIDTH(Y_WIDTH)) m (.A({A_WIDTH{1'b1}}), .B(B), .Y(mask));
  assign Y = (data & mask) | ({Y_WIDTH{1'bx}} & ~mask);
endmodule
"#;

/// Spawn Yosys with the given script. Captures stdout/stderr — and the `error` lines of the
/// full log kept at `log` (`-l`; `-q` keeps sv-elab's diagnostics off the console) — into the
/// `AdapterError` message on failure.
fn run_yosys(
    yosys: &Path,
    script: &str,
    timeout: Duration,
    usage: PerModuleUse,
    plugin: Option<&str>,
    log: &Path,
    cwd: &Path,
) -> Result<(), AdapterError> {
    let mut command = Command::new(yosys);
    // mununu#1138 — inside the staging directory, so the script names its files relatively.
    command.current_dir(cwd);
    if let Some(p) = plugin {
        command.arg("-m").arg(p);
    }
    command.arg("-l").arg(log).arg("-q").arg("-p").arg(script);
    let outcome = crate::adapter::run_with_timeout(&mut command, None, timeout).map_err(|e| {
        AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!("adapter/yosys: failed to spawn yosys: {e}"),
            location: None,
        }
    })?;
    yosys_run_outcome_to_result(outcome, script, timeout, usage, &yosys_log_errors(log))
}

/// Map a [`crate::adapter::run_with_timeout`] outcome to a result: `None`
/// (timed out ⇒ killed) becomes an actionable scope error rather than a hang;
/// a non-zero exit surfaces yosys's own stderr. Split out so the error paths are
/// unit-testable without spawning a slow subprocess.
/// mununu#504 — map a bounded lift-subprocess outcome, splitting the TIMEOUT case out from the
/// normal one. Pure (`Option<(ExitStatus, String, String)>` in, `Result` out) so the timeout path
/// is unit-testable without spawning anything — the same shape as
/// [`yosys_run_outcome_to_result`], for the same reason.
fn lift_timeout_outcome(
    outcome: Option<(std::process::ExitStatus, String, String)>,
    tool: &str,
) -> Result<(std::process::ExitStatus, String, String), AdapterError> {
    outcome.ok_or_else(|| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: `{tool}` exceeded the lift timeout and was killed. The lift runs \
             before any property is attempted, so this would otherwise hang with no output at \
             all. Raise or disable the cap with {}=<ms> (0 disables), or reduce the design \
             (fewer sources, or a narrower top: `--top` on the `sv` verbs, the source's `top` \
             key in a `mununu verify` config).",
            crate::adapter::LIFT_TIMEOUT_ENV
        ),
        location: None,
    })
}

/// What slang says when a design reads a signal of an instance by its path
/// (`seen <= u_c.busy;`) and the read keeps module boundaries (`--keep-hierarchy`, the
/// per-module lift's discovery pass). Measured 2026-12-09 in `mununu-sva`.
const KEPT_BOUNDARY_REFERENCE: &str = "hierarchical reference across preserved module boundary";

/// mununu#1311 — where the tool's output reports [`KEPT_BOUNDARY_REFERENCE`]: the
/// `file:line:column` slang puts before each such error, each once, in the order reported (the
/// same error is in the tool's stderr and in its log). A line with no place before the error
/// counts as one with the place unknown.
fn kept_boundary_references(tool_output: &str) -> Vec<String> {
    let mut places: Vec<String> = Vec::new();
    for line in tool_output.lines() {
        let Some(at) = line.find(KEPT_BOUNDARY_REFERENCE) else {
            continue;
        };
        let place = line[..at]
            .trim()
            .trim_end_matches("error:")
            .trim()
            .trim_end_matches(':')
            .to_string();
        let place = if place.is_empty() {
            "a place the tool did not give".to_string()
        } else {
            place
        };
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places
}

/// mununu#1311 — the refusal of a design with a hierarchical reference across a module
/// boundary, on the per-module lift: whose limit it is, where the references are (the staged
/// primary is `work.sv`), and the fix of the surface that asked.
fn kept_boundary_refusal(places: &[String], usage: PerModuleUse) -> String {
    crate::adapter::owner::technique_limit(
        &format!(
            "adapter/yosys: the per-module lift keeps every module boundary, and the design \
             reads a signal of an instance by its hierarchical path across one ({}; `work.sv` \
             is the first source): each module is lifted on its own, so the read has nothing \
             to connect to",
            places.join(", ")
        ),
        usage.flattened_instead(),
    )
}

fn yosys_run_outcome_to_result(
    outcome: Option<(std::process::ExitStatus, String, String)>,
    script: &str,
    timeout: Duration,
    usage: PerModuleUse,
    log_errors: &str,
) -> Result<(), AdapterError> {
    // Timed out — killed. The per-module lift is built for small designs; a large one can run
    // past the limit. mununu#1251 — the limit is a constant, and the message says so; what
    // to do instead is in the names of the surface that asked ([`PerModuleUse::flattened_instead`]).
    let Some((status, stdout, stderr)) = outcome else {
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: crate::adapter::owner::mununu_limitation(
                &format!(
                    "adapter/yosys: one yosys run of the per-module lift took longer than {} s \
                     and was stopped. The limit is fixed: no flag, source option or variable \
                     moves it. The per-module lift runs yosys once per module instance and is \
                     built for small multi-module designs",
                    timeout.as_secs()
                ),
                Some(usage.flattened_instead()),
            ),
            location: None,
        });
    };
    if !status.success() {
        // mununu#1311 — slang's refusal of a reference across a module boundary the lift keeps
        // is a limit of this lift, said in its words with what to do instead; slang's own
        // lines named no fix and no owner.
        let places = kept_boundary_references(&format!("{stderr}\n{log_errors}"));
        if !places.is_empty() {
            return Err(AdapterError {
                kind: AdapterErrorKind::UnsupportedConstruct,
                message: kept_boundary_refusal(&places, usage),
                location: None,
            });
        }
        if let Some(message) = unread_construct_refusal(&stdout, &stderr) {
            return Err(AdapterError {
                kind: AdapterErrorKind::UnsupportedConstruct,
                message,
                location: None,
            });
        }
        let hint = read_slang_hint(&format!("{stderr}\n{log_errors}"));
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys: yosys exited with status {status}{hint} (script: {script})\nstdout:\n{stdout}\nstderr:\n{stderr}{log_errors}"
            ),
            location: None,
        });
    }
    Ok(())
}

/// The module type of a `read_slang --keep-hierarchy` module name: yosys-slang names each
/// instance's module `<type>$<instance path>` (`producer$producer_consumer_top.u_producer`),
/// and an instance path starts at the top. The type is what stands before `$<top>.`, so that a
/// `$` in the type's own name, or in the top's, stays where it is (measured 2026-11-24 on yosys
/// 0.68+120: an instance of `child$v2` under `top` is the module `child$v2$top.u_c`). A name
/// that is not of that form, or one yosys itself mangled (`$paramod…`, a leading `$`), is
/// returned as is.
fn slang_module_type<'a>(name: &'a str, top: &str) -> &'a str {
    if name.starts_with('$') {
        return name;
    }
    // A module type has no `.`, so the text up to the first one is `<type>$<top>`.
    let ty = name
        .split_once('.')
        .and_then(|(head, _)| head.strip_suffix(top))
        .and_then(|head| head.strip_suffix('$'));
    match ty {
        Some(ty) if !ty.is_empty() => ty,
        _ => name,
    }
}

/// The module of a hierarchy snapshot that yosys marked `(* top *)`.
fn marked_top(modules: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    modules.iter().find_map(|(name, body)| {
        body.get("attributes")
            .and_then(|a| a.get("top"))
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.ends_with('1'))
            .then_some(name.as_str())
    })
}

/// mununu#1551 — the top module of a lift's flattened netlist: what `hierarchy -auto-top` chose
/// when the caller named none.
pub fn lifted_top(flat_netlist_json: &str) -> Option<String> {
    let root: serde_json::Value = serde_json::from_str(flat_netlist_json).ok()?;
    marked_top(root.get("modules")?.as_object()?).map(str::to_string)
}

/// Enumerate submodule names from a Yosys `write_json` hierarchy
/// snapshot. Returns module names in deterministic (sorted) order,
/// excluding the top module and any module flagged `(* blackbox *)`
/// (blackbox bodies are not extractable to BTOR2). On a
/// `read_slang --keep-hierarchy` snapshot the names are one per INSTANCE
/// (`<type>$<instance path>`, at every depth of the hierarchy).
///
/// When `explicit_top` is provided, it is excluded from the result.
/// When `explicit_top` is `None`, the function attempts to discover
/// the top via the `(* top *)` attribute and excludes it. If no top
/// is identifiable, every non-blackbox module is returned (the caller
/// can decide what to do).
pub fn enumerate_submodules(hier_json: &str, explicit_top: Option<&str>) -> Vec<String> {
    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let modules = match root.get("modules").and_then(|m| m.as_object()) {
        Some(m) => m,
        None => return Vec::new(),
    };

    // Determine which name to exclude as the top.
    let top_name = explicit_top
        .map(str::to_string)
        .or_else(|| marked_top(modules).map(str::to_string));

    let mut out: Vec<String> = modules
        .iter()
        .filter(|(name, body)| {
            if Some(name.as_str()) == top_name.as_deref() {
                return false;
            }
            let is_bb = body
                .get("attributes")
                .and_then(|a| a.get("blackbox"))
                .map(|v| v.as_str().is_some_and(|s| s.ends_with('1')))
                .unwrap_or(false);
            if is_bb {
                return false;
            }
            // Yosys mangles parameterised module instances as
            // `$paramod$<hash>\<original_name>`. These represent a
            // specific parameter elaboration of a generic module and
            // cannot be re-elaborated as `hierarchy -top` from the
            // original source — the parameter context is lost outside
            // the instantiating scope. Skip them; the parent wrapper's
            // BTOR2 already contains the elaborated logic (Yosys's
            // `write_btor` inlines parameterised cells because BTOR2
            // has no notion of sub-module references).
            !name.starts_with("$paramod")
        })
        .map(|(name, _)| name.clone())
        .collect();
    out.sort();

    // If there are no non-top non-blackbox modules, fall back to
    // emitting just the top — designs with a single module (the
    // typical hand-written fixture) still produce one BTOR2 file.
    if out.is_empty()
        && let Some(top) = top_name
        && modules.contains_key(&top)
    {
        out.push(top);
    }

    out
}

/// Parse port directions for *every* module in the hierarchy snapshot.
/// Used by [`translate_sv_per_module`] to pass each submodule's
/// boundary direction map into the BTOR2 adapter (Document B task B1
/// extension to multi-module).
fn parse_port_directions_per_module(
    hier_json: &str,
    _explicit_top: Option<&str>,
) -> HashMap<String, HashMap<String, crate::controllability::BoundaryDirection>> {
    use crate::controllability::BoundaryDirection;

    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return HashMap::new(),
    };
    let modules = match root.get("modules").and_then(|m| m.as_object()) {
        Some(m) => m,
        None => return HashMap::new(),
    };

    let mut all = HashMap::new();
    for (module_name, body) in modules {
        let port_map = match body.get("ports").and_then(|p| p.as_object()) {
            Some(p) => p,
            None => continue,
        };
        let mut per_module = HashMap::new();
        for (name, info) in port_map {
            let direction_str = info
                .get("direction")
                .and_then(|d| d.as_str())
                .unwrap_or("input");
            let direction = match direction_str {
                "input" => BoundaryDirection::Input,
                "output" => BoundaryDirection::Output,
                "inout" => BoundaryDirection::Inout,
                _ => BoundaryDirection::Internal,
            };
            per_module.insert(name.clone(), direction);
        }
        all.insert(module_name.clone(), per_module);
    }
    all
}

/// R-MM — Connectivity of one submodule instance inside the top module,
/// with each port resolved to the connected net NAME.
///
/// The KMTS multi-module composition driver (R-MM-4) uses this to rename
/// each instance's per-module port labels to the *parent net* names, so
/// two instances sharing a net rendezvous under
/// [`crate::composition::compose`] (whose synchronisation is name-equality
/// on label payloads). Example from `producer_consumer_top`: the producer
/// drives net `valid`, the buffer reads it as port `push`; both resolve to
/// net `valid` here, so after relabelling they synchronise on `valid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceConnections {
    /// Cell instance name in the parent (e.g. `u_producer`).
    pub instance: String,
    /// The module the instance instantiates, as the hierarchy snapshot names it. Under the
    /// slang reader that is the instance's OWN module, `<type>$<instance path>`
    /// (`producer$producer_consumer_top.u_producer`) — the elaboration of this instance, which
    /// is what the composition looks up (mununu#1248); a snapshot with plain names gives the
    /// type (`producer`). A cell of the top that is not an instance (a logic cell) is listed
    /// too, with its cell type.
    pub module_type: String,
    /// Port name on the instance → connected net name in the parent. Only
    /// ports whose bit-vector resolves to a *named* net appear here;
    /// constant-tied or sub-ranged ports are omitted (they do not
    /// participate in net-name rendezvous).
    pub port_to_net: std::collections::BTreeMap<String, String>,
}

/// R-MM — Parses the top module's instance connectivity from a Yosys
/// hierarchy JSON snapshot (the `write_json` artifact captured *before*
/// `flatten` in the per-module discovery pass), resolving every instance
/// port to the connected net NAME via the top module's `netnames` table.
///
/// The top is `explicit_top` when given, else the module flagged
/// `attributes.top`. Returns an empty Vec on parse failure / missing top
/// — best-effort, mirroring [`enumerate_submodules`].
pub fn parse_instance_connections(
    hier_json: &str,
    explicit_top: Option<&str>,
) -> Vec<InstanceConnections> {
    use std::collections::BTreeMap;

    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let modules = match root.get("modules").and_then(|m| m.as_object()) {
        Some(m) => m,
        None => return Vec::new(),
    };

    // Resolve the top (explicit, else attributes.top ends with '1').
    let auto_top: Option<String> = modules.iter().find_map(|(name, body)| {
        let is_top = body
            .get("attributes")
            .and_then(|a| a.get("top"))
            .map(|v| v.as_str().is_some_and(|s| s.ends_with('1')))
            .unwrap_or(false);
        if is_top { Some(name.clone()) } else { None }
    });
    let top_name = match explicit_top.map(str::to_string).or(auto_top) {
        Some(t) => t,
        None => return Vec::new(),
    };
    let top = match modules.get(&top_name).and_then(|m| m.as_object()) {
        Some(t) => t,
        None => return Vec::new(),
    };

    // Net-bits → net-name reverse map from the top's `netnames` table.
    let mut bits_to_net: HashMap<Vec<String>, String> = HashMap::new();
    if let Some(netnames) = top.get("netnames").and_then(|n| n.as_object()) {
        for (net_name, info) in netnames {
            if let Some(bits) = info.get("bits").and_then(|b| b.as_array()) {
                let key = normalize_net_bits(bits);
                if !key.is_empty() {
                    // First writer wins (deterministic under preserve_order)
                    // when a net carries multiple alias names.
                    bits_to_net.entry(key).or_insert_with(|| net_name.clone());
                }
            }
        }
    }

    // Walk each instance's port connections; resolve bits → net name.
    let cells = match top.get("cells").and_then(|c| c.as_object()) {
        Some(c) => c,
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    for (instance, body) in cells {
        let module_type = body
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        // mununu#1249 — an instance is a cell whose type is a module of the snapshot; the top's
        // own cells (`$and`, `$dff`, `$scopeinfo`) are its logic, which the top shell models,
        // not instances without a model.
        if !modules.contains_key(&module_type) {
            continue;
        }
        let mut port_to_net: BTreeMap<String, String> = BTreeMap::new();
        if let Some(conns) = body.get("connections").and_then(|c| c.as_object()) {
            for (port, bits_val) in conns {
                if let Some(bits) = bits_val.as_array()
                    && let Some(net) = bits_to_net.get(&normalize_net_bits(bits))
                {
                    port_to_net.insert(port.clone(), net.clone());
                }
            }
        }
        out.push(InstanceConnections {
            instance: instance.clone(),
            module_type,
            port_to_net,
        });
    }
    out.sort_by(|a, b| a.instance.cmp(&b.instance));
    out
}

/// Normalises a Yosys JSON bit array — elements are net-id integers or
/// constant strings (`"0"`/`"1"`/`"x"`/`"z"`) — to a canonical
/// `Vec<String>` usable as a net-identity map key. The same normalisation
/// is applied to `netnames` bits and cell-connection bits so they compare
/// equal.
fn normalize_net_bits(bits: &[serde_json::Value]) -> Vec<String> {
    bits.iter()
        .map(|b| {
            if let Some(n) = b.as_i64() {
                n.to_string()
            } else if let Some(s) = b.as_str() {
                s.to_string()
            } else {
                b.to_string()
            }
        })
        .collect()
}

/// mununu#1249 — what feeds each input port of each instance of the top, read from the top's
/// netlist in the hierarchy snapshot. The composition composes the instances; an instance input
/// fed by anything other than a port of the top or another instance's output — a cell of the
/// top, a register of the top, a constant, a slice or a concatenation — is fed by the top's own
/// logic, which the top shell drives ([`build_top_shell_script`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TopConnections {
    /// `(port, net)`: the top's input ports and the net name the connectivity resolves each to
    /// (the port's own name unless the net has an alias the table lists first).
    pub top_inputs: Vec<(String, String)>,
    /// `(instance, port, net)`: an output port of an instance and the named net it drives.
    pub instance_outputs: Vec<(String, String, String)>,
    /// `(instance, port, net)`: the instance reads an input port of the top directly.
    pub from_top_input: Vec<(String, String, String)>,
    /// `(instance, port, net)`: the instance reads another instance's output directly.
    pub from_instance_output: Vec<(String, String, String)>,
    /// `(instance, port)`: the top's own logic feeds the port; the shell drives it on the net
    /// [`everted_port_name`] names.
    pub driven_by_top: Vec<(String, String)>,
    /// Whether the top has a cell that is not an instance of a module of the snapshot: a gate,
    /// a register, a memory of its own.
    pub top_has_cells: bool,
}

impl TopConnections {
    /// Whether the composition needs the top shell: the top feeds an instance input from logic
    /// of its own, or holds a cell of its own that a property may name.
    ///
    /// SOUNDNESS: nothing is left out either way. Without a shell the top is instances and
    /// wires, and every wire is a net two instances (or an instance and a port of the top) meet
    /// on in the composition; with one, every cell of the top is in the shell, and the everted
    /// ports the shell does not drive are copies of ports the instances read directly.
    pub fn needs_shell(&self) -> bool {
        !self.driven_by_top.is_empty() || self.top_has_cells
    }

    /// The everted output ports the shell drives, in the order of [`Self::driven_by_top`].
    pub fn driven_everted_ports(&self) -> Vec<String> {
        self.driven_by_top
            .iter()
            .map(|(instance, port)| everted_port_name(instance, port))
            .collect()
    }
}

/// The top module of a snapshot: `explicit_top`, else the module whose `attributes.top` is set.
fn top_module_of<'a>(
    modules: &'a serde_json::Map<String, serde_json::Value>,
    explicit_top: Option<&str>,
) -> Option<(String, &'a serde_json::Map<String, serde_json::Value>)> {
    let auto_top: Option<String> = modules.iter().find_map(|(name, body)| {
        let is_top = body
            .get("attributes")
            .and_then(|a| a.get("top"))
            .map(|v| v.as_str().is_some_and(|s| s.ends_with('1')))
            .unwrap_or(false);
        if is_top { Some(name.clone()) } else { None }
    });
    let name = explicit_top.map(str::to_string).or(auto_top)?;
    let body = modules.get(&name)?.as_object()?;
    Some((name, body))
}

/// Net-bits → net-name, from a module's `netnames` table. First writer wins (deterministic
/// under `preserve_order`) when a net carries several alias names.
fn named_net_bits(
    module: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<Vec<String>, String> {
    let mut bits_to_net: HashMap<Vec<String>, String> = HashMap::new();
    if let Some(netnames) = module.get("netnames").and_then(|n| n.as_object()) {
        for (net_name, info) in netnames {
            if let Some(bits) = info.get("bits").and_then(|b| b.as_array()) {
                let key = normalize_net_bits(bits);
                if !key.is_empty() {
                    bits_to_net.entry(key).or_insert_with(|| net_name.clone());
                }
            }
        }
    }
    bits_to_net
}

/// mununu#1249 — read what feeds each instance input of the top from the hierarchy snapshot
/// (the `write_json` of the discovery pass, before `flatten`). Best-effort on a snapshot that is
/// not one, like [`parse_instance_connections`]: an empty result, which the shell reads as
/// nothing to lift.
///
/// An instance is a cell whose type is a module of the snapshot; every other cell is the top's
/// own (`$scopeinfo`, a bookkeeping cell of the reader, excepted). A port's direction is the
/// cell's own `port_directions` entry, else the module's port declaration, else input. An
/// instance input whose bits are those of an input port of the top reads that port; one whose
/// bits are those of another instance's output reads that instance; everything else — a cell's
/// output, a constant (`"0"`, `"1"`, `"x"`), a slice or concatenation of nets — is the top's own
/// logic, and the shell drives it. Inout ports count as inputs, as the composition reads them.
pub fn classify_top_connections(hier_json: &str, explicit_top: Option<&str>) -> TopConnections {
    let mut out = TopConnections::default();
    let Ok(root) = serde_json::from_str::<serde_json::Value>(hier_json) else {
        return out;
    };
    let Some(modules) = root.get("modules").and_then(|m| m.as_object()) else {
        return out;
    };
    let Some((_, top)) = top_module_of(modules, explicit_top) else {
        return out;
    };
    let bits_to_net = named_net_bits(top);

    let mut top_input_bits: HashMap<Vec<String>, String> = HashMap::new();
    if let Some(ports) = top.get("ports").and_then(|p| p.as_object()) {
        for (port, info) in ports {
            if info.get("direction").and_then(|d| d.as_str()) != Some("input") {
                continue;
            }
            let Some(bits) = info.get("bits").and_then(|b| b.as_array()) else {
                continue;
            };
            let key = normalize_net_bits(bits);
            let net = bits_to_net
                .get(&key)
                .cloned()
                .unwrap_or_else(|| port.clone());
            out.top_inputs.push((port.clone(), net.clone()));
            top_input_bits.insert(key, net);
        }
    }

    let Some(cells) = top.get("cells").and_then(|c| c.as_object()) else {
        return out;
    };
    let mut output_bits: HashMap<Vec<String>, String> = HashMap::new();
    let mut inputs: Vec<(String, String, Vec<String>)> = Vec::new();
    for (cell, body) in cells {
        let cell_type = body.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let Some(module) = modules.get(cell_type).and_then(|m| m.as_object()) else {
            if cell_type != "$scopeinfo" {
                out.top_has_cells = true;
            }
            continue;
        };
        let Some(connections) = body.get("connections").and_then(|c| c.as_object()) else {
            continue;
        };
        for (port, bits_value) in connections {
            let Some(bits) = bits_value.as_array() else {
                continue;
            };
            let bits = normalize_net_bits(bits);
            let direction = body
                .get("port_directions")
                .and_then(|d| d.get(port))
                .and_then(|d| d.as_str())
                .or_else(|| {
                    module
                        .get("ports")
                        .and_then(|p| p.get(port))
                        .and_then(|p| p.get("direction"))
                        .and_then(|d| d.as_str())
                })
                .unwrap_or("input");
            if direction == "output" {
                if let Some(net) = bits_to_net.get(&bits) {
                    out.instance_outputs
                        .push((cell.clone(), port.clone(), net.clone()));
                    output_bits.entry(bits).or_insert_with(|| net.clone());
                }
            } else {
                inputs.push((cell.clone(), port.clone(), bits));
            }
        }
    }
    for (cell, port, bits) in inputs {
        if let Some(net) = top_input_bits.get(&bits) {
            out.from_top_input.push((cell, port, net.clone()));
        } else if let Some(net) = output_bits.get(&bits) {
            out.from_instance_output.push((cell, port, net.clone()));
        } else {
            out.driven_by_top.push((cell, port));
        }
    }
    out.top_inputs.sort();
    out.instance_outputs.sort();
    out.from_top_input.sort();
    out.from_instance_output.sort();
    out.driven_by_top.sort();
    out
}

/// Parse the yosys `write_json` output and extract any modules with the
/// `(* blackbox *)` attribute as `BlackBoxInterface` records. Returns an
/// empty Vec on parse failures — the sidecar emission is best-effort
/// and should not fail the whole adapter run if yosys's JSON schema
/// drifts under us.
///
/// Yosys's JSON layout (per `yosys -p 'write_json --help'`):
///
/// ```text
/// {
///   "modules": {
///     "<name>": {
///       "attributes": { "blackbox": "00…001", "src": "foo.sv:10.1-..." },
///       "ports":      { "<port>": { "direction": "input|output|inout", "bits": [...] } },
///       …
///     }
///   }
/// }
/// ```
fn parse_blackbox_modules(hier_json: &str) -> Vec<crate::contract::discover::BlackBoxInterface> {
    use crate::contract::discover::{BlackBoxInterface, PortDescriptor};
    use crate::controllability::BoundaryDirection;

    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let modules = match root.get("modules").and_then(|m| m.as_object()) {
        Some(m) => m,
        None => return Vec::new(),
    };

    let mut out = Vec::new();
    for (name, body) in modules {
        let attrs = body.get("attributes").and_then(|a| a.as_object());
        let is_blackbox = attrs
            .and_then(|a| a.get("blackbox"))
            .map(|v| {
                // yosys serialises bool attributes as bitstrings; any
                // string ending in '1' counts as set.
                v.as_str().is_some_and(|s| s.ends_with('1'))
            })
            .unwrap_or(false);
        if !is_blackbox {
            continue;
        }

        // Pull ports in declaration order. yosys preserves order in
        // serde_json::Map under the `preserve_order` feature; without
        // that feature the iteration is undefined. We sort the port
        // names alphabetically as a deterministic fallback — the
        // adapter's tests in §B.7.3 / §B.8 do not depend on port
        // declaration order.
        let mut ports: Vec<PortDescriptor> = Vec::new();
        if let Some(port_map) = body.get("ports").and_then(|p| p.as_object()) {
            let mut names: Vec<&String> = port_map.keys().collect();
            names.sort();
            for port_name in names {
                let port_body = match port_map.get(port_name) {
                    Some(b) => b,
                    None => continue,
                };
                let direction_str = port_body
                    .get("direction")
                    .and_then(|d| d.as_str())
                    .unwrap_or("input");
                let direction = match direction_str {
                    "input" => BoundaryDirection::Input,
                    "output" => BoundaryDirection::Output,
                    "inout" => BoundaryDirection::Inout,
                    _ => BoundaryDirection::Internal,
                };
                ports.push(PortDescriptor {
                    name: port_name.clone(),
                    direction,
                    description: None,
                });
            }
        }

        // Source location, parsed from yosys's `src` attribute when
        // present. yosys's format is e.g. `"foo.sv:10.1-25.6"` —
        // we keep only the filename and the first line number.
        let (source_file, source_line) = attrs
            .and_then(|a| a.get("src"))
            .and_then(|v| v.as_str())
            .map(parse_yosys_src)
            .unwrap_or((None, None));

        // Document D task D4 + Document A task A6: collect any
        // `mununu_*` annotations yosys preserved in the attribute
        // map, so the auto-emitted `BlackBoxInterface` carries the
        // vendor-supplied A/G clauses + interface URIs along with
        // the bare port list.
        let annotations = attrs
            .map(|a| {
                crate::mununu_annotations::extract_from_yosys_attributes(
                    &serde_json::Value::Object(a.clone()),
                )
            })
            .unwrap_or_default();

        out.push(BlackBoxInterface {
            name: name.clone(),
            ports,
            source_file,
            source_line,
            annotations,
        });
    }
    // Deterministic order for downstream consumers.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Extract the top module's port directions from yosys's pre-flatten
/// `write_json` output. Returns an empty map when the JSON cannot be
/// parsed, the top module cannot be identified, or it has no ports.
///
/// Identifies the top module by:
///   1. Explicit `top` argument when provided (matches what `hierarchy -top X`
///      saw).
///   2. Otherwise the single module with the `attributes.top = 1` attribute
///      that yosys emits when running `hierarchy -auto-top`.
///   3. Otherwise the first non-blackbox module by sorted name (deterministic
///      fallback).
///
/// Used by Document B task B1 — feeding the §4 controllability rule
/// (port direction → controllability) into the BTOR2 reader for top-
/// module inputs.
fn parse_top_module_port_directions(
    hier_json: &str,
    explicit_top: Option<&str>,
) -> std::collections::HashMap<String, crate::controllability::BoundaryDirection> {
    use crate::controllability::BoundaryDirection;
    use std::collections::HashMap;

    let root: serde_json::Value = match serde_json::from_str(hier_json) {
        Ok(v) => v,
        Err(_) => return HashMap::new(),
    };
    let modules = match root.get("modules").and_then(|m| m.as_object()) {
        Some(m) => m,
        None => return HashMap::new(),
    };

    let top_name: String = match explicit_top {
        Some(t) if modules.contains_key(t) => t.to_string(),
        _ => {
            let mut auto_top: Option<&String> = None;
            for (name, body) in modules {
                let is_top = body
                    .get("attributes")
                    .and_then(|a| a.get("top"))
                    .map(|v| v.as_str().is_some_and(|s| s.ends_with('1')))
                    .unwrap_or(false);
                if is_top {
                    auto_top = Some(name);
                    break;
                }
            }
            if let Some(name) = auto_top {
                name.clone()
            } else {
                // Pick the first non-blackbox module deterministically.
                let mut candidates: Vec<&String> = modules
                    .iter()
                    .filter(|(_, body)| {
                        let is_bb = body
                            .get("attributes")
                            .and_then(|a| a.get("blackbox"))
                            .map(|v| v.as_str().is_some_and(|s| s.ends_with('1')))
                            .unwrap_or(false);
                        !is_bb
                    })
                    .map(|(name, _)| name)
                    .collect();
                candidates.sort();
                match candidates.first() {
                    Some(name) => (*name).clone(),
                    None => return HashMap::new(),
                }
            }
        }
    };

    let body = match modules.get(&top_name) {
        Some(b) => b,
        None => return HashMap::new(),
    };
    let port_map = match body.get("ports").and_then(|p| p.as_object()) {
        Some(p) => p,
        None => return HashMap::new(),
    };

    let mut out = HashMap::new();
    for (name, info) in port_map {
        let direction_str = info
            .get("direction")
            .and_then(|d| d.as_str())
            .unwrap_or("input");
        let direction = match direction_str {
            "input" => BoundaryDirection::Input,
            "output" => BoundaryDirection::Output,
            "inout" => BoundaryDirection::Inout,
            _ => BoundaryDirection::Internal,
        };
        out.insert(name.clone(), direction);
    }
    out
}

/// Best-effort parse of yosys's `src` attribute into `(file, line)`.
/// Examples that should round-trip:
/// - `"foo.sv:10.1-25.6"` → `("foo.sv", 10)`
/// - `"path/with:colon/foo.sv:5"` → `("path/with:colon/foo.sv", 5)` (last `:` before line)
fn parse_yosys_src(src: &str) -> (Option<String>, Option<u32>) {
    let Some(colon) = src.rfind(':') else {
        return (Some(src.to_string()), None);
    };
    let file_part = &src[..colon];
    let line_part = &src[colon + 1..];
    // Strip "<line>.<col>-..." down to just the line.
    let line_only = line_part.split(['.', '-']).next().unwrap_or(line_part);
    let line: Option<u32> = line_only.parse().ok();
    (Some(file_part.to_string()), line)
}

/// Find a usable yosys binary.
/// The one yosys the lift needs: the first release with yosys-slang's `read_slang` built in
/// (mununu#1121, U2.5 — two messages twenty lines apart used to name two different minimums).
/// An older yosys lifts only with `MUNUNU_YOSYS_SLANG_PLUGIN`; `docs/external-tools.md` §Yosys
/// is the prose copy, and the policy test `one_yosys_minimum_version_1121` holds them equal.
pub const YOSYS_MIN_VERSION: &str = "0.71";

fn locate_yosys() -> Result<PathBuf, AdapterError> {
    if let Some(path) = crate::adapter::env_var::read("MUNUNU_YOSYS_PATH") {
        return Ok(absolute_if_relative_path(Path::new(&path)));
    }
    let candidates = ["yosys"];
    for c in candidates {
        if let Ok((status, _, _)) = crate::adapter::probe_tool(Path::new(c), &["-V"])
            && status.success()
        {
            return Ok(PathBuf::from(c));
        }
    }
    Err(AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: yosys binary not found in $PATH — install yosys ≥ {YOSYS_MIN_VERSION} \
             (its built-in `read_slang` is the lift's front end; the pinned `mununu-sva` image \
             has it) or set MUNUNU_YOSYS_PATH to one; an older yosys lifts only with a \
             yosys-slang plugin in MUNUNU_YOSYS_SLANG_PLUGIN"
        ),
        location: None,
    })
}

/// Find a usable sv2v binary for the dev-only oracle (`test_support`): `MUNUNU_SV2V_PATH`
/// first, then the bare `sv2v` on `$PATH`. zachjs/sv2v's `--version` flag is a stable smoke test.
#[cfg(feature = "test_support")]
fn locate_sv2v() -> Result<PathBuf, AdapterError> {
    if let Some(path) = crate::adapter::env_var::read("MUNUNU_SV2V_PATH") {
        return Ok(PathBuf::from(path));
    }
    if let Ok((status, _, _)) = crate::adapter::probe_tool(Path::new("sv2v"), &["--version"])
        && status.success()
    {
        return Ok(PathBuf::from("sv2v"));
    }
    Err(AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: "adapter/yosys: sv2v binary not found in $PATH (set MUNUNU_SV2V_PATH or install zachjs/sv2v ≥ 0.0.10) — the dev-only read_verilog oracle needs it"
            .into(),
        location: None,
    })
}

/// The yosys `-m` argument loading a yosys-slang plugin, when `MUNUNU_YOSYS_SLANG_PLUGIN`
/// names one (a path to `slang.so`, or a bare name yosys resolves from its plugin dir); `None`
/// otherwise — `read_slang` is built into yosys ≥ 0.71 and the pinned `mununu-sva` image, and
/// loading the plugin beside the built-in reader would register the command twice.
///
/// `read_slang` is a full SystemVerilog front end. mununu uses it for the **RTL lift only**
/// (`--ignore-assertions` — SVA is extracted separately by the slang `extract_sva` path, so no
/// `bad` nodes are needed here). Named registers and ports get `instance.signal` BTOR2 names,
/// so cutpoints / `--pin` over named signals resolve by name.
fn slang_plugin_arg() -> Option<String> {
    crate::adapter::env_var::read("MUNUNU_YOSYS_SLANG_PLUGIN")
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            absolute_if_relative_path(Path::new(&p))
                .to_string_lossy()
                .into_owned()
        })
}

/// mununu#1138 — a tool path from the environment as yosys's process must see it: yosys runs
/// inside the staging directory, so a relative path WITH a separator (`./oss-cad-suite/bin/yosys`,
/// `tools/slang.so`) is joined onto mununu's working directory first; a bare name (`yosys`,
/// `slang.so`) is left to `$PATH` / yosys's plugin search as before. Links are not resolved.
fn absolute_if_relative_path(p: &Path) -> PathBuf {
    if p.is_absolute() || p.components().count() < 2 {
        return p.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(p))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// mununu#1138 — a caller include directory as the link's target (or, without links, the `-I`
/// token): EVERY relative path is joined onto mununu's working directory — `inc` and `.` as much
/// as `rel/inc2`, and the one-component `rtl` that `--design-dir rtl/` derives from each unit's
/// parent — because yosys runs inside the staging directory, where a relative target dangles.
/// Links are not resolved. A working directory that cannot be read is an error, never a
/// relative path written as it came (the second cross-review of #1169 found the one-component
/// case linked relative to the staging directory).
fn absolute_include_dir(p: &Path) -> Result<PathBuf, AdapterError> {
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let cwd = std::env::current_dir().map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: the include directory `{}` is relative and the working directory \
             cannot be read ({e}); give `--include-dir` an absolute path on the `sv` verbs \
             that take it",
            p.display()
        ),
        location: None,
    })?;
    let mut abs = cwd;
    for c in p.components() {
        if !matches!(c, std::path::Component::CurDir) {
            abs.push(c);
        }
    }
    Ok(abs)
}

/// The actionable tail of a yosys failure, read off its stderr and log: `read_slang` is not a
/// command (the binary predates the built-in reader and no plugin was named), or sv-elab refused
/// an instantiated module it has no definition for — `read_verilog` black-boxed a missing module
/// silently (its outputs free, `diagnostics.blackboxed_modules` naming it); sv-elab retired
/// `--ignore-unknown-modules` and wants a definition, which a port-only `(* blackbox *)` stub
/// supplies with the same semantics (2026-11-04: seven corpus designs lifted only by the old
/// reader failed this way, the reason hidden by `-q`).
fn read_slang_hint(text: &str) -> String {
    let mut hint = String::new();
    if text.contains("No such command: read_slang") {
        hint.push_str(&format!(
            " — this yosys has no `read_slang`: use yosys ≥ {YOSYS_MIN_VERSION} (the pinned \
             oss-cad-suite of the mununu-sva image has it built in) or set \
             MUNUNU_YOSYS_SLANG_PLUGIN to a yosys-slang plugin"
        ));
    }
    if text.contains("unknown module '") {
        hint.push_str(&format!(
            " — the design instantiates a module with no definition: sv-elab needs one for every \
             instantiated module (`read_verilog` lifted a missing one silently; a known flop \
             primitive such as prim_flop / prim_sparse_fsm_flop is still stubbed automatically; \
             `--no-auto-stub-flops` on `sv verify-auto` turns that off). Add the module's source, \
             or an empty stub module with \
             its ports: marked `(* {MISSING_MODULE_ATTR} *)` it stands in for the missing module \
             exactly as the old reader did — outputs free, a VIOLATED over them withheld — and \
             unmarked (or `(* blackbox *)`) it is a deliberate cut that keeps its verdict under \
             the `blackbox-cut` caveat; either way `diagnostics.blackboxed_modules` names it"
        ));
    }
    hint
}

/// mununu#1560 — the refusal of a source the synthesis front end has no reading for. sv-elab
/// stops on the first such construct with a dump of its syntax tree, the source line, and
/// `Feature unimplemented` with a line of its own code; the message keeps the source line and
/// says what to do. `None` when the failure is another one.
///
/// The `SYNTHESIS` guard is offered only for a construct that adds nothing to the circuit
/// ([`checking_only_construct`]): behind it, an assignment would leave the model without a word.
/// It keeps the assertions, because sv-elab defines `SYNTHESIS` and the assertion reader does
/// not.
fn unread_construct_refusal(stdout: &str, stderr: &str) -> Option<String> {
    const GUARD: &str = "put it between `` `ifndef SYNTHESIS `` and `` `endif ``, with the \
                         assertions that use it: the circuit is read with `SYNTHESIS` defined and \
                         the assertions without it, so they are still checked";
    if stderr.contains("Feature unimplemented at ") {
        let kind = stdout
            .lines()
            .find_map(|l| l.trim().strip_prefix("\"kind\": \""))
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_default();
        let place = stdout
            .lines()
            .find_map(|l| l.strip_prefix("Source line "))
            .and_then(|l| l.split_once(": "))
            .map(|(at, text)| format!("{at}: `{}`; `work.sv` is the first source", text.trim()))
            .unwrap_or_else(|| "the tool gave no place".to_string());
        let construct = checking_only_construct(kind);
        return Some(crate::adapter::owner::mununu_limitation(
            &format!(
                "adapter/yosys: the synthesis front end does not read {} ({place})",
                construct.unwrap_or("a construct of the design")
            ),
            Some(if construct.is_some() {
                GUARD
            } else {
                "write that line with constructs a synthesis tool reads"
            }),
        ));
    }
    // A clocking block that lists signals. sv-elab gives neither the construct nor a place.
    if stderr.contains("Internal frontend error at ") {
        return Some(crate::adapter::owner::mununu_limitation(
            &format!(
                "adapter/yosys: the synthesis front end stopped on a construct it does not read, \
                 and names neither the construct nor its place ({})",
                stderr
                    .lines()
                    .find(|l| l.contains("Internal frontend error at "))
                    .unwrap_or_default()
                    .trim()
            ),
            Some(&format!(
                "the one known cause is a clocking block that lists signals \
                 (`clocking cb @(posedge clk); input a; endclocking`): if the design has one, \
                 {GUARD}"
            )),
        ));
    }
    None
}

/// The constructs sv-elab stops on that only check or report, by the kind its dump gives: none of
/// them adds logic to the circuit, so leaving one out of the circuit's reading changes no model.
fn checking_only_construct(kind: &str) -> Option<&'static str> {
    match kind {
        "Sequence" => Some("a named sequence declared in a module"),
        "Checker" => Some("a checker declared in a module"),
        "CheckerInstance" => Some("an instance of a checker"),
        "ElabSystemTask" => Some("an elaboration message (`$info`, `$warning`, `$error`)"),
        _ => None,
    }
}

/// The module names a failed lift's message says have no definition — every
/// `unknown module 'NAME'` sv-elab wrote into the log ([`yosys_log_errors`] carries them into the
/// message), sorted and deduplicated. `verify_auto`'s H.C auto-stub reads them to stage the
/// behavioural stubs of the flop primitives it knows; under `read_verilog` the same names came
/// from the hierarchy snapshot of a lift that succeeded with the modules cut.
pub(crate) fn unknown_modules_in_error(message: &str) -> Vec<String> {
    const MARK: &str = "unknown module '";
    let mut names = std::collections::BTreeSet::new();
    let mut rest = message;
    while let Some(i) = rest.find(MARK) {
        rest = &rest[i + MARK.len()..];
        let Some(end) = rest.find('\'') else {
            break;
        };
        let name = &rest[..end];
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            names.insert(name.to_string());
        }
        rest = &rest[end..];
    }
    names.into_iter().collect()
}

/// The `error` lines of a yosys log kept with `-l`: sv-elab's `file:line:col: error: …`
/// diagnostics and yosys's own `ERROR: …`, in order, deduplicated, at most 24 — the reason a lift
/// failed, which `-q` keeps off the console. Empty when the log is missing or carries none.
fn yosys_log_errors(log: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(log) else {
        return String::new();
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut lines: Vec<&str> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        let is_error =
            line.contains(": error: ") || line.starts_with("ERROR:") || line.starts_with("error:");
        if is_error && seen.insert(line) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let total = lines.len();
    lines.truncate(24);
    let more = if total > lines.len() {
        format!("\n… {} more", total - lines.len())
    } else {
        String::new()
    };
    format!("\nyosys log (errors):\n{}{more}\n", lines.join("\n"))
}

/// Test-only probe shared by every lib test that lifts SystemVerilog: a `yosys` on the PATH
/// **with** `read_slang` (built in from 0.67, or loaded from `MUNUNU_YOSYS_SLANG_PLUGIN`). A
/// yosys without it (a brew 0.59) skips those tests, as a host without yosys always did; the
/// `mununu-sva` image runs them. `help <unknown>` exits 0 and prints "No such command or cell
/// type" — and `-q` silences that line — so the output is read, not the status alone.
///
/// mununu#981 — under `MUNUNU_REQUIRE_TOOLS=1` (the nightly's in-image unit pass) an absent tool
/// FAILS the calling test instead of skipping it: on a host that is supposed to have the tools,
/// a skip reported as a pass is how ten tool-gated tests went unseen.
#[cfg(test)]
pub(crate) fn yosys_can_read_slang() -> bool {
    let mut cmd = Command::new("yosys");
    if let Some(p) = slang_plugin_arg() {
        cmd.arg("-m").arg(p);
    }
    let present = cmd
        .args(["-p", "help read_slang"])
        .output()
        .map(|o| {
            o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("No such command")
        })
        .unwrap_or(false);
    crate::adapter::require_tool("yosys with read_slang", present)
}

/// sv2v's argument vector: `-I<dir>` per include dir, then the sources. One function for the
/// run ([`run_sv2v`]) and the lift cache's manifest (N0.2), so the key is what runs.
#[cfg(feature = "test_support")]
fn sv2v_args(sources: &[PathBuf], include_dirs: &[PathBuf]) -> Vec<String> {
    include_dirs
        .iter()
        .map(|dir| format!("-I{}", dir.display()))
        .chain(sources.iter().map(|s| s.display().to_string()))
        .collect()
}

/// Run sv2v over `sources`, capture stdout into `out`. sv2v's documented
/// multi-file mode resolves cross-file packages/interfaces in one pass
/// and emits a single combined Verilog-2005 stream on stdout.
///
/// `include_dirs` forwards `-I` flags so `\`include` directives in the
/// `.sv` sources (e.g. `\`include "caliptra_sva.svh"`) resolve. Without
/// these, sv2v errors on missing headers because mununu stages a per-call
/// tempdir away from the original source directory.
#[cfg(feature = "test_support")]
fn run_sv2v(
    sv2v: &Path,
    sources: &[PathBuf],
    include_dirs: &[PathBuf],
    out: &Path,
) -> Result<(), AdapterError> {
    let mut cmd = Command::new(sv2v);
    cmd.args(sv2v_args(sources, include_dirs));
    // mununu#504 — bounded; see the note on the main yosys lift.
    let outcome = match crate::adapter::lift_timeout() {
        Some(t) => crate::adapter::run_with_timeout(&mut cmd, None, t),
        // mununu#1196 — with the wall turned off the tool is still waited on through the
        // helper: no deadline, and a cancelled run ends it.
        None => crate::adapter::run_to_end(&mut cmd).map(Some),
    }
    .map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("adapter/yosys: failed to spawn sv2v: {e}"),
        location: None,
    })?;
    let (status, stdout_s, stderr_s) = lift_timeout_outcome(outcome, "sv2v")?;
    let result = std::process::Output {
        status,
        stdout: stdout_s.into_bytes(),
        stderr: stderr_s.into_bytes(),
    };
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stdout = String::from_utf8_lossy(&result.stdout);
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys: sv2v (preprocessor) exited with status {} \nstdout:\n{stdout}\nstderr:\n{stderr}",
                result.status
            ),
            location: None,
        });
    }
    std::fs::write(out, &result.stdout).map_err(io_err)
}

/// `yosys -V` (stdout + stderr) for `yosys`, read once per process: the lift cache keys on it
/// (N0.2).
fn yosys_banner(yosys: &Path) -> Result<String, AdapterError> {
    tool_version(yosys, "-V", "yosys")
}

/// `sv2v --version` for `sv2v`, read once per process (the lift cache keys on it, N0.2).
#[cfg(feature = "test_support")]
fn sv2v_version(sv2v: &Path) -> Result<String, AdapterError> {
    tool_version(sv2v, "--version", "sv2v")
}

/// A tool's version banner, memoised per (binary, flag, size + mtime) for the life of the
/// process — a lift that asks for the same banner twice would otherwise spawn the tool twice.
/// The binary's stamp is in the memo key so a tool replaced while the process runs (a long-lived
/// server, an image rebuilt under it) is asked again (mununu#956).
fn tool_version(bin: &Path, flag: &str, label: &str) -> Result<String, AdapterError> {
    #[allow(clippy::type_complexity)]
    static BANNERS: OnceLock<Mutex<HashMap<(PathBuf, String, String), String>>> = OnceLock::new();
    let stamp = resolve_binary(bin)
        .and_then(|p| file_stamp(&p).ok())
        .unwrap_or_default();
    let key = (bin.to_path_buf(), flag.to_string(), stamp);
    let cache = BANNERS.get_or_init(Default::default);
    if let Some(banner) = cache.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Ok(banner);
    }
    let (_, stdout, stderr) =
        crate::adapter::probe_tool(bin, &[flag]).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!("adapter/yosys: failed to read {label} version: {e}"),
            location: None,
        })?;
    let banner = format!("{stdout}{stderr}");
    if let Ok(mut m) = cache.lock() {
        m.insert(key, banner.clone());
    }
    Ok(banner)
}

// `build_script` (defined further below) elaborates `sources` into a
// BTOR2 file. The pipeline is intentionally **non-pruning** —
// verification benefits
// from observing every register, even those without an external output.
// `prep` and `opt -fast` are explicitly avoided because they strip cells
// not feeding outputs / asserts and would silently produce an empty BTOR2
// for SV without assertions.
//
// Components of `build_script` (defined further below), in order:
//
//  1. `read_verilog -formal -sv` — parse, enabling SVA / formal constructs.
//  2. `hierarchy -top X` — select the design's root.
//  3. `proc` — lower always-blocks to RTL netlist.
//  4. `write_json <hier>` — **before flatten** — capture the elaborated
//     hierarchy (modules, ports with directions, attributes) so the
//     driver can detect `(* blackbox *)` modules and auto-emit
//     `BlackBoxInterface.json` + `GapMarkerReport.json` sidecars
//     (Document B task B2 + B3). Without this snapshot, `flatten`
//     erases module boundaries before the driver gets a chance to see
//     them.
//  5. `flatten` — inline submodule instances.
//  6. `async2sync` — convert async-reset / async-set cells to plain
//     synchronous DFFs while **preserving the synchronous structure**
//     (the clock is implicit in BTOR2's `state` semantics, not exposed
//     as edge-detect combinational logic). This lets `chformal -lower`
//     translate the assertions cleanly without introducing the `value +
//     shadow + previous-clk` triple-state-cell encoding that
//     `clk2fflogic` would. The previous (`clk2fflogic`-based) script
//     produced ~3 state cells per user FF group; this script produces
//     1, matching mununu's "each CLTS transition = one clock edge"
//     semantics natively.
//  7. `chformal -lower` — translate SVA `assert` / `assume` / `cover` into
//     BTOR2 `bad` / `constraint` / fair / `justice` signals. No-op if no
//     SVA is present in the design.
//  8. `dffunmap` — unmap SDFF (synchronous-reset) cells to plain DFF +
//     explicit reset logic (write_btor only accepts plain DFF).
//  9. `setundef -anyseq` — replace any remaining X / undef bits with a value
//     that is free at every step, and name what was added ([`READ_X_AS_FREE`]).
// 10. `write_btor` — emit the BTOR2.

/// A Yosys net name is safe to interpolate into the `-p` script iff it is a
/// plain identifier (optionally hierarchical `a.b.c` or bit-selected `sig[3:0]`).
/// This is a security gate: the whole script is one `-p` argument, so a name
/// containing `;`, whitespace, or quotes could inject an arbitrary Yosys pass
/// (OWASP command-injection). Anything else is rejected.
fn is_valid_net_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '[' | ']' | ':'))
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

/// A module name is safe in the `-p` script iff it is a plain SystemVerilog identifier:
/// `--top`, `hierarchy -top` and the per-module scripts interpolate it unquoted into the one
/// `-p` argument (the same gate as [`is_valid_net_name`]). Escaped identifiers (`\\a;b `) are
/// legal SystemVerilog and are refused here on purpose.
pub(crate) fn is_valid_module_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
}

/// The module of one instance, as `read_slang --keep-hierarchy` names it —
/// `<type>$<instance path>`, the path made of instance and generate-block names
/// (`leaf$top.gen[0].u_g`, `leaf$top.gen[-1].u_g`) — is safe in the `-p` script iff it starts
/// like an identifier and has only identifier characters, `$`, `.`, `[`, `]` and `-` (a
/// negative generate index; measured 2026-11-24 on yosys 0.68+120: `hierarchy -top` takes
/// such a name). `hierarchy -top` takes it unquoted (the same gate as
/// [`is_valid_module_name`], which every plain module name also passes here), and a name that
/// starts like an identifier cannot read as an option. An escaped identifier is refused.
pub(crate) fn is_valid_instance_module_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '[' | ']' | '-'))
}

/// A parameter name is one or more module-name segments joined by `.` (`WIDTH`,
/// `core.WIDTH`); the lift keeps the last segment for `-G`.
pub(crate) fn is_valid_param_name(name: &str) -> bool {
    !name.is_empty() && name.split('.').all(is_valid_module_name)
}

/// A parameter value is a plain SystemVerilog literal or identifier as it reaches `-G NAME=VALUE`
/// unquoted: digits, letters, `_`, `'`, `.`, `+`, `-` (`8`, `4'hF`, `-1`, `1.5`, `WIDTH`,
/// `32'd10`). No whitespace, quotes or shell / yosys punctuation; a string-valued parameter is
/// not accepted on this path.
pub(crate) fn is_valid_param_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\'' | '.' | '+' | '-'))
}

/// An additional source's file name, as it is written under the staging directory and named in
/// the `read_slang` line and the replay Makefile: path components of letters, digits, `_`, `-`,
/// `.`, `/`, not starting with `-` (an option) and, through [`crate::adapter::staged_path`],
/// relative with no `..`.
pub(crate) fn is_valid_source_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

fn refuse_lift_input(field: &str, value: &str, accepted: &str, remedy: &str) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: {field} `{value}` is not accepted — the lift passes it to yosys \
             inside one command script, so only {accepted} is taken; {remedy}."
        ),
        location: None,
    }
}

/// Every request value that reaches the yosys script or the replay Makefile, checked before any
/// text is built: `top`, each parameter name and value, each additional source name. Called
/// first thing by `plan_lift`; the replay generator checks `top` and the source names again.
pub(crate) fn validate_lift_inputs(yopts: &YosysOptions) -> Result<(), AdapterError> {
    if let Some(top) = yopts.top.as_deref()
        && !is_valid_module_name(top)
    {
        return Err(refuse_lift_input(
            "the top module name",
            top,
            "a plain identifier (letters, digits, `_`, `$`, not starting with a digit)",
            "pass the module's declared name (`--top` on `sv` verbs and `top` in a `mununu \
             verify` config)",
        ));
    }
    for (name, value) in &yopts.params {
        if !is_valid_param_name(name) {
            return Err(refuse_lift_input(
                "the parameter name",
                name,
                "an identifier, optionally scoped as `MODULE.NAME`",
                "name the parameter as the RTL declares it (`--param NAME=VALUE` on the `sv` \
                 verbs that take it, `params` in a `mununu verify` config)",
            ));
        }
        if !is_valid_param_value(value) {
            return Err(refuse_lift_input(
                &format!("the value of parameter `{name}`"),
                value,
                "a plain literal or identifier (digits, letters, `_`, `'`, `.`, `+`, `-`: `8`, \
                 `4'hF`, `-1`, `WIDTH`)",
                "write the value as the RTL would, without spaces or quotes; a string-valued \
                 parameter cannot be set on this path today (a mununu limitation)",
            ));
        }
    }
    // mununu#1217 — a cut point is refused like the script's other names: skipped instead, it
    // was still reported as cut.
    for name in &yopts.cutpoint_signals {
        if !is_valid_net_name(name) {
            return Err(refuse_lift_input(
                "the cut point",
                name,
                "a net name (letters, digits, `_`, `$`, `.`, `[`, `]`, `:`, starting with a \
                 letter or `_`)",
                "name the net as the design declares it, with its path under the top module \
                 (`--cutpoint` on the `sv` verbs that take it, `lift.cutpoints` on the API)",
            ));
        }
    }
    for (name, _) in &yopts.additional_sources {
        if !is_valid_source_name(name) {
            return Err(refuse_lift_input(
                "the additional source name",
                name,
                "a plain relative file name (letters, digits, `_`, `-`, `.`, `/`)",
                "rename the file (`additional_sources` / the extra `.sv` arguments)",
            ));
        }
    }
    // mununu#1138 — an include directory reaches the script as a link's name (`inc0`), so its
    // own path may carry anything (a missing one is slang's own warning, as before; the planner
    // touches no file). Without symbolic links (not unix) the absolute path is written as one
    // `-I` token, which slang takes verbatim, so there whitespace, quotes and `;` are refused as
    // before (#1133).
    for dir in &yopts.extra_include_dirs {
        // The caller's own text first: an empty path would otherwise be joined onto the working
        // directory and read as `--include-dir .`.
        if dir.as_os_str().is_empty() {
            return Err(refuse_lift_input(
                "the include directory",
                "",
                "a directory path",
                "check the path given to `--include-dir` on the `sv` verbs that take it",
            ));
        }
        let abs = absolute_include_dir(dir)?;
        let text = abs.display().to_string();
        if !cfg!(unix)
            && text
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, ';' | '"' | '\'' | '`'))
        {
            return Err(refuse_lift_input(
                "the include directory",
                &text,
                "a path without whitespace, quotes or `;` on this platform (slang takes it as \
                 one unquoted token and the lift stages no link here)",
                "move or rename the directory given to `--include-dir` on the `sv` verbs that \
                 take it",
            ));
        }
    }
    Ok(())
}

/// mununu#1138 — the per-module output directory, absolute: a relative one resolves against
/// mununu's working directory, an empty one — the CLI's default for a bare file name — is that
/// directory. mununu#1248 — the models are written there by mununu once the instances are
/// grouped, so the path reaches no yosys script and any directory the platform takes is
/// accepted. Pure: the caller creates it.
///
/// mununu#1191 — no yosys script names this directory: every instance is lifted into the
/// staging directory under a neutral name, and the models are written here once all of them
/// lifted and passed the clock scan, so a `"` or a line break in it is not refused.
fn per_module_output_dir(dir: &Path) -> Result<PathBuf, AdapterError> {
    let cwd = || std::env::current_dir().map_err(io_err);
    Ok(if dir.as_os_str().is_empty() {
        cwd()?
    } else if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        cwd()?.join(dir)
    })
}

/// Emit the explicit control-slice cut-point pass: `cutpoint w:<sig> …; ` (empty with no
/// signal). Placed after `proc`/`write_json` and before `flatten` so the named nets still exist
/// unprefixed; `cutpoint` replaces each net's driver with a free `$anyseq`, and cone-of-influence
/// then drops the (now-dead) datapath fanin.
///
/// mununu#1217 — a `w:` selection is a glob after its exact match, and `[` `]` open a character
/// class in it: measured, `w:g[0].t` cut the net `g[0].t` AND a net `g0.t`. The brackets are
/// escaped, so a name selects the net of that name and no other ([`cut_points_on_no_net`] reads
/// the names the same way). A name outside [`is_valid_net_name`] never gets here
/// ([`validate_lift_inputs`] refuses it); the filter stays as the script's own injection gate.
fn emit_cutpoints(signals: &[String]) -> String {
    let sel: Vec<String> = signals
        .iter()
        .filter(|s| is_valid_net_name(s))
        .map(|s| format!("w:{}", s.replace('[', "\\[").replace(']', "\\]")))
        .collect();
    if sel.is_empty() {
        String::new()
    } else {
        format!("cutpoint {}; ", sel.join(" "))
    }
}

/// The most net names a refused cut point is answered with.
const CUT_POINT_CANDIDATES_LISTED: usize = 8;

/// mununu#1217 — the cut points that name no net of the design the script cut in, each with the
/// nets it may have meant. `hier_json` is the snapshot the script writes just before its
/// `cutpoint` pass, so its `netnames` are the names that pass selects from; a module yosys does
/// not select from (a black box, the stub of a missing module) is left out. Measured: `cutpoint`
/// on a selection that matches nothing succeeds and cuts nothing.
///
/// The candidates of a name are the nets whose last path segment is the name's (a net inside an
/// instance or a generate block is `g[0].u.mid`, not `mid`), and the net itself when the name is
/// one with a bit-select behind it (a cut takes a whole net). Sorted; `Err` only for a snapshot
/// that is no netlist, which [`read_lift_snapshot`] refused already.
pub(crate) fn cut_points_on_no_net(
    hier_json: &str,
    cut_points: &[String],
) -> Result<Vec<(String, Vec<String>)>, SnapshotDamage> {
    if cut_points.is_empty() {
        return Ok(Vec::new());
    }
    let modules = snapshot_modules(hier_json)?;
    let mut nets = std::collections::BTreeSet::new();
    for body in modules.values() {
        let unselected = body
            .get("attributes")
            .and_then(|a| a.as_object())
            .is_some_and(|a| {
                ["blackbox", "whitebox", MISSING_MODULE_ATTR]
                    .iter()
                    .any(|k| a.contains_key(*k))
            });
        if unselected {
            continue;
        }
        if let Some(names) = body.get("netnames").and_then(|n| n.as_object()) {
            nets.extend(names.keys().map(String::as_str));
        }
    }
    let leaf = |name: &str| -> String {
        let whole = match name.rfind('[') {
            Some(at) if name.ends_with(']') => &name[..at],
            _ => name,
        };
        whole.rsplit('.').next().unwrap_or(whole).to_string()
    };
    Ok(cut_points
        .iter()
        .filter(|name| !nets.contains(name.as_str()))
        .map(|name| {
            let wanted = leaf(name);
            let candidates = nets
                .iter()
                .filter(|net| is_valid_net_name(net) && leaf(net) == wanted)
                .map(|net| net.to_string())
                .collect();
            (name.clone(), candidates)
        })
        .collect())
}

/// mununu#1217 — the refusal of a lift whose cut points name no net: the model would be the
/// design with nothing cut there, under a report that lists the cut.
fn refuse_cut_points_on_no_net(
    hier_json: &str,
    cut_points: &[String],
    snapshot: &Path,
) -> Result<(), AdapterError> {
    let unmatched = cut_points_on_no_net(hier_json, cut_points)
        .map_err(|damage| lift_snapshot_error(snapshot, "hierarchy", &damage.to_string()))?;
    if unmatched.is_empty() {
        return Ok(());
    }
    let each: Vec<String> = unmatched
        .iter()
        .map(|(name, candidates)| {
            if candidates.is_empty() {
                format!("`{name}` (no net of the design ends in that name)")
            } else {
                let shown: Vec<String> = candidates
                    .iter()
                    .take(CUT_POINT_CANDIDATES_LISTED)
                    .map(|c| format!("`{c}`"))
                    .collect();
                let more = candidates.len().saturating_sub(shown.len());
                let more = if more == 0 {
                    String::new()
                } else {
                    format!(" and {more} more")
                };
                format!("`{name}` (nets of that name: {}{more})", shown.join(", "))
            }
        })
        .collect();
    Err(AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: {} cut point(s) name no net of the design, so nothing would be cut \
             there: {}. A cut point is a whole net, named with its path under the top module \
             (`--cutpoint` on the `sv` verbs that take it, `lift.cutpoints` on the API).",
            unmatched.len(),
            each.join("; ")
        ),
        location: None,
    })
}

/// The `read_slang` command of a lift: every source in ONE read (slang elaborates the whole
/// design at read time), `--ignore-assertions` (embedded SVA is extracted separately by the
/// slang `extract_sva` path; the flag also drops *immediate* `assert` statements, so they
/// never become `bad` nodes — measured 2026-11-04 on yosys 0.68+120: without the flag
/// yosys-slang lowers immediate and boolean `assert property` to `$check` cells but refuses
/// any temporal property (`|=>`, `##1`, `$rose`, `s_eventually`) as "unsupported SVA feature",
/// a hard elaboration error, and offers no finer switch; sv2v dropped immediate assertions
/// too, so no product path ever lifted them; SOUNDNESS (mununu#965, measured 2026-11-11 on the
/// same yosys in `mununu-sva`): the flag drops `assume`s as well — immediate and concurrent, 0
/// `constraint` lines where, without it, they become `$check` cells — so the lifted model is an
/// OVER-approximation of the assumed environment. Concurrent `assume property` statements are put
/// back by the slang `extract_sva` path (`plan_assumptions`, `--assumes precondition`); an
/// immediate `assume` in procedural code is extracted by neither path — verify-auto reports each
/// one (`assumptions.unapplied`, a `dropped-immediate-assume` note; mununu#1001). Without it: a universal
/// (`AG` / `nu`) `holds` still transfers, a counterexample may violate the dropped assume, and an
/// existential or branching `holds` (`EF`, `AG EF`) does not transfer), `--ignore-timing` (slang is stricter than `read_verilog` about
/// `#`-delay timing controls, which are not part of the design's cycle behaviour — SOUNDNESS:
/// read_verilog-equivalent, not an extra abstraction; without it ~18 corpus designs failed to
/// lift, 2026-07-25), `--empty-blackboxes` (an empty module is a black box — what yosys made of a
/// bodiless module under `read_verilog`, mununu#724 — rather than a module whose outputs read
/// constant zero, which is what sv-elab makes of it otherwise; measured 2026-11-04. A stub marked
/// [`MISSING_MODULE_ATTR`] is deleted again after the hierarchy snapshot), `--top` when given, one `-G NAME=VALUE` per parameter override (top-scoped,
/// so `MODULE.NAME` applies by its bare name; an unknown name is validated upstream against the
/// slang AST), the staging directory as an include dir (a cross-file `\`include "peer.sv"`
/// between staged sources resolves) and the caller's include dirs.
fn read_slang_cmd(
    sources: &[PathBuf],
    top: Option<&str>,
    params: &[(String, String)],
    extra_include_dirs: &[PathBuf],
) -> String {
    let files = sources
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let top_arg = top.map(|t| format!(" --top {t}")).unwrap_or_default();
    // mununu#1138 — a relative source (yosys runs inside the staging directory) has an empty
    // parent: the staging directory is then `.`.
    let inc = sources
        .first()
        .and_then(|p| p.parent())
        .map(|d| {
            if d.as_os_str().is_empty() {
                " -I.".to_string()
            } else {
                format!(" -I{}", d.display())
            }
        })
        .unwrap_or_default();
    let extra_inc: String = extra_include_dirs
        .iter()
        .map(|d| format!(" -I{}", d.display()))
        .collect();
    let param_g: String = params
        .iter()
        .map(|(lhs, val)| {
            let name = lhs.rsplit('.').next().unwrap_or(lhs);
            format!(" -G {name}={val}")
        })
        .collect();
    format!(
        "read_slang --ignore-assertions --ignore-timing --empty-blackboxes{top_arg}{param_g}{inc}{extra_inc} {files}"
    )
}

/// The passes that write the clock scan's netlist to `clocks_json_out` and leave the design as
/// it was before them. Every script that ends in `write_btor` holds them
/// (`tests/policy/per_module_lift_scans_clocks_1191.rs` pins that), so a model is never written
/// from a design whose clocks nobody read (mununu#1191).
///
/// SOUNDNESS (mununu#1229): the clock scan reads a cleaned COPY of the design (`design -save` /
/// `-load` around it). The copy must hold every storage cell the BTOR2 holds, or a clock domain
/// of the model goes uncounted and the multi-clock refusal is skipped with nothing said:
/// [`KEEP_NAMED_NETS`] before the copy's `opt_clean` makes it so. The marks are on the copy
/// only; the design `write_btor` reads is the saved one.
fn clock_snapshot_passes(clocks_json_out: &Path) -> String {
    format!(
        "design -save mununu_pre_clocks; {KEEP_NAMED_NETS}; opt_clean; write_json {}; design -load mununu_pre_clocks",
        yosys_path_arg(clocks_json_out)
    )
}

/// The flattened lift up to and including its two snapshots: the hierarchy (`hier_json_out`,
/// written right after `proc`) and the flattened, cleaned netlist the clock scan reads
/// (`clocks_json_out`). [`build_script`] is this script followed by the passes that write the
/// BTOR2; the per-module lift's composed entry runs it alone, to scan the clocks of the design
/// the modules are composed into (mununu#1191).
fn build_clock_scan_script(
    read_cmds: &[String],
    chparam: &str,
    top: Option<&str>,
    hier_json_out: &Path,
    clocks_json_out: &Path,
    cutpoint_signals: &[String],
) -> String {
    // The read command(s) come from the caller — [`read_slang_cmd`] for the product lift, the
    // oracle's `read_verilog` lines (with its `chparam` prefix) under `test_support` — and
    // everything after the read is identical, so the lift is front-end-agnostic downstream.
    let hier = match top {
        Some(t) => format!("{chparam}hierarchy -top {t}"),
        None => format!("{chparam}hierarchy -auto-top"),
    };
    // `cutpoint -blackbox` between the hierarchy snapshot and `flatten`
    // replaces every output of every `(* blackbox *)` cell with an
    // `$anyseq` (free variable) cell. This is what makes the rest of
    // the pipeline succeed even when the blackbox body is empty — the
    // blackbox's outputs become uncontrollable free signals, exactly
    // the chaotic-stub semantics Document A §2 prescribes.
    // How an `x` constant is read: [`READ_X_AS_FREE`].
    // Explicit control-slice cut points, spliced after the discovery `write_json`
    // snapshot (so state-cell discovery still sees the real signals) and before
    // `flatten`/bit-blast: each named net is driven by a free `$anyseq`, and
    // cone-of-influence drops its now-dead datapath fanin. Over-approximation —
    // see `YosysOptions::cutpoint_signals`.
    let cutpoints = emit_cutpoints(cutpoint_signals);
    // `cutpoint -blackbox` between the hierarchy snapshot and `flatten`
    // replaces every output of every `(* blackbox *)` cell with an
    // `$anyseq` (free variable) cell. This is what makes the rest of
    // the pipeline succeed even when the blackbox body is empty — the
    // blackbox's outputs become uncontrollable free signals, exactly
    // the chaotic-stub semantics Document A §2 prescribes.
    // How an `x` constant is read: [`READ_X_AS_FREE`], in the tail [`build_script`] adds.
    // `memory_collect` (see the single-module lift above): normalize memory ports
    // for BTOR2 array emission, no opt_clean / map-to-flops. No-op when memory-free.
    // The explicit control-slice cut points splice in just before `cutpoint -blackbox`
    // (both after `write_json`, before `memory_collect`/`flatten`).
    format!(
        // `delete =A:…` right after the snapshot: a stub marked [`MISSING_MODULE_ATTR`] has been
        // named in the hierarchy JSON and is now removed, so its cell is undefined when the BTOR2 is
        // written — the old reader's missing-module shape (anonymous inputs). The `=` includes
        // black-box modules in the selection; with no such module the pass is a no-op.
        "{}; {hier}; proc; {DEAD_MUX_BRANCHES}; write_json {}; delete =A:{MISSING_MODULE_ATTR}; {cutpoints}cutpoint -blackbox; memory_collect; flatten; {}",
        read_cmds.join("; "),
        yosys_path_arg(hier_json_out),
        clock_snapshot_passes(clocks_json_out)
    )
}

// The lift-script builder threads each independent Yosys-pass knob (top, output
// paths, and the cut points)
// as its own argument; bundling them into a struct would not improve clarity here.
#[allow(clippy::too_many_arguments)]
fn build_script(
    read_cmds: &[String],
    chparam: &str,
    top: Option<&str>,
    btor_out: &Path,
    hier_json_out: &Path,
    cutpoint_signals: &[String],
) -> String {
    // Everything up to the clock scan's snapshot is [`build_clock_scan_script`]; what follows
    // it here turns the same design into the BTOR2.
    let scan = build_clock_scan_script(
        read_cmds,
        chparam,
        top,
        hier_json_out,
        &clock_json_path(btor_out),
        cutpoint_signals,
    );
    // How an `x` constant is read: [`READ_X_AS_FREE`] (mununu#1216).
    format!(
        "{scan}; async2sync; chformal -lower; dffunmap; {READ_X_AS_FREE}; {}; write_btor {}",
        memory_dump_command(btor_out),
        yosys_path_arg(btor_out)
    )
}

/// mununu#1338 — the memories' shapes, dumped beside the model for the range pass: `SIZE`,
/// `OFFSET` and `ABITS` of every `$mem_v2`, which the BTOR2 does not carry (its array is over
/// the index's full width). An empty file when the design has none.
///
/// Of the top module alone (`A:top`, the attribute `hierarchy -top` / `-auto-top` sets):
/// `write_btor` writes the top, and the top shell keeps its instances' modules in the design
/// (no `flatten`), so a plain `t:$mem_v2` also listed an instance's memory, whose name can be
/// the top's own (`mem` in both) — the top's array would then be guarded on the instance's
/// `SIZE`, dropping writes the design performs (measured 2026-12-17, yosys 0.71+230).
fn memory_dump_command(btor_out: &Path) -> String {
    format!(
        "tee -q -o {} dump A:top t:$mem_v2 %i",
        yosys_path_arg(&memory_dump_path(btor_out))
    )
}

/// Where [`memory_dump_command`] writes, next to the model.
fn memory_dump_path(btor_out: &Path) -> PathBuf {
    btor_out.with_extension("mems.txt")
}

/// The dump [`memory_dump_command`] wrote beside `btor_path`. Its absence after a yosys run
/// that wrote the model is a mununu defect: the memories would go unguarded with nothing said.
fn read_memory_dump(btor_path: &Path) -> Result<String, AdapterError> {
    let path = memory_dump_path(btor_path);
    std::fs::read_to_string(&path).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: crate::adapter::owner::mununu_defect(&format!(
            "adapter/yosys: yosys wrote the model but not the memory dump {} ({e}); without it \
             an unpacked array's accesses past its end would be left as storage",
            path.display()
        )),
        location: None,
    })
}

fn write_file(path: &Path, content: &str) -> Result<(), AdapterError> {
    std::fs::write(path, content).map_err(io_err)
}

fn io_err(e: std::io::Error) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("adapter/yosys: io error: {e}"),
        location: None,
    }
}

/// Extension method for callers who already have an AdapterOptions and just
/// want the multi-source variant.
pub fn translate_sv_multi(
    primary: &str,
    additional: &HashMap<String, String>,
    options: &AdapterOptions,
    top: Option<&str>,
) -> Result<AdapterOutput, AdapterError> {
    let yopts = YosysOptions {
        top: top.map(str::to_string),
        additional_sources: additional
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        ..Default::default()
    };
    translate_sv(primary, options, &yopts)
}

// =====================================================================
// TempDir helper (avoid pulling in another dep just for this)
// =====================================================================

struct TempDir {
    path: PathBuf,
    keep: bool,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, AdapterError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        // Per-call uniqueness: pid + monotonic process counter + nanos
        // + thread id. Two parallel tests in the same process must not
        // collide on the same tempdir path.
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let tid = format!("{:?}", std::thread::current().id());
        let tid_digits: String = tid.chars().filter(|c| c.is_ascii_digit()).collect();
        // mununu#1138 — `MUNUNU_LIFT_STAGING_ROOT` moves the staging off the system temp dir
        // (a small or `noexec` `/tmp`); the default is the system's. Absolute, whatever the
        // variable or `TMPDIR` said: yosys runs inside the staging directory and its `-l` log
        // and the outputs are named by their absolute paths.
        let mut base = crate::adapter::staging_root().map_err(io_err)?;
        base.push(format!("{prefix}-{pid}-{tid_digits}-{seq}-{nanos}"));
        std::fs::create_dir_all(&base).map_err(io_err)?;
        Ok(TempDir {
            path: base,
            keep: keep_yosys_tmp(),
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Two flops on two clock nets are two domains; a flop on a constant clock bit is a domain
    /// of its own, rooted at the constant (mununu#1180: it never ticks, so it is not "none");
    /// a `$mem_v2` port counts only when its clock is enabled; a hidden name loses to a public
    /// one.
    /// mununu#1387 — the scan lists every public name a clock net carries, by its last
    /// component, with the edge of the name that is the domain's: the clock's own net, an
    /// inverted copy, the net under an instance's port name. A name a net that is no clock
    /// also carries is marked, and a net that is no clock is no name of any domain.
    #[test]
    fn x1387_every_name_of_a_clock_net_is_listed_with_its_edge() {
        // `clk` (bit 2), `clk_n = ~clk` (bit 3); a flop on `posedge clk`, one on
        // `posedge clk_n`. `u_chk.ck` is `clk` through a port, `u_chk.ck_n` is `clk_n`;
        // `u_x.clk` is a data net named like the clock; `strobe` is data; `u_y.ck` is a bus.
        let json = r#"{"modules": {
          "stub": {"ports": {"ck": {"direction": "input", "bits": [2]}}, "cells": {},
                   "netnames": {"ck": {"hide_name": 0, "bits": [2]}}},
          "top": {
            "ports": {"clk": {"direction": "input", "bits": [2]},
                      "strobe": {"direction": "input", "bits": [4]}},
            "netnames": {
                "clk": {"hide_name": 0, "bits": [2]},
                "clk_n": {"hide_name": 0, "bits": [3]},
                "u_chk.ck": {"hide_name": 0, "bits": [2]},
                "u_chk.ck_n": {"hide_name": 0, "bits": [3]},
                "u_x.clk": {"hide_name": 0, "bits": [4]},
                "strobe": {"hide_name": 0, "bits": [4]},
                "u_y.wide": {"hide_name": 0, "bits": [2, 3]},
                "$auto$1": {"hide_name": 1, "bits": [2]}
            },
            "cells": {
                "inv": {"type": "$not", "parameters": {},
                        "port_directions": {"A": "input", "Y": "output"},
                        "connections": {"A": [2], "Y": [3]}},
                "q1": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": [2], "D": [4], "Q": [6]}},
                "q2": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": [3], "D": [6], "Q": [7]}}
            }
        }}}"#;
        let d = clock_domains(json);
        let name = |name: &str, rising: bool, shared: bool| ClockName {
            name: name.into(),
            rising,
            shared,
        };
        let of = |posedge: bool| -> &Vec<ClockName> {
            &d.iter()
                .find(|d| d.net == "clk" && d.posedge == posedge)
                .unwrap_or_else(|| panic!("no domain on clk, posedge {posedge}: {d:?}"))
                .names
        };
        // The rising domain: `clk` and `ck` by their rising edge, the inverted names by
        // their falling one. `clk` is also the data net `u_x.clk`.
        assert_eq!(
            of(true),
            &vec![
                name("ck", true, false),
                name("ck_n", false, false),
                name("clk", true, true),
                name("clk_n", false, false),
            ]
        );
        // The falling domain (written as `posedge clk_n`): the same nets, the other edges.
        assert_eq!(
            of(false),
            &vec![
                name("ck", false, false),
                name("ck_n", true, false),
                name("clk", false, true),
                name("clk_n", true, false),
            ]
        );
        // `strobe`, the bus and the hidden name are names of no domain; the stub's own
        // declaration (a body with no storage cell) adds none and shares none.
        assert_eq!(d.len(), 2, "{d:?}");
        for domain in &d {
            assert!(
                !domain
                    .names
                    .iter()
                    .any(|n| ["strobe", "wide", "$auto$1"].contains(&n.name.as_str())),
                "{domain:?}"
            );
        }
    }

    #[test]
    fn clock_domains_counts_distinct_clock_nets_and_edges() {
        // Both clocks are top-level inputs (a real `write_json` always carries `ports`;
        // without them a driverless net reads as undriven, mununu#1148).
        let json = r#"{"modules": {"top": {
            "ports": {"clk_a": {"direction": "input", "bits": [2]}, "clk_b": {"direction": "input", "bits": [3]}},
            "netnames": {
                "clk_a": {"hide_name": 0, "bits": [2]},
                "$auto$x": {"hide_name": 1, "bits": [3]},
                "clk_b": {"hide_name": 0, "bits": [3]}
            },
            "cells": {
                "q1": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": [2], "D": [5], "Q": [6]}},
                "q2": {"type": "$adff", "parameters": {"CLK_POLARITY": "00000001"},
                       "connections": {"CLK": [3], "D": [6], "Q": [7]}},
                "q3": {"type": "$dff", "parameters": {"CLK_POLARITY": "0"},
                       "connections": {"CLK": [2], "D": [7], "Q": [8]}},
                "k":  {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": ["0"], "D": [7], "Q": [9]}},
                "m":  {"type": "$mem_v2",
                       "parameters": {"RD_CLK_ENABLE": "0", "RD_CLK_POLARITY": "1",
                                      "WR_CLK_ENABLE": "1", "WR_CLK_POLARITY": "1"},
                       "connections": {"RD_CLK": [3], "WR_CLK": [2]}},
                "g":  {"type": "$and", "parameters": {}, "connections": {"A": [2], "B": [3], "Y": [10]}}
            }
        }}}"#;
        let d = clock_domains(json);
        assert_eq!(
            d,
            vec![
                ClockDomain {
                    net: "1'b0".into(),
                    posedge: true,
                    cells: 1,
                    root: ClockRoot::Constant {
                        value: "0".into(),
                        register: "k".into(),
                    },
                    through: Vec::new(),
                    passes: Vec::new(),
                    names: Vec::new(),
                },
                ClockDomain {
                    net: "clk_a".into(),
                    posedge: false,
                    cells: 1,
                    root: ClockRoot::Input,
                    through: Vec::new(),
                    passes: Vec::new(),
                    names: vec![ClockName {
                        name: "clk_a".into(),
                        rising: false,
                        shared: false,
                    }],
                },
                ClockDomain {
                    net: "clk_a".into(),
                    posedge: true,
                    cells: 2,
                    root: ClockRoot::Input,
                    through: Vec::new(),
                    passes: Vec::new(),
                    names: vec![ClockName {
                        name: "clk_a".into(),
                        rising: true,
                        shared: false,
                    }],
                },
                ClockDomain {
                    net: "clk_b".into(),
                    posedge: true,
                    cells: 1,
                    root: ClockRoot::Input,
                    through: Vec::new(),
                    passes: Vec::new(),
                    names: vec![ClockName {
                        name: "clk_b".into(),
                        rising: true,
                        shared: false,
                    }],
                },
            ]
        );
        assert_eq!(
            describe_clock_domains(&d[2..]),
            "clk_a (posedge, 2 cells), clk_b (posedge, 1 cell)"
        );
    }

    /// A bound checker's port name maps to the design's own net (same bits, same leaf), as in
    /// the flattened snapshot of `bind pump_seq pump_seq_sva u (.*)`. A hierarchical net on
    /// different bits, or with another leaf name, keeps its name, and garbage yields nothing.
    #[test]
    fn trace_aliases_map_a_bound_port_to_the_designs_net() {
        let json = r#"{"modules": {"pump_seq": {
            "attributes": {"top": "00000000000000000000000000000001"},
            "netnames": {
                "state_q": {"hide_name": 0, "bits": [11, 12, 13]},
                "u_pump_seq_sva.state_q": {"hide_name": 0, "bits": [11, 12, 13]},
                "u_pump_seq_sva.lof_q": {"hide_name": 0, "bits": [48, 49]},
                "lof_q": {"hide_name": 0, "bits": [22, 23]},
                "u_core.cnt": {"hide_name": 0, "bits": [11, 12, 13]}
            },
            "cells": {}
        }}}"#;
        let a = trace_aliases(json);
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a["u_pump_seq_sva.state_q"], "state_q");
        assert!(trace_aliases("not json").is_empty());
    }

    /// One flop on one clock: the netlist the snapshot cases below damage.
    const ONE_CLOCK_NETLIST: &str = r#"{"modules": {"top": {"netnames": {"clk": {"hide_name": 0, "bits": [2]}},
            "cells": {"q": {"type": "$sdff", "parameters": {"CLK_POLARITY": "1"},
                            "connections": {"CLK": [2]}}}}}}"#;

    /// A design with no storage cell: one `$and`.
    const COMBINATIONAL_NETLIST: &str = r#"{"modules": {"top": {"netnames": {},
            "cells": {"g": {"type": "$and", "parameters": {},
                            "connections": {"A": [2], "B": [3], "Y": [4]}}}}}}"#;

    /// One damaged snapshot: its name, its text, and the test for the damage it is.
    type DamagedSnapshot = (&'static str, String, fn(&SnapshotDamage) -> bool);

    /// What a snapshot can be when it is not a netlist, with the damage each one is: a
    /// truncated write, an empty file (a missing one read as nothing), JSON of another shape.
    fn damaged_snapshots() -> Vec<DamagedSnapshot> {
        fn empty(d: &SnapshotDamage) -> bool {
            matches!(d, SnapshotDamage::Empty)
        }
        fn not_json(d: &SnapshotDamage) -> bool {
            matches!(d, SnapshotDamage::NotJson(_))
        }
        fn no_modules(d: &SnapshotDamage) -> bool {
            matches!(d, SnapshotDamage::NoModules)
        }
        fn no_cells(d: &SnapshotDamage) -> bool {
            matches!(d, SnapshotDamage::ModuleWithoutCells(m) if m == "top")
        }
        vec![
            (
                "truncated",
                ONE_CLOCK_NETLIST[..ONE_CLOCK_NETLIST.len() / 2].to_string(),
                not_json,
            ),
            ("empty", String::new(), empty),
            ("blank", " \n".to_string(), empty),
            ("not JSON", "not json".to_string(), not_json),
            ("an array", "[]".to_string(), no_modules),
            (
                "no `modules`",
                r#"{"creator": "Yosys"}"#.to_string(),
                no_modules,
            ),
            (
                "`modules` is not an object",
                r#"{"modules": []}"#.to_string(),
                no_modules,
            ),
            ("no module", r#"{"modules": {}}"#.to_string(), no_modules),
            (
                "a module with no `cells`",
                r#"{"modules": {"top": {"netnames": {}}}}"#.to_string(),
                no_cells,
            ),
        ]
    }

    /// mununu#1198 — what the clock scan is given, enumerated: a netlist with a storage cell
    /// is its domains, a netlist with none is no domain, and a text that is not a netlist is
    /// an error of its kind. The parent answered the last one with no domain, which reads as
    /// the combinational design beside it.
    #[test]
    fn x1198_the_clock_scan_tells_a_damaged_snapshot_from_a_design_with_no_storage_cell() {
        let scan = |flat: &str| clock_domains_with_hierarchy(flat, "");
        assert_eq!(scan(ONE_CLOCK_NETLIST).map(|d| d.len()), Ok(1));
        assert_eq!(scan(COMBINATIONAL_NETLIST), Ok(Vec::new()));
        for (case, text, is_the_damage) in damaged_snapshots() {
            match scan(&text) {
                Err(damage) => assert!(is_the_damage(&damage), "{case}: {damage:?}"),
                Ok(domains) => panic!("{case}: read as a netlist with domains {domains:?}"),
            }
            // The fresh lift's door and the cache's lookup ask the same question.
            assert_eq!(snapshot_modules(&text).err(), scan(&text).err(), "{case}");
        }
    }

    /// mununu#1198 — the fresh lift reads both snapshots through one door: a netlist is
    /// returned as written, and a missing file, an empty one and every damaged text is a lift
    /// error (mununu#957 covered the first two).
    #[test]
    fn x1198_the_lift_refuses_a_snapshot_that_is_not_a_netlist() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("clocks.json");
        assert!(
            read_lift_snapshot(&path, "flattened netlist").is_err(),
            "missing"
        );
        for netlist in [ONE_CLOCK_NETLIST, COMBINATIONAL_NETLIST] {
            std::fs::write(&path, netlist).expect("write");
            assert_eq!(
                read_lift_snapshot(&path, "flattened netlist")
                    .map_err(|e| e.message)
                    .as_deref(),
                Ok(netlist)
            );
        }
        for (case, text, _) in damaged_snapshots() {
            std::fs::write(&path, &text).expect("write");
            let err = read_lift_snapshot(&path, "flattened netlist")
                .expect_err(&format!("{case}: not a netlist"));
            assert_eq!(err.kind, AdapterErrorKind::ParseError, "{case}");
        }
    }

    /// mununu#1198 — REPRODUCER at the seam the issue names: a cache hit whose stored netlist
    /// was truncated is an error, with and without the opt-in. The parent returned the lift
    /// with no clock domain: the two-clock design below lifted on one clock with nothing said,
    /// and under `--merge-clock-domains` with no domain to report.
    #[test]
    fn x1198_a_cache_hit_with_a_damaged_netlist_is_not_a_lift_with_no_clock() {
        const TWO_CLOCKS: &str = r#"{"modules": {"top": {
            "ports": {"clk_a": {"direction": "input", "bits": [2]}, "clk_b": {"direction": "input", "bits": [3]}},
            "netnames": {"clk_a": {"hide_name": 0, "bits": [2]}, "clk_b": {"hide_name": 0, "bits": [3]}},
            "cells": {
                "q1": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": [2], "D": [5], "Q": [6]}},
                "q2": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                       "connections": {"CLK": [3], "D": [6], "Q": [7]}}
            }
        }}}"#;
        let hit = |flat: &str| lift_cache::CachedLift {
            btor2: String::new(),
            hier_json: String::new(),
            flat_netlist_json: flat.to_string(),
            staged_primary: String::new(),
            frontend_used: lift_cache::frontend_tag(SvFrontend::Slang).to_string(),
            backend_retry: None,
            memory_dump: String::new(),
        };
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        // The intact netlist: refused by default as two domains, lifted under the opt-in with
        // both to report.
        let refused = artifacts_from_cached(
            hit(TWO_CLOCKS),
            &YosysOptions::default(),
            MergeOptIn::Offered,
        )
        .err()
        .expect("two clocks are refused by default");
        assert_eq!(refused.kind, AdapterErrorKind::UnsupportedConstruct);
        let lifted = artifacts_from_cached(hit(TWO_CLOCKS), &merged, MergeOptIn::Offered)
            .unwrap_or_else(|e| panic!("the opt-in lifts two clocks: {}", e.message));
        assert_eq!(lifted.clock_domains.len(), 2);
        // The same netlist cut short, and every other damage.
        let mut damaged = damaged_snapshots();
        damaged.push((
            "two clocks, truncated",
            TWO_CLOCKS[..TWO_CLOCKS.len() - 40].to_string(),
            |_| true,
        ));
        for (case, text, _) in damaged {
            for (posture, yopts) in [
                ("default", YosysOptions::default()),
                ("opt-in", merged.clone()),
            ] {
                match artifacts_from_cached(hit(&text), &yopts, MergeOptIn::Offered) {
                    Err(e) => assert_eq!(e.kind, AdapterErrorKind::ParseError, "{case}, {posture}"),
                    Ok(a) => panic!(
                        "{case}, {posture}: lifted with clock domains {:?}",
                        a.clock_domains
                    ),
                }
            }
        }
    }

    use super::*;
    use crate::controllability::BoundaryDirection;

    /// The scan on a fixture that is a netlist.
    fn scan_with_hierarchy(flat_json: &str, hier_json: &str) -> Vec<ClockDomain> {
        clock_domains_with_hierarchy(flat_json, hier_json).expect("the fixture is a netlist")
    }

    /// The product lift's script for `sources` — `read_slang_cmd` + `build_script`, composed
    /// as `plan_lift` composes them; no staging, no tool.
    fn slang_script(
        sources: &[PathBuf],
        top: Option<&str>,
        cuts: &[String],
        inc: &[PathBuf],
        params: &[(String, String)],
    ) -> String {
        build_script(
            &[read_slang_cmd(sources, top, params, inc)],
            "",
            top,
            Path::new("/tmp/out.btor"),
            Path::new("/tmp/hier.json"),
            cuts,
        )
    }

    /// mununu#967 — `verify_no_verific` (the runtime refusal of a Verific-built yosys) was removed
    /// on purpose in #847 (R1): the product lift's only front-end command is yosys-slang's
    /// `read_slang`, so the module's "never enable Verific" rule holds because the script never
    /// calls it. This pins that structural guarantee: the product script for any source set,
    /// top, cut list, include dir and parameter contains no `verific` command and no generic
    /// `read` / `read_verilog` command, and opens with `read_slang`.
    #[test]
    fn the_product_lift_script_never_calls_verific_or_a_generic_read() {
        let sources = [PathBuf::from("/tmp/a.sv"), PathBuf::from("/tmp/b.sv")];
        let inc = [PathBuf::from("/tmp/inc")];
        let params = [("WIDTH".to_string(), "8".to_string())];
        let cuts = ["u_x.state_q".to_string()];
        for (top, cuts, inc, params) in [
            (None, &[][..], &[][..], &[][..]),
            (Some("top"), &cuts[..], &inc[..], &params[..]),
        ] {
            let script = slang_script(&sources, top, cuts, inc, params);
            let lower = script.to_ascii_lowercase();
            assert!(!lower.contains("verific"), "{script}");
            assert!(script.trim_start().starts_with("read_slang"), "{script}");
            for cmd in script.split(';').map(str::trim) {
                assert!(
                    !(cmd == "read" || cmd.starts_with("read ") || cmd.starts_with("read_verilog")),
                    "a generic read command in the product script: `{cmd}`\n{script}"
                );
            }
        }
    }

    /// The dev-only oracle's script (`test_support`): `read_verilog` lines + `chparam`.
    #[cfg(feature = "test_support")]
    fn oracle_script(
        sources: &[PathBuf],
        top: Option<&str>,
        inc: &[PathBuf],
        params: &[(String, String)],
    ) -> String {
        build_script(
            &oracle_read_cmds(sources, inc),
            &build_chparam_passes(params, top),
            top,
            Path::new("/tmp/out.btor"),
            Path::new("/tmp/hier.json"),
            &[],
        )
    }

    #[test]
    /// mununu#504 — a lift-subprocess timeout must produce an ACTIONABLE error naming the cap,
    /// not a bare failure. Pure mapper, so this runs without spawning anything.
    fn backend_loop_error_retries_with_opt_clean_before_write_btor_only() {
        let script = "read_slang --top t a.sv; hierarchy -top t; proc; write_json h.json; \
                      cutpoint -blackbox; memory_collect; flatten; async2sync; chformal -lower; \
                      dffunmap; setundef -anyseq; write_btor d.btor";
        let loop_err =
            "ERROR: Found topological loop while processing cell $6638. Active cells:\n    $6602\n";
        let retried = backend_loop_retry_script(script, loop_err).expect("the loop error retries");
        assert!(
            retried.ends_with(&format!(
                "; setundef -anyseq; {KEEP_NAMED_NETS}; opt_clean; write_btor d.btor"
            )),
            "{retried}"
        );
        assert_eq!(retried.matches("opt_clean").count(), 1);
        assert_eq!(
            backend_loop_retry_script(script, "ERROR: syntax error, unexpected TOK_DEFAULT"),
            None,
            "any other yosys error is not retried"
        );
        assert_eq!(
            first_line(loop_err),
            "ERROR: Found topological loop while processing cell $6638. Active cells:"
        );
    }

    #[test]
    fn lift_timeout_outcome_maps_a_kill_to_an_actionable_error() {
        let err = lift_timeout_outcome(None, "yosys").expect_err("timeout is an error");
        assert!(
            err.message.contains("exceeded the lift timeout"),
            "{}",
            err.message
        );
        assert!(
            err.message.contains("MUNUNU_LIFT_TIMEOUT_MS"),
            "must name the knob that changes it: {}",
            err.message
        );
        assert!(
            err.message.contains("before any property"),
            "must explain WHY this costs the whole run: {}",
            err.message
        );
    }

    #[test]
    /// The non-timeout path is passed through untouched, so bounding the call cannot change
    /// behaviour on a design that completes.
    fn lift_timeout_outcome_passes_a_completed_run_through() {
        let st = std::process::Command::new("true")
            .status()
            .expect("`true` runs");
        let (status, out, err) =
            lift_timeout_outcome(Some((st, "OUT".into(), "ERR".into())), "yosys")
                .expect("completed run is not an error");
        assert!(status.success());
        assert_eq!(out, "OUT");
        assert_eq!(err, "ERR");
    }

    #[test]
    /// mununu#504 — the ladder, pure. `0` disables (the escape-hatch convention the other
    /// budgets use); a positive value is honoured; unset or garbage falls back to the default.
    fn lift_timeout_ms_parses_the_whole_ladder() {
        use crate::adapter::parse_lift_timeout_ms;
        assert_eq!(parse_lift_timeout_ms(Some("0".into())), None, "0 disables");
        assert_eq!(
            parse_lift_timeout_ms(Some("1500".into())),
            Some(std::time::Duration::from_millis(1500))
        );
        let default = parse_lift_timeout_ms(None).expect("unset ⇒ default");
        assert_eq!(default, std::time::Duration::from_secs(15 * 60));
        assert_eq!(
            parse_lift_timeout_ms(Some("garbage".into())),
            Some(default),
            "unparseable falls back to the default rather than disabling the cap"
        );
        assert_eq!(parse_lift_timeout_ms(Some("  0  ".into())), None, "trimmed");
    }

    #[test]
    /// mununu#504 — the helper really does kill a hung child, and fast. This is what turns
    /// "does it hang?" into a deterministic sub-second test instead of a six-hour one.
    fn run_with_timeout_kills_a_hanging_child_quickly() {
        let t0 = std::time::Instant::now();
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30");
        let outcome =
            crate::adapter::run_with_timeout(&mut cmd, None, std::time::Duration::from_millis(150))
                .expect("spawn ok");
        assert!(outcome.is_none(), "a killed child reports as a timeout");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "must return promptly after the cap, took {:?}",
            t0.elapsed()
        );
    }

    /// mununu#1148 — the two black-box shapes through the real lift: a declared (empty) clock
    /// gate becomes a cut net, a `(* mununu_missing_module *)` stub stays a cell of its own type;
    /// both are refused by default naming the root and lift under `--merge-clock-domains` with
    /// the root classified. Pins the yosys shapes the fixtures were captured from.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_a_black_box_clock_is_refused_unless_merged_and_its_root_is_classified() {
        const TOP: &str = "\
module top(input clk, input en, input d, output reg q, output reg r);
  wire gclk;
  prim_clock_gating u_cg(.clk_i(clk), .en_i(en), .clk_o(gclk));
  always @(posedge clk) r <= d;
  always @(posedge gclk) q <= d;
endmodule
";
        let declared = format!(
            "module prim_clock_gating(input clk_i, input en_i, output clk_o);\nendmodule\n{TOP}"
        );
        let stub = format!(
            "(* {MISSING_MODULE_ATTR} *)\nmodule prim_clock_gating(input clk_i, input en_i, \
             output clk_o);\nendmodule\n{TOP}"
        );
        for (name, src, root) in [
            ("declared", &declared, ClockRoot::Cut),
            (
                "stub",
                &stub,
                ClockRoot::BlackBox("prim_clock_gating".into()),
            ),
        ] {
            let err = sv_to_btor2_with_blackboxes(src, &YosysOptions::default())
                .err()
                .unwrap_or_else(|| panic!("{name}: a black-box clock is refused by default"));
            assert!(
                err.message.contains("`gclk`") && err.message.contains("--merge-clock-domains"),
                "{name}: {}",
                err.message
            );
            // mununu#1181 — the opt-in lifts it on every verb: the result carries the root.
            let merged = sv_to_btor2_with_blackboxes(
                src,
                &YosysOptions {
                    merge_clock_domains: true,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{name}: the opt-in lifts it: {}", e.message));
            let gclk = merged
                .clock_domains
                .iter()
                .find(|d| d.net == "gclk")
                .unwrap_or_else(|| panic!("{name}: gclk is a domain: {:?}", merged.clock_domains));
            assert_eq!(gclk.root, root, "{name}");
        }
    }

    /// A design whose flops sit on two clock nets is refused at lift time; it used to lift as if
    /// both domains ticked together, and only clock-shaped input NAMES were refused, so
    /// `clk_src` / `clk_dst` passed silently. `merge_clock_domains` lifts it and reports the
    /// domains; a one-clock design is untouched. Needs yosys ⇒ mununu-sva image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_two_clock_design_is_refused_at_lift() {
        const TWO_CLOCKS: &str = "\
module cdc (input logic clk_src, input logic clk_dst, input logic d, output logic q);
  logic a, b;
  always_ff @(posedge clk_src) a <= d;
  always_ff @(posedge clk_dst) b <= a;
  always_ff @(posedge clk_dst) q <= b;
endmodule
";
        let Err(err) = sv_to_btor2_with_blackboxes(TWO_CLOCKS, &YosysOptions::default()) else {
            panic!("a two-clock design must not lift as one clock");
        };
        assert!(
            err.message.contains("2 clock domains")
                && err.message.contains("clk_src (posedge, 1 cell)")
                && err.message.contains("clk_dst (posedge, 2 cells)"),
            "{}",
            err.message
        );
        let merged = sv_to_btor2_with_blackboxes(
            TWO_CLOCKS,
            &YosysOptions {
                merge_clock_domains: true,
                ..Default::default()
            },
        )
        .expect("the explicit opt-in lifts it");
        assert_eq!(merged.clock_domains.len(), 2);
        let one = sv_to_btor2_with_blackboxes(
            &TWO_CLOCKS.replace("clk_dst)", "clk_src)"),
            &YosysOptions::default(),
        )
        .expect("one clock lifts");
        assert_eq!(one.clock_domains.len(), 1);
    }

    /// mununu#1229 — two clocks, and the flop of the second (`mon`) is read by assertions alone:
    /// no output port is in its cone.
    const X1229_ASSERTION_ONLY_DOMAIN: &str = "\
module top(input logic clk_a, input logic clk_b, input logic rst, input logic req,
           output logic gnt);
  logic seen, mon;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk_b)
    if (rst) mon <= 1'b0;
    else mon <= seen;
  assign gnt = seen;
  a_mon: assert property (@(posedge clk_b) !(mon && rst));
endmodule
";

    /// mununu#1229 — the second clock writes a memory, read through the named net `x`, which an
    /// assertion alone reads.
    const X1229_MEMORY_BEHIND_A_NAMED_NET: &str = "\
module top(input logic clk_a, input logic clk_b, input logic rst, input logic req,
           input logic [1:0] wa, input logic wd, output logic gnt);
  logic seen;
  logic m [4];
  logic x;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk_b)
    if (seen) m[wa] <= wd;
  assign x = m[wa] & ~rst;
  assign gnt = seen;
  a_x: assert property (@(posedge clk_a) !(x && rst));
endmodule
";

    /// mununu#1229 — the netlist the clock scan reads of [`X1229_ASSERTION_ONLY_DOMAIN`] under
    /// the keep pass (the lift's script up to the scan's `write_json`), captured in `mununu-sva`
    /// on 2026-11-23 with the `src` attributes dropped: `mon` is in it with its clock.
    const X1229_ASSERTION_ONLY_DOMAIN_NETLIST: &str = r#"{"modules":{"top":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk_a":{"direction":"input","bits":[2]},"clk_b":{"direction":"input","bits":[3]},"rst":{"direction":"input","bits":[4]},"req":{"direction":"input","bits":[5]},"gnt":{"direction":"output","bits":[6]}},"cells":{"$driver$mon":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[3],"D":[7],"Q":[8]}},"$driver$seen":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[9],"Q":[6]}},"$procmux$2":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{"full_case":"00000000000000000000000000000001"},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":[6],"B":["0"],"S":[4],"Y":[7]}},"$procmux$5":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{"full_case":"00000000000000000000000000000001"},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":[5],"B":["0"],"S":[4],"Y":[9]}}},"netnames":{"$mon$3":{"hide_name":1,"bits":[7],"attributes":{}},"$procmux$5_Y":{"hide_name":1,"bits":[9],"attributes":{}},"clk_a":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk_a","keep":"00000000000000000000000000000001"}},"clk_b":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"clk_b","keep":"00000000000000000000000000000001"}},"gnt":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"gnt","keep":"00000000000000000000000000000001"}},"mon":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"mon","keep":"00000000000000000000000000000001"}},"req":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"req","keep":"00000000000000000000000000000001"}},"rst":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"rst","keep":"00000000000000000000000000000001"}},"seen":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"seen","keep":"00000000000000000000000000000001"}}}}}}"#;

    /// The same capture of [`X1229_MEMORY_BEHIND_A_NAMED_NET`]: the `$mem_v2` is in it with its
    /// write clock.
    const X1229_MEMORY_BEHIND_A_NAMED_NET_NETLIST: &str = r#"{"modules":{"top":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk_a":{"direction":"input","bits":[2]},"clk_b":{"direction":"input","bits":[3]},"rst":{"direction":"input","bits":[4]},"req":{"direction":"input","bits":[5]},"wa":{"direction":"input","bits":[6,7]},"wd":{"direction":"input","bits":[8]},"gnt":{"direction":"output","bits":[9]}},"cells":{"$5":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":["0"],"B":["1"],"S":[10],"Y":[11]}},"$8":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[4],"Y":[12]}},"$9":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[13],"B":[12],"Y":[14]}},"$driver$seen":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[15],"Q":[9]}},"$procmux$1":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":["0"],"B":["1"],"S":[9],"Y":[10]}},"$procmux$4":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{"full_case":"00000000000000000000000000000001"},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":[5],"B":["0"],"S":[4],"Y":[15]}},"m":{"hide_name":0,"type":"$mem_v2","parameters":{"ABITS":"00000000000000000000000000000010","INIT":"xxxx","MEMID":"\\m","OFFSET":"00000000000000000000000000000000","RD_ARST_VALUE":"x","RD_CE_OVER_SRST":"0","RD_CLK_ENABLE":"0","RD_CLK_POLARITY":"0","RD_COLLISION_X_MASK":"0","RD_INIT_VALUE":"x","RD_PORTS":"00000000000000000000000000000001","RD_SRST_VALUE":"x","RD_TRANSPARENCY_MASK":"0","RD_WIDE_CONTINUATION":"0","SIZE":"00000000000000000000000000000100","WIDTH":"00000000000000000000000000000001","WR_CLK_ENABLE":"1","WR_CLK_POLARITY":"1","WR_PORTS":"00000000000000000000000000000001","WR_PRIORITY_MASK":"0","WR_WIDE_CONTINUATION":"0"},"attributes":{"hdlname":"m"},"port_directions":{"RD_ADDR":"input","RD_ARST":"input","RD_CLK":"input","RD_DATA":"output","RD_EN":"input","RD_SRST":"input","WR_ADDR":"input","WR_CLK":"input","WR_DATA":"input","WR_EN":"input"},"connections":{"RD_ADDR":[6,7],"RD_ARST":["0"],"RD_CLK":["x"],"RD_DATA":[13],"RD_EN":["1"],"RD_SRST":["0"],"WR_ADDR":[6,7],"WR_CLK":[3],"WR_DATA":[8],"WR_EN":[11]}}},"netnames":{"$4":{"hide_name":1,"bits":[10],"attributes":{}},"$5y":{"hide_name":1,"bits":[11],"attributes":{}},"$7":{"hide_name":1,"bits":[13],"attributes":{}},"$8y":{"hide_name":1,"bits":[12],"attributes":{}},"$procmux$4_Y":{"hide_name":1,"bits":[15],"attributes":{}},"clk_a":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk_a","keep":"00000000000000000000000000000001"}},"clk_b":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"clk_b","keep":"00000000000000000000000000000001"}},"gnt":{"hide_name":0,"bits":[9],"attributes":{"hdlname":"gnt","keep":"00000000000000000000000000000001"}},"req":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"req","keep":"00000000000000000000000000000001"}},"rst":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"rst","keep":"00000000000000000000000000000001"}},"seen":{"hide_name":0,"bits":[9],"attributes":{"hdlname":"seen","keep":"00000000000000000000000000000001"}},"wa":{"hide_name":0,"bits":[6,7],"attributes":{"hdlname":"wa","keep":"00000000000000000000000000000001"}},"wd":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"wd","keep":"00000000000000000000000000000001"}},"x":{"hide_name":0,"bits":[14],"attributes":{"hdlname":"x ","keep":"00000000000000000000000000000001"}}}}}}"#;

    /// mununu#1229, at the seam between the script and the scan: on the snapshot the keep pass
    /// leaves, the scan counts the domain no output port reads, as a flop's clock and as a
    /// memory's write clock.
    #[test]
    fn x1229_the_scan_counts_a_domain_whose_storage_no_output_port_reads() {
        for (case, netlist) in [
            ("flop", X1229_ASSERTION_ONLY_DOMAIN_NETLIST),
            ("memory", X1229_MEMORY_BEHIND_A_NAMED_NET_NETLIST),
        ] {
            let nets: Vec<(String, usize)> = clock_domains(netlist)
                .into_iter()
                .map(|d| (d.net, d.cells))
                .collect();
            assert_eq!(
                nets,
                [("clk_a".to_string(), 1), ("clk_b".to_string(), 1)],
                "{case}"
            );
        }
    }

    /// mununu#1229, the rule every script of the lift follows: an `opt_clean` runs only right
    /// after the keep pass on the named nets, so no cleaned design holds less than `write_btor`
    /// writes. The lift's script cleans the scan's copy (between `design -save` and the scan's
    /// `write_json`, and the saved design is loaded back before anything else); the
    /// backend-loop retry cleans the design the backend reads. A bare `opt_clean` in either is
    /// the defect: the scan missed a clock domain, the retried model lost registers.
    #[test]
    fn x1229_every_opt_clean_of_the_lift_runs_right_after_the_keep_pass() {
        let sources = [PathBuf::from("/tmp/a.sv")];
        let cuts = ["u_core.gnt".to_string()];
        let loop_err = "ERROR: Found topological loop while processing cell $1. Active cells:\n";
        let mut scripts = Vec::new();
        for cut in [&cuts[..0], &cuts[..]] {
            let built = slang_script(&sources, Some("top"), cut, &[], &[]);
            let retried = backend_loop_retry_script(&built, loop_err).expect("a loop retries");
            scripts.push((1, built));
            scripts.push((2, retried));
        }
        let plan = plan_lift(
            X1229_ASSERTION_ONLY_DOMAIN,
            &YosysOptions {
                top: Some("top".into()),
                ..Default::default()
            },
            Path::new("/tmp/mununu-yosys-x1229"),
        )
        .expect("a plan needs no tool");
        scripts.push((1, plan.script));
        for (cleans, script) in &scripts {
            let passes: Vec<&str> = script.split(';').map(str::trim).collect();
            let at: Vec<usize> = (0..passes.len())
                .filter(|i| passes[*i].starts_with("opt_clean"))
                .collect();
            assert_eq!(at.len(), *cleans, "{script}");
            for i in &at {
                assert_eq!(passes[*i], "opt_clean", "{script}");
                assert_eq!(passes[i - 1], KEEP_NAMED_NETS, "{script}");
            }
            // The scan's copy: saved, marked, cleaned, written, and the saved design loaded
            // back, so the marks never reach the design the rest of the script works on.
            let scan = at[0];
            assert_eq!(
                passes[scan - 2],
                "design -save mununu_pre_clocks",
                "{script}"
            );
            assert!(passes[scan + 1].starts_with("write_json "), "{script}");
            assert_eq!(
                passes[scan + 2],
                "design -load mununu_pre_clocks",
                "{script}"
            );
            // The retry's: the last pass before the backend.
            if let Some(retry) = at.get(1) {
                assert!(passes[retry + 1].starts_with("write_btor "), "{script}");
            }
        }
    }

    /// The names on a BTOR2's `state` lines.
    fn x1229_state_names(btor2: &str) -> std::collections::BTreeSet<String> {
        btor2
            .lines()
            .filter_map(|l| {
                let mut t = l.split_whitespace();
                let (_, op, _, name) = (t.next()?, t.next()?, t.next()?, t.next()?);
                (op == "state").then(|| name.to_string())
            })
            .collect()
    }

    /// mununu#1229 — REPRODUCER. A second clock domain whose only flop is read by assertions
    /// alone is a second clock domain: the lift refuses the design, naming both clocks, and
    /// under the opt-in it reports two. On the parent the scan read a copy `opt_clean` had
    /// reduced to the output port's cone, counted one domain, and the lift went through with
    /// nothing said — while the BTOR2 held `mon`, stepping on the one implicit clock. Needs
    /// yosys ⇒ mununu-sva image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_x1229_a_clock_domain_only_assertions_read_is_refused_at_lift() {
        let yopts = |merge: bool| YosysOptions {
            top: Some("top".into()),
            merge_clock_domains: merge,
            ..Default::default()
        };
        let Err(err) = sv_to_btor2_with_blackboxes(X1229_ASSERTION_ONLY_DOMAIN, &yopts(false))
        else {
            panic!("a two-clock design must not lift as one clock");
        };
        assert!(
            err.message.contains("clk_a") && err.message.contains("clk_b"),
            "{}",
            err.message
        );
        let merged = sv_to_btor2_with_blackboxes(X1229_ASSERTION_ONLY_DOMAIN, &yopts(true))
            .expect("the explicit opt-in lifts it");
        let nets: Vec<&str> = merged
            .clock_domains
            .iter()
            .map(|d| d.net.as_str())
            .collect();
        assert_eq!(nets, ["clk_a", "clk_b"]);
        assert!(
            x1229_state_names(&merged.btor2).contains("mon"),
            "the model holds the flop the scan now counts:\n{}",
            merged.btor2
        );
    }

    /// mununu#1229 — the class, enumerated over what reads the storage of the second clock.
    /// The scan counts that domain exactly when the BTOR2 holds the storage, whatever reads it:
    /// the BTOR2 backend writes the cone of the output ports and of every net with a
    /// source-level name, and the scan's copy keeps the same. A case the model drops (the
    /// crossing flop cut away at its own net, a memory nothing reads, a register whose only
    /// name starts with `$`) is one clock and still lifts; a latch has no clock pin and is no
    /// cell of the scan (`e2e_a_latch_enabled_by_the_clock_level_withholds_its_violation` is
    /// its test). Each row was first run by hand with the yosys of `mununu-sva` on 2026-11-23.
    /// Needs yosys ⇒ mununu-sva image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_x1229_the_scan_counts_a_domain_exactly_when_the_model_holds_its_storage() {
        // Clock `clk_a` drives `seen`; the second clock's storage is the case.
        let design = |ports: &str, decls: &str, second: &str, tail: &str| {
            format!(
                "module top(input logic clk_a, input logic clk_b, input logic rst, \
                 input logic req{ports});
  logic seen;
  {decls}
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  {second}
  {tail}
endmodule
"
            )
        };
        let flop = |name: &str| {
            format!(
                "always_ff @(posedge clk_b)\n    if (rst) {name} <= 1'b0;\n    else {name} <= seen;"
            )
        };
        let fsm = "always_ff @(posedge clk_b)
    if (rst) st <= 2'd0;
    else case (st)
      2'd0: st <= seen ? 2'd1 : 2'd0;
      2'd1: st <= 2'd2;
      default: st <= 2'd0;
    endcase";
        let mem_ports = ", input logic [1:0] wa, input logic wd, output logic gnt";
        let mem_write = "always_ff @(posedge clk_b)\n    if (seen) m[wa] <= wd;";
        let driven_output = design(
            ", output logic gnt",
            "logic [1:0] st;",
            fsm,
            "assign gnt = (st == 2'd2);",
        );
        struct Case {
            reader: &'static str,
            src: String,
            cut: Option<&'static str>,
            /// The storage in question, and whether the BTOR2 holds a state of that name
            /// (`None`: not asked).
            storage: &'static str,
            in_model: Option<bool>,
            /// How many clock domains the scan counts.
            domains: usize,
        }
        let cases = [
            Case {
                reader: "an output port",
                src: driven_output.clone(),
                cut: None,
                storage: "st",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "only an assertion",
                src: X1229_ASSERTION_ONLY_DOMAIN.to_string(),
                cut: None,
                storage: "mon",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "only an assertion, in a design with no output port",
                src: design(
                    "",
                    "logic [1:0] st;",
                    fsm,
                    "a_st: assert property (@(posedge clk_b) st != 2'd3);",
                ),
                cut: None,
                storage: "st",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "nothing: the flop has a name and no reader",
                src: design(
                    ", output logic gnt",
                    "logic dead;",
                    &flop("dead"),
                    "assign gnt = seen;",
                ),
                cut: None,
                storage: "dead",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "an output port that a cut point replaced",
                src: driven_output.clone(),
                cut: Some("gnt"),
                storage: "st",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "the second domain, across a cut point on the first domain's flop",
                src: driven_output,
                cut: Some("seen"),
                storage: "seen",
                in_model: Some(false),
                domains: 1,
            },
            Case {
                reader: "a named net behind a memory, read by an assertion",
                src: X1229_MEMORY_BEHIND_A_NAMED_NET.to_string(),
                cut: None,
                storage: "m",
                in_model: Some(true),
                domains: 2,
            },
            Case {
                reader: "nothing: a memory has no name of its own to keep it",
                src: design(mem_ports, "logic m [4];", mem_write, "assign gnt = seen;"),
                cut: None,
                storage: "m",
                in_model: Some(false),
                domains: 1,
            },
            Case {
                reader: "nothing, and the register's only name starts with `$`",
                src: design(
                    ", output logic gnt",
                    "logic \\$mon ;",
                    &flop("\\$mon "),
                    "assign gnt = seen;",
                ),
                cut: None,
                storage: "$mon",
                in_model: Some(false),
                domains: 1,
            },
            Case {
                reader: "a latch: no clock pin, so no cell of the scan",
                src: "\
module top(input logic clk_a, input logic en_b, input logic rst, input logic req,
           output logic gnt);
  logic seen, held;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_latch
    if (en_b) held = seen;
  assign gnt = seen;
endmodule
"
                .to_string(),
                cut: None,
                // The model holds it as a state with no name of its own (`held` names the
                // value it reads as), so the row pins the count alone.
                storage: "held",
                in_model: None,
                domains: 1,
            },
        ];
        for c in &cases {
            let yopts = |merge: bool| YosysOptions {
                top: Some("top".into()),
                merge_clock_domains: merge,
                cutpoint_signals: c.cut.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            };
            let merged = sv_to_btor2_with_blackboxes(&c.src, &yopts(true))
                .unwrap_or_else(|e| panic!("{}: the opt-in lifts: {}", c.reader, e.message));
            let states = x1229_state_names(&merged.btor2);
            if let Some(in_model) = c.in_model {
                assert_eq!(
                    states.contains(c.storage),
                    in_model,
                    "{}: `{}` among the model's states {states:?}",
                    c.reader,
                    c.storage
                );
            }
            assert_eq!(
                merged.clock_domains.len(),
                c.domains,
                "{}: {:?}",
                c.reader,
                merged.clock_domains
            );
            // Without the opt-in: refused exactly when there is a second domain.
            let plain = sv_to_btor2_with_blackboxes(&c.src, &yopts(false));
            assert_eq!(
                plain.is_err(),
                c.domains > 1,
                "{}: {:?}",
                c.reader,
                plain.map(|l| l.clock_domains).map_err(|e| e.message)
            );
        }
    }

    /// mununu#1229, the retry: the backend-loop retry's script, run by the real yosys on a
    /// design with a register and a memory no output port reads, writes the states the lift's
    /// own script writes. On the parent its bare `opt_clean` dropped them from the model (16 of
    /// the 222 registers of OpenTitan `csrng`, where the retry is taken:
    /// `e2e_opentitan_ip_csrng_full` pins the count). Needs yosys ⇒ mununu-sva image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_x1229_the_backend_loop_retry_writes_every_register_of_the_first_script() {
        let yosys = locate_yosys().expect("yosys");
        let loop_err = "ERROR: Found topological loop while processing cell $1. Active cells:\n";
        for (case, src, storage) in [
            ("flop", X1229_ASSERTION_ONLY_DOMAIN, "mon"),
            ("memory", X1229_MEMORY_BEHIND_A_NAMED_NET, "m"),
        ] {
            let tmp = TempDir::new("mununu-yosys").expect("a staging directory");
            let yopts = YosysOptions {
                top: Some("top".into()),
                merge_clock_domains: true,
                ..Default::default()
            };
            let plan = plan_lift(src, &yopts, tmp.path()).expect("a plan");
            stage_lift(&plan).expect("staged");
            let mut states = Vec::new();
            let retry = backend_loop_retry_script(&plan.script, loop_err).expect("a loop retries");
            for script in [&plan.script, &retry] {
                let out = run_lift_script(&yosys, &plan, script).expect("yosys runs");
                assert!(
                    out.status.success(),
                    "{case}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let btor2 = std::fs::read_to_string(&plan.btor_path).expect("the BTOR2");
                states.push(x1229_state_names(&btor2));
            }
            assert!(states[0].contains(storage), "{case}: {:?}", states[0]);
            assert_eq!(states[0], states[1], "{case}: first script vs retry");
        }
    }

    /// Roadmap B2 at the seam: a clock traced through an inverter or a buffer to a top input is
    /// a root; a gated (`$and`), divided (a flop's `Q`) or buffered-gated clock is derived; a
    /// black-box instance's output (a PLL) is a root. The ports' directions come from
    /// `port_directions`, as yosys writes them. Since mununu#1324 the buffered-gated clock is
    /// keyed on the gate's output (`gclk`, the net the buffer copies) with the written net in
    /// `through`, as a copy of an input is; before, on the written net `gclk_b`.
    #[test]
    fn clock_domains_marks_a_gated_or_divided_clock_as_derived() {
        let json = r#"{"modules": {"top": {
            "netnames": {
                "clk": {"hide_name": 0, "bits": [2]}, "en": {"hide_name": 0, "bits": [3]},
                "clk_n": {"hide_name": 0, "bits": [4]}, "gclk": {"hide_name": 0, "bits": [5]},
                "div": {"hide_name": 0, "bits": [6]}, "pll_out": {"hide_name": 0, "bits": [7]},
                "gclk_b": {"hide_name": 0, "bits": [8]}
            },
            "cells": {
                "inv": {"type": "$not", "port_directions": {"A": "input", "Y": "output"},
                        "connections": {"A": [2], "Y": [4]}},
                "gate": {"type": "$and", "port_directions": {"A": "input", "B": "input", "Y": "output"},
                         "connections": {"A": [2], "B": [3], "Y": [5]}},
                "buf": {"type": "$buf", "port_directions": {"A": "input", "Y": "output"},
                        "connections": {"A": [5], "Y": [8]}},
                "divider": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                            "port_directions": {"CLK": "input", "D": "input", "Q": "output"},
                            "connections": {"CLK": [2], "D": [9], "Q": [6]}},
                "pll": {"type": "EHXPLLL", "port_directions": {"CLKI": "input", "CLKOP": "output"},
                        "connections": {"CLKI": [2], "CLKOP": [7]}},
                "on_inv": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                           "connections": {"CLK": [4], "D": [9], "Q": [10]}},
                "on_gate": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                            "connections": {"CLK": [8], "D": [9], "Q": [11]}},
                "on_div": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                           "connections": {"CLK": [6], "D": [9], "Q": [12]}},
                "on_pll": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"},
                           "connections": {"CLK": [7], "D": [9], "Q": [13]}}
            }
        }}}"#;
        let derived: Vec<(String, Option<String>)> = clock_domains(json)
            .into_iter()
            .map(|d| {
                let derived = d.derived_from().map(str::to_string);
                (d.net, derived)
            })
            .collect();
        assert_eq!(
            derived,
            vec![
                ("clk".to_string(), None),
                ("clk_n".to_string(), None),
                ("div".to_string(), Some("$dff".to_string())),
                ("gclk".to_string(), Some("$and".to_string())),
                ("pll_out".to_string(), None),
            ]
        );
    }

    /// mununu#1148 — the netlist the clock scan reads (`write_json` after `delete =A:…;
    /// cutpoint -blackbox; flatten; opt_clean`), captured in `mununu-sva` on 2026-11-20 from a
    /// seven-line top clocking one flop on the output of a `prim_clock_gating` instance: with
    /// the gate a `(* mununu_missing_module *)` stub, deleted after the hierarchy snapshot, the
    /// cell stays under its own type with NO `port_directions` and `gclk` has no driver.
    const MISSING_MODULE_CLOCK_GATE_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[6]}},"u_cg":{"type":"prim_clock_gating","parameters":{},"connections":{"clk_i":[2],"clk_o":[7],"en_i":[3]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[4]},"en":{"hide_name":0,"bits":[3]},"gclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[5]},"r":{"hide_name":0,"bits":[6]}}}}}"#;

    /// mununu#1180 — the stub as the hierarchy snapshot of the same lift declares it (trimmed to
    /// what the scan reads): the snapshot is taken before the stub is deleted, so it is where
    /// the directions of the cell's ports are.
    const MISSING_MODULE_CLOCK_GATE_HIERARCHY: &str = r#"{"modules":{"prim_clock_gating":{"attributes":{"mununu_missing_module":"1"},"ports":{"clk_i":{"direction":"input"},"en_i":{"direction":"input"},"clk_o":{"direction":"output"}}}}}"#;

    /// The same design with the gate a declared (empty) black box: `cutpoint -blackbox` removes
    /// the cell and drives `gclk` from `$anyseq`.
    const CUT_BLACK_BOX_CLOCK_GATE_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$auto$cutpoint.cc:141:execute$1":{"type":"$anyseq","parameters":{"WIDTH":"00000000000000000000000000000001"},"port_directions":{"Y":"output"},"connections":{"Y":[7]}},"$auto$cutpoint.cc:154:execute$3":{"type":"$scopeinfo","parameters":{"TYPE":"blackbox"},"port_directions":{},"connections":{}},"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[4]},"en":{"hide_name":0,"bits":[3]},"gclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[5]},"r":{"hide_name":0,"bits":[6]}}}}}"#;

    /// mununu#1148 — REPRODUCER on the shape the lift produces: the flop clocked by the deleted
    /// stub's output is named as rooted at that black box; the root clock's entry carries no
    /// root. Fails on the parent, which reads `gclk` as a root clock and says nothing.
    #[test]
    fn x1148_a_clock_rooted_at_a_black_box_output_is_named_in_the_description() {
        let domains = scan_with_hierarchy(
            MISSING_MODULE_CLOCK_GATE_NETLIST,
            MISSING_MODULE_CLOCK_GATE_HIERARCHY,
        );
        let text = describe_clock_domains(&domains);
        assert!(
            text.contains("gclk (posedge, 1 cell, rooted at black box `prim_clock_gating`)"),
            "{text}"
        );
        assert!(text.starts_with("clk (posedge, 1 cell), "), "{text}");
    }

    /// mununu#1148 — the roots of the two captured shapes, by kind: the deleted stub is a black
    /// box, the cut one a cut net, and neither is a derived domain the lift refuses as logic
    /// (the cut shape was refused as "driven by `$anyseq`" before — a PLL-clocked design
    /// included).
    #[test]
    fn the_two_black_box_shapes_are_free_roots_not_derived_domains() {
        let stub = scan_with_hierarchy(
            MISSING_MODULE_CLOCK_GATE_NETLIST,
            MISSING_MODULE_CLOCK_GATE_HIERARCHY,
        );
        let gated = stub.iter().find(|d| d.net == "gclk").expect("gclk");
        assert_eq!(gated.root, ClockRoot::BlackBox("prim_clock_gating".into()));
        // mununu#1180 — without the snapshot nothing says which port drives: the root is the
        // port of a black box, not its output.
        let undeclared = clock_domains(MISSING_MODULE_CLOCK_GATE_NETLIST);
        let gated_undeclared = undeclared.iter().find(|d| d.net == "gclk").expect("gclk");
        assert_eq!(
            gated_undeclared.root,
            ClockRoot::BlackBoxPort(vec!["prim_clock_gating".into()])
        );
        assert_eq!(gated.derived_from(), None);
        let clk = stub.iter().find(|d| d.net == "clk").expect("clk");
        assert_eq!(clk.root, ClockRoot::Input);
        let cut = clock_domains(CUT_BLACK_BOX_CLOCK_GATE_NETLIST);
        let gated = cut.iter().find(|d| d.net == "gclk").expect("gclk");
        assert_eq!(gated.root, ClockRoot::Cut);
        assert!(
            describe_clock_domains(&cut).contains("gclk (posedge, 1 cell, rooted at a cut net"),
            "{}",
            describe_clock_domains(&cut)
        );
        for domains in [&stub, &cut] {
            assert!(
                refuse_merged_clock_domains(domains, &YosysOptions::default(), MergeOptIn::Offered)
                    .is_err(),
                "two domains are still two domains"
            );
            let only_gated: Vec<ClockDomain> = domains
                .iter()
                .filter(|d| d.net == "gclk")
                .cloned()
                .collect();
            let err = refuse_merged_clock_domains(
                &only_gated,
                &YosysOptions::default(),
                MergeOptIn::Offered,
            )
            .expect_err("a free root is refused like a derived clock unless merged");
            assert!(
                err.message.contains("`gclk`") && err.message.contains("--merge-clock-domains"),
                "{}",
                err.message
            );
            assert!(
                err.message.contains("black box `prim_clock_gating`")
                    || err.message.contains("a cut net"),
                "{}",
                err.message
            );
            // mununu#1181 — the opt-in accepts the lockstep model on every verb; the lift
            // result carries the root and the verb reports it.
            let merged = YosysOptions {
                merge_clock_domains: true,
                ..Default::default()
            };
            refuse_merged_clock_domains(&only_gated, &merged, MergeOptIn::Offered)
                .expect("the opt-in accepts the lockstep model");
        }
    }

    /// mununu#1181 — the entry that returns the model alone has nowhere to say that clock
    /// domains were merged, so it refuses the opt-in before any tool runs; the entry that
    /// returns the domains is the one a verb with the opt-in lifts through.
    #[test]
    fn x1181_every_model_only_lift_refuses_the_merge_opt_in() {
        const SV: &str = "module m(input clk, input d, output reg q);\n  always @(posedge clk) q <= d;\nendmodule\n";
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        // One row per entry that calls the flatten lift and returns no `clock_domains`; the
        // fourth caller, `sv_to_btor2_with_blackboxes`, returns them and is the one that merges.
        // mununu#1191 — and the per-module lift's two entries, which return models alone too.
        let refusals = [
            ("sv_to_btor2", sv_to_btor2(SV, &merged).err()),
            (
                "sv_discover_state_cells",
                sv_discover_state_cells(SV, &merged).err(),
            ),
            (
                "translate_sv",
                translate_sv(SV, &AdapterOptions::default(), &merged).err(),
            ),
            (
                "translate_sv_per_module",
                translate_sv_per_module(SV, &AdapterOptions::default(), &merged).err(),
            ),
            (
                "translate_sv_per_module_with_connectivity",
                translate_sv_per_module_with_connectivity(SV, &AdapterOptions::default(), &merged)
                    .err(),
            ),
        ];
        for (entry, err) in refusals {
            let err = err.unwrap_or_else(|| panic!("{entry} lifted under the merge opt-in"));
            assert!(
                err.message.contains("returns the model alone")
                    && err.message.contains("a mununu defect"),
                "{entry}: {}",
                err.message
            );
        }
    }

    /// One domain per refused shape of the clock scan: every root kind the lift refuses on its
    /// own, and two input clocks. The match is exhaustive over `ClockRoot`, so a new root kind
    /// is a compile error here until it has a row.
    fn every_refused_clock_shape() -> Vec<(&'static str, Vec<ClockDomain>)> {
        let on = |net: &str, root: ClockRoot| ClockDomain {
            net: net.into(),
            posedge: true,
            cells: 1,
            root,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        };
        let roots = [
            ClockRoot::Input,
            ClockRoot::Derived("$and".into()),
            ClockRoot::Undriven,
            tied("0", "q"),
            ClockRoot::BlackBox("pll".into()),
            port_of(&["pad"]),
            several(&["$and", "osc"]),
            ClockRoot::Cut,
        ];
        let mut shapes = vec![(
            "two input clocks",
            vec![on("clk_a", ClockRoot::Input), on("clk_b", ClockRoot::Input)],
        )];
        for root in roots {
            let name = match &root {
                // One input clock is the shape that lifts: no row.
                ClockRoot::Input => continue,
                // mununu#1256, mununu#1487 — the domains of a lift with a second run lift too.
                ClockRoot::InputBothEdges { .. } | ClockRoot::InputTicked => continue,
                ClockRoot::Derived(_) => "a derived clock",
                ClockRoot::Undriven => "an undriven clock",
                ClockRoot::Constant { .. } => "a constant clock",
                ClockRoot::BlackBox(_) => "a black box's output",
                ClockRoot::BlackBoxPort(_) => "a port of a black box",
                ClockRoot::MultiDriven(_) => "several drivers",
                ClockRoot::Cut => "a cut net",
            };
            shapes.push((name, vec![on("pclk", root)]));
        }
        shapes
    }

    /// mununu#1181 — a clock refusal names the opt-in in the terms of the surface that reads it
    /// (failure-paths rule 5). Every refused shape, on both kinds of entry: behind a verb that
    /// takes the flag the last sentence names the flag, the verbs it is on and its API field;
    /// behind an entry that returns the model alone (`sv discover`, `/translate`,
    /// `verify project`, `context import`), which has no such flag, it says
    /// first that this operation has none, and nothing else differs. Which verbs the sentence
    /// names is checked against the verbs' definitions by the policy tests
    /// `every_flag_a_message_names_is_on_the_verb_that_produced_it` (each one takes the flag)
    /// and `the_clock_refusal_names_every_verb_that_takes_the_merge_flag` (none is left out).
    #[test]
    fn x1181_a_clock_refusal_names_the_opt_in_where_the_caller_can_take_it() {
        let shapes = every_refused_clock_shape();
        assert_eq!(shapes.len(), 8, "two input clocks and seven refused roots");
        for (shape, domains) in shapes {
            let refusal = |opt_in| {
                refuse_merged_clock_domains(&domains, &YosysOptions::default(), opt_in)
                    .err()
                    .unwrap_or_else(|| panic!("{shape}: lifted without the opt-in"))
                    .message
            };
            let offered = refusal(MergeOptIn::Offered);
            let not_offered = refusal(MergeOptIn::NotOffered);
            for message in [&offered, &not_offered] {
                assert!(
                    message.contains("`--merge-clock-domains`")
                        && message.contains("`lift.merge_clock_domains`"),
                    "{shape}: {message}"
                );
            }
            assert!(
                !offered.contains(MERGE_NOT_OFFERED_HERE),
                "{shape}: a verb that takes the flag was told it has no opt-in: {offered}"
            );
            assert_eq!(
                not_offered.matches(MERGE_NOT_OFFERED_HERE).count(),
                1,
                "{shape}: a surface without the flag is told so, once: {not_offered}"
            );
            // The two differ in that clause alone: what is wrong, the design-side remedy and
            // where the flag is do not depend on who asked.
            assert_eq!(
                not_offered.replace(MERGE_NOT_OFFERED_HERE, ""),
                offered,
                "{shape}"
            );
            let merged = YosysOptions {
                merge_clock_domains: true,
                ..Default::default()
            };
            refuse_merged_clock_domains(&domains, &merged, MergeOptIn::Offered)
                .unwrap_or_else(|e| panic!("{shape}: refused under the opt-in: {}", e.message));
        }
    }

    /// mununu#1181 — the same through the real entries: each of the three that return the model
    /// alone refuses a two-clock design saying this operation has no opt-in, and the entry the
    /// verbs lift through does not say so. Pins which entry passes which [`MergeOptIn`]. Needs
    /// yosys ⇒ mununu-sva image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_x1181_a_model_only_lift_says_it_has_no_merge_opt_in() {
        const TWO_CLOCKS: &str = "\
module cdc (input logic clk_src, input logic clk_dst, input logic d, output logic q);
  logic a, b;
  always_ff @(posedge clk_src) a <= d;
  always_ff @(posedge clk_dst) b <= a;
  always_ff @(posedge clk_dst) q <= b;
endmodule
";
        let yopts = YosysOptions::default();
        let model_only = [
            ("sv_to_btor2", sv_to_btor2(TWO_CLOCKS, &yopts).err()),
            (
                "sv_discover_state_cells",
                sv_discover_state_cells(TWO_CLOCKS, &yopts).err(),
            ),
            (
                "translate_sv",
                translate_sv(TWO_CLOCKS, &AdapterOptions::default(), &yopts).err(),
            ),
        ];
        for (entry, err) in model_only {
            let message = err
                .unwrap_or_else(|| panic!("{entry} lifted two clock domains as one"))
                .message;
            assert!(message.contains("2 clock domains"), "{entry}: {message}");
            assert!(
                message.contains(MERGE_NOT_OFFERED_HERE)
                    && message.contains("`--merge-clock-domains`"),
                "{entry} has no merge flag and does not say so: {message}"
            );
        }
        let reporting = sv_to_btor2_with_blackboxes(TWO_CLOCKS, &yopts)
            .err()
            .expect("refused without the opt-in")
            .message;
        assert!(reporting.contains("`--merge-clock-domains`"), "{reporting}");
        assert!(!reporting.contains(MERGE_NOT_OFFERED_HERE), "{reporting}");
    }

    /// mununu#1148 / mununu#1180 — every kind of root the walk returns, on one hand netlist: an
    /// input, an `$and` (derived), a `$dff` (derived), a `$anyseq` (cut), a cell of unknown type
    /// whose declared output the net is on (black box), an undriven net, an inverter in front of
    /// each of the last two, a cell of unknown type with no declaration (a port that may drive),
    /// two cell outputs on one bit (several drivers) and a constant; the match is exhaustive
    /// over `ClockRoot`.
    #[test]
    fn every_clock_root_kind_is_classified_and_described() {
        let json = r#"{"modules": {"top": {
            "ports": {"clk": {"direction": "input", "bits": [2]}, "en": {"direction": "input", "bits": [3]}, "io": {"direction": "inout", "bits": [11]}},
            "netnames": {"clk": {"hide_name": 0, "bits": [2]}, "gated": {"hide_name": 0, "bits": [4]}, "io": {"hide_name": 0, "bits": [11]},
                         "div": {"hide_name": 0, "bits": [5]}, "cut": {"hide_name": 0, "bits": [6]},
                         "bb": {"hide_name": 0, "bits": [7]}, "bb_n": {"hide_name": 0, "bits": [8]},
                         "none": {"hide_name": 0, "bits": [9]}, "none_n": {"hide_name": 0, "bits": [10]},
                         "port": {"hide_name": 0, "bits": [12]}, "multi": {"hide_name": 0, "bits": [13]},
                         "tied_q": {"hide_name": 0, "bits": [29]}},
            "cells": {
                "g": {"type": "$and", "port_directions": {"A": "input", "B": "input", "Y": "output"}, "connections": {"A": [2], "B": [3], "Y": [4]}},
                "dv": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "port_directions": {"CLK": "input", "D": "input", "Q": "output"}, "connections": {"CLK": [2], "D": [5], "Q": [5]}},
                "c": {"type": "$anyseq", "port_directions": {"Y": "output"}, "connections": {"Y": [6]}},
                "u": {"type": "pll_wrap", "connections": {"i": [2], "o": [7]}},
                "inv1": {"type": "$not", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [7], "Y": [8]}},
                "inv2": {"type": "$not", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [9], "Y": [10]}},
                "f0": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [2], "D": [3], "Q": [20]}},
                "f1": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [4], "D": [3], "Q": [21]}},
                "f2": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [5], "D": [3], "Q": [22]}},
                "f3": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [6], "D": [3], "Q": [23]}},
                "f4": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [8], "D": [3], "Q": [24]}},
                "f5": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [10], "D": [3], "Q": [25]}},
                "f6": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [11], "D": [3], "Q": [26]}},
                "p": {"type": "pad_wrap", "connections": {"io": [12]}},
                "m1": {"type": "$and", "port_directions": {"A": "input", "B": "input", "Y": "output"}, "connections": {"A": [2], "B": [3], "Y": [13]}},
                "m2": {"type": "osc_wrap", "port_directions": {"o": "output"}, "connections": {"o": [13]}},
                "f7": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [12], "D": [3], "Q": [27]}},
                "f8": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": [13], "D": [3], "Q": [28]}},
                "f9": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": ["0"], "D": [3], "Q": [29]}}
            }
        }}}"#;
        // `pll_wrap` is declared (its `o` is an output); `pad_wrap` is not.
        let hier = r#"{"modules": {"pll_wrap": {"ports": {"i": {"direction": "input"}, "o": {"direction": "output"}}}}}"#;
        let domains = scan_with_hierarchy(json, hier);
        let root = |net: &str| {
            domains
                .iter()
                .find(|d| d.net == net)
                .expect(net)
                .root
                .clone()
        };
        assert_eq!(root("clk"), ClockRoot::Input);
        assert_eq!(
            root("io"),
            ClockRoot::Input,
            "an inout port is a clock the design receives"
        );
        assert_eq!(root("gated"), ClockRoot::Derived("$and".into()));
        assert_eq!(root("div"), ClockRoot::Derived("$dff".into()));
        assert_eq!(root("cut"), ClockRoot::Cut);
        assert_eq!(root("bb_n"), ClockRoot::BlackBox("pll_wrap".into()));
        assert_eq!(root("none_n"), ClockRoot::Undriven);
        assert_eq!(
            root("port"),
            ClockRoot::BlackBoxPort(vec!["pad_wrap".into()])
        );
        assert_eq!(
            root("multi"),
            ClockRoot::MultiDriven(vec!["$and".into(), "osc_wrap".into()])
        );
        assert_eq!(
            root("1'b0"),
            ClockRoot::Constant {
                value: "0".into(),
                register: "tied_q".into()
            }
        );
        let text = describe_clock_domains(&domains);
        for d in &domains {
            let cells = format!("{} cell{}", d.cells, if d.cells == 1 { "" } else { "s" });
            let expected = match &d.root {
                ClockRoot::Input => format!("{} (posedge, {cells})", d.net),
                ClockRoot::InputBothEdges { .. } | ClockRoot::InputTicked => {
                    unreachable!("the scan roots no domain there: the flattened lift does")
                }
                ClockRoot::Undriven => format!("{} (posedge, {cells}, undriven)", d.net),
                // mununu#1324 — the gate `clk & en` passes the listed `clk` onto its rising
                // edge; the divider's output edge is no input's.
                ClockRoot::Derived(t) if t == "$and" => {
                    assert_eq!(d.passes, vec!["posedge clk".to_string()], "{}", d.net);
                    format!(
                        "{} (posedge, {cells}, derived: driven by `{t}`, on `posedge clk` while the gate passes)",
                        d.net
                    )
                }
                ClockRoot::Derived(t) => {
                    assert!(d.passes.is_empty(), "{}", d.net);
                    format!("{} (posedge, {cells}, derived: driven by `{t}`)", d.net)
                }
                ClockRoot::BlackBox(t) => {
                    format!("{} (posedge, {cells}, rooted at black box `{t}`)", d.net)
                }
                ClockRoot::Cut => format!(
                    "{} (posedge, {cells}, rooted at a cut net (a black-box output or a cut point))",
                    d.net
                ),
                ClockRoot::BlackBoxPort(t) => format!(
                    "{} (posedge, {cells}, on a port of black box {}, which may drive it)",
                    d.net,
                    quoted_list(t)
                ),
                ClockRoot::MultiDriven(t) => format!(
                    "{} (posedge, {cells}, driven by more than one cell: {})",
                    d.net,
                    quoted_list(t)
                ),
                ClockRoot::Constant { value, register } => format!(
                    "{} (posedge, {cells}, tied to constant {value}: never ticks; clocks `{register}`)",
                    d.net
                ),
            };
            assert!(text.contains(&expected), "{expected} not in {text}");
            assert_eq!(
                d.is_free_source(),
                !matches!(d.root, ClockRoot::Input | ClockRoot::Derived(_))
            );
        }
    }

    // mununu#1180 — the netlists the clock scan reads for the class's open shapes, captured in
    // `mununu-sva` on 2026-11-22 with the lift's own script. Each top clocks `r` on its input
    // `clk` and `q` on the net in question; the netlists are trimmed to the fields the scan
    // reads, and each comes with the modules of the same lift's hierarchy snapshot (where a
    // `(* mununu_missing_module *)` stub's port directions are — the flat cell has none).

    /// `wire c = 1'b0; always @(posedge c) q <= d;` — the flop's `CLK` is the constant bit `"0"`.
    const CONSTANT_LOW_CLOCK_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":["0"],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}}},"netnames":{"c":{"hide_name":0,"bits":["0"]},"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;

    /// `leaf u(.ck(1'b1), …)` with the flop inside `leaf` — after `flatten`, `CLK` is `"1"`.
    const CONSTANT_HIGH_CLOCK_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}},"$driver$u.q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":["1"],"D":[3],"Q":[4]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]},"u.ck":{"hide_name":0,"bits":["1"]},"u.d":{"hide_name":0,"bits":[3]},"u.q":{"hide_name":0,"bits":[4]}}}}}"#;

    /// Stub `pll` drives `pclk` (its `clk_o`), stub `mon` reads it (its `clk_i`).
    const STUB_DRIVER_AND_READER_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]},"ok":{"direction":"output","bits":[6]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}},"u_mon":{"type":"mon","connections":{"clk_i":[7],"ok_o":[6]}},"u_pll":{"type":"pll","connections":{"clk_o":[7],"ref_i":[2]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"ok":{"hide_name":0,"bits":[6]},"pclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;
    const STUB_DRIVER_AND_READER_HIERARCHY: &str = r#"{"modules":{"mon":{"attributes":{"mununu_missing_module":"1"},"ports":{"clk_i":{"direction":"input"},"ok_o":{"direction":"output"}}},"pll":{"attributes":{"mununu_missing_module":"1"},"ports":{"ref_i":{"direction":"input"},"clk_o":{"direction":"output"}}}}}"#;

    /// Nothing drives `nclk`; stub `mon` reads it.
    const STUB_READER_ONLY_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]},"ok":{"direction":"output","bits":[6]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}},"u_mon":{"type":"mon","connections":{"clk_i":[7],"ok_o":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"nclk":{"hide_name":0,"bits":[7]},"ok":{"hide_name":0,"bits":[6]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;
    const STUB_READER_ONLY_HIERARCHY: &str = r#"{"modules":{"mon":{"attributes":{"mununu_missing_module":"1"},"ports":{"clk_i":{"direction":"input"},"ok_o":{"direction":"output"}}}}}"#;

    /// `pclk` on the `inout io` of a declared (empty) black box `pad`: `cutpoint -blackbox`
    /// removes the cell and drives the net from `$anyseq` (the `pad` module itself stays in the
    /// netlist, with no cells).
    const DECLARED_INOUT_BLACK_BOX_NETLIST: &str = r#"{"modules":{"pad":{"ports":{"io":{"direction":"inout","bits":[2]},"oe":{"direction":"input","bits":[3]}},"cells":{},"netnames":{"io":{"hide_name":0,"bits":[2]},"oe":{"hide_name":0,"bits":[3]}}},"top":{"ports":{"clk":{"direction":"input","bits":[2]},"oe":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$auto$cutpoint.cc:141:execute$1":{"type":"$anyseq","port_directions":{"Y":"output"},"connections":{"Y":[7]}},"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[4]},"oe":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[5]},"r":{"hide_name":0,"bits":[6]}}}}}"#;
    const DECLARED_INOUT_BLACK_BOX_HIERARCHY: &str = r#"{"modules":{"pad":{"attributes":{"blackbox":"00000000000000000000000000000001"},"ports":{"io":{"direction":"inout"},"oe":{"direction":"input"}}}}}"#;

    /// The same `pad` as a `(* mununu_missing_module *)` stub: the cell stays, `pclk` on its
    /// `io`.
    const STUB_INOUT_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"oe":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[6]}},"u_pad":{"type":"pad","connections":{"io":[7],"oe":[3]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[4]},"oe":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[5]},"r":{"hide_name":0,"bits":[6]}}}}}"#;
    const STUB_INOUT_HIERARCHY: &str = r#"{"modules":{"pad":{"attributes":{"mununu_missing_module":"1"},"ports":{"io":{"direction":"inout"},"oe":{"direction":"input"}}}}}"#;

    /// Two stubs, `osc` and `pll`, each with its `clk_o` on `pclk`.
    const TWO_STUB_DRIVERS_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}},"u_osc":{"type":"osc","connections":{"clk_o":[6]}},"u_pll":{"type":"pll","connections":{"clk_o":[6],"ref_i":[2]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[6]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;
    const TWO_STUB_DRIVERS_HIERARCHY: &str = r#"{"modules":{"osc":{"attributes":{"mununu_missing_module":"1"},"ports":{"clk_o":{"direction":"output"}}},"pll":{"attributes":{"mununu_missing_module":"1"},"ports":{"ref_i":{"direction":"input"},"clk_o":{"direction":"output"}}}}}"#;

    /// `assign pclk = clk & en;` and stub `osc`'s `clk_o` on the same net.
    const LOGIC_AND_STUB_DRIVERS_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"type":"$and","port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[3],"Y":[7]}},"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[6]}},"u_osc":{"type":"osc","connections":{"clk_o":[7]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[4]},"en":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[7]},"q":{"hide_name":0,"bits":[5]},"r":{"hide_name":0,"bits":[6]}}}}}"#;
    const LOGIC_AND_STUB_DRIVERS_HIERARCHY: &str = r#"{"modules":{"osc":{"attributes":{"mununu_missing_module":"1"},"ports":{"clk_o":{"direction":"output"}}}}}"#;

    /// Two declared (empty) black boxes on `pclk`: two `$anyseq` cells on one bit.
    const TWO_CUT_DRIVERS_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$auto$cutpoint.cc:141:execute$1":{"type":"$anyseq","port_directions":{"Y":"output"},"connections":{"Y":[6]}},"$auto$cutpoint.cc:141:execute$4":{"type":"$anyseq","port_directions":{"Y":"output"},"connections":{"Y":[6]}},"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[6]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;

    /// Stub `pll` instantiated as `pll #(.DIV(4)) u_pll(…)`: the flat cell's type and the
    /// snapshot's module are both the plain name `pll` (a stub is a black box, never
    /// specialised per parameter set).
    const PARAMETRISED_STUB_NETLIST: &str = r#"{"modules":{"top":{"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$driver$q":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[3],"Q":[4]}},"$driver$r":{"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[5]}},"u_pll":{"type":"pll","connections":{"clk_o":[6],"ref_i":[2]}}},"netnames":{"clk":{"hide_name":0,"bits":[2]},"d":{"hide_name":0,"bits":[3]},"pclk":{"hide_name":0,"bits":[6]},"q":{"hide_name":0,"bits":[4]},"r":{"hide_name":0,"bits":[5]}}}}}"#;
    const PARAMETRISED_STUB_HIERARCHY: &str = r#"{"modules":{"pll":{"attributes":{"mununu_missing_module":"1"},"ports":{"ref_i":{"direction":"input"},"clk_o":{"direction":"output"}}}}}"#;

    fn port_of(types: &[&str]) -> ClockRoot {
        ClockRoot::BlackBoxPort(types.iter().map(|t| t.to_string()).collect())
    }

    fn several(types: &[&str]) -> ClockRoot {
        ClockRoot::MultiDriven(types.iter().map(|t| t.to_string()).collect())
    }

    fn tied(value: &str, register: &str) -> ClockRoot {
        ClockRoot::Constant {
            value: value.into(),
            register: register.into(),
        }
    }

    /// mununu#1180 — REPRODUCER: a flop whose clock pin is tied to a constant is a domain, named
    /// and refused. Fails on the parent, where the scan dropped a clock bit that is not a net:
    /// one domain (`clk`), nothing refused, and the flop that never ticks lifted as if it did.
    #[test]
    fn x1180_a_flop_on_a_constant_clock_is_a_domain_and_is_refused() {
        let domains = clock_domains(CONSTANT_LOW_CLOCK_NETLIST);
        assert!(
            domains.iter().any(|d| d.net == "1'b0" && d.cells == 1),
            "the constant clock is a domain: {}",
            describe_clock_domains(&domains)
        );
        let tied_only: Vec<ClockDomain> = domains
            .iter()
            .filter(|d| d.net == "1'b0")
            .cloned()
            .collect();
        let err =
            refuse_merged_clock_domains(&tied_only, &YosysOptions::default(), MergeOptIn::Offered)
                .expect_err("a clock that never ticks is not the model's clock");
        assert!(
            err.message.contains("constant 0") && err.message.contains("`q`"),
            "{}",
            err.message
        );
    }

    /// mununu#1180 — the class's open rows, one per captured netlist, with the root the scan
    /// gives the lift (which has the hierarchy snapshot) and the root without a snapshot (the
    /// one-argument form: no stub directions, so a stub's port is one that may drive).
    #[test]
    fn x1180_every_open_clock_net_shape_is_classified_from_the_captured_netlists() {
        let black_box = |t: &str| ClockRoot::BlackBox(t.into());
        // (case, flat netlist, hierarchy, the net `q` is clocked on, root in the lift, root
        // with no snapshot)
        let cases: [(&str, &str, &str, &str, ClockRoot, ClockRoot); 10] = [
            (
                "constant low",
                CONSTANT_LOW_CLOCK_NETLIST,
                "",
                "1'b0",
                tied("0", "q"),
                tied("0", "q"),
            ),
            (
                "constant high, through a sub-instance",
                CONSTANT_HIGH_CLOCK_NETLIST,
                "",
                "1'b1",
                tied("1", "q"),
                tied("1", "q"),
            ),
            (
                "one stub drives, one stub reads",
                STUB_DRIVER_AND_READER_NETLIST,
                STUB_DRIVER_AND_READER_HIERARCHY,
                "pclk",
                black_box("pll"),
                port_of(&["mon", "pll"]),
            ),
            (
                "only a stub's input on the net",
                STUB_READER_ONLY_NETLIST,
                STUB_READER_ONLY_HIERARCHY,
                "nclk",
                ClockRoot::Undriven,
                port_of(&["mon"]),
            ),
            (
                "inout of a declared black box",
                DECLARED_INOUT_BLACK_BOX_NETLIST,
                DECLARED_INOUT_BLACK_BOX_HIERARCHY,
                "pclk",
                ClockRoot::Cut,
                ClockRoot::Cut,
            ),
            (
                "inout of a stub",
                STUB_INOUT_NETLIST,
                STUB_INOUT_HIERARCHY,
                "pclk",
                port_of(&["pad"]),
                port_of(&["pad"]),
            ),
            (
                "two stub outputs",
                TWO_STUB_DRIVERS_NETLIST,
                TWO_STUB_DRIVERS_HIERARCHY,
                "pclk",
                several(&["osc", "pll"]),
                port_of(&["osc", "pll"]),
            ),
            (
                "logic and a stub output",
                LOGIC_AND_STUB_DRIVERS_NETLIST,
                LOGIC_AND_STUB_DRIVERS_HIERARCHY,
                "pclk",
                several(&["$and", "osc"]),
                // With no direction for `osc`'s port the one known driver is the root.
                ClockRoot::Derived("$and".into()),
            ),
            (
                "two declared black boxes",
                TWO_CUT_DRIVERS_NETLIST,
                "",
                "pclk",
                ClockRoot::Cut,
                ClockRoot::Cut,
            ),
            (
                "a parametrised stub",
                PARAMETRISED_STUB_NETLIST,
                PARAMETRISED_STUB_HIERARCHY,
                "pclk",
                black_box("pll"),
                port_of(&["pll"]),
            ),
        ];
        for (case, flat, hier, net, in_the_lift, no_snapshot) in cases {
            for (what, domains, expected) in [
                ("in the lift", scan_with_hierarchy(flat, hier), &in_the_lift),
                ("with no snapshot", clock_domains(flat), &no_snapshot),
            ] {
                let text = describe_clock_domains(&domains);
                let d = domains
                    .iter()
                    .find(|d| d.net == net)
                    .unwrap_or_else(|| panic!("{case}, {what}: `{net}` is a domain: {text}"));
                assert_eq!(&d.root, expected, "{case}, {what}: {text}");
                assert_eq!(d.cells, 1, "{case}, {what}: {text}");
                let clk = domains
                    .iter()
                    .find(|d| d.net == "clk")
                    .unwrap_or_else(|| panic!("{case}, {what}: `clk` is a domain: {text}"));
                assert_eq!(clk.root, ClockRoot::Input, "{case}, {what}: {text}");
                assert_eq!(domains.len(), 2, "{case}, {what}: {text}");
            }
        }
    }

    /// mununu#1180 — the precedence `root_of` states: a top-level input wins over a port of
    /// unknown direction on the same net, with the snapshot or without it. The fixture is the
    /// captured inout-stub netlist with the pad and the flop moved from `pclk` onto `clk`. The
    /// design lifts by default as one input clock and nothing names `pad`: a decision, pinned
    /// so that a change to it is seen. (One known driver beside such a port is the "logic and
    /// a stub output" row of the table above, with no snapshot.)
    #[test]
    fn x1180_an_input_wins_over_a_port_of_unknown_direction() {
        let flat = STUB_INOUT_NETLIST
            .replace(
                r#""connections":{"CLK":[7],"#,
                r#""connections":{"CLK":[2],"#,
            )
            .replace(r#""io":[7]"#, r#""io":[2]"#);
        assert_ne!(flat, STUB_INOUT_NETLIST, "the fixture has the two sites");
        for (what, domains) in [
            (
                "in the lift",
                scan_with_hierarchy(&flat, STUB_INOUT_HIERARCHY),
            ),
            ("with no snapshot", clock_domains(&flat)),
        ] {
            let text = describe_clock_domains(&domains);
            assert_eq!(domains.len(), 1, "{what}: {text}");
            assert_eq!(domains[0].root, ClockRoot::Input, "{what}: {text}");
            assert_eq!(domains[0].cells, 2, "{what}: {text}");
            refuse_merged_clock_domains(&domains, &YosysOptions::default(), MergeOptIn::Offered)
                .unwrap_or_else(|e| panic!("{what}: an input clock lifts: {}", e.message));
        }
    }

    /// mununu#1180 — a cache hit classifies the clock roots from the snapshot it stored, as a
    /// fresh lift does from the one it wrote: the stub's declared `output` is the root. With the
    /// stored snapshot left out the same net is only "on a port", which is how this test would
    /// see a hit that forgot it. The default refusal applies to a hit as to a miss.
    #[test]
    fn x1180_a_cache_hit_classifies_the_roots_from_its_stored_snapshot() {
        let hit = |hier: &str| lift_cache::CachedLift {
            btor2: String::new(),
            hier_json: hier.to_string(),
            flat_netlist_json: PARAMETRISED_STUB_NETLIST.to_string(),
            staged_primary: String::new(),
            frontend_used: lift_cache::frontend_tag(SvFrontend::Slang).to_string(),
            backend_retry: None,
            memory_dump: String::new(),
        };
        let reported = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        let root_on_a_hit = |hier: &str| {
            let artifacts = artifacts_from_cached(hit(hier), &reported, MergeOptIn::Offered)
                .unwrap_or_else(|e| panic!("the opt-in lifts a hit: {}", e.message));
            assert_eq!(artifacts.cache, LiftCacheOutcome::Hit);
            artifacts
                .clock_domains
                .iter()
                .find(|d| d.net == "pclk")
                .map(|d| d.root.clone())
        };
        assert_eq!(
            root_on_a_hit(PARAMETRISED_STUB_HIERARCHY),
            Some(ClockRoot::BlackBox("pll".into()))
        );
        assert_eq!(root_on_a_hit(""), Some(port_of(&["pll"])));
        assert!(
            artifacts_from_cached(
                hit(PARAMETRISED_STUB_HIERARCHY),
                &YosysOptions::default(),
                MergeOptIn::Offered,
            )
            .is_err(),
            "a hit is refused by default as a fresh lift is"
        );
        // mununu#1217 — and so is a hit whose cut point names no net of the stored snapshot
        // (an entry an earlier build stored): the same refusal as on a fresh lift.
        let err = artifacts_from_cached(
            hit(r#"{"modules": {"top": {"cells": {}, "netnames": {"a_net": {"bits": [2]}}}}}"#),
            &YosysOptions {
                cutpoint_signals: vec!["no_such_net".to_string()],
                ..reported.clone()
            },
            MergeOptIn::Offered,
        )
        .err()
        .expect("a hit with a cut point of no net is refused");
        assert!(
            err.message.contains("`no_such_net` (no net of the design"),
            "{}",
            err.message
        );
    }

    /// mununu#1180 — which stub the scan names never follows the order of the cells: the same
    /// two-stub netlist with the instances renamed so the reader sorts last still names the
    /// driver (the parent kept the last cell read on the bit).
    #[test]
    fn x1180_the_root_does_not_follow_the_cell_order() {
        for (first, second) in [("a_pll", "z_mon"), ("z_pll", "a_mon")] {
            let flat = STUB_DRIVER_AND_READER_NETLIST
                .replace("u_pll", first)
                .replace("u_mon", second);
            let domains = scan_with_hierarchy(&flat, STUB_DRIVER_AND_READER_HIERARCHY);
            let pclk = domains.iter().find(|d| d.net == "pclk").expect("pclk");
            assert_eq!(pclk.root, ClockRoot::BlackBox("pll".into()), "{first}");
        }
        for (first, second) in [("a_osc", "z_pll"), ("z_osc", "a_pll")] {
            let flat = TWO_STUB_DRIVERS_NETLIST
                .replace("u_osc", first)
                .replace("u_pll", second);
            let domains = scan_with_hierarchy(&flat, TWO_STUB_DRIVERS_HIERARCHY);
            let pclk = domains.iter().find(|d| d.net == "pclk").expect("pclk");
            assert_eq!(pclk.root, several(&["osc", "pll"]), "{first}");
        }
    }

    /// mununu#1180 — the constant's domain names the first storage cell by name whatever the
    /// cell order, counts every cell on it, keeps the two constants and the two edges apart,
    /// and takes a memory port's clock too.
    #[test]
    fn x1180_a_constant_clock_domain_counts_its_cells_and_names_the_first() {
        let json = r#"{"modules": {"top": {
            "netnames": {"zq": {"hide_name": 0, "bits": [10]}, "aq": {"hide_name": 0, "bits": [11, 12]},
                         "hq": {"hide_name": 0, "bits": [13]}, "nq": {"hide_name": 0, "bits": [14]}},
            "cells": {
                "f_z": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": ["0"], "D": [3], "Q": [10]}},
                "f_a": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": ["0"], "D": [3, 3], "Q": [11, 12]}},
                "f_h": {"type": "$dff", "parameters": {"CLK_POLARITY": "1"}, "connections": {"CLK": ["1"], "D": [3], "Q": [13]}},
                "f_n": {"type": "$dff", "parameters": {"CLK_POLARITY": "0"}, "connections": {"CLK": ["0"], "D": [3], "Q": [14]}},
                "mem": {"type": "$mem_v2", "parameters": {"RD_CLK_ENABLE": "1", "RD_CLK_POLARITY": "1", "WR_CLK_ENABLE": "0", "WR_CLK_POLARITY": "1"},
                        "connections": {"RD_CLK": ["x"], "WR_CLK": ["x"]}}
            }
        }}}"#;
        let domains = clock_domains(json);
        let got: Vec<(String, bool, usize, ClockRoot)> = domains
            .iter()
            .map(|d| (d.net.clone(), d.posedge, d.cells, d.root.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("1'b0".to_string(), false, 1, tied("0", "nq")),
                ("1'b0".to_string(), true, 2, tied("0", "aq")),
                ("1'b1".to_string(), true, 1, tied("1", "hq")),
                ("1'bx".to_string(), true, 1, tied("x", "mem")),
            ]
        );
        assert_eq!(
            domains[1].subject(),
            "the clock of `aq`",
            "a constant is no net: the refusal points at a register"
        );
    }

    /// mununu#1180 — each new root is a free source: refused by default in its own words with a
    /// remedy, lifted under the opt-in (mununu#1181: on every verb, each of which reports it).
    #[test]
    fn x1180_each_new_root_is_refused_in_its_own_words_unless_merged() {
        let cases: [(ClockRoot, &str, &[&str]); 3] = [
            (
                tied("0", "q"),
                "1'b0",
                &[
                    "the clock of `q` is tied to constant 0, which has no edge",
                    "connect the clock in the RTL",
                ],
            ),
            (
                port_of(&["mon", "pad"]),
                "pclk",
                &[
                    "the clock net `pclk` is on a port of black box `mon`, `pad`",
                    "does not say that any of them drives it",
                    "provide the source of the cell that drives the clock",
                ],
            ),
            (
                several(&["$and", "osc"]),
                "pclk",
                &[
                    "the clock net `pclk` is driven by more than one cell (`$and`, `osc`)",
                    "leave one driver on the clock net",
                ],
            ),
        ];
        for (root, net, needles) in cases {
            let domains = vec![ClockDomain {
                net: net.into(),
                posedge: true,
                cells: 1,
                root: root.clone(),
                through: Vec::new(),
                passes: Vec::new(),
                names: Vec::new(),
            }];
            assert!(domains[0].is_free_source(), "{root:?}");
            assert_eq!(domains[0].derived_from(), None, "{root:?}");
            let err = refuse_merged_clock_domains(
                &domains,
                &YosysOptions::default(),
                MergeOptIn::Offered,
            )
            .expect_err("refused by default");
            for needle in needles {
                assert!(err.message.contains(needle), "{needle}: {}", err.message);
            }
            assert!(
                err.message.contains("`--merge-clock-domains`"),
                "{}",
                err.message
            );
            let merged = YosysOptions {
                merge_clock_domains: true,
                ..Default::default()
            };
            refuse_merged_clock_domains(&domains, &merged, MergeOptIn::Offered)
                .expect("the opt-in accepts the lockstep model");
        }
    }

    /// mununu#1180 — the open shapes through the real lift, from the sources the fixtures were
    /// captured from: each is refused by default in the words of its root, and lifts under the
    /// opt-in where the root is reported, with the root the table above expects "in the lift".
    /// Pins the yosys shapes (a constant on the clock pin survives the lift; a stub keeps its
    /// cell and its declaration reaches the hierarchy snapshot; a declared black box is cut).
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_every_open_clock_net_shape_is_classified_by_the_real_lift() {
        const BODY: &str = "\
  always @(posedge clk) r <= d;
  always @(posedge pclk) q <= d;
endmodule
";
        let stub = format!("(* {MISSING_MODULE_ATTR} *)");
        let top = |ports: &str, wiring: &str| {
            format!(
                "module top(input clk, input d, output reg q, output reg r{ports});\n{wiring}{BODY}"
            )
        };
        // (case, source, the net `q` is clocked on, its root, a phrase of the default refusal)
        let cases: Vec<(&str, String, &str, ClockRoot, &str)> = vec![
            (
                "constant low",
                top("", "  wire pclk = 1'b0;\n"),
                "1'b0",
                tied("0", "q"),
                "is tied to constant 0, which has no edge",
            ),
            (
                "one stub drives, one stub reads",
                format!(
                    "{stub}\nmodule pll(input ref_i, output clk_o);\nendmodule\n\
                     {stub}\nmodule mon(input clk_i, output ok_o);\nendmodule\n{}",
                    top(
                        ", output ok",
                        "  wire pclk;\n  pll u_pll(.ref_i(clk), .clk_o(pclk));\n  \
                         mon u_mon(.clk_i(pclk), .ok_o(ok));\n"
                    )
                ),
                "pclk",
                ClockRoot::BlackBox("pll".into()),
                "`pclk`",
            ),
            (
                "only a stub's input on the net",
                format!(
                    "{stub}\nmodule mon(input clk_i, output ok_o);\nendmodule\n{}",
                    top(
                        ", output ok",
                        "  wire pclk;\n  mon u_mon(.clk_i(pclk), .ok_o(ok));\n"
                    )
                ),
                "pclk",
                ClockRoot::Undriven,
                "`pclk`",
            ),
            (
                "inout of a declared black box",
                format!(
                    "module pad(inout io, input oe);\nendmodule\n{}",
                    top(
                        ", input oe",
                        "  wire pclk;\n  pad u_pad(.io(pclk), .oe(oe));\n"
                    )
                ),
                "pclk",
                ClockRoot::Cut,
                "`pclk`",
            ),
            (
                "inout of a stub",
                format!(
                    "{stub}\nmodule pad(inout io, input oe);\nendmodule\n{}",
                    top(
                        ", input oe",
                        "  wire pclk;\n  pad u_pad(.io(pclk), .oe(oe));\n"
                    )
                ),
                "pclk",
                port_of(&["pad"]),
                "is on a port of black box `pad`",
            ),
            (
                "two stub outputs",
                format!(
                    "{stub}\nmodule pll(input ref_i, output clk_o);\nendmodule\n\
                     {stub}\nmodule osc(output clk_o);\nendmodule\n{}",
                    top(
                        "",
                        "  wire pclk;\n  pll u_pll(.ref_i(clk), .clk_o(pclk));\n  \
                         osc u_osc(.clk_o(pclk));\n"
                    )
                ),
                "pclk",
                several(&["osc", "pll"]),
                "is driven by more than one cell (`osc`, `pll`)",
            ),
            (
                "logic and a stub output",
                format!(
                    "{stub}\nmodule osc(output clk_o);\nendmodule\n{}",
                    top(
                        ", input en",
                        "  wire pclk;\n  assign pclk = clk & en;\n  osc u_osc(.clk_o(pclk));\n"
                    )
                ),
                "pclk",
                several(&["$and", "osc"]),
                "is driven by more than one cell (`$and`, `osc`)",
            ),
            (
                "a parametrised stub",
                format!(
                    "{stub}\nmodule pll #(parameter DIV = 2)(input ref_i, output clk_o);\n\
                     endmodule\n{}",
                    top(
                        "",
                        "  wire pclk;\n  pll #(.DIV(4)) u_pll(.ref_i(clk), .clk_o(pclk));\n"
                    )
                ),
                "pclk",
                ClockRoot::BlackBox("pll".into()),
                "`pclk`",
            ),
        ];
        // The precedence `root_of` states, through the real lift: a stub's `inout` on the
        // top-level clock input. The input wins, so the design lifts by default on one clock.
        let pad_on_the_input = format!(
            "{stub}\nmodule pad(inout io, input oe);\nendmodule\n{}",
            top(
                ", input oe",
                "  wire pclk;\n  assign pclk = clk;\n  pad u_pad(.io(clk), .oe(oe));\n"
            )
        );
        let lifted = sv_to_btor2_with_blackboxes(&pad_on_the_input, &YosysOptions::default())
            .unwrap_or_else(|e| panic!("a stub's inout on an input clock lifts: {}", e.message));
        let text = describe_clock_domains(&lifted.clock_domains);
        assert_eq!(lifted.clock_domains.len(), 1, "{text}");
        assert_eq!(lifted.clock_domains[0].root, ClockRoot::Input, "{text}");
        for (case, src, net, root, phrase) in cases {
            let err = sv_to_btor2_with_blackboxes(&src, &YosysOptions::default())
                .err()
                .unwrap_or_else(|| panic!("{case}: refused by default"));
            assert!(
                err.message.contains(phrase) && err.message.contains("--merge-clock-domains"),
                "{case}: {}",
                err.message
            );
            let merged = sv_to_btor2_with_blackboxes(
                &src,
                &YosysOptions {
                    merge_clock_domains: true,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| {
                panic!(
                    "{case}: the opt-in where the root is reported lifts it: {}",
                    e.message
                )
            });
            let text = describe_clock_domains(&merged.clock_domains);
            let domain = merged
                .clock_domains
                .iter()
                .find(|d| d.net == net)
                .unwrap_or_else(|| panic!("{case}: `{net}` is a domain: {text}"));
            assert_eq!(domain.root, root, "{case}: {text}");
        }
    }

    /// Roadmap B2 — one domain on a derived clock is refused like a second domain, naming the
    /// net and its driver; `merge_clock_domains` lets it through; one rooted domain lifts.
    #[test]
    fn a_lone_derived_clock_domain_is_refused_unless_merged() {
        let gated = vec![ClockDomain {
            net: "gclk".into(),
            posedge: true,
            cells: 2,
            root: ClockRoot::Derived("$and".into()),
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        }];
        let Err(e) =
            refuse_merged_clock_domains(&gated, &YosysOptions::default(), MergeOptIn::Offered)
        else {
            panic!("a lone gated clock must not lift as the model's clock");
        };
        assert!(
            e.message
                .contains("`gclk` is derived from logic (driven by `$and`")
                && e.message.contains("--merge-clock-domains"),
            "{}",
            e.message
        );
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        assert!(refuse_merged_clock_domains(&gated, &merged, MergeOptIn::Offered).is_ok());
        let rooted = vec![ClockDomain {
            root: ClockRoot::Input,
            ..gated[0].clone()
        }];
        assert!(
            refuse_merged_clock_domains(&rooted, &YosysOptions::default(), MergeOptIn::Offered)
                .is_ok()
        );
    }

    /// Roadmap B2 end to end: every flop on `gclk = clk & en` used to lift with `next(c) = c + 1`
    /// (`gclk` computed and unread, measured 2026-11-13 on yosys 0.68 + slang); now the lift
    /// refuses it, and the explicit opt-in reports the derived domain. Needs yosys ⇒ the image.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_a_design_clocked_only_by_a_gated_clock_is_refused_at_lift() {
        const GATED: &str = "\
module gated (input logic clk, input logic en, input logic rst_n, output logic [1:0] c);
  logic gclk;
  assign gclk = clk & en;
  always_ff @(posedge gclk or negedge rst_n) if (!rst_n) c <= 0; else c <= c + 1;
endmodule
";
        let Err(err) = sv_to_btor2_with_blackboxes(GATED, &YosysOptions::default()) else {
            panic!("a design clocked only by a gated clock must not lift as single-clock");
        };
        assert!(
            err.message.contains("derived from logic"),
            "{}",
            err.message
        );
        let merged = sv_to_btor2_with_blackboxes(
            GATED,
            &YosysOptions {
                merge_clock_domains: true,
                ..Default::default()
            },
        )
        .expect("the explicit opt-in lifts it");
        assert_eq!(merged.clock_domains.len(), 1);
        assert!(
            merged.clock_domains[0].derived_from().is_some(),
            "{:?}",
            merged.clock_domains
        );
    }

    // A2 — port net-type stripping (`input tri0 x` → `input x`).
    #[test]
    fn strip_port_net_types_drops_input_tri0() {
        // ANSI port list (the rtfsimpleuart case).
        assert_eq!(
            strip_port_net_types("module m(\n  input cs_i,\n  input tri0 baud8x, // mode\n);"),
            "module m(\n  input cs_i,\n  input baud8x, // mode\n);"
        );
        // Non-ANSI port declaration statement.
        assert_eq!(strip_port_net_types("input tri0 baud8x;"), "input baud8x;");
        // output / inout + the other rejected net types.
        assert_eq!(strip_port_net_types("output tri1 y;"), "output y;");
        assert_eq!(strip_port_net_types("inout wand bus;"), "inout bus;");
        // A ranged port keeps the range (the net type precedes it).
        assert_eq!(
            strip_port_net_types("input tri0 [7:0] d;"),
            "input [7:0] d;"
        );
    }

    #[test]
    fn strip_port_net_types_leaves_non_targets_untouched() {
        // `wire`/`reg`/`logic` on a port are accepted by yosys — keep them.
        assert_eq!(strip_port_net_types("input wire clk;"), "input wire clk;");
        assert_eq!(
            strip_port_net_types("output reg [3:0] q;"),
            "output reg [3:0] q;"
        );
        // An INTERNAL net-type declaration (no direction before it) is out of
        // scope — its pull/resolution semantics matter, so it is NOT stripped.
        assert_eq!(
            strip_port_net_types("tri0 internal_net;"),
            "tri0 internal_net;"
        );
        assert_eq!(
            strip_port_net_types("wor wired_or_net;"),
            "wor wired_or_net;"
        );
        // No net types at all: exact clone.
        assert_eq!(
            strip_port_net_types("input clk; output y;"),
            "input clk; output y;"
        );
    }

    #[test]
    fn strip_port_net_types_is_comment_and_string_safe() {
        // `tri0` inside a line comment / block comment / string is never rewritten.
        assert_eq!(
            strip_port_net_types("// input tri0 x\ninput clk;"),
            "// input tri0 x\ninput clk;"
        );
        assert_eq!(
            strip_port_net_types("/* input tri0 x */ input clk;"),
            "/* input tri0 x */ input clk;"
        );
        assert_eq!(
            strip_port_net_types("$display(\"input tri0 x\"); input clk;"),
            "$display(\"input tri0 x\"); input clk;"
        );
    }

    #[test]
    fn strip_port_net_types_preserves_escaped_identifier_named_tri0() {
        // `\tri0` is an escaped IDENTIFIER (a legal port NAME yosys accepts), not
        // the net-type keyword — it must survive.
        let src = "input \\tri0 ;";
        assert_eq!(strip_port_net_types(src), src);
    }

    /// mununu#1231 — the name of a net with several: the top-level port the user wrote, not
    /// the alias that sorts first. One row per shape of the choice; the last is the bit of a
    /// bus, whose port name wins over a shorter internal alias.
    #[test]
    fn x1231_a_net_with_several_names_is_named_by_the_top_level_port() {
        let module = |ports: &str, nets: &str| -> serde_json::Value {
            serde_json::from_str(&format!(
                r#"{{"ports": {{{ports}}}, "cells": {{}}, "netnames": {{{nets}}}}}"#
            ))
            .expect("a module")
        };
        let net = |name: &str, hide: u8, bits: &str| {
            format!(r#""{name}": {{"hide_name": {hide}, "bits": [{bits}]}}"#)
        };
        for (what, ports, nets, bit, want) in [
            (
                "a port beside an instance's port that sorts first (the issue's design)",
                r#""zclk": {"direction": "input", "bits": [2]}"#,
                [net("a_first.ck", 0, "2"), net("zclk", 0, "2")].join(", "),
                2,
                "zclk",
            ),
            (
                "no port: a name with no instance path before one with",
                "",
                [net("a.ck", 0, "3"), net("gated", 0, "3")].join(", "),
                3,
                "gated",
            ),
            (
                "two names under instances: the shorter, then name order",
                "",
                [
                    net("u_b.clk", 0, "4"),
                    net("u_a.clk", 0, "4"),
                    net("u_long.clk_i", 0, "4"),
                ]
                .join(", "),
                4,
                "u_a.clk",
            ),
            (
                "a public name before a hidden one, whatever their shape",
                "",
                [net("$auto$1", 1, "5"), net("u_a.q", 0, "5")].join(", "),
                5,
                "u_a.q",
            ),
            (
                "a bit of a port bus before a shorter internal alias",
                r#""clocks": {"direction": "input", "bits": [6, 7]}"#,
                [net("c1", 0, "7"), net("clocks", 0, "6, 7")].join(", "),
                7,
                "clocks[1]",
            ),
        ] {
            let names = net_names(&module(ports, &nets));
            assert_eq!(names.get(&bit).map(String::as_str), Some(want), "{what}");
        }
    }

    /// mununu#1311 — slang's refusal of a hierarchical reference across a kept module boundary
    /// is found in the tool's output with its places, each once (stderr and the log carry the
    /// same line), and the refusal built from them is the lift's own: the limit, the places,
    /// the fix. Output without the error finds nothing, so every other failure keeps its text.
    #[test]
    fn x1311_a_reference_across_a_kept_boundary_is_found_with_its_places() {
        let output = "work.sv:10:36: error: hierarchical reference across preserved module \
                      boundary\nERROR: Design elaboration failed; see full log for details\n\n\
                      yosys log (errors):\nwork.sv:10:36: error: hierarchical reference across \
                      preserved module boundary\nother.sv:4:9: error: hierarchical reference \
                      across preserved module boundary\n";
        assert_eq!(
            kept_boundary_references(output),
            ["work.sv:10:36", "other.sv:4:9"]
        );
        assert_eq!(
            kept_boundary_references(KEPT_BOUNDARY_REFERENCE),
            ["a place the tool did not give"]
        );
        assert!(kept_boundary_references("work.sv:3:1: error: unknown module 'x'").is_empty());
        let refusal =
            kept_boundary_refusal(&kept_boundary_references(output), PerModuleUse::Composed);
        assert!(
            refusal.contains("work.sv:10:36, other.sv:4:9")
                && refusal.contains("a limit of the technique")
                && refusal.contains(PerModuleUse::Composed.flattened_instead()),
            "{refusal}"
        );
    }

    /// mununu#1251 — the per-module lift's "do this instead", by the surface that asked: each
    /// names something that surface has, and nothing of the other's. Asked of the function the
    /// messages are built from, and of the messages that carry it, never of their prose.
    #[test]
    fn x1251_a_per_module_lift_message_names_a_fix_of_the_surface_that_asked() {
        // What only one surface has, and what no surface has.
        let only = |usage: PerModuleUse| match usage {
            PerModuleUse::Standalone => "`sv verify-auto`",
            PerModuleUse::Composed => "`multi_module = false`",
        };
        let on_no_surface = ["translate_sv", "write_btor", "emit-btor2-per-module"];
        let uses = [PerModuleUse::Standalone, PerModuleUse::Composed];
        for usage in uses {
            let other = uses.into_iter().find(|u| *u != usage).expect("two uses");
            let timeout =
                yosys_run_outcome_to_result(None, "a script", Duration::from_secs(60), usage, "")
                    .expect_err("a run that was stopped is an error")
                    .message;
            let cut = translate_sv_per_module_impl(
                "module top; endmodule",
                &AdapterOptions::default(),
                &YosysOptions {
                    cutpoint_signals: vec!["a_net".to_string()],
                    ..Default::default()
                },
                usage,
            )
            .err()
            .expect("the per-module lift takes no cut point")
            .message;
            let reference = kept_boundary_refusal(&["work.sv:10:36".to_string()], usage);
            for (what, message) in [
                ("instead", usage.flattened_instead().to_string()),
                ("the time limit", timeout.clone()),
                ("a cut point", cut),
                ("a hierarchical reference", reference),
            ] {
                assert!(
                    message.contains(only(usage)) && !message.contains(only(other)),
                    "{usage:?} × {what}: {message}"
                );
                for name in on_no_surface {
                    assert!(!message.contains(name), "{usage:?} × {what}: {message}");
                }
            }
            // The limit is a constant: the message gives it and says nothing moves it.
            assert!(
                timeout.contains("60 s") && timeout.contains("The limit is fixed"),
                "{timeout}"
            );
        }
        // The composition has one surface, and its message for a top with nothing to compose
        // carries that surface's fix.
        let nothing = super::multi_module::nothing_to_compose();
        assert!(
            nothing.contains(PerModuleUse::Composed.flattened_instead())
                && !on_no_surface.iter().any(|name| nothing.contains(name)),
            "{nothing}"
        );
    }

    /// The lift's tool on this host: a yosys whose `read_slang` is built in (yosys ≥ 0.71, the
    /// pinned image) or loadable from `MUNUNU_YOSYS_SLANG_PLUGIN`. A yosys without it (a brew
    /// 0.59) SKIPS the lift tests here rather than failing them; the image runs them.
    fn yosys_available() -> bool {
        super::yosys_can_read_slang()
    }

    // ----- R-MM-3: top-module instance connectivity parsing ----------
    //
    // The embedded snapshot mirrors the real `write_json` output captured
    // from `producer_consumer_top` (yosys `hierarchy -top … ; proc ;
    // write_json`): three instances over a shared `valid` net (producer
    // drives it, buffer reads it as `push`, consumer reads it as `valid`)
    // plus broadcast `clk` / `rst`. The load-bearing assertion is that the
    // parser identifies `u_producer.valid` and `u_buffer.push` as the SAME
    // net (`valid`), which is what lets the driver make them rendezvous.
    const HIER_JSON_PRODUCER_CONSUMER: &str = r#"{
      "modules": {
        "producer_consumer_top": {
          "attributes": { "top": "00000000000000000000000000000001" },
          "ports": {
            "clk": { "direction": "input", "bits": [2] },
            "rst": { "direction": "input", "bits": [3] },
            "enable": { "direction": "input", "bits": [4] }
          },
          "cells": {
            "u_producer": {
              "type": "producer",
              "connections": {
                "clk": [2], "rst": [3], "enable": [4], "valid": [7]
              }
            },
            "u_buffer": {
              "type": "bounded_buffer",
              "connections": {
                "clk": [2], "rst": [3], "push": [7], "pop": [6], "full": [5]
              }
            },
            "u_consumer": {
              "type": "consumer",
              "connections": { "clk": [2], "rst": [3], "valid": [7] }
            }
          },
          "netnames": {
            "clk": { "bits": [2] },
            "rst": { "bits": [3] },
            "enable": { "bits": [4] },
            "full": { "bits": [5] },
            "pop_sig": { "bits": [6] },
            "valid": { "bits": [7] }
          }
        },
        "bounded_buffer": { "ports": {}, "cells": {}, "netnames": {} },
        "consumer": { "ports": {}, "cells": {}, "netnames": {} },
        "producer": { "ports": { "valid": { "direction": "output", "bits": [2] } } }
      }
    }"#;

    /// mununu#981, mununu#1248 — the seam between `read_slang --keep-hierarchy`'s snapshot and
    /// the per-module readers: the snapshot is read as written, one module per instance. Every
    /// instance of the top names its OWN module, that module is one the emission pass lifts and
    /// a key of the directions, two instances of one type are two modules, and yosys's own
    /// `$paramod…` names are not lifted. The snapshot shape is the one yosys 0.68+120 writes
    /// for `producer_consumer_top` (measured in `mununu-sva`).
    #[test]
    fn x1248_a_keep_hierarchy_snapshot_is_read_one_module_per_instance() {
        let snap = r#"{"modules":{
            "producer_consumer_top":{"attributes":{"top":"00000000000000000000000000000001"},
              "ports":{},"cells":{
                "u_producer":{"type":"producer$producer_consumer_top.u_producer","connections":{"valid":[2]}},
                "u_buffer":{"type":"bounded_buffer$producer_consumer_top.u_buffer","connections":{"push":[2]}},
                "u_buffer2":{"type":"bounded_buffer$producer_consumer_top.u_buffer2","connections":{"push":[2]}}},
              "netnames":{"valid":{"bits":[2]}}},
            "producer$producer_consumer_top.u_producer":{"attributes":{},"ports":{"valid":{"direction":"output","bits":[2]}},"cells":{}},
            "bounded_buffer$producer_consumer_top.u_buffer":{"attributes":{},"ports":{"push":{"direction":"input","bits":[2]}},"cells":{}},
            "bounded_buffer$producer_consumer_top.u_buffer2":{"attributes":{},"ports":{"push":{"direction":"input","bits":[2]}},"cells":{}},
            "$paramod$abc\\fifo":{"attributes":{},"ports":{},"cells":{}}}}"#;
        let lifted = enumerate_submodules(snap, Some("producer_consumer_top"));
        assert_eq!(
            lifted,
            vec![
                "bounded_buffer$producer_consumer_top.u_buffer",
                "bounded_buffer$producer_consumer_top.u_buffer2",
                "producer$producer_consumer_top.u_producer",
            ]
        );
        assert!(
            lifted.iter().all(|m| is_valid_instance_module_name(m)),
            "{lifted:?}"
        );
        let conns = parse_instance_connections(snap, Some("producer_consumer_top"));
        let dirs = parse_port_directions_per_module(snap, None);
        assert_eq!(conns.len(), 3, "{conns:?}");
        for inst in &conns {
            assert!(
                lifted.contains(&inst.module_type) && dirs.contains_key(&inst.module_type),
                "instance `{}` names a module that is lifted and has directions: {}",
                inst.instance,
                inst.module_type
            );
            assert!(
                inst.module_type.ends_with(&format!(".{}", inst.instance)),
                "its own module: {inst:?}"
            );
        }
        assert_eq!(
            conns[2].port_to_net.get("valid").map(String::as_str),
            Some("valid")
        );
        // The driven net is surfaced through the instance's own module.
        assert_eq!(net_driving_output_ports(&conns, &dirs), vec!["valid"]);
        // The instances a model stands for are named by their paths; the top is not one.
        assert_eq!(
            instance_paths_of("bounded_buffer", &lifted[..2]),
            vec![
                "producer_consumer_top.u_buffer",
                "producer_consumer_top.u_buffer2"
            ]
        );
        let top = "producer_consumer_top";
        assert!(instance_paths_of(top, &[top.to_string()]).is_empty());
        // The type is still readable from the name, for the grouping and the file names.
        assert_eq!(
            slang_module_type(&conns[0].module_type, top),
            "bounded_buffer"
        );
        assert_eq!(slang_module_type("producer", top), "producer");
        assert_eq!(
            slang_module_type("$paramod$abc\\fifo", top),
            "$paramod$abc\\fifo"
        );
        // A `$` in the type's own name, or in the top's, is not where the name is split.
        assert_eq!(slang_module_type("child$v2$top.u_c", "top"), "child$v2");
        assert_eq!(slang_module_type("a$top$top.u_a", "top"), "a$top");
        assert_eq!(slang_module_type("child$t$op.gen[0].u_g", "t$op"), "child");
        assert_eq!(
            instance_paths_of("child$v2", &["child$v2$top.u_c".to_string()]),
            vec!["top.u_c"]
        );
        // A name that does not start an instance path at this top is its own type.
        assert_eq!(
            slang_module_type("child$other.u_c", "top"),
            "child$other.u_c"
        );
    }

    /// mununu#1248 — which instances are one model, and what the model is called. The table is
    /// the dimension of the defect seen from the grouping: how the per-instance BTOR2 of the
    /// instances of a type can relate.
    #[test]
    fn x1248_instances_are_grouped_by_type_and_model() {
        let staged = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
            rows.iter()
                .map(|(module, body)| {
                    (
                        (*module).to_string(),
                        format!(
                            "; BTOR description generated by Yosys for module {module}.\n{body}"
                        ),
                    )
                })
                .collect()
        };
        let names_and_members = |rows: &[(&str, &str)]| -> Vec<(String, Vec<usize>)> {
            group_instance_models(&staged(rows), Some("top"))
                .into_iter()
                .map(|g| (g.name, g.members))
                .collect()
        };
        let group = |name: &str, members: &[usize]| (name.to_string(), members.to_vec());
        const D: &str = "1 sort bitvec 1\n2 input 1 d\n3 state 1 q\n4 next 1 3 2\n";
        const N: &str = "1 sort bitvec 1\n2 input 1 d\n3 state 1 q\n4 not 1 2\n5 next 1 3 4\n";

        // A design with no submodule: the top, under its own name.
        assert_eq!(names_and_members(&[("top", D)]), vec![group("top", &[0])]);
        // One instance of a type: the type's name, whatever the instance is called.
        assert_eq!(
            names_and_members(&[("child$top.u_c", D)]),
            vec![group("child", &[0])]
        );
        // Two instances that elaborate to the same model: one model, the type's name. The header
        // comment, which names the instance's module, is not part of the model.
        assert_eq!(
            names_and_members(&[("child$top.u_a", D), ("child$top.u_b", D)]),
            vec![group("child", &[0, 1])]
        );
        // Two instances that differ: two models, each named after its instance's module.
        assert_eq!(
            names_and_members(&[("child$top.u_a", D), ("child$top.u_b", N)]),
            vec![group("child$top.u_a", &[0]), group("child$top.u_b", &[1])]
        );
        // Three instances, two elaborations: the equal ones share a model, named after the first.
        assert_eq!(
            names_and_members(&[
                ("child$top.u_a", D),
                ("child$top.u_b", N),
                ("child$top.u_c", D)
            ]),
            vec![
                group("child$top.u_a", &[0, 2]),
                group("child$top.u_b", &[1])
            ]
        );
        // Two TYPES with the same text stay two models: a model belongs to its type.
        assert_eq!(
            names_and_members(&[("a$top.u_a", D), ("b$top.u_b", D)]),
            vec![group("a", &[0]), group("b", &[1])]
        );
        // A type whose own name has a `$` is not read as the text before the first one
        // (measured 2026-11-24, yosys 0.68+120: `child$v2$top.u_c`), so it is not put with
        // another type that starts the same.
        assert_eq!(
            names_and_members(&[("child$v2$top.u_c", D), ("child$top.u_c", D)]),
            vec![group("child$v2", &[0]), group("child", &[1])]
        );
        // With no top to read a path from, every module is its own type.
        assert_eq!(
            group_instance_models(&staged(&[("child$top.u_a", D), ("child$top.u_b", D)]), None)
                .into_iter()
                .map(|g| g.name)
                .collect::<Vec<_>>(),
            vec!["child$top.u_a", "child$top.u_b"]
        );
        // A split type beside a uniform one, an instance below another one: every instance is a
        // member of exactly one group and no two groups share a name.
        let mixed = [
            ("child$top.u_a", D),
            ("child$top.u_b", N),
            ("leaf$top.u_a.u_l", D),
            ("leaf$top.u_b.u_l", D),
        ];
        let groups = names_and_members(&mixed);
        let mut members: Vec<usize> = groups.iter().flat_map(|(_, m)| m.clone()).collect();
        members.sort_unstable();
        assert_eq!(members, vec![0, 1, 2, 3], "{groups:?}");
        let names: std::collections::BTreeSet<&str> =
            groups.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.len(), groups.len(), "{groups:?}");
        assert!(names.contains("leaf"), "{groups:?}");
    }

    /// mununu#1248 — the per-instance pass starts from the read of the discovery pass, with the
    /// design's top and the request's parameter overrides, and takes the instance's module as
    /// its top with `hierarchy`. It does not read the sources again with a module as a top of
    /// its own: that read elaborates the module at its defaults, and gave every module every
    /// override of the request by its bare name.
    #[test]
    fn x1248_the_per_instance_script_starts_from_the_read_of_the_discovery_pass() {
        let sources = [PathBuf::from("work.sv")];
        let params = [("W".to_string(), "3".to_string())];
        for top in [Some("top"), None] {
            let read = keep_hierarchy_read(&sources, top, &params);
            assert!(read.ends_with("--keep-hierarchy"), "{read}");
            assert_eq!(read.matches("-G W=3").count(), 1, "{read}");
            let discovery =
                build_discovery_script(&sources, top, Path::new(STAGED_HIER_JSON), &params);
            let emission = build_per_instance_script(
                &sources,
                top,
                "child$top.u_c",
                Path::new("instance-0.btor2"),
                &params,
            );
            for script in [&discovery, &emission] {
                assert!(
                    script.starts_with(&format!("{read}; hierarchy ")),
                    "{script}"
                );
                assert_eq!(script.matches("read_slang").count(), 1, "{script}");
            }
            assert!(
                emission.contains("; hierarchy -check -top child$top.u_c; flatten; proc; "),
                "{emission}"
            );
            assert!(!emission.contains("--top child"), "{emission}");
        }
    }

    /// The module of an instance is named in the per-instance script unquoted: the names the
    /// reader makes for instances, generate blocks and plain modules pass, and anything that
    /// would end a command or split an argument is refused.
    #[test]
    fn x1248_an_instance_module_name_is_checked_before_it_reaches_the_script() {
        for ok in [
            "producer",
            "_m$1",
            "producer$producer_consumer_top.u_producer",
            "leaf$top.gen[0].u_g",
            "leaf$top.gen[-1].u_g",
            "leaf$top.u_m0.u_l",
        ] {
            assert!(is_valid_instance_module_name(ok), "{ok}");
        }
        for bad in [
            "",
            "1m",
            "$paramod$abc\\fifo",
            "-top",
            "leaf$top.\\odd name ",
            "a b",
            "a;b",
            "a\"b",
            "a#b",
        ] {
            assert!(!is_valid_instance_module_name(bad), "{bad}");
        }
    }

    #[test]
    fn parse_instance_connections_resolves_shared_net() {
        let conns = parse_instance_connections(HIER_JSON_PRODUCER_CONSUMER, None);
        // Three instances, sorted by instance name.
        let names: Vec<&str> = conns.iter().map(|c| c.instance.as_str()).collect();
        assert_eq!(names, vec!["u_buffer", "u_consumer", "u_producer"]);

        let by_name = |n: &str| conns.iter().find(|c| c.instance == n).unwrap();

        let producer = by_name("u_producer");
        assert_eq!(producer.module_type, "producer");
        assert_eq!(
            producer.port_to_net.get("valid").map(|s| s.as_str()),
            Some("valid")
        );
        assert_eq!(
            producer.port_to_net.get("clk").map(|s| s.as_str()),
            Some("clk")
        );
        assert_eq!(
            producer.port_to_net.get("enable").map(|s| s.as_str()),
            Some("enable")
        );

        let buffer = by_name("u_buffer");
        assert_eq!(buffer.module_type, "bounded_buffer");
        // The crux: the buffer's `push` port and the producer's `valid`
        // port both resolve to net `valid` → they will rendezvous.
        assert_eq!(
            buffer.port_to_net.get("push").map(|s| s.as_str()),
            Some("valid")
        );
        assert_eq!(
            buffer.port_to_net.get("pop").map(|s| s.as_str()),
            Some("pop_sig")
        );
        assert_eq!(
            buffer.port_to_net.get("full").map(|s| s.as_str()),
            Some("full")
        );

        let consumer = by_name("u_consumer");
        assert_eq!(consumer.module_type, "consumer");
        assert_eq!(
            consumer.port_to_net.get("valid").map(|s| s.as_str()),
            Some("valid")
        );

        // Broadcast nets resolve identically across instances → the driver
        // synchronises clk/rst across all three.
        assert_eq!(
            producer.port_to_net.get("clk"),
            buffer.port_to_net.get("clk")
        );
        assert_eq!(
            buffer.port_to_net.get("clk"),
            consumer.port_to_net.get("clk")
        );
    }

    #[test]
    fn parse_instance_connections_handles_missing_top_and_garbage() {
        // No top flag, no explicit top → empty (best-effort).
        assert!(parse_instance_connections(r#"{"modules":{"m":{}}}"#, None).is_empty());
        // Unparseable JSON → empty, never panics.
        assert!(parse_instance_connections("not json", Some("top")).is_empty());
        // Explicit top with no cells → empty instance list.
        assert!(
            parse_instance_connections(r#"{"modules":{"top":{"netnames":{}}}}"#, Some("top"))
                .is_empty()
        );
    }

    /// R-MM-4a — `translate_sv_per_module_with_connectivity` surfaces the
    /// top-module instance connectivity alongside the per-module BTOR2,
    /// from a single discovery pass. Validates the shared-net wiring the
    /// composition driver depends on: `producer_consumer_top` has a `valid`
    /// net driven by `u_producer.valid` and read by `u_buffer.push` /
    /// `u_consumer.valid`.
    #[test]
    fn per_module_with_connectivity_surfaces_shared_net() {
        if !yosys_available() {
            eprintln!("skip: yosys not installed");
            return;
        }
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/systemverilog");
        let read = |f: &str| std::fs::read_to_string(dir.join(f));
        let (top, producer, consumer, buffer) = match (
            read("multi_producer_consumer_top.sv"),
            read("multi_producer.sv"),
            read("multi_consumer.sv"),
            read("bounded_buffer.sv"),
        ) {
            (Ok(t), Ok(p), Ok(c), Ok(b)) => (t, p, c, b),
            _ => {
                eprintln!("skip: multi-module fixtures not found");
                return;
            }
        };
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("producer_consumer_top".into()),
            per_module_btor: true,
            additional_sources: vec![
                ("multi_producer.sv".into(), producer),
                ("multi_consumer.sv".into(), consumer),
                ("bounded_buffer.sv".into(), buffer),
            ],
            ..Default::default()
        };

        let ConnectedLift {
            outputs,
            connectivity,
            ..
        } = translate_sv_per_module_with_connectivity(&top, &opts, &yopts)
            .expect("per-module + connectivity");

        // Per-module BTOR2 still produced (one AdapterOutput per type).
        let types: std::collections::BTreeSet<&str> =
            outputs.iter().map(|o| o.module_name.as_str()).collect();
        assert!(types.contains("producer"), "producer lifted");
        assert!(types.contains("consumer"), "consumer lifted");
        assert!(types.contains("bounded_buffer"), "bounded_buffer lifted");

        // Connectivity surfaced for all three instances.
        let inst = |n: &str| connectivity.iter().find(|c| c.instance == n);
        let producer_i = inst("u_producer").expect("u_producer connectivity");
        let buffer_i = inst("u_buffer").expect("u_buffer connectivity");
        let consumer_i = inst("u_consumer").expect("u_consumer connectivity");

        // The shared `valid` net: producer drives it (.valid), buffer reads
        // it as .push, consumer reads it as .valid — all resolve to net
        // `valid`, which is what lets the driver make them rendezvous.
        assert_eq!(
            producer_i.port_to_net.get("valid").map(String::as_str),
            Some("valid")
        );
        assert_eq!(
            buffer_i.port_to_net.get("push").map(String::as_str),
            Some("valid")
        );
        assert_eq!(
            consumer_i.port_to_net.get("valid").map(String::as_str),
            Some("valid")
        );
    }

    /// R-MM-4b — `AdapterOptions::surface_output_ports` makes the per-module
    /// lift surface a net-driving combinational OUTPUT as a per-state
    /// valuation. Without it, the producer's `valid` (a Moore fn of its
    /// register) is dropped entirely; with it, every state carries
    /// `valid = T/F` — the value the driver turns into rendezvous labels.
    #[test]
    fn surface_output_ports_surfaces_moore_output_valuation() {
        if !yosys_available() {
            eprintln!("skip: yosys not installed");
            return;
        }
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/systemverilog");
        let producer = match std::fs::read_to_string(dir.join("multi_producer.sv")) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("skip: multi_producer.sv not found");
                return;
            }
        };
        let yopts = YosysOptions {
            top: Some("producer".into()),
            per_module_btor: true,
            ..Default::default()
        };

        // Baseline: without surfacing, `valid` appears in NO state valuation.
        let baseline = translate_sv_per_module(&producer, &AdapterOptions::default(), &yopts)
            .expect("baseline per-module");
        let baseline_has_valid = baseline.iter().any(|o| {
            o.output
                .state_valuations
                .values()
                .flat_map(|states| states.values())
                .any(|vals| vals.contains_key("valid"))
        });
        assert!(
            !baseline_has_valid,
            "valid must be dropped without surfacing"
        );

        // With surface_output_ports=["valid"], every state carries valid=T/F.
        let opts = AdapterOptions {
            surface_output_ports: vec!["valid".to_string()],
            ..Default::default()
        };
        let surfaced = translate_sv_per_module(&producer, &opts, &yopts).expect("surfaced");
        let producer_out = surfaced
            .iter()
            .find(|o| o.module_name == "producer")
            .expect("producer module");
        let vals: Vec<&str> = producer_out
            .output
            .state_valuations
            .values()
            .flat_map(|states| states.values())
            .filter_map(|m| m.get("valid").map(String::as_str))
            .collect();
        assert!(!vals.is_empty(), "valid surfaced as a valuation");
        // valid = (state == 1): true in exactly one of the 4 register-states.
        assert!(vals.contains(&"T"), "valid=T in some state");
        assert!(vals.contains(&"F"), "valid=F in some state");
    }

    // ----- mununu#1216: an `x` constant is read as free at every step -----

    /// Both script builders (the flattened lift and the per-module one) read an `x` constant
    /// the same way: no `-zero`, no `-anyconst`, and the states the pass adds are named after
    /// the ones already free were marked.
    #[test]
    fn x1216_both_lift_scripts_read_an_x_constant_as_free_and_name_it() {
        use std::path::PathBuf;
        let per_module = build_per_instance_script(
            &[PathBuf::from("foo.sv")],
            None,
            "top",
            Path::new("out.btor"),
            &[],
        );
        let flattened = build_script(
            &["read_slang foo.sv".to_string()],
            "",
            Some("top"),
            Path::new("out.btor"),
            Path::new("hier.json"),
            &[],
        );
        let shell = build_top_shell_script(
            &[PathBuf::from("foo.sv")],
            "top",
            Path::new("out.btor"),
            &[],
        );
        for script in [per_module, flattened, shell] {
            assert!(!script.contains("setundef -zero"), "{script}");
            assert!(!script.contains("setundef -anyconst"), "{script}");
            let dead = script
                .find(&format!("proc; {DEAD_MUX_BRANCHES}; "))
                .unwrap_or_else(|| {
                    panic!("the dead mux branches go right after `proc` (mununu#1303): {script}")
                });
            assert!(
                !READ_X_AS_FREE.contains("opt_muxtree"),
                "after `dffunmap` the pass leaves registers undriven (mununu#1303)"
            );
            // The bracket (mununu#1315) marks, frees and names the `x` constants of the cells it
            // merges with the same three passes, so the x reading's own are the LAST ones.
            let mark = script
                .rfind("setattr -set mununu_free_before_x 1 t:$anyseq")
                .unwrap_or_else(|| panic!("the cells already free are marked: {script}"));
            let pass = script.rfind("setundef -anyseq").expect("the pass");
            let name = script
                .rfind(&format!("rename -enumerate -pattern {X_STATE_PREFIX}%"))
                .unwrap_or_else(|| panic!("the added cells are named: {script}"));
            let write = script.find("write_btor").expect("the backend");
            let bracket_end = dead + "proc; ".len() + DEAD_MUX_BRANCHES.len();
            assert!(
                dead < bracket_end
                    && bracket_end < mark
                    && mark < pass
                    && pass < name
                    && name < write,
                "{script}"
            );
            assert_eq!(
                script.matches("setundef -anyseq").count(),
                2,
                "the bracket's early pass and the x reading's late one, no other: {script}"
            );
        }
    }

    // ----- mununu#1249: the top shell (yosys-free) -----------------------

    /// The snapshot yosys 0.68+120 writes for the issue's design (measured 2026-12-09 in
    /// `mununu-sva`), with one more instance, `u_d`, reading `a` directly, and a `$scopeinfo`
    /// cell: the top's ports `clk`, `rst`, `go`; a `$logic_not`, an `$and` and the register `o`
    /// (`$aldff`) of its own; `u_a` reading `go`, `u_b` tied to the constant `0`, `u_c` reading
    /// `o`.
    const X1249_TOP_SNAPSHOT: &str = r#"{"modules":{
        "top":{"attributes":{"top":"00000000000000000000000000000001"},
          "ports":{"clk":{"direction":"input","bits":[2]},"rst":{"direction":"input","bits":[3]},"go":{"direction":"input","bits":[4]}},
          "cells":{
            "$1":{"type":"$logic_not","port_directions":{"A":"input","Y":"output"},"connections":{"A":[3],"Y":[5]}},
            "$2":{"type":"$and","port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[6],"B":[7],"Y":[8]}},
            "$driver$o":{"type":"$aldff","port_directions":{"AD":"input","ALOAD":"input","CLK":"input","D":"input","Q":"output"},"connections":{"AD":["1"],"ALOAD":[3],"CLK":[2],"D":[8],"Q":[6]}},
            "$scope":{"type":"$scopeinfo","connections":{}},
            "u_a":{"type":"child$top.u_a","port_directions":{"clk":"input","d":"input","q":"output","rst":"input"},"connections":{"clk":[2],"d":[4],"q":[7],"rst":[3]}},
            "u_b":{"type":"child$top.u_b","port_directions":{"clk":"input","d":"input","q":"output","rst":"input"},"connections":{"clk":[2],"d":["0"],"q":[9],"rst":[3]}},
            "u_c":{"type":"child$top.u_c","port_directions":{"clk":"input","d":"input","rst":"input"},"connections":{"clk":[2],"d":[6],"rst":[3]}},
            "u_d":{"type":"child$top.u_d","connections":{"clk":[2],"d":[7],"rst":[3]}}},
          "netnames":{"a":{"bits":[7]},"b":{"bits":[9]},"clk":{"bits":[2]},"go":{"bits":[4]},"o":{"bits":[6]},"rst":{"bits":[3]}}},
        "child$top.u_a":{"attributes":{},"ports":{"clk":{"direction":"input","bits":[2]},"rst":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]}},"cells":{}},
        "child$top.u_b":{"attributes":{},"ports":{"clk":{"direction":"input","bits":[2]},"rst":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]}},"cells":{}},
        "child$top.u_c":{"attributes":{},"ports":{"clk":{"direction":"input","bits":[2]},"rst":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]}},"cells":{}},
        "child$top.u_d":{"attributes":{},"ports":{"clk":{"direction":"input","bits":[2]},"rst":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]}},"cells":{}}}}"#;

    /// mununu#1249 — the seam between the top's netlist and the composition: each instance
    /// input is read from a port of the top, from another instance, or from the top's own logic
    /// (a cell's output, a register, a constant); the top's own cells are seen; a `$scopeinfo`
    /// cell is not one of them; and a direction missing from the cell comes from the module.
    #[test]
    fn x1249_the_top_netlist_says_what_feeds_each_instance_input() {
        let s = |x: &str| x.to_string();
        let top = classify_top_connections(X1249_TOP_SNAPSHOT, Some("top"));
        assert_eq!(
            top.top_inputs,
            vec![
                (s("clk"), s("clk")),
                (s("go"), s("go")),
                (s("rst"), s("rst"))
            ]
        );
        assert_eq!(
            top.instance_outputs,
            vec![(s("u_a"), s("q"), s("a")), (s("u_b"), s("q"), s("b"))],
            "an output left unconnected (`u_c.q`) drives no net"
        );
        assert_eq!(
            top.from_top_input,
            vec![
                (s("u_a"), s("clk"), s("clk")),
                (s("u_a"), s("d"), s("go")),
                (s("u_a"), s("rst"), s("rst")),
                (s("u_b"), s("clk"), s("clk")),
                (s("u_b"), s("rst"), s("rst")),
                (s("u_c"), s("clk"), s("clk")),
                (s("u_c"), s("rst"), s("rst")),
                (s("u_d"), s("clk"), s("clk")),
                (s("u_d"), s("rst"), s("rst")),
            ]
        );
        assert_eq!(
            top.from_instance_output,
            vec![(s("u_d"), s("d"), s("a"))],
            "the direction of `u_d.d` comes from its module, the cell has none"
        );
        // The constant (`u_b.d`) and the register of the top (`u_c.d`, the named net `o`) are
        // both the top's own: named or not, the shell drives them.
        assert_eq!(
            top.driven_by_top,
            vec![(s("u_b"), s("d")), (s("u_c"), s("d"))]
        );
        assert_eq!(top.driven_everted_ports(), vec!["u_b__d", "u_c__d"]);
        assert!(top.top_has_cells && top.needs_shell());
        // The instances are the cells whose type is a module of the snapshot: the top's own
        // cells are not instances without a model.
        let instances: Vec<String> = parse_instance_connections(X1249_TOP_SNAPSHOT, Some("top"))
            .into_iter()
            .map(|c| c.instance)
            .collect();
        assert_eq!(instances, ["u_a", "u_b", "u_c", "u_d"]);
        // The auto-top is the marked module.
        assert_eq!(lifted_top(X1249_TOP_SNAPSHOT).as_deref(), Some("top"));
        assert_eq!(lifted_top(r#"{"modules":{"m":{}}}"#), None);
        assert_eq!(classify_top_connections(X1249_TOP_SNAPSHOT, None), top);

        // A top of instances and wires alone needs no shell; a `$scopeinfo` cell changes nothing.
        let wires = r#"{"modules":{
            "t":{"attributes":{"top":"1"},"ports":{"go":{"direction":"input","bits":[2]}},
              "cells":{"$s":{"type":"$scopeinfo","connections":{}},
                       "u_a":{"type":"c$t.u_a","connections":{"d":[2],"q":[3]}},
                       "u_b":{"type":"c$t.u_b","connections":{"d":[3]}}},
              "netnames":{"go":{"bits":[2]},"a":{"bits":[3]}}},
            "c$t.u_a":{"attributes":{},"ports":{"d":{"direction":"input","bits":[2]},"q":{"direction":"output","bits":[3]}},"cells":{}},
            "c$t.u_b":{"attributes":{},"ports":{"d":{"direction":"input","bits":[2]},"q":{"direction":"output","bits":[3]}},"cells":{}}}}"#;
        let top = classify_top_connections(wires, None);
        assert!(!top.top_has_cells && !top.needs_shell(), "{top:?}");
        assert!(top.driven_by_top.is_empty(), "{top:?}");
        assert_eq!(top.from_instance_output, vec![(s("u_b"), s("d"), s("a"))]);
        // Not a netlist: nothing, like the connectivity reader.
        assert_eq!(
            classify_top_connections("{", None),
            TopConnections::default()
        );
        assert_eq!(
            classify_top_connections(r#"{"modules":{}}"#, Some("top")),
            TopConnections::default()
        );
    }

    /// mununu#1249 — the shell's script: the read of the discovery pass, the top, `proc`, and
    /// `expose -evert` with the composition's separator before the tail every lift shares.
    #[test]
    fn x1249_the_shell_script_everts_the_instances_of_the_top() {
        use std::path::PathBuf;
        let sources = [PathBuf::from("work.sv")];
        let params = [("W".to_string(), "4".to_string())];
        let script =
            build_top_shell_script(&sources, "top", Path::new("instance-shell.btor2"), &params);
        let read = keep_hierarchy_read(&sources, Some("top"), &params);
        assert!(
            script.starts_with(&format!("{read}; hierarchy -check -top top; proc; ")),
            "{script}"
        );
        let at = |needle: &str| {
            script
                .find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is in the script: {script}"))
        };
        assert!(
            at("proc; ") < at(&format!("expose -evert -sep {SHELL_PORT_SEPARATOR} top; "))
                && at("expose -evert") < at("async2sync; ")
                && at("dffunmap; ") < at(READ_X_AS_FREE)
                && at(READ_X_AS_FREE) < at("write_btor instance-shell.btor2"),
            "{script}"
        );
        // mununu#1191 — the clock snapshots are of the shell as lifted: after the eversion,
        // before the passes that write the model.
        assert!(
            at("expose -evert") < at("write_json instance-shell.hier.json; ")
                && at("write_json instance-shell.hier.json; ")
                    < at(&clock_snapshot_passes(Path::new(
                        "instance-shell.clocks.json"
                    )))
                && at("instance-shell.clocks.json") < at("async2sync; "),
            "{script}"
        );
        assert!(
            script.ends_with("write_btor instance-shell.btor2"),
            "{script}"
        );
        assert_eq!(everted_port_name("u_b", "d"), "u_b__d");
    }

    /// mununu#1249 — a `constraint` line is found by its keyword in the second column; a symbol
    /// or a comment that says the word is not one.
    #[test]
    fn x1249_a_constraint_line_of_a_btor2_text_is_recognised() {
        assert!(btor2_has_constraint(
            "1 sort bitvec 1\n2 input 1 d\n3 constraint 2\n"
        ));
        assert!(!btor2_has_constraint(
            "1 sort bitvec 1\n2 input 1 constraint\n; constraint none\n3 bad 2\n"
        ));
        assert!(!btor2_has_constraint(""));
    }

    /// mununu#1249 — a top whose own logic feeds more instance inputs than one component is
    /// split over is refused before yosys runs (the yosys given here does not exist), naming the
    /// inputs, the cap and the flattened lift; a top with nothing of its own lifts no shell.
    #[test]
    fn x1249_a_top_that_feeds_more_inputs_than_the_cap_is_refused_before_yosys_runs() {
        use super::super::btor2::bit_blast::COMB_SPLIT_CAP;
        use std::path::PathBuf;
        let no_yosys = Path::new("/nonexistent/yosys");
        let staging = std::env::temp_dir();
        let sources = [PathBuf::from("work.sv")];
        let directions = PortDirectionsPerModule::new();
        let yopts = YosysOptions::default();
        let lift = |connections: &TopConnections| {
            lift_top_shell(
                no_yosys,
                None,
                &staging,
                &sources,
                Some("top"),
                &yopts,
                &AdapterOptions::default(),
                &directions,
                connections,
                &mut Vec::new(),
            )
        };
        let mut many = TopConnections::default();
        for i in 0..=COMB_SPLIT_CAP {
            many.driven_by_top.push((format!("u_{i}"), "d".to_string()));
        }
        let err = lift(&many).expect_err("refused");
        assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
        for part in [
            &format!("feeds {} instance inputs", COMB_SPLIT_CAP + 1),
            "u_0.d",
            &format!("u_{COMB_SPLIT_CAP}.d"),
            &format!("at most {COMB_SPLIT_CAP}"),
            "a limit of the technique",
            "`multi_module = false`",
        ] {
            assert!(err.message.contains(part), "`{part}` in: {}", err.message);
        }
        // At the cap, yosys would run: the refusal is not what stops it.
        many.driven_by_top.pop();
        let err = lift(&many).expect_err("the yosys given does not exist");
        assert!(
            !err.message.contains("a limit of the technique"),
            "{}",
            err.message
        );
        // Nothing of its own: no shell, no yosys.
        assert!(
            lift(&TopConnections::default())
                .expect("no shell")
                .is_none()
        );
        // Logic of its own and no top to lift it from: a mununu defect, not a run.
        let cells = TopConnections {
            top_has_cells: true,
            ..TopConnections::default()
        };
        let err = lift_top_shell(
            no_yosys,
            None,
            &staging,
            &sources,
            None,
            &yopts,
            &AdapterOptions::default(),
            &directions,
            &cells,
            &mut Vec::new(),
        )
        .expect_err("refused");
        assert!(err.message.contains("a mununu defect"), "{}", err.message);
    }

    // ----- Lift-input validation (yosys-free) --------------------------

    /// Every request value that reaches the `-p` script is refused unless it matches its
    /// grammar, before any text is built and naming the field; the plain forms pass. One hostile
    /// value per field (a `;` ends a yosys command, a space splits an argument, quotes and `$(`
    /// reach the replay Makefile). Uses only `plan_lift` and `YosysOptions`, so it compiles on
    /// the parent, where the plan accepts every one of these.
    #[test]
    fn hostile_lift_inputs_are_refused_by_field_before_any_script_is_built() {
        type Mutate<'a> = &'a dyn Fn(&mut YosysOptions);
        let tmp = TempDir::new("mununu-yosys-inputs").expect("tempdir");
        let design = "module m; endmodule\n";
        let plan = |mutate: Mutate<'_>| {
            let mut yopts = YosysOptions::default();
            mutate(&mut yopts);
            plan_lift(design, &yopts, tmp.path())
                .map(|_| ())
                .map_err(|e| e.message)
        };
        let hostile: &[(&str, Mutate<'_>, &str)] = &[
            (
                "top with a command",
                &|o| o.top = Some("m; shell id".into()),
                "top module name",
            ),
            (
                "top with a space",
                &|o| o.top = Some("m x".into()),
                "top module name",
            ),
            (
                "top with a quote",
                &|o| o.top = Some("m\"".into()),
                "top module name",
            ),
            (
                "param name",
                &|o| o.params = vec![("W; shell id".into(), "8".into())],
                "parameter name",
            ),
            (
                "param value with a space",
                &|o| o.params = vec![("W".into(), "8 ; shell id".into())],
                "value of parameter `W`",
            ),
            (
                "param value with make syntax",
                &|o| o.params = vec![("W".into(), "$(shell id)".into())],
                "value of parameter `W`",
            ),
            (
                "source name with a space",
                &|o| o.additional_sources = vec![("a b.sv".into(), String::new())],
                "additional source name",
            ),
            (
                "source name as an option",
                &|o| o.additional_sources = vec![("-p".into(), String::new())],
                "additional source name",
            ),
            (
                "source name with a semicolon",
                &|o| o.additional_sources = vec![("x.sv; shell id".into(), String::new())],
                "additional source name",
            ),
            (
                "an empty include directory",
                &|o| o.extra_include_dirs = vec![PathBuf::new()],
                "include directory",
            ),
        ];
        for (what, mutate, field) in hostile {
            let err = plan(*mutate).expect_err(what);
            assert!(
                err.contains(field) && err.contains("is not accepted"),
                "{what}: the refusal names the field: {err}"
            );
        }
        // mununu#1138 — an include directory with a space is staged as a link the script names,
        // so it is no longer hostile where links exist; where they do not, the #1133 refusal
        // stays.
        let spaced =
            plan(&|o: &mut YosysOptions| o.extra_include_dirs = vec![PathBuf::from("inc dir")]);
        if cfg!(unix) {
            spaced.expect("an include directory with a space is staged as a link");
        } else {
            let err = spaced.expect_err("no links: the include directory is refused");
            assert!(err.contains("include directory"), "{err}");
        }
        // The plain forms pass this gate (the plan may still fail later for other reasons; the
        // message would then not be the input refusal).
        let plain: &[(&str, Mutate<'_>)] = &[
            ("a plain top", &|o| o.top = Some("core_top".into())),
            ("a scoped param with a sized literal", &|o| {
                o.params = vec![
                    ("core.WIDTH".into(), "4'hF".into()),
                    ("N".into(), "-1".into()),
                ]
            }),
            ("a nested source path", &|o| {
                o.additional_sources =
                    vec![("rtl/sub-mod_v2.sv".into(), "module s; endmodule\n".into())]
            }),
            ("a plain include dir", &|o| {
                o.extra_include_dirs = vec![PathBuf::from("rtl/include")]
            }),
        ];
        for (what, mutate) in plain {
            if let Err(e) = plan(*mutate) {
                assert!(
                    !e.contains("is not accepted"),
                    "{what} passes the gate: {e}"
                );
            }
        }
    }

    /// The seam: each grammar on its own.
    #[test]
    fn lift_input_grammars_accept_the_rtl_forms_and_nothing_else() {
        assert!(is_valid_module_name("_m$1") && is_valid_module_name("core_top"));
        assert!(
            !is_valid_module_name("1m")
                && !is_valid_module_name("")
                && !is_valid_module_name("a.b")
        );
        assert!(is_valid_param_name("WIDTH") && is_valid_param_name("core.sub.WIDTH"));
        assert!(!is_valid_param_name("core..W") && !is_valid_param_name(".W"));
        for v in ["8", "4'hF", "-1", "1.5", "WIDTH", "32'd10", "+3"] {
            assert!(is_valid_param_value(v), "{v}");
        }
        for v in ["\"str\"", "", "8 ", "$(x)", "a;b", "`x"] {
            assert!(!is_valid_param_value(v), "{v}");
        }
        assert!(is_valid_source_name("a.sv") && is_valid_source_name("rtl/sub-mod_v2.sv"));
        assert!(
            !is_valid_source_name("-p")
                && !is_valid_source_name("a b.sv")
                && !is_valid_source_name("x;y")
        );
    }

    // ----- Control-slice cut-point tests (yosys-free) ----------------

    #[test]
    fn is_valid_net_name_accepts_identifiers_and_selects() {
        assert!(is_valid_net_name("must_refresh"));
        assert!(is_valid_net_name("_leading_underscore"));
        assert!(is_valid_net_name("top.sub.sig"));
        assert!(is_valid_net_name("cnt_q[3:0]"));
        assert!(is_valid_net_name("gen$flop"));
    }

    #[test]
    fn is_valid_net_name_rejects_injection_and_bad_starts() {
        assert!(!is_valid_net_name("")); // empty
        assert!(!is_valid_net_name("3state")); // leading digit
        assert!(!is_valid_net_name("a; write_verilog /etc/passwd")); // pass injection via `;`
        assert!(!is_valid_net_name("a b")); // whitespace
        assert!(!is_valid_net_name("a\"b")); // quote
        assert!(!is_valid_net_name("a-b")); // stray operator
    }

    #[test]
    fn read_slang_hint_names_the_fix_for_each_failure_class() {
        assert_eq!(read_slang_hint("ERROR: Design elaboration failed"), "");
        let unknown = read_slang_hint("prim_count.sv:126:5: error: unknown module 'prim_flop'");
        assert!(
            unknown.contains("(* blackbox *)") && unknown.contains("blackboxed_modules"),
            "{unknown}"
        );
        let missing = read_slang_hint("ERROR: No such command: read_slang");
        assert!(missing.contains("yosys ≥ 0.71"), "{missing}");
        let both =
            read_slang_hint("No such command: read_slang\nx.sv:1:1: error: unknown module 'y'");
        assert!(
            both.contains("yosys ≥ 0.71") && both.contains("(* blackbox *)"),
            "{both}"
        );
    }

    /// mununu#1560 — what sv-elab prints for each construct it stops on (measured 2027-01-02,
    /// yosys 0.71+230), and what the lift says. The guard is offered only where the construct
    /// adds nothing to the circuit.
    #[test]
    fn x1560_a_construct_the_front_end_does_not_read_is_named_with_its_place() {
        let err = "ERROR: Feature unimplemented at /b/slang_frontend.cc:3256, see AST and code \
                   line dump above\n";
        let dump = |kind: &str, line: &str| {
            format!(
                "{{\n  \"name\": \"n\",\n  \"kind\": \"{kind}\",\n  \"body\": {{\n    \
                 \"kind\": \"CheckerInstanceBody\"\n  }}\n}}\nSource line {line}\n"
            )
        };
        for (kind, line, named, guard) in [
            (
                "Sequence",
                "work.sv:3:12:   sequence s_rise; a ##1 q; endsequence",
                "a named sequence declared in a module (work.sv:3:12: `sequence s_rise; a ##1 q; \
                 endsequence`",
                true,
            ),
            (
                "Checker",
                "work.sv:3:11:   checker c_m(logic c);",
                "a checker declared",
                true,
            ),
            (
                "CheckerInstance",
                "work.sv:6:11:   c_mutex u_c(clk, a, q);",
                "an instance of a checker (work.sv:6:11: `c_mutex u_c(clk, a, q);`",
                true,
            ),
            (
                "ElabSystemTask",
                "work.sv:3:3:   $info(\"hi\");",
                "an elaboration message",
                true,
            ),
            (
                "RandSequence",
                "work.sv:3:27:   initial randsequence(m) m: {q = a;}; endsequence",
                "a construct of the design (work.sv:3:27:",
                false,
            ),
        ] {
            let said = unread_construct_refusal(&dump(kind, line), err).expect(kind);
            assert!(said.contains(named), "{kind}: {said}");
            assert_eq!(said.contains("`ifndef SYNTHESIS"), guard, "{kind}: {said}");
            assert!(said.contains("a mununu limitation"), "{kind}: {said}");
            assert!(
                !said.contains("slang_frontend.cc") && !said.contains("\"kind\""),
                "{kind}: the tool's dump is not the message: {said}"
            );
        }

        // No dump: the refusal still says whose limit it is, and offers no guard.
        let bare = unread_construct_refusal("", err).expect("bare");
        assert!(
            bare.contains("gave no place") && !bare.contains("ifndef"),
            "{bare}"
        );

        // A clocking block with signals: no dump and no place from the tool.
        let clocking = unread_construct_refusal(
            "",
            "ERROR: Internal frontend error at /b/slang_frontend.cc:3773, see details above\n",
        )
        .expect("clocking");
        assert!(
            clocking.contains("if the design has one")
                && clocking.contains("clocking cb")
                && clocking.contains("`ifndef SYNTHESIS"),
            "{clocking}"
        );

        // Any other failure keeps its own message.
        assert_eq!(
            unread_construct_refusal("", "ERROR: Design elaboration failed"),
            None
        );
    }

    /// mununu#1560 — the real front end: each construct is refused by both lifts in mununu's
    /// words, and behind the guard the message offers the design lifts with the assertions that
    /// use the construct still judged, a true one and a false one.
    /// engine: the `verify-auto` default, exact-symbolic ROBDD (a one-bit register).
    #[test]
    #[ignore = "requires the mununu-sva image (slang + yosys); run by the e2e sweep"]
    fn e2e_x1560_the_guard_the_refusal_offers_keeps_the_assertions() {
        use crate::adapter::slang::verify_auto::{VerifyAutoOptions, VerifyOutcome};
        use crate::planner::verify_auto;
        let design = |construct: &str| {
            format!(
                "module top(input logic clk, input logic a, output logic q);\n\
                 \x20 always_ff @(posedge clk) q <= a;\n{construct}\n\
                 \x20 p_ok: assert property (@(posedge clk) a |=> q);\nendmodule\n"
            )
        };
        let yopts = || YosysOptions {
            top: Some("top".to_string()),
            ..Default::default()
        };
        // (the construct, what the refusal calls it, the assertions it brings: held, violated)
        for (construct, named, held, violated) in [
            (
                "  sequence s_rise; a ##1 q; endsequence\n\
                 \x20 p_t: assert property (@(posedge clk) s_rise |-> q);\n\
                 \x20 p_f: assert property (@(posedge clk) s_rise |-> !q);",
                "a named sequence",
                1,
                1,
            ),
            (
                "  checker c_m(logic c, logic x, logic y);\n\
                 \x20   c_t: assert property (@(posedge c) x |=> y);\n\
                 \x20   c_f: assert property (@(posedge c) x |=> !y);\n\
                 \x20 endchecker\n  c_m u(clk, a, q);",
                "a checker",
                1,
                1,
            ),
            ("  $info(\"hi\");", "an elaboration message", 0, 0),
            (
                "  clocking cb @(posedge clk); input a; endclocking",
                "names neither the construct nor its place",
                0,
                0,
            ),
        ] {
            let plain = design(construct);
            let sources = vec![("top.sv".to_string(), plain.clone())];
            let flat = verify_auto(&sources, &yopts(), &VerifyAutoOptions::default())
                .err()
                .unwrap_or_else(|| panic!("{named}: the flattened lift reads it now"))
                .to_string();
            let per_module = translate_sv_per_module(
                &plain,
                &AdapterOptions::default(),
                &YosysOptions {
                    per_module_btor: true,
                    ..yopts()
                },
            )
            .err()
            .unwrap_or_else(|| panic!("{named}: the per-module lift reads it now"))
            .to_string();
            for said in [&flat, &per_module] {
                assert!(
                    said.contains(named) && said.contains("`ifndef SYNTHESIS"),
                    "{named}: {said}"
                );
                assert!(!said.contains("exited with status"), "{named}: {said}");
            }

            let guarded = design(&format!("`ifndef SYNTHESIS\n{construct}\n`endif"));
            let sources = vec![("top.sv".to_string(), guarded)];
            let report = verify_auto(&sources, &yopts(), &VerifyAutoOptions::default())
                .unwrap_or_else(|e| panic!("{named}, guarded: {e}"));
            let count = |f: fn(&VerifyOutcome) -> bool| {
                report.properties.iter().filter(|p| f(&p.outcome)).count()
            };
            assert_eq!(
                (
                    count(|o| matches!(o, VerifyOutcome::Holds)),
                    count(|o| matches!(o, VerifyOutcome::Violated { .. })),
                    report.unsupported.len()
                ),
                (held + 1, violated, 0),
                "{named}, guarded"
            );
        }
    }

    #[test]
    fn unknown_modules_are_read_off_the_lift_error() {
        let msg = "adapter/yosys: yosys exited with status 1\nyosys log (errors):\n\
                   k.sv:310:9: error: unknown module 'prim_secded_inv_72_64_dec'\n\
                   k.sv:406:3: error: unknown module 'prim_count'\n\
                   k.sv:406:3: error: unknown module 'prim_count'\n\
                   ERROR: Design elaboration failed; see full log for details\n";
        assert_eq!(
            unknown_modules_in_error(msg),
            vec![
                "prim_count".to_string(),
                "prim_secded_inv_72_64_dec".to_string()
            ]
        );
        assert!(unknown_modules_in_error("ERROR: Design elaboration failed").is_empty());
        assert!(unknown_modules_in_error("unknown module 'bad name'").is_empty());
    }

    /// The seam `verify_auto`'s auto-stub consumes: the names the error carries feed the stub
    /// table, so a design whose FSM register is an undefined `prim_sparse_fsm_flop` gets the
    /// behavioral stub from a FAILED lift exactly as it did from a succeeded-with-cuts one.
    #[test]
    fn unknown_modules_in_the_error_reach_the_flop_stub_table() {
        let names = unknown_modules_in_error(
            "x.sv:39:3: error: unknown module 'prim_sparse_fsm_flop'\n\
             x.sv:90:3: error: unknown module 'prim_filter'",
        );
        let stubs = crate::adapter::slang::prim_stubs::stubs_for_cut_modules(&names);
        assert_eq!(
            stubs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            vec!["prim_sparse_fsm_flop.sv"]
        );
    }

    #[test]
    fn yosys_log_errors_keeps_the_diagnostics_quiet_mode_hides() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("yosys.log");
        std::fs::write(
            &log,
            "-- Running command `read_slang …' --\n\
             prim_count.sv:126:5: error: unknown module 'prim_flop'\n\
             prim_count.sv:126:5: error: unknown module 'prim_flop'\n\
                 prim_flop #(\n\
                 ^\n\
             Build failed: 1 error, 0 warnings\n\
             ERROR: Design elaboration failed; see full log for details\n",
        )
        .expect("write");
        assert_eq!(
            yosys_log_errors(&log),
            "\nyosys log (errors):\nprim_count.sv:126:5: error: unknown module 'prim_flop'\n\
             ERROR: Design elaboration failed; see full log for details\n"
        );
        assert_eq!(yosys_log_errors(&dir.path().join("missing.log")), "");
    }

    #[test]
    fn emit_cutpoints_empty_and_populated() {
        assert_eq!(emit_cutpoints(&[]), "");
        assert_eq!(
            emit_cutpoints(&["must_refresh".to_string(), "precharge_done".to_string()]),
            "cutpoint w:must_refresh w:precharge_done; "
        );
        // The script's own gate: such a name is refused before any script is built
        // (`x1217_a_cut_point_outside_the_net_grammar_is_refused`), and never interpolated.
        assert_eq!(emit_cutpoints(&["bad;name".to_string()]), "");
        // mununu#1217 — a bracket is the name's own, not a glob's character class.
        assert_eq!(
            emit_cutpoints(&["g[0].t".to_string()]),
            "cutpoint w:g\\[0\\].t; "
        );
    }

    /// mununu#1217 — a cut point outside the net grammar was skipped by the script and listed
    /// as cut by every report. It is refused with the script's other names, before any tool is
    /// located.
    #[test]
    fn x1217_a_cut_point_outside_the_net_grammar_is_refused() {
        for bad in ["bad;name", "", "3net", "a b", "w*"] {
            let yopts = YosysOptions {
                cutpoint_signals: vec!["ok_net".to_string(), bad.to_string()],
                ..Default::default()
            };
            let err = validate_lift_inputs(&yopts).expect_err("a refusal");
            assert!(
                err.message.contains(&format!("the cut point `{bad}`"))
                    && err.message.contains("`--cutpoint`")
                    && err.message.contains("`lift.cutpoints`"),
                "{bad:?}: {}",
                err.message
            );
        }
        let good = YosysOptions {
            cutpoint_signals: vec!["u_dp.sum".to_string(), "g[0].t".to_string()],
            ..Default::default()
        };
        assert!(validate_lift_inputs(&good).is_ok());
    }

    /// mununu#1217 — the names a cut can go wrong on, against one snapshot: a net (cut), a name
    /// of no net, a net inside an instance asked for by its last segment, a bit-select of a net,
    /// and a net of a module yosys does not select from.
    #[test]
    fn x1217_every_cut_point_that_names_no_net_is_found_with_what_it_may_have_meant() {
        let snapshot = r#"{"modules": {
            "top": {"attributes": {"top": 1}, "cells": {}, "netnames": {
                "w": {"hide_name": 0, "bits": [2, 3]},
                "g[0].t": {"hide_name": 0, "bits": [4]},
                "g[0].u.mid": {"hide_name": 0, "bits": [5]},
                "g[1].u.mid": {"hide_name": 0, "bits": [6]},
                "$auto$1": {"hide_name": 1, "bits": [7]}}},
            "stub": {"attributes": {"blackbox": 1}, "cells": {}, "netnames": {
                "inside": {"hide_name": 0, "bits": [2]}}}}}"#;
        let ask = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
            cut_points_on_no_net(snapshot, &names).expect("a netlist")
        };
        assert!(ask(&[]).is_empty());
        assert!(ask(&["w", "g[0].t", "g[1].u.mid"]).is_empty());
        assert_eq!(ask(&["nosuch"]), vec![("nosuch".to_string(), vec![])]);
        assert_eq!(
            ask(&["w", "mid"]),
            vec![(
                "mid".to_string(),
                vec!["g[0].u.mid".to_string(), "g[1].u.mid".to_string()]
            )]
        );
        assert_eq!(
            ask(&["w[1:0]"]),
            vec![("w[1:0]".to_string(), vec!["w".to_string()])]
        );
        assert_eq!(ask(&["inside"]), vec![("inside".to_string(), vec![])]);

        let err = refuse_cut_points_on_no_net(
            snapshot,
            &["w".to_string(), "mid".to_string(), "nosuch".to_string()],
            Path::new("hier.json"),
        )
        .expect_err("a refusal");
        assert!(
            err.message.contains("2 cut point(s) name no net")
                && err
                    .message
                    .contains("`mid` (nets of that name: `g[0].u.mid`, `g[1].u.mid`)")
                && err
                    .message
                    .contains("`nosuch` (no net of the design ends in that name)")
                && err.message.contains("`--cutpoint`"),
            "{}",
            err.message
        );
        assert!(refuse_cut_points_on_no_net(snapshot, &["w".to_string()], Path::new("h")).is_ok());
    }

    /// The missing-module stub's deletion sits between the hierarchy snapshot (which names the
    /// stub in `blackboxed_modules`) and `cutpoint -blackbox` (which would otherwise make it a
    /// deliberate cut); the read keeps an empty module as a black box so the stub survives to the
    /// snapshot at all.
    #[test]
    fn build_script_deletes_missing_module_stubs_after_the_snapshot() {
        use std::path::PathBuf;
        let script = slang_script(&[PathBuf::from("/tmp/foo.sv")], Some("top"), &[], &[], &[]);
        let wj = script.find("write_json").expect("write_json present");
        let del = script
            .find(&format!("delete =A:{MISSING_MODULE_ATTR};"))
            .expect("the delete present");
        let cut = script
            .find("cutpoint -blackbox")
            .expect("cutpoint -blackbox present");
        assert!(wj < del && del < cut, "{script}");
        assert!(script.contains("--empty-blackboxes"), "{script}");
    }

    #[test]
    fn build_script_injects_cutpoint_between_write_json_and_flatten() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/foo.sv")];
        let cuts = vec!["must_refresh".to_string(), "precharge_done".to_string()];
        let script = slang_script(&sources, Some("top"), &cuts, &[], &[]);
        assert!(
            script.contains("cutpoint w:must_refresh w:precharge_done"),
            "explicit cut points missing from script: {script}"
        );
        // Ordering: the control-slice cut points come after the discovery `write_json`
        // snapshot (so state discovery sees the real nets) and before `flatten`.
        let wj = script.find("write_json").expect("write_json present");
        let cut = script
            .find("cutpoint w:must_refresh")
            .expect("explicit cutpoint present");
        let flat = script.find("flatten").expect("flatten present");
        assert!(
            wj < cut && cut < flat,
            "cutpoint must sit between write_json and flatten; wj@{wj} cut@{cut} flatten@{flat}"
        );
    }

    #[test]
    fn build_script_without_cutpoints_has_no_explicit_cutpoint_pass() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/foo.sv")];
        let script = slang_script(&sources, Some("top"), &[], &[], &[]);
        // The blackbox cut is always present; there must be no explicit `cutpoint w:` pass.
        assert!(script.contains("cutpoint -blackbox"));
        assert!(
            !script.contains("cutpoint w:"),
            "no explicit cut points expected: {script}"
        );
    }

    // A3 — the slang RTL frontend read command: ONE `read_slang` over all sources with
    // assertions ignored, no `read_verilog`, and the same frontend-agnostic passes after.
    #[test]
    fn build_script_slang_frontend_uses_read_slang() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/a.sv"), PathBuf::from("/tmp/b.sv")];
        let script = slang_script(&sources, Some("top"), &[], &[], &[]);
        assert!(
            script.contains("read_slang --ignore-assertions"),
            "slang read command missing: {script}"
        );
        assert!(
            script.contains("--ignore-timing"),
            "read_slang must pass --ignore-timing (read_verilog-equivalent #delay handling): {script}"
        );
        assert!(
            script.contains("--top top"),
            "top not passed to read_slang: {script}"
        );
        assert!(
            script.contains("/tmp/a.sv") && script.contains("/tmp/b.sv"),
            "both sources must be read in one read_slang: {script}"
        );
        assert!(
            !script.contains("read_verilog"),
            "read_verilog must not appear on the slang path: {script}"
        );
        // Downstream is frontend-agnostic — the same lift passes run either way.
        assert!(
            script.contains("async2sync")
                && script.contains("dffunmap")
                && script.contains("write_btor"),
            "downstream passes missing: {script}"
        );
    }

    // (b) source-manifest lift — caller-supplied include dirs surface as attached `-I<dir>`
    // flags on the read command (the form `read_slang` and `read_verilog` accept). Without
    // them a `` `include "frag.vh" `` that lives outside the staging tempdir fails. The
    // oracle's read lines carry them too (`test_support`).
    #[cfg(feature = "test_support")]
    #[test]
    fn oracle_read_verilog_forwards_extra_include_dirs() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/top.v")];
        let inc = vec![
            PathBuf::from("/design/include"),
            PathBuf::from("/design/rtl"),
        ];
        assert_eq!(
            oracle_read_cmds(&sources, &inc),
            vec!["read_verilog -formal -sv -I/design/include -I/design/rtl /tmp/top.v"]
        );
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn oracle_chparam_passes_scope_and_quote_correctly() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/dut.sv")];
        // bare NAME → the top module; MODULE.NAME → that module; a non-integer
        // value is quoted; integers pass through.
        let params = vec![
            ("INIT_WAIT".to_string(), "4".to_string()),
            ("u_sub.DEPTH".to_string(), "8".to_string()),
            ("MODE".to_string(), "fast".to_string()),
        ];
        let script = oracle_script(&sources, Some("dut"), &[], &params);
        assert!(
            script.contains("chparam -set INIT_WAIT 4 dut"),
            "bare NAME → top module: {script}"
        );
        assert!(
            script.contains("chparam -set DEPTH 8 u_sub"),
            "MODULE.NAME → that module: {script}"
        );
        assert!(
            script.contains("chparam -set MODE \"fast\" dut"),
            "non-integer value must be quoted: {script}"
        );
        // chparam runs BEFORE hierarchy (so it sizes the design before elaboration).
        let cp = script.find("chparam").expect("chparam present");
        let hi = script.find("hierarchy").expect("hierarchy present");
        assert!(cp < hi, "chparam must precede hierarchy: {script}");
    }

    #[test]
    fn slang_frontend_uses_param_g_not_chparam() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/dut.sv")];
        let params = vec![
            ("INIT_WAIT".to_string(), "4".to_string()),
            ("u_sub.DEPTH".to_string(), "8".to_string()),
        ];
        let script = slang_script(&sources, Some("dut"), &[], &[], &params);
        // slang elaborates at read time, so it takes `-G NAME=VALUE` overrides —
        // chparam (which the read_verilog path uses) would be too late.
        assert!(script.contains("read_slang"), "{script}");
        assert!(
            script.contains("-G INIT_WAIT=4"),
            "bare NAME → -G: {script}"
        );
        assert!(
            script.contains("-G DEPTH=8"),
            "MODULE.NAME → -G on the bare name: {script}"
        );
        assert!(
            !script.contains("chparam"),
            "slang path must NOT emit chparam: {script}"
        );
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn chparam_bare_name_without_top_has_no_module_selection() {
        // Auto-top: a bare NAME gets no module selection — yosys applies it where
        // the parameter exists (and errors if nowhere).
        assert_eq!(
            build_chparam_passes(&[("K".to_string(), "2".to_string())], None),
            "chparam -set K 2; "
        );
        assert_eq!(build_chparam_passes(&[], Some("top")), "");
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn oracle_read_verilog_without_include_dirs_has_no_dash_i() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/tmp/top.v")];
        assert_eq!(
            oracle_read_cmds(&sources, &[]),
            vec!["read_verilog -formal -sv /tmp/top.v"]
        );
    }

    // Slang frontend also forwards the caller dirs (appended after the staging
    // tempdir include the read_slang path already adds).
    #[test]
    fn build_script_read_slang_forwards_extra_include_dirs() {
        use std::path::PathBuf;
        let sources = vec![PathBuf::from("/stage/a.sv")];
        let inc = vec![PathBuf::from("/design/pkg")];
        let script = slang_script(&sources, None, &[], &inc, &[]);
        assert!(
            script.contains(
                "read_slang --ignore-assertions --ignore-timing --empty-blackboxes -I/stage -I/design/pkg /stage/a.sv"
            ),
            "caller include dir not appended on the slang path: {script}"
        );
        // mununu#1138 — a relative staged source (the lift's shape) searches `.`.
        let script = slang_script(&[PathBuf::from("work.sv")], None, &[], &inc, &[]);
        assert!(
            script.contains(
                "read_slang --ignore-assertions --ignore-timing --empty-blackboxes -I. -I/design/pkg work.sv"
            ),
            "{script}"
        );
    }

    /// mununu#1138 — REPRODUCER: the lift's plan runs yosys inside the staging directory and
    /// names every staged file relative to it, so a staging directory with a space (a `TMPDIR`
    /// with one) never reaches the script. Fails on the parent: the script carried the
    /// absolute staging paths and yosys ran where mununu did.
    #[test]
    fn x1138_the_lift_script_names_staged_files_relative_to_the_staging_directory() {
        let dir = Path::new("/tmp/dir with space/mununu-yosys-1");
        let src = "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; \
                   endmodule\n";
        let yopts = YosysOptions {
            top: Some("m".into()),
            additional_sources: vec![("peer.sv".into(), "module p; endmodule\n".into())],
            ..Default::default()
        };
        let plan = plan_lift(src, &yopts, dir).expect("a plan needs no tool");
        assert_eq!(
            plan.yosys_cwd.as_deref(),
            Some(dir),
            "yosys runs in the staging dir"
        );
        assert!(
            !plan.script.contains("dir with space"),
            "no staged path in the script: {}",
            plan.script
        );
        for needle in [
            " -I. work.sv peer.sv",
            "write_json hier.json",
            "write_json clocks.json",
            "write_btor design.btor",
        ] {
            assert!(
                plan.script.contains(needle),
                "{needle} not in {}",
                plan.script
            );
        }
        // The run reads the outputs where the script wrote them.
        assert_eq!(plan.btor_path, dir.join("design.btor"));
        assert_eq!(plan.hier_json_path, dir.join("hier.json"));
        assert_eq!(plan.staged[0].0, dir.join("work.sv"));
    }

    /// mununu#1138 — the per-module output directory is absolute whatever the caller gave: a
    /// relative directory resolves against mununu's working directory, the CLI's empty default
    /// is that directory, an absolute one is kept. mununu#1191 — no script names it any more
    /// (the script's outputs are the module's three files, relative to the staging directory
    /// yosys runs in), so a `"` in it is carried, not refused.
    /// is that directory, an absolute one is kept. mununu#1248 — the per-instance script names
    /// only a file inside the staging directory yosys runs in, so a directory with a space or a
    /// `"` is taken as it is.
    #[test]
    fn x1138_a_relative_per_module_output_directory_is_made_absolute() {
        let cwd = std::env::current_dir().expect("cwd");
        assert_eq!(
            per_module_output_dir(Path::new("build/sub")).expect("relative"),
            cwd.join("build/sub")
        );
        assert_eq!(per_module_output_dir(Path::new("")).expect("empty"), cwd);
        let abs = cwd.join("out dir");
        assert_eq!(per_module_output_dir(&abs).expect("absolute"), abs);
        assert_eq!(
            per_module_output_dir(Path::new("a\"b")).expect("a quote"),
            cwd.join("a\"b")
        );
        // mununu#1191 — the script names its outputs relative to the staging directory yosys
        // runs in (the staged file and its two snapshots); the output directory is written to
        // afterwards, by mununu.
        let script = build_per_instance_script(
            &[PathBuf::from("work.sv")],
            Some("t"),
            "m$t.u_m",
            Path::new(&staged_instance_file(0, "btor2")),
            &[],
        );
        for needle in [
            "write_json instance-0.hier.json; ",
            "write_json instance-0.clocks.json; ",
        ] {
            assert!(script.contains(needle), "{needle} not in {script}");
        }
        assert!(
            script.ends_with("; write_btor instance-0.btor2"),
            "{script}"
        );
    }

    /// mununu#1191 — the flattened lift's script is the clock-scan script and a tail, and it is
    /// the text it was before the split (the lift cache keys on it). The scan script alone —
    /// what the per-module lift runs on the design it composes — writes both snapshots and no
    /// model; the per-module script takes the same clock snapshot, under the module's names.
    #[test]
    fn x1191_every_lift_script_takes_the_clock_snapshot_the_flattened_lift_takes() {
        let read = [read_slang_cmd(
            &[PathBuf::from("work.sv")],
            Some("m"),
            &[],
            &[],
        )];
        let flattened = build_script(
            &read,
            "",
            Some("m"),
            Path::new("design.btor"),
            Path::new("hier.json"),
            &[],
        );
        assert_eq!(
            flattened,
            format!(
                "read_slang --ignore-assertions --ignore-timing --empty-blackboxes --top m -I. \
                 work.sv; hierarchy -top m; proc; {DEAD_MUX_BRANCHES}; write_json hier.json; delete \
                 =A:{MISSING_MODULE_ATTR}; cutpoint -blackbox; memory_collect; flatten; design \
                 -save mununu_pre_clocks; {KEEP_NAMED_NETS}; opt_clean; write_json clocks.json; \
                 design -load mununu_pre_clocks; async2sync; chformal -lower; dffunmap; \
                 {READ_X_AS_FREE}; tee -q -o design.mems.txt dump A:top t:$mem_v2 %i; write_btor design.btor"
            )
        );
        let scan = build_clock_scan_script(
            &read,
            "",
            Some("m"),
            Path::new("hier.json"),
            Path::new("clocks.json"),
            &[],
        );
        let snapshot = clock_snapshot_passes(Path::new("clocks.json"));
        assert!(scan.ends_with(&snapshot), "{scan}");
        assert!(!scan.contains("write_btor"), "the scan writes no model");
        let tail = flattened
            .strip_prefix(scan.as_str())
            .expect("the flattened script starts with the scan script");
        assert_eq!(
            tail,
            format!(
                "; async2sync; chformal -lower; dffunmap; {READ_X_AS_FREE}; tee -q -o design.mems.txt dump A:top t:$mem_v2 %i; write_btor design.btor"
            )
        );

        let per_module = build_per_instance_script(
            &[PathBuf::from("work.sv")],
            Some("m"),
            "m",
            Path::new("instance-0.btor2"),
            &[],
        );
        let at = |needle: &str| {
            per_module
                .find(needle)
                .unwrap_or_else(|| panic!("`{needle}` not in {per_module}"))
        };
        let module_snapshot = clock_snapshot_passes(Path::new("instance-0.clocks.json"));
        // mununu#1248 — the per-instance script flattens first (the instances below it), so its
        // hierarchy snapshot follows `flatten`; the clock snapshot follows the memory pass, as
        // in the flattened script, and both come before the passes that rewrite the storage.
        assert!(at("; flatten; ") < at("write_json instance-0.hier.json; "));
        assert!(at("write_json instance-0.hier.json; ") < at(&module_snapshot));
        assert!(
            per_module.ends_with(&format!(
                "{module_snapshot}{}",
                tail.replace("design.btor", "instance-0.btor2")
                    .replace("design.mems.txt", "instance-0.mems.txt")
            )),
            "{per_module}"
        );
    }

    /// mununu#1191 — one module of the per-module lift, over every shape the flattened lift
    /// refuses of a top. Returned as a design of its own, the module is refused for each of
    /// them, in the flattened lift's words with the module named. Composed into a design whose
    /// clocks were scanned, two clock INPUTS pass (the design decides whether they are two
    /// clocks) and every other root is refused the same way, with what to do on that surface.
    #[test]
    fn x1191_a_module_of_the_per_module_lift_is_refused_as_the_flattened_lift_refuses_a_top() {
        let yopts = YosysOptions::default();
        let shapes = every_refused_clock_shape();
        assert_eq!(shapes.len(), 8, "two input clocks and seven refused roots");
        for (shape, domains) in &shapes {
            let flattened = refuse_merged_clock_domains(domains, &yopts, MergeOptIn::NotOffered)
                .expect_err("a refused shape");
            let rest = flattened
                .message
                .strip_prefix("adapter/yosys: ")
                .expect("the adapter's prefix");
            let only_inputs = domains.iter().all(|d| d.root == ClockRoot::Input);
            for usage in [PerModuleUse::Standalone, PerModuleUse::Composed] {
                let verdict = refuse_module_clocks("m", "top.u_m", domains, &yopts, usage);
                if usage == PerModuleUse::Composed && only_inputs {
                    verdict.unwrap_or_else(|e| {
                        panic!(
                            "{shape}: two clock inputs of a composed module: {}",
                            e.message
                        )
                    });
                    continue;
                }
                let err = verdict
                    .err()
                    .unwrap_or_else(|| panic!("{shape} / {usage:?}: lifted"));
                assert_eq!(err.kind, flattened.kind, "{shape} / {usage:?}");
                assert_eq!(
                    err.message,
                    module_clock_refusal("m", "top.u_m", usage, &flattened.message),
                    "{shape} / {usage:?}"
                );
                // The module's name, then the flattened lift's words, whole; a surface with
                // no merge opt-in is told so once.
                let (named, words) = (err.message.find("`m`"), err.message.find(rest));
                assert!(
                    matches!((named, words), (Some(n), Some(w)) if n < w),
                    "{shape} / {usage:?}: {}",
                    err.message
                );
                assert_eq!(
                    err.message.matches(MERGE_NOT_OFFERED_HERE).count(),
                    1,
                    "{shape} / {usage:?}: {}",
                    err.message
                );
                assert_eq!(
                    err.message.ends_with(COMPOSED_MODULE_REMEDY),
                    usage == PerModuleUse::Composed,
                    "{shape} / {usage:?}: {}",
                    err.message
                );
            }
        }
        // What lifts in both uses: one input clock, and a module with no storage cell.
        let one_input = vec![ClockDomain {
            net: "clk".into(),
            posedge: true,
            cells: 1,
            root: ClockRoot::Input,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        }];
        for usage in [PerModuleUse::Standalone, PerModuleUse::Composed] {
            for domains in [&one_input[..], &[][..]] {
                refuse_module_clocks("m", "top.u_m", domains, &yopts, usage)
                    .unwrap_or_else(|e| panic!("{usage:?}: {}", e.message));
            }
        }
        // A clock input beside a clock that is not one: the composed relaxation asks that
        // EVERY root is an input.
        let mut mixed = one_input.clone();
        mixed.push(ClockDomain {
            net: "gclk".into(),
            posedge: true,
            cells: 1,
            root: ClockRoot::Derived("$and".into()),
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        });
        assert!(
            refuse_module_clocks("m", "top.u_m", &mixed, &yopts, PerModuleUse::Composed).is_err()
        );
    }

    /// mununu#1191 — the one reader of a lift's two snapshots, as each module of the
    /// per-module lift and its design scan now call it: a pair of netlists is the domains, and
    /// a missing or damaged file of either is a lift error naming THAT file.
    #[test]
    fn x1191_the_snapshot_reader_names_whichever_of_the_two_files_is_damaged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (hier, clocks) = staged_snapshot_names(&dir.path().join("instance-0.btor2"));
        assert_ne!(hier, clocks);
        for (netlist, domains) in [(ONE_CLOCK_NETLIST, 1), (COMBINATIONAL_NETLIST, 0)] {
            std::fs::write(&hier, netlist).expect("write");
            std::fs::write(&clocks, netlist).expect("write");
            let (hier_text, flat_text, found) =
                scan_lifted_clocks(&hier, &clocks).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!((hier_text.as_str(), flat_text.as_str()), (netlist, netlist));
            assert_eq!(found.len(), domains);
        }
        let names = |path: &Path| path.file_name().and_then(|n| n.to_str()).map(String::from);
        let (hier_name, clocks_name) = (
            names(&hier).expect("a name"),
            names(&clocks).expect("a name"),
        );
        for (case, text, _) in damaged_snapshots() {
            for (damaged, sound, damaged_name, sound_name) in [
                (&hier, &clocks, &hier_name, &clocks_name),
                (&clocks, &hier, &clocks_name, &hier_name),
            ] {
                std::fs::write(damaged, &text).expect("write");
                std::fs::write(sound, ONE_CLOCK_NETLIST).expect("write");
                let err = scan_lifted_clocks(&hier, &clocks)
                    .expect_err(&format!("{case}: {damaged_name} is not a netlist"));
                assert_eq!(err.kind, AdapterErrorKind::ParseError, "{case}");
                assert!(
                    err.message.contains(damaged_name.as_str())
                        && !err.message.contains(sound_name.as_str()),
                    "{case}: {}",
                    err.message
                );
            }
        }
        std::fs::write(&hier, ONE_CLOCK_NETLIST).expect("write");
        std::fs::remove_file(&clocks).expect("remove");
        let err = scan_lifted_clocks(&hier, &clocks).expect_err("a missing clock snapshot");
        assert!(
            err.message.contains(clocks_name.as_str()),
            "{}",
            err.message
        );
    }

    /// mununu#1191 — the per-module lift through the real tools, beside the flattened lift of
    /// the same sources (the entry that returns a model alone, so both word the refusal for a
    /// surface with no merge opt-in). Every shape the flattened lift refuses of a top is
    /// refused of a module lifted as a design of its own, in the flattened lift's words with
    /// the module named, and of the design the modules are composed into, word for word. A
    /// module whose two clock ports the design ties to one clock is refused on its own and
    /// accepted composed. A module the design instantiates ungated, and whose default
    /// parameters gate its clock, is lifted as instantiated and passes both scans (mununu#1248;
    /// before it, lifted at its defaults, it was refused in both uses). No model reaches the
    /// caller's directory unless every module lifted and passed
    /// its clock scan; a module mununu's own BTOR2 reader then cannot take fails the lift and
    /// leaves the models, the one that reader refused among them.
    ///
    /// Before, every lift below but the last returned models: the per-module script took no
    /// clock snapshot.
    #[test]
    #[ignore = "requires yosys (mununu-sva image)"]
    fn e2e_x1191_the_per_module_lift_refuses_what_the_flattened_lift_refuses() {
        const WRAPPER: &str = "\
module top(input logic clk, input logic en, input logic d, output logic o);
  child u_c(.clk(clk), .en(en), .d(d), .q(o));
endmodule
";
        let child = |body: &str| {
            format!(
                "module child(input logic clk, input logic en, input logic d, output logic q);\n\
                 {body}endmodule\n{WRAPPER}"
            )
        };
        let opts = AdapterOptions::default();
        let top_is = |top: &str| YosysOptions {
            top: Some(top.into()),
            ..Default::default()
        };
        let flattened = |case: &str, src: &str, top: &str| {
            sv_to_btor2(src, &top_is(top))
                .err()
                .unwrap_or_else(|| panic!("{case}: the flattened lift takes `{top}` as a top"))
        };
        let design_domains = |case: &str, src: &str, yopts: &YosysOptions| {
            sv_to_btor2_with_blackboxes(src, yopts)
                .unwrap_or_else(|e| panic!("{case}: {}", e.message))
                .clock_domains
        };
        let standalone = |src: &str| translate_sv_per_module(src, &opts, &top_is("top"));
        let composed = |src: &str| {
            translate_sv_per_module_with_connectivity(src, &opts, &top_is("top"))
                .map(|lift| lift.outputs)
        };
        let refused = |case: &str, lifted: Result<Vec<PerModuleOutput>, AdapterError>| {
            lifted.err().unwrap_or_else(|| panic!("{case}: lifted"))
        };
        let modules = |case: &str, lifted: Result<Vec<PerModuleOutput>, AdapterError>| {
            lifted
                .unwrap_or_else(|e| panic!("{case}: {}", e.message))
                .into_iter()
                .map(|o| o.module_name)
                .collect::<Vec<_>>()
        };

        // (shape, the child's body, what the clock scan finds in the child taken as a top)
        type Found = fn(&[ClockDomain]) -> bool;
        let shapes: [(&str, &str, Found); 4] = [
            (
                "two clocks",
                "  logic a;\n  always_ff @(posedge clk) a <= d;\n  \
                 always_ff @(posedge en) q <= a;\n",
                |found| found.len() == 2 && found.iter().all(|d| d.root == ClockRoot::Input),
            ),
            (
                "a gated clock",
                "  logic gclk;\n  assign gclk = clk & en;\n  \
                 always_ff @(posedge gclk) q <= d;\n",
                |found| {
                    found
                        .iter()
                        .any(|d| matches!(d.root, ClockRoot::Derived(_)))
                },
            ),
            (
                "a divided clock",
                "  logic div;\n  always_ff @(posedge clk) div <= div ^ en;\n  \
                 always_ff @(posedge div) q <= d;\n",
                |found| {
                    found
                        .iter()
                        .any(|d| matches!(d.root, ClockRoot::Derived(_)))
                },
            ),
            (
                "a constant clock",
                "  logic a;\n  wire pclk = 1'b0;\n  always_ff @(posedge clk) a <= d ^ en;\n  \
                 always_ff @(posedge pclk) q <= a;\n",
                |found| {
                    found
                        .iter()
                        .any(|d| matches!(d.root, ClockRoot::Constant { .. }))
                },
            ),
        ];
        for (shape, body, found) in shapes {
            let src = child(body);
            let domains = design_domains(
                shape,
                &src,
                &YosysOptions {
                    merge_clock_domains: true,
                    ..top_is("child")
                },
            );
            assert!(
                found(&domains),
                "{shape}: {}",
                describe_clock_domains(&domains)
            );
            let of_child = flattened(shape, &src, "child");
            let alone = refused(shape, standalone(&src));
            assert_eq!(alone.kind, of_child.kind, "{shape}");
            assert_eq!(
                alone.message,
                module_clock_refusal(
                    "child",
                    "top.u_c",
                    PerModuleUse::Standalone,
                    &of_child.message
                ),
                "{shape}"
            );
            // The wrapper passes the child's ports through, so the design has the child's
            // clocks: it is refused before any module is lifted, as the flattened lift does.
            let of_design = flattened(shape, &src, "top");
            let design = refused(shape, composed(&src));
            assert_eq!(design.kind, of_design.kind, "{shape}");
            assert_eq!(design.message, of_design.message, "{shape}");
        }

        // Two clock ports on the module, one clock in the design.
        const TIED_PORTS: &str = "\
module pair(input logic clk_a, input logic clk_b, input logic d, output logic q);
  logic a;
  always_ff @(posedge clk_a) a <= d;
  always_ff @(posedge clk_b) q <= a;
endmodule
module top(input logic clk, input logic d, output logic o);
  pair u_p(.clk_a(clk), .clk_b(clk), .d(d), .q(o));
endmodule
";
        let domains = design_domains("tied ports", TIED_PORTS, &top_is("top"));
        assert_eq!(domains.len(), 1, "{}", describe_clock_domains(&domains));
        let of_pair = flattened("tied ports", TIED_PORTS, "pair");
        assert_eq!(
            refused("tied ports, alone", standalone(TIED_PORTS)).message,
            module_clock_refusal(
                "pair",
                "top.u_p",
                PerModuleUse::Standalone,
                &of_pair.message
            )
        );
        assert_eq!(
            modules("tied ports, composed", composed(TIED_PORTS)),
            ["pair"]
        );

        // The design instantiates the stage ungated; the stage's default parameter gates it.
        const GATED_BY_DEFAULT: &str = "\
module stage #(parameter int GATE = 1)
              (input logic clk, input logic en, input logic d, output logic q);
  logic gclk;
  if (GATE) begin : g
    assign gclk = clk & en;
  end else begin : g
    assign gclk = clk;
  end
  always_ff @(posedge gclk) q <= d;
endmodule
module top(input logic clk, input logic en, input logic d, output logic o);
  stage #(.GATE(0)) u_s(.clk(clk), .en(en), .d(d), .q(o));
endmodule
";
        let domains = design_domains("gated by default", GATED_BY_DEFAULT, &top_is("top"));
        assert!(
            domains.len() == 1 && domains[0].root == ClockRoot::Input,
            "{}",
            describe_clock_domains(&domains)
        );
        // mununu#1248 — the instance is lifted as the design elaborates it (GATE = 0), so it has
        // the one clean clock the design has and passes both scans; the type lifted as a top of
        // its own (GATE = 1) is still refused by the flattened lift, which is not what the
        // per-module lift reads any more.
        let _refused_as_a_top = flattened("gated by default", GATED_BY_DEFAULT, "stage");
        assert_eq!(
            modules("gated by default, alone", standalone(GATED_BY_DEFAULT)),
            ["stage"]
        );
        assert_eq!(
            modules("gated by default, composed", composed(GATED_BY_DEFAULT)),
            ["stage"]
        );

        // The first module passes and the second is refused: nothing is left in the directory
        // the caller asked the models to be kept in. Composed, both pass and both are kept.
        const ONE_REFUSED: &str = "\
module a_ok(input logic clk, input logic d, output logic q);
  always_ff @(posedge clk) q <= d;
endmodule
module z_two(input logic clk_a, input logic clk_b, input logic d, output logic q);
  logic a;
  always_ff @(posedge clk_a) a <= d;
  always_ff @(posedge clk_b) q <= a;
endmodule
module top(input logic clk, input logic d, output logic o);
  logic m;
  a_ok u_a(.clk(clk), .d(d), .q(m));
  z_two u_z(.clk_a(clk), .clk_b(clk), .d(m), .q(o));
endmodule
";
        let out = tempfile::tempdir().expect("tempdir");
        let kept = || {
            let mut names: Vec<String> = std::fs::read_dir(out.path())
                .expect("read_dir")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let keep = YosysOptions {
            per_module_output_dir: Some(out.path().to_path_buf()),
            ..top_is("top")
        };
        let of_two = flattened("one refused", ONE_REFUSED, "z_two");
        assert_eq!(
            refused(
                "one refused",
                translate_sv_per_module(ONE_REFUSED, &opts, &keep)
            )
            .message,
            module_clock_refusal(
                "z_two",
                "top.u_z",
                PerModuleUse::Standalone,
                &of_two.message
            )
        );
        assert_eq!(kept(), Vec::<String>::new(), "a refused lift kept files");
        let ConnectedLift { outputs, .. } =
            translate_sv_per_module_with_connectivity(ONE_REFUSED, &opts, &keep)
                .unwrap_or_else(|e| panic!("one clock in the design: {}", e.message));
        for o in &outputs {
            let path = o
                .btor2_path
                .as_deref()
                .unwrap_or_else(|| panic!("`{}` was kept and is not named", o.module_name));
            assert_eq!(path, out.path().join(format!("{}.btor2", o.module_name)));
            let model = std::fs::read_to_string(path).expect("the kept model");
            assert!(model.contains(" sort "), "`{}`: {model}", o.module_name);
        }
        // Each kept model has the yosys log that produced it beside it (mununu#1248).
        assert_eq!(
            kept(),
            [
                "a_ok.btor2",
                "a_ok.yosys.log",
                "z_two.btor2",
                "z_two.yosys.log"
            ]
        );

        // Every module lifts and passes its clock scan, and mununu's own reader cannot take one
        // of them (more input combinations per step than it enumerates): the lift fails, and
        // the models the caller asked for are there — the kept file is the one the reader
        // refuses when it is read directly.
        const READER_REFUSES: &str = "\
module wide(input logic clk, input logic [11:0] d, output logic q);
  always_ff @(posedge clk) q <= ^d;
endmodule
module top(input logic clk, input logic [11:0] d, output logic o);
  wide u_w(.clk(clk), .d(d), .q(o));
endmodule
";
        let out = tempfile::tempdir().expect("tempdir");
        let keep = YosysOptions {
            per_module_output_dir: Some(out.path().to_path_buf()),
            ..top_is("top")
        };
        let err = refused(
            "the reader refuses",
            translate_sv_per_module(READER_REFUSES, &opts, &keep),
        );
        let model = std::fs::read_to_string(out.path().join("wide.btor2"))
            .expect("the model is kept although the reader refused it");
        let Err(direct) = crate::adapter::btor2::Btor2Adapter::translate(&model, &opts) else {
            panic!("the reader refuses the kept model read directly");
        };
        assert_eq!(
            err.kind, direct.kind,
            "{} / {}",
            err.message, direct.message
        );
    }

    /// mununu#1138 — a caller include directory with a space in its path is staged as a link
    /// and the script names the link, so nothing of the caller's path reaches `read_slang`; an
    /// empty path is refused naming `--include-dir` (a missing one is slang's own warning).
    #[test]
    fn an_include_directory_is_staged_as_a_link_the_script_names() {
        let root = std::env::temp_dir().join(format!("mununu inc {}", std::process::id()));
        std::fs::create_dir_all(root.join("inc")).expect("mkdir");
        let yopts = YosysOptions {
            top: Some("m".into()),
            extra_include_dirs: vec![
                root.join("inc"),
                PathBuf::from("rel/inc2"),
                // One component, and the forms `--design-dir rtl/` derives: a relative target
                // would dangle beside the link (the second cross-review of #1169).
                PathBuf::from("inc"),
                PathBuf::from("."),
                PathBuf::from("rtl"),
            ],
            ..Default::default()
        };
        let dir = Path::new("/tmp/staging dir/mununu-yosys-9");
        let src =
            "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; endmodule\n";
        let planned = plan_lift(src, &yopts, dir);
        if cfg!(unix) {
            let plan = planned.expect("a plan needs no tool");
            assert!(
                plan.script
                    .contains(" -I. -Iinc0 -Iinc1 -Iinc2 -Iinc3 -Iinc4 work.sv"),
                "{}",
                plan.script
            );
            assert!(!plan.script.contains("mununu inc"), "{}", plan.script);
            assert_eq!(plan.include_links[0], (dir.join("inc0"), root.join("inc")));
            let cwd = std::env::current_dir().expect("cwd");
            assert_eq!(
                plan.include_links[1].1,
                cwd.join("rel/inc2"),
                "a relative directory is made absolute, links unresolved"
            );
            for (i, want) in [(2, cwd.join("inc")), (3, cwd.clone()), (4, cwd.join("rtl"))] {
                assert_eq!(
                    plan.include_links[i].1, want,
                    "a one-component relative directory is joined onto the working directory"
                );
                assert!(plan.include_links[i].1.is_absolute());
            }
        } else {
            // No links on this platform: the directory with a space is the documented refusal
            // naming the flag, and a plain one is written as its absolute path, no link.
            let Err(err) = planned else {
                panic!("a spaced include directory needs a link to be accepted")
            };
            assert!(err.message.contains("--include-dir"), "{}", err.message);
            let plain = YosysOptions {
                top: Some("m".into()),
                extra_include_dirs: vec![PathBuf::from("rel/inc2")],
                ..Default::default()
            };
            let plan = plan_lift(src, &plain, dir).expect("a plan needs no tool");
            assert!(plan.include_links.is_empty());
        }
        let _ = std::fs::remove_dir_all(&root);
        let empty = YosysOptions {
            extra_include_dirs: vec![PathBuf::new()],
            ..Default::default()
        };
        let err = validate_lift_inputs(&empty).expect_err("an empty path");
        assert!(err.message.contains("--include-dir"), "{}", err.message);
    }

    /// mununu#1138 — a tool path from the environment with a separator is made absolute before
    /// yosys moves into the staging directory; a bare name stays a `$PATH` lookup.
    #[test]
    fn a_relative_tool_path_with_a_separator_is_made_absolute() {
        let cwd = std::env::current_dir().expect("cwd");
        assert_eq!(
            absolute_if_relative_path(Path::new("./oss-cad-suite/bin/yosys")),
            cwd.join("./oss-cad-suite/bin/yosys")
        );
        assert_eq!(
            absolute_if_relative_path(Path::new("tools/slang.so")),
            cwd.join("tools/slang.so")
        );
        assert_eq!(
            absolute_if_relative_path(Path::new("yosys")),
            PathBuf::from("yosys")
        );
        // An absolute path in the platform's own form (`/usr/bin/yosys` has no drive on
        // Windows, where it is drive-relative and joined like any other relative path).
        let absolute = cwd.join("bin").join("yosys");
        assert_eq!(absolute_if_relative_path(&absolute), absolute);
        let _p = crate::adapter::env_var::override_for_test("MUNUNU_YOSYS_PATH", "tools/yosys");
        assert_eq!(
            locate_yosys().expect("the variable wins"),
            cwd.join("tools/yosys")
        );
        let _m =
            crate::adapter::env_var::override_for_test("MUNUNU_YOSYS_SLANG_PLUGIN", "./slang.so");
        assert_eq!(
            slang_plugin_arg().as_deref(),
            Some(cwd.join("./slang.so").to_string_lossy().as_ref())
        );
    }

    /// mununu#1138 — a relative staging root is made absolute before the per-call directory is
    /// created, so the absolute `-l` log and output paths hold wherever yosys runs.
    #[test]
    fn a_relative_staging_root_is_made_absolute() {
        let _r = crate::adapter::env_var::override_for_test(
            "MUNUNU_LIFT_STAGING_ROOT",
            "target/mununu-staging-test",
        );
        let tmp = TempDir::new("mununu-root-test").expect("tempdir");
        assert!(tmp.path().is_absolute(), "{}", tmp.path().display());
        assert!(
            tmp.path().starts_with(
                std::env::current_dir()
                    .expect("cwd")
                    .join("target/mununu-staging-test")
            ),
            "{}",
            tmp.path().display()
        );
    }

    /// mununu#1138 — a yosys-native command (`write_btor`, `write_json`, `read_verilog`) takes
    /// a path with a space as one quoted token; a bare path stays bare (the scripts the tests
    /// above assert on are unchanged).
    #[test]
    fn a_yosys_native_path_with_a_space_is_quoted_as_one_token() {
        assert_eq!(
            yosys_path_arg(Path::new("/out dir/m.btor2")),
            "\"/out dir/m.btor2\""
        );
        assert_eq!(yosys_path_arg(Path::new("m.btor2")), "m.btor2");
        let script = build_per_instance_script(
            &[PathBuf::from("work.sv")],
            None,
            "m",
            Path::new("/out dir/m.btor2"),
            &[],
        );
        assert!(
            script.ends_with("write_btor \"/out dir/m.btor2\""),
            "{script}"
        );
    }

    /// mununu#1138 — the lift under a staging root with a space in its path (the shape of a
    /// `TMPDIR` with one): the design lifts, and the staging really happened there.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys); run by the e2e sweep"]
    fn e2e_the_lift_runs_under_a_staging_root_with_a_space() {
        let root =
            std::env::temp_dir().join(format!("mununu dir with space {}", std::process::id()));
        std::fs::create_dir_all(&root).expect("the spaced root");
        let _root = crate::adapter::env_var::override_for_test("MUNUNU_LIFT_STAGING_ROOT", &root);
        let _keep = crate::adapter::env_var::override_for_test("MUNUNU_KEEP_YOSYS_TMP", "1");
        let src = "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; \
                   endmodule\n";
        let out = sv_to_btor2_with_blackboxes(
            src,
            &YosysOptions {
                top: Some("m".into()),
                ..Default::default()
            },
        )
        .expect("the design lifts under a staging root with a space");
        assert!(out.btor2.contains("next"), "{}", out.btor2);
        let staged: Vec<_> = std::fs::read_dir(&root)
            .expect("the root is readable")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("mununu-yosys-"))
            .collect();
        assert!(!staged.is_empty(), "the lift staged under the spaced root");
        let _ = std::fs::remove_dir_all(&root);
    }

    // (b) end-to-end — an include-only fragment (a mid-`always` statement, NOT a
    // standalone compilation unit) resolves via `extra_include_dirs` `-I`, so the
    // design lifts WITHOUT the fragment being passed as a compiled source (which
    // yosys would parse in isolation → `syntax error, unexpected TOK_*`). This is
    // the per-design source-manifest multi-file lift the AssertLLM2 corpus needs.
    // yosys-gated (`#[ignore]`, like the other lift e2e tests); the script-level
    // mechanism is covered by the non-ignored `build_script_*_forwards_*` tests.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys); run by the e2e sweep"]
    fn e2e_extra_include_dirs_resolves_fragment_without_standalone_compile() {
        let tmp = TempDir::new("mununu-inc-e2e").expect("tempdir");
        let inc = tmp.path().join("inc");
        std::fs::create_dir_all(&inc).expect("mkdir inc");
        std::fs::write(inc.join("counter_body.vh"), "q <= q + 8'd1;\n").expect("write frag");
        let top = "module top(input clk, input rst, output reg [7:0] q);\n\
                   always @(posedge clk) begin\n\
                   if (rst) q <= 8'd0; else begin\n\
                   `include \"counter_body.vh\"\n\
                   end end endmodule\n";

        // WITH the include dir → the `\`include` resolves and the design lifts.
        let with_inc = YosysOptions {
            top: Some("top".to_string()),
            extra_include_dirs: vec![inc.clone()],
            ..Default::default()
        };
        let lifted = sv_to_btor2(top, &with_inc);
        assert!(
            lifted.as_ref().is_ok_and(|b| !b.is_empty()),
            "expected a clean lift with -I<incdir>, got {lifted:?}"
        );

        // WITHOUT it (and without passing the fragment as a source) → the include
        // cannot be resolved, so the lift fails cleanly rather than silently.
        let no_inc = YosysOptions {
            top: Some("top".to_string()),
            ..Default::default()
        };
        assert!(
            sv_to_btor2(top, &no_inc).is_err(),
            "expected the lift to fail when the include dir is absent"
        );
    }

    // (a) a non-constant `while` loop — rejected by yosys `read_verilog` ("While loops are
    // only allowed in constant functions!"), the real corpus lift blocker (AssertLLM2 `xgate`)
    // — elaborates under `read_slang`. yosys + read_slang gated → the `mununu-sva` image.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang); run by the e2e sweep"]
    fn e2e_slang_lifts_a_non_constant_while_loop() {
        let src = "module m(input [3:0] n, output reg [7:0] y);\n\
                   integer i;\n\
                   always @* begin\n\
                     y = 8'd0; i = 0;\n\
                     while (i < n) begin y = y + 8'd1; i = i + 1; end\n\
                   end\n\
                   endmodule\n";
        let slang = YosysOptions {
            top: Some("m".to_string()),
            ..Default::default()
        };
        let lifted = sv_to_btor2(src, &slang);
        assert!(
            lifted.as_ref().is_ok_and(|b| !b.is_empty()),
            "the slang front-end should lift the while loop, got {lifted:?}"
        );
    }

    /// mununu#1303 — a 16-bit register written in part beside one written in full: the x
    /// reading adds one cell for the unwritten bits, and the dead-branch pass run after
    /// `dffunmap` left both registers undriven.
    const X1303_PARTSEL: &str = "module partsel (input logic clk, input logic rst_n, input logic [3:0] val);\n\
        logic [15:0] a_q;\n  logic [15:0] b_q;\n\
        always_ff @(posedge clk or negedge rst_n) begin\n\
          if (!rst_n) begin a_q <= '0; b_q <= '0; end\n\
          else begin a_q[11:8] <= val; b_q <= {12'b0, val}; end\n\
        end\n\
      endmodule\n";

    /// mununu#1303 — a mux whose output reaches only a named wire through a connection: sv2v
    /// lowers the 64-bit sink to a plain `assign`, so the `$mux` has no cell, port or `keep`
    /// root (the minted-expression oracle's `r3`, 2026-12-10).
    const X1303_NAMED_WIRE_SINK: &str = "module t (input logic clk, input logic c, input logic [3:0] a, output logic [1:0] y);\n\
        logic signed [63:0] r;\n\
        assign r = c ? $countones(6'h2a * 2'd3) : a[2:1];\n\
        always_ff @(posedge clk) y <= a[1:0];\n\
      endmodule\n";

    /// mununu#1303 — the same with no width conversion at all.
    const X1303_UNREAD_WIRE: &str = "module t (input logic clk, input logic c, input logic [3:0] a, output logic [1:0] y);\n\
        logic [1:0] k;\n\
        assign k = c ? 2'd1 : a[1:0];\n\
        always_ff @(posedge clk) y <= a[1:0];\n\
      endmodule\n";

    /// mununu#1303 — a wire the design marks `(* keep *)` beside one it does not: the bracket's
    /// marks must leave the first and not the second.
    const X1303_USER_KEEP: &str = "module t (input logic clk, input logic c, input logic [1:0] a, output logic [1:0] y);\n\
        (* keep *) logic [1:0] k;\n\
        logic [1:0] r;\n\
        assign k = c ? 2'd1 : a;\n\
        assign r = c ? 2'd2 : a;\n\
        always_ff @(posedge clk) y <= r;\n\
      endmodule\n";

    /// mununu#1303 — the unread wire sits in a submodule: the pass runs before `flatten` in the
    /// flattened script, so the bracket must mark the wires of every module.
    const X1303_SUBMODULE_WIRE: &str = "module sub (input wire c, input wire [3:0] a, output wire [1:0] o);\n\
        wire [1:0] w;\n\
        assign w = c ? 2'd1 : a[2:1];\n\
        assign o = a[1:0];\n\
      endmodule\n\
      module top (input wire clk, input wire c, input wire [3:0] a, output reg [1:0] y);\n\
        wire [1:0] o;\n\
        sub u (.c(c), .a(a), .o(o));\n\
        always @(posedge clk) y <= o;\n\
      endmodule\n";

    /// mununu#1303 — a sync-reset case whose `default:` arm is `default_arm`: `proc` leaves a
    /// dead undef in its mux tree whatever the arm says (the inner mux's else branch, overridden
    /// by the reset mux); a `'x` in the arm is the one live undef.
    fn x1303_case(default_arm: &str) -> String {
        format!(
            "module t(input logic clk, input logic rst_n, input logic d, output logic [1:0] st);\n\
               always_ff @(posedge clk)\n\
                 if (!rst_n) st <= 2'd0;\n\
                 else case (st)\n\
                   2'd0: st <= d ? 2'd1 : 2'd0;\n\
                   2'd1: st <= 2'd2;\n\
                   default: st <= {default_arm};\n\
                 endcase\n\
             endmodule\n"
        )
    }

    /// mununu#1303 — every shape the dead-branch pass must leave driven, as `(what, top,
    /// source)`: the ones it has left undriven (a register after `dffunmap`, a mux read only by
    /// a named wire) and the ones its bracket must not disturb. A new shape of the class is a
    /// row here; `x1303_no_lift_script_leaves_a_signal_undriven` lifts each on every frontend.
    fn x1303_shapes() -> Vec<(&'static str, &'static str, String)> {
        vec![
            (
                "a register written in part beside one written in full",
                "partsel",
                X1303_PARTSEL.to_string(),
            ),
            (
                "a mux read only by a named 64-bit wire",
                "t",
                X1303_NAMED_WIRE_SINK.to_string(),
            ),
            (
                "a mux read only by a named wire of its own width",
                "t",
                X1303_UNREAD_WIRE.to_string(),
            ),
            (
                "a wire the design marks keep beside one it does not",
                "t",
                X1303_USER_KEEP.to_string(),
            ),
            (
                "a submodule's unread wire, lifted before flatten",
                "top",
                X1303_SUBMODULE_WIRE.to_string(),
            ),
            ("a sync-reset case with no x", "t", x1303_case("2'd0")),
            ("a sync-reset case with a default 'x", "t", x1303_case("'x")),
        ]
    }

    /// The frontends the lift has here: read_slang, and the sv2v + `read_verilog` oracle when
    /// `test_support` builds it and sv2v is on PATH (required under `MUNUNU_REQUIRE_TOOLS=1`).
    fn x1303_frontends() -> Vec<SvFrontend> {
        let slang = YosysOptions::default().frontend;
        #[cfg(feature = "test_support")]
        if crate::adapter::require_tool("sv2v", sv2v_available()) {
            return vec![slang, SvFrontend::Verilog];
        }
        vec![slang]
    }

    /// One lift of `src` through the real flattened script — the plan, its staging (sv2v for
    /// the oracle frontend) and one yosys run, as [`run_sv_flatten_btor2_concrete`] does them —
    /// returning the kept yosys log, the BTOR2, the hierarchy snapshot and the clock snapshot.
    fn x1303_lift(src: &str, yopts: &YosysOptions) -> (String, String, String, String) {
        let yosys = locate_yosys().expect("yosys");
        let tmp = TempDir::new("mununu-x1303").expect("a staging directory");
        let plan = plan_lift(src, yopts, tmp.path()).expect("the lift plan");
        stage_lift(&plan).expect("the staged sources");
        let out = run_lift_script(&yosys, &plan, &plan.script).expect("yosys ran");
        assert!(
            out.status.success(),
            "yosys failed on {}:\n{}\n{}\n{}",
            plan.script,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            yosys_log_errors(&lift_log_path(&plan))
        );
        let read = |p: &Path| {
            std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        };
        (
            read(&lift_log_path(&plan)),
            read(&plan.btor_path),
            read(&plan.hier_json_path),
            read(&clock_json_path(&plan.btor_path)),
        )
    }

    /// The anonymous inputs of a BTOR2 text — `N input S` with no symbol, what `setundef
    /// -anyseq` makes of a signal nothing drives.
    fn anonymous_inputs(btor2: &str) -> Vec<&str> {
        btor2
            .lines()
            .filter(|l| {
                let fields: Vec<&str> = l
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .collect();
                fields.len() == 3 && fields[1] == "input"
            })
            .collect()
    }

    /// The wires of every module of a `write_json` snapshot that carry a `keep` attribute, sorted.
    fn kept_wires(netlist_json: &str) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(netlist_json).expect("a yosys netlist");
        let mut kept: Vec<String> = v["modules"]
            .as_object()
            .into_iter()
            .flatten()
            .flat_map(|(_, m)| m["netnames"].as_object().into_iter().flatten())
            .filter(|(_, net)| net["attributes"].get("keep").is_some())
            .map(|(name, _)| name.clone())
            .collect();
        kept.sort();
        kept
    }

    /// mununu#1303 — the tripwire of the class: no lift script leaves a signal undriven. The
    /// dead-branch pass did it twice (a register after `dffunmap`, a mux read only by a named
    /// wire), each time read by `setundef -anyseq` as an anonymous free input and refused by
    /// #507 with the cause unattributed. Every shape of [`x1303_shapes`] goes through the real
    /// flattened script on every frontend here; the kept yosys log must carry no `No driver for
    /// signal` and the BTOR2 no anonymous input. yosys + read_slang (and sv2v for the oracle)
    /// gated → the tool-required tier.
    #[test]
    fn x1303_no_lift_script_leaves_a_signal_undriven() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        for frontend in x1303_frontends() {
            for (what, top, src) in x1303_shapes() {
                let yopts = YosysOptions {
                    top: Some(top.to_string()),
                    frontend,
                    ..Default::default()
                };
                let (log, btor2, _, _) = x1303_lift(&src, &yopts);
                let undriven: Vec<&str> = log
                    .lines()
                    .filter(|l| l.contains("No driver for signal"))
                    .collect();
                assert!(
                    undriven.is_empty(),
                    "{what} ({}): the lift left a signal undriven: {undriven:?}\n{btor2}",
                    frontend.lift_label()
                );
                let anonymous = anonymous_inputs(&btor2);
                assert!(
                    anonymous.is_empty(),
                    "{what} ({}): anonymous input(s) {anonymous:?} in\n{btor2}",
                    frontend.lift_label()
                );
            }
        }
    }

    /// mununu#1326 — the issue's fixture, edn's `prim_fifo_sync` shape: a packed array of 13
    /// words read on a 4-bit index. `mem[13]` is `x` in SystemVerilog. yosys-slang lowers the
    /// read to a `$bmux` tree whose out-of-range leaves are `x`; sv2v rewrites it to
    /// `mem[idx * 8 +: 8]`, a `$shiftx`.
    const X1326_PACKED_ARRAY: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [12:0][7:0] mem;\n\
        always_ff @(posedge clk) if (we) mem[idx] <= wd;\n\
        assign rd = mem[idx];\n\
      endmodule\n";

    /// mununu#1326 — the same words as one vector, read with a dynamic part-select: a `$shiftx`
    /// on BOTH front ends, written by `write_btor` with zero fill until the x reading mapped it.
    const X1326_VECTOR: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [103:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8 +: 8] <= wd;\n\
        assign rd = vec[idx*8 +: 8];\n\
      endmodule\n";

    /// mununu#1326 — a part-select that is not a whole word: for `idx` in 10..12 some bits are
    /// in range and some past the end, so the mask is per bit.
    const X1326_MISALIGNED: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [3:0] wd, output logic [3:0] rd);\n\
        logic [12:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx +: 4] <= wd;\n\
        assign rd = vec[idx +: 4];\n\
      endmodule\n";

    /// mununu#1326 — a signed index: the `$shiftx` carries `B_SIGNED`, and a negative index is
    /// past the other end.
    const X1326_SIGNED_INDEX: &str = "module t(input logic clk, input logic signed [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [103:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8 +: 8] <= wd;\n\
        assign rd = vec[idx*8 +: 8];\n\
      endmodule\n";

    /// mununu#1326 — a part-select WRITE with no dynamic read: yosys-slang places the written
    /// word with a widening `$shiftx` that a `$bwmux` masks; the x reading must leave it alone,
    /// or every such register carries a dead free cell of the vector's width in its cone.
    const X1326_WRITE_ONLY: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [103:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8 +: 8] <= wd;\n\
        assign rd = vec[7:0];\n\
      endmodule\n";

    /// mununu#1326 — a dynamic select that CANNOT run past its vector (16 words, a 4-bit index):
    /// the same `$shiftx`, the same mapping — its index is a 32- or 33-bit signed value on both
    /// front ends — and a free cell nothing observes, which the unobservable-cell pass removes.
    const X1326_IN_RANGE: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [127:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8 +: 8] <= wd;\n\
        assign rd = vec[idx*8 +: 8];\n\
      endmodule\n";

    /// mununu#1326 — a part-select write into a vector of ONE word: yosys-slang's placement is
    /// a same-width `$shiftx`, which the first techmap run leaves and the second reads as `x`; the
    /// `$bwmux` masks every bit of it the index puts past the end, so the cell is dead and the
    /// pass removes it. `read_verilog` lowers the write with `$shift` cells: nothing to read.
    const X1326_SAME_WIDTH_WRITE: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [7:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8 +: 8] <= wd;\n\
        assign rd = vec;\n\
      endmodule\n";

    /// mununu#1326 — a single-bit select: `vec[idx]` on 8 bits with a 4-bit `idx`, one 1-bit cell.
    const X1326_SINGLE_BIT: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic wd, output logic rd);\n\
        logic [7:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx] <= wd;\n\
        assign rd = vec[idx];\n\
      endmodule\n";

    /// mununu#1326 — a descending part-select (`-:`), 13 words of 8 bits, a 4-bit `idx`.
    const X1326_DESCENDING: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [103:0] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8+7 -: 8] <= wd;\n\
        assign rd = vec[idx*8+7 -: 8];\n\
      endmodule\n";

    /// mununu#1326 — a vector that does not start at bit 0 (`[111:8]`), 13 words, a 4-bit `idx`.
    const X1326_NONZERO_BASE: &str = "module t(input logic clk, input logic [3:0] idx, input logic we, input logic [7:0] wd, output logic [7:0] rd);\n\
        logic [111:8] vec;\n\
        always_ff @(posedge clk) if (we) vec[idx*8+8 +: 8] <= wd;\n\
        assign rd = vec[idx*8+8 +: 8];\n\
      endmodule\n";

    /// mununu#1326 — the shape the write-placement rule must NOT catch: a same-width READ whose
    /// `Y` drives a `$bwmux`'s `B` (hand-built RTLIL — no front end measured makes one). Read as
    /// `x` like any read; the same netlist without the `$bwmux` is the control.
    const X1326_READ_INTO_BWMUX_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\vec_in
  wire width 3 input 2 \\idx
  wire width 8 input 3 \\sel
  wire width 8 output 4 \\y
  wire width 8 \\rd
  cell $shiftx \\r
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 0
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 3
    parameter \\Y_WIDTH 8
    connect \\A \\vec_in
    connect \\B \\idx
    connect \\Y \\rd
  end
  cell $bwmux \\m
    parameter \\WIDTH 8
    connect \\A \\vec_in
    connect \\B \\rd
    connect \\S \\sel
    connect \\Y \\y
  end
end
";

    /// The control of [`X1326_READ_INTO_BWMUX_RTLIL`]: the same read, no `$bwmux`.
    const X1326_READ_ALONE_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\vec_in
  wire width 3 input 2 \\idx
  wire width 8 output 4 \\rd
  cell $shiftx \\r
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 0
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 3
    parameter \\Y_WIDTH 8
    connect \\A \\vec_in
    connect \\B \\idx
    connect \\Y \\rd
  end
end
";

    /// mununu#1326 — a widening write placement a second reader shares: its `Y` drives a
    /// `$bwmux`'s `B` AND an output port (hand-built RTLIL — no front end measured makes one).
    /// That reader sees the bits past the end, so the cell is read as `x`, not left as a shift.
    const X1326_SHARED_PLACEMENT_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 input 4 \\sel
  wire width 16 output 5 \\y
  wire width 16 output 6 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
end
";

    /// The control of [`X1326_SHARED_PLACEMENT_RTLIL`]: the same placement, the `$bwmux` its
    /// only reader and its `S` the placement's own window (a `$shift` of all-ones by the same
    /// amount, as yosys-slang lowers a part-select write) — a plain zero-filling shift, no free
    /// cell, exact.
    const X1326_PLACEMENT_ALONE_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 output 4 \\y
  wire width 16 \\placed
  wire width 16 \\window
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $shift \\w
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A 8'11111111
    connect \\B \\idx
    connect \\Y \\window
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\window
    connect \\Y \\y
  end
end
";

    /// mununu#1344 — the one-cell instance of the open shape: the same placement, the `$bwmux`
    /// its only reader, but `S` a free input and not the placement's window, so a bit of `sel`
    /// set outside the window reads `placed` past the end of `wd` — `x` in yosys, 0 in the
    /// model. Pinned at its current value (no free cell); a change here is the fix landing.
    const X1326_PLACEMENT_FREE_WINDOW_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 input 4 \\sel
  wire width 16 output 5 \\y
  wire width 16 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
end
";

    /// mununu#1326 — the shared placement read by a second `$bwmux` on its `A`.
    const X1326_PLACEMENT_READ_ON_A_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 input 4 \\sel
  wire width 16 input 5 \\other
  wire width 16 output 6 \\y
  wire width 16 output 7 \\z
  wire width 16 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
  cell $bwmux \\n
    parameter \\WIDTH 16
    connect \\A \\placed
    connect \\B \\other
    connect \\S \\sel
    connect \\Y \\z
  end
end
";

    /// mununu#1326 — the shared placement read by a second `$bwmux` on its `S`.
    const X1326_PLACEMENT_READ_ON_S_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 input 4 \\sel
  wire width 16 input 5 \\other
  wire width 16 output 6 \\y
  wire width 16 output 7 \\z
  wire width 16 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
  cell $bwmux \\n
    parameter \\WIDTH 16
    connect \\A \\other
    connect \\B \\vec_in
    connect \\S \\placed
    connect \\Y \\z
  end
end
";

    /// mununu#1326 — the placement read by its own `$bwmux` on `A` and `B` alike.
    const X1326_PLACEMENT_READ_ON_A_AND_B_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 4 \\sel
  wire width 16 output 6 \\y
  wire width 16 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\placed
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
end
";

    /// mununu#1344 — the one shape still left as a shift: a second `$bwmux` reading the placement
    /// on its own `B` with another `S`. Pinned at its current value so a change is noticed.
    const X1326_PLACEMENT_SHARED_ON_B_RTLIL: &str = "autoidx 10
module \\t
  wire width 8 input 1 \\wd
  wire width 4 input 2 \\idx
  wire width 16 input 3 \\vec_in
  wire width 16 input 4 \\sel
  wire width 16 input 5 \\other
  wire width 16 output 6 \\y
  wire width 16 output 7 \\z
  wire width 16 \\placed
  cell $shiftx \\p
    parameter \\A_SIGNED 0
    parameter \\B_SIGNED 1
    parameter \\A_WIDTH 8
    parameter \\B_WIDTH 4
    parameter \\Y_WIDTH 16
    connect \\A \\wd
    connect \\B \\idx
    connect \\Y \\placed
  end
  cell $bwmux \\m
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\sel
    connect \\Y \\y
  end
  cell $bwmux \\n
    parameter \\WIDTH 16
    connect \\A \\vec_in
    connect \\B \\placed
    connect \\S \\other
    connect \\Y \\z
  end
end
";

    /// One row of [`x1326_shapes`]: what the lift must leave of a shape, per front end
    /// (`[yosys-slang, the read_verilog + sv2v oracle]`).
    struct X1326Shape {
        what: &'static str,
        src: &'static str,
        /// Free cells left in the model after the unobservable-cell pass, per front end.
        free: [usize; 2],
        /// Free cells the pass removed, per front end. Under yosys-slang every widening
        /// part-select write is one of them since mununu#1344 (its placement, read as `x`,
        /// is dead); `read_verilog` lowers the write with `$shift` cells and has none.
        removed: [usize; 2],
        /// The widths of the free cells left, sorted, per front end.
        widths: [&'static [usize]; 2],
    }

    /// mununu#1326 — every shape of a dynamic select: what varies is the cell the front end
    /// lowers the read to (a `$bmux` tree with `x` leaves, a narrowing `$shiftx`, a widening
    /// `$shiftx` that is a masked write, a same-width one) and whether anything can observe the
    /// free cell the reading makes. yosys-slang's `$bmux` tree has ONE `x` constant for its three
    /// out-of-range leaves (24 bits, the issue's measurement); the mapped `$shiftx` has one of the
    /// read's width. A new shape of the class is a row here.
    fn x1326_shapes() -> Vec<X1326Shape> {
        vec![
            X1326Shape {
                what: "a packed-array element read",
                src: X1326_PACKED_ARRAY,
                free: [1, 1],
                removed: [0, 0],
                widths: [&[24], &[8]],
            },
            X1326Shape {
                what: "an aligned part-select of a vector",
                src: X1326_VECTOR,
                free: [1, 1],
                removed: [1, 0],
                widths: [&[8], &[8]],
            },
            X1326Shape {
                what: "a misaligned part-select",
                src: X1326_MISALIGNED,
                free: [1, 1],
                removed: [1, 0],
                widths: [&[4], &[4]],
            },
            X1326Shape {
                what: "a part-select on a signed index",
                src: X1326_SIGNED_INDEX,
                free: [1, 1],
                removed: [1, 0],
                widths: [&[8], &[8]],
            },
            X1326Shape {
                what: "a part-select write with no dynamic read",
                src: X1326_WRITE_ONLY,
                free: [0, 0],
                removed: [1, 0],
                widths: [&[], &[]],
            },
            X1326Shape {
                what: "a dynamic select that cannot run past its vector",
                src: X1326_IN_RANGE,
                free: [0, 0],
                removed: [2, 1],
                widths: [&[], &[]],
            },
            X1326Shape {
                what: "a part-select write into a vector of one word",
                src: X1326_SAME_WIDTH_WRITE,
                free: [0, 0],
                removed: [1, 0],
                widths: [&[], &[]],
            },
            X1326Shape {
                what: "a single-bit select",
                src: X1326_SINGLE_BIT,
                free: [1, 1],
                removed: [0, 0],
                widths: [&[1], &[1]],
            },
            // yosys-slang pads the vector's missing low bits with an `x` constant in the read's
            // operand (`{ vec, 7'x }` here, `{ vec, 8'x }` for the non-zero-based vector): one
            // more free cell beside the placement's, which nothing can observe (the index
            // never points below the base) and the pass removes; the oracle's sv2v normalises
            // the base and has none.
            X1326Shape {
                what: "a descending part-select",
                src: X1326_DESCENDING,
                free: [1, 1],
                removed: [2, 0],
                widths: [&[8], &[8]],
            },
            X1326Shape {
                what: "a part-select of a non-zero-based vector",
                src: X1326_NONZERO_BASE,
                free: [1, 1],
                removed: [2, 0],
                widths: [&[8], &[8]],
            },
        ]
    }

    /// The free cells the x reading named in a BTOR2 text — `N state S mununu_x_K` — with the
    /// width of each.
    fn x_states(btor2: &str) -> Vec<(String, usize)> {
        let mut widths: HashMap<&str, usize> = HashMap::new();
        let mut states = Vec::new();
        for line in btor2.lines() {
            let fields: Vec<&str> = line
                .split(';')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            match fields.as_slice() {
                [id, "sort", "bitvec", w] => {
                    widths.insert(id, w.parse().expect("a width"));
                }
                [_, "state", sort, name] if name.starts_with(X_STATE_PREFIX) => {
                    states.push((name.to_string(), widths.get(sort).copied().unwrap_or(0)));
                }
                _ => {}
            }
        }
        states
    }

    /// The `mununu_x_*` states of a persisted per-module model.
    fn persisted_x_states(dir: &Path) -> Vec<(String, usize)> {
        let mut models: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("the output directory")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "btor2"))
            .collect();
        models.sort();
        assert_eq!(
            models.len(),
            1,
            "one module, one persisted model: {models:?}"
        );
        x_states(&std::fs::read_to_string(&models[0]).expect("the persisted model"))
    }

    /// mununu#1344 review — the one path this change newly relies on: a write placement the
    /// unobservable-cell pass does NOT prove dead keeps its free cell, and the report says why.
    /// With `MUNUNU_DEAD_CELL_CAP=0` the pass queries nothing, so the yosys-slang placement of a
    /// part-select write — read by the `$bwmux` that feeds the register, so it needs a query —
    /// stays free: one cell of the vector's width, counted where `x-read-as-free` counts, and
    /// the `x-not-observable` note names the cap and its value. Without the override the same
    /// lift removes it (the row of `x1326_a_dynamic_select_past_its_vector_reads_as_free_…`).
    /// yosys gated → the tool-required tier.
    #[test]
    fn x1344_a_placement_the_pass_does_not_prove_dead_keeps_its_cell_and_the_note_names_the_stop() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        use crate::adapter::btor2::dead_free_cells::{CAP_ENV, X_NOT_OBSERVABLE, note};
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            frontend: SvFrontend::Slang,
            ..Default::default()
        };
        let stopped = {
            let _cap = crate::adapter::env_var::override_for_test(CAP_ENV, "0");
            sv_to_btor2_with_blackboxes(X1326_WRITE_ONLY, &yopts)
                .unwrap_or_else(|e| panic!("the lift: {}", e.message))
        };
        let tally = stopped
            .dead_free_cells
            .as_ref()
            .expect("the pass ran and tallied");
        assert_eq!(
            (tally.removed, tally.stopped_by_cap),
            (0, 1),
            "the placement is queued and stopped by the cap, not removed: {tally:?}"
        );
        let states = x_states(&stopped.btor2);
        assert_eq!(
            states.iter().map(|(_, w)| *w).collect::<Vec<_>>(),
            vec![104],
            "the placement keeps one free cell of the vector's width:\n{}",
            stopped.btor2
        );
        let n = note(tally).expect("a stop is said");
        assert_eq!(n.kind, X_NOT_OBSERVABLE);
        assert!(
            n.detail.contains(CAP_ENV) && n.detail.contains("now 0)"),
            "the note names the variable that stopped the check and its value: {}",
            n.detail
        );
        let proved = sv_to_btor2_with_blackboxes(X1326_WRITE_ONLY, &yopts)
            .unwrap_or_else(|e| panic!("the lift: {}", e.message));
        assert!(
            x_states(&proved.btor2).is_empty(),
            "without the override the pass removes the placement:\n{}",
            proved.btor2
        );
    }

    /// mununu#1326 — the reproducer and the enumeration of the class: a read that can run past
    /// its vector gives the model exactly one free cell, of the read's width, on every front
    /// end and for every shape of the select; a part-select write alone gives none; a select
    /// that cannot run past its vector, and a same-width placement, give one that the
    /// unobservable-cell pass removes. Before the x reading mapped `$shiftx`, every shape but the
    /// packed-array read under yosys-slang gave none: `write_btor` filled the bits past the end
    /// with zero. The per-module lift stages the techmap too (a staging without it fails in
    /// yosys, loudly) and runs the pass: its persisted model keeps the observable cell and loses
    /// the dead one. yosys + read_slang (and sv2v for the oracle) gated → the tool-required tier.
    #[test]
    fn x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        for frontend in x1303_frontends() {
            let label = frontend.lift_label();
            let column = match frontend {
                SvFrontend::Slang => 0,
                SvFrontend::Verilog => 1,
            };
            for shape in x1326_shapes() {
                let what = shape.what;
                let yopts = YosysOptions {
                    top: Some("t".to_string()),
                    frontend,
                    ..Default::default()
                };
                let lifted = sv_to_btor2_with_blackboxes(shape.src, &yopts)
                    .unwrap_or_else(|e| panic!("{what} ({label}): {}", e.message));
                let btor2 = lifted.btor2;
                let states = x_states(&btor2);
                assert_eq!(
                    states.len(),
                    shape.free[column],
                    "{what} ({label}): the bits past the end are {} free cell(s), not {}:\n{btor2}",
                    states.len(),
                    shape.free[column]
                );
                let removed = lifted.dead_free_cells.as_ref().map_or(0, |d| d.removed);
                assert_eq!(
                    removed, shape.removed[column],
                    "{what} ({label}): the unobservable-cell pass removed {removed} cell(s), not {}:\n{btor2}",
                    shape.removed[column]
                );
                let mut widths: Vec<usize> = states.iter().map(|(_, w)| *w).collect();
                widths.sort_unstable();
                assert_eq!(
                    widths, shape.widths[column],
                    "{what} ({label}): the free cells are {widths:?} bits wide, not {:?}:\n{btor2}",
                    shape.widths[column]
                );
                assert!(
                    anonymous_inputs(&btor2).is_empty(),
                    "{what} ({label}): anonymous input(s) in\n{btor2}"
                );
            }
        }
        // Three-word vectors of 2-bit words: the per-module lift bit-blasts its model into the
        // explicit one, whose caps the wider shapes exceed. The persisted model is what the
        // reader read: one free cell when `idx == 3` runs past a 6-bit vector, none when the
        // vector has the fourth word.
        for (what, vec_width, cells) in [
            ("a select past a 6-bit vector", 6, 1),
            ("a select within an 8-bit vector", 8, 0),
        ] {
            let tiny = format!(
                "module t(input logic clk, input logic [1:0] idx, input logic we, input logic [1:0] wd, output logic [1:0] rd);\n\
                   logic [{}:0] vec;\n\
                   always_ff @(posedge clk) if (we) vec[idx*2 +: 2] <= wd;\n\
                   assign rd = vec[idx*2 +: 2];\n\
                 endmodule\n",
                vec_width - 1
            );
            let out = TempDir::new("mununu-x1326-per-module").expect("a temp dir");
            let per_module = translate_sv_per_module(
                &tiny,
                &AdapterOptions::default(),
                &YosysOptions {
                    top: Some("t".to_string()),
                    per_module_output_dir: Some(out.path().to_path_buf()),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| {
                panic!(
                    "{what}: the per-module lift stages the techmap the x reading names: {}",
                    e.message
                )
            });
            assert_eq!(per_module.len(), 1, "{what}: one module, one model");
            let states = persisted_x_states(out.path());
            assert_eq!(
                states.len(),
                cells,
                "{what}: the per-module model keeps {} free cell(s), not {cells}: {states:?}",
                states.len()
            );
        }
        // The top shell of a composition (the top lifted with its instances everted, mununu#1249)
        // runs the pass too: the top's own select past a 6-bit vector feeds an instance input, so
        // its cell is observed and kept; within an 8-bit vector the cell is dead and leaves the
        // shell's model before the reader takes it.
        for (what, vec_width, kept) in [
            ("the top's select past a 6-bit vector", 6, true),
            ("the top's select within an 8-bit vector", 8, false),
        ] {
            let design = format!(
                "module child(input logic clk, input logic d, output logic q);\n\
                   always_ff @(posedge clk) q <= d;\n\
                 endmodule\n\
                 module top(input logic clk, input logic [1:0] idx, input logic we, input logic [1:0] wd, output logic q);\n\
                   logic [{}:0] vec;\n\
                   logic [1:0] rd;\n\
                   always_ff @(posedge clk) if (we) vec[idx*2 +: 2] <= wd;\n\
                   assign rd = vec[idx*2 +: 2];\n\
                   child u(.clk(clk), .d(rd[0] ^ rd[1]), .q(q));\n\
                 endmodule\n",
                vec_width - 1
            );
            let lift = translate_sv_per_module_with_connectivity(
                &design,
                &AdapterOptions::default(),
                &YosysOptions {
                    top: Some("top".to_string()),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{what}: the composition lifts: {}", e.message));
            let shell = lift.shell.unwrap_or_else(|| {
                panic!("{what}: the top holds logic of its own, so it has a shell")
            });
            let free = shell.ctxdsl.matches(X_STATE_PREFIX).count();
            assert_eq!(
                free > 0,
                kept,
                "{what}: the shell's model names {free} free cell(s) of the x reading:\n{}",
                shell.ctxdsl
            );
        }
    }

    /// mununu#1338 — one unpacked array per row, written and read on an index that can name a
    /// slot past the array (or not: the exact fit is the control): `(what, source, guarded,
    /// reads, writes, free cells after both passes and cells the unobservable-cell pass removed,
    /// both over the front end's own on the exact fit)`, the counts the same on both front ends. The lift reads the array twice, for `rd` and for
    /// `write_btor`'s read-modify-write of the word; the second reaches only the data of the
    /// write at its own address, which the guard drops past the end, so the memory pass leaves
    /// it (measured 2026-12-17: guarded, it kept a second free cell on yosys-slang that the
    /// unobservable-cell pass cannot prove dead).
    struct X1338Shape {
        what: &'static str,
        src: &'static str,
        guarded: usize,
        reads: usize,
        writes: usize,
        free: usize,
        removed: usize,
    }

    fn x1338_shapes() -> Vec<X1338Shape> {
        let design = |decl: &str, idx: &str| {
            format!(
                "module t(input logic clk, input {idx} idx, input logic we, input logic [7:0] wd, \
                 output logic [7:0] rd);\n  logic [7:0] mem {decl};\n  always_ff @(posedge clk) \
                 if (we) mem[idx] <= wd;\n  assign rd = mem[idx];\nendmodule\n"
            )
        };
        let leak = |what: &'static str, decl: &str, idx: &str| X1338Shape {
            what,
            src: Box::leak(design(decl, idx).into_boxed_str()),
            guarded: 1,
            reads: 1,
            writes: 1,
            free: 1,
            removed: 0,
        };
        vec![
            leak("13 words on a 4-bit index", "[0:12]", "logic [3:0]"),
            leak("13 words at 3 on a 4-bit index", "[3:15]", "logic [3:0]"),
            leak("16 words on a 5-bit index", "[0:15]", "logic [4:0]"),
            leak("13 words on an int index", "[0:12]", "int"),
            X1338Shape {
                guarded: 0,
                reads: 0,
                writes: 0,
                free: 0,
                removed: 0,
                ..leak(
                    "16 words on a 4-bit index (the exact fit)",
                    "[0:15]",
                    "logic [3:0]",
                )
            },
        ]
    }

    /// mununu#1338 — the rows of the class on the real lift, both front ends: a memory whose
    /// index can leave the array has its reads past the end free (one cell of the word's width
    /// per read the design makes) and its writes past the end dropped; the exact fit is
    /// untouched and the tally says so. yosys gated → the tool-required tier.
    #[test]
    fn x1338_a_memory_access_past_the_array_is_a_free_read_and_a_dropped_write_on_every_frontend() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        for frontend in x1303_frontends() {
            let label = frontend.lift_label();
            // The free cells and removals of the front end's own x reading, on the exact fit
            // (the last row, which the pass leaves alone): read_verilog's `proc` leaves a
            // disabled write's address and data `x` (two cells nothing observes but the
            // unobservable-cell pass cannot prove so, measured 2026-12-17); yosys-slang none.
            // The pass's own cells are counted over them.
            let (base_free, base_removed) = {
                let shapes = x1338_shapes();
                let exact = shapes.last().expect("the exact fit is the last row");
                let yopts = YosysOptions {
                    top: Some("t".to_string()),
                    frontend,
                    ..Default::default()
                };
                let lifted = sv_to_btor2_with_blackboxes(exact.src, &yopts)
                    .unwrap_or_else(|e| panic!("the exact fit ({label}): {}", e.message));
                (
                    x_states(&lifted.btor2).len(),
                    lifted.dead_free_cells.as_ref().map_or(0, |d| d.removed),
                )
            };
            eprintln!(
                "{label}: the exact fit keeps {base_free} free cell(s), removes {base_removed}"
            );
            for shape in x1338_shapes() {
                let what = shape.what;
                let yopts = YosysOptions {
                    top: Some("t".to_string()),
                    frontend,
                    ..Default::default()
                };
                let lifted = sv_to_btor2_with_blackboxes(shape.src, &yopts)
                    .unwrap_or_else(|e| panic!("{what} ({label}): {}", e.message));
                let btor2 = &lifted.btor2;
                let tally = lifted.memory_range.as_ref().unwrap_or_else(|| {
                    panic!("{what} ({label}): the lift saw no memory:\n{btor2}")
                });
                assert_eq!(
                    (tally.memories, tally.guarded, tally.reads, tally.writes),
                    (1, shape.guarded, shape.reads, shape.writes),
                    "{what} ({label}): (memories, guarded, reads, writes) is not as expected: \
                     {tally:?}\n{btor2}"
                );
                assert!(
                    tally.unmatched.is_empty(),
                    "{what} ({label}): a memory the dump named is not in the model: {tally:?}"
                );
                let states = x_states(btor2);
                assert_eq!(
                    states.len(),
                    base_free + shape.free,
                    "{what} ({label}): {} free cell(s) stayed, not {} over the exact fit's {base_free}:\n{btor2}",
                    states.len(),
                    shape.free
                );
                // The pass's free cells (the else-branch of each guarded read) are a word wide.
                let width_of: HashMap<String, usize> = states.iter().cloned().collect();
                let nid_name: HashMap<&str, &str> = btor2
                    .lines()
                    .filter_map(
                        |l| match l.split_whitespace().collect::<Vec<_>>().as_slice() {
                            [id, "state", _, name] => Some((*id, *name)),
                            _ => None,
                        },
                    )
                    .collect();
                let read_cells: Vec<&str> = btor2
                    .lines()
                    .filter(|l| l.contains("mununu#1338: a read"))
                    .filter_map(|l| l.split_whitespace().nth(5))
                    .collect();
                assert_eq!(read_cells.len(), shape.reads, "{what} ({label}):\n{btor2}");
                for cell in read_cells {
                    let name = nid_name.get(cell).copied().unwrap_or("");
                    assert_eq!(
                        width_of.get(name).copied(),
                        Some(8),
                        "{what} ({label}): the free value of a guarded read ({cell} `{name}`) is \
                         not a free cell a word wide:\n{btor2}"
                    );
                }
                let removed = lifted.dead_free_cells.as_ref().map_or(0, |d| d.removed);
                assert_eq!(
                    removed,
                    base_removed + shape.removed,
                    "{what} ({label}): the unobservable-cell pass removed {removed} cell(s), not {}:\n{btor2}",
                    shape.removed
                );
                let guarded_lines = btor2.matches("mununu#1338").count();
                assert_eq!(
                    guarded_lines,
                    shape.reads + shape.writes,
                    "{what} ({label}): every guarded access is marked in the model:\n{btor2}"
                );
            }
        }
    }

    /// mununu#1554 — the contents an `initial` block gives an unpacked array are where the design
    /// reads them, whatever index the array starts at: the word of index `i` is at address `i`
    /// modulo the array's slots, the truncation its ports have. Before, `write_btor` wrote word
    /// `k` at address `k`, so every array that does not start at 0 was off by its first index.
    /// yosys gated → the tool-required tier.
    #[test]
    fn x1554_the_initial_words_of_an_array_are_where_the_design_reads_them() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        // `(range, first index, words, slots of the lifted array)`.
        let ranges: [(&str, i128, i128, i128); 10] = [
            ("[0:3]", 0, 4, 4),
            ("[1:4]", 1, 4, 4),
            ("[4:1]", 1, 4, 4),
            ("[1:8]", 1, 8, 8),
            ("[8:1]", 1, 8, 8),
            ("[2:9]", 2, 8, 8),
            ("[4:7]", 4, 4, 4),
            ("[5:9]", 5, 5, 8),
            ("[1:12]", 1, 12, 16),
            ("[-4:8]", -4, 13, 16),
        ];
        let word = |i: i128| ((i + 8) * 7 % 64) as u128;
        for frontend in x1303_frontends() {
            let label = frontend.lift_label();
            for (range, first, words, slots) in ranges {
                let indices = first..first + words;
                let descending = range == "[4:1]" || range == "[8:1]";
                let each: String = indices
                    .clone()
                    .map(|i| format!("m[{i}] = 6'd{}; ", word(i)))
                    .collect();
                let mut literal: Vec<String> =
                    indices.clone().map(|i| format!("6'd{}", word(i))).collect();
                if descending {
                    literal.reverse();
                }
                let loads = [
                    (
                        "a loop",
                        format!(
                            "for (int i = {first}; i < {}; i++) m[i] = 6'((i + 8) * 7);",
                            first + words
                        ),
                    ),
                    ("one assignment per word", each),
                    (
                        "an assignment pattern",
                        format!("m = '{{{}}};", literal.join(", ")),
                    ),
                ];
                for (how, load) in loads {
                    let src = format!(
                        "module t(input logic clk, input int a, output logic [5:0] q);\n  \
                         logic [5:0] m {range};\n  initial begin {load} end\n  \
                         assign q = m[a];\nendmodule\n"
                    );
                    let yopts = YosysOptions {
                        top: Some("t".to_string()),
                        frontend,
                        ..Default::default()
                    };
                    let lifted = sv_to_btor2_with_blackboxes(&src, &yopts)
                        .unwrap_or_else(|e| panic!("{range}, {how} ({label}): {}", e.message));
                    let mut got =
                        crate::adapter::btor2::memory_range::initial_words_of(&lifted.btor2, "m");
                    got.sort_unstable();
                    let mut expected: Vec<(u128, u128)> = indices
                        .clone()
                        .map(|i| (i.rem_euclid(slots) as u128, word(i)))
                        .collect();
                    expected.sort_unstable();
                    assert_eq!(got, expected, "{range}, {how} ({label}):\n{}", lifted.btor2);
                }
            }
        }
    }

    /// mununu#1338 review, B1 — the top shell keeps its instances' modules in the design (no
    /// `flatten`), and an instance's memory can carry the top's own name: here the top's `mem` is
    /// 16 words on a 4-bit index (exact) and the instance's `mem` 13. The dump is of the top
    /// alone, so the top's array is read on its own shape — untouched — and never guarded on the
    /// instance's `SIZE`, which dropped the top's writes at 13..15. yosys gated → the
    /// tool-required tier.
    #[test]
    fn x1338_the_top_shell_reads_its_own_memory_not_an_instances_of_the_same_name() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        const TWO: &str = "\
module leaf(input logic clk, input logic [3:0] i, input logic we, input logic [7:0] d, output logic [7:0] q);
  logic [7:0] mem [0:12];
  always_ff @(posedge clk) if (we) mem[i] <= d;
  assign q = mem[i];
endmodule
module top(input logic clk, input logic [3:0] i, input logic we, input logic [7:0] d, output logic [7:0] q, output logic [7:0] r);
  logic [7:0] mem [0:15];
  always_ff @(posedge clk) if (we) mem[i] <= d;
  assign r = mem[i];
  leaf u_leaf(.clk, .i, .we, .d, .q);
endmodule
";
        let yosys = locate_yosys().expect("yosys");
        let tmp = TempDir::new("mununu-x1338-shell").expect("a staging directory");
        let src = tmp.path().join("two.sv");
        std::fs::write(&src, TWO).expect("the source is written");
        // The shell script maps `$shiftx` with the staged helper, as the real lift stages it.
        write_file(&tmp.path().join(STAGED_SHIFTX_TECHMAP), SHIFTX_X_TECHMAP)
            .expect("the helper is staged");
        let staged = staged_shell_file("btor2");
        let script = build_top_shell_script(&[src], "top", Path::new(&staged), &[]);
        run_yosys(
            &yosys,
            &script,
            std::time::Duration::from_secs(300),
            PerModuleUse::Composed,
            slang_plugin_arg().as_deref(),
            &tmp.path().join(staged_shell_file("yosys.log")),
            tmp.path(),
        )
        .unwrap_or_else(|e| panic!("the shell lift: {}", e.message));
        let btor_path = tmp.path().join(&staged);
        let btor = std::fs::read_to_string(&btor_path).expect("the shell's model");
        let dump = read_memory_dump(&btor_path).expect("the shell's memory dump");
        let shapes: Vec<(String, u64)> =
            crate::adapter::btor2::memory_range::parse_memory_dump(&dump)
                .into_iter()
                .map(|m| (m.name, m.size))
                .collect();
        assert_eq!(
            shapes,
            vec![("mem".to_string(), 16)],
            "the dump lists the top's memory alone:\n{dump}"
        );
        let (out, _dead, tally) = lift_model_passes_from(&btor, &dump, "the top shell of top");
        let tally = tally.expect("a tally");
        assert_eq!(
            (tally.memories, tally.guarded, tally.exact, tally.writes),
            (1, 0, 1, 0),
            "the top's exact array is untouched: {tally:?}"
        );
        assert!(!out.contains("mununu#1338"), "no access is guarded:\n{out}");
    }

    /// mununu#1326 / mununu#1344 — at the yosys level, after the reading: no `$shiftx` is left
    /// in any shape and every cell is read — one `$anyseq` each, a read and a write placement
    /// alike, whoever reads the placement (`B` of a `$bwmux` whose `S` is the window, or a free
    /// `S`, or a second `$bwmux` on `A`, on `S`, on `B` with its own `S`, an output port). The
    /// two rows that were pinned at 0 as the open shapes of mununu#1344 read 1 now: the fix. The
    /// dead placement cells are the unobservable-cell pass's, measured at the lift level by
    /// `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend`. yosys gated
    /// (read_slang for the two SV shapes) → the tool-required tier.
    #[test]
    fn x1326_the_x_reading_leaves_no_shiftx_and_reads_every_cell_as_a_read() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let yosys = locate_yosys().expect("yosys");
        let plugin = slang_plugin_arg();
        let cases: [(&str, &str, &str, usize); 11] = [
            (
                "a part-select write with no dynamic read (the placement, dead)",
                "work.sv",
                X1326_WRITE_ONLY,
                1,
            ),
            ("an aligned part-select read", "work.sv", X1326_VECTOR, 2),
            (
                "a same-width read wired to a $bwmux's B",
                "work.il",
                X1326_READ_INTO_BWMUX_RTLIL,
                1,
            ),
            ("the same read alone", "work.il", X1326_READ_ALONE_RTLIL, 1),
            (
                "a widening placement an output port shares",
                "work.il",
                X1326_SHARED_PLACEMENT_RTLIL,
                1,
            ),
            (
                "the same placement with the $bwmux alone, its S the window (dead)",
                "work.il",
                X1326_PLACEMENT_ALONE_RTLIL,
                1,
            ),
            // mununu#1344 — `S` is a free input, not the window: the bits past the end are `x`
            // on it now, where the placement rule left them 0.
            (
                "the placement with its $bwmux alone and a free S (mununu#1344)",
                "work.il",
                X1326_PLACEMENT_FREE_WINDOW_RTLIL,
                1,
            ),
            (
                "the placement a second $bwmux reads on A",
                "work.il",
                X1326_PLACEMENT_READ_ON_A_RTLIL,
                1,
            ),
            (
                "the placement a second $bwmux reads on S",
                "work.il",
                X1326_PLACEMENT_READ_ON_S_RTLIL,
                1,
            ),
            (
                "the placement its $bwmux reads on A and B",
                "work.il",
                X1326_PLACEMENT_READ_ON_A_AND_B_RTLIL,
                1,
            ),
            // mununu#1344 — the second window is not the first's: `x` past the end on it now.
            (
                "the placement a second $bwmux reads on B with its own S (mununu#1344)",
                "work.il",
                X1326_PLACEMENT_SHARED_ON_B_RTLIL,
                1,
            ),
        ];
        for (what, file, src, anyseq) in cases {
            let dir = TempDir::new("mununu-x1326-yosys").expect("a temp dir");
            write_file(&dir.path().join(file), src).expect("the fixture");
            write_file(&dir.path().join(STAGED_SHIFTX_TECHMAP), SHIFTX_X_TECHMAP)
                .expect("the techmap");
            let read = if file.ends_with(".il") {
                format!("read_rtlil {file}")
            } else {
                format!("read_slang --ignore-assertions {file}")
            };
            let script = format!(
                "{read}; hierarchy -top t; proc; flatten; async2sync; chformal -lower; dffunmap; \
                 {READ_X_AS_FREE}; tee -o counts.txt select -count t:$shiftx; tee -a counts.txt \
                 select -count t:$anyseq"
            );
            run_yosys(
                &yosys,
                &script,
                Duration::from_secs(120),
                PerModuleUse::Standalone,
                plugin.as_deref(),
                &dir.path().join("yosys.log"),
                dir.path(),
            )
            .unwrap_or_else(|e| panic!("{what}: {}", e.message));
            let counts: Vec<usize> = std::fs::read_to_string(dir.path().join("counts.txt"))
                .expect("the counts")
                .lines()
                .filter(|l| l.contains("objects"))
                .map(|l| {
                    l.split_whitespace()
                        .find_map(|w| w.parse().ok())
                        .unwrap_or_else(|| panic!("{what}: a count in `{l}`"))
                })
                .collect();
            assert_eq!(
                counts,
                vec![0, anyseq],
                "{what}: [$shiftx left, $anyseq made] after the reading"
            );
        }
    }

    /// mununu#1326 / mununu#1344 — the x reading runs the techmap once, over every `$shiftx`,
    /// before `setundef -anyseq` makes free cells of the `x` constants (no placement select, no
    /// define: mununu#1344 retired them); it names the techmap by its staged name, and the
    /// flattened plan stages that file beside the sources (never as one of them).
    #[test]
    fn x1326_the_x_reading_maps_shiftx_before_setundef_and_the_plan_stages_the_techmap() {
        let at = |needle: &str| {
            READ_X_AS_FREE
                .find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is in the reading: {READ_X_AS_FREE}"))
        };
        let every = format!("techmap -map {STAGED_SHIFTX_TECHMAP} t:$shiftx");
        assert!(
            at(&every) < at("setundef -anyseq")
                && !READ_X_AS_FREE.contains("select -set")
                && !READ_X_AS_FREE.contains("SHIFTX_WRITE_PLACEMENT"),
            "{READ_X_AS_FREE}"
        );
        assert!(
            SHIFTX_X_TECHMAP.contains("(* techmap_celltype = \"$shiftx\" *)")
                && !SHIFTX_X_TECHMAP.contains("`ifdef")
                && !SHIFTX_X_TECHMAP.contains("_TECHMAP_FAIL_")
                && SHIFTX_X_TECHMAP.contains("{Y_WIDTH{1'bx}} & ~mask"),
            "{SHIFTX_X_TECHMAP}"
        );
        let dir = Path::new("/staging");
        let plan = plan_lift(X1326_VECTOR, &YosysOptions::default(), dir).expect("a plan");
        let staged = plan
            .staged
            .iter()
            .find(|(p, _)| p == &dir.join(STAGED_SHIFTX_TECHMAP))
            .unwrap_or_else(|| panic!("the techmap is staged: {:?}", plan.staged));
        assert_eq!(staged.1, SHIFTX_X_TECHMAP);
        assert_eq!(
            plan.script.matches(STAGED_SHIFTX_TECHMAP).count(),
            1,
            "the techmap is named once, by the reading, not read as a source: {}",
            plan.script
        );
        assert!(
            plan.script.contains("work.sv; hierarchy"),
            "the sources end at work.sv: {}",
            plan.script
        );
    }

    /// mununu#1303 — a mux whose output reaches only a named wire through a connection keeps its
    /// mux through the lift: `r` is driven by its `ite` and the model has no anonymous input, on
    /// the oracle frontend (sv2v, where `opt_muxtree` alone removed it: 2026-12-10, `r3` of the
    /// minted-expression oracle refused on every property) and on read_slang alike.
    #[test]
    fn x1303_a_mux_read_only_by_a_named_wire_keeps_its_mux_through_the_lift() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        for frontend in x1303_frontends() {
            let yopts = YosysOptions {
                top: Some("t".to_string()),
                frontend,
                ..Default::default()
            };
            let btor2 = sv_to_btor2(X1303_NAMED_WIRE_SINK, &yopts).expect("the design lifts");
            let label = frontend.lift_label();
            assert!(
                anonymous_inputs(&btor2).is_empty(),
                "{label}: the wire's mux was removed and the wire read as an anonymous input:\n{btor2}"
            );
            // `r`'s line, then the node it extends (yosys puts the symbol on the extension);
            // that node is the mux.
            let fields = |id: &str| -> Vec<&str> {
                btor2
                    .lines()
                    .map(|l| {
                        l.split(';')
                            .next()
                            .unwrap_or("")
                            .split_whitespace()
                            .collect::<Vec<_>>()
                    })
                    .find(|f| f.first() == Some(&id))
                    .unwrap_or_else(|| panic!("{label}: no node {id} in\n{btor2}"))
            };
            let r = btor2
                .lines()
                .map(|l| {
                    l.split(';')
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                })
                .find(|f| f.last() == Some(&"r"))
                .unwrap_or_else(|| panic!("{label}: `r` is not in the model:\n{btor2}"));
            let mut node = r;
            while matches!(node[1], "uext" | "sext") {
                node = fields(node[3]);
            }
            assert_eq!(
                node[1], "ite",
                "{label}: `r` is not driven by its mux:\n{btor2}"
            );
        }
    }

    /// mununu#1303 — the bracket's `keep` marks do not leak: after the pass the hierarchy
    /// snapshot carries `keep` on exactly the wires the design marked (here `k`), while the
    /// clock snapshot, taken on a copy with every named net kept ([`KEEP_NAMED_NETS`]), carries
    /// it on the unmarked `r` too. A leaked mark would change what `opt_clean` removes there and
    /// in the backend-loop retry.
    #[test]
    fn x1303_the_hierarchy_snapshot_carries_only_the_designs_own_keep() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        let (_, btor2, hier, clocks) = x1303_lift(X1303_USER_KEEP, &yopts);
        assert_eq!(
            kept_wires(&hier),
            vec!["k".to_string()],
            "the hierarchy snapshot carries the design's keep and no other:\n{hier}"
        );
        let on_the_copy = kept_wires(&clocks);
        assert!(
            on_the_copy.contains(&"k".to_string()) && on_the_copy.contains(&"r".to_string()),
            "the clock snapshot's copy keeps every named net: {on_the_copy:?}"
        );
        assert!(anonymous_inputs(&btor2).is_empty(), "{btor2}");
    }

    /// mununu#1303 — the pass's bracket: the design's own `keep`s saved, the named nets marked
    /// ([`KEEP_NAMED_NETS`], the same selection the snapshots and the retry use), the pass, the
    /// marks lifted from every wire but the saved ones.
    #[test]
    fn x1303_the_dead_branch_pass_runs_inside_the_keep_bracket() {
        let at = |cmd: &str| {
            DEAD_MUX_BRANCHES
                .find(cmd)
                .unwrap_or_else(|| panic!("`{cmd}` is not in {DEAD_MUX_BRANCHES}"))
        };
        let save = at("select -set mununu_user_keep w:* a:keep %i");
        let mark = at(KEEP_NAMED_NETS);
        let pass = at("opt_muxtree");
        let unmark = at("setattr -unset keep w:* @mununu_user_keep %d");
        assert!(
            save < mark && mark < pass && pass < unmark,
            "{DEAD_MUX_BRANCHES}"
        );
        assert_eq!(DEAD_MUX_BRANCHES.matches("opt_muxtree").count(), 1);
        // mununu#1315 — between the marks and the pass: the `x` constants of the cells the merge
        // may unify become named free cells first (the ones already free marked and left alone),
        // then the merge, on the SAME cell types and no other, inside the mux selects' cones and
        // nowhere else, then the pass.
        let free_before = at("setattr -set mununu_free_before_x 1 t:$anyseq");
        let early_x = at(&format!("setundef -anyseq {MERGEABLE_COMPARE_CELLS}"));
        let early_name = at(&format!(
            "rename -enumerate -pattern {X_STATE_PREFIX}% t:$anyseq a:mununu_free_before_x %d"
        ));
        let cmp = at(&format!("select -set mununu_cmp {MERGEABLE_COMPARE_CELLS}"));
        let cones = at(MERGE_IN_SELECT_CONES);
        let merge = at("opt_merge @mununu_merge");
        assert!(
            mark < free_before
                && free_before < early_x
                && early_x < early_name
                && early_name < cmp
                && cmp < cones
                && cones < merge
                && merge < pass,
            "{DEAD_MUX_BRANCHES}"
        );
        assert_eq!(DEAD_MUX_BRANCHES.matches("opt_merge").count(), 1);
        assert_eq!(DEAD_MUX_BRANCHES.matches("setundef").count(), 1);
        // The walk enters a mux through its select alone, follows exactly the mergeable types,
        // and the set is their intersection with those types (not the mux cells: two muxes with
        // equal connections and an `x` arm are two values).
        let walk_rule = format!(
            "+{}",
            MERGEABLE_COMPARE_CELLS
                .split_whitespace()
                .map(|t| t.trim_start_matches("t:"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            MERGE_IN_SELECT_CONES,
            format!(
                "select -set mununu_merge t:$mux t:$pmux %u %ci*:+$mux,$pmux[S]:{walk_rule} \
                 @mununu_cmp %i"
            )
        );
        for excluded in [
            "$buf", "$mux", "$pmux", "dff", "$mem", "$anyseq", "$eqx", "$nex",
        ] {
            assert!(
                !MERGEABLE_COMPARE_CELLS.contains(excluded),
                "`{excluded}` cells are never merged: two with equal connections are two values"
            );
        }
    }

    // ----- mununu#1315: the guard mux of a case arm, and what the merge must leave ----------

    /// A sparse enum (three of four encodings) and the FSM frame every shape below shares.
    fn x1315_fsm(arms: &str) -> String {
        format!(
            "module t(input logic clk, input logic rst_n, input logic go, input logic inst, \
               input logic [1:0] sel, input logic [3:0] len, output logic out);\n\
               typedef enum logic [1:0] {{ A = 2'b00, B = 2'b01, C = 2'b11 }} st_e;\n\
               st_e st_q, st_d; logic err;\n\
               always_comb begin\n\
                 st_d = st_q; out = 1'b0; err = 1'b0;\n\
                 {arms}\n\
               end\n\
               always_ff @(posedge clk) if (!rst_n) st_q <= A; else st_q <= st_d;\n\
             endmodule\n"
        )
    }

    /// Every shape the bracket of [`DEAD_MUX_BRANCHES`] was measured on (2026-12-11,
    /// `mununu-sva`, yosys 0.68+120 and 0.71+230 alike), as `(what, source, free cells)`: the
    /// count of `mununu_x_*` states the lift leaves. The guard shapes go to 0; everything the
    /// design means stays. The counts of the variants that were rejected are in the comments: a
    /// row that moves is the fix changing direction, not a tolerance.
    fn x1315_shapes() -> Vec<(&'static str, String, usize)> {
        let ff = |arms: &str| {
            format!(
                "module t(input logic clk, input logic rst_n, input logic [1:0] sel, \
                   output logic [3:0] q);\n\
                   always_ff @(posedge clk) if (!rst_n) q <= '0; else case (sel) {arms} endcase\n\
                 endmodule\n"
            )
        };
        vec![
            // dead by VALUE coverage, not by a signal: out of this fix's scope, stays (1 before too)
            (
                "a full 2-bit case with no default",
                ff("2'd0: q <= 4'd1; 2'd1: q <= 4'd2; 2'd2: q <= 4'd4; 2'd3: q <= 4'd8;"),
                1,
            ),
            // the else arm is LIVE (sel == 3 holds q): no cell, before and after
            (
                "a 3-arm case whose else arm holds",
                ff("2'd0: q <= 4'd1; 2'd1: q <= 4'd2; 2'd2: q <= 4'd4;"),
                0,
            ),
            // a written `'x` stays one free cell (`opt_expr -mux_undef` would fold it)
            (
                "a written 'x default",
                ff("2'd0: q <= 4'd1; 2'd1: q <= 4'd2; default: q <= 'x;"),
                1,
            ),
            // OpenTitan edn's shape: `unique case` WITH default, pre-assigned, a nested if in an
            // arm — yosys-slang's guard mux re-tests the arm's condition with a second compare
            // cell and an `x` else arm. 1 on the parent (opt_muxtree alone), 0 with the merge.
            (
                "a unique case with default and a nested if in an arm",
                x1315_fsm(
                    "unique case (st_q) A: begin if (go) st_d = B; end \
                     B: begin st_d = C; out = 1'b1; end C: st_d = A; default: st_d = A; endcase",
                ),
                0,
            ),
            // the same without `unique`: the no-match arm is the pre-assigned hold, the guard
            // the only `x`. 1 on the parent, 0 with the merge.
            (
                "a plain sparse case with no default and a nested if",
                x1315_fsm(
                    "case (st_q) A: begin if (go) st_d = B; end \
                     B: begin st_d = C; out = 1'b1; end C: st_d = A; endcase",
                ),
                0,
            ),
            // `unique` on a sparse enum with NO default: yosys-slang marks it full_case, so the
            // no-match arm (encoding 2'b10, live by value) is an `x` that must stay; the guard's
            // goes. 2 on the parent, 1 with the merge.
            (
                "a unique case over a sparse enum with no default",
                x1315_fsm(
                    "unique case (st_q) A: begin if (go) st_d = B; end \
                     B: begin st_d = C; out = 1'b1; end C: st_d = A; endcase",
                ),
                1,
            ),
            // a nested if on a variable assigned EARLIER in the same block: its guard feeds a
            // SELECT port, outside the mux-tree analysis, and its dead `x` stays (csrng's
            // `cmd_err_ack`, 15 cells). 3 on the parent, 1 with the merge; documented residue.
            (
                "a nested if on a block-local variable",
                x1315_fsm(
                    "unique case (st_q) A: begin if (sel == 2'd1) err = 1'b1; \
                     if (err) begin out = 1'b1; st_d = C; end end \
                     B: st_d = C; C: st_d = A; default: st_d = A; endcase",
                ),
                1,
            ),
            // sibling ifs inside an else-if arm, no block-local read: 7 on the parent, 0 now
            (
                "sibling ifs inside an else-if arm",
                x1315_fsm(
                    "unique case (st_q) A: begin if (sel == 2'd1) st_d = B; \
                     else if (sel == 2'd2) begin if (inst) st_d = B; \
                     if (!inst) begin out = 1'b1; st_d = C; end end end \
                     B: st_d = C; C: st_d = A; default: st_d = A; endcase",
                ),
                0,
            ),
            // two registers written `'x` are two free values. An unrestricted `opt_merge` gave 1:
            // yosys-slang drives each with `$buf(x)`, equal connections, one cell — the
            // under-approximation the type list exists to prevent.
            (
                "two registers written 'x",
                "module t(input logic clk, input logic [1:0] sel, output logic [3:0] a, \
                   output logic [3:0] b);\n\
                   always_ff @(posedge clk) begin\n\
                     case (sel) 2'd0: a <= 4'd1; default: a <= 'x; endcase\n\
                     case (sel) 2'd0: b <= 4'd1; default: b <= 'x; endcase\n\
                   end\n\
                 endmodule\n"
                    .to_string(),
                2,
            ),
            // two identical logic cells with an `x` input, from two source sites, are two free
            // values. The type-restricted merge WITHOUT the early free step gave 1 — why the
            // bracket frees those cells' `x` constants first.
            (
                "two identical `a & 1'bx` from two sites",
                "module t(input logic [3:0] a, output logic p, output logic q);\n\
                   assign p = a[0] & 1'bx;\n\
                   assign q = a[0] & 1'bx;\n\
                 endmodule\n"
                    .to_string(),
                2,
            ),
            // a named compare read by an `if` AND an output `assign`, duplicated by the arm's
            // guard: the guard goes (0, control 1), the design's own cell survives the merge and
            // the public net keeps its name (`x1315_a_duplicated_compare_outside_every_select_cone_stays_two_cells`
            // reads the outputs).
            (
                "a named compare that is both a select and data",
                "module t(input logic clk, input logic rst_n, input logic sel, input logic ack, \
                   output logic out_a, output logic [2:0] cnt_q);\n\
                   typedef enum logic [1:0] {A = 2'd0, B = 2'd1, C = 2'd2} st_e;\n\
                   st_e st_q, st_d;\n\
                   wire is_a = (st_q == A);\n\
                   assign out_a = is_a;\n\
                   always_comb begin\n\
                     st_d = st_q;\n\
                     unique case (st_q) A: if (sel) st_d = B; B: st_d = C; C: st_d = A; \
                       default: st_d = A; endcase\n\
                   end\n\
                   always_ff @(posedge clk or negedge rst_n) begin\n\
                     if (!rst_n) begin st_q <= A; cnt_q <= '0; end\n\
                     else begin st_q <= st_d; \
                       if (is_a && !ack) cnt_q <= cnt_q + 3'd1; else cnt_q <= '0; end\n\
                   end\n\
                 endmodule\n"
                    .to_string(),
                0,
            ),
            // an `x` freed by the bracket (in a logic cell) and one freed by the x reading (a
            // written default): three cells, three names, one count
            (
                "an x freed before the merge and one freed after",
                "module t(input logic clk, input logic [1:0] sel, input logic [3:0] a, \
                   output logic p, output logic q, output logic [3:0] r);\n\
                   assign p = a[0] & 1'bx;\n\
                   assign q = a[0] & 1'bx;\n\
                   always_ff @(posedge clk) case (sel) 2'd0: r <= 4'd1; default: r <= 'x; endcase\n\
                 endmodule\n"
                    .to_string(),
                3,
            ),
        ]
    }

    fn x1315_free_cells(btor2: &str) -> usize {
        btor2
            .lines()
            .filter(|l| l.split_whitespace().nth(1) == Some("state") && l.contains(X_STATE_PREFIX))
            .count()
    }

    /// mununu#1315 — the class's enumerating test: every case-arm shape the bracket was measured
    /// on, lifted by the real script, with the free cells it must leave. The two guard shapes
    /// (edn's and the plain one) fail on the parent at 1. yosys + read_slang gated → the
    /// tool-required tier.
    #[test]
    fn x1315_every_case_arm_shape_keeps_a_written_x_and_loses_the_guard_x() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        let mut wrong = Vec::new();
        for (what, source, cells) in x1315_shapes() {
            // The lift runs the unobservable-cell pass before it returns (mununu#1328), so the
            // cells the bracket made are the states that stayed plus the tally's removed ones;
            // a removed cell keeps its name on the comment line the pass leaves.
            let lifted = sv_to_btor2_with_blackboxes(&source, &yopts).expect(what);
            let btor2 = lifted.btor2;
            let removed = lifted.dead_free_cells.as_ref().map_or(0, |d| d.removed);
            let found = x1315_free_cells(&btor2) + removed;
            if found != cells {
                wrong.push(format!(
                    "{what}: {found} free cell(s) ({removed} removed by the pass), {cells} \
                     expected\n{btor2}"
                ));
            }
            let names: std::collections::BTreeSet<&str> = btor2
                .lines()
                .filter(|l| l.contains(X_STATE_PREFIX))
                .filter_map(|l| l.split_whitespace().find(|w| w.starts_with(X_STATE_PREFIX)))
                .collect();
            assert_eq!(
                names.len(),
                found,
                "{what}: every free cell has a name of its own"
            );
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n---\n"));
    }

    /// mununu#1328 — the dimension that varies is the verb that lifts SystemVerilog. Every lift
    /// runs the unobservable-cell pass, so every reader counts the same `x` constants and says
    /// how many were left out: one fixture with a dead cell (a full case's `default`) and a live
    /// one (a written `'x` an output reads), through every `LiftReader` and every lift entry
    /// that returns a model (`sv_to_btor2`, `sv_to_btor2_with_lines`,
    /// `sv_to_btor2_with_blackboxes`, `sv verify-auto`'s `prepare_model`). The per-module lift
    /// (`translate_sv_per_module_impl`, `sv emit-btor2-per-module`) runs its own scripts and
    /// reports no lift decision: not in this table. yosys + read_slang gated.
    #[test]
    fn x1328_every_sv_verb_counts_the_same_x_constants_after_the_pass() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let source = "module t(input logic clk, input logic [1:0] s, input logic a, \
                      output logic [1:0] y, output logic [3:0] z);\n\
                      always_comb begin case (s) 2'd0: y = 2'd1; 2'd1: y = 2'd2; \
                      2'd2: y = 2'd3; 2'd3: y = 2'd0; default: y = 2'd0; endcase end\n\
                      always_comb begin if (a) z = 4'd3; else z = 'x; end\nendmodule\n";
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        let counted = |summary: &str| -> usize {
            summary
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(usize::MAX)
        };
        let count_of = |notes: &[crate::adapter::slang::verify_auto::VerificationNote],
                        kind: &str|
         -> Option<usize> {
            notes
                .iter()
                .find(|n| n.kind == kind)
                .map(|n| counted(&n.summary))
        };
        // Every reader of a `SvLift` (the `sv` verbs other than verify-auto).
        let lift = crate::adapter::sv_verify::SvLift {
            primary_name: "t.sv".to_string(),
            source: source.to_string(),
            top: Some("t".to_string()),
            ..Default::default()
        };
        for reader in crate::adapter::lift_decisions::LiftReader::ALL {
            let lifted = lift.lift_with_notes(reader).expect("the lift");
            assert_eq!(
                x1315_free_cells(&lifted.result),
                1,
                "{reader:?}: one cell stays"
            );
            assert_eq!(
                (
                    count_of(&lifted.lift_notes, "x-read-as-free"),
                    count_of(&lifted.lift_notes, "x-not-observable"),
                ),
                (Some(1), Some(1)),
                "{reader:?}: one `x` constant read as free, one left out: {:#?}",
                lifted.lift_notes
            );
        }
        // The entries that return a model.
        let plain = sv_to_btor2(source, &yopts).expect("sv_to_btor2");
        assert_eq!(
            x1315_free_cells(&plain),
            1,
            "sv_to_btor2 returns the rewritten lift"
        );
        let (with_lines, lines) = sv_to_btor2_with_lines(
            source,
            &yopts,
            crate::adapter::lift_decisions::LiftReader::Cegar,
        )
        .expect("sv_to_btor2_with_lines");
        assert_eq!(with_lines, plain, "one lift, one text");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("1 `x` constant(s)") && l.contains("read as any"))
                && lines.iter().any(|l| l.contains("cannot be observed")),
            "the lines carry both facts: {lines:#?}"
        );
        let lifted = sv_to_btor2_with_blackboxes(source, &yopts).expect("with_blackboxes");
        let tally = lifted.dead_free_cells.expect("the lift had free cells");
        assert_eq!(
            (tally.checked, tally.removed, tally.kept, tally.stopped),
            (2, 1, 1, 0)
        );
        assert_eq!(lifted.btor2, plain);
        // `sv verify-auto`'s model is the same lift, and its report carries the same tally.
        // One property, or `prepare_model` returns before the lift.
        let annotated = format!("// @mununu_guarantee (z <= 15)\n{source}");
        let report = crate::planner::verify_auto(
            &[("t.sv".to_string(), annotated)],
            &yopts,
            &crate::adapter::slang::verify_auto::VerifyAutoOptions::default(),
        )
        .expect("verify-auto runs the fixture");
        assert_eq!(
            report.diagnostics.x_constants.as_ref().map(|x| x.count),
            Some(1),
            "verify-auto counts the cells that stayed"
        );
        assert_eq!(
            report
                .diagnostics
                .dead_free_cells
                .as_ref()
                .map(|d| (d.removed, d.kept)),
            Some((1, 1))
        );
        // `sv cdc-lint` walks the netlist and says the same in its lines.
        let cdc = crate::adapter::sv_verify::sv_cdc_lint(&lift, &[]).expect("cdc-lint");
        assert!(
            cdc.notes.iter().any(|n| n.contains("cannot be observed")),
            "cdc-lint's lines say what the pass left out: {:#?}",
            cdc.notes
        );
    }

    /// mununu#1315 (R3) — the reproducer: csrng's `cmd_err_ack` shape, a nested `if` on a
    /// block-local variable inside a `case` arm, lifted and verified through `verify_auto`.
    /// yosys-slang materialises the variable's value-at-that-point as `ite(arm, 1, x)` whose `x`
    /// is picked only outside the arm and read only inside it, so no mux pass removes it and
    /// the parent reports one `x` constant read as free (`x-read-as-free`, 15 of them on
    /// csrng). After the unobservable-cell pass the report counts none: the cell is left out of
    /// the model before any engine sees it. Only surfaces the parent has are read here, so
    /// `make verify-repro` can build this test against it. yosys + read_slang gated → the
    /// tool-required tier.
    #[test]
    fn x1315_the_guard_x_of_a_nested_if_inside_a_case_arm_is_not_read_as_free() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let source = "// @mununu_guarantee (st_o <= 3)\n\
            module t(input logic clk, input logic rst_n, input logic a, input logic b, \
            output logic pop, output logic [1:0] st_o);\n\
            typedef enum logic [1:0] {IDLE, RUN, DONE} st_e; st_e st_q, st_d;\n\
            logic err;\n\
            always_comb begin\n  st_d = st_q; pop = 1'b0; err = 1'b0;\n\
              unique case (st_q)\n    IDLE: if (a) st_d = RUN;\n\
                RUN: begin\n      if (b) err = 1'b1;\n      if (err) begin pop = 1'b1; \
            st_d = DONE; end\n    end\n    DONE: st_d = IDLE;\n    default: st_d = IDLE;\n\
              endcase\nend\n\
            always_ff @(posedge clk or negedge rst_n) if (!rst_n) st_q <= IDLE; \
            else st_q <= st_d;\n\
            assign st_o = st_q;\nendmodule\n";
        let sources = vec![("t.sv".to_string(), source.to_string())];
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        let report = crate::planner::verify_auto(
            &sources,
            &yopts,
            &crate::adapter::slang::verify_auto::VerifyAutoOptions::default(),
        )
        .expect("verify_auto lifts and verifies the shape");
        let read_as_free = report
            .diagnostics
            .x_constants
            .as_ref()
            .map_or(0, |x| x.count);
        let notes: Vec<&str> = report
            .notes
            .iter()
            .filter(|n| n.kind == "x-read-as-free")
            .map(|n| n.summary.as_str())
            .collect();
        assert_eq!(
            (read_as_free, notes.len()),
            (0, 0),
            "the arm's guard `x` is not an `x` constant of the design: {notes:?}"
        );
        let probe = report
            .properties
            .iter()
            .find(|p| p.name.contains("ann_guarantee"))
            .expect("the @mununu_guarantee row is present");
        assert!(
            matches!(
                probe.outcome,
                crate::adapter::slang::verify_auto::VerifyOutcome::Holds
            ),
            "a two-bit register is at most 3: {:?}",
            probe.outcome
        );
    }

    /// mununu#1315 — the merge is confined to the mux selects' cones: a compare duplicated
    /// OUTSIDE every select cone (two output `assign`s of the same compare) stays two cells and
    /// two outputs, where the type-wide merge left one cell and `q` an alias of `p`
    /// (`connect \q \p` in the dump) — the aliasing that put `lane_arbiter.sv:60` into a cone it
    /// is not in. And inside a select cone the design's own named compare survives the merge with
    /// the arm's guard, the public net keeping its name: `out_a` is an output of the model.
    /// yosys + read_slang gated → the tool-required tier.
    #[test]
    fn x1315_a_duplicated_compare_outside_every_select_cone_stays_two_cells() {
        if !yosys_available() {
            eprintln!("yosys with read_slang not available; skipping");
            return;
        }
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            frontend: SvFrontend::Slang,
            ..Default::default()
        };
        let btor2 = sv_to_btor2(
            "module t(input logic [3:0] a, output logic p, output logic q);\n\
               assign p = (a == 4'd1);\n\
               assign q = (a == 4'd1);\n\
             endmodule\n",
            &yopts,
        )
        .expect("the lift");
        let eq_nodes = btor2
            .lines()
            .filter(|l| l.split_whitespace().nth(1) == Some("eq"))
            .count();
        assert_eq!(
            eq_nodes, 2,
            "two compare cells, neither in a select cone:\n{btor2}"
        );
        for out in ["p", "q"] {
            assert!(
                btor2.lines().any(|l| {
                    let mut w = l.split_whitespace();
                    w.nth(1) == Some("output") && w.nth(1) == Some(out)
                }),
                "`{out}` is an output of the model:\n{btor2}"
            );
        }
        assert_eq!(x1315_free_cells(&btor2), 0);
        let (what, source, cells) = x1315_shapes()
            .into_iter()
            .find(|(what, _, _)| *what == "a named compare that is both a select and data")
            .expect("the shape is in the table");
        let btor2 = sv_to_btor2(&source, &yopts).expect(what);
        assert_eq!(x1315_free_cells(&btor2), cells, "{what}:\n{btor2}");
        assert!(
            btor2.lines().any(|l| {
                let mut w = l.split_whitespace();
                w.nth(1) == Some("output") && w.nth(1) == Some("out_a")
            }),
            "the public net of the compare that survived the merge is an output of the model:\n{btor2}"
        );
    }

    /// mununu#1315 — a cell the bracket frees (an `x` in a logic cell, before the merge) is in
    /// the same name space and on the same report path as one the x reading frees after
    /// `dffunmap`: `lift_decisions::x_constants` counts both and names what each reaches.
    #[test]
    fn x1315_an_x_freed_before_the_merge_is_counted_like_one_freed_after() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let (what, source, cells) = x1315_shapes()
            .into_iter()
            .find(|(what, _, _)| what.starts_with("an x freed before"))
            .expect("the early-and-late shape");
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        let btor2 = sv_to_btor2(&source, &yopts).expect(what);
        let x = crate::adapter::lift_decisions::x_constants(&btor2).expect("free cells");
        assert_eq!((x.count, x.bits), (cells, 1 + 1 + 4), "{what}\n{btor2}");
        for name in ["p", "q", "r"] {
            assert!(
                x.reaches.iter().any(|r| r == name),
                "{name} is reached by one of them: {:?}\n{btor2}",
                x.reaches
            );
        }
    }

    /// mununu#1303 — the pass that drops dead mux branches runs right after `proc`, never after
    /// `dffunmap`: there it left a 16-bit register written in part and its neighbour written in
    /// full undriven (measured 2026-12-10 in `mununu-sva`: 3 states → 1, yosys "No driver for
    /// signal \\b_q"), and the x reading made free inputs of them. The lift of the two registers
    /// carries both, whole (mununu#1318: on the 2026-08-24 plugin it carried a third state, the
    /// free cell of `a_q`'s unwritten bits — the plugin's defect, fixed in the 2026-12-10 suite).
    /// yosys + read_slang gated → the tool-required tier.
    #[test]
    fn x1303_a_partially_written_register_keeps_its_state_cells_through_the_x_reading() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let yopts = YosysOptions {
            top: Some("partsel".to_string()),
            ..Default::default()
        };
        let lifted = sv_to_btor2_with_blackboxes(X1303_PARTSEL, &yopts).expect("the design lifts");
        let btor2 = &lifted.btor2;
        let states: Vec<&str> = btor2
            .lines()
            .filter(|l| l.split_whitespace().nth(1) == Some("state"))
            .collect();
        // mununu#1318 — on the plugin of oss-cad-suite 2026-12-10 (sv-elab PR #397) `a_q` is one
        // whole register: its unwritten bits hold their reset value, and the x reading has no
        // cell to add. The 2026-08-24 plugin split it into a 4-bit flop and twelve `x` bits (3
        // states here, one of them the reading's); that plugin is below YOSYS_MIN_VERSION now,
        // and `partial_writes_split_by_the_plugin` refuses its lift by the register's name.
        // The count is version-independent: a cell the unobservable-cell pass removed (mununu#1315)
        // is a `zero` in the text and counted from the tally, so a plugin that split the register
        // fails this assertion whether or not the pass could prove its cell unobservable.
        let removed = lifted.dead_free_cells.as_ref().map_or(0, |t| t.removed);
        assert_eq!(
            states.len(),
            2,
            "the two registers, whole, and no free cell:\n{btor2}"
        );
        assert_eq!(
            states.iter().filter(|l| l.contains(X_STATE_PREFIX)).count() + removed,
            0,
            "the x reading adds nothing to a register the plugin lifts whole (kept + removed):\n{btor2}"
        );
    }

    /// mununu#1303 — the x pass sees only the undefs the design can observe. `proc` leaves a
    /// dead undef in the mux tree of `if (!rst) q <= 0; else case (q) …` (the inner mux's else
    /// branch, overridden by the outer mux); the first row has no `x` in its source and gets no
    /// `mununu_x_*` cell, the second writes `'x` in a `default:` branch and gets exactly one.
    /// yosys + read_slang gated → the `mununu-sva` image.
    #[test]
    #[ignore = "requires the mununu-sva image (yosys + slang); run by the e2e sweep"]
    fn e2e_x1303_a_dead_undef_of_the_mux_tree_is_not_an_x_constant() {
        let yopts = YosysOptions {
            top: Some("t".to_string()),
            ..Default::default()
        };
        for (arm, cells) in [("2'd0", 0usize), ("'x", 1)] {
            let btor2 = sv_to_btor2(&x1303_case(arm), &yopts).expect("the design lifts");
            let found = btor2.lines().filter(|l| l.contains(X_STATE_PREFIX)).count();
            assert_eq!(
                found, cells,
                "`default: st <= {arm}`: {cells} x cell(s) expected in\n{btor2}"
            );
        }
    }

    // ----- mununu#1215: a lift entry reports what the lift cut, or refuses ------------------

    /// A design that instantiates a module with no body: the lift cuts `ext` to free outputs.
    const X1215_CUT: &str = "\
(* blackbox *)
module ext(input logic clk, input logic a, output logic y);
endmodule
module top(input logic clk, input logic rst, input logic a, output logic ok);
  logic y;
  ext u_ext(.clk(clk), .a(a), .y(y));
  logic seen;
  always_ff @(posedge clk) if (rst) seen <= 1'b0; else seen <= seen | y;
  assign ok = !seen;
endmodule
";

    /// The class's enumerating test (mununu#1215): every entry of the lift × a cut module.
    /// An entry with a report names the module in it; an entry with none refuses, by the
    /// module's name. A new entry is a row here.
    #[test]
    fn x1215_every_lift_entry_reports_a_cut_module_or_refuses_it() {
        if !yosys_available() {
            eprintln!("skipping: no yosys that reads slang here");
            return;
        }
        let yopts = YosysOptions {
            top: Some("top".into()),
            ..Default::default()
        };
        let names_the_cut = |entry: &str, text: &str| {
            assert!(
                text.contains("ext") && text.contains("no body"),
                "{entry}: the cut module is not named: {text}"
            );
        };

        // With a report.
        let lifted = sv_to_btor2_with_blackboxes(X1215_CUT, &yopts).expect("the lift");
        assert_eq!(lifted.blackboxed_modules, vec!["ext".to_string()]);

        let out = translate_sv(X1215_CUT, &AdapterOptions::default(), &yopts).expect("the model");
        let cut: Vec<&str> = out
            .warnings
            .iter()
            .map(|w| w.message.as_str())
            .filter(|m| m.contains(crate::adapter::lift_decisions::BLACKBOX_CUT))
            .collect();
        assert_eq!(cut.len(), 1, "translate_sv: {:#?}", out.warnings);
        names_the_cut("translate_sv", cut[0]);

        let found = sv_discover_state_cells(X1215_CUT, &yopts).expect("the cells");
        let names: Vec<&str> = found.cells.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["seen"],
            "the output of the cut module is a free value, not a register"
        );
        assert_eq!(found.lift_notes.len(), 1, "{:#?}", found.lift_notes);
        names_the_cut("sv_discover_state_cells", &found.lift_notes[0]);

        // With none.
        let refusals = [
            ("sv_to_btor2", sv_to_btor2(X1215_CUT, &yopts).err()),
            (
                "translate_sv_per_module",
                translate_sv_per_module(
                    X1215_CUT,
                    &AdapterOptions::default(),
                    &YosysOptions {
                        per_module_btor: true,
                        ..yopts.clone()
                    },
                )
                .err(),
            ),
            (
                "translate_sv_per_module_with_connectivity",
                translate_sv_per_module_with_connectivity(
                    X1215_CUT,
                    &AdapterOptions::default(),
                    &YosysOptions {
                        per_module_btor: true,
                        ..yopts.clone()
                    },
                )
                .err(),
            ),
        ];
        for (entry, err) in refusals {
            let err = err.unwrap_or_else(|| panic!("{entry} lifted a cut module and said nothing"));
            names_the_cut(entry, &err.message);
            assert!(
                err.message.contains("Add the source"),
                "{entry}: the refusal names what the user can do: {}",
                err.message
            );
        }

        // The control: a design with every body lifts through each of them with nothing said.
        let whole = X1215_CUT
            .replace("(* blackbox *)\n", "")
            .replace("output logic y);\n", "output logic y);\n  assign y = a;\n");
        let out = translate_sv(&whole, &AdapterOptions::default(), &yopts).expect("the model");
        assert!(
            out.warnings.iter().all(|w| !w
                .message
                .contains(crate::adapter::lift_decisions::BLACKBOX_CUT)),
            "{:#?}",
            out.warnings
        );
        assert!(
            sv_discover_state_cells(&whole, &yopts)
                .expect("the cells")
                .lift_notes
                .is_empty()
        );
        sv_to_btor2(&whole, &yopts).expect("sv_to_btor2 lifts a design with every body");
        translate_sv_per_module(
            &whole,
            &AdapterOptions::default(),
            &YosysOptions {
                per_module_btor: true,
                ..yopts.clone()
            },
        )
        .expect("the per-module lift takes a design with every body");
    }

    /// The seam under the test above, with no tool: the lines an entry writes for a lift that
    /// cut a module, read an `x` as free and ran its script twice, for each of the two readers
    /// that write lines.
    #[test]
    fn x1215_the_lines_of_a_lift_say_each_decision_for_the_reader() {
        let lifted = SvLiftResult {
            // A register, the free output of the cut module, and one `x` constant.
            btor2: "1 sort bitvec 1\n2 state 1 seen\n3 state 1 y\n4 state 1 mununu_x_0\n\
                    5 or 1 2 3\n6 and 1 5 4\n7 next 1 2 6\n"
                .to_string(),
            blackboxed_modules: vec!["ext".to_string()],
            frontend_used: SvFrontend::Slang,
            backend_retry: Some("the BTOR backend reported a loop".to_string()),
            clock_domains: Vec::new(),
            flat_netlist_json: String::new(),
            lift_cache: LiftCacheOutcome::Off,
            dead_free_cells: None,
            memory_range: None,
        };
        let yopts = YosysOptions::default();
        for reader in [LiftReader::Model, LiftReader::StateCells, LiftReader::Cegar] {
            let lines = lift_lines(reader, &lifted, &yopts);
            let kinds: Vec<&str> = lines
                .iter()
                .map(|l| l.split(':').next().unwrap_or_default())
                .collect();
            assert_eq!(
                kinds,
                ["lift-retry", "x-read-as-free", "blackbox-cut"],
                "{reader:?}: {lines:#?}"
            );
            assert!(
                lines[2].contains("[ext]") && lines[2].contains(reader.on_a_free_net()),
                "{reader:?}: the cut names the module and says what the reader may conclude: {}",
                lines[2]
            );
            assert!(lines[1].contains(reader.on_an_x_value()), "{reader:?}");
        }
        let none = SvLiftResult {
            btor2: "1 sort bitvec 1\n2 state 1 seen\n3 next 1 2 2\n".to_string(),
            blackboxed_modules: Vec::new(),
            backend_retry: None,
            ..lifted
        };
        assert!(lift_lines(LiftReader::Model, &none, &yopts).is_empty());
    }

    /// The registers `sv discover` lists are the registers: a state the model picks at every
    /// step (a cut module's output, an `x` constant) is not one.
    #[test]
    fn x1215_the_cells_listed_leave_out_the_free_values() {
        let btor2 = "1 sort bitvec 1\n2 sort bitvec 4\n3 state 2 count\n4 state 1 y\n\
                     5 state 2 mununu_x_0\n6 state 1 flag\n7 zero 1\n8 init 1 6 7\n\
                     9 add 2 3 5\n10 next 2 3 9\n11 next 1 6 4\n";
        let cells = state_cells_of(btor2).expect("the model parses");
        assert_eq!(
            cells,
            vec![
                SvStateCell {
                    name: "count".into(),
                    width: 4
                },
                SvStateCell {
                    name: "flag".into(),
                    width: 1
                },
            ]
        );
    }

    /// The per-instance snapshot names a module after its instance; the refusal names the type,
    /// once, whether the bodiless module sits under the top or below another instance.
    #[test]
    fn x1215_a_cut_module_of_a_per_instance_snapshot_is_named_by_its_type() {
        let hier = r#"{ "modules": {
            "top": { "attributes": { "top": "00000000000000000000000000000001" }, "ports": {},
                     "cells": { "u_h": { "type": "hole$top.u_h" },
                                "u_m": { "type": "mid$top.u_m" } } },
            "mid$top.u_m": { "attributes": {}, "ports": {},
                             "cells": { "u_h": { "type": "hole$top.u_m.u_h" } } },
            "hole$top.u_h": { "attributes": { "blackbox": "00000000000000000000000000000001" },
                              "ports": {} },
            "hole$top.u_m.u_h": { "attributes": { "blackbox": "00000000000000000000000000000001" },
                                  "ports": {} }
        } }"#;
        assert_eq!(cut_module_types(hier, Some("top")), ["hole"]);
        assert_eq!(
            cut_module_types(hier, None),
            ["hole$top.u_h", "hole$top.u_m.u_h"]
        );
        assert!(
            refuse_cut_modules_unreported(
                "the per-module lift",
                &cut_module_types(hier, Some("top"))
            )
            .expect_err("refused")
            .message
            .contains("(hole)")
        );
    }

    /// The refusal of an entry with no report names every cut module and what the user can do;
    /// a lift that cut none is not refused.
    #[test]
    fn x1215_a_cut_module_is_refused_by_name_where_there_is_no_report() {
        assert!(refuse_cut_modules_unreported("the per-module lift", &[]).is_ok());
        let err = refuse_cut_modules_unreported(
            "the per-module lift",
            &["ext".to_string(), "vendor_ram".to_string()],
        )
        .expect_err("a cut with nowhere to say it");
        assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
        for needed in [
            "the per-module lift",
            "ext, vendor_ram",
            "no body",
            "Add the source",
            "`mununu sv verify-auto`",
        ] {
            assert!(err.message.contains(needed), "{needed}: {}", err.message);
        }
    }

    /// mununu#1318 — the shape the 2026-08-24 plugin leaves, read from two of its snapshots:
    /// the lift's own `hier.json` (captured 2026-12-12 in `mununu-sva` under
    /// `MUNUNU_KEEP_YOSYS_TMP`, written before `opt_clean`: the `x` is a `$buf` input), and one
    /// after `opt_clean` (captured 2026-12-11, `read_slang; hierarchy; proc; opt_clean;
    /// write_json` on the issue's design: the `x` inlined in the net): `a_q` named by the split,
    /// `b_q` (written whole) not. The same design under the 2026-12-10 plugin names nothing, and
    /// a wire the design drives with a partial `'x` itself (`assign w[3:0] = 'x`) names nothing
    /// on either plugin. The first chain run of the bump (2026-12-12) read only the inlined
    /// shape, and the head binary on the 2026-08-24 image refused nothing.
    #[test]
    fn x1318_a_register_split_by_the_plugin_is_named_and_a_whole_one_or_a_partial_x_wire_is_not() {
        let split = partial_writes_split_by_the_plugin(include_str!(
            "testdata/partsel_write_split_by_plugin_lift_script_20260824.json"
        ));
        assert_eq!(
            split,
            vec!["a_q".to_string()],
            "the lift's own snapshot, before opt_clean"
        );
        assert_eq!(
            partial_writes_split_by_the_plugin(include_str!(
                "testdata/partsel_write_split_by_plugin_20260824.json"
            )),
            split,
            "the snapshot after opt_clean"
        );
        assert!(
            partial_writes_split_by_the_plugin(include_str!(
                "testdata/partsel_write_whole_20261210.json"
            ))
            .is_empty()
        );
        assert!(
            partial_writes_split_by_the_plugin(include_str!(
                "testdata/xwire_partial_x_assign_20260824.json"
            ))
            .is_empty()
        );
        assert!(partial_writes_split_by_the_plugin("not json").is_empty());
        let err = refuse_partial_writes_split_by_the_plugin(&split).expect_err("refused");
        assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
        for needle in ["a_q", "2026-12-10", "q <= q;", "sv-elab PR #397"] {
            assert!(err.message.contains(needle), "{}", err.message);
        }
        assert!(refuse_partial_writes_split_by_the_plugin(&[]).is_ok());
    }

    // ----- Hierarchy JSON parser tests (yosys-free) ------------------

    #[test]
    fn parse_blackbox_modules_extracts_marked_modules() {
        let hier = r#"{
            "modules": {
                "top": {
                    "attributes": { "top": "00000000000000000000000000000001" },
                    "ports": {
                        "clk": { "direction": "input", "bits": [2] },
                        "data": { "direction": "output", "bits": [3] }
                    }
                },
                "ddr_phy": {
                    "attributes": {
                        "blackbox": "00000000000000000000000000000001",
                        "src": "rtl/vendor/ddr_phy.sv:12.1-30.6"
                    },
                    "ports": {
                        "clk": { "direction": "input", "bits": [4] },
                        "data_out": { "direction": "output", "bits": [5, 6, 7] }
                    }
                }
            }
        }"#;
        let bb = parse_blackbox_modules(hier);
        assert_eq!(bb.len(), 1);
        let m = &bb[0];
        assert_eq!(m.name, "ddr_phy");
        assert_eq!(m.source_file.as_deref(), Some("rtl/vendor/ddr_phy.sv"));
        assert_eq!(m.source_line, Some(12));
        // Ports sorted alphabetically (clk then data_out)
        assert_eq!(m.ports.len(), 2);
        let clk = m.ports.iter().find(|p| p.name == "clk").unwrap();
        assert_eq!(clk.direction, BoundaryDirection::Input);
        let data_out = m.ports.iter().find(|p| p.name == "data_out").unwrap();
        assert_eq!(data_out.direction, BoundaryDirection::Output);
    }

    #[test]
    fn parse_blackbox_modules_ignores_non_blackbox() {
        let hier = r#"{
            "modules": {
                "top": {
                    "attributes": {},
                    "ports": { "clk": { "direction": "input", "bits": [2] } }
                }
            }
        }"#;
        assert!(parse_blackbox_modules(hier).is_empty());
    }

    /// mununu#724 — a bodiless module nothing instantiates (an empty `module` carrying only
    /// `@mununu_guarantee` comments) is NOT reported as black-boxed: yosys marks it
    /// `(* blackbox *)`, but no cell of that type exists under the top. A marked module that
    /// IS instantiated, and an instantiated module with no definition, still are.
    #[test]
    fn blackboxed_module_names_keep_only_instantiated_modules() {
        let hier = r#"{
            "modules": {
                "top": {
                    "attributes": { "top": "00000000000000000000000000000001" },
                    "ports": {},
                    "cells": {
                        "u_x": { "type": "prim_x" },
                        "u_dff": { "type": "$dff" },
                        "u_ghost": { "type": "prim_sparse_fsm_flop" }
                    }
                },
                "prim_x": {
                    "attributes": { "blackbox": "00000000000000000000000000000001" },
                    "ports": {}
                },
                "empty_props": {
                    "attributes": { "blackbox": "00000000000000000000000000000001" },
                    "ports": {}
                }
            }
        }"#;
        assert_eq!(
            blackboxed_module_names(hier),
            vec!["prim_sparse_fsm_flop".to_string(), "prim_x".to_string()]
        );
        // The sidecar emission path still lists every marked module (contract discovery).
        assert_eq!(parse_blackbox_modules(hier).len(), 2);
    }

    #[test]
    fn parse_blackbox_modules_handles_inout() {
        let hier = r#"{
            "modules": {
                "bidir": {
                    "attributes": { "blackbox": "00000000000000000000000000000001" },
                    "ports": { "data": { "direction": "inout", "bits": [3] } }
                }
            }
        }"#;
        let bb = parse_blackbox_modules(hier);
        assert_eq!(bb.len(), 1);
        assert_eq!(bb[0].ports[0].direction, BoundaryDirection::Inout);
    }

    #[test]
    fn parse_blackbox_modules_returns_empty_on_bad_json() {
        assert!(parse_blackbox_modules("not json").is_empty());
        assert!(parse_blackbox_modules("{}").is_empty());
        assert!(parse_blackbox_modules(r#"{"modules":"not-an-object"}"#).is_empty());
    }

    #[test]
    fn parse_top_module_port_directions_uses_explicit_top() {
        let hier = r#"{
            "modules": {
                "top": {
                    "attributes": { "top": "00000000000000000000000000000001" },
                    "ports": {
                        "clk":  { "direction": "input",  "bits": [2] },
                        "data": { "direction": "output", "bits": [3] }
                    }
                },
                "vendor_ip": {
                    "attributes": { "blackbox": "00000000000000000000000000000001" },
                    "ports": {
                        "stuff": { "direction": "input", "bits": [4] }
                    }
                }
            }
        }"#;
        let dirs = parse_top_module_port_directions(hier, Some("top"));
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs.get("clk"), Some(&BoundaryDirection::Input));
        assert_eq!(dirs.get("data"), Some(&BoundaryDirection::Output));
        assert!(
            !dirs.contains_key("stuff"),
            "should not include blackbox ports"
        );
    }

    #[test]
    fn parse_top_module_port_directions_falls_back_to_top_attr() {
        let hier = r#"{
            "modules": {
                "tower": {
                    "attributes": { "top": "1" },
                    "ports": { "go": { "direction": "input", "bits": [2] } }
                },
                "leaf": {
                    "attributes": {},
                    "ports": { "x": { "direction": "input", "bits": [3] } }
                }
            }
        }"#;
        let dirs = parse_top_module_port_directions(hier, None);
        // Picked `tower` because of attributes.top = 1
        assert_eq!(dirs.len(), 1);
        assert!(dirs.contains_key("go"));
    }

    #[test]
    fn parse_top_module_port_directions_returns_empty_for_bad_json() {
        assert!(parse_top_module_port_directions("not json", None).is_empty());
        assert!(parse_top_module_port_directions("{}", None).is_empty());
    }

    #[test]
    fn parse_yosys_src_handles_typical_format() {
        assert_eq!(
            parse_yosys_src("foo.sv:10.1-25.6"),
            (Some("foo.sv".to_string()), Some(10))
        );
        assert_eq!(
            parse_yosys_src("rtl/vendor/ddr.sv:42"),
            (Some("rtl/vendor/ddr.sv".to_string()), Some(42))
        );
        // Files without a line number — should still return the path.
        assert_eq!(
            parse_yosys_src("standalone.sv"),
            (Some("standalone.sv".to_string()), None)
        );
    }

    #[test]
    fn parse_blackbox_modules_deterministic_order() {
        // Two black-box modules — output should be sorted by name.
        let hier = r#"{
            "modules": {
                "zzz_module": {
                    "attributes": { "blackbox": "1" },
                    "ports": {}
                },
                "aaa_module": {
                    "attributes": { "blackbox": "1" },
                    "ports": {}
                }
            }
        }"#;
        let bb = parse_blackbox_modules(hier);
        assert_eq!(bb.len(), 2);
        assert_eq!(bb[0].name, "aaa_module");
        assert_eq!(bb[1].name, "zzz_module");
    }

    // ----- Yosys subprocess integration tests (require yosys binary) -

    /// `locate_yosys` is about the binary, not about `read_slang`: a yosys without it (a brew
    /// 0.59) is still located — the lift then fails with the hint — so this probes `yosys -V`,
    /// not [`yosys_available`].
    #[test]
    fn locate_yosys_finds_binary_or_errors() {
        let res = locate_yosys();
        let binary_present = Command::new("yosys")
            .arg("-V")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if binary_present {
            assert!(res.is_ok());
        } else {
            assert!(res.is_err());
        }
    }

    #[test]
    fn detect_returns_false_for_sv() {
        // YosysAdapter::detect intentionally returns false; routing happens
        // explicitly via the CLI/API frontend selector.
        assert!(!YosysAdapter::detect("module foo; endmodule"));
    }

    #[test]
    fn elaborates_minimal_counter_to_btor2() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        // 2-bit free-running counter — exercises always_ff, parameters, and
        // arithmetic (which the hand-rolled SV adapter would not handle).
        let sv = r#"
module counter (input wire clk, input wire rst);
  reg [1:0] cnt;
  always @(posedge clk) begin
    if (rst) cnt <= 2'b00;
    else     cnt <= cnt + 1;
  end
endmodule
"#;
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("counter".into()),
            ..Default::default()
        };
        let out = translate_sv(sv, &opts, &yopts).expect("yosys translate");
        // 2-bit counter → 4 states; the bit-blaster also folds in the rst
        // input as a label dimension, but the state count itself is 4.
        assert!(
            out.source_info.state_count >= 4,
            "got {}",
            out.source_info.state_count
        );
    }

    /// `examples/btor2/safety_demo.sv` through the product lift. It used to assert that the
    /// immediate `assert (cnt != 2'b11)` lands as a `safety_bad_*` property; under the slang-only
    /// lift (N1, mununu#847) `read_slang --ignore-assertions` drops immediate assertions by design
    /// (without the flag yosys-slang refuses every temporal property as a hard elaboration error;
    /// `docs/consumer-briefings/2026-11-slang-only-lift.md`). mununu#981: the old assertion passed
    /// only where yosys was absent and the test skipped. It now pins the shipped behaviour: the
    /// design lifts, its counter and `warn` output survive, and no `bad` is invented from the
    /// dropped assertion.
    #[test]
    fn phase1_demo_lifts_and_its_immediate_assertion_is_not_lifted() {
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/btor2/safety_demo.sv");
        let sv = std::fs::read_to_string(&path).expect("the example is checked in");
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("safety_demo".into()),
            ..Default::default()
        };
        let out = translate_sv(&sv, &opts, &yopts).expect("yosys translate");
        assert_eq!(
            out.source_info.property_count, 0,
            "an immediate assert is not lifted under read_slang --ignore-assertions"
        );
        assert!(!out.ctxdsl.contains("safety_bad_"), "{}", out.ctxdsl);
        assert!(
            out.ctxdsl.contains("cnt"),
            "the counter survives: {}",
            out.ctxdsl
        );
    }

    #[test]
    fn yosys_emits_blackbox_sidecars_for_marked_submodules() {
        if !yosys_available() {
            eprintln!("skip: yosys not installed");
            return;
        }
        // A trivial design: top instantiates a (* blackbox *) submodule.
        // The driver should auto-emit BlackBoxInterface + GapMarkerReport
        // sidecars for `vendor_ip` and attach them to AdapterOutput.
        let sv = r#"
            (* blackbox *)
            module vendor_ip(
                input clk,
                input start,
                output ready,
                output [7:0] data_out
            );
            endmodule

            module top(input clk, input start, output ready);
                wire [7:0] _data_out;
                vendor_ip ip(.clk(clk), .start(start), .ready(ready),
                             .data_out(_data_out));
            endmodule
        "#;
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("top".into()),
            ..Default::default()
        };
        let out = translate_sv(sv, &opts, &yopts).expect("yosys translate");

        let iface_sidecars: Vec<_> = out
            .sidecars
            .iter()
            .filter(|s| s.origin == crate::adapter::SidecarOrigin::BlackBoxInterface)
            .collect();
        assert_eq!(
            iface_sidecars.len(),
            1,
            "expected exactly one BlackBoxInterface sidecar, got {} (sidecars: {:?})",
            iface_sidecars.len(),
            out.sidecars.iter().map(|s| &s.filename).collect::<Vec<_>>()
        );
        assert_eq!(iface_sidecars[0].filename, "vendor_ip.interface.json");
        assert!(iface_sidecars[0].content.contains("vendor_ip"));
        assert!(
            iface_sidecars[0]
                .content
                .contains("\"direction\": \"Output\"")
        );
        assert!(
            iface_sidecars[0]
                .content
                .contains("\"direction\": \"Input\"")
        );

        let gap_sidecars: Vec<_> = out
            .sidecars
            .iter()
            .filter(|s| s.origin == crate::adapter::SidecarOrigin::BlackBoxGapReport)
            .collect();
        assert_eq!(gap_sidecars.len(), 1);
        assert_eq!(gap_sidecars[0].filename, "vendor_ip.gap_report.json");
        assert!(gap_sidecars[0].content.contains("output_sequencing"));
    }

    // ----- the dev-only read_verilog + sv2v oracle (`test_support`) ---------

    /// Probe whether `sv2v` is on PATH. Mirrors `yosys_available()`.
    #[cfg(feature = "test_support")]
    fn sv2v_available() -> bool {
        Command::new("sv2v")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn sv2v_preprocesses_module_header_import_then_yosys_succeeds() {
        if !yosys_available() || !sv2v_available() {
            eprintln!("skipping: yosys or sv2v not on PATH");
            return;
        }
        // SV2009/2012 module-header `import pkg::*;` — Yosys 0.59's built-in
        // parser does NOT accept this. sv2v rewrites it to Verilog-2005
        // that Yosys handles. This is the construct that blocked the
        // Caliptra-RTL #150 retry in proof-by-fire Finding 1.
        let sv = r#"
package my_pkg;
    typedef enum logic [1:0] {
        S_IDLE = 2'b00,
        S_RUN  = 2'b01,
        S_DONE = 2'b10
    } state_e;
endpackage

module dut
    import my_pkg::*;
    (input wire clk, input wire start, output state_e ps);
    state_e ns;
    always @(posedge clk) ps <= ns;
    always_comb begin
        ns = ps;
        case (ps)
            S_IDLE: if (start) ns = S_RUN;
            S_RUN:  ns = S_DONE;
            S_DONE: ns = S_IDLE;
            default: ns = S_IDLE;
        endcase
    end
endmodule
"#;
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("dut".into()),
            frontend: SvFrontend::Verilog,
            ..Default::default()
        };
        let out = translate_sv(sv, &opts, &yopts).expect("sv2v + yosys translate");
        assert!(
            out.source_info.state_count >= 3,
            "expected ≥3 reachable states for the 3-state FSM, got {}",
            out.source_info.state_count
        );
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn sv2v_multi_file_cross_package_imports() {
        if !yosys_available() || !sv2v_available() {
            eprintln!("skipping: yosys or sv2v not on PATH");
            return;
        }
        // Cross-file: the module in primary.sv imports a package
        // declared in additional.sv. sv2v's documented multi-file mode
        // resolves the import in one pass before Yosys sees the
        // combined output.
        let primary = r#"
module top
    import shared_pkg::*;
    (input wire clk, output logic flag);
    state_e ps;
    always @(posedge clk) ps <= S_ON;
    assign flag = (ps == S_ON);
endmodule
"#;
        let additional = r#"
package shared_pkg;
    typedef enum logic { S_OFF = 1'b0, S_ON = 1'b1 } state_e;
endpackage
"#;
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("top".into()),
            additional_sources: vec![("shared_pkg.sv".into(), additional.into())],
            frontend: SvFrontend::Verilog,
            ..Default::default()
        };
        let out = translate_sv(primary, &opts, &yopts).expect("sv2v multi-file translate");
        // Reachability: at least 1 state. The actual count depends on
        // Yosys's flatten + chformal; we assert non-empty.
        assert!(
            out.source_info.state_count >= 1,
            "got state_count = {}",
            out.source_info.state_count
        );
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn sv2v_include_resolves_staged_additional_source_header() {
        if !yosys_available() || !sv2v_available() {
            eprintln!("skipping: yosys or sv2v not on PATH");
            return;
        }
        // An `\`include`d header supplied as an `additional_sources` entry
        // (staged into the per-call tempdir) must resolve — even on the
        // verify / multi-file path, which never sets
        // `primary_source_path`. Real OpenTitan RTL does
        // `\`include "prim_assert.sv"`; before the staging tempdir was
        // added to sv2v's `-I` search path the include failed with
        // "Could not find file", because sv2v does not search the
        // including file's own directory by default. Regression for the
        // R46-6 sysrst_ctrl K=5 fixture.
        let primary = r#"
`include "defs.svh"
module top (input wire clk, input wire rst_ni, output logic flag);
    logic q;
    always_ff @(posedge clk or negedge rst_ni)
        if (!rst_ni) q <= 1'b0; else q <= `MK_NEXT(q);
    assign flag = q;
endmodule
"#;
        let header = "`define MK_NEXT(x) (~(x))\n";
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("top".into()),
            // No `primary_source_path` (the verify-path shape). The header
            // resolves only because the staging tempdir is on sv2v's `-I`.
            additional_sources: vec![("defs.svh".into(), header.into())],
            frontend: SvFrontend::Verilog,
            ..Default::default()
        };
        let out = translate_sv(primary, &opts, &yopts)
            .expect("`include of a staged additional-source header resolves");
        assert!(
            out.source_info.state_count >= 1,
            "got state_count = {}",
            out.source_info.state_count
        );
    }

    #[test]
    fn sv_discover_state_cells_reports_named_registers_and_widths() {
        // C1.1 (finding E1): discovery returns the design's named state
        // cells + widths WITHOUT bit-blasting, so it works even when the
        // raw design would bust MAX_STATE_BITS. Plain Verilog → no sv2v
        // needed (only Yosys).
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        let dut = r#"
module dut(input wire clk, input wire rst_ni, input wire en, output wire [7:0] o);
  reg [7:0] wide;
  reg flag;
  always @(posedge clk or negedge rst_ni)
    if (!rst_ni) begin wide <= 8'd0; flag <= 1'b0; end
    else begin if (en) wide <= wide + 8'd1; flag <= en; end
  assign o = wide;
endmodule
"#;
        let yopts = YosysOptions {
            top: Some("dut".into()),
            ..Default::default()
        };
        let cells = sv_discover_state_cells(dut, &yopts)
            .expect("discover state cells")
            .cells;
        let wide = cells
            .iter()
            .find(|c| c.name == "wide")
            .expect("the 8-bit `wide` register is discovered by name");
        assert_eq!(wide.width, 8, "wide register width");
        assert!(
            cells.iter().any(|c| c.name == "flag" && c.width == 1),
            "the 1-bit `flag` register is discovered too; got {cells:?}"
        );
    }

    #[cfg(feature = "test_support")]
    #[test]
    fn sv2v_missing_tool_errors_cleanly() {
        // Point MUNUNU_SV2V_PATH at a definitely-missing file to make
        // locate_sv2v's first branch (env-var lookup) take a path that
        // exists in code but yields a binary that won't run. The driver
        // surfaces the failure during the sv2v subprocess spawn.
        if !yosys_available() {
            eprintln!("skipping: yosys not on PATH");
            return;
        }
        // Overridden for this thread only (mununu#880); the process environment is untouched.
        let _env = crate::adapter::env_var::override_for_test(
            "MUNUNU_SV2V_PATH",
            "/definitely/not/a/real/sv2v/binary",
        );
        let sv = "module empty; endmodule\n";
        let opts = AdapterOptions::default();
        let yopts = YosysOptions {
            top: Some("empty".into()),
            frontend: SvFrontend::Verilog,
            ..Default::default()
        };
        let res = translate_sv(sv, &opts, &yopts);
        let err = res.expect_err("expected sv2v spawn failure when binary path is bogus");
        assert!(
            err.message.contains("sv2v"),
            "error should name sv2v; got: {}",
            err.message
        );
    }

    #[test]
    fn parse_undefined_module_cells_finds_dangling_instance() {
        // A module that instantiates an undefined cell type (the csrng
        // prim_sparse_fsm_flop shape) — yosys leaves it as a dangling cell, not
        // a blackbox module, so it must be found via the cell scan. (The name is the
        // plain one: the sv2v `_HEX_HEX` specialisation suffix left with sv2v, 2026-11-04.)
        let hier = r#"{
          "modules": {
            "top": {
              "cells": {
                "u_state_regs": { "type": "prim_sparse_fsm_flop" },
                "an_and": { "type": "$and" },
                "u_sub": { "type": "defined_sub" }
              }
            },
            "defined_sub": { "cells": {} }
          }
        }"#;
        let found = parse_undefined_module_cells(hier);
        assert_eq!(
            found,
            vec!["prim_sparse_fsm_flop".to_string()],
            "only the undefined, non-builtin, de-mangled cell type is reported"
        );
    }

    #[test]
    fn parse_undefined_module_cells_empty_for_self_contained() {
        let hier = r#"{"modules":{"top":{"cells":{"a":{"type":"$dff"},"b":{"type":"sub"}}},"sub":{"cells":{}}}}"#;
        assert!(parse_undefined_module_cells(hier).is_empty());
    }
}

#[cfg(test)]
mod cell_source_tests {
    use super::*;

    /// A netlist trimmed from the tutorial's `pump_pair` lift (yosys 0.70 + yosys-slang,
    /// 2026-10-29): ports, nets with their declaration, two `$aldff` flops on the `always_ff` at
    /// line 52 (one merged `src`), a `$mux`, and a hidden internal net.
    const FLAT: &str = r#"{"modules":{"pump_pair":{"attributes":{"top":1},
      "ports":{"clk":{"direction":"input","bits":[2]},"start_cmd":{"direction":"input","bits":[4]},
               "running":{"direction":"output","bits":[7]},"state_q":{"direction":"output","bits":[9,10]}},
      "cells":{
        "$aldff$1":{"type":"$aldff","attributes":{"src":"../rtl/pump_pair.sv:52.5"},"connections":{"Q":[9,10]}},
        "$aldff$2":{"type":"$aldff","attributes":{"src":"../rtl/pump_pair.sv:52.5|../rtl/pump_pair.sv:60.1"},"connections":{"Q":[11,12,13]}},
        "$mux$1":{"type":"$mux","attributes":{"src":"../rtl/pump_pair.sv:42.49-42.73"},"connections":{"Y":[7]}}},
      "netnames":{
        "clk":{"bits":[2],"attributes":{"src":"../rtl/pump_pair.sv:21.24"}},
        "start_cmd":{"bits":[4],"attributes":{"src":"../rtl/pump_pair.sv:23.24"}},
        "running":{"bits":[7],"attributes":{"src":"../rtl/pump_pair.sv:28.24"}},
        "state_q":{"bits":[9,10],"attributes":{"src":"../rtl/pump_pair.sv:32.24"}},
        "lof_q":{"bits":[11,12,13],"attributes":{"src":"../rtl/pump_pair.sv:36.17"}},
        "next":{"bits":[14,15],"attributes":{"src":"../rtl/pump_pair.sv:37.17"}},
        "$auto$w":{"bits":[99],"hide_name":1,"attributes":{"src":"x.sv:1.1"}}}}}}"#;

    #[test]
    fn cell_sources_reads_declarations_flops_and_ports_and_skips_wires() {
        let got: Vec<(String, String, Option<u32>, Vec<u32>)> = cell_sources(FLAT)
            .into_iter()
            .map(|c| {
                (
                    c.cell,
                    c.kind,
                    c.declared.map(|l| l.line),
                    c.assigned.iter().map(|l| l.line).collect(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("clk".into(), "input".into(), Some(21), vec![]),
                ("lof_q".into(), "register".into(), Some(36), vec![52]),
                ("running".into(), "output".into(), Some(28), vec![]),
                ("start_cmd".into(), "input".into(), Some(23), vec![]),
                ("state_q".into(), "register".into(), Some(32), vec![52]),
            ],
            "a register is a net a flop drives, its always block is the flop's src (first of a merged pair); `next` is a wire and `$auto$w` is hidden — neither is listed"
        );
        assert!(cell_sources("not json").is_empty());
    }

    /// The primary's staging name becomes the file the user named; another file is left alone.
    #[test]
    fn the_staged_primary_is_named_after_the_users_file() {
        use crate::trace::{CellSource, SourceLoc};
        let loc = |f: &str, l: u32| SourceLoc {
            file: f.into(),
            line: l,
        };
        let mut sources = vec![
            CellSource {
                cell: "state_q".into(),
                kind: "register".into(),
                declared: Some(loc("work.sv", 32)),
                assigned: vec![loc("work.sv", 52)],
            },
            CellSource {
                cell: "u_sva.seen".into(),
                kind: "register".into(),
                declared: Some(loc("pump_pair_sva.sv", 9)),
                assigned: vec![],
            },
        ];
        name_staged_primary(&mut sources, "rtl/draft1/pump_pair.sv");
        assert_eq!(
            sources[0].declared.as_ref().unwrap().to_string(),
            "pump_pair.sv:32"
        );
        assert_eq!(sources[0].assigned[0].to_string(), "pump_pair.sv:52");
        assert_eq!(
            sources[1].declared.as_ref().unwrap().to_string(),
            "pump_pair_sva.sv:9"
        );
    }
}

/// N0.2 — the lift cache at the driver: the manifest renders the plan the run executes, and
/// (in the image) a second lift of the same design is a hit with byte-identical artifacts.
#[cfg(test)]
mod lift_cache_tests {
    use super::*;

    fn yosys_id() -> ToolIdentity {
        ToolIdentity {
            path: "yosys".into(),
            identity: "Yosys 0.68 (test)".into(),
        }
    }

    /// mununu#956: a file `include`d by absolute path sits outside every keyed include dir; an
    /// edit to it must move the key, or a hit serves the model of the old file.
    #[test]
    fn an_edit_to_an_absolutely_included_file_moves_the_lift_cache_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let defs = dir.path().join("defs.svh");
        std::fs::write(&defs, "`define W 4\n").expect("write");
        let src = format!(
            "`include \"{}\"\nmodule m(input [`W-1:0] d, output [`W-1:0] q); assign q = d; endmodule\n",
            defs.display()
        );
        let yopts = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        let key = || {
            LiftCacheKey::new(&lift_manifest(&src, &yopts, yosys_id()).expect("manifest"))
                .expect("key")
                .index()
                .to_string()
        };
        let before = key();
        assert_eq!(key(), before, "deterministic while nothing moved");
        std::fs::write(&defs, "`define W 8\n").expect("write");
        assert_ne!(key(), before, "the absolutely-included file is keyed");
    }

    /// mununu#956: an `include` whose argument is a macro names a file the key cannot find —
    /// the lift bypasses the cache (the manifest is refused) rather than key without it.
    #[test]
    fn an_include_the_key_cannot_resolve_bypasses_the_lift_cache() {
        let yopts = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        for src in [
            "`define F \"defs.svh\"\n`include `F\nmodule m; endmodule\n",
            "`include \"../defs.svh\"\nmodule m; endmodule\n",
        ] {
            let err = lift_manifest(src, &yopts, yosys_id()).expect_err("bypass");
            assert!(err.contains("include"), "{err}");
        }
        // A mention after `//` is not a directive.
        let ok = "// see `include F for the defines\nmodule m; endmodule\n";
        assert!(lift_manifest(ok, &yopts, yosys_id()).is_ok());
    }

    /// mununu#957: yosys exits 0 but writes neither JSON snapshot — the lift is an error naming
    /// the file, not a model with the multi-clock refusal and the black-box scan switched off.
    /// Runs on every OS (the OS matrix's same-tests rule): the fake yosys is a `/bin/sh` script on
    /// Unix and a `.bat` + PowerShell pair on Windows.
    #[test]
    fn a_lift_whose_json_snapshots_are_missing_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = fake_yosys_writing_only_btor(dir.path());
        let _env = crate::adapter::env_var::override_for_test(
            "MUNUNU_YOSYS_PATH",
            fake.to_string_lossy().into_owned(),
        );
        let yopts = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        let Err(err) =
            run_sv_flatten_btor2_with("module m; endmodule\n", &yopts, None, MergeOptIn::Offered)
        else {
            panic!("a lift with no snapshots is refused");
        };
        assert!(err.message.contains("snapshot"), "{}", err.message);
    }

    /// A fake yosys that writes `design.btor` — the path after the last `write_btor` in its `-p`
    /// script — and nothing else.
    #[cfg(unix)]
    fn fake_yosys_writing_only_btor(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let fake = dir.join("yosys");
        std::fs::write(
            &fake,
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = -p ]; then shift; out=\"${1##*write_btor }\"; fi\n  shift\ndone\nprintf '1 sort bitvec 1\\n' > \"$out\"\n",
        )
        .expect("write fake yosys");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // The fake has no probe of its own: run with `-V` it finds no script, fails to write
        // its output and exits; only whether the kernel ran it matters here.
        crate::adapter::stand_in_script::wait_out_a_busy_script(&fake, "-V");
        fake
    }

    #[cfg(windows)]
    fn fake_yosys_writing_only_btor(dir: &std::path::Path) -> std::path::PathBuf {
        let ps = dir.join("yosys.ps1");
        std::fs::write(
            &ps,
            "$m = [regex]::Matches(($args -join ' '), 'write_btor\\s+\"?([^\";\\s]+)')\r\n\
             $out = $m[$m.Count - 1].Groups[1].Value\r\n\
             Set-Content -NoNewline -Path $out -Value \"1 sort bitvec 1`n\"\r\n",
        )
        .expect("write fake yosys");
        let bat = dir.join("yosys.bat");
        std::fs::write(
            &bat,
            format!(
                "@powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps.display()
            ),
        )
        .expect("write fake yosys launcher");
        bat
    }

    /// Without a tool on the host: the manifest of a lift carries the staged primary as
    /// `work.sv`, the exact `read_slang` script against the placeholder directory, and moves
    /// with the top, a parameter, an additional source — and not with
    /// `merge_clock_domains`, which the hit re-applies instead of keying on.
    #[test]
    fn the_manifest_renders_the_plan_the_run_executes() {
        let src =
            "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; endmodule\n";
        let base = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        let m = lift_manifest(src, &base, yosys_id()).expect("manifest");
        assert_eq!(m.format, LIFT_CACHE_FORMAT);
        // mununu#1326 — the techmap the x reading names is staged beside the source and keyed
        // with it: a change to it re-lifts every design.
        assert_eq!(
            m.staged,
            vec![
                ("work.sv".to_string(), src.to_string()),
                (
                    STAGED_SHIFTX_TECHMAP.to_string(),
                    SHIFTX_X_TECHMAP.to_string()
                ),
            ]
        );
        assert_eq!(m.attempt.frontend, "slang");
        // mununu#1138 — yosys runs inside the staging directory and the script names the
        // staged files relative to it, so the placeholder directory is not in the script.
        assert!(m.attempt.cwd_in_staging_dir);
        assert!(m.attempt.plugin.is_none() && m.attempt.sv2v.is_none());
        assert!(
            m.attempt.script.contains(
                "read_slang --ignore-assertions --ignore-timing --empty-blackboxes --top m \
                 -I. work.sv"
            ),
            "{}",
            m.attempt.script
        );
        assert!(
            !m.attempt.script.contains("/mununu-lift-cache/staging"),
            "{}",
            m.attempt.script
        );
        assert!(m.attempt.script.contains("hierarchy -top m"));
        assert!(m.include_files.is_empty());
        let key = |y: &YosysOptions, s: &str| {
            LiftCacheKey::new(&lift_manifest(s, y, yosys_id()).expect("manifest"))
                .expect("key")
                .index()
                .to_string()
        };
        let k0 = key(&base, src);
        assert_eq!(key(&base, src), k0, "deterministic");
        let mut top = base.clone();
        top.top = Some("other".into());
        assert_ne!(key(&top, src), k0, "the top is in the script");
        let mut param = base.clone();
        param.params.push(("W".into(), "8".into()));
        assert_ne!(key(&param, src), k0, "a parameter is in the script");
        let mut extra = base.clone();
        extra
            .additional_sources
            .push(("peer.sv".into(), "module p; endmodule\n".into()));
        let m2 = lift_manifest(src, &extra, yosys_id()).expect("manifest");
        assert_eq!(m2.staged.len(), 3, "the sources, then the techmap");
        assert_eq!(m2.staged[1].0, "peer.sv");
        assert_eq!(m2.staged[2].0, STAGED_SHIFTX_TECHMAP);
        assert_ne!(key(&extra, src), k0);
        let mut merged = base.clone();
        merged.merge_clock_domains = true;
        assert_eq!(
            key(&merged, src),
            k0,
            "the refusal is re-applied on a hit, not keyed"
        );
        assert_ne!(
            key(&base, "module m; endmodule\n"),
            k0,
            "the source is keyed"
        );
        // The port net-type strip is applied before keying, as before staging.
        let stripped = key(&base, "module m(input tri0 a); endmodule\n");
        assert_eq!(stripped, key(&base, "module m(input a); endmodule\n"));
    }

    /// An include directory's files are in the manifest: adding one is a miss.
    #[test]
    fn an_include_dir_file_is_keyed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("defs.svh"), "`define W 4\n").expect("write");
        let src = "`include \"defs.svh\"\nmodule m; endmodule\n";
        let y = YosysOptions {
            extra_include_dirs: vec![dir.path().to_path_buf()],
            ..Default::default()
        };
        let m = lift_manifest(src, &y, yosys_id()).expect("manifest");
        assert_eq!(m.include_files.len(), 1);
        assert!(m.include_files[0].0.ends_with("defs.svh"));
        let k0 = LiftCacheKey::new(&m).expect("key").index().to_string();
        std::fs::write(dir.path().join("defs.svh"), "`define W 8\n").expect("write");
        let m = lift_manifest(src, &y, yosys_id()).expect("manifest");
        assert_ne!(LiftCacheKey::new(&m).expect("key").index(), k0);
    }

    /// In the image: the first lift of a design is a miss, the second a hit with the same
    /// artifacts, a changed source a miss again, and `None` is off. Run with
    /// `cargo test -p mununu-core --lib e2e_lift_cache -- --ignored`.
    #[test]
    #[ignore = "requires yosys (the mununu-sva image)"]
    fn e2e_lift_cache_second_lift_is_a_hit_with_identical_artifacts() {
        let _unobserved =
            TOOL_RUN_OBSERVERS.map(|(name, _)| crate::adapter::env_var::unset_for_test(name));
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = LiftCache::at(dir.path().join("lift-cache"));
        let src =
            "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; endmodule\n";
        let yopts = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        let first = run_sv_flatten_btor2_with(src, &yopts, Some(&cache), MergeOptIn::Offered)
            .expect("lifts");
        assert_eq!(first.cache, LiftCacheOutcome::Miss);
        let second = run_sv_flatten_btor2_with(src, &yopts, Some(&cache), MergeOptIn::Offered)
            .expect("lifts");
        assert_eq!(second.cache, LiftCacheOutcome::Hit);
        assert_eq!(second.btor2, first.btor2);
        assert_eq!(second.hier_json, first.hier_json);
        assert_eq!(second.flat_netlist_json, first.flat_netlist_json);
        assert_eq!(second.clock_domains, first.clock_domains);
        assert_eq!(second.frontend_used, first.frontend_used);
        assert_eq!(second.staged_primary, first.staged_primary);
        // sv-elab writes no per-run path into the BTOR2 (`read_verilog`'s `src` comments carried
        // the staging directory, which is why this compared modulo it until 2026-11-04), so an
        // uncached lift and a hit are byte-identical; what tells them apart is `cache`.
        let changed = src.replace("q <= d", "q <= ~d");
        let third = run_sv_flatten_btor2_with(&changed, &yopts, Some(&cache), MergeOptIn::Offered)
            .expect("lifts");
        assert_eq!(third.cache, LiftCacheOutcome::Miss);
        assert_ne!(third.btor2, first.btor2);
        let off = run_sv_flatten_btor2_with(src, &yopts, None, MergeOptIn::Offered).expect("lifts");
        assert_eq!(off.cache, LiftCacheOutcome::Off);
        assert_eq!(off.btor2, first.btor2);
        // An unusable cache directory is a bypass, never a failure.
        std::fs::write(dir.path().join("file"), b"").expect("write");
        let blocked = LiftCache::at(dir.path().join("file"));
        let bypassed = run_sv_flatten_btor2_with(src, &yopts, Some(&blocked), MergeOptIn::Offered)
            .expect("lifts");
        assert!(
            matches!(bypassed.cache, LiftCacheOutcome::Miss),
            "a store failure is logged, the lift is a miss: {:?}",
            bypassed.cache
        );
    }

    /// mununu#1232 — every variable that shows a tool run takes the lift off the cache, with a
    /// reason that names it; with none in force the decision is the key's, and with the cache
    /// off none of them matters. No tool runs here: the bypass is decided before the key.
    #[test]
    fn x1232_every_variable_that_shows_a_tool_run_bypasses_the_lift_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = LiftCache::at(dir.path().join("lift-cache"));
        let yopts = YosysOptions::default();
        let _unobserved =
            TOOL_RUN_OBSERVERS.map(|(name, _)| crate::adapter::env_var::unset_for_test(name));
        assert_eq!(observed_tool_run(), None);
        for (name, _) in TOOL_RUN_OBSERVERS {
            let _set = crate::adapter::env_var::override_for_test(name, "1");
            let reason = lift_cache_use(Some(&cache), "", &yopts)
                .expect_err("a lift under an observer bypasses the cache");
            assert!(reason.contains(name), "{name}: {reason}");
            assert!(
                matches!(lift_cache_use(None, "", &yopts), Ok(None)),
                "{name}: with the cache off there is nothing to bypass"
            );
        }
        // The keep flag is a boolean: `0` keeps nothing, so it bypasses nothing.
        let _zero = crate::adapter::env_var::override_for_test("MUNUNU_KEEP_YOSYS_TMP", "0");
        assert_eq!(observed_tool_run(), None);
    }

    /// mununu#1232, in the image — on a warm cache, a lift under each observer runs the tools
    /// (the kept staging directory is there), reports the bypass, gives the model the stored
    /// lift gave, and leaves the entry as it was: the next plain lift is a hit.
    #[test]
    #[ignore = "requires yosys (the mununu-sva image)"]
    fn e2e_x1232_a_lift_that_shows_its_tool_run_runs_the_tools_on_a_warm_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = LiftCache::at(dir.path().join("lift-cache"));
        let root = dir.path().join("staging");
        std::fs::create_dir_all(&root).expect("the staging root");
        let _root = crate::adapter::env_var::override_for_test("MUNUNU_LIFT_STAGING_ROOT", &root);
        let _unobserved =
            TOOL_RUN_OBSERVERS.map(|(name, _)| crate::adapter::env_var::unset_for_test(name));
        let src =
            "module m(input clk, input d, output reg q); always @(posedge clk) q <= d; endmodule\n";
        let yopts = YosysOptions {
            top: Some("m".into()),
            ..Default::default()
        };
        let lift = || {
            run_sv_flatten_btor2_with(src, &yopts, Some(&cache), MergeOptIn::Offered)
                .expect("lifts")
        };
        let kept = || {
            std::fs::read_dir(&root)
                .expect("the root is readable")
                .count()
        };
        let stored = lift();
        assert_eq!(stored.cache, LiftCacheOutcome::Miss);
        assert_eq!(kept(), 0, "a plain lift keeps no staging directory");
        for (name, _) in TOOL_RUN_OBSERVERS {
            let _set = crate::adapter::env_var::override_for_test(name, "1");
            let observed = lift();
            assert!(
                matches!(observed.cache, LiftCacheOutcome::Bypassed(_)),
                "{name}: {:?}",
                observed.cache
            );
            assert_eq!(observed.btor2, stored.btor2, "{name}");
        }
        assert_eq!(
            kept(),
            1,
            "the lift under MUNUNU_KEEP_YOSYS_TMP ran the tools and kept its directory"
        );
        assert_eq!(lift().cache, LiftCacheOutcome::Hit);
    }
}

/// mununu#1324 — the clock-domain scan on the netlists the lift's own script wrote (captured
/// 2026-12-12 in `mununu-sva` 2026-12-10 with `MUNUNU_KEEP_YOSYS_TMP`, `clocks.json` after
/// `flatten` + `opt_clean`; `src` attributes dropped) for every shape of what can lie between a
/// flop's clock pin and the net it is written on.
#[cfg(test)]
pub(crate) mod x1324_tests {
    use super::*;

    pub(crate) const X1324_BBOX_INV_CLOCKS: &str = r#"{"modules":{"bbox_inv":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}},"u":{"hide_name":0,"type":"clkbuf","parameters":{},"attributes":{"hdlname":"u"},"connections":{"a":[6],"y":[7]}}},"netnames":{"cb":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"cb","keep":"00000000000000000000000000000001"}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_BBOX_INV_HIER: &str = r#"{"modules":{"bbox_inv":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$1":{"hide_name":1,"type":"$buf","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[6],"Y":[7]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[4],"Q":[5]}},"u":{"hide_name":0,"type":"clkbuf","parameters":{},"attributes":{"hdlname":"u"},"port_directions":{"a":"input","y":"output"},"connections":{"a":[7],"y":[8]}}},"netnames":{"$0y":{"hide_name":1,"bits":[6],"attributes":{}},"cb":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"cb"}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk"}},"clk_n":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"clk_n"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0"}}}},"clkbuf":{"attributes":{"mununu_missing_module":"1","blackbox":"00000000000000000000000000000001"},"ports":{"a":{"direction":"input","bits":[2]},"y":{"direction":"output","bits":[3]}},"cells":{},"netnames":{"a":{"hide_name":0,"bits":[2],"attributes":{}},"y":{"hide_name":0,"bits":[3],"attributes":{}}}}}}"#;
    pub(crate) const X1324_BUF_COPY_CLOCKS: &str = r#"{"modules":{"buf_copy":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk2":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk2","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_DOUBLE_INV_CLOCKS: &str = r#"{"modules":{"double_inv":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$2":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[6],"Y":[7]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"clk_nn":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"clk_nn","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_ICG_LATCH_CLOCKS: &str = r#"{"modules":{"icg_latch":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$5":{"hide_name":1,"type":"$dlatch","parameters":{"EN_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"D":"input","EN":"input","Q":"output"},"connections":{"D":[7],"EN":[2],"Q":[8]}},"$6":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[8],"Y":[9]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[9],"D":[5],"Q":[6]}},"$procmux$3":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":[3],"B":["x"],"S":[2],"Y":[7]}}},"netnames":{"$4":{"hide_name":1,"bits":[7],"attributes":{}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"en":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en","keep":"00000000000000000000000000000001"}},"en_l":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"en_l","keep":"00000000000000000000000000000001"}},"gclk":{"hide_name":0,"bits":[9],"attributes":{"hdlname":"gclk","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_INV_DERIVED_CLOCKS: &str = r#"{"modules":{"inv_derived":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[3],"Y":[7]}},"$2":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[7],"Y":[8]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[5],"Q":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"en":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en","keep":"00000000000000000000000000000001"}},"g":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"g","keep":"00000000000000000000000000000001"}},"gn":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"gn","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_INV_EDGE_CLOCKS: &str = r#"{"modules":{"inv_edge":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_MIXED_EDGES_CLOCKS: &str = r#"{"modules":{"mixed_edges":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q1":{"direction":"output","bits":[4]},"q2":{"direction":"output","bits":[5]},"q3":{"direction":"output","bits":[6]},"q4":{"direction":"output","bits":[7]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[8]}},"$driver$q1":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$q2":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$q3":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[4],"Q":[6]}},"$driver$q4":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[4],"Q":[7]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q1":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q1","init":"0","keep":"00000000000000000000000000000001"}},"q2":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q2","init":"0","keep":"00000000000000000000000000000001"}},"q3":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"q3","init":"0","keep":"00000000000000000000000000000001"}},"q4":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"q4","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_MUX_CLK_CLOCKS: &str = r#"{"modules":{"mux_clk":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk_a":{"direction":"input","bits":[2]},"clk_b":{"direction":"input","bits":[3]},"sel":{"direction":"input","bits":[4]},"d":{"direction":"input","bits":[5]},"q":{"direction":"output","bits":[6]},"r":{"direction":"output","bits":[7]}},"cells":{"$0":{"hide_name":1,"type":"$mux","parameters":{"WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","S":"input","Y":"output"},"connections":{"A":[3],"B":[2],"S":[4],"Y":[8]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[5],"Q":[6]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[6],"Q":[7]}}},"netnames":{"clk_a":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk_a","keep":"00000000000000000000000000000001"}},"clk_b":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"clk_b","keep":"00000000000000000000000000000001"}},"cm":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"cm","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}},"sel":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"sel","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_NEG_GATE_CLOCKS: &str = r#"{"modules":{"neg_gate":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[3],"Y":[7]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[5],"Q":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"en":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en","keep":"00000000000000000000000000000001"}},"g":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"g","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_INV_ENABLE_CLOCKS: &str = r#"{"creator":"Yosys 0.71+230 (git sha1 f144d5186, Release, Clang /usr/bin/clang++ 21.1.8)","modules":{"inv_enable":{"attributes":{"top":"00000000000000000000000000000001","src":"work.sv:1.8"},"ports":{"clk":{"direction":"input","bits":[2]},"en_n":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.18-2.23"},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[3],"Y":[7]}},"$1":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.12-2.23"},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[7],"Y":[8]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:4.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:5.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[5],"Q":[6]}}},"netnames":{"$0y":{"hide_name":1,"bits":[7],"attributes":{}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001","src":"work.sv:1.25"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001","src":"work.sv:1.48"}},"en_n":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en_n","keep":"00000000000000000000000000000001","src":"work.sv:1.36"}},"g":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"g","keep":"00000000000000000000000000000001","src":"work.sv:2.8"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.62"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.76"}}}}}}"#;
    pub(crate) const X1324_PRE_INV_GATE_CLOCKS: &str = r#"{"creator":"Yosys 0.71+230 (git sha1 f144d5186, Release, Clang /usr/bin/clang++ 21.1.8)","modules":{"pre_inv_gate":{"attributes":{"top":"00000000000000000000000000000001","src":"work.sv:1.8"},"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.12-2.16"},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[7]}},"$1":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.12-2.21"},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[7],"B":[3],"Y":[8]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:4.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:5.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[5],"Q":[6]}}},"netnames":{"$0y":{"hide_name":1,"bits":[7],"attributes":{}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001","src":"work.sv:1.27"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001","src":"work.sv:1.48"}},"en":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en","keep":"00000000000000000000000000000001","src":"work.sv:1.38"}},"g":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"g","keep":"00000000000000000000000000000001","src":"work.sv:2.8"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.62"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.76"}}}}}}"#;
    pub(crate) const X1324_PRE_INV_NEG_Q_CLOCKS: &str = r#"{"creator":"Yosys 0.71+230 (git sha1 f144d5186, Release, Clang /usr/bin/clang++ 21.1.8)","modules":{"pre_inv_neg_q":{"attributes":{"top":"00000000000000000000000000000001","src":"work.sv:1.8"},"ports":{"clk":{"direction":"input","bits":[2]},"en":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.12-2.16"},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[7]}},"$1":{"hide_name":1,"type":"$and","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:2.12-2.21"},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[7],"B":[3],"Y":[8]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:4.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{"src":"work.sv:5.3"},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[5],"Q":[6]}}},"netnames":{"$0y":{"hide_name":1,"bits":[7],"attributes":{}},"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001","src":"work.sv:1.28"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001","src":"work.sv:1.49"}},"en":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"en","keep":"00000000000000000000000000000001","src":"work.sv:1.39"}},"g":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"g","keep":"00000000000000000000000000000001","src":"work.sv:2.8"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.63"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001","src":"work.sv:1.77"}}}}}}"#;
    pub(crate) const X1324_NEG_ON_INV_CLOCKS: &str = r#"{"modules":{"neg_on_inv":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000000","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_PORT_INV_CLOCKS: &str = r#"{"modules":{"port_inv":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$u.q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"clk_n":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"clk_n","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","keep":"00000000000000000000000000000001"}},"u.c":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"u c","keep":"00000000000000000000000000000001"}},"u.d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"u d","keep":"00000000000000000000000000000001"}},"u.q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"u q","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_TRUE_CROSSING_CLOCKS: &str = r#"{"modules":{"true_crossing":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk_a":{"direction":"input","bits":[2]},"clk_b":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"qa":{"direction":"output","bits":[5]},"qb":{"direction":"output","bits":[6]},"qn":{"direction":"output","bits":[7]}},"cells":{"$0":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[8]}},"$driver$qa":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$qb":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[3],"D":[5],"Q":[6]}},"$driver$qn":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[8],"D":[5],"Q":[7]}}},"netnames":{"clk_a":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk_a","keep":"00000000000000000000000000000001"}},"clk_an":{"hide_name":0,"bits":[8],"attributes":{"hdlname":"clk_an","keep":"00000000000000000000000000000001"}},"clk_b":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"clk_b","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"qa":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"qa","init":"0","keep":"00000000000000000000000000000001"}},"qb":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"qb","init":"0","keep":"00000000000000000000000000000001"}},"qn":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"qn","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_XOR_CONST_CLOCKS: &str = r#"{"modules":{"xor_const":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"d":{"direction":"input","bits":[3]},"q":{"direction":"output","bits":[4]},"r":{"direction":"output","bits":[5]}},"cells":{"$auto$opt_expr.cc:631:replace_const_cells$1":{"hide_name":1,"type":"$not","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","Y":"output"},"connections":{"A":[2],"Y":[6]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[3],"Q":[4]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[6],"D":[4],"Q":[5]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"cx":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"cx","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;
    pub(crate) const X1324_XOR_SIG_CLOCKS: &str = r#"{"modules":{"xor_sig":{"attributes":{"top":"00000000000000000000000000000001"},"ports":{"clk":{"direction":"input","bits":[2]},"pol":{"direction":"input","bits":[3]},"d":{"direction":"input","bits":[4]},"q":{"direction":"output","bits":[5]},"r":{"direction":"output","bits":[6]}},"cells":{"$0":{"hide_name":1,"type":"$xor","parameters":{"A_SIGNED":"00000000000000000000000000000000","A_WIDTH":"00000000000000000000000000000001","B_SIGNED":"00000000000000000000000000000000","B_WIDTH":"00000000000000000000000000000001","Y_WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"A":"input","B":"input","Y":"output"},"connections":{"A":[2],"B":[3],"Y":[7]}},"$driver$q":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[2],"D":[4],"Q":[5]}},"$driver$r":{"hide_name":1,"type":"$dff","parameters":{"CLK_POLARITY":"00000000000000000000000000000001","WIDTH":"00000000000000000000000000000001"},"attributes":{},"port_directions":{"CLK":"input","D":"input","Q":"output"},"connections":{"CLK":[7],"D":[5],"Q":[6]}}},"netnames":{"clk":{"hide_name":0,"bits":[2],"attributes":{"hdlname":"clk","keep":"00000000000000000000000000000001"}},"cx":{"hide_name":0,"bits":[7],"attributes":{"hdlname":"cx","keep":"00000000000000000000000000000001"}},"d":{"hide_name":0,"bits":[4],"attributes":{"hdlname":"d","keep":"00000000000000000000000000000001"}},"pol":{"hide_name":0,"bits":[3],"attributes":{"hdlname":"pol","keep":"00000000000000000000000000000001"}},"q":{"hide_name":0,"bits":[5],"attributes":{"hdlname":"q","init":"0","keep":"00000000000000000000000000000001"}},"r":{"hide_name":0,"bits":[6],"attributes":{"hdlname":"r","init":"0","keep":"00000000000000000000000000000001"}}}}}}"#;

    /// (case, flat netlist, hierarchy snapshot or none).
    fn captures() -> Vec<(&'static str, &'static str, &'static str)> {
        vec![
            ("bbox_inv", X1324_BBOX_INV_CLOCKS, X1324_BBOX_INV_HIER),
            ("buf_copy", X1324_BUF_COPY_CLOCKS, ""),
            ("double_inv", X1324_DOUBLE_INV_CLOCKS, ""),
            ("icg_latch", X1324_ICG_LATCH_CLOCKS, ""),
            ("inv_derived", X1324_INV_DERIVED_CLOCKS, ""),
            ("inv_edge", X1324_INV_EDGE_CLOCKS, ""),
            ("inv_enable", X1324_INV_ENABLE_CLOCKS, ""),
            ("mixed_edges", X1324_MIXED_EDGES_CLOCKS, ""),
            ("mux_clk", X1324_MUX_CLK_CLOCKS, ""),
            ("neg_gate", X1324_NEG_GATE_CLOCKS, ""),
            ("neg_on_inv", X1324_NEG_ON_INV_CLOCKS, ""),
            ("port_inv", X1324_PORT_INV_CLOCKS, ""),
            ("pre_inv_gate", X1324_PRE_INV_GATE_CLOCKS, ""),
            ("pre_inv_neg_q", X1324_PRE_INV_NEG_Q_CLOCKS, ""),
            ("true_crossing", X1324_TRUE_CROSSING_CLOCKS, ""),
            ("xor_const", X1324_XOR_CONST_CLOCKS, ""),
            ("xor_sig", X1324_XOR_SIG_CLOCKS, ""),
        ]
    }

    fn scan(flat: &str, hier: &str) -> Vec<ClockDomain> {
        clock_domains_with_hierarchy(flat, hier).expect("a netlist")
    }

    /// Every capture with the domains the scan gives it:
    /// `(net, posedge, cells, root, through, passes)`. A copy of an input through inverters and
    /// buffers is keyed on the input and the edge of it; a copy through anything else keeps its
    /// own net and root; a gate names the edge of each listed clock its cells fire on while it
    /// passes that clock.
    type Domain = (
        &'static str,
        bool,
        usize,
        ClockRoot,
        Vec<&'static str>,
        Vec<&'static str>,
    );

    fn expected() -> Vec<(&'static str, Vec<Domain>)> {
        use ClockRoot::*;
        let and = || Derived("$and".into());
        vec![
            (
                "bbox_inv",
                vec![
                    ("cb", true, 1, BlackBox("clkbuf".into()), vec![], vec![]),
                    ("clk", true, 1, Input, vec![], vec![]),
                ],
            ),
            ("buf_copy", vec![("clk", true, 2, Input, vec![], vec![])]),
            (
                "double_inv",
                vec![("clk", true, 2, Input, vec!["posedge clk_nn"], vec![])],
            ),
            // `gclk = clk & en_l`, `en_l` a latch output: the gate passes `clk` onto its rising
            // edge; the latch output is no listed clock, nothing is said of it.
            (
                "icg_latch",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    ("gclk", true, 1, and(), vec![], vec!["posedge clk"]),
                ],
            ),
            // `posedge gn`, `gn = ~(clk & en)`: the gate's falling edge, which is `clk`'s.
            (
                "inv_derived",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    (
                        "g",
                        false,
                        1,
                        and(),
                        vec!["posedge gn"],
                        vec!["negedge clk"],
                    ),
                ],
            ),
            (
                "inv_edge",
                vec![
                    ("clk", false, 1, Input, vec!["posedge clk_n"], vec![]),
                    ("clk", true, 1, Input, vec![], vec![]),
                ],
            ),
            // `g = clk & ~en_n`: the inverter is on the enable, the clock passes uninverted.
            (
                "inv_enable",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    ("g", true, 1, and(), vec![], vec!["posedge clk"]),
                ],
            ),
            (
                "mixed_edges",
                vec![
                    ("clk", false, 2, Input, vec!["posedge clk_n"], vec![]),
                    ("clk", true, 2, Input, vec!["negedge clk_n"], vec![]),
                ],
            ),
            (
                "mux_clk",
                vec![
                    ("clk_a", true, 1, Input, vec![], vec![]),
                    ("cm", true, 1, Derived("$mux".into()), vec![], vec![]),
                ],
            ),
            // `negedge g`, `g = clk & en`: the gate's falling edge is `clk`'s.
            (
                "neg_gate",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    ("g", false, 1, and(), vec![], vec!["negedge clk"]),
                ],
            ),
            (
                "neg_on_inv",
                vec![("clk", true, 2, Input, vec!["negedge clk_n"], vec![])],
            ),
            (
                "port_inv",
                vec![
                    ("clk", false, 1, Input, vec!["posedge clk_n"], vec![]),
                    ("clk", true, 1, Input, vec![], vec![]),
                ],
            ),
            // `posedge g`, `g = ~clk & en`: the gate's rising edge is `clk`'s falling one.
            (
                "pre_inv_gate",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    ("g", true, 1, and(), vec![], vec!["negedge clk"]),
                ],
            ),
            // The same gate beside a `negedge clk` cell: the same edge.
            (
                "pre_inv_neg_q",
                vec![
                    ("clk", false, 1, Input, vec![], vec![]),
                    ("g", true, 1, and(), vec![], vec!["negedge clk"]),
                ],
            ),
            (
                "true_crossing",
                vec![
                    ("clk_a", false, 1, Input, vec!["posedge clk_an"], vec![]),
                    ("clk_a", true, 1, Input, vec![], vec![]),
                    ("clk_b", true, 1, Input, vec![], vec![]),
                ],
            ),
            (
                "xor_const",
                vec![
                    ("clk", false, 1, Input, vec!["posedge cx"], vec![]),
                    ("clk", true, 1, Input, vec![], vec![]),
                ],
            ),
            (
                "xor_sig",
                vec![
                    ("clk", true, 1, Input, vec![], vec![]),
                    ("cx", true, 1, Derived("$xor".into()), vec![], vec![]),
                ],
            ),
        ]
    }

    /// mununu#1324 — what lies between a flop's clock pin and the net it is written on, one
    /// capture per shape: the input itself; a buffered copy (folded by `opt_clean`); one
    /// inverter (`posedge clk_n` = `negedge clk`, directly, through a module port after
    /// `flatten`, and as `clk ^ 1'b1`, which yosys folds into `$not`); two inverters (the same
    /// edge: one domain); a `negedge` flop on the inverted copy (the same edge as `posedge
    /// clk`: one domain); both polarities across four flops (two domains, each with its copy);
    /// a `$xor` with a signal (parity unknown: `derived`, its own net); a `$mux` of two clocks
    /// and a latch-based clock gate (`derived`, on the rising edge of the driver's output); an
    /// inverted gated clock and a `negedge` cell on a gate's output (`derived`, keyed on the
    /// driver's output and its FALLING edge — the inverter is read the same way as for an
    /// input); a gate with the inverter before it (`~clk & en`), beside a `posedge` and beside
    /// a `negedge` cell of `clk`, and a gate with the inverter on its enable (`clk & ~en_n`):
    /// each names the edge of `clk` its cells fire on while the gate passes; a black-box
    /// boundary (`rooted at black box`). The reproducer of the issue is the `inv_edge` row: on
    /// `main` its second domain was `clk_n (posedge, 1 cell)`, an independent input clock.
    #[test]
    fn x1324_a_copy_of_an_input_through_inverters_is_keyed_on_the_input_and_its_edge() {
        let captures = captures();
        let expected = expected();
        assert_eq!(
            captures.iter().map(|c| c.0).collect::<Vec<_>>(),
            expected.iter().map(|e| e.0).collect::<Vec<_>>(),
            "one expectation per capture"
        );
        for ((name, flat, hier), (_, want)) in captures.into_iter().zip(expected) {
            type Got = (String, bool, usize, ClockRoot, Vec<String>, Vec<String>);
            let got: Vec<Got> = scan(flat, hier)
                .into_iter()
                .map(|d| (d.net, d.posedge, d.cells, d.root, d.through, d.passes))
                .collect();
            let want: Vec<Got> = want
                .into_iter()
                .map(|(n, p, c, r, t, g)| {
                    (
                        n.to_string(),
                        p,
                        c,
                        r,
                        t.into_iter().map(String::from).collect(),
                        g.into_iter().map(String::from).collect(),
                    )
                })
                .collect();
            assert_eq!(got, want, "{name}");
        }
    }

    /// mununu#1324 — the parity of a clock copy is a proof obligation: it is established only
    /// along a chain of inverters and buffers, every pass-through cell is one or the other, and
    /// a domain behind any other cell is never keyed onto an input's edge: behind a `$`-cell it
    /// is keyed on that cell's output and the edge of it (`derived`, the parity of the chain
    /// between them folded the same way); behind a black box or a cut it keeps its own net and
    /// root with nothing in `through`.
    #[test]
    fn x1324_parity_is_established_only_along_inverters_and_buffers() {
        const BUFFERS: &[&str] = &["$buf", "$pos", "$_BUF_"];
        for ty in CLOCK_PASS_THROUGH {
            assert!(
                CLOCK_INVERTERS.contains(ty) != BUFFERS.contains(ty),
                "{ty}: an inverter or a buffer, not both and not neither"
            );
        }
        for ty in CLOCK_INVERTERS.iter().chain(BUFFERS) {
            assert!(CLOCK_PASS_THROUGH.contains(ty), "{ty} is a pass-through");
        }
        for (name, flat, hier) in captures() {
            for d in scan(flat, hier) {
                if !matches!(d.root, ClockRoot::Input | ClockRoot::Derived(_)) {
                    assert!(
                        d.through.is_empty(),
                        "{name}: {} is keyed on its own net",
                        d.net
                    );
                }
                // An edge on a listed clock is read off one `$and` / `$or` only.
                if !matches!(&d.root, ClockRoot::Derived(t) if CLOCK_GATES.contains(&t.as_str())) {
                    assert!(d.passes.is_empty(), "{name}: {} passes nothing", d.net);
                }
            }
        }
        // The walk itself: one inverter flips, two restore, a buffer keeps.
        let drivers = clock_drivers(
            &serde_json::json!({
                "ports": {"clk": {"direction": "input", "bits": [2]}},
                "cells": {
                    "n1": {"type": "$not", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [2], "Y": [3]}},
                    "n2": {"type": "$not", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [3], "Y": [4]}},
                    "b1": {"type": "$buf", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [4], "Y": [5]}},
                    "x1": {"type": "$xor", "port_directions": {"A": "input", "B": "input", "Y": "output"}, "connections": {"A": [2], "B": [6], "Y": [7]}}
                }
            }),
            &HashMap::new(),
        );
        let walk = |bit| {
            let w = drivers.root_of(bit);
            (w.root, w.end, w.inverted)
        };
        assert_eq!(walk(2), (ClockRoot::Input, 2, false));
        assert_eq!(walk(3), (ClockRoot::Input, 2, true));
        assert_eq!(walk(4), (ClockRoot::Input, 2, false));
        assert_eq!(walk(5), (ClockRoot::Input, 2, false));
        assert_eq!(walk(7), (ClockRoot::Derived("$xor".into()), 7, false));
        // Behind a `$`-cell the parity is the chain's between the cell and the pin: an
        // inverted copy of the `$xor` output ends at the `$xor`, inverted.
        let drivers = clock_drivers(
            &serde_json::json!({
                "ports": {"clk": {"direction": "input", "bits": [2]}},
                "cells": {
                    "x1": {"type": "$xor", "port_directions": {"A": "input", "B": "input", "Y": "output"}, "connections": {"A": [2], "B": [6], "Y": [7]}},
                    "n1": {"type": "$not", "port_directions": {"A": "input", "Y": "output"}, "connections": {"A": [7], "Y": [8]}}
                }
            }),
            &HashMap::new(),
        );
        let w = drivers.root_of(8);
        assert_eq!(
            (w.root, w.end, w.inverted),
            (ClockRoot::Derived("$xor".into()), 7, true)
        );
    }

    /// mununu#1324 / mununu#1256 — both edges of one input clock, written directly or through
    /// an inverted copy, where the lift does not compose the two edges (the module-by-module
    /// lift; the flattened one composes them first, `x1256_…`): refused without the flag in
    /// words that offer no flag (a mununu limitation); under the flag the lift goes through
    /// with the caveat that neither verdict transfers. A copy on the same edge is one domain
    /// and lifts by default. Every other refused shape still offers the flag.
    #[test]
    fn x1324_both_edges_of_one_input_are_refused_without_offering_the_flag() {
        use crate::adapter::slang::verify_auto_text::{
            MergedClockShape, merged_clock_domains_note,
        };
        let refuse = |domains: &[ClockDomain]| {
            refuse_merged_clock_domains(domains, &YosysOptions::default(), MergeOptIn::Offered)
                .err()
                .map(|e| e.message)
        };
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        let both_edges = [
            "inv_edge",
            "port_inv",
            "xor_const",
            "mixed_edges",
            "true_crossing",
        ];
        let one_domain = ["buf_copy", "double_inv", "neg_on_inv"];
        for (name, flat, hier) in captures() {
            let domains = scan(flat, hier);
            let message = refuse(&domains);
            if both_edges.contains(&name) {
                let message = message.unwrap_or_else(|| panic!("{name}: refused by default"));
                let input = domains[0].net.clone();
                for needle in [
                    format!("both edges of `{input}`"),
                    "a mununu limitation".to_string(),
                    "no flag of this verb changes".to_string(),
                    "module by module".to_string(),
                ] {
                    assert!(message.contains(&needle), "{name}: {needle}: {message}");
                }
                assert!(
                    !message.contains("--merge-clock-domains"),
                    "{name}: {message}"
                );
                assert!(
                    refuse_merged_clock_domains(&domains, &merged, MergeOptIn::Offered).is_ok()
                );
                let described: Vec<String> = domains
                    .iter()
                    .map(|d| describe_clock_domains(std::slice::from_ref(d)))
                    .collect();
                assert_eq!(
                    MergedClockShape::of(&described),
                    MergedClockShape::NotARunOfTheDesign,
                    "{name}"
                );
                let note = merged_clock_domains_note(&described).expect("a merge");
                assert!(
                    note.summary.contains("neither verdict transfers"),
                    "{name}: {}",
                    note.summary
                );
                assert!(
                    note.detail.contains("both edges of one clock"),
                    "{name}: {}",
                    note.detail
                );
                // mununu#1256 — the caveat's remedy for the shape is to leave the flag out.
                assert!(
                    note.detail.contains("leave `--merge-clock-domains` out"),
                    "{name}: {}",
                    note.detail
                );
                // What the flattened lift does with the capture: the two edges alone are
                // composed, a third domain beside them is refused, and the opt-in keeps the
                // lockstep model.
                let decision = both_edges_lift(&domains, &YosysOptions::default(), flat);
                if domains.len() == 2 {
                    assert!(
                        matches!(&decision, BothEdgesLift::Compose { clock, .. } if *clock == input),
                        "{name}: {decision:?}"
                    );
                } else {
                    assert!(
                        matches!(&decision, BothEdgesLift::Refused(why) if why.contains("another clock domain")),
                        "{name}: {decision:?}"
                    );
                }
                assert_eq!(
                    both_edges_lift(&domains, &merged, flat),
                    BothEdgesLift::NotThisShape,
                    "{name}"
                );
            } else if one_domain.contains(&name) {
                assert_eq!(
                    both_edges_lift(&domains, &YosysOptions::default(), flat),
                    BothEdgesLift::NotThisShape,
                    "{name}"
                );
                assert_eq!(message, None, "{name}: one domain lifts by default");
                assert_eq!(domains.len(), 1, "{name}");
            } else {
                let message = message.unwrap_or_else(|| panic!("{name}: refused by default"));
                assert!(
                    message.contains("--merge-clock-domains"),
                    "{name}: the flag is offered: {message}"
                );
            }
        }
        // Written directly: `posedge clk` and `negedge clk`, no copy.
        let direct = vec![
            ClockDomain {
                net: "clk".into(),
                posedge: false,
                cells: 1,
                root: ClockRoot::Input,
                through: Vec::new(),
                passes: Vec::new(),
                names: Vec::new(),
            },
            ClockDomain {
                net: "clk".into(),
                posedge: true,
                cells: 1,
                root: ClockRoot::Input,
                through: Vec::new(),
                passes: Vec::new(),
                names: Vec::new(),
            },
        ];
        let message = refuse(&direct).expect("refused");
        assert!(
            message.contains("both edges of `clk`") && !message.contains("--merge-clock-domains"),
            "{message}"
        );
        assert!(both_edges_of_one_input(&direct).is_some());
        assert!(both_edges_of_one_input(&direct[1..]).is_none());
    }

    /// mununu#1256 — the flattened lift's decision over "what else the design holds" beside
    /// cells on both edges of one input clock: nothing — composed; storage the per-edge enable
    /// does not reach, by type — refused with the type named; a read-only memory with an
    /// unclocked read port — composed; another domain — refused (the captures of the test
    /// above); the opt-in — the lockstep model.
    #[test]
    fn x1256_the_both_edges_decision_covers_every_shape() {
        let on = |posedge: bool| ClockDomain {
            net: "clk".into(),
            posedge,
            cells: if posedge { 3 } else { 2 },
            root: ClockRoot::Input,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        };
        let domains = vec![on(false), on(true)];
        let netlist = |cells: &str| format!(r#"{{"modules":{{"top":{{"cells":{{{cells}}}}}}}}}"#);
        let flop = r#""q":{"type":"$dff","parameters":{"CLK_POLARITY":"1"}},"r":{"type":"$adffe","parameters":{"CLK_POLARITY":"0"}}"#;
        let decide =
            |cells: &str| both_edges_lift(&domains, &YosysOptions::default(), &netlist(cells));
        assert_eq!(
            decide(flop),
            BothEdgesLift::Compose {
                clock: "clk".into(),
                rising_cells: 3,
                falling_cells: 2
            }
        );
        let rom =
            r#""rom":{"type":"$mem_v2","parameters":{"WR_PORTS":"00000000","RD_CLK_ENABLE":"0"}}"#;
        assert!(matches!(
            decide(&format!("{flop},{rom}")),
            BothEdgesLift::Compose { .. }
        ));
        for (cell, named) in [
            (
                r#""m":{"type":"$mem_v2","parameters":{"WR_PORTS":"00000001","RD_CLK_ENABLE":"0"}}"#,
                "$mem_v2",
            ),
            (
                r#""m":{"type":"$mem_v2","parameters":{"WR_PORTS":"00000000","RD_CLK_ENABLE":"1"}}"#,
                "$mem_v2",
            ),
            (r#""w":{"type":"$memwr_v2","parameters":{}}"#, "$memwr_v2"),
            (
                r#""rd":{"type":"$memrd_v2","parameters":{"CLK_ENABLE":"1"}}"#,
                "$memrd_v2",
            ),
            (r#""l":{"type":"$dlatch","parameters":{}}"#, "$dlatch"),
            (r#""l":{"type":"$adlatch","parameters":{}}"#, "$adlatch"),
            (r#""s":{"type":"$sr","parameters":{}}"#, "$sr"),
        ] {
            match decide(&format!("{flop},{cell}")) {
                BothEdgesLift::Refused(why) => {
                    assert!(why.contains(&format!("`{named}`")), "{named}: {why}");
                    let message = both_edges_refusal(&domains, &why).message;
                    for needle in [
                        "both edges of `clk`",
                        "a mununu limitation",
                        "no flag of this verb",
                    ] {
                        assert!(message.contains(needle), "{named}: {message}");
                    }
                    assert!(!message.contains("--merge-clock-domains"), "{message}");
                }
                other => panic!("{named}: {other:?}"),
            }
        }
        // An unclocked read port alone is combinational.
        assert!(matches!(
            decide(&format!(
                r#"{flop},"rd":{{"type":"$memrd_v2","parameters":{{"CLK_ENABLE":"0"}}}}"#
            )),
            BothEdgesLift::Compose { .. }
        ));
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        assert_eq!(
            both_edges_lift(&domains, &merged, &netlist(flop)),
            BothEdgesLift::NotThisShape
        );
        assert_eq!(
            both_edges_lift(&domains[1..], &YosysOptions::default(), &netlist(flop)),
            BothEdgesLift::NotThisShape
        );
    }

    /// mununu#1487 — the decision of the per-clock lift over what varies: the number of clocks,
    /// their roots, one clock on both edges, the storage, the opt-in and the verb.
    #[test]
    fn x1487_the_per_clock_decision_covers_every_shape() {
        let on = |net: &str, posedge: bool, root: ClockRoot| ClockDomain {
            net: net.into(),
            posedge,
            cells: 1,
            root,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        };
        let input = |net: &str, posedge| on(net, posedge, ClockRoot::Input);
        let netlist = |cells: &str| format!(r#"{{"modules":{{"top":{{"cells":{{{cells}}}}}}}}}"#);
        let flops = netlist(
            r#""q":{"type":"$dff","parameters":{"CLK_POLARITY":"1"}},"r":{"type":"$adffe","parameters":{"CLK_POLARITY":"0"}}"#,
        );
        let plain = YosysOptions::default();
        let decide =
            |d: &[ClockDomain]| per_clock_lift(d, &plain, &flops, MergeOptIn::OfferedPerClock);
        let two = [input("clk_a", true), input("clk_b", false)];
        assert_eq!(decide(&two), PerClockLift::Tick);
        let three = [two[0].clone(), two[1].clone(), input("clk_c", true)];
        assert_eq!(decide(&three), PerClockLift::Tick);
        let gated = ClockRoot::Derived("$and".into());
        for other in [
            vec![],
            vec![two[0].clone()],
            vec![input("clk", false), input("clk", true)],
            vec![input("clk", false), input("clk", true), two[1].clone()],
            vec![two[0].clone(), on("g", true, gated)],
            vec![two[0].clone(), on("u", true, ClockRoot::Undriven)],
        ] {
            assert_eq!(decide(&other), PerClockLift::NotThisShape, "{other:?}");
        }
        for (cell, named) in [
            (
                r#""m":{"type":"$mem_v2","parameters":{"WR_PORTS":"00000001","RD_CLK_ENABLE":"0"}}"#,
                "$mem_v2",
            ),
            (r#""l":{"type":"$dlatch","parameters":{}}"#, "$dlatch"),
        ] {
            match per_clock_lift(&two, &plain, &netlist(cell), MergeOptIn::OfferedPerClock) {
                PerClockLift::Refused(why) => {
                    assert!(why.contains(named), "{why}");
                    let message = per_clock_refusal(&two, &why).message;
                    for needle in ["2 independent clocks", "a mununu limitation", "cdc-lint"] {
                        assert!(message.contains(needle), "{needle}: {message}");
                    }
                }
                other => panic!("{named}: {other:?}"),
            }
        }
        let merged = YosysOptions {
            merge_clock_domains: true,
            ..Default::default()
        };
        assert_eq!(
            per_clock_lift(&two, &merged, &flops, MergeOptIn::OfferedPerClock),
            PerClockLift::NotThisShape
        );
        assert_eq!(
            per_clock_lift(&two, &plain, &flops, MergeOptIn::Offered),
            PerClockLift::NotThisShape
        );
    }

    /// mununu#1487 — the tick map is the edge map with the enable of EVERY rule inverted: one
    /// rule left as it was would step its flops when their clock does not tick.
    #[test]
    fn x1487_every_rule_of_the_tick_map_is_enabled_on_the_tick() {
        let map = tick_enable_map();
        assert_eq!(
            EDGE_ENABLE_MAP.matches(ENABLE_BEFORE_THE_EDGE).count(),
            EDGE_ENABLED_TYPES.len()
        );
        assert_eq!(map.matches(ENABLE_BEFORE_THE_EDGE).count(), 0);
        assert_eq!(
            map.matches("wire en = CLK_POLARITY ? CLK : ~CLK;").count(),
            EDGE_ENABLED_TYPES.len()
        );
    }

    /// mununu#1256 — the second run's script is the first's with the per-edge enable after
    /// `dffunmap`, also when the first was the retry, and the one domain of the composed lift
    /// is described with both counts.
    #[test]
    fn x1256_the_second_run_enables_every_flop_before_async2sync() {
        const SPLICE: &str = "; dffunmap; techmap -max_iter 1 -map mununu_edge_enable.v t:$dff t:$adff t:$aldff t:$dffsr; async2sync; chformal -lower; dffunmap; ";
        let script = "read_slang a.sv; async2sync; chformal -lower; dffunmap; setundef -anyseq; write_btor design.btor";
        assert_eq!(
            edge_enable_script(script),
            Some(format!(
                "read_slang a.sv{SPLICE}setundef -anyseq; write_btor design.btor"
            ))
        );
        let retry =
            backend_loop_retry_script(script, "ERROR: Found topological loop").expect("a retry");
        assert!(
            edge_enable_script(&retry)
                .expect("spliced")
                .contains("dffunmap; techmap -max_iter 1 -map mununu_edge_enable.v t:$dff "),
        );
        assert_eq!(edge_enable_script("read_slang a.sv; write_btor x"), None);
        // mununu#1530: one rule per type, each holding the visible `Q`.
        for t in EDGE_ENABLED_TYPES {
            let rule = EDGE_ENABLE_MAP
                .split("endmodule\n")
                .find(|m| m.contains(&format!("techmap_celltype = \"{t}\"")))
                .unwrap_or_else(|| panic!("no rule for `{t}`"));
            assert!(
                rule.contains("wire en = CLK_POLARITY ? ~CLK : CLK;")
                    && rule.contains(".D(en ? D : Q)"),
                "{rule}"
            );
            let written = if t == "$dff" { "$ff" } else { t };
            assert!(rule.contains(&format!("\\{written} #(")), "{rule}");
        }
        let composed = [ClockDomain {
            net: "clk".into(),
            posedge: true,
            cells: 3,
            root: ClockRoot::InputBothEdges {
                falling_cells: 2,
                fall_inputs: vec!["e".into()],
            },
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        }];
        assert_eq!(
            describe_clock_domains(&composed),
            "clk (posedge, 3 cells, and 2 on its falling edge: one step per clock period)"
        );
        assert!(
            refuse_merged_clock_domains(&composed, &YosysOptions::default(), MergeOptIn::Offered)
                .is_ok()
        );
    }

    /// mununu#1324 — how a copy is described: the input and its edge first, then how the design
    /// wrote it.
    #[test]
    fn x1324_a_copy_is_described_by_the_input_and_how_the_design_wrote_it() {
        let (_, flat, hier) = captures()
            .into_iter()
            .find(|c| c.0 == "inv_edge")
            .expect("inv_edge");
        assert_eq!(
            describe_clock_domains(&scan(flat, hier)),
            "clk (negedge, 1 cell, written as `posedge clk_n`: an inverted copy of `clk`), clk (posedge, 1 cell)"
        );
        let (_, flat, hier) = captures()
            .into_iter()
            .find(|c| c.0 == "double_inv")
            .expect("double_inv");
        assert_eq!(
            describe_clock_domains(&scan(flat, hier)),
            "clk (posedge, 2 cells, written as `posedge clk_nn`: a copy of `clk`)"
        );
        let (_, flat, hier) = captures()
            .into_iter()
            .find(|c| c.0 == "inv_derived")
            .expect("inv_derived");
        assert_eq!(
            describe_clock_domains(&scan(flat, hier)),
            "clk (posedge, 1 cell), g (negedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes, written as `posedge gn`: an inverted copy of `g`)"
        );
    }

    /// mununu#1324 — what varies is the edge of a listed clock a gate's cells fire on while
    /// the gate passes that clock, read off ONE `$and` / `$or` cell (`CLOCK_GATES`) and
    /// compared with that clock's own listed edge. Verilator, 200 random cycles, the gate
    /// passing: `inv_derived` (`posedge gn`, `gn = ~(clk & en)`), `neg_gate` (`negedge g`,
    /// `g = clk & en`) and `pre_inv_gate` (`posedge g`, `g = ~clk & en`) never fail the issue's
    /// assertion beside `posedge clk` while the merged model says VIOLATED, so their shape is
    /// `NotARunOfTheDesign`; `pre_inv_neg_q` (the same gate beside `negedge clk`) fails at
    /// t = 40 and `inv_enable` (`clk & ~en_n`, enable low) at t = 35 — runs of the design, the
    /// conditional derived caveat. Also enumerated: `clk & ~clk2` with all three listed (no
    /// transfer: one input is enough), a gate whose clock input is not a clock of the list
    /// (nothing recorded, conditional), the `$mux`, the latch-based gate and the `$xor`
    /// (conditional), both edges of a listed clock or of the gate's output beside a gate (no
    /// transfer, as before), a lone derived domain (conditional). Two rules of the previous
    /// head are retired here: "derived and input domains on different edges claim no
    /// transfer" — `pre_inv_neg_q` measured it false — and "a `negedge` derived entry beside
    /// another domain claims no transfer" — for a gate it is this check; for a `$mux` of two
    /// clocks it was an over-claim (a `negedge` cell on the mux output ticks with `posedge
    /// clk_a` when the mux selects `clk_b`: argued, not measured); the rows "two gates on both
    /// edges" and "negedge mux beside an input" are conditional now. Before 33c83f8d:
    /// `gn (posedge, 1 cell, derived: driven by `$and`)` and "a VIOLATED is then a run of the
    /// design" for all five gates.
    #[test]
    fn x1324_a_derived_clock_on_the_falling_edge_of_its_driver_claims_no_transfer() {
        use crate::adapter::slang::verify_auto_text::{
            MergedClockShape as Shape, merged_clock_domains_note,
        };
        let described = |domains: &[ClockDomain]| -> Vec<String> {
            domains
                .iter()
                .map(|d| describe_clock_domains(std::slice::from_ref(d)))
                .collect()
        };
        let check = |name: &str, domains: &[ClockDomain], want: Shape| {
            let described = described(domains);
            assert_eq!(Shape::of(&described), want, "{name}: {described:?}");
            let note = merged_clock_domains_note(&described).expect("a merge");
            assert_eq!(
                note.summary.contains("neither verdict transfers"),
                want == Shape::NotARunOfTheDesign,
                "{name}: {}",
                note.summary
            );
            assert_eq!(
                note.detail.contains("only under two conditions"),
                want == Shape::Derived,
                "{name}: {}",
                note.detail
            );
            if want == Shape::NotARunOfTheDesign {
                assert!(
                    note.detail.contains("onto the other edge of it")
                        && note.detail.contains("with the gating as a clock enable"),
                    "{name}: {}",
                    note.detail
                );
            }
        };
        // (capture, the gate's `passes`, the shape beside the capture's other domain)
        let gates = [
            ("inv_derived", "negedge clk", Shape::NotARunOfTheDesign),
            ("neg_gate", "negedge clk", Shape::NotARunOfTheDesign),
            ("pre_inv_gate", "negedge clk", Shape::NotARunOfTheDesign),
            ("pre_inv_neg_q", "negedge clk", Shape::Derived),
            ("inv_enable", "posedge clk", Shape::Derived),
            ("icg_latch", "posedge clk", Shape::Derived),
        ];
        let no_edge_read = ["mux_clk", "xor_sig"];
        for (name, flat, hier) in captures() {
            let domains = scan(flat, hier);
            if let Some((_, passes, want)) = gates.iter().find(|(n, _, _)| *n == name) {
                let gate = domains
                    .iter()
                    .find(|d| d.derived_from().is_some())
                    .unwrap_or_else(|| panic!("{name}: a derived domain"));
                assert_eq!(gate.passes, vec![passes.to_string()], "{name}");
                check(name, &domains, *want);
                // Refused by default as derived, the flag offered: the lift under it carries
                // the caveat checked above.
                let message = refuse_merged_clock_domains(
                    &domains,
                    &YosysOptions::default(),
                    MergeOptIn::Offered,
                )
                .err()
                .map(|e| e.message)
                .unwrap_or_else(|| panic!("{name}: refused by default"));
                assert!(
                    message.contains("derived from logic")
                        && message.contains("--merge-clock-domains"),
                    "{name}: {message}"
                );
            } else if no_edge_read.contains(&name) {
                assert!(domains.iter().all(|d| d.passes.is_empty()), "{name}");
                check(name, &domains, Shape::Derived);
            }
        }
        let domain =
            |net: &str, posedge: bool, root: ClockRoot, through: &[&str], passes: &[&str]| {
                ClockDomain {
                    net: net.into(),
                    posedge,
                    cells: 1,
                    root,
                    through: through.iter().map(|t| t.to_string()).collect(),
                    passes: passes.iter().map(|p| p.to_string()).collect(),
                    names: Vec::new(),
                }
            };
        let gate = || ClockRoot::Derived("$and".into());
        let input = |net: &str, posedge: bool| domain(net, posedge, ClockRoot::Input, &[], &[]);
        // `g = clk & ~clk2`, all three listed on `posedge`: one input on the wrong edge is
        // enough.
        check(
            "and of clk and ~clk2",
            &[
                input("clk", true),
                input("clk2", true),
                domain("g", true, gate(), &[], &["negedge clk2", "posedge clk"]),
            ],
            Shape::NotARunOfTheDesign,
        );
        // A gate whose clock input is not a clock of the list: nothing read, conditional.
        check(
            "gate of an unlisted clock",
            &[input("clk", true), domain("g", true, gate(), &[], &[])],
            Shape::Derived,
        );
        // A `negedge` cell on the inverted copy of the gate's output: the gate's rising edge,
        // `clk`'s rising edge.
        check(
            "negedge on the inverted gate",
            &[
                input("clk", true),
                domain("g", true, gate(), &["negedge gn"], &["posedge clk"]),
            ],
            Shape::Derived,
        );
        // A gate passing `clk` onto its rising edge beside a `negedge clk` cell: the other
        // edge (the mirror of `pre_inv_neg_q`).
        check(
            "gate beside a negedge input cell",
            &[
                input("clk", false),
                domain("g", true, gate(), &[], &["posedge clk"]),
            ],
            Shape::NotARunOfTheDesign,
        );
        // Retired rule: a derived domain beside an input cell on the other edge, with no edge
        // read (a `$mux`), is conditional — a `negedge` cell on `mux(clk_a, clk_b)` ticks with
        // `posedge clk_a` when the mux selects `clk_b`.
        check(
            "negedge mux beside an input",
            &[
                input("clk_a", true),
                domain("m", false, ClockRoot::Derived("$mux".into()), &[], &[]),
            ],
            Shape::Derived,
        );
        // Retired rule: two gates on both edges of their own outputs, no clock of the list
        // among their inputs — conditional (their edges may coincide: one enable rises as the
        // other falls while the clock is high).
        check(
            "two gates on both edges",
            &[
                domain("g1", true, gate(), &[], &[]),
                domain("g2", false, gate(), &[], &[]),
            ],
            Shape::Derived,
        );
        // Both edges of a listed clock beside a gate: no transfer, as before.
        check(
            "both edges of the clock beside a gate",
            &[
                input("clk", false),
                input("clk", true),
                domain("g", true, gate(), &[], &["posedge clk"]),
            ],
            Shape::NotARunOfTheDesign,
        );
        // Both edges of the gate's own output: no transfer, as before.
        check(
            "both edges of the gate",
            &[
                input("clk", true),
                domain("g", false, gate(), &[], &["negedge clk"]),
                domain("g", true, gate(), &[], &["posedge clk"]),
            ],
            Shape::NotARunOfTheDesign,
        );
        // A lone derived domain is in lockstep with itself on either edge.
        check(
            "lone gate, falling",
            &[domain("g", false, gate(), &[], &[])],
            Shape::Derived,
        );
        check(
            "lone gate, rising",
            &[domain("g", true, gate(), &[], &[])],
            Shape::Derived,
        );
        // Two independent inputs on different edges can tick together: not a derived shape,
        // unchanged.
        check(
            "two inputs on different edges",
            &[input("clk_a", true), input("clk_b", false)],
            Shape::IndependentInputs,
        );
    }

    /// mununu#1324 — no caveat over a list with a derived entry affirms a transfer: the
    /// derived caveat states its two conditions and that the lift checked at most the first,
    /// the no-transfer caveat denies both, and the divider sentence stands in the derived one.
    /// Over every capture with a derived domain and every synthetic list of the test above.
    #[test]
    fn x1324_no_caveat_with_a_derived_entry_affirms_a_transfer() {
        use crate::adapter::slang::verify_auto_text::merged_clock_domains_note;
        const AFFIRMS: &[&str] = &[
            "is then a run of the design",
            "VIOLATED transfers",
            "is a run of the design in which",
            "tick together — and",
        ];
        let described = |domains: &[ClockDomain]| -> Vec<String> {
            domains
                .iter()
                .map(|d| describe_clock_domains(std::slice::from_ref(d)))
                .collect()
        };
        let mut lists: Vec<(String, Vec<String>)> = captures()
            .into_iter()
            .map(|(name, flat, hier)| (name.to_string(), scan(flat, hier)))
            .filter(|(_, d)| d.iter().any(|d| d.derived_from().is_some()))
            .map(|(name, d)| (name, described(&d)))
            .collect();
        for (name, passes) in [
            ("gate on the same edge", vec!["posedge clk"]),
            ("gate on the other edge", vec!["negedge clk"]),
            ("gate of an unlisted clock", vec![]),
        ] {
            let mut gate = ClockDomain {
                net: "g".into(),
                posedge: true,
                cells: 1,
                root: ClockRoot::Derived("$and".into()),
                through: Vec::new(),
                passes: passes.into_iter().map(String::from).collect(),
                names: Vec::new(),
            };
            let clk = ClockDomain {
                net: "clk".into(),
                posedge: true,
                cells: 1,
                root: ClockRoot::Input,
                through: Vec::new(),
                passes: Vec::new(),
                names: Vec::new(),
            };
            lists.push((name.into(), described(&[clk, gate.clone()])));
            gate.root = ClockRoot::Derived("$dff".into());
            gate.passes.clear();
            lists.push((
                format!("{name}, a divider"),
                described(std::slice::from_ref(&gate)),
            ));
        }
        assert!(lists.len() >= 10, "{}", lists.len());
        for (name, merged) in lists {
            let note = merged_clock_domains_note(&merged).expect("a merge");
            for text in [&note.summary, &note.detail] {
                for phrase in AFFIRMS {
                    assert!(!text.contains(phrase), "{name}: {phrase:?} in {text}");
                }
            }
            if !note.summary.contains("neither verdict transfers") {
                assert!(
                    note.detail.contains("only under two conditions")
                        && note.detail.contains("which the lift never checks")
                        && note
                            .detail
                            .contains("A divided clock cannot tick on every step"),
                    "{name}: {}",
                    note.detail
                );
            }
        }
    }

    /// The designs of the captures above that the issue and its variants are made of.
    pub(crate) const X1324_INV_EDGE_SV: &str = "\
module inv_edge(input clk, input d, output reg q, output reg r);
  wire clk_n = ~clk;
  initial q = 1'b0; initial r = 1'b0;
  always @(posedge clk) q <= d;
  always @(posedge clk_n) r <= q;
  a_follow: assert property (@(posedge clk) r == q);
endmodule
";
    pub(crate) const X1324_NEG_ON_INV_SV: &str = "\
module neg_on_inv(input clk, input d, output reg q, output reg r);
  wire clk_n = ~clk;
  initial q = 1'b0; initial r = 1'b0;
  always @(posedge clk) q <= d;
  always @(negedge clk_n) r <= q;
endmodule
";
    pub(crate) const X1324_TRUE_CROSSING_SV: &str = "\
module true_crossing(input clk_a, input clk_b, input d, output reg qa, output reg qb, output reg qn);
  wire clk_an = ~clk_a;
  initial qa = 0; initial qb = 0; initial qn = 0;
  always @(posedge clk_a) qa <= d;
  always @(posedge clk_b) qb <= qa;
  always @(posedge clk_an) qn <= qa;
endmodule
";
    pub(crate) const X1324_INV_DERIVED_SV: &str = "\
module inv_derived(input clk, input en, input d, output reg q, output reg r);
  wire g = clk & en; wire gn = ~g;
  initial q = 1'b0; initial r = 1'b0;
  always @(posedge clk) q <= d;
  always @(posedge gn) r <= q;
  a_x: assert property (@(posedge clk) r == q);
endmodule
";

    /// mununu#1324 — the real lift on the issue's design and two variants: the inverted copy
    /// is both edges of `clk` (since mununu#1256 lifted by default with one step per clock
    /// period; under the flag in lockstep, with the domains the captures show), a `negedge` flop on the copy is one domain
    /// and lifts by default, and a true two-clock design beside an inverted copy is refused for
    /// the copy's edges first. The verdict on `inv_edge` under Verilator is on the issue
    /// (the assertion holds; model-only here: the lift is what is measured).
    #[test]
    #[ignore = "requires slang + Yosys (use the mununu-sva docker image); run with --ignored"]
    fn e2e_x1324_an_inverted_copy_of_a_clock_is_the_other_edge_of_that_clock() {
        let opts = |top: &str, merge: bool| YosysOptions {
            top: Some(top.to_string()),
            merge_clock_domains: merge,
            ..Default::default()
        };
        // mununu#1256 — both edges of `clk` and nothing else: lifted with one step per clock
        // period, the clock a constant at its level before the rising edge, one domain.
        let composed = sv_to_btor2_with_blackboxes(X1324_INV_EDGE_SV, &opts("inv_edge", false))
            .expect("both edges of `clk` are composed");
        assert_eq!(
            describe_clock_domains(&composed.clock_domains),
            "clk (posedge, 1 cell, and 1 on its falling edge: one step per clock period)"
        );
        assert!(
            composed.btor2.contains(" zero 1 clk") && composed.btor2.contains("; mununu#1256:"),
            "{}",
            composed.btor2
        );
        let merged = sv_to_btor2_with_blackboxes(X1324_INV_EDGE_SV, &opts("inv_edge", true))
            .expect("the flag lifts it");
        assert_eq!(
            describe_clock_domains(&merged.clock_domains),
            "clk (negedge, 1 cell, written as `posedge clk_n`: an inverted copy of `clk`), clk (posedge, 1 cell)"
        );
        let one = sv_to_btor2_with_blackboxes(X1324_NEG_ON_INV_SV, &opts("neg_on_inv", false))
            .expect("the same edge through an inverted copy is one domain");
        assert_eq!(
            describe_clock_domains(&one.clock_domains),
            "clk (posedge, 2 cells, written as `negedge clk_n`: an inverted copy of `clk`)"
        );
        let err =
            sv_to_btor2_with_blackboxes(X1324_TRUE_CROSSING_SV, &opts("true_crossing", false))
                .err()
                .expect("refused");
        assert!(
            err.message.contains("both edges of `clk_a`")
                && err.message.contains("another clock domain beside them")
                && err.message.contains("a mununu limitation")
                && !err.message.contains("--merge-clock-domains"),
            "{}",
            err.message
        );
        // The inverted gated clock: keyed on the gate's output and its falling edge, and the
        // caveat under the flag claims no transfer (before: `gn (posedge, 1 cell, derived …)`
        // and "a VIOLATED is then a run of the design").
        let merged = sv_to_btor2_with_blackboxes(X1324_INV_DERIVED_SV, &opts("inv_derived", true))
            .expect("the flag lifts it");
        assert_eq!(
            describe_clock_domains(&merged.clock_domains),
            "clk (posedge, 1 cell), g (negedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes, written as `posedge gn`: an inverted copy of `g`)"
        );
        let note = crate::adapter::slang::verify_auto_text::lift_clock_notes(&merged.clock_domains)
            .into_iter()
            .next()
            .expect("the caveat");
        assert!(
            note.summary.contains("neither verdict transfers"),
            "{}",
            note.summary
        );
    }
}

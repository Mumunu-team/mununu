//! The run-level `verdict` object: one answer for a whole run, beside the report a verb already
//! prints (mununu#1410, #1415, #1416).
//!
//! A report says what each property did. A caller that asks "did the run pass" used to answer it
//! by reading `outcome` where a verb had one, by folding `properties[]` where it did not, or by
//! reading the exit code, and each reading had a hole: an empty `properties[]` folds to a pass
//! (mununu#1416), a result under a reset nobody declared reads as a result about the design after
//! reset (mununu#1410), and an unrealisable synthesis exits 0 (mununu#1415).
//!
//! [`RunVerdict::derive`] is the ONE builder. It reads the JSON a verb already reports and adds
//! nothing the report does not say, so the object cannot disagree with the per-property
//! outcomes: [`VERDICT_VERBS`] is the table of the verbs that carry it, and
//! one fixture runs through each of them on both surfaces
//! (`every_verdict_route_answers_with_the_run_verdict_and_it_agrees_with_the_report` in
//! `api/server.rs`, `every_verdict_verb_prints_the_run_verdict_and_default_exit_codes_are_unchanged`
//! in the CLI's `cli_session` tests).
//!
//! Rules, in order:
//!
//! 1. A run that found no property is `unknown`, reason [`NO_PROPERTIES_FOUND`].
//! 2. `violated` if any property is; else `unknown` if any is `unknown`, `skipped` or was not
//!    translated (`unsupported`); else `holds`.
//! 3. A report that already carries a documented run-level `outcome` wins: the object mirrors it
//!    (`context eval` reads `unknown` when every formula holds and the sanity check is not
//!    clean). Rule 1 is the exception for a verb that lists properties and found none.
//! 4. A note never withdraws a verdict. `notes` is what the outcome is read with; anything that
//!    makes a `holds` unsafe to report is an outcome, set where the verdict is computed.
//!
//! Which notes are carried, the same on every verb ([`caveat_notes`], the one reader):
//!
//! - every typed note of the report whose `level` is `soundness-caveat` or `scope-caveat`, from
//!   any of the report's note lists ([`NOTE_LISTS`]), as `kind: summary`;
//! - every entry of a note list of plain strings, as it is (such a list has no levels);
//! - never an `info` note.
//!
//! **The strict reading** (mununu#1410, the maintainer's ruling of 2026-12-30). `strict_outcome`
//! is `outcome` read by a caller that takes nothing on trust about the reset: it differs from
//! `outcome` on an RTL run with no reset declared, and (mununu#1448) on a `violated` that
//! starts from a register the declared reset leaves at any value, by the table of
//! [`strict_reading`], and `strict_reason` then says why and what to declare or change. `--strict` exits by it. `outcome`, and the
//! default exit code, are what they were. The established formal tools take the reset from a
//! declaration and say nothing when there is none; this reading goes beyond that practice, on
//! the ruling.
//!
//! **A run held in reset** is not a strict matter: a declared reset or a pin under which the
//! design never leaves reset gives `unknown` where the verdict is computed
//! ([`crate::adapter::btor2::held_in_reset`]), on every surface, and its note
//! ([`WITHHELD_NOTE_KINDS`]) is the run's reason.
//!
//! The no-reset fact needs no rule of its own: a run with no reset declared whose design leaves
//! registers without a start value reports a `free-start-values` note, a scope caveat on every
//! verb that reports it, and it is carried as such. A verb whose report has no note list
//! (`btor2 verify`) says the same through `assumptions.resets` and
//! `assumptions.start_condition` only.

use crate::verdict::PropertyVerdict;
use serde_json::Value;

/// The reason of a run that found no property (mununu#1416).
pub const NO_PROPERTIES_FOUND: &str = "no properties found";

/// The member name the object is attached under.
pub const VERDICT_KEY: &str = "verdict";

/// One answer for a whole run. Added beside the report; no field of a report moved.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct RunVerdict {
    /// The run's outcome: the one field a caller needs. `unknown` and `skipped` are not `holds`.
    #[serde(serialize_with = "serialize_outcome")]
    #[cfg_attr(feature = "api", schemars(schema_with = "outcome_schema"))]
    pub outcome: PropertyVerdict,
    /// Why the outcome is neither `holds` nor `violated`. Present exactly then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The outcome for a caller that takes nothing on trust about the reset; what `--strict`
    /// exits by. Always present. Equal to `outcome` except on an RTL run with no reset
    /// declared, where it is `unknown` when `outcome` is a `holds` of a property that is not a
    /// universal safety assertion ("at every reachable state, P"), or a `violated` that every
    /// violated property can only be shown to reach from a register with no start value.
    #[serde(serialize_with = "serialize_outcome")]
    #[cfg_attr(feature = "api", schemars(schema_with = "outcome_schema"))]
    pub strict_outcome: PropertyVerdict,
    /// Why `strict_outcome` is not `outcome`, and what to declare. Present exactly then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_reason: Option<String>,
    /// Synthesis only: whether a controller exists. `outcome` is `holds` iff this is true and
    /// `violated` iff it is false. Absent when synthesis did not decide (`outcome: unknown`,
    /// mununu#1427): the report's `realizable: false` beside it is not "none exists".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realizable: Option<bool>,
    /// How many properties the run found and what each did.
    pub counts: RunCounts,
    /// What the run assumed about the environment and the start state.
    pub assumptions: RunAssumptions,
    /// True iff the outcome is a statement about every run of the model: `holds` or `violated`.
    /// mununu has no bounded pass; a bounded search that finds nothing is `unknown`.
    pub exhaustive: bool,
    /// The depth asked of a bounded search that did not decide (`btor2 verify --bmc-only
    /// --bmc-k N`). `null` when `exhaustive`, and when the run was not a bounded search.
    pub bound: Option<u64>,
    /// When `violated`: the key path, in this document, of the first counterexample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample: Option<String>,
    /// When `violated` on a model whose clocks are not the design's (`--merge-clock-domains`,
    /// mununu#1467): `"merged-clock-model"`. The counterexample is a run of the model in which
    /// every clock ticks on every step; whether the design has that run is what the report's
    /// `clock-domains-merged` caveat says. Absent on every other run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample_model: Option<String>,
    /// What the outcome is read with, one line each: every note of the report at level
    /// `soundness-caveat` or `scope-caveat` (`kind: summary`), and every entry of a note list of
    /// plain strings. Never an `info` note. A line here never changes `outcome`.
    pub notes: Vec<String>,
    /// The binary that produced the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolIdentity>,
}

/// The outcome under its stable lowercase label ([`PropertyVerdict::as_str`]), the spelling
/// every report uses.
fn serialize_outcome<S: serde::Serializer>(
    outcome: &PropertyVerdict,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(outcome.as_str())
}

/// The schema of [`RunVerdict::outcome`]: the four labels.
#[cfg(feature = "api")]
fn outcome_schema(_: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
    schemars::schema::SchemaObject {
        instance_type: Some(schemars::schema::InstanceType::String.into()),
        enum_values: Some(
            [
                PropertyVerdict::Holds,
                PropertyVerdict::Violated,
                PropertyVerdict::Unknown,
                PropertyVerdict::Skipped,
            ]
            .iter()
            .map(|v| Value::String(v.as_str().to_string()))
            .collect(),
        ),
        ..Default::default()
    }
    .into()
}

/// The per-outcome counts of a run. `found = holds + violated + unknown + skipped`;
/// `unsupported` counts the assertions the run saw and did not translate, beside them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct RunCounts {
    pub found: usize,
    pub holds: usize,
    pub violated: usize,
    pub unknown: usize,
    pub skipped: usize,
    pub unsupported: usize,
}

/// What a run assumed. Every member is something the caller declared or the report states.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct RunAssumptions {
    /// The resets the run held inactive, or `"none-declared"` (an RTL run with no `--reset` /
    /// API `resets`: a reset is then an input like any other), or `"not-applicable"` (the verb
    /// reads no RTL).
    pub resets: ResetAssumption,
    /// The inputs the caller tied to a value, `SIGNAL=VALUE`.
    pub pins: Vec<String>,
    /// Where the runs of the model start.
    pub start_condition: StartCondition,
    /// The environment assumptions the run applied (the design's `assume` properties, by name).
    pub assumes: Vec<String>,
    /// The registers the run's ties stop and the caller accepted stopped (`--accept-stopped`,
    /// API `accept_stopped`), by name: the outcome is about the design with them stopped.
    /// Absent when there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_stopped: Vec<String>,
}

/// See [`RunAssumptions::resets`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum ResetAssumption {
    Declared(Vec<DeclaredReset>),
    Undeclared(ResetMarker),
}

/// See [`RunAssumptions::resets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ResetMarker {
    NoneDeclared,
    NotApplicable,
}

/// One declared reset: the signal and the level at which it is ACTIVE (`low` or `high`). The
/// run holds it at the other level.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct DeclaredReset {
    pub signal: String,
    pub active: String,
}

/// Where the runs of the model start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum StartCondition {
    /// RTL, a reset declared: the state the declared resets leave, each then held inactive. A
    /// register the reset does not write starts at any value.
    PostResetOfDeclaredResets,
    /// RTL, no reset declared: each register at the initial value the design gives it, at any
    /// value where it gives none; a reset input is free.
    DesignInitialValues,
    /// A model with declared initial states (CTXDSL, a `verify` project, a BTOR2 file's `init`).
    ModelInitialStates,
}

/// The binary that produced a document.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct ToolIdentity {
    pub version: String,
    /// The build tag (commit, `-dirty` when the tree was not clean); absent on a build with no
    /// recorded identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl ToolIdentity {
    /// The identity of this process's binary.
    pub fn current() -> Self {
        ToolIdentity {
            version: env!("CARGO_PKG_VERSION").to_string(),
            build: crate::build_info::current().map(crate::build_info::build_tag),
        }
    }
}

/// What the CALLER knows and a report does not echo: which resets and pins were declared, and
/// whether the verb reads RTL at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredInputs {
    /// The verb that ran, when it reads RTL: the strict reading needs its property class and
    /// whether it takes a reset declaration.
    pub verb: Option<&'static VerdictVerb>,
    /// `None`: the verb reads no RTL. `Some`: the `--reset` / API `resets` entries, as written
    /// (`SIGNAL=low|high`); empty means none declared.
    pub resets: Option<Vec<String>>,
    /// The `--pin` / API `pins` entries, as written.
    pub pins: Vec<String>,
    /// The `--accept-stopped` / API `accept_stopped` entries: the registers the caller accepts
    /// stopped by the run's ties ([`STOPPED_BY_TIES`]), by name.
    ///
    /// [`STOPPED_BY_TIES`]: crate::adapter::btor2::stopped_by_ties::STOPPED_BY_TIES
    pub accept_stopped: Vec<String>,
    /// The depth a bounded search was asked for (`btor2 verify --bmc-only --bmc-k N`).
    /// Reported as `bound` when the run did not decide.
    pub bound: Option<u64>,
}

impl DeclaredInputs {
    /// A verb that reads no RTL (CTXDSL, a `verify` project).
    pub fn not_rtl() -> Self {
        Self::default()
    }

    /// The RTL verb `verb` with these declarations.
    pub fn rtl(verb: &'static VerdictVerb, resets: &[String], pins: &[String]) -> Self {
        DeclaredInputs {
            verb: Some(verb),
            resets: Some(resets.to_vec()),
            pins: pins.to_vec(),
            accept_stopped: Vec::new(),
            bound: None,
        }
    }

    /// The declarations of an API request body: its `resets` and `pins` members, when the verb
    /// is an RTL one.
    pub fn from_request(verb: &'static VerdictVerb, body: &Value) -> Self {
        let strings = |key: &str| -> Vec<String> {
            body.get(key)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        DeclaredInputs {
            verb: verb.rtl.then_some(verb),
            resets: verb.rtl.then(|| strings("resets")),
            pins: strings("pins"),
            accept_stopped: strings("accept_stopped"),
            // No route takes a bounded-search request today.
            bound: None,
        }
    }
}

/// A verb whose report carries the `verdict` object: the inventory, as data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerdictVerb {
    /// The CLI spelling.
    pub cli: &'static str,
    /// The HTTP route, when the verb has one.
    pub route: Option<&'static str>,
    /// Whether the verb reads RTL (SystemVerilog or BTOR2).
    pub rtl: bool,
    /// Whether the verb takes a reset declaration (`--reset SIGNAL=low|high`, API `resets`).
    pub declares_reset: bool,
    /// What kind of property the verb decides, for the strict reading.
    pub property: PropertyClass,
    /// Whether a `holds` of the verb is a statement about every run of the model (an
    /// assertion, a response property), so that it transfers from a model with more runs than
    /// the design (mununu#1467). False for a verb whose `holds` needs some run to exist
    /// (`AG EF` recoverability, a game), and for one read row by row.
    pub pass_speaks_of_every_run: bool,
}

/// What a verb's properties are, for the strict reading of a run with no reset declared
/// ([`strict_reading`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyClass {
    /// Every property the verb decides is a universal safety assertion: `btor2 verify` (no
    /// `bad` state is reachable).
    UniversalSafety,
    /// None is: `AG EF` recoverability, response liveness, justice, a game.
    NotUniversalSafety,
    /// Each row is read by its `formula` ([`is_universal_safety`]): `sv verify-auto`.
    ByFormula,
    /// The verb reads no RTL; the strict reading does not apply.
    NotRtl,
}

/// The verb a caller names that is not in [`VERDICT_VERBS`]: read the cautious way (no property
/// is taken for a universal safety assertion, no reset flag is promised).
pub const UNLISTED_RTL_VERB: VerdictVerb = VerdictVerb {
    cli: "this verb",
    route: None,
    rtl: true,
    declares_reset: false,
    property: PropertyClass::NotUniversalSafety,
    pass_speaks_of_every_run: false,
};

/// Every verdict verb. The advisory verbs (`sv lint`, `sv cdc-lint`, `sv|btor2 check-fsm`,
/// `sv mutate`, `sv plan`, `sv extract-sva`, the `cegar` drivers) are not here: what they report
/// is a finding list or a spec-adequacy measure, not a verdict about a property of the design.
pub const VERDICT_VERBS: &[VerdictVerb] = &[
    VerdictVerb {
        cli: "sv verify-auto",
        route: Some("/api/v1/sv/verify-auto"),
        rtl: true,
        declares_reset: true,
        property: PropertyClass::ByFormula,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "sv verify-liveness",
        route: Some("/api/v1/sv/verify-liveness"),
        rtl: true,
        declares_reset: false,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: true,
    },
    VerdictVerb {
        cli: "sv verify-recoverability",
        route: Some("/api/v1/sv/verify-recoverability"),
        rtl: true,
        declares_reset: true,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "btor2 verify",
        route: Some("/api/v1/btor2/verify"),
        rtl: true,
        declares_reset: false,
        property: PropertyClass::UniversalSafety,
        pass_speaks_of_every_run: true,
    },
    VerdictVerb {
        cli: "btor2 verify-liveness",
        route: Some("/api/v1/btor2/verify-liveness"),
        rtl: true,
        declares_reset: false,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: true,
    },
    VerdictVerb {
        cli: "btor2 verify-recoverability",
        route: Some("/api/v1/btor2/verify-recoverability"),
        rtl: true,
        declares_reset: true,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "btor2 verify-liveness --justice",
        route: None,
        rtl: true,
        declares_reset: false,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: true,
    },
    VerdictVerb {
        cli: "btor2 game",
        route: Some("/api/v1/btor2/game"),
        rtl: true,
        declares_reset: true,
        property: PropertyClass::NotUniversalSafety,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "verify",
        route: Some("/api/v1/verify"),
        rtl: false,
        declares_reset: false,
        property: PropertyClass::NotRtl,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "context eval",
        route: Some("/api/v1/context/eval"),
        rtl: false,
        declares_reset: false,
        property: PropertyClass::NotRtl,
        pass_speaks_of_every_run: false,
    },
    VerdictVerb {
        cli: "context synth",
        route: Some("/api/v1/context/synth"),
        rtl: false,
        declares_reset: false,
        property: PropertyClass::NotRtl,
        pass_speaks_of_every_run: false,
    },
];

/// The verdict verb served at `route`, if it is one.
pub fn verb_for_route(route: &str) -> Option<&'static VerdictVerb> {
    VERDICT_VERBS.iter().find(|v| v.route == Some(route))
}

/// The verdict verb spelled `cli`, if it is one.
pub fn verb_for_cli(cli: &str) -> Option<&'static VerdictVerb> {
    VERDICT_VERBS.iter().find(|v| v.cli == cli)
}

/// The members a report lists its properties under, with the member of each entry that holds its
/// outcome and the members that may hold its counterexample. One table for every verb: a report
/// has at most the lists of its own verb.
const PROPERTY_LISTS: &[(&str, &str, &[&str])] = &[
    ("properties", "outcome", &["trace"]),
    ("results", "outcome", &["witness", "counterstrategy"]),
    ("property_verdicts", "outcome", &["counterexample"]),
    ("safety_cube_results", "verdict", &[]),
    ("justice", "outcome", &[]),
];

/// The top-level members that may hold a single-property report's counterexample.
const TOP_LEVEL_COUNTEREXAMPLES: &[&str] = &["trace", "counterstrategy", "counterexample"];

/// The top-level members that may say why a single-property report is undecided, first match
/// wins.
const TOP_LEVEL_REASONS: &[&str] = &["detail", "ladder_stop", "exact_abstention", "error"];

fn parse_outcome(text: &str) -> PropertyVerdict {
    match text.trim().to_ascii_lowercase().as_str() {
        "holds" => PropertyVerdict::Holds,
        "violated" => PropertyVerdict::Violated,
        "skipped" => PropertyVerdict::Skipped,
        // SOUNDNESS: an outcome outside the vocabulary is read as `unknown`, never as `holds`:
        // the object under-claims. Pinned by `an_outcome_outside_the_vocabulary_is_unknown`.
        _ => PropertyVerdict::Unknown,
    }
}

fn present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

impl RunVerdict {
    /// Build the object from the JSON `report` a verb prints and what the caller declared.
    /// Pure: no I/O, no clock, no engine.
    pub fn derive(report: &Value, declared: &DeclaredInputs) -> RunVerdict {
        let mut counts = RunCounts::default();
        let mut lists_properties = false;
        let mut counterexample = None;
        let mut first_undecided: Option<String> = None;
        // For the strict reading: the rows that hold, with their formula, and the violated ones.
        let mut holding: Vec<(String, Option<&str>)> = Vec::new();
        let mut violated: Vec<(String, Option<&str>)> = Vec::new();
        for (list, outcome_key, witness_keys) in PROPERTY_LISTS {
            let Some(entries) = report.get(*list).and_then(Value::as_array) else {
                continue;
            };
            lists_properties = true;
            for (i, entry) in entries.iter().enumerate() {
                let outcome = entry
                    .get(*outcome_key)
                    .and_then(Value::as_str)
                    .map(parse_outcome)
                    .unwrap_or(PropertyVerdict::Unknown);
                counts.found += 1;
                match outcome {
                    PropertyVerdict::Holds => {
                        counts.holds += 1;
                        holding.push((
                            entry_name(entry),
                            entry.get("formula").and_then(Value::as_str),
                        ));
                    }
                    PropertyVerdict::Violated => {
                        counts.violated += 1;
                        violated.push((
                            entry_name(entry),
                            entry.get("formula").and_then(Value::as_str),
                        ));
                        if counterexample.is_none() {
                            counterexample = witness_keys
                                .iter()
                                .find(|k| present(entry.get(**k)))
                                .map(|k| format!("{list}[{i}].{k}"));
                        }
                    }
                    PropertyVerdict::Unknown | PropertyVerdict::Skipped => {
                        if outcome == PropertyVerdict::Unknown {
                            counts.unknown += 1;
                        } else {
                            counts.skipped += 1;
                        }
                        if first_undecided.is_none() {
                            first_undecided = Some(undecided_line(entry, outcome));
                        }
                    }
                }
            }
        }
        counts.unsupported = report
            .get("unsupported")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);

        let realizable = report.get("realizable").and_then(Value::as_bool);
        let reported = report
            .get("outcome")
            .and_then(Value::as_str)
            .map(parse_outcome);
        // A report with no property list is one property: its own `outcome`.
        if !lists_properties {
            let single = reported.or(realizable.map(|r| {
                if r {
                    PropertyVerdict::Holds
                } else {
                    PropertyVerdict::Violated
                }
            }));
            if let Some(outcome) = single {
                counts.found = 1;
                match outcome {
                    PropertyVerdict::Holds => counts.holds = 1,
                    PropertyVerdict::Violated => counts.violated = 1,
                    PropertyVerdict::Unknown => counts.unknown = 1,
                    PropertyVerdict::Skipped => counts.skipped = 1,
                }
                if outcome == PropertyVerdict::Violated {
                    counterexample = TOP_LEVEL_COUNTEREXAMPLES
                        .iter()
                        .find(|k| present(report.get(**k)))
                        .map(|k| (*k).to_string());
                }
            }
        }

        let folded = if counts.violated > 0 {
            PropertyVerdict::Violated
        } else if counts.found == 0 || counts.unknown + counts.skipped + counts.unsupported > 0 {
            PropertyVerdict::Unknown
        } else {
            PropertyVerdict::Holds
        };
        // `context eval --sanity` with no formula checks the model, not a formula: its documented
        // run-level `outcome` is the sanity check's, and it is what was asked for.
        let sanity_only = counts.found == 0 && present(report.get("sanity"));
        let nothing_found =
            counts.found == 0 && counts.unsupported == 0 && !sanity_only && realizable.is_none();
        let outcome = match reported {
            // Rule 1 before rule 3: a verb that lists properties and found none did not pass,
            // whatever a run-level fold over the empty list says.
            _ if nothing_found => PropertyVerdict::Unknown,
            // Rule 3: the report's own run-level outcome wins, except that a single-property
            // `skipped` stays `skipped`.
            Some(reported) => reported,
            None => folded,
        };

        let reason = match outcome {
            PropertyVerdict::Holds | PropertyVerdict::Violated => None,
            _ if nothing_found => Some(NO_PROPERTIES_FOUND.to_string()),
            _ if !lists_properties => Some(
                // A verdict withheld where it was computed says so in a note of its own, and
                // that is the reason: an engine's abstention beside it is not why the run is
                // `unknown`.
                withheld_note(report)
                    .or_else(|| {
                        TOP_LEVEL_REASONS
                            .iter()
                            .find_map(|k| report.get(*k).and_then(Value::as_str))
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| {
                        "the run did not decide the property; the report's notes say why"
                            .to_string()
                    }),
            ),
            _ if counts.unknown + counts.skipped + counts.unsupported == 0 => Some(
                // Every listed property holds and the report's run-level outcome does not: the
                // sanity check of `context eval`.
                "every property holds and the report's own run-level outcome does not: its \
                 sanity check is not clean"
                    .to_string(),
            ),
            _ => {
                let mut text = format!(
                    "{} of {} properties not decided: {} unknown, {} skipped; {} assertion(s) \
                     not translated",
                    counts.unknown + counts.skipped,
                    counts.found,
                    counts.unknown,
                    counts.skipped,
                    counts.unsupported
                );
                if let Some(first) = &first_undecided {
                    text.push_str("; first: ");
                    text.push_str(first);
                }
                Some(text)
            }
        };

        let exhaustive = matches!(outcome, PropertyVerdict::Holds | PropertyVerdict::Violated);
        let (strict_outcome, strict_reason) = strict_reading(
            outcome,
            declared,
            &StrictRows {
                lists_properties,
                holding: &holding,
                violated: &violated,
                from_free_start: &free_start_violations(report),
                tied_not_declared: note_summary(
                    report,
                    &[
                        crate::adapter::btor2::held_in_reset::RESET_TIED_NOT_DECLARED,
                        crate::adapter::btor2::held_in_reset::DECLARED_RESET_LOADS_NOTHING,
                    ],
                ),
                stopped_by_ties: note_summary(
                    report,
                    &[crate::adapter::btor2::stopped_by_ties::STOPPED_BY_TIES],
                )
                .filter(|_| {
                    // A note that names none has nothing that could be accepted.
                    let stopped = stopped_registers(report);
                    stopped.is_empty()
                        || stopped
                            .iter()
                            .any(|name| !declared.accept_stopped.contains(name))
                })
                // A question about the ties that was not answered is withheld too.
                .or_else(|| {
                    note_summary(
                        report,
                        &[crate::adapter::btor2::stopped_by_ties::STOPPED_NOT_DECIDED],
                    )
                }),
                controller_not_shown: note_summary(
                    report,
                    &[
                        crate::context::NOTE_CONTROLLER_DOES_NOT_ENFORCE,
                        crate::context::NOTE_CONTROLLER_NOT_CHECKED,
                    ],
                ),
                no_legal_input: report
                    .get(NO_LEGAL_INPUT)
                    .and_then(Value::as_str)
                    .map(str::to_string),
                caveats: &soundness_caveats(report),
            },
        );
        RunVerdict {
            outcome,
            reason,
            strict_outcome,
            strict_reason,
            // SOUNDNESS: the object says `realizable` only where the run decided it, so a
            // synthesis that gave no answer (the report's `outcome: unknown` beside its
            // `realizable: false`) is never read as "no controller exists". Cases: every
            // outcome x both values, in `synthesis_maps_realizable_and_carries_it`.
            realizable: realizable.filter(|r| {
                outcome
                    == if *r {
                        PropertyVerdict::Holds
                    } else {
                        PropertyVerdict::Violated
                    }
            }),
            counts,
            assumptions: assumptions_of(report, declared),
            exhaustive,
            bound: if exhaustive { None } else { declared.bound },
            counterexample: (outcome == PropertyVerdict::Violated)
                .then_some(counterexample)
                .flatten(),
            counterexample_model: (outcome == PropertyVerdict::Violated
                && soundness_caveats(report)
                    .iter()
                    .any(|(kind, _)| MERGED_CLOCK_NOTE_KINDS.contains(&kind.as_str())))
            .then(|| MERGED_CLOCK_MODEL.to_string()),
            notes: caveat_notes(report)
                .into_iter()
                .chain(accepted_and_not_stopped(report, declared))
                .collect(),
            tool: Some(ToolIdentity::current()),
        }
    }

    /// Attach the object to `report` under [`VERDICT_KEY`] and return it. A report that is not a
    /// JSON object (an error body that is a string) is left alone and `None` is returned.
    pub fn attach(report: &mut Value, declared: &DeclaredInputs) -> Option<RunVerdict> {
        if !report.is_object() {
            return None;
        }
        let verdict = RunVerdict::derive(report, declared);
        // `RunVerdict` holds strings, numbers and booleans only, so serialisation cannot fail;
        // were it to, the report goes out as it was and the caller is told there is no object.
        let value = serde_json::to_value(&verdict).ok()?;
        report[VERDICT_KEY] = value;
        Some(verdict)
    }

    /// The line a text surface leads with: the outcome, then the reason when there is one. An
    /// `unknown` or `skipped` run is never presented as a success. A `violated` whose
    /// counterexample is a run of the merged-clock model says so (mununu#1467).
    pub fn headline(&self) -> String {
        if self.counterexample_model.as_deref() == Some(MERGED_CLOCK_MODEL) {
            return format!(
                "{}: the counterexample is a run of the model in which every clock ticks \
                 together, not shown to be a run of the design",
                self.outcome.as_str()
            );
        }
        match (&self.reason, self.realizable) {
            (Some(reason), _) => format!("{}: {reason}", self.outcome.as_str()),
            (None, Some(realizable)) => format!(
                "{}: a controller {}",
                self.outcome.as_str(),
                if realizable {
                    "exists"
                } else {
                    "does not exist"
                }
            ),
            (None, None) => self.outcome.as_str().to_string(),
        }
    }
}

/// The report `text` (one JSON object) with the object as its LAST member, every byte the report
/// already had left where it was: a typed report keeps its member order and its numbers their
/// spelling. `None` when `text` is not a JSON object.
pub fn splice_into(text: &str, verdict: &RunVerdict, pretty: bool) -> Option<String> {
    let trimmed = text.trim_end();
    let body = trimmed.strip_suffix('}')?.trim_end();
    if !body.trim_start().starts_with('{') {
        return None;
    }
    let empty = body.trim_start() == "{";
    let comma = if empty { "" } else { "," };
    if pretty {
        let member = serde_json::to_string_pretty(verdict)
            .ok()?
            .replace('\n', "\n  ");
        Some(format!("{body}{comma}\n  \"{VERDICT_KEY}\": {member}\n}}"))
    } else {
        let member = serde_json::to_string(verdict).ok()?;
        Some(format!("{body}{comma}\"{VERDICT_KEY}\":{member}}}"))
    }
}

/// The name a report gives a property entry.
fn entry_name(entry: &Value) -> String {
    ["name", "formula_name", "property", "source_id", "index"]
        .iter()
        .find_map(|k| match entry.get(*k) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "(unnamed)".to_string())
}

/// `name: detail` of an undecided entry, for the run's reason.
fn undecided_line(entry: &Value, outcome: PropertyVerdict) -> String {
    let name = entry_name(entry);
    let why = ["detail", "reason"]
        .iter()
        .find_map(|k| entry.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty());
    match why {
        Some(why) => format!("{name} is {}: {why}", outcome.as_str()),
        None => format!("{name} is {}", outcome.as_str()),
    }
}

fn assumptions_of(report: &Value, declared: &DeclaredInputs) -> RunAssumptions {
    let (resets, start_condition) = match &declared.resets {
        None => (
            ResetAssumption::Undeclared(ResetMarker::NotApplicable),
            StartCondition::ModelInitialStates,
        ),
        Some(entries) if entries.is_empty() => (
            ResetAssumption::Undeclared(ResetMarker::NoneDeclared),
            StartCondition::DesignInitialValues,
        ),
        Some(entries) => (
            ResetAssumption::Declared(entries.iter().map(|e| declared_reset(e)).collect()),
            StartCondition::PostResetOfDeclaredResets,
        ),
    };
    // The report's own `pins` (the recoverability verbs echo them) are the ones the run applied;
    // the caller's are the fallback for a report that does not echo them.
    let reported_pins: Vec<String> = report
        .get("pins")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    // The report's own list (`sv verify-auto`), or, on a verb whose report has none, the
    // assumptions its `assumptions-applied` note names (mununu#1468: the recoverability
    // verbs apply an assumption by tying the inputs it holds).
    let assumes = report
        .get("assumptions")
        .and_then(|a| a.get("applied"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| {
            typed_notes(report)
                .filter(|o| {
                    o.get("kind").and_then(Value::as_str)
                        == Some(crate::adapter::sv_verify::ASSUMPTIONS_APPLIED)
                })
                .filter_map(|o| o.get("items").and_then(Value::as_array))
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        });
    RunAssumptions {
        resets,
        pins: if reported_pins.is_empty() {
            declared.pins.clone()
        } else {
            reported_pins
        },
        start_condition,
        assumes,
        accepted_stopped: declared
            .accept_stopped
            .iter()
            .filter(|name| stopped_registers(report).contains(name))
            .cloned()
            .collect(),
    }
}

/// `SIGNAL=low|high` as written by the caller. The verb has already parsed the entry with
/// [`crate::adapter::slang::verify_auto::parse_reset_declaration`] and refused a malformed one,
/// so this only splits; an entry with no `=` keeps its text as the signal with the level it was
/// given, never a guessed one.
fn declared_reset(entry: &str) -> DeclaredReset {
    match entry.split_once('=') {
        Some((signal, level)) => DeclaredReset {
            signal: signal.trim().to_string(),
            active: level.trim().to_ascii_lowercase(),
        },
        None => DeclaredReset {
            signal: entry.trim().to_string(),
            active: String::new(),
        },
    }
}

/// The kinds of the notes that say a verdict was withheld where it was computed, and why. The
/// summary of the first one is the reason of a single-property run that is `unknown`.
pub const WITHHELD_NOTE_KINDS: &[&str] = &[
    crate::adapter::btor2::held_in_reset::HELD_IN_RESET,
    // mununu#1468 — an `assume` of the source the verb did not apply.
    crate::adapter::sv_verify::ASSUMPTIONS_NOT_APPLIED,
];

/// The note kind of a `violated` row that reads a register with no start value
/// (`sv verify-auto`, [`crate::adapter::slang::verify_auto`]).
pub const VIOLATED_FROM_FREE_START: &str = "violated-from-free-start";

/// The typed notes of `report`, from every list of [`NOTE_LISTS`].
fn typed_notes(report: &Value) -> impl Iterator<Item = &serde_json::Map<String, Value>> {
    NOTE_LISTS
        .iter()
        .filter_map(|key| report.get(*key).and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_object)
}

/// The notes of `report` at level `soundness-caveat`, as `(kind, summary)`, in the report's
/// order, each kind once.
fn soundness_caveats(report: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for o in typed_notes(report) {
        if o.get("level").and_then(Value::as_str) != Some(SOUNDNESS_CAVEAT) {
            continue;
        }
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("note");
        if out.iter().any(|(k, _)| k == kind) {
            continue;
        }
        let summary = o.get("summary").and_then(Value::as_str).unwrap_or("");
        out.push((kind.to_string(), summary.to_string()));
    }
    out
}

fn withheld_note(report: &Value) -> Option<String> {
    note_summary(report, WITHHELD_NOTE_KINDS)
}

/// The registers the ties of the run stop, by name: the items of the report's
/// `stopped-by-ties` note (mununu#1510).
fn stopped_registers(report: &Value) -> Vec<String> {
    typed_notes(report)
        .filter(|o| {
            o.get("kind").and_then(Value::as_str)
                == Some(crate::adapter::btor2::stopped_by_ties::STOPPED_BY_TIES)
        })
        .filter_map(|o| o.get("items").and_then(Value::as_array))
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// A line of [`RunVerdict::notes`] for the names of `--accept-stopped` that no tie of the run
/// stops: a misspelt name accepts nothing, and is said with the names it could have been.
fn accepted_and_not_stopped(report: &Value, declared: &DeclaredInputs) -> Option<String> {
    let stopped = stopped_registers(report);
    let idle: Vec<&str> = declared
        .accept_stopped
        .iter()
        .filter(|name| !stopped.contains(name))
        .map(String::as_str)
        .collect();
    if idle.is_empty() {
        return None;
    }
    let named = |names: &[String]| {
        if names.is_empty() {
            "none".to_string()
        } else {
            format!("`{}`", names.join("`, `"))
        }
    };
    Some(format!(
        "accept-stopped: `{}` (`--accept-stopped`, API `accept_stopped`) accepts nothing: no \
         property that holds depends on a register of that name that this run's ties stop. The \
         registers it could name: {}",
        idle.join("`, `"),
        named(&stopped)
    ))
}

/// The summary of the first typed note of `report` whose kind is one of `kinds`.
fn note_summary(report: &Value, kinds: &[&str]) -> Option<String> {
    typed_notes(report)
        .find(|o| {
            o.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| kinds.contains(&k))
        })
        .and_then(|o| o.get("summary").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The note kind of a single-property verb whose property reads storage with no start value
/// (the recoverability verbs, mununu#1468): the fact, whatever the verdict.
pub const PROPERTY_READS_FREE_START: &str =
    crate::adapter::btor2::reset_init::PROPERTY_READS_FREE_START;

/// The properties a [`VIOLATED_FROM_FREE_START`] note is about; `None` in the list for a note
/// about the run's one property, which is also what a [`PROPERTY_READS_FREE_START`] note is.
fn free_start_violations(report: &Value) -> Vec<Option<String>> {
    typed_notes(report)
        .filter(|o| {
            matches!(
                o.get("kind").and_then(Value::as_str),
                Some(VIOLATED_FROM_FREE_START | PROPERTY_READS_FREE_START)
            )
        })
        .map(|o| {
            o.get("property")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// Whether `formula` (μ-calculus, as a report prints it) is a universal safety assertion: "at
/// every reachable state, ψ" (`nu X. (ψ && [] X)`), where ψ has no `<>`, no least fixpoint, and
/// negation over conditions only. A formula that does not parse is not one.
// SOUNDNESS: a `holds` of such a formula with the reset a free input carries over to the design
// after reset. With the reset free, the run that asserts it and then holds it inactive is a run
// of the model, so every state the design reaches after reset is a reachable state of the
// model, and the moves it has there with the reset held inactive are among the model's moves;
// ψ, which only speaks of every move, holds at each. It does not carry over for a formula that
// needs a move to exist (`<>`), for an eventuality (`mu`: the model may have met it before the
// reset), or for a statement about the first state only (no outer `nu … && [] X`: the state
// after reset is not the design's initial values). Cases and the test that pins them:
// `x1410_only_at_every_reachable_state_is_a_universal_safety_assertion`.
pub fn is_universal_safety(formula: &str) -> bool {
    use crate::mu_calculus::{Formula, ModalKind, Node, NodeId};
    fn universal(f: &Formula, id: NodeId, negated: bool) -> bool {
        match f.node(id) {
            Node::True | Node::False | Node::Predicate(_) => true,
            Node::Variable(_) => !negated,
            Node::Not(a) => universal(f, *a, true),
            Node::And(a, b) | Node::Or(a, b) => {
                universal(f, *a, negated) && universal(f, *b, negated)
            }
            Node::Modal {
                kind: ModalKind::Box,
                guard,
                target,
            } => {
                !negated
                    && *guard == crate::mu_calculus::Guard::default()
                    && universal(f, *target, false)
            }
            Node::Modal {
                kind: ModalKind::Diamond,
                ..
            }
            | Node::Mu { .. } => false,
            Node::Nu { body, .. } => !negated && universal(f, *body, false),
        }
    }
    let Ok(f) = crate::mu_calculus::parser::parse(formula) else {
        return false;
    };
    let Node::Nu { var, body } = f.node(f.root()) else {
        return false;
    };
    let Node::And(a, b) = f.node(*body) else {
        return false;
    };
    let steps = |id: NodeId| {
        matches!(
            f.node(id),
            Node::Modal { kind: ModalKind::Box, guard, target }
                if *guard == crate::mu_calculus::Guard::default()
                    && matches!(f.node(*target), Node::Variable(v) if v == var)
        )
    };
    (steps(*a) || steps(*b)) && universal(&f, f.root(), false)
}

/// What [`strict_reading`] needs of the report's rows.
struct StrictRows<'a> {
    lists_properties: bool,
    /// The rows that hold: name and formula.
    holding: &'a [(String, Option<&'a str>)],
    /// The rows that are violated: name and formula.
    violated: &'a [(String, Option<&'a str>)],
    /// [`free_start_violations`].
    from_free_start: &'a [Option<String>],
    /// The summary of the report's `reset-tied-not-declared` or `declared-reset-loads-nothing`
    /// note, when it has one (mununu#1431, mununu#1486).
    tied_not_declared: Option<String>,
    /// The summary of the report's `stopped-by-ties` note, when it lists a register the caller
    /// did not accept (mununu#1510).
    stopped_by_ties: Option<String>,
    /// The summary of the report's `controller-does-not-enforce` or `controller-not-checked`
    /// note, when it has one (mununu#1433, mununu#1420).
    controller_not_shown: Option<String>,
    /// The report's [`NO_LEGAL_INPUT`] member, when it has one.
    no_legal_input: Option<String>,
    /// [`soundness_caveats`]: the report's notes at level `soundness-caveat`, `(kind, summary)`.
    caveats: &'a [(String, String)],
}

/// The member of a game's report that says its win rests on a state where the environment has no
/// legal input, or that this could not be checked (`btor2 game`, mununu#1537). Its text is the
/// reason of the strict reading.
pub const NO_LEGAL_INPUT: &str = "no_legal_input";

/// The value of [`RunVerdict::counterexample_model`] under merged clock domains.
pub const MERGED_CLOCK_MODEL: &str = "merged-clock-model";

/// The kinds of the notes a lift under `--merge-clock-domains` carries when the clocks of the
/// model are not the design's: the merge itself, and each kind of clock the model cannot
/// follow (`CLOCK_ROOT_NOTE_KINDS` of `sv verify-auto`).
pub const MERGED_CLOCK_NOTE_KINDS: &[&str] = &[
    "clock-domains-merged",
    "clock-rooted-at-black-box",
    "clock-undriven",
    "clock-constant",
    "clock-multi-driven",
];

/// mununu#1467 — what a note at level `soundness-caveat` means for the strict reading of a
/// `holds` beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaveatReading {
    /// The model lacks runs the design has (clocks that only tick together, storage past the
    /// end of a memory): no `holds` is a result about the design.
    NoPassTransfers,
    /// The model has every run of the design and more (a net or a module cut to free values,
    /// an assumption that was not applied): a `holds` that speaks of every run transfers, one
    /// that needs some run to exist does not. Dually (mununu#1484), a `violated` transfers
    /// only when it says that no run exists ([`fails_only_for_lack_of_a_run`]: an unreached
    /// `cover`); a counterexample run may be one of the runs the design does not have.
    OnlyAPassAboutEveryRunTransfers,
    /// The rows the note is about are `unknown` where the verdict is computed: no `holds` is
    /// left for the strict reading to withdraw.
    WithheldWhereComputed,
    /// The note has a row of its own in [`strict_reading`]'s table.
    OwnRule,
}

/// mununu#1467 — every note kind a report can carry at level `soundness-caveat`, with its
/// reading. The one table: a kind that is not here is read as
/// [`CaveatReading::NoPassTransfers`], so a new caveat withdraws the strict `holds` until it
/// says here what it is.
///
/// | kind | what its text says of a pass | reading |
/// |---|---|---|
/// | `clock-domains-merged` | "a HOLDS does not transfer" / "neither verdict transfers" | no pass transfers |
/// | `clock-rooted-at-black-box`, `clock-undriven`, `clock-constant`, `clock-multi-driven` | the model ticks a clock the design does not drive that way | no pass transfers |
/// | `memory-past-the-end` (at this level) | "can make a property hold that the design need not satisfy" | no pass transfers |
/// | `control-slice`, `blackbox-cut` | an over-approximation: a result about every run transfers, one that needs a run to exist may rest on a free value | only a pass about every run |
/// | `dropped-immediate-assume` | "an existential or branching HOLDS does not transfer" | only a pass about every run |
/// | `dropped-assume` (mununu#1484) | the rows were judged without an `assume` of the source: on runs the assumption excludes | only a pass about every run |
/// | `disable-iff-never-enabled`, `held-in-reset`, `portfolio-soundness-alarm`, `portfolio-rescue-contradiction` | the row is `unknown` already | withheld where computed |
/// | `assumptions-not-applied` (mununu#1468) | the verb reports `unknown`, both directions: "no verdict is given" | withheld where computed |
/// | `controller-does-not-enforce` | mununu#1433, mununu#1471: a current run withholds the controller and reports `unknown` | its own row |
/// | `controller-not-checked` (a scope caveat today; listed so that its reading does not depend on its level) | mununu#1420: the controller returned was not checked on the plant composed with it | its own row |
pub const SOUNDNESS_CAVEAT_READINGS: &[(&str, CaveatReading)] = &[
    ("clock-domains-merged", CaveatReading::NoPassTransfers),
    ("clock-rooted-at-black-box", CaveatReading::NoPassTransfers),
    ("clock-undriven", CaveatReading::NoPassTransfers),
    ("clock-constant", CaveatReading::NoPassTransfers),
    ("clock-multi-driven", CaveatReading::NoPassTransfers),
    ("memory-past-the-end", CaveatReading::NoPassTransfers),
    (
        "control-slice",
        CaveatReading::OnlyAPassAboutEveryRunTransfers,
    ),
    (
        "blackbox-cut",
        CaveatReading::OnlyAPassAboutEveryRunTransfers,
    ),
    (
        "dropped-immediate-assume",
        CaveatReading::OnlyAPassAboutEveryRunTransfers,
    ),
    // mununu#1484 — `sv verify-auto` judged its rows without an `assume` of the source it
    // could not apply ([`crate::adapter::slang::verify_auto::DROPPED_ASSUME`]).
    (
        crate::adapter::slang::verify_auto::DROPPED_ASSUME,
        CaveatReading::OnlyAPassAboutEveryRunTransfers,
    ),
    (
        "disable-iff-never-enabled",
        CaveatReading::WithheldWhereComputed,
    ),
    ("held-in-reset", CaveatReading::WithheldWhereComputed),
    (
        "portfolio-soundness-alarm",
        CaveatReading::WithheldWhereComputed,
    ),
    (
        "portfolio-rescue-contradiction",
        CaveatReading::WithheldWhereComputed,
    ),
    // mununu#1468 — the verbs that take their property from the request give no verdict an
    // `assume` of the source they did not apply could change ([`WITHHELD_NOTE_KINDS`]); a
    // `holds` of `sv verify-liveness` proved without it carries the note as a scope caveat.
    (
        crate::adapter::sv_verify::ASSUMPTIONS_NOT_APPLIED,
        CaveatReading::WithheldWhereComputed,
    ),
    ("controller-does-not-enforce", CaveatReading::OwnRule),
    // A controller returned unchecked (an objective the check does not read): read by kind,
    // at any level.
    ("controller-not-checked", CaveatReading::OwnRule),
];

/// The reading of a soundness caveat of kind `kind` ([`SOUNDNESS_CAVEAT_READINGS`]).
pub fn caveat_reading(kind: &str) -> CaveatReading {
    SOUNDNESS_CAVEAT_READINGS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or(CaveatReading::NoPassTransfers, |(_, reading)| *reading)
}

/// Whether a `holds` of `formula` is a statement about every run of the model: no `<>`
/// modality, and negation on the atoms only (a negated `[]` is a `<>`). Such a pass transfers
/// from a model that has every run of the design and more.
pub fn speaks_of_every_run(formula: &str) -> bool {
    use crate::mu_calculus::{ModalKind, Node, NodeId};
    fn every_run(f: &crate::mu_calculus::Formula, id: NodeId, negated: bool) -> bool {
        match f.node(id) {
            Node::True | Node::False | Node::Predicate(_) | Node::Variable(_) => true,
            Node::Not(inner) => every_run(f, *inner, !negated),
            Node::And(a, b) | Node::Or(a, b) => {
                every_run(f, *a, negated) && every_run(f, *b, negated)
            }
            Node::Modal { kind, target, .. } => {
                (*kind == ModalKind::Box) != negated && every_run(f, *target, negated)
            }
            Node::Mu { body, .. } | Node::Nu { body, .. } => !negated && every_run(f, *body, false),
        }
    }
    crate::mu_calculus::parser::parse(formula).is_ok_and(|f| every_run(&f, f.root(), false))
}

/// mununu#1484 — whether a `violated` of `formula` says that NO run of the model does
/// something: the formula only asks for some run to exist (`<>` modalities and fixpoints, no
/// `[]`, negation on the atoms only: a `cover`, an `EF`). Its violation is "no run reaches
/// this", a statement about every run, so it transfers from a model that has every run of the
/// design and more. The violation of any other formula is shown by a run, which the design
/// may not have.
// SOUNDNESS: for such a formula φ and models M ⊆ M' (every run of M is a run of M'), φ is
// monotone in the set of runs (it has existential modalities only), so M' ⊭ φ gives M ⊭ φ. A
// formula that does not parse is not one. Cases:
// `x1484_a_violated_on_a_model_with_more_runs_than_the_design_is_a_strict_unknown`.
pub fn fails_only_for_lack_of_a_run(formula: &str) -> bool {
    use crate::mu_calculus::{ModalKind, Node, NodeId};
    fn some_run(f: &crate::mu_calculus::Formula, id: NodeId, negated: bool) -> bool {
        match f.node(id) {
            Node::True | Node::False | Node::Predicate(_) | Node::Variable(_) => true,
            Node::Not(inner) => some_run(f, *inner, !negated),
            Node::And(a, b) | Node::Or(a, b) => {
                some_run(f, *a, negated) && some_run(f, *b, negated)
            }
            Node::Modal { kind, target, .. } => {
                (*kind == ModalKind::Diamond) != negated && some_run(f, *target, negated)
            }
            Node::Mu { body, .. } | Node::Nu { body, .. } => !negated && some_run(f, *body, false),
        }
    }
    crate::mu_calculus::parser::parse(formula).is_ok_and(|f| some_run(&f, f.root(), false))
}

/// mununu#1410 — the strict reading of a run's outcome, and the reason when it differs. The one
/// place the ruling of 2026-12-30 (part 1) lives:
///
/// | the run | `outcome` | `strict_outcome` |
/// |---|---|---|
/// | not RTL | any | the same |
/// | RTL, a reset declared | `violated`, every violated property noted [`VIOLATED_FROM_FREE_START`] (mununu#1448), or the run's one property noted [`PROPERTY_READS_FREE_START`] (mununu#1468) | `unknown` |
/// | RTL, a reset declared | anything else | the same |
/// | RTL, no reset declared | `holds`, every property a universal safety assertion | `holds` |
/// | RTL, no reset declared | `holds`, some property that holds is not one | `unknown` |
/// | RTL, no reset declared | `violated`, every violated property noted [`VIOLATED_FROM_FREE_START`], or the run's one property noted [`PROPERTY_READS_FREE_START`] | `unknown` |
/// | RTL, no reset declared | `violated` otherwise | `violated` |
/// | RTL, no reset declared | `unknown`, `skipped` | the same |
/// | any, with a `reset-tied-not-declared` note (mununu#1431) | `holds` | `unknown` |
/// | any, with a `declared-reset-loads-nothing` note (mununu#1486, the ruling of 2026-12-31) | `holds` | `unknown` |
/// | synthesis, with a `controller-does-not-enforce` or `controller-not-checked` note (mununu#1433, mununu#1420) | `holds` | `unknown` |
/// | a game whose report has [`NO_LEGAL_INPUT`] (mununu#1537, the ruling of 2027-01-01) | `holds`, and `violated` under `--fault`, where the winner is the attacker | `unknown` |
/// | any, with a soundness caveat under which no pass transfers (mununu#1467, [`CaveatReading::NoPassTransfers`]: `--merge-clock-domains`) | `holds` | `unknown` |
/// | RTL, with a soundness caveat under which only a pass about every run transfers ([`CaveatReading::OnlyAPassAboutEveryRunTransfers`]: a cut) | `holds`, some property that holds needs a run to exist | `unknown` |
/// | any, under a caveat under which no pass transfers | `violated` | `violated`; under merged clocks the object says the trace is one of the merged model ([`RunVerdict::counterexample_model`]) |
/// | RTL, with a soundness caveat under which only a pass about every run transfers (mununu#1484: `--cutpoint`, a black box, an `assume` of the source that was not applied) | `violated`, some violated property has a counterexample run (it is not an unreached `cover`, [`fails_only_for_lack_of_a_run`]) | `unknown`: the run may be one the design does not have |
/// | the same | `violated`, every violated property is an unreached `cover` or `EF` | `violated` |
///
/// A reset tied with a pin is not a declaration: `resets` is what counts. A pin that holds the
/// design in reset is caught where the verdict is computed, on every surface. A pin that holds
/// a reset of the design at its running level, on a register whose start value that reset
/// would replace, is the `reset-tied-not-declared` row: the report's note is the reason.
///
/// The synthesis row: a synthesis that answers `holds` beside a controller that is not shown to
/// enforce the objective. `controller-not-checked`: the controller returned was not checked
/// on the plant composed with it (an objective the check does not read: a controllable
/// diamond, a negated controllable box; a composition past the check's size). `outcome` stays
/// `holds`, because it answers "does a controller exist" by the game alone; a caller that asks
/// for no caveat is asking for a controller it can use, and the run did not show one (the
/// maintainer's ruling of 2026-12-30). `controller-does-not-enforce` beside `holds` is the
/// shape of a report written before mununu#1471, where a controller that failed its check was
/// still returned; a current run withholds it and its outcome is `unknown` already.
// SOUNDNESS: the reading only ever turns `holds` or `violated` into `unknown`, so it cannot
// report a property the design violates as holding. The one row it keeps as `holds` with no
// reset declared is the universal safety assertion, by the argument at [`is_universal_safety`].
// Under a declared reset the start set over-approximates the post-reset states
// (`reset_init::inject_reset_init`), so a `holds` is kept and a `violated` that reads a
// register left at any value is not. Cases: verb x declaration x property class x outcome, in
// `x1410_the_strict_reading_for_every_verb_declaration_class_and_outcome`; the declared-reset
// row in `x1448_a_violated_from_a_register_the_declared_reset_leaves_open_is_a_strict_unknown`;
// the rows of a reset tied and not declared and of a declared reset that loads nothing in
// `x1431_a_holds_beside_a_reset_tied_and_not_declared_is_a_strict_unknown`, the
// synthesis row in
// `x1433_a_realizable_beside_a_controller_that_does_not_enforce_is_a_strict_unknown`; the
// caveat rows (every kind of [`SOUNDNESS_CAVEAT_READINGS`] and an unlisted one x every verb x
// every outcome) in `x1467_a_holds_under_a_caveat_that_says_it_does_not_transfer_is_a_strict_unknown`;
// the `violated` row of a model with more runs than the design (every such kind x every verb
// x a universal and an existential row) in
// `x1484_a_violated_on_a_model_with_more_runs_than_the_design_is_a_strict_unknown`; the game
// row (both outcomes x a reset declared or not) in
// `x1537_a_win_over_an_environment_with_no_legal_input_is_a_strict_unknown`, and against an
// enumeration of drawn games in `x1537_whoever_breaks_a_constraint_loses`.
fn strict_reading(
    outcome: PropertyVerdict,
    declared: &DeclaredInputs,
    rows: &StrictRows<'_>,
) -> (PropertyVerdict, Option<String>) {
    let same = (outcome, None);
    // mununu#1431 — a tie that keeps the run out of a reset of the design, with a register
    // the property reads left at a start value that reset would replace
    // (`held_in_reset::tied_not_declared`). Whatever else is declared, a HOLDS of that run is
    // not a result about the design after reset: the runs that go through the reset are not
    // in it, and the argument at [`is_universal_safety`] needs them. mununu#1486 — the same
    // for a declared reset that resets nothing: the declaration removed the runs on which the
    // input has its other value, and gave no post-reset state for them. The ruling of
    // 2026-12-31 — not on a design with no registers: that note has a kind of its own
    // (`held_in_reset::DECLARED_RESET_NO_REGISTERS`), which is not read here, because there is
    // no state after reset for the run to have missed.
    if outcome == PropertyVerdict::Holds
        && let Some(reason) = &rows.tied_not_declared
    {
        return (PropertyVerdict::Unknown, Some(reason.clone()));
    }
    // mununu#1510 (the ruling of 2026-12-31) — a register the property depends on stops moving
    // because of what the caller tied, and moves without it: the HOLDS is about the design with
    // that register stopped. Not a statement about the design until the caller says that this is
    // the design meant, register by register (`--accept-stopped`). A `violated` is not touched:
    // its run is a run of the design with the inputs at the tied values. A `cover` that is hit
    // is not counted where the note is made: its witness is one too.
    if outcome == PropertyVerdict::Holds
        && let Some(reason) = &rows.stopped_by_ties
    {
        return (PropertyVerdict::Unknown, Some(reason.clone()));
    }
    // mununu#1433, mununu#1420 — realizable, and the controller the run returned is not shown
    // to enforce the objective (it failed the check, or was not checked): the strict reading
    // has no controller to stand on.
    if outcome == PropertyVerdict::Holds
        && let Some(reason) = &rows.controller_not_shown
    {
        return (PropertyVerdict::Unknown, Some(reason.clone()));
    }
    // mununu#1537 (the ruling of 2027-01-01) — a game won only because the constraints leave the
    // environment no legal input says something about the constraints, not about the design. The
    // winner is the controller, or under `--fault` the attacker: then the win is a `violated`.
    if matches!(outcome, PropertyVerdict::Holds | PropertyVerdict::Violated)
        && let Some(reason) = &rows.no_legal_input
    {
        return (PropertyVerdict::Unknown, Some(reason.clone()));
    }
    let listed = |names: &[&str]| {
        let shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        match names.len().saturating_sub(5) {
            0 => shown,
            more => format!("{shown} and {more} more"),
        }
    };
    // mununu#1467 (the ruling of 2026-12-30) — a `holds` computed on a model that lacks runs
    // the design has is not a result about the design, whatever the verb and whatever is
    // declared: the caveat is the reason.
    if outcome == PropertyVerdict::Holds
        && let Some((kind, summary)) = rows
            .caveats
            .iter()
            .find(|(kind, _)| caveat_reading(kind) == CaveatReading::NoPassTransfers)
    {
        return (
            PropertyVerdict::Unknown,
            Some(format!(
                "the `holds` was computed under the `{kind}` caveat of this report ({}): under \
                 it a `holds` of the model is not a result about the design, so the strict \
                 reading is `unknown`. The note's `detail` says what the caveat rests on and \
                 what in the request or the design changes it; a `violated` under the same \
                 caveat keeps its trace.",
                summary.trim_end_matches('.')
            )),
        );
    }
    let (Some(verb), Some(resets)) = (declared.verb, declared.resets.as_ref()) else {
        return same;
    };
    if verb.property == PropertyClass::NotRtl {
        return same;
    }
    // mununu#1467 — a model with every run of the design and more (a cut, an assumption that
    // was not applied): a `holds` that needs some run to exist may rest on a value the design
    // never produces.
    if outcome == PropertyVerdict::Holds
        && let Some((kind, summary)) = rows.caveats.iter().find(|(kind, _)| {
            caveat_reading(kind) == CaveatReading::OnlyAPassAboutEveryRunTransfers
        })
    {
        let needs_a_run: Option<String> = match verb.property {
            PropertyClass::UniversalSafety | PropertyClass::NotRtl => None,
            PropertyClass::NotUniversalSafety => {
                (!verb.pass_speaks_of_every_run).then(|| "the property".to_string())
            }
            PropertyClass::ByFormula => {
                let existential: Vec<&str> = rows
                    .holding
                    .iter()
                    .filter(|(_, formula)| !formula.is_some_and(speaks_of_every_run))
                    .map(|(name, _)| name.as_str())
                    .collect();
                if existential.is_empty() && rows.lists_properties {
                    None
                } else if existential.is_empty() {
                    Some("the property".to_string())
                } else {
                    Some(format!(
                        "{} of the {} that hold ({})",
                        existential.len(),
                        rows.holding.len(),
                        listed(&existential)
                    ))
                }
            }
        };
        if let Some(what) = needs_a_run {
            return (
                PropertyVerdict::Unknown,
                Some(format!(
                    "the `holds` was computed under the `{kind}` caveat of this report ({}), \
                     and {what} needs some run to exist (a `cover`, an `EF`, an `AG EF`): \
                     the model has runs the design may not have, and such a `holds` may rest \
                     on one of them, so the strict reading is `unknown`. The note's `detail` \
                     says what was left free and what in the request changes it.",
                    summary.trim_end_matches('.')
                )),
            );
        }
    }
    // mununu#1484 (the ruling of 2026-12-31) — the dual: on a model with every run of the
    // design and more, a counterexample is a run of the model, and may be one of the runs
    // the design does not have (a value a cut left free, a run an assumption that was not
    // applied forbids). Only a violation that says "no run reaches this" transfers.
    if outcome == PropertyVerdict::Violated
        && let Some((kind, summary)) = rows.caveats.iter().find(|(kind, _)| {
            caveat_reading(kind) == CaveatReading::OnlyAPassAboutEveryRunTransfers
        })
    {
        let rests_on_a_run: Option<String> = match verb.property {
            PropertyClass::NotRtl => None,
            PropertyClass::UniversalSafety | PropertyClass::NotUniversalSafety => {
                Some("the violation".to_string())
            }
            PropertyClass::ByFormula => {
                let with_a_run: Vec<&str> = rows
                    .violated
                    .iter()
                    .filter(|(_, formula)| !formula.is_some_and(fails_only_for_lack_of_a_run))
                    .map(|(name, _)| name.as_str())
                    .collect();
                if with_a_run.is_empty() && rows.lists_properties {
                    None
                } else if with_a_run.is_empty() {
                    Some("the violation".to_string())
                } else {
                    Some(format!(
                        "the violation of {} of the {} violated ({})",
                        with_a_run.len(),
                        rows.violated.len(),
                        listed(&with_a_run)
                    ))
                }
            }
        };
        if let Some(what) = rests_on_a_run {
            return (
                PropertyVerdict::Unknown,
                Some(format!(
                    "the `violated` was computed under the `{kind}` caveat of this report \
                     ({}), and {what} is shown by a run of the model: the model has runs the \
                     design may not have, and the counterexample may be one of them, so the \
                     strict reading is `unknown`. The note's `detail` says what was left free \
                     or not applied and what in the request changes it; the trace is in the \
                     report, to be checked against the design.",
                    summary.trim_end_matches('.')
                )),
            );
        }
    }
    // Whether every violation of the run is noted as reading a register that starts at any
    // value, and how the reason names them.
    let all_from_free_start = if rows.lists_properties {
        !rows.violated.is_empty()
            && rows.violated.iter().all(|(name, _)| {
                rows.from_free_start
                    .iter()
                    .any(|p| p.as_deref() == Some(name.as_str()))
            })
    } else {
        !rows.from_free_start.is_empty()
    };
    let which = {
        let names: Vec<&str> = rows
            .violated
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        if names.is_empty() {
            "the violation reads".to_string()
        } else {
            format!("every violated property ({}) reads", listed(&names))
        }
    };
    // The notes that name the storage: one per violated row on a verb that lists its
    // properties, the property's own on a verb that decides one (mununu#1468).
    let named_in = if rows.lists_properties {
        "The `violated-from-free-start` notes name the registers"
    } else {
        "The `property-reads-free-start` note names them"
    };
    if !resets.is_empty() {
        // mununu#1448 — under a declared reset the start state is the one the reset leaves
        // once the design has settled, and a register the reset phase cannot show at one
        // value starts at any: more start states than the design may have after reset.
        if outcome == PropertyVerdict::Violated && all_from_free_start {
            return (
                PropertyVerdict::Unknown,
                Some(format!(
                    "{which} a register the declared reset leaves at any value (it was \
                     applied until the design settled, and did not bring that register to one \
                     value): the counterexample may start from a state the design is never in \
                     after reset. {named_in}; \
                     reset them in the RTL, or pin the input that gates their reset (`--pin`, \
                     API `pins`), and run again."
                )),
            );
        }
        return same;
    }
    let remedy = if verb.declares_reset {
        "Declare the design's reset with `--reset SIGNAL=low|high` (API `resets`), the level \
         at which it is active, and run again."
            .to_string()
    } else {
        format!(
            "`{}` takes no reset declaration: a mununu limitation, nothing to change in the \
             design.",
            verb.cli
        )
    };
    match outcome {
        PropertyVerdict::Holds => {
            let what = match verb.property {
                PropertyClass::UniversalSafety | PropertyClass::NotRtl => return same,
                PropertyClass::NotUniversalSafety => "the property".to_string(),
                PropertyClass::ByFormula => {
                    let not_universal: Vec<&str> = rows
                        .holding
                        .iter()
                        .filter(|(_, formula)| !formula.is_some_and(is_universal_safety))
                        .map(|(name, _)| name.as_str())
                        .collect();
                    if not_universal.is_empty() && rows.lists_properties {
                        return same;
                    }
                    if not_universal.is_empty() {
                        "the property".to_string()
                    } else {
                        format!(
                            "{} of the {} that hold ({})",
                            not_universal.len(),
                            rows.holding.len(),
                            listed(&not_universal)
                        )
                    }
                }
            };
            (
                PropertyVerdict::Unknown,
                Some(format!(
                    "no reset declared, and {what} is not a universal safety assertion (\"at \
                     every reachable state, P\"): the `holds` is for the runs from the \
                     design's initial values with the reset a free input, which the \
                     environment may assert at any cycle, and it does not carry over to the \
                     design after reset. {remedy}"
                )),
            )
        }
        PropertyVerdict::Violated => {
            if !all_from_free_start {
                return same;
            }
            (
                PropertyVerdict::Unknown,
                Some(format!(
                    "no reset declared, and {which} a register that starts at any value: the \
                     counterexample may start from a state the reset never leaves the design \
                     in. {remedy}"
                )),
            )
        }
        PropertyVerdict::Unknown | PropertyVerdict::Skipped => same,
    }
}

/// The top-level members a report lists its notes under: `notes` (typed on `sv verify-auto`,
/// plain strings on the liveness, game and `context eval` reports), `lift_notes` (typed: what
/// the lift and the request decided, on the `sv` and `btor2` liveness and recoverability
/// reports) and `safety_cube_notes` (typed, with the source each is about: the `verify`
/// project's safety-cube pass). One table for every verb: a report has the lists of its own.
pub const NOTE_LISTS: &[&str] = &["notes", "lift_notes", "safety_cube_notes"];

/// The levels of a typed note that reach `verdict.notes`.
pub const CARRIED_LEVELS: &[&str] = &[SOUNDNESS_CAVEAT, SCOPE_CAVEAT];

/// The level of a note that says a verdict or an artifact is not what it suggests, as every
/// report spells it.
pub const SOUNDNESS_CAVEAT: &str = "soundness-caveat";

/// The level of a note that narrows what a verdict is about, as every report spells it.
pub const SCOPE_CAVEAT: &str = "scope-caveat";

/// The report's caveats, one line each, the same for every verb: from each of [`NOTE_LISTS`],
/// a typed note whose `level` is one of [`CARRIED_LEVELS`] as `kind: summary` (after its
/// source, when the note names one), and a plain string as it is. A typed note of any other
/// level, or of none, is not carried. A line is listed once.
fn caveat_notes(report: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in NOTE_LISTS {
        let Some(entries) = report.get(*key).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let line = match entry {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Object(o) => {
                    let level = o.get("level").and_then(Value::as_str);
                    if !level.is_some_and(|l| CARRIED_LEVELS.contains(&l)) {
                        continue;
                    }
                    let kind = o.get("kind").and_then(Value::as_str).unwrap_or("note");
                    let summary = o.get("summary").and_then(Value::as_str).unwrap_or("");
                    match o.get("source_id").and_then(Value::as_str) {
                        Some(source) if !source.is_empty() => {
                            format!("{source}: {kind}: {summary}")
                        }
                        _ => format!("{kind}: {summary}"),
                    }
                }
                _ => continue,
            };
            if !out.contains(&line) {
                out.push(line);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn derive(report: Value) -> RunVerdict {
        RunVerdict::derive(&report, &DeclaredInputs::not_rtl())
    }

    #[test]
    fn a_run_that_found_no_property_is_unknown_with_the_reason() {
        // mununu#1416: `properties: []` folds to a pass for a caller that asks "did all hold".
        let v = derive(json!({"properties": [], "unsupported": []}));
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
        assert_eq!(v.reason.as_deref(), Some(NO_PROPERTIES_FOUND));
        assert_eq!(v.counts, RunCounts::default());
        assert!(!v.exhaustive);
        // The same for every list a verb may report under, and for a run-level `outcome` folded
        // over the empty list.
        for list in ["properties", "results", "property_verdicts", "justice"] {
            let v = derive(json!({ list: [], "outcome": "holds" }));
            assert_eq!(v.outcome, PropertyVerdict::Unknown, "{list}");
            assert_eq!(v.reason.as_deref(), Some(NO_PROPERTIES_FOUND), "{list}");
        }
    }

    #[test]
    fn the_run_outcome_is_the_worst_of_the_properties() {
        let rows: &[(&[&str], usize, &str)] = &[
            (&["holds", "holds"], 0, "holds"),
            (&["holds", "unknown"], 0, "unknown"),
            (&["holds", "skipped"], 0, "unknown"),
            (&["holds"], 1, "unknown"),
            (&["holds", "unknown", "violated"], 0, "violated"),
            (&["skipped", "violated"], 2, "violated"),
            (&[], 1, "unknown"),
        ];
        for (outcomes, unsupported, want) in rows {
            let properties: Vec<Value> = outcomes
                .iter()
                .map(|o| json!({"name": "p", "outcome": o}))
                .collect();
            let unsupported: Vec<Value> = (0..*unsupported).map(|_| json!({"name": "u"})).collect();
            let v = derive(json!({"properties": properties, "unsupported": unsupported}));
            assert_eq!(v.outcome.as_str(), *want, "{outcomes:?} + {unsupported:?}");
            assert_eq!(
                v.reason.is_some(),
                !matches!(*want, "holds" | "violated"),
                "a reason exactly when the outcome is neither holds nor violated: {outcomes:?}"
            );
            assert_eq!(
                v.counts.found,
                v.counts.holds + v.counts.violated + v.counts.unknown + v.counts.skipped
            );
            assert_eq!(v.exhaustive, matches!(*want, "holds" | "violated"));
            assert_eq!(v.bound, None);
        }
    }

    #[test]
    fn an_outcome_outside_the_vocabulary_is_unknown() {
        let v = derive(json!({"properties": [{"name": "p", "outcome": "probably"}]}));
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
        let v = derive(json!({"properties": [{"name": "p"}]}));
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
        let v = derive(json!({"outcome": "PASS"}));
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
    }

    #[test]
    fn a_single_property_report_is_one_property_and_keeps_skipped() {
        for outcome in ["holds", "violated", "unknown", "skipped"] {
            let v = derive(json!({"outcome": outcome, "property": "AG EF idle"}));
            assert_eq!(v.outcome.as_str(), outcome);
            assert_eq!(v.counts.found, 1);
            assert_eq!(v.reason.is_some(), matches!(outcome, "unknown" | "skipped"));
        }
        let v = derive(json!({"outcome": "unknown", "ladder_stop": "the cube ladder stopped"}));
        assert_eq!(v.reason.as_deref(), Some("the cube ladder stopped"));
        let v = derive(json!({"outcome": "violated", "trace": {"steps": [1]}}));
        assert_eq!(v.counterexample.as_deref(), Some("trace"));
    }

    #[test]
    fn the_reports_own_run_level_outcome_wins_over_the_fold() {
        // `context eval`: every formula holds, the sanity check is not clean, `outcome` reads
        // `unknown` (`ContextVerifyResponse::outcome`). The object mirrors it.
        let v = derive(json!({
            "success": true,
            "outcome": "unknown",
            "results": [{"formula_name": "f", "outcome": "holds"}],
            "sanity": [{"automaton": "m"}],
        }));
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
        assert!(v.reason.as_deref().is_some_and(|r| r.contains("sanity")));
        // `context eval --sanity` with no formula: the sanity check is what was asked for.
        let v = derive(json!({
            "success": true, "outcome": "holds", "results": [], "sanity": [{"automaton": "m"}],
        }));
        assert_eq!(v.outcome, PropertyVerdict::Holds);
    }

    #[test]
    fn synthesis_maps_realizable_and_carries_it() {
        let v = derive(json!({"success": true, "outcome": "holds", "realizable": true}));
        assert_eq!(
            (v.outcome, v.realizable),
            (PropertyVerdict::Holds, Some(true))
        );
        let v = derive(json!({
            "success": true, "outcome": "violated", "realizable": false,
            "counterstrategy": {"states": [1]},
        }));
        assert_eq!(
            (v.outcome, v.realizable),
            (PropertyVerdict::Violated, Some(false))
        );
        assert_eq!(v.counterexample.as_deref(), Some("counterstrategy"));
        // A dump with `realizable` and no `outcome` reads the same.
        let v = derive(json!({"realizable": false}));
        assert_eq!(v.outcome, PropertyVerdict::Violated);
        // The object carries `realizable` exactly where the outcome is that answer: every
        // outcome a report can spell x both values.
        for outcome in ["holds", "violated", "unknown", "skipped"] {
            for realizable in [true, false] {
                let v = derive(json!({"outcome": outcome, "realizable": realizable}));
                let decided = outcome == if realizable { "holds" } else { "violated" };
                assert_eq!(
                    v.realizable,
                    decided.then_some(realizable),
                    "{outcome}, realizable {realizable}"
                );
                assert_eq!(v.outcome.as_str(), outcome);
            }
        }
    }

    /// mununu#1427 — a synthesis that gave no answer (an `ltl` shape not read as a game): the
    /// run is `unknown` with the report's reason, the strict outcome is `unknown`, the object
    /// has no `realizable`, and the typed notes of the report are its notes, by the rule every
    /// verb's notes follow.
    #[test]
    fn x1427_a_synthesis_that_is_not_decided_is_unknown_and_says_no_realizable() {
        const WHY: &str = "Not decided: controller synthesis does not read the `ltl` objective";
        let report = json!({
            "success": true, "outcome": "unknown", "realizable": false, "detail": WHY,
            "controller": null, "diagnostics": {"messages": [WHY]},
            "notes": [{"kind": "objective-not-read", "level": SCOPE_CAVEAT,
                       "summary": "no answer", "detail": WHY}],
        });
        let v = derive(report.clone());
        assert_eq!(
            (v.outcome, v.strict_outcome, v.realizable),
            (PropertyVerdict::Unknown, PropertyVerdict::Unknown, None)
        );
        assert_eq!(v.reason.as_deref(), Some(WHY));
        assert_eq!(v.strict_reason, None);
        assert!(!v.exhaustive && v.counterexample.is_none());
        assert_eq!(
            (v.counts.found, v.counts.unknown, v.counts.violated),
            (1, 1, 0)
        );
        assert_eq!(v.notes, ["objective-not-read: no answer"]);
        assert!(v.headline().starts_with("unknown: Not decided"));
        let doc = serde_json::to_value(&v).unwrap_or_default();
        assert!(doc.get("realizable").is_none(), "{doc}");
        assert_eq!(doc["strict_outcome"], json!("unknown"));
        // An unrealizable answer the opt-in would change stays `violated`, with its note.
        let v = derive(json!({
            "success": true, "outcome": "violated", "realizable": false,
            "notes": [{"kind": "may-disable-all-would-change", "level": SCOPE_CAVEAT,
                       "summary": "a controller exists if it may disable", "detail": "…"}],
        }));
        assert_eq!(
            (v.outcome, v.realizable),
            (PropertyVerdict::Violated, Some(false))
        );
        assert_eq!(
            v.notes,
            ["may-disable-all-would-change: a controller exists if it may disable"]
        );
    }

    #[test]
    fn the_counterexample_is_the_key_path_of_the_first_violated_property() {
        let v = derive(json!({"properties": [
            {"name": "a", "outcome": "holds", "trace": null},
            {"name": "b", "outcome": "violated", "trace": {"steps": [1]}},
            {"name": "c", "outcome": "violated", "trace": {"steps": [2]}},
        ]}));
        assert_eq!(v.counterexample.as_deref(), Some("properties[1].trace"));
        let v = derive(json!({"results": [
            {"formula_name": "f", "outcome": "violated", "witness": {"path": ["s0"]}},
        ]}));
        assert_eq!(v.counterexample.as_deref(), Some("results[0].witness"));
    }

    #[test]
    fn the_reset_assumption_is_in_the_object_for_every_declaration_state() {
        // mununu#1410: what varies is the declaration: none on an RTL verb, one or more with a
        // polarity, and a verb that reads no RTL.
        let report = json!({"outcome": "holds"});
        let none = RunVerdict::derive(&report, &DeclaredInputs::rtl(&VERDICT_VERBS[0], &[], &[]));
        assert_eq!(
            serde_json::to_value(&none.assumptions.resets).unwrap_or_default(),
            json!("none-declared")
        );
        assert_eq!(
            none.assumptions.start_condition,
            StartCondition::DesignInitialValues
        );
        let some = RunVerdict::derive(
            &report,
            &DeclaredInputs::rtl(
                &VERDICT_VERBS[0],
                &["rst_n=low".to_string(), "clr = HIGH".to_string()],
                &["mode=1".to_string()],
            ),
        );
        assert_eq!(
            serde_json::to_value(&some.assumptions).unwrap_or_default(),
            json!({
                "resets": [
                    {"signal": "rst_n", "active": "low"},
                    {"signal": "clr", "active": "high"},
                ],
                "pins": ["mode=1"],
                "start_condition": "post-reset-of-declared-resets",
                "assumes": [],
            })
        );
        let not_rtl = RunVerdict::derive(&report, &DeclaredInputs::not_rtl());
        assert_eq!(
            serde_json::to_value(&not_rtl.assumptions.resets).unwrap_or_default(),
            json!("not-applicable")
        );
    }

    #[test]
    fn a_caveat_is_carried_at_either_level_and_never_changes_the_outcome() {
        let with = derive(json!({
            "outcome": "holds",
            "lift_notes": [
                {"kind": "no-reset-declared", "level": "scope-caveat", "summary": "No reset."},
                {"kind": "timing", "level": "info", "summary": "fast"},
                {"kind": "blackbox-cut", "level": "soundness-caveat", "summary": "A cut."},
                // A level outside the vocabulary, and a note with none, are not caveats.
                {"kind": "odd", "level": "loud", "summary": "?"},
                {"kind": "bare", "summary": "?"},
            ],
        }));
        let without = derive(json!({"outcome": "holds"}));
        // Rule 4: the notes are read with the outcome and never move it.
        assert_eq!(with.outcome, without.outcome);
        assert_eq!(with.exhaustive, without.exhaustive);
        assert_eq!(
            with.notes,
            vec![
                "no-reset-declared: No reset.".to_string(),
                "blackbox-cut: A cut.".to_string(),
            ]
        );
        // The same note in two lists of one report is one line.
        let twice = derive(json!({
            "outcome": "holds",
            "notes": [{"kind": "k", "level": "scope-caveat", "summary": "s"}],
            "lift_notes": [{"kind": "k", "level": "scope-caveat", "summary": "s"}],
        }));
        assert_eq!(twice.notes, vec!["k: s".to_string()]);
    }

    /// What `verdict.notes` carries, for every verdict verb, on the shape of that verb's own
    /// report: the members each fixture has are the ones the verb's response type has
    /// (`api/models.rs`, `verify/report.rs`), and the texts of the no-reset notes are their
    /// producers' own. On
    /// every verb the object carries each typed note at `soundness-caveat` or `scope-caveat`,
    /// each plain-string note, and no `info` note; and a note never changes the outcome.
    ///
    /// The no-reset fact: the verbs whose report states it with no reset declared carry the
    /// report's own line, and the object adds no wording of its own: `sv verify-auto` in
    /// `notes` and the two recoverability verbs in `lift_notes` (their `free-start-values`
    /// note, a scope caveat), `btor2 game` in its `notes` strings (under the clock-and-reset
    /// posture). The other RTL verbs report no such note, so the object has the fact in
    /// `assumptions` only; the row says so (`no_reset_line: None`).
    #[test]
    fn every_verdict_verb_carries_its_reports_caveats_and_the_no_reset_fact_it_states() {
        const FREE_AUTO: &str = "2 register(s) start at any value: the design does not \
            initialise them and no reset was declared (`--reset SIGNAL=low|high`, API `resets`)";
        const FREE_LIFT: &str = "2 register(s) start at any value: the design does not \
            initialise them and no reset was declared, so none was held inactive";
        const NO_RESET: &str =
            "No reset was declared, so none is held: every input not pinned is free.";
        const NEVER_ENABLED: &str = "1 `disable iff` condition(s) are true at every cycle of \
            this run: the properties under them are never checked";
        const MERGED: &str = "2 clock domains are merged into one step";
        const GAME_NO_RESET: &str = "no reset was declared, so none is held: every reset input \
            is the environment's, and it can hold the design in reset. Declare the reset with \
            `--reset SIGNAL=low|high` on `btor2 game` (API `resets`), the level at which it is \
            active; nothing is inferred.";
        let typed = |kind: &str, level: &str, summary: &str| json!({"kind": kind, "level": level, "summary": summary, "detail": "…", "items": []});
        let info = || typed("abstraction-posture", "info", "exact engine");
        struct Row {
            cli: &'static str,
            report: Value,
            /// The lines the object must carry, in order.
            carried: Vec<String>,
            /// How the line starts in which this verb's report states that no reset was
            /// declared; `None` when its report has no such note.
            no_reset_line: Option<&'static str>,
        }
        let recoverability = |cli: &'static str| Row {
            cli,
            report: json!({
                "outcome": "holds", "target": "idle == 1", "pins": [],
                "lift_notes": [
                    typed("free-start-values", "scope-caveat", FREE_LIFT),
                    typed("no-reset-declared", "scope-caveat", NO_RESET),
                    typed("lift-retry", "info", "the lift re-ran"),
                ],
            }),
            carried: vec![
                format!("free-start-values: {FREE_LIFT}"),
                format!("no-reset-declared: {NO_RESET}"),
            ],
            no_reset_line: Some("free-start-values: "),
        };
        let liveness = |cli: &'static str| Row {
            cli,
            report: json!({
                "outcome": "holds", "property": "G(req -> F grant)", "decided_by": ["ic3"],
                "notes": ["ic3: the path it found was not confirmed on the concrete simulator"],
                "lift_notes": [
                    typed("clock-domains-merged", "soundness-caveat", MERGED),
                    typed("lift-retry", "info", "the lift re-ran"),
                ],
            }),
            carried: vec![
                "ic3: the path it found was not confirmed on the concrete simulator".to_string(),
                format!("clock-domains-merged: {MERGED}"),
            ],
            no_reset_line: None,
        };
        let rows = vec![
            Row {
                cli: "sv verify-auto",
                report: json!({
                    "properties": [{"name": "a_ok", "outcome": "holds"}],
                    "unsupported": [],
                    "assumptions": {"applied": []},
                    "notes": [
                        info(),
                        typed("free-start-values", "scope-caveat", FREE_AUTO),
                        typed("disable-iff-never-enabled", "soundness-caveat", NEVER_ENABLED),
                    ],
                }),
                carried: vec![
                    format!("free-start-values: {FREE_AUTO}"),
                    format!("disable-iff-never-enabled: {NEVER_ENABLED}"),
                ],
                no_reset_line: Some("free-start-values: "),
            },
            liveness("sv verify-liveness"),
            recoverability("sv verify-recoverability"),
            Row {
                // The report has no note list of any kind.
                cli: "btor2 verify",
                report: json!({
                    "outcome": "holds", "reachable_by": [], "unreachable_by": ["ic3"],
                    "contradiction": false,
                }),
                carried: Vec::new(),
                no_reset_line: None,
            },
            liveness("btor2 verify-liveness"),
            recoverability("btor2 verify-recoverability"),
            Row {
                // Its notes are per property, inside `justice[]`: none is a run-level caveat.
                cli: "btor2 verify-liveness --justice",
                report: json!({
                    "outcome": "holds", "converted_from_aiger": false,
                    "justice": [{
                        "index": 0, "size": 1, "outcome": "holds", "decided_by": ["k-liveness"],
                        "notes": ["decided at k = 2"],
                    }],
                }),
                carried: Vec::new(),
                no_reset_line: None,
            },
            Row {
                cli: "btor2 game",
                report: json!({
                    "outcome": "holds", "detail": "", "realizable": true, "good": "idle == 1",
                    "controllable": ["req"],
                    "notes": [GAME_NO_RESET],
                }),
                carried: vec![GAME_NO_RESET.to_string()],
                no_reset_line: Some("no reset was declared, so none is held"),
            },
            Row {
                cli: "verify",
                report: json!({
                    "project": "P",
                    "property_verdicts": [{"property": "alive", "outcome": "holds"}],
                    "safety_cube_results": [
                        {"source_id": "fsm", "property": "a_ok", "verdict": "holds"},
                    ],
                    "safety_cube_notes": [
                        {"source_id": "fsm", "kind": "free-start-values",
                         "level": "scope-caveat", "summary": FREE_AUTO, "detail": "…"},
                        {"source_id": "fsm", "kind": "abstraction-posture", "level": "info",
                         "summary": "exact engine", "detail": "…"},
                    ],
                }),
                carried: vec![format!("fsm: free-start-values: {FREE_AUTO}")],
                // An `sv-yosys` source of a project: the safety-cube run's own note. The
                // project's resets are declared per source in its file, so `assumptions.resets`
                // reads `not-applicable` for the verb all the same.
                no_reset_line: Some("fsm: free-start-values: "),
            },
            Row {
                cli: "context eval",
                report: json!({
                    "success": true, "outcome": "holds",
                    "results": [{"formula_name": "f", "outcome": "holds"}],
                    "sanity": [],
                    "notes": ["[mununu#592] label `go` is controllable in `Ctl` but `Plant` carries it too"],
                }),
                carried: vec![
                    "[mununu#592] label `go` is controllable in `Ctl` but `Plant` carries it too"
                        .to_string(),
                ],
                no_reset_line: None,
            },
            Row {
                // The response has no note list.
                cli: "context synth",
                report: json!({
                    "success": true, "outcome": "holds", "realizable": true, "diagnostics": {},
                }),
                carried: Vec::new(),
                no_reset_line: None,
            },
        ];
        // Exhaustive over the verbs: a verdict verb with no row fails here, and so does a row
        // for something that is no verdict verb.
        for verb in VERDICT_VERBS {
            assert_eq!(
                rows.iter().filter(|r| r.cli == verb.cli).count(),
                1,
                "`{}` has no fixture row, or more than one",
                verb.cli
            );
        }
        assert_eq!(rows.len(), VERDICT_VERBS.len());
        for row in &rows {
            let verb = verb_for_cli(row.cli).expect("a verdict verb");
            // No reset declared on an RTL verb; a verb that reads no RTL declares none.
            let declared = if verb.rtl {
                DeclaredInputs::rtl(verb, &[], &[])
            } else {
                DeclaredInputs::not_rtl()
            };
            let verdict = RunVerdict::derive(&row.report, &declared);
            assert_eq!(verdict.notes, row.carried, "`{}`", row.cli);
            assert!(
                !verdict
                    .notes
                    .iter()
                    .any(|l| l.contains("abstraction-posture") || l.contains("lift-retry")),
                "`{}`: an `info` note is not a caveat: {:?}",
                row.cli,
                verdict.notes
            );
            let resets = serde_json::to_value(&verdict.assumptions.resets).unwrap_or_default();
            assert_eq!(
                resets,
                if verb.rtl {
                    json!("none-declared")
                } else {
                    json!("not-applicable")
                },
                "`{}`",
                row.cli
            );
            let no_reset_lines: Vec<&String> = verdict
                .notes
                .iter()
                .filter(|l| l.to_ascii_lowercase().contains("no reset was declared"))
                .collect();
            match row.no_reset_line {
                Some(start) => assert!(
                    no_reset_lines.iter().any(|l| l.starts_with(start)),
                    "`{}`: the no-reset line is the report's own: {:?}",
                    row.cli,
                    verdict.notes
                ),
                None => assert!(
                    no_reset_lines.is_empty(),
                    "`{}`: the object words no line the report does not have: {:?}",
                    row.cli,
                    verdict.notes
                ),
            }
            // Rule 4: the same report without its notes has the same outcome.
            let mut bare = row.report.clone();
            if let Some(o) = bare.as_object_mut() {
                for list in NOTE_LISTS {
                    o.remove(*list);
                }
            }
            let without = RunVerdict::derive(&bare, &declared);
            assert_eq!(verdict.outcome, without.outcome, "`{}`", row.cli);
            assert_eq!(verdict.counts, without.counts, "`{}`", row.cli);
            assert!(without.notes.is_empty(), "`{}`", row.cli);
        }
    }

    #[test]
    fn attach_adds_one_member_and_moves_nothing() {
        let before = json!({"outcome": "holds", "property": "p", "pins": ["a=1"]});
        let mut after = before.clone();
        let v = RunVerdict::attach(
            &mut after,
            &DeclaredInputs::rtl(&VERDICT_VERBS[0], &[], &[]),
        );
        assert!(v.is_some());
        let mut stripped = after.clone();
        if let Some(o) = stripped.as_object_mut() {
            o.remove(VERDICT_KEY);
        }
        assert_eq!(stripped, before);
        assert_eq!(after[VERDICT_KEY]["outcome"], json!("holds"));
        assert_eq!(after[VERDICT_KEY]["assumptions"]["pins"], json!(["a=1"]));
        assert!(after[VERDICT_KEY]["bound"].is_null());
        // Not an object: left alone.
        let mut text = json!("error");
        assert!(RunVerdict::attach(&mut text, &DeclaredInputs::not_rtl()).is_none());
        assert_eq!(text, json!("error"));
    }

    #[test]
    fn splicing_keeps_every_byte_of_the_report_and_parses_to_the_attached_document() {
        let v = derive(json!({"outcome": "holds"}));
        for (text, pretty) in [
            (
                "{\"outcome\":\"holds\",\"big\":340282366920938463463374607431768211455}",
                false,
            ),
            (
                "{\n  \"outcome\": \"holds\",\n  \"z\": 1,\n  \"a\": 2\n}\n",
                true,
            ),
            ("{}", false),
            ("{\n}", true),
        ] {
            let out = splice_into(text, &v, pretty).expect("an object");
            let kept = text.trim_end().trim_end_matches('}').trim_end();
            assert!(out.starts_with(kept), "{out}");
            let parsed: Value = serde_json::from_str(&out).expect("valid JSON");
            assert_eq!(parsed[VERDICT_KEY]["outcome"], json!("holds"));
        }
        assert_eq!(splice_into("[1]", &v, false), None);
        assert_eq!(splice_into("\"text\"", &v, false), None);
    }

    #[test]
    fn the_headline_leads_with_the_outcome_and_never_calls_unknown_a_success() {
        let v = derive(json!({"properties": []}));
        assert_eq!(v.headline(), format!("unknown: {NO_PROPERTIES_FOUND}"));
        let v = derive(json!({"outcome": "violated", "realizable": false}));
        assert!(v.headline().starts_with("violated"));
    }

    #[test]
    fn every_verdict_verb_is_listed_once() {
        let mut clis: Vec<&str> = VERDICT_VERBS.iter().map(|v| v.cli).collect();
        clis.sort_unstable();
        let n = clis.len();
        clis.dedup();
        assert_eq!(clis.len(), n);
        for verb in VERDICT_VERBS {
            if let Some(route) = verb.route {
                assert_eq!(verb_for_route(route), Some(verb));
            }
            assert_eq!(verb_for_cli(verb.cli), Some(verb));
        }
    }

    #[test]
    fn x1410_only_at_every_reachable_state_is_a_universal_safety_assertion() {
        let rows: &[(&str, bool)] = &[
            // "At every reachable state, P": the shapes `sv verify-auto` prints for an
            // assertion with no eventuality.
            ("nu X. ((q == 0) && [] X)", true),
            ("nu X. ([] X && (cnt <= 1))", true),
            ("nu X. ((!(inc)) && [] X)", true),
            ("nu Z. ((!((a == 1) && (!(b == 1)))) && [] Z)", true),
            ("nu X. (((!(req == 1)) || [] (ack == 1)) && [] X)", true),
            ("nu X. ((nu Y. ((q == 0) && [] Y)) && [] X)", true),
            // A move has to exist.
            ("nu X.(<> true && [] X)", false),
            ("nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)", false),
            // An eventuality.
            (
                "nu Z. ((!(req == 1) || mu Y. ((ack == 1) || [] Y)) && [] Z)",
                false,
            ),
            ("mu Y. ((r == 1) || [] Y)", false),
            ("mu X. ((r == 1) || <> X)", false),
            // About the first state, or the first step, only.
            ("q == 0", false),
            ("[] (q == 0)", false),
            ("nu X. (q == 0)", false),
            // A negated step is a move that has to exist.
            ("nu X. ((!([] (q == 0))) && [] X)", false),
            // A step that ranges over some moves only.
            ("nu X. ((q == 0) && [(ctrl = controllable)] X)", false),
            // Not a formula.
            ("nu X. ((q == 0) && [] X", false),
            ("", false),
        ];
        for (formula, want) in rows {
            assert_eq!(is_universal_safety(formula), *want, "`{formula}`");
        }
    }

    #[test]
    fn x1410_the_strict_reading_for_every_verb_declaration_class_and_outcome() {
        const SAFE: &str = "nu X. ((q == 0) && [] X)";
        const RECOVERS: &str = "nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)";
        let free_start = |property: Option<&str>| {
            let mut note = json!({
                "kind": VIOLATED_FROM_FREE_START,
                "level": "scope-caveat",
                "summary": "VIOLATED, and 1 register(s) it reads start at any value",
            });
            if let Some(p) = property {
                note["property"] = json!(p);
            }
            note
        };
        // What the declaration is: nothing, a reset, or a pin on the reset (not a declaration).
        let declarations: [(&str, &[&str], &[&str]); 3] = [
            ("none", &[], &[]),
            ("a reset", &["rst_n=low"], &[]),
            ("a pin only", &[], &["rst_n=1"]),
        ];
        let mut seen = 0;
        for verb in VERDICT_VERBS {
            for (label, resets, pins) in declarations {
                let resets: Vec<String> = resets.iter().map(|s| s.to_string()).collect();
                let pins: Vec<String> = pins.iter().map(|s| s.to_string()).collect();
                let declared = if verb.rtl {
                    DeclaredInputs::rtl(verb, &resets, &pins)
                } else {
                    DeclaredInputs::not_rtl()
                };
                let undeclared = verb.rtl && resets.is_empty();
                // (the report, the outcome, the strict outcome when no reset is declared)
                let single =
                    |outcome: &str, notes: Value| json!({"outcome": outcome, "notes": notes});
                let listed =
                    |rows: Value, notes: Value| json!({"properties": rows, "notes": notes});
                let reports: Vec<(&str, Value, &str, &str)> = match verb.property {
                    PropertyClass::UniversalSafety => vec![
                        ("holds", single("holds", json!([])), "holds", "holds"),
                        (
                            "violated",
                            single("violated", json!([])),
                            "violated",
                            "violated",
                        ),
                        (
                            "unknown",
                            single("unknown", json!([])),
                            "unknown",
                            "unknown",
                        ),
                    ],
                    PropertyClass::NotUniversalSafety => vec![
                        ("holds", single("holds", json!([])), "holds", "unknown"),
                        (
                            "violated",
                            single("violated", json!([])),
                            "violated",
                            "violated",
                        ),
                        (
                            "violated from a free start",
                            single("violated", json!([free_start(None)])),
                            "violated",
                            "unknown",
                        ),
                        (
                            "unknown",
                            single("unknown", json!([])),
                            "unknown",
                            "unknown",
                        ),
                        (
                            "skipped",
                            single("skipped", json!([])),
                            "skipped",
                            "skipped",
                        ),
                    ],
                    PropertyClass::ByFormula => vec![
                        (
                            "every row a universal safety assertion that holds",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "holds"},
                                       {"name": "b", "formula": SAFE, "outcome": "holds"}]),
                                json!([]),
                            ),
                            "holds",
                            "holds",
                        ),
                        (
                            "a recoverability row that holds beside one",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "holds"},
                                       {"name": "r", "formula": RECOVERS, "outcome": "holds"}]),
                                json!([]),
                            ),
                            "holds",
                            "unknown",
                        ),
                        (
                            "a row that holds and prints no formula",
                            listed(json!([{"name": "a", "outcome": "holds"}]), json!([])),
                            "holds",
                            "unknown",
                        ),
                        (
                            "a violation that reads no free register",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "violated"}]),
                                json!([]),
                            ),
                            "violated",
                            "violated",
                        ),
                        (
                            "every violation from a free start",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "violated"},
                                       {"name": "r", "formula": RECOVERS, "outcome": "holds"}]),
                                json!([free_start(Some("a"))]),
                            ),
                            "violated",
                            "unknown",
                        ),
                        (
                            "one violation from a free start, one not",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "violated"},
                                       {"name": "a2", "formula": SAFE, "outcome": "violated"}]),
                                json!([free_start(Some("a"))]),
                            ),
                            "violated",
                            "violated",
                        ),
                        (
                            "a row not decided",
                            listed(
                                json!([{"name": "a", "formula": SAFE, "outcome": "unknown"},
                                       {"name": "r", "formula": RECOVERS, "outcome": "holds"}]),
                                json!([]),
                            ),
                            "unknown",
                            "unknown",
                        ),
                    ],
                    PropertyClass::NotRtl => vec![
                        ("holds", single("holds", json!([])), "holds", "holds"),
                        (
                            "violated",
                            single("violated", json!([free_start(None)])),
                            "violated",
                            "violated",
                        ),
                        (
                            // mununu#1427: a synthesis that gave no answer.
                            "not decided",
                            json!({"outcome": "unknown", "realizable": false,
                                   "detail": "Not decided: …", "notes": []}),
                            "unknown",
                            "unknown",
                        ),
                    ],
                };
                for (case, report, outcome, strict_undeclared) in reports {
                    let v = RunVerdict::derive(&report, &declared);
                    let at = format!("`{}`, declared: {label}, {case}", verb.cli);
                    // The outcome is never what the strict reading changes.
                    assert_eq!(v.outcome.as_str(), outcome, "{at}");
                    // mununu#1448 — with a reset declared, the one row the strict reading
                    // changes is a violation that every violated row reads from a register
                    // the reset leaves at any value.
                    let from_free_start = outcome == "violated" && strict_undeclared == "unknown";
                    let want = if undeclared || (verb.rtl && from_free_start) {
                        strict_undeclared
                    } else {
                        outcome
                    };
                    assert_eq!(v.strict_outcome.as_str(), want, "{at}");
                    assert_eq!(v.strict_reason.is_some(), want != outcome, "{at}");
                    if let Some(reason) = v.strict_reason.as_ref().filter(|_| !undeclared) {
                        assert!(
                            reason.contains("a register the declared reset leaves at any value")
                                && reason.contains("`--pin`")
                                && !reason.contains("--reset"),
                            "{at}: {reason}"
                        );
                    }
                    if let Some(reason) = v.strict_reason.as_ref().filter(|_| undeclared) {
                        assert!(reason.starts_with("no reset declared"), "{at}: {reason}");
                        // The remedy is one the verb has, or the text says there is none.
                        assert_eq!(
                            reason.contains("--reset SIGNAL=low|high")
                                && reason.contains("`resets`"),
                            verb.declares_reset,
                            "{at}: {reason}"
                        );
                        assert_eq!(
                            reason.contains("a mununu limitation"),
                            !verb.declares_reset,
                            "{at}: {reason}"
                        );
                    }
                    // The object says both, always.
                    let doc = serde_json::to_value(&v).unwrap_or_default();
                    assert_eq!(doc["strict_outcome"], json!(want), "{at}");
                    assert_eq!(doc.get("strict_reason").is_some(), want != outcome, "{at}");
                    // `realizable` is in the object only for a decided synthesis.
                    assert_eq!(
                        doc.get("realizable").is_some(),
                        report.get("realizable").is_some() && v.exhaustive,
                        "{at}"
                    );
                    seen += 1;
                }
            }
        }
        // 11 verbs x 3 declarations, each with the rows of its class.
        assert_eq!(
            seen,
            3 * (7 + 3 + 6 * 5 + 3 * 3),
            "the table covers every verb"
        );
        // The property class of every verb, pinned: a verb moved to another class moves rows.
        let classes: Vec<(&str, PropertyClass, bool)> = VERDICT_VERBS
            .iter()
            .map(|v| (v.cli, v.property, v.declares_reset))
            .collect();
        use PropertyClass::*;
        assert_eq!(
            classes,
            vec![
                ("sv verify-auto", ByFormula, true),
                ("sv verify-liveness", NotUniversalSafety, false),
                ("sv verify-recoverability", NotUniversalSafety, true),
                ("btor2 verify", UniversalSafety, false),
                ("btor2 verify-liveness", NotUniversalSafety, false),
                ("btor2 verify-recoverability", NotUniversalSafety, true),
                ("btor2 verify-liveness --justice", NotUniversalSafety, false),
                ("btor2 game", NotUniversalSafety, true),
                ("verify", NotRtl, false),
                ("context eval", NotRtl, false),
                ("context synth", NotRtl, false),
            ]
        );
        for verb in VERDICT_VERBS {
            assert_eq!(verb.rtl, verb.property != NotRtl, "`{}`", verb.cli);
        }
    }

    #[test]
    fn x1410_a_verdict_withheld_where_it_was_computed_gives_the_run_its_reason() {
        // The recoverability report of a run held in reset: the verb reports `unknown`, and an
        // engine's abstention beside it is not the reason.
        let kind = WITHHELD_NOTE_KINDS[0];
        let report = json!({
            "outcome": "unknown",
            "exact_abstention": "over the bit cap",
            "lift_notes": [{
                "kind": kind,
                "level": "soundness-caveat",
                "summary": "the run holds the design in reset: `rst_n` is tied to 0",
            }],
        });
        let v = RunVerdict::derive(
            &report,
            &DeclaredInputs::rtl(&VERDICT_VERBS[2], &["rst_n=high".to_string()], &[]),
        );
        assert_eq!(v.outcome, PropertyVerdict::Unknown);
        assert_eq!(
            v.reason.as_deref(),
            Some("the run holds the design in reset: `rst_n` is tied to 0")
        );
        // A reset was declared, so the strict reading has nothing to add.
        assert_eq!(v.strict_outcome, PropertyVerdict::Unknown);
        assert_eq!(v.strict_reason, None);
        assert!(v.notes.iter().any(|l| l.starts_with(kind)), "{:?}", v.notes);
        // A violation under the same note is reported as it is: the note withdraws nothing.
        let mut violated = report.clone();
        violated["outcome"] = json!("violated");
        let v = RunVerdict::derive(
            &violated,
            &DeclaredInputs::rtl(&VERDICT_VERBS[2], &["rst_n=high".to_string()], &[]),
        );
        assert_eq!(v.outcome, PropertyVerdict::Violated);
        assert_eq!(v.reason, None);
    }

    /// mununu#1448 — under a declared reset, a `violated` that every violated row reads from a
    /// register the reset leaves at any value is a strict `unknown`; a `holds` of that run,
    /// and a violation that reads no such register, keep their strict reading.
    #[test]
    fn x1448_a_violated_from_a_register_the_declared_reset_leaves_open_is_a_strict_unknown() {
        const SAFE: &str = "nu X. ((q != 3) && [] X)";
        let note = |property: &str| {
            json!({
                "kind": VIOLATED_FROM_FREE_START,
                "level": "scope-caveat",
                "summary": "VIOLATED, and 1 register(s) it reads start at any value",
                "property": property,
            })
        };
        let verb = verb_for_cli("sv verify-auto").expect("a verdict verb");
        let declared = DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]);
        let run = |rows: Value, notes: Value| {
            RunVerdict::derive(&json!({"properties": rows, "notes": notes}), &declared)
        };
        let violated = json!([{"name": "a", "formula": SAFE, "outcome": "violated"}]);
        let v = run(violated.clone(), json!([note("a")]));
        assert_eq!(
            (v.outcome.as_str(), v.strict_outcome.as_str()),
            ("violated", "unknown")
        );
        let reason = v.strict_reason.expect("the reading says why");
        assert!(
            reason.contains("every violated property (a)")
                && reason.contains("a register the declared reset leaves at any value")
                && reason.contains("`violated-from-free-start`"),
            "{reason}"
        );
        // A violation that reads no such register stands.
        let v = run(violated, json!([]));
        assert_eq!(
            (v.outcome.as_str(), v.strict_outcome.as_str()),
            ("violated", "violated")
        );
        // One of two violations reads none: the run's `violated` stands.
        let v = run(
            json!([{"name": "a", "formula": SAFE, "outcome": "violated"},
                   {"name": "b", "formula": SAFE, "outcome": "violated"}]),
            json!([note("a")]),
        );
        assert_eq!(v.strict_outcome.as_str(), "violated");
        // A `holds` is a result about more start states than the design has: kept.
        let v = run(
            json!([{"name": "a", "formula": SAFE, "outcome": "holds"}]),
            json!([]),
        );
        assert_eq!(
            (v.outcome.as_str(), v.strict_outcome.as_str()),
            ("holds", "holds")
        );
    }

    /// mununu#1468 — the notes of a verb that decides one property are read as the rows of
    /// `sv verify-auto` are. What varies is the verb, the declaration, the outcome and the
    /// note; the single-property RTL verbs are taken from [`VERDICT_VERBS`].
    ///
    /// | the note beside the outcome | `violated` strictly | `holds` strictly (a reset declared) | `unknown`: the reason |
    /// |---|---|---|---|
    /// | `property-reads-free-start` | `unknown`, naming the note | `holds` | the report's own |
    /// | none | `violated` | `holds` | the report's own |
    /// | `assumptions-not-applied` | (the verb reports `unknown`) | (the verb reports `unknown`) | the note's summary |
    /// | `assumptions-applied`, with its items | unchanged, and `assumptions.assumes` lists them | | |
    #[test]
    fn x1468_the_notes_of_a_single_property_verb_are_read_by_the_strict_reading() {
        let reads = json!({
            "kind": PROPERTY_READS_FREE_START,
            "level": "info",
            "summary": "the target reads 1 register(s) that start at any value",
        });
        let mut single: Vec<&VerdictVerb> = VERDICT_VERBS
            .iter()
            .filter(|v| v.rtl && v.cli.ends_with("verify-recoverability"))
            .collect();
        single.sort_by_key(|v| v.cli);
        assert_eq!(
            single.iter().map(|v| v.cli).collect::<Vec<_>>(),
            ["btor2 verify-recoverability", "sv verify-recoverability"]
        );
        for verb in single {
            for resets in [vec![], vec!["rst_n=low".to_string()]] {
                let declared = DeclaredInputs::rtl(verb, &resets, &[]);
                for noted in [true, false] {
                    let notes = if noted { json!([reads]) } else { json!([]) };
                    let at = format!("`{}`, {resets:?}, noted: {noted}", verb.cli);
                    let v = RunVerdict::derive(
                        &json!({"outcome": "violated", "lift_notes": notes}),
                        &declared,
                    );
                    assert_eq!(v.outcome.as_str(), "violated", "{at}");
                    assert_eq!(
                        v.strict_outcome.as_str(),
                        if noted { "unknown" } else { "violated" },
                        "{at}"
                    );
                    if noted {
                        let reason = v.strict_reason.expect("the reading says why");
                        // Under a declared reset the reason names the note that lists the
                        // storage; with none declared it names `--reset`.
                        assert!(
                            !reason.contains("violated-from-free-start")
                                && reason.contains(if resets.is_empty() {
                                    "`--reset SIGNAL=low|high`"
                                } else {
                                    "`property-reads-free-start`"
                                }),
                            "{at}: {reason}"
                        );
                    }
                    // A HOLDS under a declared reset is for every such start value.
                    if !resets.is_empty() {
                        let v = RunVerdict::derive(
                            &json!({"outcome": "holds", "lift_notes": notes}),
                            &declared,
                        );
                        assert_eq!(v.strict_outcome.as_str(), "holds", "{at}");
                    }
                }
            }
        }
        // On a verb that lists its properties the note is not a row's: nothing changes.
        let auto = verb_for_cli("sv verify-auto").expect("a verdict verb");
        let v = RunVerdict::derive(
            &json!({
                "properties": [{"name": "a", "formula": "nu X. ((q != 3) && [] X)",
                                "outcome": "violated"}],
                "notes": [reads],
            }),
            &DeclaredInputs::rtl(auto, &["rst_n=low".to_string()], &[]),
        );
        assert_eq!(v.strict_outcome.as_str(), "violated");

        // An assumption not applied: the verb reports `unknown`, and the note is the reason.
        let verb = verb_for_cli("sv verify-recoverability").expect("a verdict verb");
        let declared = DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]);
        let summary = "1 `assume` statement(s) of the source are not applied on this verb";
        let v = RunVerdict::derive(
            &json!({
                "outcome": "unknown",
                "exact_abstention": "over the bit cap",
                "lift_notes": [{
                    "kind": crate::adapter::sv_verify::ASSUMPTIONS_NOT_APPLIED,
                    "level": "soundness-caveat",
                    "summary": summary,
                }],
            }),
            &declared,
        );
        assert_eq!(v.outcome.as_str(), "unknown");
        assert_eq!(v.reason.as_deref(), Some(summary));
        // The assumptions a recoverability run applied are the run's assumptions.
        let v = RunVerdict::derive(
            &json!({
                "outcome": "holds",
                "lift_notes": [{
                    "kind": crate::adapter::sv_verify::ASSUMPTIONS_APPLIED,
                    "level": "scope-caveat",
                    "summary": "2 `assume` statement(s) of the source applied",
                    "items": ["a_idle", "a_scan"],
                }],
            }),
            &declared,
        );
        assert_eq!(v.assumptions.assumes, ["a_idle", "a_scan"]);
    }

    /// mununu#1431 — a HOLDS beside a `reset-tied-not-declared` note (a pin keeps the run out
    /// of a reset whose registers start elsewhere) is a strict `unknown` on every RTL verb,
    /// whatever else is declared, with the note as the reason; `outcome` is unchanged, and so
    /// is every other outcome. mununu#1486 (the ruling of 2026-12-31) — so is one beside a
    /// `declared-reset-loads-nothing` note: what varies is which of the two notes it is.
    #[test]
    fn x1431_a_holds_beside_a_reset_tied_and_not_declared_is_a_strict_unknown() {
        const SAFE: &str = "nu X. ((q != 3) && [] X)";
        for (kind, summary) in [
            (
                crate::adapter::btor2::held_in_reset::RESET_TIED_NOT_DECLARED,
                "`rst_n` is tied (rst_n=1) and is not declared as a reset",
            ),
            (
                crate::adapter::btor2::held_in_reset::DECLARED_RESET_LOADS_NOTHING,
                "1 declared reset(s) reset nothing: `go` (`--reset go=high`, held at 0)",
            ),
        ] {
            let note = json!({
                "kind": kind,
                "level": "scope-caveat",
                "summary": summary,
            });
            let declarations: [(&[&str], &[&str]); 2] =
                [(&[], &["rst_n=1"]), (&["por_n=low"], &["rst_n=1"])];
            let mut seen = 0;
            for verb in VERDICT_VERBS.iter().filter(|v| v.rtl) {
                for (resets, pins) in declarations {
                    let resets: Vec<String> = resets.iter().map(|s| s.to_string()).collect();
                    let pins: Vec<String> = pins.iter().map(|s| s.to_string()).collect();
                    let declared = DeclaredInputs::rtl(verb, &resets, &pins);
                    for outcome in ["holds", "violated", "unknown"] {
                        for noted in [true, false] {
                            let notes = if noted { json!([note]) } else { json!([]) };
                            let report = match verb.property {
                                PropertyClass::ByFormula => json!({
                                    "properties": [{"name": "a", "formula": SAFE, "outcome": outcome}],
                                    "notes": notes,
                                }),
                                _ => json!({"outcome": outcome, "notes": notes}),
                            };
                            let v = RunVerdict::derive(&report, &declared);
                            let at =
                                format!("`{}`, {resets:?}, {outcome}, noted: {noted}", verb.cli);
                            assert_eq!(v.outcome.as_str(), outcome, "{at}");
                            if noted && outcome == "holds" {
                                assert_eq!(v.strict_outcome.as_str(), "unknown", "{at}");
                                assert_eq!(v.strict_reason.as_deref(), Some(summary), "{at}");
                                assert!(v.notes.iter().any(|n| n.contains(summary)), "{at}");
                            } else if outcome != "holds" {
                                // The note changes nothing that is not a HOLDS.
                                let plain = RunVerdict::derive(
                                    &json!({"outcome": outcome, "notes": []}),
                                    &declared,
                                );
                                if !matches!(verb.property, PropertyClass::ByFormula) {
                                    assert_eq!(v.strict_outcome, plain.strict_outcome, "{at}");
                                }
                            }
                            seen += 1;
                        }
                    }
                }
            }
            assert!(seen >= 12, "the table ran: {seen}");
        }
    }

    /// mununu#1510 (the ruling of 2026-12-31) — the strict reading of a run whose ties stop
    /// registers. What varies: the outcome, and which of the registers the caller accepts.
    #[test]
    fn x1510_a_holds_with_a_register_the_ties_stop_is_a_strict_unknown_until_accepted() {
        let summary = "registers the property depends on stop moving: `lk`, `st`";
        let note = json!([{
            "kind": crate::adapter::btor2::stopped_by_ties::STOPPED_BY_TIES,
            "level": "scope-caveat",
            "summary": summary,
            "items": ["lk", "st"],
        }]);
        for verb in VERDICT_VERBS.iter().filter(|v| v.rtl) {
            for (accept, kept) in [
                (&[][..], false),
                (&["lk"][..], false),
                (&["st", "lk"][..], true),
                (&["st", "lk", "typo"][..], true),
            ] {
                let mut declared =
                    DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &["en=0".to_string()]);
                declared.accept_stopped = accept.iter().map(|s| s.to_string()).collect();
                for outcome in ["holds", "violated", "unknown"] {
                    let report = |notes: &Value| match verb.property {
                        PropertyClass::ByFormula => json!({
                            "properties": [{
                                "name": "a",
                                "formula": "nu X. ((st != 3) && [] X)",
                                "outcome": outcome,
                            }],
                            "notes": notes,
                        }),
                        _ => json!({"outcome": outcome, "notes": notes}),
                    };
                    let v = RunVerdict::derive(&report(&note), &declared);
                    let plain = RunVerdict::derive(&report(&json!([])), &declared);
                    let at = format!("`{}`, {outcome}, accepted {accept:?}", verb.cli);
                    assert_eq!(v.outcome.as_str(), outcome, "{at}");
                    if outcome == "holds" && !kept {
                        assert_eq!(v.strict_outcome.as_str(), "unknown", "{at}");
                        assert_eq!(v.strict_reason.as_deref(), Some(summary), "{at}");
                    } else {
                        assert_eq!(v.strict_outcome, plain.strict_outcome, "{at}");
                        assert_eq!(v.strict_reason, plain.strict_reason, "{at}");
                    }
                    let known: Vec<&str> =
                        accept.iter().copied().filter(|a| *a != "typo").collect();
                    assert_eq!(v.assumptions.accepted_stopped, known, "{at}");
                    let says_typo = v.notes.iter().any(|n| {
                        n.starts_with("accept-stopped: `typo`") && n.contains("`lk`, `st`")
                    });
                    assert_eq!(says_typo, accept.contains(&"typo"), "{at}: {:?}", v.notes);
                }
            }
        }
        // Whether an assumption holds an input was not answered: a `holds` is withheld, also
        // beside registers that are all accepted, and nothing else changes.
        let open = json!({
            "kind": crate::adapter::btor2::stopped_by_ties::STOPPED_NOT_DECIDED,
            "level": "scope-caveat",
            "summary": "not decided: whether the applied assumptions hold `en` at one value",
            "items": [],
        });
        for verb in VERDICT_VERBS.iter().filter(|v| v.rtl) {
            let mut declared = DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]);
            declared.accept_stopped = vec!["lk".to_string(), "st".to_string()];
            for notes in [json!([open]), json!([note[0], open])] {
                for outcome in ["holds", "violated", "unknown"] {
                    let report = |notes: &Value| match verb.property {
                        PropertyClass::ByFormula => json!({
                            "properties": [{
                                "name": "a",
                                "formula": "nu X. ((st != 3) && [] X)",
                                "outcome": outcome,
                            }],
                            "notes": notes,
                        }),
                        _ => json!({"outcome": outcome, "notes": notes}),
                    };
                    let v = RunVerdict::derive(&report(&notes), &declared);
                    let plain = RunVerdict::derive(&report(&json!([])), &declared);
                    let at = format!("`{}`, {outcome}, {notes}", verb.cli);
                    assert_eq!(v.outcome.as_str(), outcome, "{at}");
                    if outcome == "holds" {
                        assert_eq!(v.strict_outcome.as_str(), "unknown", "{at}");
                        assert_eq!(v.strict_reason.as_deref(), open["summary"].as_str(), "{at}");
                    } else {
                        assert_eq!(v.strict_outcome, plain.strict_outcome, "{at}");
                    }
                }
            }
        }
        let body = json!({"pins": ["en=0"], "accept_stopped": ["lk"]});
        let declared = DeclaredInputs::from_request(&VERDICT_VERBS[0], &body);
        assert_eq!(declared.accept_stopped, ["lk"]);
    }

    /// The ruling of 2026-12-31 — the note of a declared reset on a design with no registers
    /// changes no reading of any RTL verb: every outcome is what it is without the note, and
    /// the note is carried.
    #[test]
    fn x1486_the_note_of_a_design_with_no_registers_withholds_nothing() {
        let summary = "1 declared reset(s) reset nothing: `rst_n`. The design has no registers";
        let note = json!([{
            "kind": crate::adapter::btor2::held_in_reset::DECLARED_RESET_NO_REGISTERS,
            "level": "scope-caveat",
            "summary": summary,
        }]);
        for verb in VERDICT_VERBS.iter().filter(|v| v.rtl) {
            let declared = DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[]);
            for outcome in ["holds", "violated", "unknown"] {
                let report = |notes: &Value| match verb.property {
                    PropertyClass::ByFormula => json!({
                        "properties": [{
                            "name": "a",
                            "formula": "nu X. ((y != 1) && [] X)",
                            "outcome": outcome,
                        }],
                        "notes": notes,
                    }),
                    _ => json!({"outcome": outcome, "notes": notes}),
                };
                let with = RunVerdict::derive(&report(&note), &declared);
                let without = RunVerdict::derive(&report(&json!([])), &declared);
                let at = format!("`{}`, {outcome}", verb.cli);
                assert_eq!(with.outcome, without.outcome, "{at}");
                assert_eq!(with.strict_outcome, without.strict_outcome, "{at}");
                assert!(with.notes.iter().any(|n| n.contains(summary)), "{at}");
                if outcome == "holds" && matches!(verb.property, PropertyClass::ByFormula) {
                    assert_eq!(with.strict_outcome.as_str(), "holds", "{at}");
                }
            }
        }
    }

    /// mununu#1467 beside mununu#1466 / #1468 — the notes of the reset phase and of an unread
    /// `assume` next to a soundness caveat: each is read by its own rule, and neither hides
    /// the other. What varies is the pair of notes and the outcome, on the two recoverability
    /// verbs under a declared reset:
    ///
    /// | the notes | `holds` strictly | `violated` strictly |
    /// |---|---|---|
    /// | `memory-outside-reset-phase` or `reset-not-settled` (scope caveats: a HOLDS is for every start value) | `holds` | `violated` |
    /// | the same, with `property-reads-free-start` | `holds` | `unknown`, naming that note |
    /// | `property-reads-free-start` and `clock-domains-merged` | `unknown`, naming the merge | `unknown`, naming the free start; the trace is marked as a run of the merged-clock model |
    /// | `memory-outside-reset-phase` and `clock-domains-merged` | `unknown`, naming the merge | `violated`, the trace marked |
    /// | `assumptions-not-applied` (the verb reports `unknown`) | n/a | n/a: `unknown`, the note's summary the reason, with or without a merge note |
    ///
    /// `assumptions-not-applied` is in [`SOUNDNESS_CAVEAT_READINGS`] as withheld where
    /// computed, and in [`WITHHELD_NOTE_KINDS`]: the two lists agree on it.
    #[test]
    fn x1467_x1468_a_reset_phase_note_beside_a_caveat_is_read_by_its_own_rule() {
        use crate::adapter::btor2::reset_init::{MEMORY_OUTSIDE_RESET_PHASE, RESET_NOT_SETTLED};
        use crate::adapter::sv_verify::ASSUMPTIONS_NOT_APPLIED;
        assert_eq!(
            caveat_reading(ASSUMPTIONS_NOT_APPLIED),
            CaveatReading::WithheldWhereComputed
        );
        assert!(WITHHELD_NOTE_KINDS.contains(&ASSUMPTIONS_NOT_APPLIED));
        for kind in WITHHELD_NOTE_KINDS {
            assert_eq!(
                caveat_reading(kind),
                CaveatReading::WithheldWhereComputed,
                "{kind}"
            );
        }
        let note = |kind: &str, level: &str| json!({"kind": kind, "level": level, "summary": format!("what `{kind}` says")});
        let reads = note(PROPERTY_READS_FREE_START, "info");
        let outside = note(MEMORY_OUTSIDE_RESET_PHASE, "scope-caveat");
        let unsettled = note(RESET_NOT_SETTLED, "scope-caveat");
        let merged = note("clock-domains-merged", SOUNDNESS_CAVEAT);
        let unread = note(ASSUMPTIONS_NOT_APPLIED, SOUNDNESS_CAVEAT);
        let resets = ["rst_n=low".to_string()];
        let mut seen = 0;
        for verb in VERDICT_VERBS
            .iter()
            .filter(|v| v.rtl && v.cli.ends_with("verify-recoverability"))
        {
            let declared = DeclaredInputs::rtl(verb, &resets, &[]);
            let derive = |outcome: &str, notes: Vec<&Value>| {
                RunVerdict::derive(
                    &json!({"outcome": outcome, "trace": {"steps": [1]}, "lift_notes": notes}),
                    &declared,
                )
            };
            // (the notes, strict of a `holds`, what its reason names, strict of a
            // `violated`, what its reason names, the trace is marked)
            type Row<'a> = (Vec<&'a Value>, &'a str, &'a str, &'a str, &'a str, bool);
            let rows: Vec<Row> = vec![
                (vec![&outside], "holds", "", "violated", "", false),
                (vec![&unsettled], "holds", "", "violated", "", false),
                (
                    vec![&outside, &reads],
                    "holds",
                    "",
                    "unknown",
                    "`property-reads-free-start`",
                    false,
                ),
                (
                    vec![&unsettled, &reads],
                    "holds",
                    "",
                    "unknown",
                    "`property-reads-free-start`",
                    false,
                ),
                (
                    vec![&reads, &merged],
                    "unknown",
                    "`clock-domains-merged`",
                    "unknown",
                    "`property-reads-free-start`",
                    true,
                ),
                (
                    vec![&outside, &merged],
                    "unknown",
                    "`clock-domains-merged`",
                    "violated",
                    "",
                    true,
                ),
            ];
            for (notes, holds, holds_names, violated, violated_names, marked) in rows {
                let kinds: Vec<&str> = notes
                    .iter()
                    .filter_map(|n| n.get("kind").and_then(Value::as_str))
                    .collect();
                let at = format!("`{}`, {kinds:?}", verb.cli);
                let h = derive("holds", notes.clone());
                assert_eq!(h.outcome.as_str(), "holds", "{at}");
                assert_eq!(h.strict_outcome.as_str(), holds, "{at}");
                assert!(
                    h.strict_reason
                        .as_deref()
                        .unwrap_or_default()
                        .contains(holds_names),
                    "{at}: {:?}",
                    h.strict_reason
                );
                assert_eq!(h.counterexample_model, None, "{at}");
                let v = derive("violated", notes);
                assert_eq!(v.outcome.as_str(), "violated", "{at}");
                assert_eq!(v.strict_outcome.as_str(), violated, "{at}");
                assert!(
                    v.strict_reason
                        .as_deref()
                        .unwrap_or_default()
                        .contains(violated_names),
                    "{at}: {:?}",
                    v.strict_reason
                );
                assert_eq!(
                    v.counterexample_model.as_deref(),
                    marked.then_some(MERGED_CLOCK_MODEL),
                    "{at}"
                );
                seen += 1;
            }
            // An `assume` the verb did not apply: no verdict, whatever stands beside it.
            for notes in [vec![&unread], vec![&unread, &merged], vec![&unread, &reads]] {
                let u = derive("unknown", notes);
                assert_eq!(u.outcome.as_str(), "unknown", "`{}`", verb.cli);
                assert_eq!(u.strict_outcome.as_str(), "unknown", "`{}`", verb.cli);
                assert_eq!(
                    u.reason.as_deref(),
                    Some("what `assumptions-not-applied` says"),
                    "`{}`",
                    verb.cli
                );
                seen += 1;
            }
        }
        assert_eq!(seen, 2 * 9);
    }

    /// mununu#1484 (the ruling of 2026-12-31) — a `violated` found on a model that has runs the
    /// design does not have is not a strict `violated`. What varies is why the model has more
    /// runs (the caveat's kind) and what the violated row says; the kinds are read from
    /// [`SOUNDNESS_CAVEAT_READINGS`], so one added later is covered:
    ///
    /// | the caveat | the violated row | `outcome` | `strict_outcome` | parent commit |
    /// |---|---|---|---|---|
    /// | `control-slice` (`--cutpoint`), `blackbox-cut`, `dropped-immediate-assume`, `dropped-assume` (an `assume` of the source that was not applied) | an assertion (`AG`), a response, `AG EF` | `violated` | `unknown`, the caveat the reason | `violated` |
    /// | the same | an unreached `cover` / `EF` of `sv verify-auto` | `violated` | `violated` | the same |
    /// | the same, an assertion and an unreached `cover` both violated | | `violated` | `unknown`, the assertion named | `violated` |
    /// | the same, on a single-property RTL verb (recoverability, liveness, justice, a game, `btor2 verify`) | the property | `violated` | `unknown` | `violated` |
    /// | the same, on a verb that reads no RTL | | `violated` | `violated` | the same |
    /// | a caveat under which no pass transfers (merged clocks) | any | `violated` | `violated`, the trace marked | the same |
    /// | no caveat | any | `violated` | `violated` | the same |
    #[test]
    fn x1484_a_violated_on_a_model_with_more_runs_than_the_design_is_a_strict_unknown() {
        const SAFE: &str = "nu X. ((q != 3) && [] X)";
        const RESPONSE: &str = "nu X. (((!(req)) || (mu Y. ((ack) || [] Y))) && [] X)";
        const AG_EF: &str = "nu X. ((mu Y. ((idle) || <> Y)) && [] X)";
        const COVER: &str = "mu X. ((q == 3) || <> X)";
        const GUARDED_COVER: &str = "mu X. ((mununu_assume_ok && (q == 3)) || <> X)";
        for (formula, lacks_a_run) in [
            (SAFE, false),
            (RESPONSE, false),
            (AG_EF, false),
            (COVER, true),
            (GUARDED_COVER, true),
            ("not a formula", false),
        ] {
            assert_eq!(
                fails_only_for_lack_of_a_run(formula),
                lacks_a_run,
                "{formula}"
            );
        }
        let more_runs: Vec<&str> = SOUNDNESS_CAVEAT_READINGS
            .iter()
            .filter(|(_, r)| *r == CaveatReading::OnlyAPassAboutEveryRunTransfers)
            .map(|(kind, _)| *kind)
            .collect();
        for kind in [
            "control-slice",
            "blackbox-cut",
            "dropped-immediate-assume",
            crate::adapter::slang::verify_auto::DROPPED_ASSUME,
        ] {
            assert!(more_runs.contains(&kind), "{kind}");
        }
        let resets = ["rst_n=low".to_string()];
        let mut seen = 0;
        for kind in &more_runs {
            let note = json!({"kind": kind, "level": SOUNDNESS_CAVEAT,
                              "summary": format!("what `{kind}` says.")});
            for verb in VERDICT_VERBS {
                let declared = if verb.rtl {
                    DeclaredInputs::rtl(verb, &resets, &[])
                } else {
                    DeclaredInputs::not_rtl()
                };
                // (the violated rows, whether the strict reading keeps the `violated`)
                let rows: Vec<(Vec<&str>, bool)> = match verb.property {
                    PropertyClass::ByFormula => vec![
                        (vec![SAFE], false),
                        (vec![RESPONSE], false),
                        (vec![AG_EF], false),
                        (vec![COVER], true),
                        (vec![GUARDED_COVER], true),
                        (vec![COVER, SAFE], false),
                    ],
                    _ => vec![(vec![SAFE], !verb.rtl)],
                };
                for (formulas, kept) in rows {
                    let report = |notes: Value| match verb.property {
                        PropertyClass::ByFormula => json!({
                            "properties": formulas.iter().enumerate().map(|(i, f)| json!({
                                "name": format!("p{i}"), "formula": f, "outcome": "violated",
                                "trace": {"steps": [1]},
                            })).collect::<Vec<_>>(),
                            "unsupported": [], "notes": notes,
                        }),
                        _ => json!({
                            "outcome": "violated", "trace": {"steps": [1]},
                            "lift_notes": notes,
                        }),
                    };
                    let at = format!("`{}`, {kind}, {formulas:?}", verb.cli);
                    let without = RunVerdict::derive(&report(json!([])), &declared);
                    assert_eq!(
                        (without.outcome, without.strict_outcome),
                        (PropertyVerdict::Violated, PropertyVerdict::Violated),
                        "{at}"
                    );
                    let with = RunVerdict::derive(&report(json!([note])), &declared);
                    assert_eq!(with.outcome, PropertyVerdict::Violated, "{at}");
                    if kept {
                        assert_eq!(with.strict_outcome, PropertyVerdict::Violated, "{at}");
                        assert_eq!(with.strict_reason, None, "{at}");
                    } else {
                        assert_eq!(with.strict_outcome, PropertyVerdict::Unknown, "{at}");
                        let reason = with.strict_reason.as_deref().unwrap_or_default();
                        assert!(reason.contains(&format!("`{kind}`")), "{at}: {reason}");
                        assert!(reason.contains("may be one of them"), "{at}: {reason}");
                        // Only the rows shown by a run are named.
                        if formulas.len() == 2 {
                            assert!(
                                reason.contains("1 of the 2 violated (p1)"),
                                "{at}: {reason}"
                            );
                        }
                    }
                    // The same note below the caveat level changes nothing.
                    let info = RunVerdict::derive(
                        &report(json!([{"kind": kind, "level": "info", "summary": "s"}])),
                        &declared,
                    );
                    assert_eq!(info.strict_outcome, PropertyVerdict::Violated, "{at}");
                    seen += 1;
                }
            }
        }
        assert!(seen >= more_runs.len() * VERDICT_VERBS.len());
        // A model that lacks runs (merged clocks) keeps its `violated`, as before.
        let merged = RunVerdict::derive(
            &json!({
                "properties": [{"name": "p", "formula": SAFE, "outcome": "violated",
                                "trace": {"steps": [1]}}],
                "unsupported": [],
                "notes": [{"kind": "clock-domains-merged", "level": SOUNDNESS_CAVEAT,
                           "summary": "merged."}],
            }),
            &DeclaredInputs::rtl(&VERDICT_VERBS[0], &resets, &[]),
        );
        assert_eq!(merged.strict_outcome, PropertyVerdict::Violated);
    }

    /// mununu#1467 (the ruling of 2026-12-30) — the strict reading of a run whose report
    /// carries a soundness caveat. What varies is the caveat's kind; the cases are every kind
    /// of [`SOUNDNESS_CAVEAT_READINGS`] and one that is not in the table, on every verdict
    /// verb, for every outcome, with the note at the caveat level and at `info`:
    ///
    /// | reading of the kind | `holds` | `violated`, `unknown` |
    /// |---|---|---|
    /// | no pass transfers (`clock-domains-merged`, the clock-root kinds, `memory-past-the-end`, an unlisted kind) | strict `unknown`, the caveat named in the reason, on every verb | as without the note |
    /// | only a pass about every run transfers (`control-slice`, `blackbox-cut`, `dropped-immediate-assume`, `dropped-assume`) | strict `unknown` on an RTL verb whose pass needs a run to exist (recoverability, a game), and on `sv verify-auto` when a row that holds has a `<>`; as without the note otherwise | `violated` (mununu#1484): strict `unknown` on an RTL verb, but for an unreached `cover` of `sv verify-auto`; `unknown`: as without the note |
    /// | withheld where computed, own rule | as without the note | as without the note |
    /// | any kind, the note at `info` | as without the note | as without the note |
    ///
    /// `outcome` never moves. A `violated` under a merged-clock kind says its trace is one of
    /// the merged model; no other run carries `counterexample_model`. On the parent commit a
    /// `holds` under `--merge-clock-domains` was a strict `holds`.
    #[test]
    fn x1467_a_holds_under_a_caveat_that_says_it_does_not_transfer_is_a_strict_unknown() {
        const SAFE: &str = "nu X. ((q != 3) && [] X)";
        const COVER: &str = "mu X. ((q == 3) || <> X)";
        let kinds: Vec<(&str, CaveatReading)> = SOUNDNESS_CAVEAT_READINGS
            .iter()
            .copied()
            .chain([("a-caveat-added-later", CaveatReading::NoPassTransfers)])
            .collect();
        // The table names every reading, and the kinds of the merged-clock model are in it.
        for reading in [
            CaveatReading::NoPassTransfers,
            CaveatReading::OnlyAPassAboutEveryRunTransfers,
            CaveatReading::WithheldWhereComputed,
            CaveatReading::OwnRule,
        ] {
            assert!(kinds.iter().any(|(_, r)| *r == reading), "{reading:?}");
        }
        for kind in MERGED_CLOCK_NOTE_KINDS {
            assert_eq!(
                caveat_reading(kind),
                CaveatReading::NoPassTransfers,
                "{kind}"
            );
        }
        let mut seen = 0;
        for verb in VERDICT_VERBS {
            let declared = if verb.rtl {
                DeclaredInputs::rtl(verb, &["rst_n=low".to_string()], &[])
            } else {
                DeclaredInputs::not_rtl()
            };
            for (kind, reading) in &kinds {
                for outcome in ["holds", "violated", "unknown"] {
                    for level in [SOUNDNESS_CAVEAT, "info"] {
                        for formula in [SAFE, COVER] {
                            let summary = format!("what `{kind}` says.");
                            let report = |notes: Value| match verb.property {
                                PropertyClass::ByFormula => json!({
                                    "properties": [
                                        {"name": "a", "formula": formula, "outcome": outcome,
                                         "trace": {"steps": [1]}},
                                    ],
                                    "notes": notes,
                                }),
                                _ => json!({
                                    "outcome": outcome, "trace": {"steps": [1]},
                                    "lift_notes": notes,
                                }),
                            };
                            let with = RunVerdict::derive(
                                &report(json!([
                                    {"kind": kind, "level": level, "summary": summary},
                                ])),
                                &declared,
                            );
                            let without = RunVerdict::derive(&report(json!([])), &declared);
                            let at =
                                format!("`{}`, {kind}, {outcome}, {level}, {formula}", verb.cli);
                            assert_eq!(with.outcome, without.outcome, "{at}");
                            let needs_a_run = match verb.property {
                                PropertyClass::ByFormula => formula == COVER,
                                PropertyClass::NotUniversalSafety => !verb.pass_speaks_of_every_run,
                                PropertyClass::UniversalSafety | PropertyClass::NotRtl => false,
                            };
                            // mununu#1433's row reads its note by kind, at any level.
                            let withdrawn = outcome == "holds"
                                && (level == SOUNDNESS_CAVEAT
                                    || *reading == CaveatReading::OwnRule)
                                && without.strict_outcome == PropertyVerdict::Holds
                                && match reading {
                                    CaveatReading::NoPassTransfers => true,
                                    CaveatReading::OnlyAPassAboutEveryRunTransfers => {
                                        verb.rtl && needs_a_run
                                    }
                                    CaveatReading::WithheldWhereComputed => false,
                                    // mununu#1433's own row, pinned by its own test.
                                    CaveatReading::OwnRule => true,
                                };
                            // mununu#1484 — and a `violated` shown by a run of a model with
                            // more runs than the design.
                            let withdrawn = withdrawn
                                || (outcome == "violated"
                                    && level == SOUNDNESS_CAVEAT
                                    && *reading == CaveatReading::OnlyAPassAboutEveryRunTransfers
                                    && verb.rtl
                                    && without.strict_outcome == PropertyVerdict::Violated
                                    && !(verb.property == PropertyClass::ByFormula
                                        && formula == COVER));
                            if withdrawn {
                                assert_eq!(with.strict_outcome, PropertyVerdict::Unknown, "{at}");
                                let reason = with.strict_reason.as_deref().unwrap_or_default();
                                assert!(
                                    reason.contains(&summary[..summary.len() - 1]),
                                    "{at}: {reason}"
                                );
                                if *reading != CaveatReading::OwnRule {
                                    assert!(
                                        reason.contains(&format!("`{kind}`")),
                                        "{at}: {reason}"
                                    );
                                }
                            } else {
                                assert_eq!(with.strict_outcome, without.strict_outcome, "{at}");
                                assert_eq!(with.strict_reason, without.strict_reason, "{at}");
                            }
                            // The trace of a violation on merged clocks is marked, and only it.
                            let merged = MERGED_CLOCK_NOTE_KINDS.contains(kind)
                                && level == SOUNDNESS_CAVEAT
                                && outcome == "violated";
                            assert_eq!(
                                with.counterexample_model.as_deref(),
                                merged.then_some(MERGED_CLOCK_MODEL),
                                "{at}"
                            );
                            if merged {
                                assert_eq!(with.strict_outcome, PropertyVerdict::Violated, "{at}");
                                assert!(with.counterexample.is_some(), "{at}");
                                assert!(
                                    with.headline().starts_with(
                                        "violated: the counterexample is a run of the model"
                                    ),
                                    "{at}"
                                );
                            }
                            seen += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(seen, VERDICT_VERBS.len() * kinds.len() * 3 * 2 * 2);

        // The issue's rows: the caveat as `--merge-clock-domains` writes it, on the two verbs
        // it was measured on. Strict `unknown`, the caveat in the reason; the default reading
        // is what it was.
        let merged = json!({
            "kind": "clock-domains-merged", "level": SOUNDNESS_CAVEAT,
            "summary": "lift: 2 clock domains merged onto one clock — the model ticks every \
                        clock on every step: a HOLDS does not transfer; a VIOLATED is a run \
                        where they tick together.",
        });
        let resets = ["rst_n=low".to_string()];
        let auto = RunVerdict::derive(
            &json!({
                "properties": [{"name": "p_ne", "formula": SAFE, "outcome": "holds"}],
                "unsupported": [], "notes": [merged],
            }),
            &DeclaredInputs::rtl(&VERDICT_VERBS[0], &resets, &[]),
        );
        let recoverability = RunVerdict::derive(
            &json!({"outcome": "holds", "target": "idle == 1", "lift_notes": [merged]}),
            &DeclaredInputs::rtl(&VERDICT_VERBS[2], &resets, &[]),
        );
        for v in [&auto, &recoverability] {
            assert_eq!(
                (v.outcome, v.strict_outcome),
                (PropertyVerdict::Holds, PropertyVerdict::Unknown)
            );
            let reason = v.strict_reason.as_deref().unwrap_or_default();
            assert!(reason.contains("a HOLDS does not transfer"), "{reason}");
            assert!(reason.contains("`clock-domains-merged`"), "{reason}");
        }

        // Which formulas speak of every run.
        for (formula, every_run) in [
            (SAFE, true),
            ("nu X. (((!(a)) || [] (b)) && [] X)", true),
            ("mu X. ((p) || [] X)", true),
            (COVER, false),
            ("nu X. ((mu Y. ((p) || <> Y)) && [] X)", false),
            ("!([] (p))", false),
            ("!(<> (p))", true),
            ("not a formula (", false),
        ] {
            assert_eq!(speaks_of_every_run(formula), every_run, "{formula}");
        }
    }

    /// mununu#1433 — a synthesis that is realizable and whose report carries
    /// `controller-does-not-enforce` is a strict `unknown` with the note as the reason:
    /// `outcome` and `realizable` are unchanged, the note is in `notes`. A
    /// `controller-not-checked` note does the same (mununu#1420: an unchecked controller is
    /// not a strict `holds`), and neither note changes an outcome that is not `holds`.
    #[test]
    fn x1433_a_realizable_beside_a_controller_that_does_not_enforce_is_a_strict_unknown() {
        let violates = "the controller of mode `projection` does not enforce the objective";
        let unchecked = "the controller of mode `functional` was not checked against the objective";
        let note = |kind: &str, level: &str, summary: &str| json!({"kind": kind, "level": level, "summary": summary, "detail": "…"});
        let does_not_enforce = note(
            crate::context::NOTE_CONTROLLER_DOES_NOT_ENFORCE,
            SOUNDNESS_CAVEAT,
            violates,
        );
        let not_checked = note(
            crate::context::NOTE_CONTROLLER_NOT_CHECKED,
            SCOPE_CAVEAT,
            unchecked,
        );
        let declared = DeclaredInputs::not_rtl();
        for (outcome, realizable) in [("holds", true), ("violated", false), ("unknown", false)] {
            let run = |notes: Value| {
                RunVerdict::derive(
                    &json!({"outcome": outcome, "realizable": realizable, "notes": notes}),
                    &declared,
                )
            };
            let plain = run(json!([]));
            assert_eq!(plain.strict_outcome.as_str(), outcome);
            assert!(plain.strict_reason.is_none());

            let v = run(json!([does_not_enforce]));
            assert_eq!(
                v.outcome.as_str(),
                outcome,
                "the note never changes the outcome"
            );
            assert_eq!(v.realizable, plain.realizable, "{outcome}");
            assert!(
                v.notes.iter().any(|n| n.contains(violates)),
                "{:?}",
                v.notes
            );
            if outcome == "holds" {
                assert_eq!(v.strict_outcome.as_str(), "unknown");
                assert_eq!(v.strict_reason.as_deref(), Some(violates));
            } else {
                assert_eq!(v.strict_outcome, plain.strict_outcome, "{outcome}");
                assert_eq!(v.strict_reason, plain.strict_reason, "{outcome}");
            }

            // mununu#1420, the ruling of 2026-12-30: a controller nobody checked does not
            // read as a strict `holds` either.
            let v = run(json!([not_checked]));
            assert_eq!(v.outcome.as_str(), outcome);
            if outcome == "holds" {
                assert_eq!(v.strict_outcome.as_str(), "unknown");
                assert_eq!(v.strict_reason.as_deref(), Some(unchecked));
            } else {
                assert_eq!(v.strict_outcome, plain.strict_outcome, "{outcome}");
                assert_eq!(v.strict_reason, plain.strict_reason, "{outcome}");
            }
            assert!(
                v.notes.iter().any(|n| n.contains(unchecked)),
                "{:?}",
                v.notes
            );
        }
    }

    /// mununu#1537, the ruling of 2027-01-01 — a game whose win rests on a state where the
    /// environment has no legal input is a strict `unknown`, with a reset declared and without
    /// one, as a `holds` and (the attacker wins) as a `violated`. `outcome` and `realizable` stay.
    #[test]
    fn x1537_a_win_over_an_environment_with_no_legal_input_is_a_strict_unknown() {
        const WHY: &str = "the controller wins only because …";
        let verb = verb_for_cli("btor2 game").expect("the verb");
        for resets in [vec![], vec!["rst=high".to_string()]] {
            for outcome in ["holds", "violated"] {
                let mut report = json!({"outcome": outcome, "realizable": outcome == "holds"});
                let declared = DeclaredInputs::rtl(verb, &resets, &[]);
                let plain = RunVerdict::derive(&report, &declared);
                assert_ne!(plain.strict_reason.as_deref(), Some(WHY));
                report[NO_LEGAL_INPUT] = json!(WHY);
                let v = RunVerdict::derive(&report, &declared);
                assert_eq!(v.outcome.as_str(), outcome);
                assert_eq!(v.realizable, plain.realizable);
                assert_eq!(v.strict_outcome.as_str(), "unknown");
                assert_eq!(v.strict_reason.as_deref(), Some(WHY));
            }
        }
    }
}

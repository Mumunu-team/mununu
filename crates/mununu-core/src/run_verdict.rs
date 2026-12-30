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
//! 4. A note never withdraws a verdict. `notes` is scope information; anything that makes a
//!    `holds` unsafe to report is an outcome, set where the verdict is computed.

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
    /// Synthesis only: whether a controller exists. `outcome` is `holds` iff this is true.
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
    /// Scope information only: the report's scope notes, one line each.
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
    /// `None`: the verb reads no RTL. `Some`: the `--reset` / API `resets` entries, as written
    /// (`SIGNAL=low|high`); empty means none declared.
    pub resets: Option<Vec<String>>,
    /// The `--pin` / API `pins` entries, as written.
    pub pins: Vec<String>,
    /// The depth a bounded search was asked for (`btor2 verify --bmc-only --bmc-k N`).
    /// Reported as `bound` when the run did not decide.
    pub bound: Option<u64>,
}

impl DeclaredInputs {
    /// A verb that reads no RTL (CTXDSL, a `verify` project).
    pub fn not_rtl() -> Self {
        Self::default()
    }

    /// An RTL verb with these declarations.
    pub fn rtl(resets: &[String], pins: &[String]) -> Self {
        DeclaredInputs {
            resets: Some(resets.to_vec()),
            pins: pins.to_vec(),
            bound: None,
        }
    }

    /// The declarations of an API request body: its `resets` and `pins` members, when the verb
    /// is an RTL one.
    pub fn from_request(verb: &VerdictVerb, body: &Value) -> Self {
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
            resets: verb.rtl.then(|| strings("resets")),
            pins: strings("pins"),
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
    /// Whether the verb reads RTL (SystemVerilog or BTOR2), so a reset can be declared.
    pub rtl: bool,
}

/// Every verdict verb. The advisory verbs (`sv lint`, `sv cdc-lint`, `sv|btor2 check-fsm`,
/// `sv mutate`, `sv plan`, `sv extract-sva`, the `cegar` drivers) are not here: what they report
/// is a finding list or a spec-adequacy measure, not a verdict about a property of the design.
pub const VERDICT_VERBS: &[VerdictVerb] = &[
    VerdictVerb {
        cli: "sv verify-auto",
        route: Some("/api/v1/sv/verify-auto"),
        rtl: true,
    },
    VerdictVerb {
        cli: "sv verify-liveness",
        route: Some("/api/v1/sv/verify-liveness"),
        rtl: true,
    },
    VerdictVerb {
        cli: "sv verify-recoverability",
        route: Some("/api/v1/sv/verify-recoverability"),
        rtl: true,
    },
    VerdictVerb {
        cli: "btor2 verify",
        route: Some("/api/v1/btor2/verify"),
        rtl: true,
    },
    VerdictVerb {
        cli: "btor2 verify-liveness",
        route: Some("/api/v1/btor2/verify-liveness"),
        rtl: true,
    },
    VerdictVerb {
        cli: "btor2 verify-recoverability",
        route: Some("/api/v1/btor2/verify-recoverability"),
        rtl: true,
    },
    VerdictVerb {
        cli: "btor2 verify-liveness --justice",
        route: None,
        rtl: true,
    },
    VerdictVerb {
        cli: "btor2 game",
        route: Some("/api/v1/btor2/game"),
        rtl: true,
    },
    VerdictVerb {
        cli: "verify",
        route: Some("/api/v1/verify"),
        rtl: false,
    },
    VerdictVerb {
        cli: "context eval",
        route: Some("/api/v1/context/eval"),
        rtl: false,
    },
    VerdictVerb {
        cli: "context synth",
        route: Some("/api/v1/context/synth"),
        rtl: false,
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
                    PropertyVerdict::Holds => counts.holds += 1,
                    PropertyVerdict::Violated => {
                        counts.violated += 1;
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
                TOP_LEVEL_REASONS
                    .iter()
                    .find_map(|k| report.get(*k).and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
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
        RunVerdict {
            outcome,
            reason,
            realizable,
            counts,
            assumptions: assumptions_of(report, declared),
            exhaustive,
            bound: if exhaustive { None } else { declared.bound },
            counterexample: (outcome == PropertyVerdict::Violated)
                .then_some(counterexample)
                .flatten(),
            notes: scope_notes(report),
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
    /// `unknown` or `skipped` run is never presented as a success.
    pub fn headline(&self) -> String {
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

/// `name: detail` of an undecided entry, for the run's reason.
fn undecided_line(entry: &Value, outcome: PropertyVerdict) -> String {
    let name = ["name", "formula_name", "property", "source_id", "index"]
        .iter()
        .find_map(|k| match entry.get(*k) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "(unnamed)".to_string());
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
    let assumes = report
        .get("assumptions")
        .and_then(|a| a.get("applied"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    RunAssumptions {
        resets,
        pins: if reported_pins.is_empty() {
            declared.pins.clone()
        } else {
            reported_pins
        },
        start_condition,
        assumes,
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

/// The report's scope notes, one line each: the `scope-caveat` entries of `notes` /
/// `lift_notes`, and a `notes` list of plain strings as it is.
fn scope_notes(report: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["notes", "lift_notes"] {
        let Some(entries) = report.get(key).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            match entry {
                Value::String(s) if !s.is_empty() => out.push(s.clone()),
                Value::Object(o) => {
                    if o.get("level").and_then(Value::as_str) != Some("scope-caveat") {
                        continue;
                    }
                    let kind = o.get("kind").and_then(Value::as_str).unwrap_or("note");
                    let summary = o.get("summary").and_then(Value::as_str).unwrap_or("");
                    out.push(format!("{kind}: {summary}"));
                }
                _ => {}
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
        let none = RunVerdict::derive(&report, &DeclaredInputs::rtl(&[], &[]));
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
    fn a_note_is_scope_information_and_never_changes_the_outcome() {
        let with = derive(json!({
            "outcome": "holds",
            "lift_notes": [
                {"kind": "no-reset-declared", "level": "scope-caveat", "summary": "No reset."},
                {"kind": "timing", "level": "info", "summary": "fast"},
            ],
        }));
        let without = derive(json!({"outcome": "holds"}));
        assert_eq!(with.outcome, without.outcome);
        assert_eq!(with.notes, vec!["no-reset-declared: No reset.".to_string()]);
    }

    #[test]
    fn attach_adds_one_member_and_moves_nothing() {
        let before = json!({"outcome": "holds", "property": "p", "pins": ["a=1"]});
        let mut after = before.clone();
        let v = RunVerdict::attach(&mut after, &DeclaredInputs::rtl(&[], &[]));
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
}

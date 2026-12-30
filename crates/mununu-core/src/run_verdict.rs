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
            notes: caveat_notes(report),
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

/// The top-level members a report lists its notes under: `notes` (typed on `sv verify-auto`,
/// plain strings on the liveness, game and `context eval` reports), `lift_notes` (typed: what
/// the lift and the request decided, on the `sv` and `btor2` liveness and recoverability
/// reports) and `safety_cube_notes` (typed, with the source each is about: the `verify`
/// project's safety-cube pass). One table for every verb: a report has the lists of its own.
pub const NOTE_LISTS: &[&str] = &["notes", "lift_notes", "safety_cube_notes"];

/// The levels of a typed note that reach `verdict.notes`.
pub const CARRIED_LEVELS: &[&str] = &["soundness-caveat", "scope-caveat"];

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
                DeclaredInputs::rtl(&[], &[])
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

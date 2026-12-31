//! Cross-domain property template system.
//!
//! Templates define parameterized mu-calculus formula patterns that can be
//! instantiated with concrete arguments across any domain (RTL, agentic,
//! software extraction, synthesis). Templates resolve to
//! `PropertyFormula::MuCalculus(String)` — the emitter and evaluator see no
//! difference from a hand-written formula.
//!
//! # Architecture
//!
//! ```text
//! builtin_templates.json ──include_str!──► TemplateCatalog
//!                                              │
//!                     TemplateRef { id, args } ─┤
//!                                              ▼
//!                                   TemplateRegistry::instantiate()
//!                                              │
//!                                              ▼
//!                                   PropertyFormula::MuCalculus(String)
//! ```
//!
//! Templates can be referenced from:
//! - `.espec.json` properties (`template_ref` field)
//! - `.mununu.json` SV sidecar properties (`template_ref` field)
//! - XState `__mununu` property annotations (`template_ref` field)
//! - CLI flags (`--template ID --template-arg KEY=VALUE`)
//! - API requests (`template_ref` in verify/synthesize payloads)

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::ir::{PropertyKind, PropertyRole};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Domain tag for filtering templates by context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateDomain {
    /// Register-transfer level hardware (SystemVerilog)
    Rtl,
    /// Agentic AI protocols (MCP, CrewAI, LangGraph, A2A)
    Agentic,
    /// Software extraction (TypeScript, Python, Rust servers)
    Software,
    /// Synthesis benchmarks (TLSF, AIGER)
    Synthesis,
    /// Applies to all domains.
    Universal,
}

impl TemplateDomain {
    /// The domain's name as `templates --domain` reads it (`rtl`, `agentic`, `software`,
    /// `synthesis`, `universal`).
    pub fn as_str(self) -> &'static str {
        match self {
            TemplateDomain::Rtl => "rtl",
            TemplateDomain::Agentic => "agentic",
            TemplateDomain::Software => "software",
            TemplateDomain::Synthesis => "synthesis",
            TemplateDomain::Universal => "universal",
        }
    }
}

impl std::str::FromStr for TemplateDomain {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rtl" => Ok(Self::Rtl),
            "agentic" => Ok(Self::Agentic),
            "software" => Ok(Self::Software),
            "synthesis" => Ok(Self::Synthesis),
            "universal" => Ok(Self::Universal),
            other => Err(format!(
                "unknown template domain `{other}` (rtl, agentic, software, synthesis, universal)"
            )),
        }
    }
}

/// Where a template in the registry came from (the last layer that defined its ID).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateOrigin {
    /// `builtin`, `system`, `deployment` or `project`.
    pub layer: String,
    /// The pack's `pack_id`, when the file declares one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// The file the template was read from (`None` for the built-in catalog).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The pack's declared entitlement. Reported, not enforced (reserved for signed packs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entitlement: Option<String>,
}

/// Type constraint for a template parameter.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ParamType {
    /// A state predicate name (must exist as a state in the model).
    Predicate,
    /// A state name in the target automaton.
    State,
    /// A positive integer bound.
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    /// A transition label/event name.
    Label,
    /// Free-form mu-calculus sub-expression.
    Expression,
    /// A boolean condition over RTL signals — `state_q == 3`, `state_q == SCRAM && !rst`,
    /// `trip_o` — as the `@mununu_guarantee` atom syntax reads it (an enum member or parameter name
    /// on the right of a comparison resolves to its value). Substituted in parentheses.
    RtlAtom,
}

/// Definition of a template parameter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateParam {
    /// Parameter name, used as placeholder in the formula pattern (e.g., `"TARGET"`).
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Type constraint for validation.
    pub param_type: ParamType,
    /// Default value (used when the parameter is not provided).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Whether this parameter is required.
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

/// A property template definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyTemplate {
    /// Unique template identifier (e.g., `"no_deadlock"`, `"reachable"`).
    pub id: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Description of what this template checks.
    pub description: String,
    /// Property kind: `"safety"`, `"liveness"`, `"fairness"`.
    pub kind: String,
    /// Property role: `"standalone"`, `"guarantee"`, `"assumption"`, `"invariant"`.
    #[serde(default = "default_standalone")]
    pub role: String,
    /// Domains this template applies to.
    pub domains: Vec<TemplateDomain>,
    /// Parameters that must be bound at instantiation time.
    #[serde(default)]
    pub params: Vec<TemplateParam>,
    /// Mu-calculus formula pattern with `${PARAM}` placeholders.
    pub formula_pattern: String,
    /// Domain-specific hints for parameter binding (domain → param → hint text).
    #[serde(default)]
    pub domain_hints: HashMap<String, HashMap<String, String>>,
    /// Tags for search/filtering.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Set by the registry when it loads the template; ignored in a catalog file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TemplateOrigin>,
}

fn default_standalone() -> String {
    "standalone".to_string()
}

/// A concrete template reference (template ID + bound arguments).
///
/// Used in `.espec.json`, `.mununu.json`, XState `__mununu`, CLI, and API
/// requests as an alternative to a raw formula string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct TemplateRef {
    /// Template ID to instantiate.
    pub template: String,
    /// Argument bindings: param_name → value. A key given twice is refused.
    // mununu#966 — serde would otherwise keep a repeated key's last value silently.
    #[serde(default, deserialize_with = "unique_args")]
    pub args: HashMap<String, String>,
}

/// Deserialize `args`, refusing a key that appears twice.
fn unique_args<'de, D>(de: D) -> Result<HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = HashMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map of template argument names to values")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut out = HashMap::with_capacity(map.size_hint().unwrap_or(0));
            while let Some((k, v)) = map.next_entry::<String, String>()? {
                if out.contains_key(&k) {
                    return Err(serde::de::Error::custom(format!(
                        "template argument `{k}` is given twice"
                    )));
                }
                out.insert(k, v);
            }
            Ok(out)
        }
    }
    de.deserialize_map(Unique)
}

/// The full template catalog (deserialized from JSON) — the built-in one, or a template pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateCatalog {
    pub version: String,
    /// A pack's identifier (`rtl-safety`, …); absent on the built-in catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    /// The domains a pack targets (informative; each template still lists its own).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<TemplateDomain>,
    /// The entitlement a pack requires. Parsed and reported, NOT enforced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entitlement: Option<String>,
    pub templates: Vec<PropertyTemplate>,
}

/// The layers a registry is built from, lowest precedence first; a later layer overrides an
/// earlier one template by template (by ID).
#[derive(Debug, Clone, Default)]
pub struct TemplateSources {
    /// A directory of system-wide packs (`*.json`, read in name order).
    pub system_dir: Option<std::path::PathBuf>,
    /// The deployment's packs (`mununu.toml` `[templates] files`).
    pub deployment: Vec<std::path::PathBuf>,
    /// The project's packs (`verify.toml` `[templates] files`, `--templates-file`).
    pub project: Vec<std::path::PathBuf>,
    /// The domains to expose (`None` = all). A template is kept when one of its domains is listed
    /// or it is `universal`.
    pub enabled_domains: Option<Vec<TemplateDomain>>,
}

/// The system-wide pack directory read by [`TemplateRegistry::configured`].
pub const SYSTEM_TEMPLATE_DIR: &str = "/etc/mununu/templates.d";

/// Result of template instantiation — ready to become a `PropertySpec`.
#[derive(Debug, Clone)]
pub struct InstantiatedProperty {
    /// Generated property name (template ID + args for uniqueness).
    pub name: String,
    /// Property kind derived from the template.
    pub kind: PropertyKind,
    /// Concrete mu-calculus formula (no placeholders).
    pub formula: String,
    /// Property role derived from the template.
    pub role: PropertyRole,
    /// Traceability: which template produced this.
    pub source_template: String,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors during template instantiation.
#[derive(Debug, Clone, thiserror::Error)]
pub enum TemplateError {
    /// Template ID not found in the registry. `available` carries the registry's ids so the
    /// message can name them (mununu#1121; nearest few when many).
    #[error("unknown template: {id} (available: {})", crate::adapter::candidate_list(.id, .available.iter().map(String::as_str)))]
    UnknownTemplate { id: String, available: Vec<String> },
    /// A required parameter was not provided.
    #[error("template '{template}' requires parameter '{param}'")]
    MissingParam { template: String, param: String },
    /// A parameter value doesn't match its type constraint.
    #[error("parameter '{param}': expected {expected}, got '{got}'")]
    InvalidParamType {
        param: String,
        expected: String,
        got: String,
    },
    /// The catalog JSON failed to parse.
    #[error("catalog parse error: {0}")]
    CatalogParseError(String),
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// Registry providing lookup, validation, and instantiation of property templates.
pub struct TemplateRegistry {
    templates: HashMap<String, PropertyTemplate>,
}

impl TemplateRegistry {
    /// Load the built-in template catalog (compiled into the binary).
    pub fn builtin() -> Self {
        let json = include_str!("builtin_templates.json");
        Self::from_json(json).expect("built-in template catalog must be valid JSON")
    }

    /// Load a catalog from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, TemplateError> {
        Self::from_json_in_layer(json, "builtin", None)
    }

    fn from_json_in_layer(
        json: &str,
        layer: &str,
        file: Option<&std::path::Path>,
    ) -> Result<Self, TemplateError> {
        let catalog: TemplateCatalog = serde_json::from_str(json).map_err(|e| {
            TemplateError::CatalogParseError(match file {
                Some(f) => format!("{}: {e}", f.display()),
                None => e.to_string(),
            })
        })?;
        let mut templates = HashMap::new();
        for mut t in catalog.templates {
            t.origin = Some(TemplateOrigin {
                layer: layer.to_string(),
                pack: catalog.pack_id.clone(),
                file: file.map(|f| f.display().to_string()),
                entitlement: catalog.entitlement.clone(),
            });
            templates.insert(t.id.clone(), t);
        }
        Ok(TemplateRegistry { templates })
    }

    /// Build a registry from its layers: built-in, then the system directory, the deployment's
    /// packs and the project's packs, each overriding the previous by template ID; then keep only
    /// the enabled domains. A pack that does not read or parse is an error naming the file.
    pub fn load(sources: &TemplateSources) -> Result<Self, TemplateError> {
        let mut reg = Self::builtin();
        let read = |path: &std::path::Path, layer: &str| -> Result<Self, TemplateError> {
            let json = std::fs::read_to_string(path).map_err(|e| {
                TemplateError::CatalogParseError(format!("{}: {e}", path.display()))
            })?;
            Self::from_json_in_layer(&json, layer, Some(path))
        };
        if let Some(dir) = &sources.system_dir
            && dir.is_dir()
        {
            let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
                .map_err(|e| TemplateError::CatalogParseError(format!("{}: {e}", dir.display())))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect();
            files.sort();
            for f in files {
                reg.merge(read(&f, "system")?);
            }
        }
        for f in &sources.deployment {
            reg.merge(read(f, "deployment")?);
        }
        for f in &sources.project {
            reg.merge(read(f, "project")?);
        }
        if let Some(enabled) = &sources.enabled_domains {
            reg.templates.retain(|_, t| {
                t.domains
                    .iter()
                    .any(|d| *d == TemplateDomain::Universal || enabled.contains(d))
            });
        }
        Ok(reg)
    }

    /// mununu#966 — [`configured`](Self::configured) with no project files and the error already
    /// worded for a caller's message (`the template catalog: <why>`): the form every surface
    /// that has no project pack list used to build and map by hand (the API's template routes,
    /// a CTXDSL `template` clause, the XState and extraction adapters). The caller wraps the
    /// string in its own error type.
    pub fn configured_default() -> Result<Self, String> {
        Self::configured(&[]).map_err(|e| format!("the template catalog: {e}"))
    }

    /// The registry this process should use: the built-in catalog, the system pack directory, the
    /// deployment configuration's packs and domains ([`crate::deployment::current`]) and the
    /// project's `project_files`.
    pub fn configured(project_files: &[std::path::PathBuf]) -> Result<Self, TemplateError> {
        let deployment = crate::deployment::current().map_err(TemplateError::CatalogParseError)?;
        let enabled_domains = deployment
            .enabled_domains
            .as_ref()
            .map(|ds| {
                ds.iter()
                    .map(|d| d.parse::<TemplateDomain>())
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()
            .map_err(TemplateError::CatalogParseError)?;
        Self::load(&TemplateSources {
            system_dir: Some(std::path::PathBuf::from(SYSTEM_TEMPLATE_DIR)),
            deployment: deployment.template_files,
            project: project_files.to_vec(),
            enabled_domains,
        })
    }

    /// Merge another registry's templates into this one (other overrides on conflict).
    pub fn merge(&mut self, other: TemplateRegistry) {
        self.templates.extend(other.templates);
    }

    /// List all templates applicable to a given domain.
    pub fn for_domain(&self, domain: TemplateDomain) -> Vec<&PropertyTemplate> {
        self.templates
            .values()
            .filter(|t| {
                t.domains.contains(&TemplateDomain::Universal) || t.domains.contains(&domain)
            })
            .collect()
    }

    /// Get a template by ID.
    pub fn get(&self, id: &str) -> Option<&PropertyTemplate> {
        self.templates.get(id)
    }

    /// Every template id in the registry, sorted — the candidates an "unknown template"
    /// refusal names (mununu#1121).
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.templates.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Return the full catalog (for API serialization), templates sorted by ID.
    pub fn catalog(&self) -> TemplateCatalog {
        let mut templates: Vec<PropertyTemplate> = self.templates.values().cloned().collect();
        templates.sort_by(|a, b| a.id.cmp(&b.id));
        TemplateCatalog {
            version: "1.0".to_string(),
            pack_id: None,
            domains: Vec::new(),
            entitlement: None,
            templates,
        }
    }

    /// Instantiate a template with concrete argument bindings.
    ///
    /// Validates required params, applies defaults, performs `${PARAM}`
    /// substitution, and returns a ready-to-use `InstantiatedProperty`.
    pub fn instantiate(&self, tref: &TemplateRef) -> Result<InstantiatedProperty, TemplateError> {
        let template =
            self.templates
                .get(&tref.template)
                .ok_or_else(|| TemplateError::UnknownTemplate {
                    id: tref.template.clone(),
                    available: self.ids(),
                })?;

        // Build effective args: user-provided + defaults
        let mut effective_args: HashMap<String, String> = HashMap::new();
        for param in &template.params {
            if let Some(val) = tref.args.get(&param.name) {
                validate_param_value(param, val)?;
                effective_args.insert(param.name.clone(), val.clone());
            } else if let Some(default) = &param.default {
                effective_args.insert(param.name.clone(), default.clone());
            } else if param.required {
                return Err(TemplateError::MissingParam {
                    template: tref.template.clone(),
                    param: param.name.clone(),
                });
            }
        }

        // Substitute ${PARAM} placeholders in the formula pattern; an RTL condition goes in
        // parentheses so `!${BAD}` negates the whole of `a && b`.
        // mununu#1485 — a fixpoint variable of the pattern that an argument spells (`X` for
        // `TARGET = X`) is renamed first: the parser would read the argument as the variable.
        let spelled: std::collections::HashSet<String> = effective_args
            .values()
            .flat_map(|value| crate::mu_calculus::identifiers_in(value))
            .collect();
        let mut formula = rename_captured_binders(&template.formula_pattern, &spelled);
        for (name, value) in &effective_args {
            let is_atom = template
                .params
                .iter()
                .any(|p| &p.name == name && matches!(p.param_type, ParamType::RtlAtom));
            let value = if is_atom {
                format!("({value})")
            } else {
                value.clone()
            };
            formula = formula.replace(&format!("${{{name}}}"), &value);
        }

        // Derive PropertyKind and PropertyRole from template metadata
        let kind = parse_property_kind(&template.kind);
        let role = parse_property_role(&template.role);

        // A descriptive property name, in the template's parameter order (deterministic: a
        // `HashMap` walk gave a different name from run to run for two or more parameters).
        let name = if effective_args.is_empty() {
            template.id.clone()
        } else {
            let args_suffix: Vec<String> = template
                .params
                .iter()
                .filter_map(|p| {
                    effective_args
                        .get(&p.name)
                        .map(|v| format!("{}_{v}", p.name))
                })
                .collect();
            format!("{}_{}", template.id, args_suffix.join("_"))
        };

        Ok(InstantiatedProperty {
            name,
            kind,
            formula,
            role,
            source_template: template.id.clone(),
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// `pattern` with every fixpoint variable that `spelled` contains renamed (`X` to `X_1`, or
/// the first `X_<n>` nothing spells), everywhere but inside a `${PARAM}` placeholder.
///
/// SOUNDNESS: without it `reachable` with `TARGET = X` was `mu X. (X || <> X)`, which no state
/// satisfies: an answer that depended on the name of a state (mununu#1485). Pinned by
/// `x1485_a_template_variable_is_renamed_away_from_an_argument`.
fn rename_captured_binders(pattern: &str, spelled: &std::collections::HashSet<String>) -> String {
    let is_part = |c: char| c.is_alphanumeric() || c == '_';
    // The tokens: identifiers, placeholders (kept whole), everything else.
    let mut tokens: Vec<(bool, String)> = Vec::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '$' && chars.get(i + 1) == Some(&'{') {
            let end = (i..chars.len())
                .find(|j| chars[*j] == '}')
                .unwrap_or(chars.len() - 1);
            tokens.push((false, chars[i..=end].iter().collect()));
            i = end + 1;
        } else if is_part(c) {
            let end = (i..chars.len())
                .find(|j| !is_part(chars[*j]))
                .unwrap_or(chars.len());
            tokens.push((true, chars[i..end].iter().collect()));
            i = end;
        } else {
            tokens.push((false, c.to_string()));
            i += 1;
        }
    }
    let identifiers: Vec<&str> = tokens
        .iter()
        .filter(|(is_identifier, _)| *is_identifier)
        .map(|(_, text)| text.as_str())
        .collect();
    let binders: std::collections::BTreeSet<&str> = identifiers
        .windows(2)
        .filter(|pair| matches!(pair[0], "mu" | "nu" | "μ" | "ν"))
        .map(|pair| pair[1])
        .filter(|binder| spelled.contains(*binder))
        .collect();
    if binders.is_empty() {
        return pattern.to_owned();
    }
    let renamed: HashMap<&str, String> = binders
        .iter()
        .map(|binder| {
            let mut n = 1usize;
            loop {
                let name = format!("{binder}_{n}");
                if !spelled.contains(&name) && !identifiers.contains(&name.as_str()) {
                    return (*binder, name);
                }
                n += 1;
            }
        })
        .collect();
    tokens
        .iter()
        .map(|(is_identifier, text)| match renamed.get(text.as_str()) {
            Some(name) if *is_identifier => name.as_str(),
            _ => text.as_str(),
        })
        .collect()
}

fn validate_param_value(param: &TemplateParam, value: &str) -> Result<(), TemplateError> {
    match &param.param_type {
        ParamType::Predicate | ParamType::State => {
            // Must be a valid identifier: alphanumeric + underscore
            if !value.chars().all(|c| c.is_alphanumeric() || c == '_') || value.is_empty() {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: "identifier (alphanumeric + underscore)".to_string(),
                    got: value.to_string(),
                });
            }
        }
        ParamType::Integer { min, max } => {
            let n: i64 = value.parse().map_err(|_| TemplateError::InvalidParamType {
                param: param.name.clone(),
                expected: "integer".to_string(),
                got: value.to_string(),
            })?;
            if let Some(lo) = min
                && n < *lo
            {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: format!("integer >= {lo}"),
                    got: value.to_string(),
                });
            }
            if let Some(hi) = max
                && n > *hi
            {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: format!("integer <= {hi}"),
                    got: value.to_string(),
                });
            }
        }
        ParamType::Label => {
            // Labels can contain alphanumeric, underscore, and sometimes dots
            if value.is_empty() {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: "non-empty label".to_string(),
                    got: value.to_string(),
                });
            }
        }
        ParamType::Expression => {
            // Free-form: no validation beyond non-empty
            if value.is_empty() {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: "non-empty expression".to_string(),
                    got: value.to_string(),
                });
            }
        }
        ParamType::RtlAtom => {
            // A boolean condition: it parses, and it has no fixpoint or modality of its own.
            fn boolean(f: &crate::mu_calculus::Formula, id: crate::mu_calculus::NodeId) -> bool {
                use crate::mu_calculus::Node;
                match f.node(id) {
                    Node::True | Node::False | Node::Predicate(_) => true,
                    Node::Not(a) => boolean(f, *a),
                    Node::And(a, b) | Node::Or(a, b) => boolean(f, *a) && boolean(f, *b),
                    _ => false,
                }
            }
            let ok = crate::mu_calculus::parser::parse(value)
                .map(|f| boolean(&f, f.root()))
                .unwrap_or(false);
            if !ok {
                return Err(TemplateError::InvalidParamType {
                    param: param.name.clone(),
                    expected: "a boolean RTL condition (`state_q == 3`, `a && !b`)".to_string(),
                    got: value.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn parse_property_kind(s: &str) -> PropertyKind {
    match s {
        "safety" => PropertyKind::Safety,
        "liveness" => PropertyKind::Liveness,
        "fairness" => PropertyKind::Fairness,
        _ => PropertyKind::Safety,
    }
}

fn parse_property_role(s: &str) -> PropertyRole {
    match s {
        "assumption" => PropertyRole::Assumption,
        "guarantee" => PropertyRole::Guarantee,
        "invariant" => PropertyRole::Invariant,
        _ => PropertyRole::Standalone,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    /// mununu#966 — a JSON `args` object with a repeated key is refused naming the key; before,
    /// serde kept the last value. A key given once, or no `args`, reads as before.
    #[test]
    fn a_template_ref_with_a_repeated_json_arg_is_refused() {
        let err = serde_json::from_str::<TemplateRef>(
            r#"{"template": "reachable", "args": {"TARGET": "S", "TARGET": "T"}}"#,
        )
        .expect_err("a repeated key is refused");
        assert!(err.to_string().contains("`TARGET` is given twice"), "{err}");
        let ok: TemplateRef =
            serde_json::from_str(r#"{"template": "reachable", "args": {"TARGET": "S"}}"#)
                .expect("one binding");
        assert_eq!(ok.args["TARGET"], "S");
        let none: TemplateRef =
            serde_json::from_str(r#"{"template": "no_deadlock"}"#).expect("no args");
        assert!(none.args.is_empty());
    }

    use super::*;

    #[test]
    fn load_builtin_catalog() {
        let reg = TemplateRegistry::builtin();
        assert!(
            reg.templates.len() >= 7,
            "expected at least 7 built-in templates, got {}",
            reg.templates.len()
        );
    }

    /// mununu#1485 — an argument spelled like a fixpoint variable of the pattern is an atom,
    /// not the variable: every built-in template, with every argument named after each of
    /// its pattern's variables, has as many atoms as under a neutral name.
    #[test]
    fn x1485_a_template_variable_is_renamed_away_from_an_argument() {
        use crate::mu_calculus::Node;
        let reg = TemplateRegistry::builtin();
        let atoms = |formula: &str| -> usize {
            crate::mu_calculus::parser::parse(formula)
                .unwrap_or_else(|e| panic!("`{formula}`: {e:?}"))
                .nodes()
                .iter()
                .filter(|n| matches!(n, Node::Predicate(_)))
                .count()
        };
        let mut cells = 0;
        for id in reg.ids() {
            let template = &reg.templates[&id];
            let with = |value: &str| -> Option<String> {
                let args = template
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), value.to_owned()))
                    .collect();
                reg.instantiate(&TemplateRef {
                    template: id.clone(),
                    args,
                })
                .ok()
                .map(|i| i.formula)
            };
            // A template whose parameters are not atoms (a label, a number) is not in scope.
            let Some(neutral) = with("qq") else { continue };
            if crate::mu_calculus::parser::parse(&neutral).is_err() {
                continue;
            }
            for name in ["X", "Y", "Z", "W", "X_1"] {
                let Some(formula) = with(name) else { continue };
                assert_eq!(
                    atoms(&formula),
                    atoms(&neutral),
                    "template `{id}` with every argument `{name}`: `{formula}`"
                );
                cells += 1;
            }
        }
        assert!(cells >= 40, "{cells} cells");
        assert_eq!(
            rename_captured_binders(
                "nu X. ((!${X} || mu Y. (${RESPONSE} || <> Y)) && [] X)",
                &["X".to_owned(), "X_1".to_owned()].into_iter().collect()
            ),
            "nu X_2. ((!${X} || mu Y. (${RESPONSE} || <> Y)) && [] X_2)"
        );
    }

    #[test]
    fn instantiate_no_deadlock() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "no_deadlock".to_string(),
            args: HashMap::new(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert_eq!(result.name, "no_deadlock");
        assert_eq!(result.kind, PropertyKind::Safety);
        assert!(result.formula.contains("nu X"));
        assert!(result.formula.contains("<> true"));
        assert!(!result.formula.contains("${"));
    }

    #[test]
    fn instantiate_reachable_with_target() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "reachable".to_string(),
            args: [("TARGET".to_string(), "Idle".to_string())]
                .into_iter()
                .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("Idle"));
        assert!(!result.formula.contains("${TARGET}"));
        assert_eq!(result.kind, PropertyKind::Liveness);
    }

    #[test]
    fn instantiate_bounded_with_defaults() {
        let reg = TemplateRegistry::builtin();
        // Only provide OVERFLOW; UNDERFLOW should use default "false"
        let tref = TemplateRef {
            template: "bounded".to_string(),
            args: [("OVERFLOW".to_string(), "fill_5".to_string())]
                .into_iter()
                .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("fill_5"));
        assert!(result.formula.contains("false"));
        assert!(!result.formula.contains("${"));
    }

    #[test]
    fn missing_required_param_errors() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "reachable".to_string(),
            args: HashMap::new(),
        };
        let err = reg.instantiate(&tref).unwrap_err();
        assert!(matches!(err, TemplateError::MissingParam { .. }));
    }

    #[test]
    fn unknown_template_errors() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "nonexistent".to_string(),
            args: HashMap::new(),
        };
        let err = reg.instantiate(&tref).unwrap_err();
        assert!(matches!(err, TemplateError::UnknownTemplate { .. }));
        // mununu#1121 — the refusal names the registry's ids (nearest few when many).
        let text = err.to_string();
        assert!(text.contains("unknown template: nonexistent"), "{text}");
        assert!(text.contains("(available: "), "{text}");
        assert!(
            reg.ids().iter().any(|id| text.contains(id.as_str())),
            "{text} names no registry id"
        );
    }

    #[test]
    fn invalid_predicate_param_errors() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "reachable".to_string(),
            args: [("TARGET".to_string(), "bad state!".to_string())]
                .into_iter()
                .collect(),
        };
        let err = reg.instantiate(&tref).unwrap_err();
        assert!(matches!(err, TemplateError::InvalidParamType { .. }));
    }

    #[test]
    fn filter_by_domain() {
        let reg = TemplateRegistry::builtin();
        let universal = reg.for_domain(TemplateDomain::Universal);
        let agentic = reg.for_domain(TemplateDomain::Agentic);
        // All universal templates should appear in agentic domain results
        assert!(agentic.len() >= universal.len());
    }

    #[test]
    fn mutual_exclusion_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "mutual_exclusion".to_string(),
            args: [
                ("A".to_string(), "P1_Active".to_string()),
                ("B".to_string(), "P2_Active".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("P1_Active"));
        assert!(result.formula.contains("P2_Active"));
        assert!(result.formula.contains("!"));
    }

    #[test]
    fn response_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "response".to_string(),
            args: [
                ("TRIGGER".to_string(), "req".to_string()),
                ("RESPONSE".to_string(), "ack".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("req"));
        assert!(result.formula.contains("ack"));
        assert_eq!(result.kind, PropertyKind::Liveness);
    }

    #[test]
    fn label_blocked_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "label_blocked_in_state".to_string(),
            args: [
                ("STATE".to_string(), "Empty".to_string()),
                ("LABEL".to_string(), "ev_get".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("Empty"));
        assert!(result.formula.contains("ev_get"));
    }

    #[test]
    fn catalog_round_trips() {
        let reg = TemplateRegistry::builtin();
        let catalog = reg.catalog();
        let json = serde_json::to_string(&catalog).unwrap();
        let reg2 = TemplateRegistry::from_json(&json).unwrap();
        assert_eq!(reg.templates.len(), reg2.templates.len());
    }

    /// Concurrency-template suite (compositional MCP). Confirms all five new
    /// templates are registered, instantiate cleanly, and produce formulas
    /// with the expected param substitutions. The pair `no_clobber` /
    /// `clobber_reachable` is asserted together — they're meant to ship as
    /// a non-vacuous safety+witness pair.
    #[test]
    fn concurrency_templates_registered() {
        let reg = TemplateRegistry::builtin();
        for id in [
            "no_clobber",
            "clobber_reachable",
            "mutual_exclusion_3",
            "bounded_handoff",
            "no_lost_update",
            "no_delegation_cycle",
            "eventual_completion",
        ] {
            assert!(
                reg.get(id).is_some(),
                "expected concurrency template `{id}` to be registered"
            );
        }
        // Every concurrency template must be in the `agentic` domain
        // listing — that's the headline domain for compositional MCP.
        let agentic = reg.for_domain(TemplateDomain::Agentic);
        let agentic_ids: Vec<&str> = agentic.iter().map(|t| t.id.as_str()).collect();
        for id in [
            "no_clobber",
            "clobber_reachable",
            "bounded_handoff",
            "no_lost_update",
            "no_delegation_cycle",
            "eventual_completion",
        ] {
            assert!(
                agentic_ids.contains(&id),
                "expected `{id}` to surface for the agentic domain, got {:?}",
                agentic_ids
            );
        }
    }

    #[test]
    fn no_clobber_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "no_clobber".to_string(),
            args: [("RESOURCE_CORRUPT".to_string(), "F_clobbered".to_string())]
                .into_iter()
                .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("F_clobbered"));
        assert!(result.formula.contains("nu X."));
        assert_eq!(result.kind, PropertyKind::Safety);
    }

    #[test]
    fn clobber_reachable_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "clobber_reachable".to_string(),
            args: [("RESOURCE_CORRUPT".to_string(), "F_clobbered".to_string())]
                .into_iter()
                .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("F_clobbered"));
        assert!(result.formula.contains("mu X."));
        assert_eq!(result.kind, PropertyKind::Liveness);
    }

    #[test]
    fn mutual_exclusion_3_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "mutual_exclusion_3".to_string(),
            args: [
                ("A".to_string(), "X1".to_string()),
                ("B".to_string(), "X2".to_string()),
                ("C".to_string(), "X3".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("X1"));
        assert!(result.formula.contains("X2"));
        assert!(result.formula.contains("X3"));
        // Three pairwise-exclusion clauses.
        assert!(result.formula.matches("&&").count() >= 3);
    }

    #[test]
    fn bounded_handoff_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "bounded_handoff".to_string(),
            args: [
                ("HANDOFF_TRIGGERED".to_string(), "Req".to_string()),
                ("HANDOFF_COMPLETE".to_string(), "Ack".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("Req"));
        assert!(result.formula.contains("Ack"));
        assert_eq!(result.kind, PropertyKind::Liveness);
    }

    #[test]
    fn no_delegation_cycle_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "no_delegation_cycle".to_string(),
            args: [
                (
                    "FORWARD".to_string(),
                    "Manager_Delegated_To_Worker".to_string(),
                ),
                (
                    "BACKWARD".to_string(),
                    "Worker_Delegating_To_Manager".to_string(),
                ),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("Manager_Delegated_To_Worker"));
        assert!(result.formula.contains("Worker_Delegating_To_Manager"));
        // Nested nu Y. inside the response-shaped guard.
        assert!(result.formula.contains("nu X."));
        assert!(result.formula.contains("nu Y."));
        assert_eq!(result.kind, PropertyKind::Safety);
    }

    #[test]
    fn eventual_completion_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "eventual_completion".to_string(),
            args: [
                ("TASK_STARTED".to_string(), "Crew_Dispatched".to_string()),
                ("TASK_DONE".to_string(), "Crew_Done".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("Crew_Dispatched"));
        assert!(result.formula.contains("Crew_Done"));
        assert!(result.formula.contains("mu Y."));
        assert_eq!(result.kind, PropertyKind::Liveness);
    }

    #[test]
    fn no_lost_update_template() {
        let reg = TemplateRegistry::builtin();
        let tref = TemplateRef {
            template: "no_lost_update".to_string(),
            args: [
                ("WRITE_STARTED".to_string(), "WriteIssued".to_string()),
                ("WRITE_VISIBLE".to_string(), "WritePersisted".to_string()),
            ]
            .into_iter()
            .collect(),
        };
        let result = reg.instantiate(&tref).unwrap();
        assert!(result.formula.contains("WriteIssued"));
        assert!(result.formula.contains("WritePersisted"));
        assert_eq!(result.kind, PropertyKind::Safety);
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;

    fn pack(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    /// A later layer overrides an earlier one by template ID, every template reports where it came
    /// from, and `enabled_domains` keeps one domain plus the universal templates.
    #[test]
    fn layers_override_by_id_report_their_origin_and_filter_by_domain() {
        let dir = tempfile::tempdir().unwrap();
        let tmpl = |id: &str, domain: &str, f: &str| {
            format!(
                r#"{{"id":"{id}","display_name":"{id}","description":"d","kind":"safety","domains":["{domain}"],"formula_pattern":"{f}"}}"#
            )
        };
        let deployment = pack(
            dir.path(),
            "deploy.json",
            &format!(
                r#"{{"version":"1","pack_id":"acme-rtl","entitlement":"acme.rtl","templates":[{},{}]}}"#,
                tmpl("never", "universal", "deployment-never"),
                tmpl("acme_rtl_only", "rtl", "true")
            ),
        );
        let project = pack(
            dir.path(),
            "project.json",
            &format!(
                r#"{{"version":"1","templates":[{}]}}"#,
                tmpl("acme_agentic_only", "agentic", "true")
            ),
        );
        let reg = TemplateRegistry::load(&TemplateSources {
            system_dir: None,
            deployment: vec![deployment.clone()],
            project: vec![project],
            enabled_domains: Some(vec![TemplateDomain::Rtl]),
        })
        .unwrap();
        let never = reg.get("never").unwrap();
        assert_eq!(never.formula_pattern, "deployment-never");
        let origin = never.origin.as_ref().unwrap();
        assert_eq!(origin.layer, "deployment");
        assert_eq!(origin.pack.as_deref(), Some("acme-rtl"));
        assert_eq!(origin.entitlement.as_deref(), Some("acme.rtl"));
        assert!(reg.get("acme_rtl_only").is_some());
        assert!(
            reg.get("acme_agentic_only").is_none(),
            "an agentic-only template is outside the enabled domains"
        );
        assert_eq!(
            reg.get("reachable").unwrap().origin.as_ref().unwrap().layer,
            "builtin"
        );
    }

    #[test]
    fn a_pack_that_does_not_parse_is_an_error_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let bad = pack(dir.path(), "bad.json", "{ not json");
        let err = TemplateRegistry::load(&TemplateSources {
            project: vec![bad],
            ..Default::default()
        })
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
        assert!(err.contains("bad.json"), "{err}");
    }

    /// The instance name follows the template's parameter order (it used to follow a `HashMap`).
    #[test]
    fn instance_names_are_deterministic() {
        let reg = TemplateRegistry::builtin();
        let t = reg
            .catalog()
            .templates
            .into_iter()
            .find(|t| t.params.len() >= 2)
            .expect("a two-parameter built-in");
        let args: HashMap<String, String> = t
            .params
            .iter()
            .map(|p| (p.name.clone(), format!("v_{}", p.name.to_lowercase())))
            .collect();
        let expected = format!(
            "{}_{}",
            t.id,
            t.params
                .iter()
                .map(|p| format!("{}_v_{}", p.name, p.name.to_lowercase()))
                .collect::<Vec<_>>()
                .join("_")
        );
        for _ in 0..8 {
            let tref = TemplateRef {
                template: t.id.clone(),
                args: args.clone(),
            };
            assert_eq!(reg.instantiate(&tref).unwrap().name, expected);
        }
    }

    #[test]
    fn domains_parse_and_unknown_ones_are_refused() {
        assert_eq!("RTL".parse::<TemplateDomain>(), Ok(TemplateDomain::Rtl));
        assert!("hardware".parse::<TemplateDomain>().is_err());
    }

    /// mununu#1121 — a domain's name is the spelling the domain filter parses.
    #[test]
    fn x1121_the_template_domain_name_round_trips_through_the_parser() {
        for d in [
            TemplateDomain::Rtl,
            TemplateDomain::Agentic,
            TemplateDomain::Software,
            TemplateDomain::Synthesis,
            TemplateDomain::Universal,
        ] {
            assert_eq!(d.as_str().parse::<TemplateDomain>(), Ok(d));
        }
    }
}

//! The deployment configuration (`mununu.toml`): what one installation of mununu exposes.
//!
//! > Source of truth: [`DeploymentConfig`] — surface: (CLI+API), through the global
//! > `--deployment-config FILE` flag, `mununu server --config FILE`, or `MUNUNU_DEPLOYMENT_CONFIG`.
//!
//! ```toml
//! # mununu.toml
//! enabled_domains = ["rtl", "universal"]   # optional: the template domains this deployment shows
//!
//! [templates]
//! files = ["packs/rtl-safety.json"]        # template packs, relative to this file
//! ```
//!
//! A `[licensing]` table, which up to 0.5.12 named the licence file and the usage ledger, is
//! still accepted and ignored, whatever it holds: an installation that kept it starts as before.
//! `mununu licence status` says that it does nothing ([`crate::licence`]).
//!
//! The configuration is process-wide: the CLI installs it once at start-up ([`install`]) and every
//! template lookup reads it ([`current`]); without an installed file, `MUNUNU_DEPLOYMENT_CONFIG`
//! names one; without either, the deployment is the defaults (built-in templates, every domain).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

/// A parsed `mununu.toml`, with every relative path resolved against the file's directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeploymentConfig {
    /// Where the configuration came from (`None` for the defaults).
    pub source: Option<PathBuf>,
    /// Template pack files this deployment adds to the built-in catalog.
    pub template_files: Vec<PathBuf>,
    /// The template domains this deployment exposes (`None` = all).
    pub enabled_domains: Option<Vec<String>>,
    /// The keys of a `[licensing]` table, when the file has one (`Some(vec![])` for an empty
    /// table). The table is ignored: mununu reads no licence file and writes no usage ledger.
    /// Kept only so `mununu licence status` can say so ([`crate::licence::status`]).
    pub retired_licensing_keys: Option<Vec<String>>,
    /// mununu#934 — `[server] cors_origins`: browser origins allowed beside loopback, exactly as
    /// a browser sends them (`https://ui.example.com`). Empty = loopback only.
    pub cors_origins: Vec<String>,
    /// mununu#935 — `[server] file_root`: when set, every server-side path an API request names
    /// must lie under it once canonicalised (the bundle sets `/work`), and (mununu#994) an inline
    /// source's `` `include `` may name only a file sent with the request. Unset = no confinement,
    /// the behaviour of a developer's local server.
    pub file_root: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    enabled_domains: Option<Vec<String>>,
    #[serde(default)]
    templates: Option<RawTemplates>,
    /// Accepted and ignored, with any content: the table of the removed licence file.
    #[serde(default)]
    licensing: Option<toml::Table>,
    #[serde(default)]
    server: Option<RawServer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    #[serde(default)]
    cors_origins: Vec<String>,
    #[serde(default)]
    file_root: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTemplates {
    #[serde(default)]
    files: Vec<PathBuf>,
}

impl DeploymentConfig {
    /// Read and validate a `mununu.toml`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("deployment config {}: {e}", path.display()))?;
        Self::parse(&text, path)
    }

    /// Parse `text` as if read from `path` (relative template files resolve against its directory).
    pub fn parse(text: &str, path: &Path) -> Result<Self, String> {
        let raw: RawConfig = toml::from_str(text)
            .map_err(|e| format!("deployment config {}: {e}", path.display()))?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let resolve = |f: PathBuf| if f.is_absolute() { f } else { base.join(f) };
        let template_files = raw
            .templates
            .map(|t| t.files)
            .unwrap_or_default()
            .into_iter()
            .map(resolve)
            .collect();
        let retired_licensing_keys = raw.licensing.map(|t| t.keys().cloned().collect());
        let (cors_origins, file_root) = match raw.server {
            Some(s) => (s.cors_origins, s.file_root.map(resolve)),
            None => (Vec::new(), None),
        };
        Ok(DeploymentConfig {
            source: Some(path.to_path_buf()),
            template_files,
            enabled_domains: raw.enabled_domains,
            retired_licensing_keys,
            cors_origins,
            file_root,
        })
    }
}

static INSTALLED: OnceLock<DeploymentConfig> = OnceLock::new();

/// Install the process-wide configuration (the CLI does this once, from `--deployment-config` or
/// `server --config`). A second call is an error: the deployment does not change mid-process.
pub fn install(config: DeploymentConfig) -> Result<(), String> {
    INSTALLED
        .set(config)
        .map_err(|_| "the deployment configuration is already installed".to_string())
}

/// The configuration in force: the installed one, else the file `MUNUNU_DEPLOYMENT_CONFIG` names,
/// else the defaults. An unreadable `MUNUNU_DEPLOYMENT_CONFIG` file is an error, never a silent
/// fallback to the defaults.
pub fn current() -> Result<DeploymentConfig, String> {
    if let Some(c) = INSTALLED.get() {
        return Ok(c.clone());
    }
    match std::env::var_os("MUNUNU_DEPLOYMENT_CONFIG") {
        Some(p) if !p.is_empty() => DeploymentConfig::load(Path::new(&p)),
        _ => Ok(DeploymentConfig::default()),
    }
}

/// Why a path is not one the server may read for a caller ([`resolve_under`]).
#[cfg_attr(not(feature = "api"), allow(dead_code))]
#[derive(Debug)]
pub(crate) enum Escape {
    /// The path does not canonicalise (it does not exist, or a component cannot be read).
    Unresolvable(std::io::Error),
    /// The path canonicalises to a location outside the root.
    Outside,
}

/// The canonical form of a `[server] file_root`, the form [`resolve_under`] compares against.
// Read only by the server's request checks; see `codesign::include_scan` for the same posture.
#[cfg_attr(not(feature = "api"), allow(dead_code))]
pub(crate) fn canonical_root(root: &Path) -> std::io::Result<PathBuf> {
    root.canonicalize()
}

/// The one decision "this path lies under the server's `file_root`": `path` canonicalised (so
/// neither `..` nor a symlink can leave) must start with `canonical_root`
/// ([`canonical_root`]). Every path the server resolves for a caller under a root goes through
/// it: the request's path fields and the paths inside a verify config (mununu#935), and the
/// headers the C include scan follows (mununu#994). `tests/policy` enumerates the callers and
/// fails on a path resolved beside it.
#[cfg_attr(not(feature = "api"), allow(dead_code))]
pub(crate) fn resolve_under(canonical_root: &Path, path: &Path) -> Result<PathBuf, Escape> {
    let real = path.canonicalize().map_err(Escape::Unresolvable)?;
    if real.starts_with(canonical_root) {
        Ok(real)
    } else {
        Err(Escape::Outside)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_resolves_pack_paths_against_its_directory() {
        let c = DeploymentConfig::parse(
            "enabled_domains = [\"rtl\"]\n[templates]\nfiles = [\"packs/a.json\", \"/abs/b.json\"]\n[licensing]\nfile = \"mununu.lic\"\nledger = \"usage.ndjson\"\n",
            Path::new("/etc/mununu/mununu.toml"),
        )
        .unwrap();
        assert_eq!(
            c.template_files,
            vec![
                PathBuf::from("/etc/mununu/packs/a.json"),
                PathBuf::from("/abs/b.json")
            ]
        );
        assert_eq!(c.enabled_domains, Some(vec!["rtl".to_string()]));
        assert_eq!(
            c.retired_licensing_keys,
            Some(vec!["file".to_string(), "ledger".to_string()])
        );
    }

    /// The table of the removed licence file is accepted with any content, so a configuration
    /// written for 0.5.12 or earlier still loads; only its keys are kept, for the status note.
    #[test]
    fn a_licensing_table_is_accepted_and_ignored_whatever_it_holds() {
        for (text, keys) in [
            ("[licensing]\n", Some(vec![])),
            ("[licensing]\nfile = \"mununu.lic\"\n", Some(vec!["file"])),
            ("[licensing]\nledger = \"u.ndjson\"\n", Some(vec!["ledger"])),
            ("[licensing]\nkey = 3\n", Some(vec!["key"])),
            ("enabled_domains = []\n", None),
        ] {
            let c = DeploymentConfig::parse(text, Path::new("m.toml")).unwrap();
            let keys = keys.map(|k| k.into_iter().map(str::to_string).collect::<Vec<_>>());
            assert_eq!(c.retired_licensing_keys, keys, "{text}");
        }
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let err =
            DeploymentConfig::parse("enabled_domain = []\n", Path::new("m.toml")).unwrap_err();
        assert!(err.contains("enabled_domain"), "{err}");
    }

    /// The one decision under a `file_root`: a path inside resolves to its canonical form, a
    /// `..` that leaves is outside, a path that does not exist does not resolve.
    #[test]
    fn resolve_under_accepts_inside_and_names_why_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = canonical_root(dir.path()).expect("the root canonicalises");
        std::fs::create_dir(root.join("in")).expect("mkdir");
        std::fs::write(root.join("in").join("a.sv"), "").expect("write");
        let inside = resolve_under(&root, &root.join("in").join("a.sv")).expect("inside");
        assert!(inside.starts_with(&root) && inside.ends_with("a.sv"));
        let up = root.join("in").join("..").join("..");
        assert!(matches!(resolve_under(&root, &up), Err(Escape::Outside)));
        assert!(matches!(
            resolve_under(&root, &root.join("missing.sv")),
            Err(Escape::Unresolvable(_))
        ));
    }

    /// mununu#934 / #935 — the `[server]` table, and the bundle's own `deploy/mununu.toml` parses
    /// with the confinement it promises (`file_root = "/work"`).
    #[test]
    fn the_server_table_parses_and_the_bundle_config_confines_to_work() {
        let cfg = DeploymentConfig::parse(
            "[server]\ncors_origins = [\"https://ui.example.com\"]\nfile_root = \"designs\"\n",
            Path::new("/etc/mununu/mununu.toml"),
        )
        .expect("parses");
        assert_eq!(cfg.cors_origins, vec!["https://ui.example.com".to_string()]);
        assert_eq!(cfg.file_root, Some(PathBuf::from("/etc/mununu/designs")));
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/mununu.toml");
        let cfg = DeploymentConfig::load(&bundle).expect("the bundle's mununu.toml parses");
        // mununu#999 — `/work` is absolute only on Unix; on Windows it is relative (no drive),
        // so the documented rule joins it to the config file's drive (`D:/work`). The bundle is
        // a Linux container config, so the Unix reading is the one it ships with.
        #[cfg(unix)]
        assert_eq!(cfg.file_root, Some(PathBuf::from("/work")));
        #[cfg(not(unix))]
        {
            let root = cfg.file_root.as_deref().expect("the bundle sets file_root");
            assert!(
                root.is_absolute() && root.ends_with("work"),
                "{}",
                root.display()
            );
        }
        assert!(cfg.cors_origins.is_empty());
        assert!(
            DeploymentConfig::parse("[server]\nbind = 1\n", Path::new("m.toml")).is_err(),
            "an unknown [server] key is an error, like every other table"
        );
    }
}

//! The licence mununu is distributed under, as the binary reports it.
//!
//! mununu is open source under the Apache License 2.0. The binary reads no licence file, keeps
//! no first-run date and never refuses to run: every verb and the server start on every host.
//! What stays is the report — `mununu licence status`, `GET /api/v1/licence`, the `licence`
//! field of `/api/v1/health` and of every `sv verify-auto` report — with one constant answer,
//! so a reader of those fields keeps finding them.
//!
//! **What a deployment may still carry.** Up to 0.5.12 a signed `mununu.lic` governed whether
//! the binary ran, and an opt-in usage ledger recorded each `sv verify-auto` run. Both are
//! removed. A deployment that still names a licence file (`[licensing] file` in `mununu.toml`,
//! `MUNUNU_LICENSE_FILE`, `/etc/mununu/mununu.lic`) or a ledger (`[licensing] ledger`,
//! `MUNUNU_USAGE_LEDGER`) keeps working: the setting is ignored, and [`status`] names each one
//! found in `notes` so the operator can see that it does nothing. The licence-file notes are
//! printed by `licence status` only; a ledger that was asked for and is no longer written is
//! also one stderr line of the run that would have written it ([`retired_ledger_note`]).
//!
//! > Source of truth: [`status`] — surface: (CLI+API)

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The SPDX identifier of the licence mununu is distributed under.
pub const SPDX: &str = "Apache-2.0";

/// Where a deployment kept its licence file when nothing else named one. No longer read; only
/// its presence is noted by [`status`].
pub const RETIRED_SYSTEM_PATH: &str = "/etc/mununu/mununu.lic";

/// The environment variable that named a licence file. No longer read as a path; only its
/// presence is noted by [`status`].
pub const RETIRED_ENV_VAR: &str = "MUNUNU_LICENSE_FILE";

/// The environment variable that named the usage ledger. No ledger is written; only its
/// presence is noted.
pub const RETIRED_LEDGER_ENV_VAR: &str = "MUNUNU_USAGE_LEDGER";

/// The licence state. One value: the binary has no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum LicenceState {
    /// Open source: no licence file is needed, read or checked.
    OpenSource,
}

/// The full status, as `mununu licence status --json` and `GET /api/v1/licence` report it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct LicenceStatus {
    /// The state: always `open-source`.
    pub state: LicenceState,
    /// The SPDX identifier of the licence: `Apache-2.0`.
    pub licence: String,
    /// One line per setting of the removed licence file or usage ledger that this deployment
    /// still carries, and per deployment configuration that could not be read. Each setting
    /// named is ignored. Absent when there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// The summary `/api/v1/health` and every `sv verify-auto` report carry next to `build`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct LicenceSummary {
    /// The state: always `open-source`.
    pub state: LicenceState,
    /// The SPDX identifier of the licence: `Apache-2.0`.
    pub licence: String,
}

impl LicenceStatus {
    /// The summary for `/health` and the reports: the constant part, without the notes (a note
    /// describes the deployment, and a report is free of it).
    pub fn summary(&self) -> LicenceSummary {
        LicenceSummary {
            state: self.state,
            licence: self.licence.clone(),
        }
    }
}

/// The summary without looking at the deployment: what a report carries.
pub fn summary() -> LicenceSummary {
    LicenceSummary {
        state: LicenceState::OpenSource,
        licence: SPDX.to_string(),
    }
}

/// What a deployment still carries from the removed licence file and usage ledger, as the
/// inputs [`notes_for`] reads (the testable seam of [`status`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetiredSettings {
    /// The deployment configuration and the `[licensing]` keys it sets (`file`, `ledger`, or
    /// any other), when it has that table.
    pub licensing_table: Option<(String, Vec<String>)>,
    /// `MUNUNU_LICENSE_FILE` is set to a non-empty value.
    pub licence_env: bool,
    /// A file exists at [`RETIRED_SYSTEM_PATH`].
    pub system_file: bool,
    /// `MUNUNU_USAGE_LEDGER` is set to a non-empty value.
    pub ledger_env: bool,
    /// The deployment configuration could not be read; the error.
    pub config_error: Option<String>,
}

impl RetiredSettings {
    /// Read them from this process's deployment configuration, environment and file system.
    /// Only the presence of a licence file is looked at, never its content.
    pub fn read() -> Self {
        let set = |name: &str| crate::adapter::env_var::read(name).is_some_and(|v| !v.is_empty());
        let (licensing_table, config_error) = match crate::deployment::current() {
            Ok(c) => (
                c.retired_licensing_keys.map(|keys| {
                    let path = c.source.map(|p| p.display().to_string());
                    (path.unwrap_or_else(|| "mununu.toml".to_string()), keys)
                }),
                None,
            ),
            Err(e) => (None, Some(e)),
        };
        RetiredSettings {
            licensing_table,
            licence_env: set(RETIRED_ENV_VAR),
            system_file: Path::new(RETIRED_SYSTEM_PATH).is_file(),
            ledger_env: set(RETIRED_LEDGER_ENV_VAR),
            config_error,
        }
    }

    /// Whether this deployment asked for the usage ledger (`[licensing] ledger` or
    /// `MUNUNU_USAGE_LEDGER`), which is no longer written.
    pub fn asks_for_the_ledger(&self) -> bool {
        self.ledger_env
            || self
                .licensing_table
                .as_ref()
                .is_some_and(|(_, keys)| keys.iter().any(|k| k == "ledger"))
    }
}

/// One line per retired setting found. Pure.
pub fn notes_for(found: &RetiredSettings) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(e) = &found.config_error {
        notes.push(format!(
            "the deployment configuration could not be read, so it was not checked for a \
             `[licensing]` table: {e}"
        ));
    }
    if let Some((path, keys)) = &found.licensing_table {
        let what = if keys.is_empty() {
            "`[licensing]`".to_string()
        } else {
            keys.iter()
                .map(|k| format!("`[licensing] {k}`"))
                .collect::<Vec<_>>()
                .join(" and ")
        };
        let verb = if keys.len() > 1 { "are" } else { "is" };
        notes.push(format!(
            "{what} in {path} {verb} ignored: mununu reads no licence file and writes no usage \
             ledger; the `[licensing]` table can be deleted"
        ));
    }
    if found.licence_env {
        notes.push(format!(
            "{RETIRED_ENV_VAR} is set and ignored: mununu reads no licence file; the variable \
             can be unset"
        ));
    }
    if found.system_file {
        notes.push(format!(
            "{RETIRED_SYSTEM_PATH} exists and is not read: mununu reads no licence file; the \
             file can be deleted"
        ));
    }
    if found.ledger_env {
        notes.push(format!(
            "{RETIRED_LEDGER_ENV_VAR} is set and ignored: the usage ledger was removed and \
             nothing is written to it; the variable can be unset"
        ));
    }
    notes
}

/// The status of this deployment: the constant licence, and a note per retired setting found.
pub fn status() -> LicenceStatus {
    LicenceStatus {
        state: LicenceState::OpenSource,
        licence: SPDX.to_string(),
        notes: notes_for(&RetiredSettings::read()),
    }
}

/// The one line a run that would have written a usage-ledger record says instead, when this
/// deployment still asks for the ledger; `None` when it does not. The run itself is unaffected.
pub fn retired_ledger_note() -> Option<String> {
    RetiredSettings::read().asks_for_the_ledger().then(|| {
        format!(
            "the usage ledger was removed, so no record of this run is written; unset \
             {RETIRED_LEDGER_ENV_VAR} and delete `[licensing] ledger` from mununu.toml to stop \
             this line"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_one_constant_and_serialises_without_empty_notes() {
        let status = LicenceStatus {
            state: LicenceState::OpenSource,
            licence: SPDX.to_string(),
            notes: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({"state": "open-source", "licence": "Apache-2.0"})
        );
        assert_eq!(
            serde_json::to_value(summary()).unwrap(),
            serde_json::json!({"state": "open-source", "licence": "Apache-2.0"})
        );
        assert_eq!(status.summary(), summary());
    }

    /// Every retired setting is one value of "what an old deployment still carries"; each has
    /// its own line, names the thing in the operator's words and says what can be removed.
    #[test]
    fn every_retired_setting_found_gets_a_note_that_names_it() {
        assert_eq!(notes_for(&RetiredSettings::default()), Vec::<String>::new());
        let table = |keys: &[&str]| RetiredSettings {
            licensing_table: Some((
                "/etc/mununu/mununu.toml".to_string(),
                keys.iter().map(|k| k.to_string()).collect(),
            )),
            ..RetiredSettings::default()
        };
        let cases: Vec<(RetiredSettings, &[&str], bool)> = vec![
            (
                table(&["file"]),
                &["`[licensing] file` in /etc/mununu/mununu.toml is ignored"],
                false,
            ),
            (
                table(&["file", "ledger"]),
                &[
                    "`[licensing] file` and `[licensing] ledger` in /etc/mununu/mununu.toml are ignored",
                ],
                true,
            ),
            (
                table(&[]),
                &["`[licensing]` in /etc/mununu/mununu.toml"],
                false,
            ),
            (
                RetiredSettings {
                    licence_env: true,
                    ..RetiredSettings::default()
                },
                &["MUNUNU_LICENSE_FILE is set and ignored"],
                false,
            ),
            (
                RetiredSettings {
                    system_file: true,
                    ..RetiredSettings::default()
                },
                &["/etc/mununu/mununu.lic exists and is not read"],
                false,
            ),
            (
                RetiredSettings {
                    ledger_env: true,
                    ..RetiredSettings::default()
                },
                &["MUNUNU_USAGE_LEDGER is set and ignored"],
                true,
            ),
            (
                RetiredSettings {
                    config_error: Some("deployment config m.toml: no such file".to_string()),
                    ..RetiredSettings::default()
                },
                &["could not be read", "m.toml: no such file"],
                false,
            ),
        ];
        for (found, needles, asks_for_the_ledger) in cases {
            let notes = notes_for(&found);
            assert_eq!(notes.len(), 1, "{found:?} → {notes:?}");
            for needle in needles {
                assert!(notes[0].contains(needle), "{found:?} → {notes:?}");
            }
            assert_eq!(
                found.asks_for_the_ledger(),
                asks_for_the_ledger,
                "{found:?}"
            );
        }
    }

    #[test]
    fn a_set_variable_reaches_the_status_and_an_empty_one_does_not() {
        let _a = crate::adapter::env_var::override_for_test(RETIRED_ENV_VAR, "/x/mununu.lic");
        let _b = crate::adapter::env_var::override_for_test(RETIRED_LEDGER_ENV_VAR, "");
        let found = RetiredSettings::read();
        assert!(found.licence_env);
        assert!(!found.ledger_env);
    }
}

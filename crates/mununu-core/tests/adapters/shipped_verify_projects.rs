//! Every `verify.toml` under `examples/verify` gives the verdicts recorded for it
//! (mununu#1400).
//!
//! Six shipped projects stopped giving the verdicts their READMEs state when two rules changed
//! (a reset is declared, never inferred; an atom that binds to nothing is refused), and nothing
//! ran them: `every_shipped_example_model_loads` covers the CTXDSL examples, and no project was
//! in `make e2e`. The record is `examples/verify/expected-verdicts.txt`, one line per property.
//!
//! A project with an `sv-yosys` source needs a yosys that reads SystemVerilog, and one with a
//! `c-codesign` source needs clang. The first test runs every project the host has the tools
//! for, so the projects that need no tool are held on every pull request; the `e2e_` test runs
//! the `sv-yosys` ones in the image's sweep and does not skip.

use mununu_core::verify::config::VerifyConfig;
use mununu_core::verify::verify_project;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/verify")
}

/// What the record says of one project.
#[derive(Debug, Default, PartialEq)]
struct Recorded {
    /// `(property, outcome)` in the order of the record.
    verdicts: Vec<(String, String)>,
    /// The tool the project needs beyond the binary (`<project> needs <tool>`), when it does.
    needs: Option<String>,
}

/// The record, by project directory (relative to `examples/verify`, `/`-separated).
fn recorded() -> BTreeMap<String, Recorded> {
    let path = examples_root().join("expected-verdicts.txt");
    let text = std::fs::read_to_string(&path).expect("the record of expected verdicts");
    let mut out: BTreeMap<String, Recorded> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [project, second, third] = fields[..] else {
            panic!("a line of the record is `<project> <property> <outcome>`: `{line}`");
        };
        let entry = out.entry(project.to_string()).or_default();
        if second == "needs" {
            let earlier = entry.needs.replace(third.to_string());
            assert!(earlier.is_none(), "`{project}` has two `needs` lines");
        } else {
            entry.verdicts.push((second.to_string(), third.to_string()));
        }
    }
    for (project, record) in &out {
        assert!(
            !record.verdicts.is_empty(),
            "`{project}` has no verdict recorded"
        );
    }
    out
}

/// Every directory under `examples/verify` that holds a `verify.toml`, relative and
/// `/`-separated.
fn shipped_projects() -> BTreeSet<String> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
        let entries = std::fs::read_dir(dir).expect("an example directory is readable");
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.file_name().is_some_and(|name| name == "verify.toml") {
                let relative = path
                    .parent()
                    .and_then(|parent| parent.strip_prefix(root).ok())
                    .expect("a project is under the examples root");
                let parts: Vec<String> = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.insert(parts.join("/"));
            }
        }
    }
    let root = examples_root();
    let mut out = BTreeSet::new();
    walk(&root, &root, &mut out);
    out
}

fn config_of(project: &str) -> (VerifyConfig, PathBuf) {
    let dir = examples_root().join(project);
    let manifest = std::fs::read_to_string(dir.join("verify.toml")).expect("the manifest reads");
    let config = VerifyConfig::from_toml(&manifest)
        .unwrap_or_else(|err| panic!("`{project}`: the manifest does not parse: {err}"));
    (config, dir)
}

fn has_source(config: &VerifyConfig, adapter: &str) -> bool {
    config
        .sources
        .iter()
        .any(|source| source.adapter == adapter)
}

fn clang_available() -> bool {
    std::process::Command::new("clang")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// The differences between what `project` gives and what is recorded for it; empty when they
/// agree.
///
/// A project that needs clang (mununu#1405) is held to its verdicts where a clang that writes
/// the IR the extraction reads is on PATH. Where there is none, or an older one, the project
/// is refused, and the refusal has to say so by name: that is what is checked there.
fn differences(project: &str, expected: &Recorded) -> Vec<String> {
    let (config, dir) = config_of(project);
    let result = verify_project(&config, &dir);
    if let Some(tool) = &expected.needs {
        assert_eq!(
            tool, "clang",
            "`{project}`: the only tool a record names is clang"
        );
        if let Err(err) = &result {
            let why = err.to_string();
            let for_the_tool = if clang_available() {
                why.contains("typed pointers") && why.contains("clang 15 or newer")
            } else {
                why.contains("could not spawn clang")
            };
            return if for_the_tool && why.contains("clang = \"<path>\"") {
                eprintln!("not run: `{project}`: {why}");
                Vec::new()
            } else {
                vec![format!("{project}: refused, and not for its clang: {why}")]
            };
        }
    }
    match result {
        Err(err) => vec![format!("{project}: no verdict: {err}")],
        Ok(report) => {
            let got: Vec<(String, String)> = report
                .property_verdicts
                .iter()
                .map(|v| (v.name.clone(), v.outcome.clone()))
                .collect();
            if got == expected.verdicts {
                Vec::new()
            } else {
                vec![format!(
                    "{project}: gives {got:?}, recorded {:?}",
                    expected.verdicts
                )]
            }
        }
    }
}

/// The record and the directory name the same projects: a new example is recorded, and a
/// removed one leaves no line.
#[test]
fn x1400_every_shipped_verify_project_has_its_verdicts_recorded() {
    let on_disk = shipped_projects();
    let in_record: BTreeSet<String> = recorded().into_keys().collect();
    assert_eq!(
        on_disk, in_record,
        "examples/verify/expected-verdicts.txt names exactly the projects under examples/verify"
    );
    assert!(
        on_disk.len() >= 33,
        "the walk found {} projects",
        on_disk.len()
    );
}

/// Every project the host has the tools for gives its recorded verdicts. A project with an
/// `sv-yosys` source is left to the image when the host cannot lift SystemVerilog (a failure
/// under `MUNUNU_REQUIRE_TOOLS=1`, as for every tool-gated test).
#[test]
fn x1400_every_shipped_verify_project_gives_its_recorded_verdicts() {
    let mut wrong = Vec::new();
    let mut left = Vec::new();
    let mut lift: Option<bool> = None;
    for (project, expected) in recorded() {
        let (config, _) = config_of(&project);
        if has_source(&config, "sv-yosys")
            && !*lift.get_or_insert_with(crate::support::slang_lift_available)
        {
            left.push(project);
            continue;
        }
        wrong.extend(differences(&project, &expected));
    }
    if !left.is_empty() {
        eprintln!(
            "skip: no yosys that reads SystemVerilog; not run here: {}",
            left.join(", ")
        );
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The projects with an `sv-yosys` source, in the image's sweep: the six whose properties read
/// a 1-bit output of the design (mununu#1400), `microprogram_plus_sv` and `sv_multi_module`.
#[test]
#[ignore = "runs in the mununu-sva image (make e2e): needs a yosys that reads SystemVerilog"]
fn e2e_every_shipped_sv_verify_project_gives_its_recorded_verdicts() {
    let mut wrong = Vec::new();
    let mut ran = 0;
    for (project, expected) in recorded() {
        let (config, _) = config_of(&project);
        if has_source(&config, "sv-yosys") {
            ran += 1;
            wrong.extend(differences(&project, &expected));
        }
    }
    assert!(
        ran >= 8,
        "the record holds {ran} projects with an `sv-yosys` source"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

//! mununu#1215 — the sidecar key `init_policy` is removed, and a sidecar that still carries it
//! is refused with what to do. That holds only if every place that takes a sidecar from the
//! user asks: one that does not would read the sidecar without the key and say nothing. The
//! places are derived from the source (where the user's text becomes the options' sidecar),
//! so a new one fails here until it refuses the key and is listed.

use crate::merged_clock_domains_reported_1181::{product_code, rel};
use crate::remedies_name_real_flags_1106::{repo_root, rust_files_under};

/// How a user's sidecar text becomes the adapter options' sidecar.
const TAKES: &[&str] = &["sidecar_json = Some(", "sidecar_json: request."];

/// The refusal, called directly or through the sidecar lint.
const REFUSES: &[&str] = &["refuse_removed_sidecar_keys(", "lint_annotation_json("];

/// `(file, places that take a sidecar, refusals at least)`. The CLI's `main.rs` also refuses
/// in `btor2 discover`'s merge and lints in `load_annotation`; the loader's second assignment
/// is the widened text of a sidecar it has already asked about.
const READERS: &[(&str, usize, usize)] = &[
    ("mununu-cli/src/loader.rs", 2, 2),
    ("mununu-cli/src/main.rs", 2, 4),
    ("mununu-core/src/api/handlers.rs", 1, 1),
];

/// A file that takes the sidecar's path from a project file and lints the text it reads.
const LINTS_A_PROJECT_SIDECAR: &str = "mununu-core/src/verify/orchestrator.rs";

fn count(code: &str, needles: &[&str]) -> usize {
    needles.iter().map(|n| code.matches(n).count()).sum()
}

#[test]
fn x1215_every_reader_of_a_user_sidecar_refuses_the_removed_key() {
    let crates = repo_root().join("crates");
    let sources: Vec<(String, String)> = ["mununu-core/src", "mununu-cli/src"]
        .iter()
        .flat_map(|dir| rust_files_under(&crates.join(dir)))
        .map(|path| {
            let src = std::fs::read_to_string(&path).expect("readable source");
            (rel(&path, &crates), product_code(&src))
        })
        .collect();
    let mut takers: Vec<(String, usize)> = sources
        .iter()
        .map(|(file, code)| (file.clone(), count(code, TAKES)))
        .filter(|(_, n)| *n > 0)
        .collect();
    takers.sort();
    let want: Vec<(String, usize)> = READERS
        .iter()
        .map(|(f, n, _)| (f.to_string(), *n))
        .collect();
    assert_eq!(
        takers, want,
        "a new place takes a sidecar from the user: make it call `refuse_removed_sidecar_keys` \
         and list it in READERS"
    );
    let code_of = |file: &str| {
        &sources
            .iter()
            .find(|(f, _)| f == file)
            .unwrap_or_else(|| panic!("{file} is a shipped source"))
            .1
    };
    for (file, _, refusals) in READERS {
        assert!(
            count(code_of(file), REFUSES) >= *refusals,
            "{file} takes a sidecar from the user and refuses the removed key in fewer than \
             {refusals} places"
        );
    }
    assert!(
        code_of(LINTS_A_PROJECT_SIDECAR).contains("lint_annotation_json("),
        "{LINTS_A_PROJECT_SIDECAR} no longer lints the sidecar a project names"
    );
}

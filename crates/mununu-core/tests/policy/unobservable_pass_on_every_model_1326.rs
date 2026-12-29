//! mununu#1326, mununu#1338 — the model passes of the lift: the memory range pass (an access
//! past the end of an unpacked array is a dropped write or a free read, mununu#1338) and the
//! unobservable-cell pass (mununu#1315), which removes the free cells of a lift that nothing
//! can observe, run before any reader sees the model. The unobservable-cell pass ran on the flattened lift alone
//! (mununu#1328 made every verb share that one); the per-instance lift and the top shell of the
//! composition (mununu#1249) read their models back without it, and a model bit-blasted into the
//! explicit reader carried each dead cell as 2^width more input combinations against its cap.
//!
//! The rule is structural, read from the lift's source (`adapter/yosys/mod.rs`): every function
//! that reads a model back — one that hands a BTOR2 text to the reader ([`READS_A_MODEL`]) or
//! builds a value a lift returns its model in ([`MODEL_VALUES`]) — is listed in
//! [`MODEL_READERS`] with the pass entry it calls, or with the reason its model went through the
//! pass elsewhere. A new reader fails here until it is listed; a listed one that stops calling the
//! pass fails too. The two entry points of the pass are the only functions that call its
//! implementation, so a fourth lift cannot run the pass by another name unnoticed.
//!
//! What this cannot see: that the pass is exact and that the model it returns is the one the
//! reader takes. `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend` pins
//! that on the persisted per-instance model and on the shell the composition returns.

use std::path::Path;

use crate::merged_clock_domains_reported_1181::{calls, product_code, top_level_fns, under};
use crate::remedies_name_real_flags_1106::repo_root;

/// The directory that holds the lift, as path components under the repository root.
const LIFT_DIR: &[&str] = &["crates", "mununu-core", "src", "adapter", "yosys"];

/// The file of the lift that builds and runs the scripts and reads the models back.
const LIFT_FILE: &str = "mod.rs";

/// The two entry points of the model passes in the lift: the one over the flattened lift's
/// artifacts, and the one over a BTOR2 text (the per-instance models, the top shell). Both run
/// the memory range pass (mununu#1338) and then the unobservable-cell pass.
const PASS_ENTRIES: &[&str] = &["lift_model_passes", "lift_model_passes_from"];

/// The implementations the entry points call, each from exactly one function of the lift:
/// `(implementation, the function that calls it)`.
const PASS_IMPLS: &[(&str, &str)] = &[
    ("remove_unobservable", "unobservable_cells_removed_from"),
    ("guard_accesses_past_the_end", "lift_model_passes_from"),
];

/// The call that hands a BTOR2 text to the reader.
const READS_A_MODEL: &str = "Btor2Adapter::translate(";

/// The types a lift returns its model text in.
const MODEL_VALUES: &[&str] = &["SvFlattenArtifacts", "PerModuleOutput"];

/// How a function that reads a model back ran the pass on it.
enum Pass {
    /// It calls this entry point itself.
    Runs(&'static str),
    /// Its model came through a listed function that ran the pass; the reason says which.
    Inherited(&'static str),
}

/// The function every flattened-lift reader goes through — it neither reads a model nor builds
/// one (it returns the artifacts a cache hit or a fresh run built), and it is where the flattened
/// lift's pass runs, on both.
const FLATTENED_PASS_SITE: (&str, &str) = ("run_sv_flatten_btor2_with", "lift_model_passes");

/// `(a function that reads a model back or builds a model value, how its model went through the
/// pass)`.
const MODEL_READERS: &[(&str, Pass)] = &[
    // A cache hit: the stored lift, which the caller then passes like a fresh one.
    (
        "artifacts_from_cached",
        Pass::Inherited(
            "it builds the artifacts of a cache hit, which `run_sv_flatten_btor2_with` passes \
             before returning them, as it does a fresh lift's",
        ),
    ),
    // The top shell of the composition (mununu#1249): the top's own model, read once.
    ("lift_top_shell", Pass::Runs("lift_model_passes_from")),
    // A fresh flattened lift's artifacts, built after yosys ran.
    (
        "run_sv_flatten_btor2_concrete",
        Pass::Inherited(
            "it builds the artifacts of a fresh run, which `run_sv_flatten_btor2_with` passes \
             before returning them",
        ),
    ),
    // The flattened lift's reader into a CLTS.
    (
        "translate_sv",
        Pass::Inherited("it reads the artifacts `run_sv_flatten_btor2_with` returns"),
    ),
    // Each per-instance model (mununu#1248), passed before it is persisted or read.
    (
        "translate_sv_per_module_impl",
        Pass::Runs("lift_model_passes_from"),
    ),
];

/// The product code of the lift's file.
fn lift_code(root: &Path) -> String {
    let path = under(root, LIFT_DIR).join(LIFT_FILE);
    product_code(&std::fs::read_to_string(path).expect("the lift's source"))
}

/// The names of the top-level functions of `code` whose text passes `holds`, sorted.
fn fns_where(code: &str, holds: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = top_level_fns(code)
        .into_iter()
        .filter(|(_, body)| holds(body))
        .map(|(name, _)| name)
        .collect();
    found.sort();
    found
}

/// The text of the top-level function `name` of `code`.
fn body_of(code: &str, name: &str) -> String {
    top_level_fns(code)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("the lift has no function `{name}` — it was renamed"))
}

/// How many values of the type `ty` the text builds: `ty {` that is not the type's declaration,
/// an `impl` block or a destructuring `let`.
fn builds(body: &str, ty: &str) -> usize {
    let needle = format!("{ty} {{");
    body.match_indices(&needle)
        .filter(|(at, _)| {
            let before = &body[..*at];
            !["struct ", "impl ", "let "]
                .iter()
                .any(|k| before.ends_with(k))
                && !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })
        .count()
}

fn sorted(names: impl IntoIterator<Item = impl ToString>) -> Vec<String> {
    let mut v: Vec<String> = names.into_iter().map(|n| n.to_string()).collect();
    v.sort();
    v
}

#[test]
fn every_lift_that_reads_a_model_back_runs_the_unobservable_cell_pass() {
    let root = repo_root();
    let code = lift_code(&root);

    assert_eq!(
        fns_where(&code, |body| {
            body.contains(READS_A_MODEL) || MODEL_VALUES.iter().any(|ty| builds(body, ty) > 0)
        }),
        sorted(MODEL_READERS.iter().map(|(name, _)| name)),
        "a function of the lift reads a model back (`{READS_A_MODEL}`) or builds one of \
         {MODEL_VALUES:?} and is not listed in MODEL_READERS (or a listed one no longer does): \
         list it with the pass entry it calls, or with where its model went through the pass"
    );
    let (site, entry) = FLATTENED_PASS_SITE;
    assert!(
        calls(&body_of(&code, site), entry) > 0,
        "`{site}` no longer calls `{entry}`: the flattened lift's artifacts reach every verb with \
         every free cell nothing observes still in them"
    );
    for (name, pass) in MODEL_READERS {
        let body = body_of(&code, name);
        match pass {
            Pass::Runs(entry) => assert!(
                calls(&body, entry) > 0,
                "`{name}` reads a model back and no longer calls `{entry}`: its model reaches the \
                 reader with every free cell nothing observes still in it"
            ),
            Pass::Inherited(why) => assert!(
                !why.is_empty() && PASS_ENTRIES.iter().all(|e| calls(&body, e) == 0),
                "`{name}` is listed as inheriting the pass ({why}) but calls it itself: list it \
                 as running the pass, or stop"
            ),
        }
    }
}

#[test]
fn the_pass_has_two_entry_points_and_no_other_caller_of_its_implementation() {
    let root = repo_root();
    let code = lift_code(&root);

    for (implementation, caller) in PASS_IMPLS {
        assert_eq!(
            fns_where(&code, |body| calls(body, implementation) > 0),
            sorted([*caller]),
            "`{implementation}` is called from a function of the lift other than `{caller}`: \
             route it through `{caller}`, which traces the tally"
        );
    }
    assert!(
        calls(
            &body_of(&code, "lift_model_passes_from"),
            "unobservable_cells_removed_from"
        ) > 0,
        "`lift_model_passes_from` no longer runs the unobservable-cell pass after the memory \
         range pass: the free cell a guarded read makes stays in a model nothing observes it in"
    );
    assert_eq!(
        fns_where(&code, |body| PASS_ENTRIES
            .iter()
            .any(|e| calls(body, e) > 0)),
        sorted(
            MODEL_READERS
                .iter()
                .filter(|(_, p)| matches!(p, Pass::Runs(_)))
                .map(|(name, _)| *name)
                .chain([FLATTENED_PASS_SITE.0, "lift_model_passes"]),
        ),
        "the functions that call a pass entry point are not the listed readers plus the flattened \
         lift's pass site (and the artifacts entry point, which calls the text one): a lift runs \
         the pass without being listed as a model reader, or a listed reader stopped"
    );
}

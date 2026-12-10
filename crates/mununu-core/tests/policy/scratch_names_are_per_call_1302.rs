//! mununu#1302 — a scratch path named by the process id and the request's own data is one path
//! for two requests a server handles at once (the HTTP replay's directory was: one request's
//! Verilator build read the other's sources, or lost its files to the other's clean-up; the
//! isolated engine's model file was, mununu#1221). So every place in the shipped code that puts
//! the process id in a name also puts a per-call count in it. The list is derived from the
//! source: a new use of the process id fails here until it is listed with its count, and the
//! way to add one is `adapter::per_call_tag`, which needs no listing.

use crate::merged_clock_domains_reported_1181::{product_code, rel};
use crate::remedies_name_real_flags_1106::{repo_root, rust_files_under};

/// What a per-process name is built from.
const PROCESS_ID: &str = "std::process::id()";

/// What makes a name per call.
const PER_CALL_COUNT: &str = ".fetch_add(1,";

/// `(file, uses of the process id in its product code)`. Each file has at least as many
/// per-call counts as uses.
const NAMED_BY_PROCESS: &[(&str, usize)] = &[
    // The isolated engine: the directory is the process's, the model file in it is per call
    // (mununu#1221).
    ("mununu-core/src/adapter/engine_isolate.rs", 1),
    // `per_call_tag` itself.
    ("mununu-core/src/adapter/mod.rs", 1),
    ("mununu-core/src/adapter/pono/mod.rs", 1),
    ("mununu-core/src/adapter/ric3/mod.rs", 1),
    ("mununu-core/src/adapter/slang/extract.rs", 1),
    ("mununu-core/src/adapter/verilator/mod.rs", 1),
    ("mununu-core/src/adapter/yosys/mod.rs", 1),
];

/// `(uses of the process id, per-call counts)` in the product code of `src`.
fn uses_and_counts(src: &str) -> (usize, usize) {
    let code = product_code(src);
    (
        code.matches(PROCESS_ID).count(),
        code.matches(PER_CALL_COUNT).count(),
    )
}

#[test]
fn x1302_every_name_built_from_the_process_id_has_a_per_call_count() {
    let crates = repo_root().join("crates");
    let mut found: Vec<(String, usize)> = Vec::new();
    for dir in ["mununu-core/src", "mununu-cli/src", "mununu-extract/src"] {
        for path in rust_files_under(&crates.join(dir)) {
            let (uses, counts) =
                uses_and_counts(&std::fs::read_to_string(&path).expect("readable source"));
            if uses == 0 {
                continue;
            }
            let file = rel(&path, &crates);
            assert!(
                counts >= uses,
                "{file} names {uses} path(s) by the process id and counts {counts} call(s): two \
                 requests of one server share the path. Use `adapter::per_call_tag()` in the name"
            );
            found.push((file, uses));
        }
    }
    found.sort();
    let want: Vec<(String, usize)> = NAMED_BY_PROCESS
        .iter()
        .map(|(f, n)| (f.to_string(), *n))
        .collect();
    assert_eq!(
        found, want,
        "a use of the process id appeared or went: a scratch name takes \
         `adapter::per_call_tag()`; anything else is listed here with its per-call count"
    );
}

/// The control: the name the HTTP replay had is seen as a use with no count, the same name with
/// a count beside it is not, and a use inside a test module is not product code.
#[test]
fn a_name_built_from_the_process_id_alone_is_seen() {
    let per_process = r#"fn dir(idx: usize) -> String {
    format!("mununu-replay-{}-{idx}", std::process::id())
}"#;
    assert_eq!(uses_and_counts(per_process), (1, 0));
    let per_call = r#"fn dir(idx: usize) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("mununu-replay-{}-{}-{idx}", std::process::id(), N.fetch_add(1, Relaxed))
}"#;
    assert_eq!(uses_and_counts(per_call), (1, 1));
    let in_a_test = format!("#[cfg(test)]\nmod tests {{\n{per_process}\n}}\n");
    assert_eq!(uses_and_counts(&in_a_test), (0, 0));
}

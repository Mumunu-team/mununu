//! mununu#1527 — every command mununu ships runs its `main` under `closed_output::run`, so a
//! reader that closes the pipe never meets a panic message. `cli_session` runs the `mununu`
//! binary; this holds the others, and one added later, to the same wrapper.

use std::path::Path;

#[test]
fn x1527_every_shipped_main_runs_under_the_closed_output_wrapper() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut mains = 0;
    for entry in std::fs::read_dir(&crates).expect("the crates directory is readable") {
        let path = entry.expect("a directory entry").path().join("src/main.rs");
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        mains += 1;
        let body = source
            .split_once("\nfn main() {")
            .unwrap_or_else(|| panic!("{}: no `fn main() {{`", path.display()))
            .1;
        let body = body.split_once("\n}").map_or(body, |(b, _)| b);
        assert_eq!(
            body.trim(),
            "mununu_core::closed_output::run(run_command);",
            "{}: `main` must run its body through `closed_output::run`",
            path.display()
        );
    }
    assert!(mains >= 2, "found {mains} `main.rs` under crates/");
}

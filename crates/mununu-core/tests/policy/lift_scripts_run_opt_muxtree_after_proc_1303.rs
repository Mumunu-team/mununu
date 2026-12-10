//! mununu#1303 — every yosys script that writes BTOR2 runs `opt_muxtree` right after `proc`,
//! and the x reading ([`READ_X_AS_FREE`] in `adapter/yosys/mod.rs`) does not carry the pass.
//!
//! `proc` leaves dead undefs in the mux trees it builds (an `if (!rst) … else case …` with no
//! `x` in the source); `opt_muxtree` right after it removes them before `setundef -anyseq`
//! would read them as free cells. The same pass run after `dffunmap` left registers undriven
//! (a partially written 16-bit register and its neighbour: 3 states → 1, measured 2026-12-10 in
//! `mununu-sva`), so its position is pinned here on the SOURCE of the scripts: a script added
//! later that writes BTOR2 without `proc; opt_muxtree;` fails this test, and so does a pass
//! put back into the reading. The script that only snapshots the hierarchy (`proc; write_json`,
//! no BTOR2) is read as elaborated and is not counted.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the workspace root")
}

/// The product part of a source file: everything before its first `#[cfg(test)]` module.
fn product_code(src: &str) -> &str {
    match src.find("#[cfg(test)]\nmod ") {
        Some(at) => &src[..at],
        None => src,
    }
}

/// `(scripts that write BTOR2, scripts that run opt_muxtree right after proc)` in `src`, and the
/// text of the x reading's constant when the file declares it.
fn btor2_scripts_and_passes(src: &str) -> (usize, usize, Option<&str>) {
    let code = product_code(src);
    let writes = code.matches("write_btor {}").count();
    let after_proc = code.matches("proc; opt_muxtree; ").count();
    let reading = code.find("const READ_X_AS_FREE: &str = \"").map(|at| {
        let body = &code[at..];
        let end = body.find("\";").expect("the constant's closing quote");
        &body[..end]
    });
    (writes, after_proc, reading)
}

#[test]
fn x1303_every_script_that_writes_btor2_runs_opt_muxtree_right_after_proc() {
    let path = repo_root().join("crates/mununu-core/src/adapter/yosys/mod.rs");
    let src = std::fs::read_to_string(&path).expect("the lift's source");
    let (writes, after_proc, reading) = btor2_scripts_and_passes(&src);
    assert_eq!(
        writes, 3,
        "the per-instance lift, the composition's top shell and the flattened lift write BTOR2; \
         a fourth script adds `proc; opt_muxtree;` and bumps this count"
    );
    assert_eq!(
        after_proc, writes,
        "{writes} script(s) write BTOR2 and {after_proc} run `proc; opt_muxtree; `: the dead \
         undefs of `proc`'s mux trees go right after `proc`, in every script that writes BTOR2 \
         (mununu#1303)"
    );
    let reading = reading.expect("the x reading's constant is declared in the lift's source");
    assert!(
        !reading.contains("opt_muxtree"),
        "the x reading runs after `dffunmap`, where `opt_muxtree` leaves registers undriven \
         (mununu#1303): {reading}"
    );
}

/// The control: a script that writes BTOR2 with the pass elsewhere is seen, a reading that
/// carries the pass is seen, and a snapshot-only script is not counted as a writer.
#[test]
fn a_script_that_writes_btor2_without_the_pass_after_proc_is_seen() {
    let late =
        "fn s() -> String { format!(\"{read}; proc; dffunmap; opt_muxtree; write_btor {}\", a) }\n";
    assert_eq!(btor2_scripts_and_passes(late), (1, 0, None));
    let right =
        "fn s() -> String { format!(\"{read}; proc; opt_muxtree; dffunmap; write_btor {}\", a) }\n";
    assert_eq!(btor2_scripts_and_passes(right), (1, 1, None));
    let snapshot = "fn s() -> String { format!(\"{read}; proc; write_json {}\", a) }\n";
    assert_eq!(btor2_scripts_and_passes(snapshot), (0, 0, None));
    let reading = "const READ_X_AS_FREE: &str = \"opt_muxtree; setundef -anyseq\";\n";
    let (_, _, text) = btor2_scripts_and_passes(reading);
    assert!(text.is_some_and(|t| t.contains("opt_muxtree")));
    let in_a_test = format!("#[cfg(test)]\nmod tests {{\n{late}}}\n");
    assert_eq!(btor2_scripts_and_passes(&in_a_test), (0, 0, None));
}

//! mununu#1303 — every yosys script that writes BTOR2 runs the dead-branch pass
//! (`DEAD_MUX_BRANCHES` in `adapter/yosys/mod.rs`) right after `proc`, the pass runs inside its
//! `keep` bracket and nowhere bare, and the x reading (`READ_X_AS_FREE`) does not carry it.
//!
//! `proc` leaves dead undefs in the mux trees it builds (an `if (!rst) … else case …` with no
//! `x` in the source); `opt_muxtree` right after it removes them before `setundef -anyseq`
//! would read them as free cells. The same pass has left a signal undriven twice — run after
//! `dffunmap` it dropped a register's driver (3 states → 1, measured 2026-12-10 in `mununu-sva`),
//! run bare it dropped a mux read only by a named wire (the minted-expression oracle's `r3`,
//! the same day) — and each time the reading made an anonymous free input of the signal. So
//! the position and the bracket are pinned here on the SOURCE of the scripts: a script added
//! later that writes BTOR2 without `proc; {DEAD_MUX_BRANCHES};` fails this test, so does a bare
//! `opt_muxtree` anywhere in the product code, and so does a pass put back into the reading.
//! The script that only snapshots the hierarchy (`proc; write_json`, no BTOR2) is read as
//! elaborated and is not counted.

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

/// The text of `const NAME: &str = "…"` in `code`, when the file declares it.
fn string_const<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let head = format!("const {name}: &str = \"");
    code.find(&head).map(|at| {
        let body = &code[at + head.len()..];
        let end = body.find("\";").expect("the constant's closing quote");
        &body[..end]
    })
}

/// What the lift's source says about the pass: how many scripts write BTOR2, how many run
/// `proc; {DEAD_MUX_BRANCHES}; `, how many times `opt_muxtree` appears outside that constant,
/// and the texts of the pass constant and of the x reading when the file declares them.
struct PassUse<'a> {
    writes: usize,
    after_proc: usize,
    bare_passes: usize,
    pass: Option<&'a str>,
    reading: Option<&'a str>,
}

fn pass_use(src: &str) -> PassUse<'_> {
    let code = product_code(src);
    let pass = string_const(code, "DEAD_MUX_BRANCHES");
    let in_the_constant = pass.map_or(0, |p| p.matches("opt_muxtree").count());
    // Comments may name the pass; only code counts.
    let in_code: usize = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .map(|l| l.matches("opt_muxtree").count())
        .sum();
    PassUse {
        writes: code.matches("write_btor {}").count(),
        after_proc: code.matches("proc; {DEAD_MUX_BRANCHES}; ").count(),
        bare_passes: in_code - in_the_constant,
        pass,
        reading: string_const(code, "READ_X_AS_FREE"),
    }
}

#[test]
fn x1303_every_script_that_writes_btor2_runs_the_bracketed_pass_right_after_proc() {
    let path = repo_root().join("crates/mununu-core/src/adapter/yosys/mod.rs");
    let src = std::fs::read_to_string(&path).expect("the lift's source");
    let use_ = pass_use(&src);
    assert_eq!(
        use_.writes, 3,
        "the per-instance lift, the composition's top shell and the flattened lift write BTOR2; \
         a fourth script adds `proc; {{DEAD_MUX_BRANCHES}};` and bumps this count"
    );
    assert_eq!(
        use_.after_proc, use_.writes,
        "{} script(s) write BTOR2 and {} run `proc; {{DEAD_MUX_BRANCHES}}; `: the dead undefs of \
         `proc`'s mux trees go right after `proc`, in every script that writes BTOR2 \
         (mununu#1303)",
        use_.writes, use_.after_proc
    );
    let pass = use_
        .pass
        .expect("the pass constant is declared in the lift's source");
    let at = |cmd: &str| {
        pass.find(cmd)
            .unwrap_or_else(|| panic!("`{cmd}` is not in the pass constant: {pass}"))
    };
    let (save, mark, run, unmark) = (
        at("select -set mununu_user_keep w:* a:keep %i"),
        at("setattr -set keep 1 w:* w:$* %d"),
        at("opt_muxtree"),
        at("setattr -unset keep w:* @mununu_user_keep %d"),
    );
    assert!(
        save < mark && mark < run && run < unmark,
        "the pass runs inside its keep bracket (the design's keeps saved, the named nets marked, \
         the pass, the marks lifted): {pass}"
    );
    assert_eq!(
        use_.bare_passes, 0,
        "`opt_muxtree` runs only inside the bracket: bare, it removes a mux read only by a named \
         wire and leaves the wire undriven (mununu#1303)"
    );
    let reading = use_
        .reading
        .expect("the x reading's constant is declared in the lift's source");
    assert!(
        !reading.contains("opt_muxtree"),
        "the x reading runs after `dffunmap`, where the pass leaves registers undriven \
         (mununu#1303): {reading}"
    );
}

/// The control: a script that writes BTOR2 with the pass elsewhere is seen, a bare pass is
/// seen, a reading that carries the pass is seen, and a snapshot-only script is not counted as
/// a writer.
#[test]
fn a_script_that_writes_btor2_without_the_bracketed_pass_after_proc_is_seen() {
    const PASS: &str = "const DEAD_MUX_BRANCHES: &str = \"select -set mununu_user_keep w:* a:keep %i; setattr -set keep 1 w:* w:$* %d; opt_muxtree; setattr -unset keep w:* @mununu_user_keep %d\";\n";
    let late = format!(
        "{PASS}fn s() -> String {{ format!(\"{{read}}; proc; dffunmap; {{DEAD_MUX_BRANCHES}}; write_btor {{}}\", a) }}\n"
    );
    let u = pass_use(&late);
    assert_eq!((u.writes, u.after_proc, u.bare_passes), (1, 0, 0));
    let right = format!(
        "{PASS}fn s() -> String {{ format!(\"{{read}}; proc; {{DEAD_MUX_BRANCHES}}; dffunmap; write_btor {{}}\", a) }}\n"
    );
    let u = pass_use(&right);
    assert_eq!((u.writes, u.after_proc, u.bare_passes), (1, 1, 0));
    assert!(u.pass.is_some_and(|p| p.contains("opt_muxtree")));
    let bare = format!(
        "{PASS}fn s() -> String {{ format!(\"{{read}}; proc; opt_muxtree; write_btor {{}}\", a) }}\n"
    );
    let u = pass_use(&bare);
    assert_eq!((u.writes, u.after_proc, u.bare_passes), (1, 0, 1));
    let snapshot = "fn s() -> String { format!(\"{read}; proc; write_json {}\", a) }\n";
    let u = pass_use(snapshot);
    assert_eq!((u.writes, u.after_proc, u.bare_passes), (0, 0, 0));
    assert!(u.pass.is_none());
    let reading = "const READ_X_AS_FREE: &str = \"opt_muxtree; setundef -anyseq\";\n";
    let u = pass_use(reading);
    assert!(u.reading.is_some_and(|t| t.contains("opt_muxtree")));
    assert_eq!(u.bare_passes, 1);
    let in_a_comment = "// the pass: opt_muxtree\nfn s() -> String { format!(\"{read}; proc; write_json {}\", a) }\n";
    assert_eq!(pass_use(in_a_comment).bare_passes, 0);
    let in_a_test = format!("#[cfg(test)]\nmod tests {{\n{bare}}}\n");
    let u = pass_use(&in_a_test);
    assert_eq!((u.writes, u.after_proc, u.bare_passes), (0, 0, 0));
}

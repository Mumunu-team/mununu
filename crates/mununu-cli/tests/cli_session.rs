use predicates::prelude::*;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use tempfile::tempdir;

fn write_simple_context(dir: &Path) -> Result<(PathBuf, PathBuf), Box<dyn Error>> {
    let context_path = dir.join("simple.ctxdsl");
    let sidecar_path = dir.join("simple_props.ctxdsl");
    let context_src = r"context simple {
    alphabet {
        label a;
    }
    automata {
        automaton Simple {
            states {
                state S0 initial;
                state S1;
            }
            transitions {
                transition S0 -> S1 on label a;
            }
        }
    }
}
";
    let sidecar_src = r"context simple_props {
    mu_formulas {
        formula reachability { over Simple; body = true; }
    }
}
";
    fs::write(&context_path, context_src)?;
    fs::write(&sidecar_path, sidecar_src)?;
    Ok((context_path, sidecar_path))
}

#[test]
fn context_merge_copies_outputs() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;
    let output_dir = temp.path().join("merged");

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "merge",
            context_path.to_str().unwrap(),
            sidecar_path.to_str().unwrap(),
            "--output",
            output_dir.to_str().unwrap(),
            "--force",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Merged context 'simple'"))
        .stdout(predicate::str::contains("Copied 2 file(s)"));

    assert!(output_dir.join("simple.ctxdsl").exists());
    assert!(output_dir.join("simple_props.ctxdsl").exists());
    Ok(())
}

#[test]
fn context_predicates_reports_results() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "predicates",
            context_path.to_str().unwrap(),
            "--sidecar",
            sidecar_path.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Automaton: Simple"))
        .stdout(predicate::str::contains("has_enabled_transition"))
        .stdout(predicate::str::contains("is_deadlock_state"));
    Ok(())
}

#[test]
fn context_summarize_with_print_structure_outputs_to_stdout() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;

    let assert = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "summarize",
            context_path.to_str().unwrap(),
            "--sidecar",
            sidecar_path.to_str().unwrap(),
            "--print-structure",
        ])
        .assert()
        .success();

    let output = String::from_utf8(assert.get_output().stdout.clone())?;
    assert!(output.contains("\"context\""));
    assert!(output.contains("Context Structure:"));
    assert!(output.contains("Automaton: Simple"));
    assert!(output.contains("States: 2"));

    Ok(())
}

#[test]
fn context_summarize_with_print_structure_outputs_to_file() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;
    let structure_file = temp.path().join("structure.txt");

    let assert = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "summarize",
            context_path.to_str().unwrap(),
            "--sidecar",
            sidecar_path.to_str().unwrap(),
            "--print-structure",
            structure_file.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(structure_file.exists());
    let structure_content = fs::read_to_string(&structure_file)?;
    assert!(structure_content.contains("Context Structure:"));
    assert!(structure_content.contains("Automaton: Simple"));
    assert!(structure_content.contains("States: 2"));

    let output = String::from_utf8(assert.get_output().stdout.clone())?;
    assert!(output.contains("\"context\""));
    assert!(output.contains("Context structure written to"));

    Ok(())
}

/// mununu#1437 — a file with one formula outside the `ltl` fragment and one inside it, on every
/// `context` verb that reads a formula: the supported one is answered, the refused one gives its
/// reason, and a summary lists it. On the parent every run fails on the refused formula.
#[test]
fn x1437_every_context_verb_answers_beside_a_refused_formula() -> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let file = dir.path().join("m.ctxdsl");
    fs::write(
        &file,
        "context m { alphabet { label go; } automata { automaton A { \
         controllable { label go; } states { state Init initial; state Done; } transitions { \
         transition Init -> Done on label go; transition Done -> Init on label go; } } } \
         mu_formulas { formula good { over A; body = ltl G F Done; } \
         formula refused { over A; body = ltl F G Done; } } }",
    )?;
    let graph = dir.path().join("graph.html");
    let run = |verb: &str, extra: &[&str]| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.arg("context").arg(verb).arg(&file).args(extra);
        if verb == "graph" {
            cmd.arg("--output").arg(&graph);
        }
        cmd.assert()
    };
    let refusal = "formula 'refused' cannot be evaluated: LTL translation error";
    for (verb, extra) in [
        ("eval", &["--automaton", "A"][..]),
        ("synth", &["--automaton", "A"][..]),
        ("graph", &["--automaton", "A", "--counterstrategy"][..]),
    ] {
        let with = |formula: &'static str| [extra, &["--formula", formula]].concat();
        run(verb, &with("good")).success();
        run(verb, &with("refused"))
            .failure()
            .stderr(predicate::str::contains(refusal));
    }
    run("summarize", &[])
        .success()
        .stdout(predicate::str::contains("\"refused_formulas\""));
    run("merge", &[])
        .success()
        .stdout(predicate::str::contains("refused cannot be evaluated: LTL"));
    Ok(())
}

#[test]
fn context_eval_with_print_structure_outputs_structure() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;

    let assert = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "eval",
            context_path.to_str().unwrap(),
            "--sidecar",
            sidecar_path.to_str().unwrap(),
            "--formula",
            "reachability",
            "--automaton",
            "Simple",
            "--print-structure",
        ])
        .assert()
        .success();

    let output = String::from_utf8(assert.get_output().stdout.clone())?;
    assert!(output.contains("Context Structure:"));
    assert!(output.contains("Automaton: Simple"));
    assert!(output.contains("Formula 'reachability'"));

    Ok(())
}

#[test]
fn context_eval_reports_satisfying_states() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(temp.path())
        .args([
            "context",
            "eval",
            context_path.to_str().unwrap(),
            "--sidecar",
            sidecar_path.to_str().unwrap(),
            "--formula",
            "reachability",
            "--automaton",
            "Simple",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("States satisfying: 2/2"))
        .stdout(predicate::str::contains("Initial states satisfying: 1/1"));
    Ok(())
}

/// mununu#1350 — the issue's model through the verb: `B` carries `go` only on a state it
/// cannot reach, so under synchronisation on shared labels `go` never fires in `P`, and the
/// sanity report lists it as never firing. Before, the fold `(A ∥ B) ∥ C` lost `go` from the
/// intermediate product's alphabet and `C` fired it freely.
#[test]
fn x1350_context_eval_blocks_a_label_the_intermediate_product_never_reaches()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("repro_1350.ctxdsl");
    fs::write(
        &path,
        r#"
context repro_bug {
    automata {
        automaton A {
            controllable { }
            states { state A0 initial; state A1; }
            transitions {
                transition A0 -> A1 on label tick;
                transition A1 -> A0 on label tick;
                transition A0 -> A0 on label x;
            }
        }
        automaton B {
            controllable { }
            states { state B0 initial; state B1; }
            transitions {
                transition B1 -> B1 on label x;
                transition B1 -> B1 on label go;
            }
        }
        automaton C {
            controllable { }
            states { state C0 initial; }
            transitions { transition C0 -> C0 on label go; }
        }
    }
    composition { asynchronous P { members [A, B, C]; } }
    mu_formulas { formula go_never { over P; body = nu X. (([labels = {go}] false) && [true] X); } }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "P",
            "--formula",
            "go_never",
            file,
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Initial states satisfying: 1/1"));
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "P",
            "--sanity",
            file,
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("label never fires: go"));
    Ok(())
}

/// mununu#1414 — a violated "the target stays reachable" invariant prints the state from which
/// the target is unreachable and a shortest path to it, and carries the same in `--json`; the
/// verdict and the exit code are what they were, and a formula of another shape gets no witness.
#[test]
fn x1414_context_eval_names_the_trap_state_of_a_violated_invariant() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("trap_1414.ctxdsl");
    fs::write(
        &path,
        r#"
context m {
    alphabet { label go; label slip; label ok; }
    automata {
        automaton A {
            states { state Init initial; state Work; state Stuck; state Done; }
            transitions {
                transition Init -> Work on label go;
                transition Work -> Done on label ok;
                transition Work -> Stuck on label slip;
                transition Done -> Init on label go;
            }
        }
    }
    mu_formulas {
        formula always_can_finish { over A; body = nu Y. ((mu X. (Done || <> X)) && [] Y); }
        formula finishes_whatever_happens { over A; body = mu X. (Done || (<> true && [] X)); }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "A",
            "--formula",
            "always_can_finish",
            file,
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("Initial states violating: 1/1"))
        .stdout(predicate::str::contains("Witness (target-unreachable):"))
        .stdout(predicate::str::contains(
            "`Stuck` is reachable and has no outgoing transition (a deadlock)",
        ))
        .stdout(predicate::str::contains(
            "path: Init -go-> Work -slip-> Stuck",
        ));
    let out = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "A",
            "--formula",
            "always_can_finish",
            "--json",
            file,
        ])
        .assert()
        .code(2)
        .get_output()
        .stdout
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&out)?;
    assert_eq!(doc["outcome"], "violated");
    let w = &doc["results"][0]["witness"];
    assert_eq!(w["kind"], "target-unreachable");
    assert_eq!(w["state"], "Stuck");
    assert_eq!(w["deadlock"], true);
    assert_eq!(w["path"]["steps"][0]["state_name"], "Init");
    assert_eq!(w["path"]["steps"][1]["labels"][0], "slip");

    // Another shape (a least fixpoint at the root): violated as before, and no witness.
    let out = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "A",
            "--formula",
            "finishes_whatever_happens",
            "--json",
            file,
        ])
        .assert()
        .get_output()
        .stdout
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&out)?;
    assert_eq!(doc["results"][0]["outcome"], "violated");
    assert!(doc["results"][0].get("witness").is_none());
    Ok(())
}

/// mununu#1353 — `context eval --minimize` evaluates on a model that keeps its label names: a
/// guarded box over a label that fires from the start is violated, as it is without
/// `--minimize`. Before, the minimised model had no label names, so `[labels = {go}] false`
/// held vacuously.
#[test]
fn x1353_context_eval_minimize_keeps_the_label_names() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("repro_1353.ctxdsl");
    fs::write(
        &path,
        r#"
context M {
    automata {
        automaton S {
            controllable { }
            states { state S0 initial; state S1; state S2; }
            transitions {
                transition S0 -> S1 on label go;
                transition S0 -> S2 on label go;
                transition S1 -> S1 on label tick;
                transition S2 -> S2 on label tick;
            }
        }
    }
    mu_formulas {
        formula go_never { over S; body = [labels = {go}] false; }
        formula go_possible { over S; body = <labels = {go}> true; }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    for minimize in [false, true] {
        // A violated formula exits 2 (the CI gate), a satisfied one 0.
        for (formula, expected, code) in [
            ("go_never", "Initial states satisfying: 0/1", 2),
            ("go_possible", "Initial states satisfying: 1/1", 0),
        ] {
            let mut args = vec![
                "--quiet",
                "context",
                "eval",
                "--automaton",
                "S",
                "--formula",
                formula,
            ];
            if minimize {
                args.push("--minimize");
            }
            args.push(file);
            assert_cmd::cargo::cargo_bin_cmd!("mununu")
                .args(&args)
                .assert()
                .code(code)
                .stdout(predicate::str::contains(expected));
        }
    }
    Ok(())
}

/// mununu#1412 — `context synth` reads an `ltl` body as a game objective; `context eval` reads
/// the same body over every path, as before; the plain box says it withholds nothing.
#[test]
fn x1412_context_synth_reads_an_ltl_body_as_a_game_and_eval_does_not() -> Result<(), Box<dyn Error>>
{
    let temp = tempdir()?;
    let path = temp.path().join("interlock.ctxdsl");
    fs::write(
        &path,
        r#"
context interlock {
    automata {
        automaton Plant {
            controllable { label fire; label hold; }
            states { state Armed initial; state Firing; }
            transitions {
                transition Armed -> Armed on label wait;
                transition Armed -> Armed on label hold;
                transition Armed -> Firing on label fire;
                transition Firing -> Armed on label cease;
            }
        }
    }
    mu_formulas {
        formula never_fires { over Plant; body = ltl G (!Firing); }
        formula never_fires_as_written { over Plant; body = nu X. ((!Firing) && [] X); }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    let synth = |formula: &str| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args([
            "--quiet",
            "context",
            "synth",
            "--automaton",
            "Plant",
            "--formula",
            formula,
            file,
        ]);
        cmd
    };
    synth("never_fires")
        .assert()
        .stdout(predicate::str::contains("Realizable: yes"));
    synth("never_fires_as_written")
        .assert()
        .stdout(predicate::str::contains("Realizable: no"))
        .stdout(predicate::str::contains("restricts no controllable move"));
    // Model checking reads every path: the plant can fire.
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "Plant",
            "--formula",
            "never_fires",
            file,
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("Initial states satisfying: 0/1"));
    Ok(())
}

/// mununu#1427 — `context synth`: recurrence is a game; an `ltl` shape with no game reading is
/// "not decided" with the reason, on stdout and in the JSON summary; an unrealizable answer
/// the opt-in would change names the CLI's own flag.
#[test]
fn x1427_context_synth_reports_not_decided_and_names_its_own_flag() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("mixed.ctxdsl");
    fs::write(
        &path,
        r#"
context mixed {
    alphabet { label tick; label bad; label back; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad;
                transition Bad -> Ok on label back;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = ltl G (!Bad); }
        formula recur { over M; body = ltl G F Ok; }
        formula two { over M; body = ltl (G (Ok || Bad)) && (F Ok); }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    let synth = |formula: &str, extra: &[&str]| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args([
            "--quiet",
            "context",
            "synth",
            "--automaton",
            "M",
            "--formula",
            formula,
        ]);
        cmd.args(extra);
        cmd.arg(file);
        cmd
    };
    synth("recur", &[])
        .assert()
        .success()
        .stdout(predicate::str::contains("Realizable: yes"));
    let json = temp.path().join("out.json");
    synth("two", &["--dump-json", json.to_str().unwrap()])
        .assert()
        .stdout(predicate::str::contains("Realizable: not decided"))
        .stdout(predicate::str::contains("Realizable: no\n").not())
        .stdout(predicate::str::contains("mununu limitation"))
        .stdout(predicate::str::contains("[(ctrl = controllable)]"));
    let summary: serde_json::Value = serde_json::from_str(&fs::read_to_string(&json)?)?;
    assert_eq!(summary["outcome"], "unknown", "{summary}");
    // mununu#1471 — a run that is not decided states no `realizable`: `false` there read as
    // "no controller exists".
    assert!(summary.get("realizable").is_none(), "{summary}");
    assert!(
        summary["detail"]
            .as_str()
            .is_some_and(|d| d.contains("Not decided")),
        "{summary}"
    );
    // The run-level verdict of a run that is not decided: `unknown` with the reason, no
    // `realizable`, the typed note; exit 0 by default and 3 when strict, in both output forms.
    synth("two", &[]).assert().success();
    synth("two", &[]).env("MUNUNU_STRICT", "1").assert().code(3);
    let out = synth("two", &["--json"])
        .env("MUNUNU_STRICT", "1")
        .assert()
        .code(3)
        .get_output()
        .stdout
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&out)?;
    let verdict = &doc["verdict"];
    assert!(doc.get("realizable").is_none(), "{doc}");
    assert_eq!(verdict["outcome"], "unknown", "{verdict}");
    assert_eq!(verdict["strict_outcome"], "unknown", "{verdict}");
    assert!(verdict.get("realizable").is_none(), "{verdict}");
    assert!(
        verdict["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("Not decided")),
        "{verdict}"
    );
    assert!(
        verdict["notes"]
            .as_array()
            .is_some_and(|n| n.iter().any(|l| l
                .as_str()
                .is_some_and(|l| l.starts_with("objective-not-read: ")))),
        "{verdict}"
    );
    synth("safe", &[])
        .assert()
        .stdout(predicate::str::contains("Realizable: no\n"))
        .stdout(predicate::str::contains("pass `--may-disable-all`"))
        .stdout(predicate::str::contains("options.may_disable_all").not());
    // The hint is a note of the verdict too, and the answer stays `violated` (exit 2, strict).
    let out = synth("safe", &["--json"])
        .env("MUNUNU_STRICT", "1")
        .assert()
        .code(2)
        .get_output()
        .stdout
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&out)?;
    let verdict = &doc["verdict"];
    assert_eq!(verdict["realizable"], false, "{verdict}");
    assert!(
        verdict["notes"]
            .as_array()
            .is_some_and(|n| n.iter().any(|l| l
                .as_str()
                .is_some_and(|l| l.starts_with("may-disable-all-would-change: ")
                    && l.contains("pass `--may-disable-all`")))),
        "{verdict}"
    );
    synth("safe", &["--may-disable-all"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Realizable: yes"));
    Ok(())
}

/// mununu#1433 — the run-level verdict reads the closed-loop check. With no mode named the
/// response objective of the issue is `holds`, strict `holds`, exit 0 under `--strict`. With
/// `projection` named the controller fails its check and is withheld (mununu#1471): the run
/// is not decided, `outcome` and the strict reading are `unknown`, no `realizable` is stated,
/// the typed note is in `verdict.notes`, and `--strict` exits 3. Under `--json` stdout is the
/// one document and the prose (the mode, the check) is on stderr.
#[test]
fn x1433_the_run_verdict_is_strict_only_when_the_controller_enforces() -> Result<(), Box<dyn Error>>
{
    let temp = tempdir()?;
    let path = temp.path().join("cyc.ctxdsl");
    fs::write(
        &path,
        r#"
context cyc {
    alphabet { label start; label finish; label stall; }
    automata {
        automaton Ctl {
            controllable { label finish; label stall; }
            states { state Idle initial; state Work; state Stuck; }
            transitions {
                transition Idle -> Work on label start;
                transition Work -> Idle on label finish;
                transition Work -> Stuck on label stall;
                transition Stuck -> Stuck on label stall;
            }
        }
    }
    mu_formulas {
        formula resp { over Ctl; body = ltl G (Work -> F Idle); }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    let synth = |extra: &[&str]| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args([
            "--quiet",
            "context",
            "synth",
            "--automaton",
            "Ctl",
            "--formula",
            "resp",
        ]);
        cmd.args(extra);
        cmd.arg(file);
        cmd
    };

    // No mode named: a controller that enforces, so the strict reading is the plain one.
    synth(&[]).env("MUNUNU_STRICT", "1").assert().code(0);
    let assert = synth(&["--json"])
        .env("MUNUNU_STRICT", "1")
        .assert()
        .code(0);
    let output = assert.get_output();
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let stderr = String::from_utf8(output.stderr.clone())?;
    let verdict = &doc["verdict"];
    assert_eq!(verdict["outcome"], "holds", "{verdict}");
    assert_eq!(verdict["strict_outcome"], "holds", "{verdict}");
    assert_eq!(verdict["realizable"], true, "{verdict}");
    assert!(verdict.get("strict_reason").is_none(), "{verdict}");
    assert_eq!(doc["diagnostics"]["controller_mode"], "functional", "{doc}");
    assert_eq!(doc["diagnostics"]["controller_check"], "enforces", "{doc}");
    let none_about_the_controller = |verdict: &serde_json::Value| {
        !verdict["notes"].as_array().is_some_and(|n| {
            n.iter()
                .any(|l| l.as_str().is_some_and(|l| l.starts_with("controller-")))
        })
    };
    assert!(none_about_the_controller(verdict), "{verdict}");
    // The prose of a `--json` run is on stderr.
    assert!(stderr.contains("Controller mode: functional"), "{stderr}");
    assert!(
        stderr.contains("enforces it (checked on the plant composed with it)"),
        "{stderr}"
    );

    // `projection` by name: its controller fails the check and is withheld; not decided.
    synth(&["--controller-mode", "projection"]).assert().code(0);
    synth(&["--controller-mode", "projection"])
        .env("MUNUNU_STRICT", "1")
        .assert()
        .code(3);
    let emitted = temp.path().join("k.ctxdsl");
    synth(&[
        "--controller-mode",
        "projection",
        "--emit-dsl",
        emitted.to_str().unwrap(),
    ])
    .assert()
    .code(0);
    assert!(
        !emitted.exists(),
        "a withheld controller is not written out"
    );
    let assert = synth(&["--controller-mode", "projection", "--json"])
        .env("MUNUNU_STRICT", "1")
        .assert()
        .code(3);
    let output = assert.get_output();
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let stderr = String::from_utf8(output.stderr.clone())?;
    let verdict = &doc["verdict"];
    assert!(doc.get("realizable").is_none(), "{doc}");
    assert_eq!(doc["controller_withheld"], true, "{doc}");
    assert_eq!(doc["controller"]["state_count"], 0, "{doc}");
    assert_eq!(verdict["outcome"], "unknown", "{verdict}");
    assert!(verdict.get("realizable").is_none(), "{verdict}");
    assert_eq!(verdict["strict_outcome"], "unknown", "{verdict}");
    assert!(
        verdict["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("Not decided")),
        "{verdict}"
    );
    assert!(
        verdict["notes"]
            .as_array()
            .is_some_and(|n| n.iter().any(|l| {
                l.as_str()
                    .is_some_and(|l| l.starts_with("controller-does-not-enforce: "))
            })),
        "{verdict}"
    );
    assert_eq!(
        doc["notes"][0]["kind"], "controller-does-not-enforce",
        "{doc}"
    );
    assert_eq!(doc["notes"][0]["level"], "soundness-caveat", "{doc}");
    assert_eq!(doc["diagnostics"]["controller_check"], "violates", "{doc}");
    assert!(stderr.contains("WITHHELD"), "{stderr}");
    Ok(())
}

/// mununu#1433 — the reproducer. `context synth` on the automaton of the issue, objective
/// `ltl G (Work -> F Idle)`, no mode named: the controller keeps `finish` from `Work` and not
/// `stall`, which leads to `Stuck` and never back. Before, the default mode (`projection`) kept
/// every move between winning states, `Work -> Stuck` among them, and handed that out as the
/// controller of an objective it reported realizable. `projection` by name still builds that
/// controller; it fails its check and is withheld (mununu#1471), and the report says, typed,
/// which mode built it and how to ask for one that passes.
#[test]
fn x1433_context_synth_default_controller_enforces_the_response_of_the_issue()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("cyc.ctxdsl");
    fs::write(
        &path,
        r#"
context cyc {
    alphabet { label start; label finish; label stall; }
    automata {
        automaton Ctl {
            controllable { label finish; label stall; }
            states { state Idle initial; state Work; state Stuck; }
            transitions {
                transition Idle -> Work on label start;
                transition Work -> Idle on label finish;
                transition Work -> Stuck on label stall;
                transition Stuck -> Stuck on label stall;
            }
        }
    }
    mu_formulas {
        formula resp { over Ctl; body = ltl G (Work -> F Idle); }
        formula safe { over Ctl; body = ltl G (!Stuck); }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    let json = temp.path().join("out.json");
    let synth =
        |formula: &str, extra: &[&str]| -> Result<(String, serde_json::Value), Box<dyn Error>> {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
            cmd.args([
                "--quiet",
                "context",
                "synth",
                "--automaton",
                "Ctl",
                "--formula",
                formula,
                "--dump-json",
                json.to_str().unwrap(),
            ]);
            cmd.args(extra);
            cmd.arg(file);
            let out = cmd.assert().success().get_output().stdout.clone();
            let summary = serde_json::from_str(&fs::read_to_string(&json)?)?;
            Ok((String::from_utf8(out)?, summary))
        };
    // The moves the controller keeps, as `source -label-> target`.
    let moves = |summary: &serde_json::Value| -> Vec<String> {
        let mut moves: Vec<String> = summary["controller"]["transitions"]
            .as_array()
            .expect("the transitions")
            .iter()
            .map(|t| {
                format!(
                    "{} -{}-> {}",
                    t["source"].as_str().unwrap_or("?"),
                    t["labels"][0][0].as_str().unwrap_or("?"),
                    t["target"].as_str().unwrap_or("?")
                )
            })
            .collect();
        moves.sort();
        moves
    };
    let kinds = |summary: &serde_json::Value| -> Vec<String> {
        summary["notes"]
            .as_array()
            .map(|notes| {
                notes
                    .iter()
                    .filter_map(|n| n["kind"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };

    // No mode named: the controller of the objective.
    let (stdout, summary) = synth("resp", &[])?;
    assert_eq!(summary["realizable"], true, "{summary}");
    assert_eq!(
        moves(&summary),
        // `Stuck` is winning (no `Work` there) and never entered; its loop stays.
        [
            "Idle -start-> Work",
            "Stuck -stall-> Stuck",
            "Work -finish-> Idle"
        ],
        "the default controller must not keep `Work -stall-> Stuck`: {summary}"
    );
    assert_eq!(summary["diagnostics"]["controller_mode"], "functional");
    assert_eq!(summary["diagnostics"]["controller_check"], "enforces");
    assert!(kinds(&summary).is_empty(), "{summary}");
    assert!(stdout.contains("Controller mode: functional"), "{stdout}");
    assert!(
        stdout.contains("enforces it (checked on the plant composed with it)"),
        "{stdout}"
    );

    // `projection` by name: the winning region fails the check and is withheld.
    let (stdout, summary) = synth("resp", &["--controller-mode", "projection"])?;
    assert!(summary.get("realizable").is_none(), "{summary}");
    assert_eq!(summary["outcome"], "unknown", "{summary}");
    assert!(moves(&summary).is_empty(), "{summary}");
    assert_eq!(summary["diagnostics"]["controller_check"], "violates");
    assert_eq!(
        kinds(&summary),
        ["controller-does-not-enforce"],
        "{summary}"
    );
    let note = &summary["notes"][0];
    assert_eq!(note["level"], "soundness-caveat", "{note}");
    for part in [
        "Not decided",
        "mode `projection`",
        "is withheld",
        "leave `--controller-mode` out",
    ] {
        assert!(
            note["detail"].as_str().is_some_and(|d| d.contains(part)),
            "`{part}` in {note}"
        );
        assert!(stdout.contains(part), "`{part}` in {stdout}");
    }
    assert!(stdout.contains("Realizable: not decided"), "{stdout}");
    assert!(stdout.contains("WITHHELD"), "{stdout}");
    // The remedy is the CLI's own: no request option, no Rust name.
    assert!(!stdout.contains("options.controller_mode"), "{stdout}");
    assert!(!stdout.contains("ControllerMode"), "{stdout}");

    // A safety objective keeps its default: every move between winning states.
    let (_, summary) = synth("safe", &[])?;
    assert_eq!(summary["diagnostics"]["controller_mode"], "projection");
    assert_eq!(summary["diagnostics"]["controller_check"], "enforces");
    assert!(kinds(&summary).is_empty(), "{summary}");
    Ok(())
}

/// mununu#1412 — `context synth --may-disable-all`: off by default; with it the controller may
/// stop the plant (`bad` is the only move of `Ok`); a `controller` clause is honoured without the flag, and its `false` is not overridden;
/// `parity-game` and `gr1` refuse the flag; the JSON summary names the states.
#[test]
fn x1412_context_synth_may_disable_all_is_an_opt_in() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("mixed.ctxdsl");
    fs::write(
        &path,
        r#"
context mixed {
    alphabet { label tick; label bad; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad;
                transition Bad -> Bad on label tick;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula declared { over M; body = ltl G (!Bad); }
        formula strict { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
    }
    controllers {
        controller idler { source M; satisfying declared; may_disable_all = true; }
        controller mover { source M; satisfying strict; may_disable_all = false; }
    }
}
"#,
    )?;
    let file = path.to_str().unwrap();
    let synth = |formula: &str, extra: &[&str]| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args([
            "--quiet",
            "context",
            "synth",
            "--automaton",
            "M",
            "--formula",
            formula,
        ]);
        cmd.args(extra);
        cmd.arg(file);
        cmd
    };
    synth("safe", &[])
        .assert()
        .stdout(predicate::str::contains("Realizable: no"))
        .stdout(predicate::str::contains("may_disable_all").not());
    let json = temp.path().join("out.json");
    synth(
        "safe",
        &["--may-disable-all", "--dump-json", json.to_str().unwrap()],
    )
    .assert()
    .success()
    .stdout(predicate::str::contains("Realizable: yes"))
    .stdout(predicate::str::contains(
        "disables every controllable move in: Ok",
    ));
    let summary = fs::read_to_string(&json)?;
    assert!(
        summary.contains("all_controllable_disabled") && summary.contains("may_disable_all"),
        "{summary}"
    );
    synth("declared", &[])
        .assert()
        .stdout(predicate::str::contains("Realizable: yes"));
    synth("strict", &["--may-disable-all"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("mover"))
        .stderr(predicate::str::contains("may_disable_all = false;"));
    synth(
        "safe",
        &["--may-disable-all", "--controller-mode", "parity-game"],
    )
    .assert()
    .failure()
    .stderr(predicate::str::contains("parity-game"))
    .stderr(predicate::str::contains("functional"));
    synth("safe", &["--may-disable-all", "--controller-mode", "gr1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--may-disable-all"));
    Ok(())
}

/// mununu#1353 (the synthesis sibling) — a controller synthesised over the second automaton of a
/// context carries that automaton's label names and classes in its `--emit-dsl` snapshot. Before,
/// it was built over the context's shared label store, where the plant's label ids name another
/// automaton's labels, and it declared no class.
#[test]
fn x1353_context_synth_emits_the_plant_label_names() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let path = temp.path().join("two.ctxdsl");
    fs::write(
        &path,
        r#"
context two {
    automata {
        automaton A {
            controllable { label a1; label a2; }
            states { state A0 initial; state A1; }
            transitions { transition A0 -> A1 on label a1; transition A1 -> A0 on label a2; }
        }
        automaton B {
            controllable { label go; }
            states { state B0 initial; state B1; }
            transitions { transition B0 -> B1 on label go; transition B1 -> B0 on label back; }
        }
    }
    mu_formulas { formula always { over B; body = nu X. ([] X); } }
}
"#,
    )?;
    let emitted = temp.path().join("controller.ctxdsl");
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "--quiet",
            "context",
            "synth",
            "--automaton",
            "B",
            "--formula",
            "always",
            "--emit-dsl",
            emitted.to_str().unwrap(),
            path.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Realizable: yes"));
    let dsl = fs::read_to_string(&emitted)?;
    for name in ["go", "back"] {
        assert!(
            dsl.contains(&format!("label {name}")),
            "`{name}` missing:\n{dsl}"
        );
    }
    for name in ["a1", "a2"] {
        assert!(
            !dsl.contains(&format!("label {name}")),
            "`{name}` is A's:\n{dsl}"
        );
    }
    // The classes are the plant's: `back` is uncontrollable. Before, the controller declared no
    // class and the snapshot called every step controllable (on every run; the wrong names came
    // on 8 of 12 runs of 0.5.12, by the order the context registered its automata).
    assert!(dsl.contains("on label go; // controllable"), "{dsl}");
    assert!(dsl.contains("on label back; // uncontrollable"), "{dsl}");
    Ok(())
}

// ---------------------------------------------------------------------------
// `mununu verify` — the general N-source verification CLI (A2.5).
// ---------------------------------------------------------------------------

/// mununu#1362 — the regions of an XState parallel state interleave: one event per step, the
/// regions with a transition on it move together and the others stay. Checked on the model
/// `context eval` realises, by the steps it has from the initial state `(a0, b0)`:
/// `GO` moves `a` alone; `E`, which `a` names only in `a1`, moves `b` alone; after `GO`, `E`
/// moves both, and never one of the two. A machine with a guarded transition and a context
/// variable realises too. Before the change the composition was synchronous: this machine had
/// one reachable state, and the guarded one was refused as a dead synchronisation vector.
#[test]
fn x1362_xstate_parallel_regions_interleave_and_ignore_an_event_they_do_not_take()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let machine = |context: &str, a0_on: &str, properties: &[(&str, &str)]| {
        let properties: Vec<String> = properties
            .iter()
            .map(|(name, formula)| {
                format!(r#"{{ "name": "{name}", "formula": "{formula}", "role": "guarantee" }}"#)
            })
            .collect();
        format!(
            r#"{{ "id": "m", "initial": "sys", {context}
              "states": {{ "sys": {{ "type": "parallel", "states": {{
                "a": {{ "initial": "a0", "states": {{
                    "a0": {{ "on": {{ {a0_on} }} }},
                    "a1": {{ "on": {{ "E": "a2" }} }},
                    "a2": {{}} }} }},
                "b": {{ "initial": "b0", "states": {{
                    "b0": {{ "on": {{ "E": "b1" }} }},
                    "b1": {{}} }} }} }} }} }},
              "__mununu": {{ "uncontrollable": ["GO", "E"], "properties": [{}] }} }}"#,
            properties.join(", ")
        )
    };
    // (property, formula, holds at the initial state)
    let plain = [
        ("go_moves_a_alone", "<GO> (sys_a_a1 && sys_b_b0)", true),
        ("e_moves_b_alone", "<E> (sys_a_a0 && sys_b_b1)", true),
        ("then_e_moves_both", "<GO> <E> (sys_a_a2 && sys_b_b1)", true),
        (
            "then_e_never_moves_one",
            "<GO> <E> ((sys_a_a2 && sys_b_b0) || (sys_a_a1 && sys_b_b1))",
            false,
        ),
    ];
    // `a0` takes `E` to `a2` when `ready` is true; `ready` starts false and `ARM` assigns it
    // true (mununu#1375: a variable is written by the machine's `assign` actions only, so the
    // step that makes the guard true is the machine's own event).
    let guarded = [
        (
            "e_guard_false_moves_b_alone",
            "<E> (sys_a_a0 && sys_b_b1)",
            true,
        ),
        ("e_guard_false_does_not_move_a", "<E> sys_a_a2", false),
        (
            "e_guard_true_moves_both",
            "<ARM> <E> (sys_a_a2 && sys_b_b1)",
            true,
        ),
    ];
    let files = [
        ("plain.xstate.json", "", r#""GO": "a1""#, &plain[..]),
        (
            "guarded.xstate.json",
            r#""context": { "ready": false },"#,
            r#""GO": "a1", "E": { "target": "a2", "guard": "ready_true" },
               "ARM": { "actions": [{ "type": "assign", "params": { "ready": true } }] }"#,
            &guarded[..],
        ),
    ];
    for (file, context, a0_on, rows) in files {
        let properties: Vec<(&str, &str)> = rows.iter().map(|(n, f, _)| (*n, *f)).collect();
        fs::write(temp.path().join(file), machine(context, a0_on, &properties))?;
        for (name, _, holds) in rows {
            // Exit 2 is the verb's "does not hold at the initial state".
            let (verdict, code) = if *holds { ("1/1", 0) } else { ("0/1", 2) };
            assert_cmd::cargo::cargo_bin_cmd!("mununu")
                .current_dir(temp.path())
                .args(["--quiet", "context", "eval", file])
                .args(["--automaton", "m_system", "--formula", name])
                .assert()
                .code(code)
                .stdout(predicate::str::contains(format!(
                    "Initial states satisfying: {verdict}"
                )));
        }
    }
    Ok(())
}

fn write_two_source_verify_project(dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let light_ctxdsl = r#"
context Light {
    alphabet { label tick_light; }
    automata {
        automaton Light {
            states { state green initial; state yellow; state red; }
            transitions {
                transition green -> yellow on label tick_light;
                transition yellow -> red on label tick_light;
                transition red -> green on label tick_light;
            }
        }
    }
}
"#;
    let gate_ctxdsl = r#"
context Gate {
    alphabet { label tick_gate; }
    automata {
        automaton Gate {
            states { state closed initial; state open; }
            transitions {
                transition closed -> open on label tick_gate;
                transition open -> closed on label tick_gate;
            }
        }
    }
}
"#;
    fs::write(dir.join("light.ctxdsl"), light_ctxdsl)?;
    fs::write(dir.join("gate.ctxdsl"), gate_ctxdsl)?;

    let verify_toml = r#"
[project]
name = "Demo"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[[sources]]
id = "gate"
adapter = "ctxdsl"
files = ["gate.ctxdsl"]

[alphabet]
strategy = "direct"

[composition]
semantics = "asynchronous"
members = ["light", "gate"]
name = "System"

[[properties]]
name = "no_deadlock"
template = "no_deadlock"
over = "System"

[[properties]]
name = "always_true"
formula = "true"
over = "System"
"#;
    let toml_path = dir.join("verify.toml");
    fs::write(&toml_path, verify_toml)?;
    Ok(toml_path)
}

#[test]
fn verify_reports_satisfied_properties_in_human_format() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let toml_path = write_two_source_verify_project(temp.path())?;

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args(["verify", toml_path.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("verify report — project `Demo`"))
        .stdout(predicate::str::contains("asynchronous System"))
        .stdout(predicate::str::contains("light"))
        .stdout(predicate::str::contains("gate"))
        .stdout(predicate::str::contains("always_true: SATISFIED"))
        .stdout(predicate::str::contains("[inline,"));
    Ok(())
}

#[test]
fn verify_json_output_round_trips_through_serde() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let toml_path = write_two_source_verify_project(temp.path())?;

    let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args(["verify", toml_path.to_str().unwrap(), "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let parsed: serde_json::Value = serde_json::from_slice(&output)?;
    assert_eq!(parsed["project"], "Demo");
    let sources = parsed["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    let verdicts = parsed["property_verdicts"].as_array().unwrap();
    assert_eq!(verdicts.len(), 2);
    // Both properties should be satisfied — `always_true` trivially,
    // `no_deadlock` because every state has at least one enabled
    // transition under asynchronous composition.
    for v in verdicts {
        assert_eq!(v["outcome"], "holds");
    }
    Ok(())
}

#[test]
fn verify_strict_mode_fails_on_violation() -> Result<(), Box<dyn Error>> {
    // Pin a property to `false` so it's universally violated: the product CLI's verdict gate
    // exits 2 on a violation by default (`--fail-on violated`). The legacy root binary needed
    // `--strict` for that; it was removed on 2026-11-09 and the gate is the contract now.
    let temp = tempdir()?;
    let _ = write_two_source_verify_project(temp.path())?;
    let bad_toml = r#"
[project]
name = "Bad"

[[sources]]
id = "light"
adapter = "ctxdsl"
files = ["light.ctxdsl"]

[composition]
semantics = "synchronous"
members = ["light"]
name = "Sys"

[[properties]]
name = "impossible"
formula = "false"
over = "Sys"
"#;
    let toml_path = temp.path().join("bad_verify.toml");
    fs::write(&toml_path, bad_toml)?;

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args(["verify", toml_path.to_str().unwrap()])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("impossible: VIOLATED"));
    Ok(())
}

#[test]
fn verify_config_validation_failure_surfaces_clearly() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let bad_toml = r#"
[project]
name = "Bad"

[[sources]]
id = "x"
adapter = "ctxdsl"
files = ["doesnt_matter.ctxdsl"]

[composition]
semantics = "lockstep"   # invalid semantics
members = ["x"]
"#;
    let toml_path = temp.path().join("bad_verify.toml");
    fs::write(&toml_path, bad_toml)?;

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args(["verify", toml_path.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("validation issue"));
    Ok(())
}

// ---------------------------------------------------------------------------
// `mununu codesign reconcile-labels` — Doc C §C.5 hard-gate CLI (PR #54).
// ---------------------------------------------------------------------------

fn write_labels_array(dir: &Path, name: &str, labels: &[&str]) -> Result<PathBuf, Box<dyn Error>> {
    let path = dir.join(name);
    let body = serde_json::to_string(labels)?;
    fs::write(&path, body)?;
    Ok(path)
}

#[test]
fn codesign_reconcile_labels_reports_clean_match() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let fw = write_labels_array(
        temp.path(),
        "fw.json",
        &["rd_status_tx_busy", "wr_ctrl_tx_start"],
    )?;
    let p = write_labels_array(
        temp.path(),
        "p.json",
        &["rd_status_tx_busy", "wr_ctrl_tx_start"],
    )?;
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "codesign",
            "reconcile-labels",
            fw.to_str().unwrap(),
            p.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("alphabets reconcile"))
        .stdout(predicate::str::contains("wr_ctrl_tx_start"))
        .stdout(predicate::str::contains("rd_status_tx_busy"));
    Ok(())
}

#[test]
fn codesign_reconcile_labels_reports_firmware_only_mismatch() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let fw = write_labels_array(
        temp.path(),
        "fw.json",
        &["wr_ctrl_tx_start", "wr_data_byte"],
    )?;
    let p = write_labels_array(temp.path(), "p.json", &["wr_ctrl_tx_start"])?;
    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "codesign",
            "reconcile-labels",
            fw.to_str().unwrap(),
            p.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("label-alphabet mismatch"))
        .stderr(predicate::str::contains("firmware-only"))
        .stderr(predicate::str::contains("wr_data_byte"));
    Ok(())
}

#[test]
fn codesign_reconcile_labels_emits_json_on_request() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let fw = write_labels_array(temp.path(), "fw.json", &["wr_a"])?;
    let p = write_labels_array(temp.path(), "p.json", &["wr_a"])?;
    let assert = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args([
            "codesign",
            "reconcile-labels",
            fw.to_str().unwrap(),
            p.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone())?;
    let parsed: serde_json::Value = serde_json::from_str(&stdout)?;
    assert_eq!(parsed["shared"], serde_json::json!(["wr_a"]));
    assert_eq!(parsed["mismatch"], serde_json::Value::Null);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// mununu#1201 — what each `sv` verb PRINTS about the clocks its lift merged.
//
// The API's rows read each route's serialised response
// (`e2e_x1181_every_sv_route_reports_the_merged_clock_domains`), and a policy scan holds that no
// product code reads a lift's result and drops its notes. Neither sees what a command prints.
// These two tests do, over the binary: one row per verb and mode that takes
// `--merge-clock-domains`.
// ---------------------------------------------------------------------------------------------

/// Two clock domains: `seen` on `clk_a`, the three-state `st` on `clk_b` (the design of the
/// API's rows).
const TWO_CLOCKS: &str = "\
module top(input logic clk_a, input logic clk_b, input logic rst, input logic req,
           output logic gnt);
  logic seen;
  logic [1:0] st;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk_b)
    if (rst) st <= 2'd0;
    else case (st)
      2'd0: st <= seen ? 2'd1 : 2'd0;
      2'd1: st <= 2'd2;
      default: st <= 2'd0;
    endcase
  assign gnt = (st == 2'd2);
  a_st_bounded: assert property (@(posedge clk_b) st != 2'd3);
endmodule
";

/// The same design on one clock: the lift merges nothing, so no report mentions a merge.
const ONE_CLOCK: &str = "\
module top(input logic clk_a, input logic rst, input logic req,
           output logic gnt);
  logic seen;
  logic [1:0] st;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  always_ff @(posedge clk_a)
    if (rst) st <= 2'd0;
    else case (st)
      2'd0: st <= seen ? 2'd1 : 2'd0;
      2'd1: st <= 2'd2;
      default: st <= 2'd0;
    endcase
  assign gnt = (st == 2'd2);
  a_st_bounded: assert property (@(posedge clk_a) st != 2'd3);
endmodule
";

/// The note's wire values: its `kind`, and the `level` of a caveat on what a verdict is worth.
const MERGED_KIND: &str = "clock-domains-merged";
const CAVEAT_LEVEL: &str = "soundness-caveat";

/// Where a command's output carries what the lift merged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MergeReport {
    /// JSON: the `lift_notes` array, absent when the lift has nothing to say.
    LiftNotes,
    /// JSON: the run's `notes` array (`sv verify-auto`, which has other notes too).
    Notes,
    /// Text: one `  note [<level>] <kind>: <summary>` line per note.
    PlanText,
    /// JSON: the `domains` array (`sv cdc-lint`, whose report is the clock domains themselves).
    Domains,
}

struct MergeRow {
    name: &'static str,
    verb: &'static str,
    args: &'static [&'static str],
    report: MergeReport,
}

/// One row per verb and mode. `every_sv_verb_that_takes_merge_clock_domains_has_a_row` holds the
/// verbs of this table equal to the verbs whose help lists the flag.
const MERGE_ROWS: &[MergeRow] = &[
    MergeRow {
        name: "verify-liveness (request/grant)",
        verb: "verify-liveness",
        args: &[
            "--request",
            "seen == 1",
            "--grant",
            "st == 2",
            "--json",
            "--fail-on",
            "none",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-liveness (under fairness)",
        verb: "verify-liveness",
        args: &[
            "--request",
            "seen == 1",
            "--grant",
            "st == 2",
            "--fairness",
            "seen == 1",
            "--json",
            "--fail-on",
            "none",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-liveness (--response)",
        verb: "verify-liveness",
        args: &[
            "--response",
            "seen == 1 => st == 2",
            "--json",
            "--fail-on",
            "none",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-recoverability",
        verb: "verify-recoverability",
        args: &["--target", "st == 0", "--json", "--fail-on", "none"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-recoverability (--refine)",
        verb: "verify-recoverability",
        args: &[
            "--target",
            "st == 0",
            "--refine",
            "--json",
            "--fail-on",
            "none",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "check-fsm",
        verb: "check-fsm",
        args: &["--fail-on", "none"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "check-fsm (--liveness)",
        verb: "check-fsm",
        args: &["--liveness", "--fail-on", "none"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "lint",
        verb: "lint",
        args: &["--fail-on", "none"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "mutate (--list)",
        verb: "mutate",
        args: &["--list"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "mutate (one mutation)",
        verb: "mutate",
        args: &[
            "--mutation",
            "stick:st",
            "--engine",
            "exact-symbolic",
            "--fail-on",
            "none",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-auto",
        verb: "verify-auto",
        args: &["--json", "--fail-on", "none"],
        report: MergeReport::Notes,
    },
    MergeRow {
        name: "verify-auto (--plan-only, JSON)",
        verb: "verify-auto",
        args: &["--plan-only", "--json"],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "verify-auto (--plan-only, text)",
        verb: "verify-auto",
        args: &["--plan-only"],
        report: MergeReport::PlanText,
    },
    MergeRow {
        name: "cdc-lint",
        verb: "cdc-lint",
        args: &["--fail-on", "none"],
        report: MergeReport::Domains,
    },
    MergeRow {
        name: "cegar (JSON)",
        verb: "cegar",
        args: &[
            "--formula",
            "nu X. < true > X",
            "--predicate",
            "st == 2",
            "--json",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "cegar (text)",
        verb: "cegar",
        args: &["--formula", "nu X. < true > X", "--predicate", "st == 2"],
        report: MergeReport::PlanText,
    },
    MergeRow {
        name: "cegar (--engine symbolic, JSON)",
        verb: "cegar",
        args: &[
            "--formula",
            "nu X. <> X",
            "--predicate",
            "st == 2",
            "--engine",
            "symbolic",
            "--json",
        ],
        report: MergeReport::LiftNotes,
    },
    MergeRow {
        name: "cegar (--engine symbolic, text)",
        verb: "cegar",
        args: &[
            "--formula",
            "nu X. <> X",
            "--predicate",
            "st == 2",
            "--engine",
            "symbolic",
        ],
        report: MergeReport::PlanText,
    },
];

/// Whether `stdout` reports a merge of clock domains, read where the row's command carries it.
/// `Err` when the output is not what the row's command prints (not JSON, a field of another
/// type).
fn reports_a_merge(report: MergeReport, stdout: &str) -> Result<bool, String> {
    reports_a_note(report, stdout, MERGED_KIND, CAVEAT_LEVEL)
}

/// Whether `stdout` carries a lift note of `kind` at `level`, read where the row's command
/// carries its lift notes; for `sv cdc-lint` (no notes of this kind: its report is the domains)
/// it is whether more than one domain is listed.
fn reports_a_note(
    report: MergeReport,
    stdout: &str,
    kind: &str,
    level: &str,
) -> Result<bool, String> {
    let json = || -> Result<serde_json::Value, String> {
        serde_json::from_str(stdout).map_err(|e| format!("stdout is not JSON ({e})"))
    };
    let is_the_caveat = |n: &serde_json::Value| n["kind"] == kind && n["level"] == level;
    let notes_under = |key: &str| -> Result<Option<Vec<serde_json::Value>>, String> {
        match json()?.get(key) {
            None => Ok(None),
            Some(serde_json::Value::Array(notes)) => Ok(Some(notes.clone())),
            Some(other) => Err(format!("`{key}` is not an array: {other}")),
        }
    };
    match report {
        MergeReport::LiftNotes => match notes_under("lift_notes")? {
            // The key is absent when the lift has nothing to say; present, it may carry other
            // notes (a free start, an `x` read as free) beside or instead of the caveat.
            None => Ok(false),
            Some(notes) => Ok(notes.iter().any(is_the_caveat)),
        },
        MergeReport::Notes => {
            let notes = notes_under("notes")?.ok_or("the report has no `notes`")?;
            Ok(notes.iter().any(is_the_caveat))
        }
        MergeReport::PlanText => {
            let head = format!("note [{level}] {kind}:");
            Ok(stdout.lines().any(|l| l.trim_start().starts_with(&head)))
        }
        MergeReport::Domains => {
            let domains = notes_under("domains")?.ok_or("the report has no `domains`")?;
            Ok(domains.len() > 1)
        }
    }
}

/// The `sv` verbs whose help lists `--merge-clock-domains`, read from the binary.
fn sv_verbs_that_take_the_merge_flag() -> Result<Vec<String>, Box<dyn Error>> {
    let help_of = |args: &[&str]| -> Result<String, Box<dyn Error>> {
        let out = assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .args(args)
            .assert()
            .success();
        Ok(String::from_utf8(out.get_output().stdout.clone())?)
    };
    // clap lists the subcommands under `Commands:`, one per line at two spaces, to the next
    // blank line.
    let sv_help = help_of(&["sv", "-h"])?;
    let verbs: Vec<String> = sv_help
        .lines()
        .skip_while(|l| l.trim() != "Commands:")
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|verb| *verb != "help")
        .map(str::to_string)
        .collect();
    let mut with_flag = Vec::new();
    for verb in verbs {
        let help = help_of(&["sv", verb.as_str(), "-h"])?;
        if help
            .lines()
            .any(|l| l.trim_start().starts_with("--merge-clock-domains"))
        {
            with_flag.push(verb);
        }
    }
    Ok(with_flag)
}

/// Whether yosys with `read_slang` is here. The probe of the core crate's adapter tests
/// (`crates/mununu-core/tests/adapters/support.rs`), repeated because one crate's test support
/// is not importable from another's tests; under `MUNUNU_REQUIRE_TOOLS=1` an absent tool fails
/// instead of skipping (mununu#981).
fn slang_lift_available() -> bool {
    let mut cmd = std::process::Command::new("yosys");
    if let Some(plugin) = std::env::var("MUNUNU_YOSYS_SLANG_PLUGIN")
        .ok()
        .filter(|p| !p.trim().is_empty())
    {
        cmd.arg("-m").arg(plugin);
    }
    let present = cmd
        .args(["-p", "help read_slang"])
        .output()
        .map(|o| {
            // `help <unknown>` exits 0 and prints "No such command or cell type" instead.
            o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("No such command")
        })
        .unwrap_or(false);
    mununu_core::adapter::require_tool("yosys with read_slang", present)
}

/// mununu#1201 — the table has a row for every verb that takes the flag, and no row for a verb
/// that does not. Needs no tool: it reads the binary's help, so it runs on every host.
#[test]
fn every_sv_verb_that_takes_merge_clock_domains_has_a_row() -> Result<(), Box<dyn Error>> {
    let mut with_flag = sv_verbs_that_take_the_merge_flag()?;
    with_flag.sort();
    let mut with_row: Vec<String> = MERGE_ROWS.iter().map(|r| r.verb.to_string()).collect();
    with_row.sort();
    with_row.dedup();
    assert_eq!(
        with_flag, with_row,
        "left: the `sv` verbs whose help lists --merge-clock-domains; right: the verbs of \
         MERGE_ROWS. A verb that gains the flag gets a row per mode."
    );
    Ok(())
}

/// mununu#1201 — under `--merge-clock-domains`, what each `sv` verb prints says that two clock
/// domains were merged when they were, and says nothing of a merge on a one-clock design.
#[test]
fn every_sv_verb_under_merge_clock_domains_prints_the_merged_domains() -> Result<(), Box<dyn Error>>
{
    if !slang_lift_available() {
        eprintln!("skipped: yosys with read_slang is not available on this host");
        return Ok(());
    }
    let temp = tempdir()?;
    let mut wrong = Vec::new();
    for (file, source, merged) in [("two.sv", TWO_CLOCKS, true), ("one.sv", ONE_CLOCK, false)] {
        let path = temp.path().join(file);
        fs::write(&path, source)?;
        for row in MERGE_ROWS {
            let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
                .current_dir(temp.path())
                .args(["sv", row.verb, path.to_str().unwrap(), "--top", "top"])
                .args(["--merge-clock-domains", "--quiet"])
                .args(row.args)
                .output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let found = if output.status.success() {
                reports_a_merge(row.report, &stdout)
            } else {
                Err(format!(
                    "exit {:?}: {}",
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr)
                ))
            };
            if found != Ok(merged) {
                wrong.push(format!(
                    "{} on {file}: expected a merge reported = {merged}, got {found:?}",
                    row.name
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} runs:\n{}",
        wrong.len(),
        2 * MERGE_ROWS.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// mununu#1324 — the two-clock design with `clk_b` an inverted copy of `clk_a`: both edges of
/// one input, through a copy. `seen` fires on the rising edge, `st` on the falling one.
fn inverted_copy_design() -> String {
    TWO_CLOCKS
        .replace(
            "input logic clk_a, input logic clk_b,",
            "input logic clk_a,",
        )
        .replace("  logic seen;\n", "  wire clk_b = ~clk_a;\n  logic seen;\n")
}

/// mununu#1324 — over the binary, one row per `sv` verb and mode (the table above, so
/// `sv verify-liveness` and `sv cegar` are called as verbs): a flop on an inverted copy of the
/// input is the input's other edge. Without `--merge-clock-domains` every verb but `cdc-lint`
/// lifts the design with one step per clock period and says so in a `clock-both-edges` note
/// (mununu#1256; before it they refused the design as both edges of `clk_a`); `cdc-lint`
/// lists the copy under the input. With the flag every verb reports the merge, and
/// what it prints says neither verdict transfers. Before this change the verbs refused "2 clock
/// domains" offering the flag, and under it said a VIOLATED was a run where they tick together.
#[test]
fn every_sv_verb_reads_an_inverted_copy_as_the_other_edge_of_its_clock()
-> Result<(), Box<dyn Error>> {
    if !slang_lift_available() {
        eprintln!("skipped: yosys with read_slang is not available on this host");
        return Ok(());
    }
    let temp = tempdir()?;
    let path = temp.path().join("inv.sv");
    fs::write(&path, inverted_copy_design())?;
    let mut wrong = Vec::new();
    for row in MERGE_ROWS {
        for merge in [false, true] {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
            cmd.current_dir(temp.path())
                .args([
                    "sv",
                    row.verb,
                    path.to_str().unwrap(),
                    "--top",
                    "top",
                    "--quiet",
                ])
                .args(row.args);
            if merge {
                cmd.arg("--merge-clock-domains");
            }
            let output = cmd.output()?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let verdict: Result<(), String> = if !merge && row.verb != "cdc-lint" {
                // mununu#1256 — both edges of `clk_a` and no other clock: lifted with one step
                // per clock period, said in an informational note, and nothing merged.
                if !output.status.success() {
                    Err(format!("exit {:?}: {stderr}", output.status.code()))
                } else {
                    match (
                        reports_a_note(row.report, &stdout, "clock-both-edges", "info"),
                        reports_a_merge(row.report, &stdout),
                    ) {
                        (Ok(true), Ok(false)) => Ok(()),
                        (Ok(false), _) => Err(format!("no `clock-both-edges` note: {stdout}")),
                        (_, Ok(true)) => {
                            Err(format!("a merge reported without the flag: {stdout}"))
                        }
                        (Err(e), _) | (_, Err(e)) => Err(e),
                    }
                }
            } else if !output.status.success() {
                Err(format!("exit {:?}: {stderr}", output.status.code()))
            } else {
                match reports_a_merge(row.report, &stdout) {
                    Ok(true) if row.report == MergeReport::Domains => {
                        if stdout.contains("\"through\"") && stdout.contains("posedge clk_b") {
                            Ok(())
                        } else {
                            Err(format!(
                                "the lint's domains do not carry the copy: {stdout}"
                            ))
                        }
                    }
                    Ok(true) if stdout.contains("neither verdict transfers to the design") => {
                        Ok(())
                    }
                    Ok(true) => Err(format!(
                        "the merge is reported without saying neither verdict transfers: {stdout}"
                    )),
                    Ok(false) => Err(format!("no merge reported: {stdout}")),
                    Err(e) => Err(e),
                }
            };
            if let Err(why) = verdict {
                wrong.push(format!("{} (merge {merge}): {why}", row.name));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} runs:\n{}",
        wrong.len(),
        2 * MERGE_ROWS.len(),
        wrong.join("\n")
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// mununu#1190 — `sv cegar` lifts what the lift arguments of the other `sv` verbs describe.
// ---------------------------------------------------------------------------------------------

/// `st` is clocked by `clk_b` when the parameter `SPLIT` is not zero and by `clk_a` otherwise:
/// the parameter decides whether the design has one clock domain or two, so a run shows whether
/// `--param` reached the lift.
const CLOCKS_BY_PARAMETER: &str = "\
module top #(parameter int SPLIT = 0)
           (input logic clk_a, input logic clk_b, input logic rst, input logic req,
            output logic gnt);
  logic seen;
  logic [1:0] st;
  always_ff @(posedge clk_a)
    if (rst) seen <= 1'b0;
    else seen <= req;
  if (SPLIT != 0) begin : g_two
    always_ff @(posedge clk_b)
      if (rst) st <= 2'd0;
      else st <= seen ? 2'd1 : 2'd0;
  end else begin : g_one
    always_ff @(posedge clk_a)
      if (rst) st <= 2'd0;
      else st <= seen ? 2'd1 : 2'd0;
  end
  assign gnt = (st == 2'd1);
endmodule
";

/// A top whose next-state logic is a module in another file of the same directory.
const DIR_TOP: &str = "\
module top(input logic clk, input logic rst, output logic hit);
  logic [1:0] cnt, nxt;
  step u_step(.a(cnt), .y(nxt));
  always_ff @(posedge clk)
    if (rst) cnt <= 2'd0;
    else cnt <= nxt;
  assign hit = (cnt == 2'd3);
endmodule
";
const DIR_STEP: &str = "\
module step(input logic [1:0] a, output logic [1:0] y);
  assign y = a + 2'd1;
endmodule
";

/// The wire value of the note a lift under `--param` owes its reader.
const PARAMETER_KIND: &str = "parameter-override";

/// mununu#1190 — `sv cegar` takes the design the way every lifting `sv` verb does: a module
/// parameter set with `--param` sizes the design it lifts (here: decides its clock domains), a
/// design of two domains is refused until `--merge-clock-domains`, and `--design-dir` assembles
/// the sources of a directory with no file named. Each run's report says what the lift did.
#[test]
fn sv_cegar_lifts_the_design_its_lift_arguments_describe() -> Result<(), Box<dyn Error>> {
    if !slang_lift_available() {
        eprintln!("skipped: yosys with read_slang is not available on this host");
        return Ok(());
    }
    let temp = tempdir()?;
    let by_param = temp.path().join("by_param.sv");
    fs::write(&by_param, CLOCKS_BY_PARAMETER)?;
    let rtl = temp.path().join("rtl");
    fs::create_dir(&rtl)?;
    fs::write(rtl.join("top.sv"), DIR_TOP)?;
    fs::write(rtl.join("step.sv"), DIR_STEP)?;

    let cegar = |design: &[&str], predicate: &str, more: &[&str]| {
        assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .current_dir(temp.path())
            .args(["sv", "cegar"])
            .args(design)
            .args(["--top", "top", "--quiet", "--json"])
            .args(["--formula", "nu X. < true > X", "--predicate", predicate])
            .args(more)
            .output()
    };
    let report = |output: &std::process::Output| -> Result<serde_json::Value, Box<dyn Error>> {
        assert!(
            output.status.success(),
            "exit {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let kinds = |report: &serde_json::Value| -> Vec<String> {
        report["lift_notes"]
            .as_array()
            .map(|notes| {
                notes
                    .iter()
                    .filter_map(|n| n["kind"].as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let file = [by_param.to_str().unwrap()];

    // The parameter's default: one clock domain, so the lift says nothing of its clocks (other
    // lift notes may be there).
    let plain = report(&cegar(&file, "st == 1", &[])?)?;
    assert!(
        kinds(&plain).iter().all(|k| !k.starts_with("clock-")),
        "a one-clock lift says nothing of its clocks: {plain}"
    );

    // `--param SPLIT=1` gives the design a second domain: refused without the opt-in.
    let refused = cegar(&file, "st == 1", &["--param", "SPLIT=1"])?;
    assert!(
        !refused.status.success(),
        "a design of two clock domains lifts only under --merge-clock-domains; stdout: {}",
        String::from_utf8_lossy(&refused.stdout)
    );
    // The refusal names the flag and, among the verbs that take it, the verb that was run.
    let refusal = String::from_utf8_lossy(&refused.stderr);
    for name in ["--merge-clock-domains", "`sv cegar`"] {
        assert!(
            refusal.contains(name),
            "the refusal does not name {name}: {refusal}"
        );
    }

    // With the opt-in the report carries both decisions of the lift.
    let merged = report(&cegar(
        &file,
        "st == 1",
        &["--param", "SPLIT=1", "--merge-clock-domains"],
    )?)?;
    let merged_kinds = kinds(&merged);
    for kind in [MERGED_KIND, PARAMETER_KIND] {
        assert!(
            merged_kinds.iter().any(|k| k == kind),
            "`lift_notes` lacks `{kind}`: {merged_kinds:?}"
        );
    }
    let overridden: Vec<&str> = merged["lift_notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["kind"] == PARAMETER_KIND)
        .flat_map(|n| n["items"].as_array().into_iter().flatten())
        .filter_map(|item| item.as_str())
        .collect();
    assert_eq!(overridden, ["SPLIT=1"]);

    // A directory, with no file named: the instantiated module comes from its own file.
    let from_dir = report(&cegar(
        &["--design-dir", rtl.to_str().unwrap()],
        "cnt == 0",
        &[],
    )?)?;
    assert!(
        from_dir["iterations"].as_u64().is_some_and(|n| n > 0),
        "the run over the assembled design reports its iterations: {from_dir}"
    );
    Ok(())
}

/// mununu#1307 / mununu#1308 — the shipped models that are not a document on their own, each
/// with why: `(path under examples/, reason)`. Every other `.ctxdsl` and `.xstate.json` under
/// `examples/` loads with `mununu context summarize <file>`. An entry that loads fails the
/// test, so the list cannot outlive the reason it gives.
const NOT_A_DOCUMENT_ON_ITS_OWN: &[(&str, &str)] = &[
    (
        "counters/counters_properties.ctxdsl",
        "a sidecar of counters.ctxdsl: it is loaded with `--sidecar`",
    ),
    (
        "industrial/codesign_uart/extract_verify_recipe/verify.template.ctxdsl",
        "a template whose placeholders the recipe fills",
    ),
    (
        "verify/rv5_4core_parameterised/core_pipeline.ctxdsl",
        "a parameterised template the verify project instantiates",
    ),
];

/// The model files under `dir`, as paths relative to `root` with `/` between components.
fn model_files_under(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            model_files_under(root, &path, out);
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.ends_with(".ctxdsl") || name.ends_with(".xstate.json") {
            let relative: Vec<String> = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push(relative.join("/"));
        }
    }
}

/// The lines of `text` that state a result: how many states satisfy, how many initial states do,
/// and the verdict (trimmed; the state lists between them are left out).
fn result_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            lower.starts_with("states satisfying:")
                || lower.starts_with("initial states satisfying:")
                || lower.starts_with("verdict:")
        })
        .map(str::to_string)
        .collect()
}

/// The block of a transcript that starts at the line containing `header`, up to the next blank
/// line.
fn transcript_block(transcript: &str, header: &str) -> String {
    transcript
        .lines()
        .skip_while(|l| !l.contains(header))
        .take_while(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// mununu#1408 — the `codesign_uart` example and its recipe record verdicts in two committed
/// transcripts, and its README and write-up quote them. Nothing ran them, so when the bare
/// diamond became existential (mununu#125) the recorded `VIOLATED` stopped being what the tool
/// gives. Every formula the two scripts evaluate is run here, and its result lines are the
/// transcript's.
#[test]
fn x1408_the_codesign_uart_transcripts_record_what_the_tool_gives() -> Result<(), Box<dyn Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/industrial/codesign_uart")
        .canonicalize()?;
    let run = |args: &[&str]| -> Result<String, Box<dyn Error>> {
        let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .arg("--quiet")
            .args(args)
            .current_dir(&dir)
            .output()?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };

    let transcript = fs::read_to_string(dir.join("transcript.txt"))?;
    for formula in [
        "init_reachable",
        "safety_protocol_respected",
        "sending_reachable",
    ] {
        let out = run(&[
            "codesign",
            "verify",
            "register_map.json",
            "firmware.ctxdsl",
            "--formula",
            formula,
        ])?;
        let got = result_lines(&out);
        assert_eq!(got.len(), 3, "{formula}: three result lines in:\n{out}");
        let recorded = transcript_block(&transcript, &format!("formula `{formula}` over"));
        assert_eq!(
            result_lines(&recorded),
            got,
            "{formula}: transcript.txt records another result"
        );
    }
    // The verdict the README and the write-up are built on.
    assert!(
        transcript.contains("states satisfying: 4/16")
            && transcript.contains("verdict: VIOLATED at initial state(s)"),
        "the chaotic-stub verdict of `sending_reachable`"
    );

    let recipe = fs::read_to_string(dir.join("extract_verify_recipe/transcript.txt"))?;
    for (formula, automaton) in [
        ("firmware_reaches_sending", "Uart_send_byte"),
        ("peripheral_transmits", "UartPeripheral"),
        ("safety_protocol_respected", "UartProtocolSystem"),
    ] {
        let out = run(&[
            "context",
            "eval",
            "extract_verify_recipe/verify.ctxdsl",
            "--formula",
            formula,
            "--automaton",
            automaton,
        ])?;
        let got = result_lines(&out);
        assert_eq!(got.len(), 2, "{formula}: two result lines in:\n{out}");
        let recorded = transcript_block(
            &recipe,
            &format!("Formula '{formula}' over automaton '{automaton}'"),
        );
        assert_eq!(
            result_lines(&recorded),
            got,
            "{formula}: the recipe's transcript.txt records another result"
        );
    }
    Ok(())
}

/// mununu#1408 — the example of `wiki/Mu-Calculus-Reference.md` §"Nondeterminism and
/// Controllability": one controllable label with two outcomes. The bare diamond is the
/// existential one (some outcome reaches `Good`); the diamond scoped to the controller is the
/// Skolem one (every outcome of the label it picks must).
#[test]
fn x1408_the_bare_diamond_asks_for_a_path_and_the_scoped_one_for_a_strategy()
-> Result<(), Box<dyn Error>> {
    let dir = tempdir()?;
    let model = dir.path().join("risky.ctxdsl");
    fs::write(
        &model,
        "context Risky {
    alphabet { label risky; }
    automata {
        automaton M {
            controllable { label risky; }
            states { state S0 initial; state Good; state Bad; }
            transitions {
                transition S0 -> Good on label risky;
                transition S0 -> Bad on label risky;
            }
        }
    }
    mu_formulas {
        formula bare { over M; body = mu X. (Good || <> X); }
        formula scoped { over M; body = mu X. (Good || <(ctrl = controllable)> X); }
        formula scoped_both { over M; body = mu X. (Good || Bad || <(ctrl = controllable)> X); }
    }
}
",
    )?;
    for (formula, states, initial) in [
        (
            "bare",
            "States satisfying: 2/3",
            "Initial states satisfying: 1/1",
        ),
        (
            "scoped",
            "States satisfying: 1/3",
            "Initial states satisfying: 0/1",
        ),
        (
            "scoped_both",
            "States satisfying: 3/3",
            "Initial states satisfying: 1/1",
        ),
    ] {
        let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .arg("--quiet")
            .arg("context")
            .arg("eval")
            .arg(&model)
            .args(["--formula", formula, "--automaton", "M"])
            .output()?;
        let out = String::from_utf8_lossy(&output.stdout);
        assert_eq!(result_lines(&out), [states, initial], "{formula}:\n{out}");
    }
    Ok(())
}

/// mununu#1307 / mununu#1308 — every model the repository ships loads. Four did not, and no
/// test read any of them: an XState example whose formula named a state by a name the adapter
/// does not give it (and was refused or accepted depending on a hashed order), two "fixed"
/// models whose formulas named a state the fix had removed, and the two generated driver models
/// of mununu#1361 (regenerated by that fix; they load now).
/// Each file is loaded three times: a refusal that comes and goes is a failure too.
#[test]
fn every_shipped_example_model_loads() -> Result<(), Box<dyn Error>> {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .canonicalize()?;
    let mut models = Vec::new();
    for entry in fs::read_dir(&examples)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Two directories are not part of the repository (`.gitignore`): private corpora a
        // developer's checkout may hold.
        if entry.path().is_dir() && !matches!(name.as_str(), "syntcomp" | "scalable") {
            model_files_under(&examples, &entry.path(), &mut models);
        }
    }
    models.sort();
    assert!(
        models.len() > 80,
        "{} models found under examples/ — the walk broke",
        models.len()
    );

    let mut wrong = Vec::new();
    let mut listed_and_met = 0usize;
    for model in &models {
        let listed = NOT_A_DOCUMENT_ON_ITS_OWN
            .iter()
            .find(|(path, _)| path == model);
        let runs = if listed.is_some() { 1 } else { 3 };
        for _ in 0..runs {
            let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
                .arg("--quiet")
                .arg("context")
                .arg("summarize")
                .arg(examples.join(model))
                .output()?;
            match (listed, output.status.success()) {
                (None, true) => {}
                (Some(_), false) => listed_and_met += 1,
                (None, false) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let last = stderr.lines().last().unwrap_or("").to_string();
                    wrong.push(format!("  {model}: does not load: {last}"));
                    break;
                }
                (Some((_, why)), true) => wrong.push(format!(
                    "  {model}: loads, and is listed as not a document on its own ({why}) — \
                     take it off the list"
                )),
            }
        }
    }
    assert_eq!(
        listed_and_met,
        NOT_A_DOCUMENT_ON_ITS_OWN.len(),
        "a listed file was not found under examples/ (moved or removed): {models:#?}"
    );
    assert!(
        wrong.is_empty(),
        "shipped example models and `mununu context summarize` disagree:\n{}\nFix the model, \
         or list it in NOT_A_DOCUMENT_ON_ITS_OWN with why it is not loaded alone.",
        wrong.join("\n")
    );
    Ok(())
}

const HOLD_BTOR2: &str = "1 sort bitvec 3\n2 state 1 cnt\n3 next 1 2 2\n";

/// mununu#1267 — a sidecar that does not parse, at each place the command line takes one:
/// `--sidecar` of `btor2 cegar` on its two engines, and the `<stem>.mununu.json` a loading
/// verb picks up beside a BTOR2 model. Every reader in the engine took such a text as
/// "nothing declared" and the run went on without a word; each place now refuses it with the
/// file and the place of the error. (The loader's other place, beside an SV source, needs
/// yosys and is held by the policy test `x1267_every_taker_of_a_user_sidecar_…`.)
#[test]
fn x1267_a_sidecar_that_does_not_parse_is_refused_where_the_command_line_takes_it()
-> Result<(), Box<dyn Error>> {
    const BAD: &str = "{ \"module\": \"m\",\n  \"signals\": [ { \"name\": \"cnt\", \"bounded_init\": \"three\" } ] }";
    let temp = tempdir()?;
    let model = temp.path().join("hold.btor2");
    fs::write(&model, HOLD_BTOR2)?;
    let given = temp.path().join("given.json");
    fs::write(&given, BAD)?;

    for engine in ["explicit", "symbolic"] {
        assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .current_dir(temp.path())
            .args(["--quiet", "btor2", "cegar", "hold.btor2"])
            .args(["--formula", "nu X. ((cnt == 3) && [] X)"])
            .args(["--predicate", "cnt == 3", "--engine", engine])
            .args(["--sidecar", "given.json"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("`given.json` does not parse"))
            .stderr(predicate::str::contains("line 2"));
    }

    // With no sidecar beside it the model loads; with the malformed one it is refused.
    let summarize = || {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.current_dir(temp.path())
            .args(["--quiet", "context", "summarize", "hold.btor2"]);
        cmd
    };
    summarize().assert().success();
    fs::write(temp.path().join("hold.mununu.json"), BAD)?;
    summarize()
        .assert()
        .failure()
        .stderr(predicate::str::contains("hold.mununu.json` does not parse"))
        .stderr(predicate::str::contains("line 2"));
    Ok(())
}

/// mununu#1507 — a modality guard's state predicates on the two engines of `btor2 cegar`, over a
/// design whose register `q` is 0 at reset and free after it. The default engine matched the
/// names against a list the lift leaves empty, so the guarded box held and the guarded diamond
/// was violated; both engines let a name that is no predicate through.
#[test]
fn x1507_both_cube_engines_read_the_predicates_a_modality_guard_names() -> Result<(), Box<dyn Error>>
{
    let temp = tempdir()?;
    fs::write(
        temp.path().join("free.btor2"),
        "1 sort bitvec 1\n2 zero 1\n4 input 1 en\n5 state 1 q\n6 init 1 5 2\n7 next 1 5 4\n",
    )?;
    let run = |engine: &str, formula: &str, predicate: &str| {
        assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .current_dir(temp.path())
            .args(["--quiet", "btor2", "cegar", "free.btor2", "--json"])
            .args(["--formula", formula, "--predicate", predicate])
            .args(["--engine", engine])
            .output()
    };
    for engine in ["explicit", "symbolic"] {
        for (formula, atom_form) in [
            ("[ (req_next = {q}) ] false", "[] (!q)"),
            ("< (req_next = {q}) > true", "<> q"),
            ("[ (forb_next = {q}) ] false", "[] q"),
            ("< (forb_next = {q}) > true", "<> (!q)"),
            ("[ (req_cur = {q}) ] false", "(!q) || [] false"),
        ] {
            let verdict = |formula: &str| -> Result<serde_json::Value, Box<dyn Error>> {
                let output = run(engine, formula, "q:q == 1")?;
                assert!(output.status.success(), "{engine} {formula}: {output:?}");
                let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
                Ok(serde_json::json!([report["outcome"], report["cells"]]))
            };
            let guarded = verdict(formula)?;
            assert!(guarded[0].is_string(), "{engine}: {guarded}");
            assert_eq!(guarded, verdict(atom_form)?, "{engine}: {formula}");
        }
        // Under `--predicate "q == 1"` the predicate's name is `q == 1`, so `q` is none.
        for formula in ["[ (req_next = {q}) ] false", "[] (!q)"] {
            let output = run(engine, formula, "q == 1")?;
            assert!(!output.status.success(), "{engine} {formula}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("`q`, which is no state predicate of the model")
                    && stderr.contains("q == 1"),
                "{engine} {formula}: {stderr}"
            );
        }
    }
    Ok(())
}

/// mununu#1263 — a sidecar's `simulate_reset` block on `btor2 cegar`: no reset simulation
/// runs on a predicate-cube run, and the report of each engine says so once. A sidecar without
/// the block says nothing about it. `--sv-source`, which the verb had for that simulation and
/// which never had an effect, is retired: an unknown argument (exit 64).
#[test]
fn x1263_btor2_cegar_says_that_a_sidecars_reset_simulation_is_not_read()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    fs::write(temp.path().join("hold.btor2"), HOLD_BTOR2)?;
    fs::write(
        temp.path().join("asks.json"),
        r#"{ "module": "m", "simulate_reset": { "clock_signal": "clk", "reset_signal": "rst",
             "reset_asserted": 1, "hold_cycles": 1 } }"#,
    )?;
    fs::write(temp.path().join("plain.json"), r#"{ "module": "m" }"#)?;
    fs::write(temp.path().join("m.sv"), "module m; endmodule\n")?;

    let run = |engine: &str, sidecar: &str| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.current_dir(temp.path())
            .args(["--quiet", "btor2", "cegar", "hold.btor2", "--json"])
            .args(["--formula", "nu X. ((cnt == 3) && [] X)"])
            .args(["--predicate", "cnt == 3", "--engine", engine])
            .args(["--sidecar", sidecar]);
        cmd
    };
    let warnings = |engine: &str, sidecar: &str| -> Result<Vec<String>, Box<dyn Error>> {
        let output = run(engine, sidecar).output()?;
        assert!(output.status.success(), "{engine} {sidecar}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        Ok(report["warnings"]
            .as_array()
            .ok_or("the report has a `warnings` list")?
            .iter()
            .filter_map(|w| w.as_str())
            .filter(|w| w.contains("simulate_reset"))
            .map(str::to_string)
            .collect())
    };
    for engine in ["explicit", "symbolic"] {
        let said = warnings(engine, "asks.json")?;
        assert_eq!(said.len(), 1, "{engine}: {said:?}");
        assert!(
            said[0].contains("no reset simulation runs here"),
            "{}",
            said[0]
        );
        assert_eq!(warnings(engine, "plain.json")?, Vec::<String>::new());
        run(engine, "asks.json")
            .args(["--sv-source", "m.sv"])
            .assert()
            .code(64)
            .stderr(predicate::str::contains("--sv-source"));
    }
    Ok(())
}

/// mununu#1413 — a target or an atom that names no signal of the design is an input error on
/// every `btor2` property verb that takes one: exit 1, the name, the nearest name and the
/// candidates on stderr, and nothing on stdout. `btor2 verify-recoverability` printed
/// `"outcome": "unknown"` with a `ladder_stop` that said nothing in the request could change
/// it, and exited 0; the liveness verbs exited 1 and named neither the atom nor a candidate.
/// The controls: the same requests spelt right decide; a `--pin` on no input was refused
/// already; a constant the signal cannot hold keeps its verdict and gains a typed note.
#[test]
fn x1413_a_name_the_design_lacks_is_an_input_error_on_every_btor2_property_verb()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let model = temp.path().join("fsm.btor2");
    fs::write(
        &model,
        "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 req\n4 state 2 st\n5 zero 2\n\
         6 init 2 4 5\n7 one 2\n8 eq 1 4 5\n9 ite 2 3 7 4\n10 ite 2 8 9 5\n\
         11 next 2 4 10\n12 output 8 idle\n",
    )?;
    let run = |verb: &str, args: &[&str]| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args(["btor2", verb]).arg(&model).args(args);
        cmd.args(["--fail-on", "none"]);
        cmd.output()
    };
    let range_note = |report: &serde_json::Value| -> Option<serde_json::Value> {
        report["lift_notes"]
            .as_array()?
            .iter()
            .find(|n| n["kind"] == "constant-out-of-range")
            .cloned()
    };
    // (verb, the request, what the error names, the nearest name).
    let refused: &[(&str, &[&str], &str, &str)] = &[
        (
            "verify-recoverability",
            &["--target", "idel == 1"],
            "recoverability target `idel == 1` names `idel`",
            "idle",
        ),
        (
            "verify-recoverability",
            &["--target", "idel == 1", "--refine"],
            "recoverability target `idel == 1` names `idel`",
            "idle",
        ),
        (
            "verify-recoverability",
            &["--target", "st == 0", "--predicate", "p:stt == 1"],
            "predicate `stt == 1` names `stt`",
            "st",
        ),
        (
            "verify-liveness",
            &["--request", "stt == 1", "--grant", "st == 0"],
            "request atom `stt == 1` names `stt`",
            "st",
        ),
        (
            "verify-liveness",
            &["--request", "st == 1", "--grant", "stt == 0"],
            "grant atom `stt == 0` names `stt`",
            "st",
        ),
        (
            "verify-liveness",
            &[
                "--request",
                "st == 1",
                "--grant",
                "st == 0",
                "--fairness",
                "rq == 1",
            ],
            "fairness atom `rq == 1` names `rq`",
            "req",
        ),
        (
            "verify-liveness",
            &["--response", "st == 1 => stt == 0"],
            "response consequent `stt == 0` names `stt`",
            "st",
        ),
    ];
    for (verb, args, names, nearest) in refused {
        let output = run(verb, args)?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{verb} {args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{verb} {args:?}: {output:?}");
        assert!(
            stderr.contains(names)
                && stderr.contains(&format!("Did you mean `{nearest}`?"))
                && stderr.contains("idle, req, st"),
            "{verb} {args:?}: {stderr}"
        );
        for banned in ["adapter/", "mununu limitation", "nothing in the design"] {
            assert!(
                !stderr.contains(banned),
                "{verb} {args:?}: `{banned}` in {stderr}"
            );
        }
    }
    let decided: &[(&str, &[&str], &str)] = &[
        ("verify-recoverability", &["--target", "idle == 1"], "holds"),
        ("verify-recoverability", &["--target", "st == 0"], "holds"),
        (
            "verify-liveness",
            &["--request", "st == 1", "--grant", "st == 0"],
            "holds",
        ),
    ];
    for (verb, args, outcome) in decided {
        let output = run(verb, args)?;
        assert!(output.status.success(), "{verb} {args:?}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["outcome"], *outcome, "{verb} {args:?}: {report}");
        assert!(range_note(&report).is_none(), "{verb} {args:?}: {report}");
    }
    let pinned = run(
        "verify-recoverability",
        &["--target", "st == 0", "--pin", "rq=1"],
    )?;
    assert_eq!(pinned.status.code(), Some(1), "{pinned:?}");
    assert!(
        String::from_utf8_lossy(&pinned.stderr).contains("no input of the model is named rq"),
        "{pinned:?}"
    );

    // A constant past the signal's width: the verdict as computed, and the typed note.
    for (verb, args, outcome) in [
        (
            "verify-recoverability",
            &["--target", "st == 7"][..],
            "violated",
        ),
        (
            "verify-liveness",
            &["--request", "st == 1", "--grant", "st == 7"][..],
            "violated",
        ),
    ] {
        let output = run(verb, args)?;
        assert!(output.status.success(), "{verb}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["outcome"], outcome, "{verb}: {report}");
        let note = range_note(&report).ok_or_else(|| format!("{verb}: no note in {report}"))?;
        assert_eq!(
            note["items"],
            serde_json::json!([
                "signal=st",
                "width=2",
                "constant=7",
                "comparison=never true"
            ]),
            "{verb}: {report}"
        );
    }
    Ok(())
}

/// mununu#1384 — `btor2 verify-recoverability`: under `--refine` a target that is not a register
/// comparison is the error it is without the flag (it printed `"outcome": "unknown"` and exited
/// by the gate), and an `unknown` the cube ladder answers says where the ladder stopped.
#[test]
fn x1384_verify_recoverability_reports_an_input_error_and_the_ladders_stop()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let model = temp.path().join("mem_read.btor2");
    fs::write(
        &model,
        "1 sort bitvec 1\n2 sort bitvec 2\n3 sort array 2 1\n4 state 3 mem\n5 zero 1\n\
         6 state 1 st\n7 init 1 6 5\n9 next 3 4 4\n10 input 3 seed\n11 init 3 4 10\n\
         12 input 2 a\n13 read 1 4 12\n14 next 1 6 13\n",
    )?;
    let run = |target: &str, refine: bool| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args(["btor2", "verify-recoverability"])
            .arg(&model)
            .args(["--target", target, "--fail-on", "none"]);
        if refine {
            cmd.arg("--refine");
        }
        cmd
    };
    for refine in [false, true] {
        let failed = run("not an atom", refine).output()?;
        assert!(!failed.status.success(), "refine={refine}: {failed:?}");
        assert!(
            String::from_utf8_lossy(&failed.stderr).contains("not a register-comparison atom"),
            "refine={refine}: {failed:?}"
        );
        let output = run("st != 0", refine).output()?;
        assert!(output.status.success(), "refine={refine}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["outcome"], "unknown", "refine={refine}: {report}");
        assert_eq!(report["engine"], "cube-ladder", "refine={refine}: {report}");
        assert!(
            report["ladder_stop"]
                .as_str()
                .is_some_and(|s| s.contains("uses another operator")),
            "refine={refine}: {report}"
        );
    }
    Ok(())
}

/// mununu#1537 — a `btor2 game` won only where the environment has no legal input keeps its
/// outcome and is a strict `unknown` that names the cause; a game that can be won without that
/// stays as it is. The API answers the same table in
/// `x1537_a_game_won_only_with_no_legal_input_is_a_strict_unknown_over_http`.
#[test]
fn x1537_a_game_won_only_with_no_legal_input_is_a_strict_unknown() -> Result<(), Box<dyn Error>> {
    use serde_json::Value;
    let rows: Vec<Value> = serde_json::from_str(include_str!(
        "../../mununu-core/tests/fixtures/game_no_legal_input.json"
    ))?;
    let temp = tempdir()?;
    let file = temp.path().join("game.btor2");
    let words = |v: &Value| -> Vec<String> {
        v.as_array().map_or(Vec::new(), |a| {
            a.iter()
                .filter_map(|w| w.as_str().map(str::to_string))
                .collect()
        })
    };
    for row in &rows {
        let case = &row["case"];
        fs::write(&file, words(&row["btor2"]).join("\n") + "\n")?;
        let mut command = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        command.args(["--quiet", "--strict", "btor2", "game"]);
        command.arg(&file).args(["--reset", "rst=high"]);
        command.args(["--good", row["good"].as_str().unwrap_or("")]);
        command.args(["--objective", row["objective"].as_str().unwrap_or("")]);
        command.args(["--fault-warmup", "0"]);
        for input in words(&row["controllable"]) {
            command.args(["--controllable", &input]);
        }
        for fault in words(&row["faults"]) {
            command.args(["--fault", &fault]);
        }
        let output = command.output()?;
        let report: Value = serde_json::from_slice(&output.stdout)?;
        let verdict = &report["verdict"];
        assert_eq!(report["outcome"], row["outcome"], "{case}: {report}");
        assert_eq!(verdict["outcome"], row["outcome"], "{case}: {report}");
        assert_eq!(
            verdict["strict_outcome"], row["strict_outcome"],
            "{case}: {report}"
        );
        let moved = row["outcome"] != row["strict_outcome"];
        assert_eq!(report.get("no_legal_input").is_some(), moved, "{case}");
        if moved {
            let why = verdict["strict_reason"].as_str().unwrap_or("");
            assert!(why.contains("no legal input"), "{case}: {why}");
            assert!(why.contains("Check that the constraints"), "{case}: {why}");
        }
        let code = match row["strict_outcome"].as_str() {
            Some("holds") => 0,
            Some("violated") => 2,
            _ => 3,
        };
        assert_eq!(output.status.code(), Some(code), "{case}");
    }
    Ok(())
}

/// mununu#1410 / #1415 / #1416 — one fixture through every verdict verb of the CLI
/// (`mununu_core::run_verdict::VERDICT_VERBS`): each prints the run-level `verdict` object as
/// the last member of its JSON, the object agrees with what the report itself says, and the
/// DEFAULT exit code is what it was (`0`, or `2` for a violated property; an unrealisable
/// synthesis and a run with no property exit `0`). `--strict` then fails everything that is not
/// `holds`. The three verbs that lift SystemVerilog need yosys-slang, which this tier does not
/// have: their HTTP peers run in the image
/// (`e2e_every_sv_verdict_route_answers_with_the_run_verdict`) and they print through the same
/// function as the verbs here.
#[test]
fn every_verdict_verb_prints_the_run_verdict_and_default_exit_codes_are_unchanged()
-> Result<(), Box<dyn Error>> {
    use serde_json::Value;
    const NEEDS_SLANG: &[&str] = &[
        "sv verify-auto",
        "sv verify-liveness",
        "sv verify-recoverability",
    ];
    let temp = tempdir()?;
    let dir = temp.path();
    // A 2-bit register `st` (0 -> 1 on `req`, 1 -> 0), an input `req`, an output `idle`.
    let model = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 req\n4 state 2 st\n5 zero 2\n\
                 6 init 2 4 5\n7 one 2\n8 eq 1 4 5\n9 ite 2 3 7 4\n10 ite 2 8 9 5\n\
                 11 next 2 4 10\n12 output 8 idle\n";
    let write = |name: &str, text: String| -> Result<String, Box<dyn Error>> {
        let path = dir.join(name);
        fs::write(&path, text)?;
        Ok(path.to_str().expect("a UTF-8 temp path").to_string())
    };
    let plain = write("m.btor2", model.to_string())?;
    let bad_never = write(
        "never.btor2",
        format!("{model}13 constd 2 2\n14 eq 1 4 13\n15 bad 14\n"),
    )?;
    let bad_at_once = write("at_once.btor2", format!("{model}13 bad 8\n"))?;
    let justice = write("justice.btor2", format!("{model}13 justice 1 8\n"))?;
    let plant = write(
        "plant.ctxdsl",
        r"context plant {
    alphabet { label tick; label bad; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Ok on label tick;
                transition Ok -> Bad on label bad;
                transition Bad -> Bad on label tick;
            }
        }
    }
    mu_formulas {
        formula avoid { over M; body = ltl G (!Bad); }
        formula never { over M; body = false; }
        formula always { over M; body = true; }
    }
}
"
        .to_string(),
    )?;
    write(
        "light.ctxdsl",
        "context Light {\n    alphabet { label tick; }\n    automata {\n        automaton Light \
         {\n            states { state lit initial; state dim; }\n            transitions {\n   \
         \x20            transition lit -> dim on label tick;\n                transition dim -> \
         lit on label tick;\n            }\n        }\n    }\n}\n"
            .to_string(),
    )?;
    let project = |name: &str, properties: &str| {
        write(
            name,
            format!(
                "[project]\nname = \"P\"\n\n[[sources]]\nid = \"light\"\nadapter = \
                 \"ctxdsl\"\nfiles = [\"light.ctxdsl\"]\n\n[composition]\nsemantics = \
                 \"asynchronous\"\nmembers = [\"light\"]\nname = \"Sys\"\n{properties}"
            ),
        )
    };
    let property = |name: &str, formula: &str| {
        format!("\n[[properties]]\nname = \"{name}\"\nformula = \"{formula}\"\nover = \"Sys\"\n")
    };
    let holds_project = project("holds.toml", &property("alive", "true"))?;
    let violated_project = project("violated.toml", &property("dead", "false"))?;
    let empty_project = project("empty.toml", "")?;

    // (verb, case, arguments, outcome, default exit code, exit code under `--strict`).
    // `None` as the outcome: whatever the engine decides, checked for agreement only.
    type Row<'a> = (&'a str, &'a str, Vec<&'a str>, Option<&'a str>, i32, i32);
    let rows: Vec<Row> = vec![
        (
            "btor2 verify",
            "bad never",
            vec![&bad_never],
            Some("holds"),
            0,
            0,
        ),
        (
            "btor2 verify",
            "bad at once",
            vec![&bad_at_once],
            Some("violated"),
            2,
            2,
        ),
        (
            "btor2 verify-liveness",
            "response",
            vec![&plain, "--request", "st == 1", "--grant", "st == 0"],
            Some("holds"),
            0,
            // mununu#1410: the verb takes no reset declaration, so its `holds` is not a strict one.
            3,
        ),
        (
            "btor2 verify-recoverability",
            "no reset",
            vec![&plain, "--target", "idle == 1"],
            Some("holds"),
            0,
            // mununu#1410: no reset declared and not a universal safety assertion.
            3,
        ),
        (
            "btor2 verify-recoverability",
            "reset declared",
            vec![&plain, "--target", "idle == 1", "--reset", "req=high"],
            Some("holds"),
            0,
            0,
        ),
        (
            "btor2 verify-liveness --justice",
            "justice",
            vec![&justice],
            None,
            -1,
            -1,
        ),
        (
            "btor2 game",
            "game",
            vec![&plain, "--good", "idle == 1", "--controllable", "req"],
            Some("holds"),
            0,
            // mununu#1410: no reset declared and not a universal safety assertion.
            3,
        ),
        (
            "verify",
            "one property",
            vec![&holds_project, "--json"],
            Some("holds"),
            0,
            0,
        ),
        (
            "verify",
            "a refuted property",
            vec![&violated_project, "--json"],
            Some("violated"),
            2,
            2,
        ),
        (
            "verify",
            "no property",
            vec![&empty_project, "--json"],
            Some("unknown"),
            0,
            3,
        ),
        (
            "context eval",
            "holds",
            vec![&plant, "--automaton", "M", "--formula", "always", "--json"],
            Some("holds"),
            0,
            0,
        ),
        (
            "context eval",
            "refuted",
            vec![&plant, "--automaton", "M", "--formula", "never", "--json"],
            Some("violated"),
            2,
            2,
        ),
        (
            "context synth",
            "realisable",
            vec![&plant, "--automaton", "M", "--formula", "always", "--json"],
            Some("holds"),
            0,
            0,
        ),
        (
            "context synth",
            "unrealisable",
            vec![&plant, "--automaton", "M", "--formula", "never", "--json"],
            Some("violated"),
            0,
            2,
        ),
    ];
    for verb in mununu_core::run_verdict::VERDICT_VERBS {
        assert!(
            NEEDS_SLANG.contains(&verb.cli) || rows.iter().any(|r| r.0 == verb.cli),
            "`{}` has no fixture row",
            verb.cli
        );
    }
    let run = |verb: &str, args: &[&str], strict: bool| {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.current_dir(dir)
            .env_remove("MUNUNU_STRICT")
            .arg("--quiet");
        if strict {
            cmd.arg("--strict");
        }
        cmd.args(verb.split(' ')).args(args);
        cmd.output().expect("the binary runs")
    };
    for (verb, case, args, want, default_code, strict_code) in &rows {
        let label = format!("{verb} [{case}]");
        let output = run(verb, args, false);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let report: Value = serde_json::from_str(&stdout).map_err(|e| {
            format!("{label}: stdout is not one JSON document ({e}): {stdout}\n{stderr}")
        })?;
        let verdict = &report["verdict"];
        assert!(verdict.is_object(), "{label}: no `verdict` in {report}");
        assert!(
            stdout.trim_end().ends_with("}\n}") || stdout.trim_end().ends_with("}}"),
            "{label}: `verdict` is the last member as printed"
        );
        let outcome = verdict["outcome"].as_str().unwrap_or("");
        if let Some(want) = want {
            assert_eq!(outcome, *want, "{label}: {report}");
        }
        // Agreement with the report's own members.
        if let Some(own) = report.get("outcome").and_then(Value::as_str) {
            assert_eq!(outcome, own, "{label}");
        }
        if let Some(list) = report.get("property_verdicts").and_then(Value::as_array) {
            let folded = if list.iter().any(|p| p["outcome"] == "violated") {
                "violated"
            } else if list.is_empty() || list.iter().any(|p| p["outcome"] != "holds") {
                "unknown"
            } else {
                "holds"
            };
            assert_eq!(outcome, folded, "{label}");
            assert_eq!(verdict["counts"]["found"], list.len(), "{label}");
        }
        if let Some(realizable) = report.get("realizable").and_then(Value::as_bool) {
            assert_eq!(verdict["realizable"], realizable, "{label}");
            assert_eq!(outcome == "holds", realizable, "{label}");
        }
        assert_eq!(
            verdict.get("reason").is_some(),
            !matches!(outcome, "holds" | "violated"),
            "{label}: {verdict}"
        );
        // The reset assumption (mununu#1410), by what the caller declared.
        let rtl = mununu_core::run_verdict::verb_for_cli(verb).is_some_and(|v| v.rtl);
        let resets = &verdict["assumptions"]["resets"];
        if !rtl {
            assert_eq!(resets, "not-applicable", "{label}");
        } else if args.contains(&"--reset") {
            assert_eq!(resets[0]["signal"], "req", "{label}");
            assert_eq!(resets[0]["active"], "high", "{label}");
            assert!(!stderr.contains("no reset declared"), "{label}: {stderr}");
        } else {
            assert_eq!(resets, "none-declared", "{label}");
        }
        if matches!(*verb, "btor2 verify-recoverability" | "btor2 game")
            && !args.contains(&"--reset")
        {
            assert!(
                stderr
                    .lines()
                    .next()
                    .is_some_and(|l| l.starts_with("no reset declared")
                        && l.contains("`--reset SIGNAL=low|high`")),
                "{label}: the first line names the flag: {stderr}"
            );
        }
        // The strict reading (mununu#1410) is always there, with its reason when it differs.
        let strict_outcome = verdict["strict_outcome"].as_str().unwrap_or("");
        assert!(!strict_outcome.is_empty(), "{label}: {verdict}");
        assert_eq!(
            verdict.get("strict_reason").is_some(),
            strict_outcome != outcome,
            "{label}: {verdict}"
        );
        // The exit codes: the default is what it was; strict exits by the strict outcome.
        let strict = run(verb, args, true);
        if strict_outcome != outcome {
            let said = String::from_utf8_lossy(&strict.stderr).to_string();
            assert!(said.contains("--strict: "), "{label}: {said}");
        }
        if *default_code >= 0 {
            assert_eq!(
                output.status.code(),
                Some(*default_code),
                "{label}, default: {stderr}"
            );
            assert_eq!(
                strict.status.code(),
                Some(*strict_code),
                "{label}, --strict"
            );
        } else {
            let by_outcome = |strict: bool| match if strict { strict_outcome } else { outcome } {
                "holds" => 0,
                "violated" => 2,
                _ if strict => 3,
                _ => 0,
            };
            assert_eq!(
                output.status.code(),
                Some(by_outcome(false)),
                "{label}, default"
            );
            assert_eq!(
                strict.status.code(),
                Some(by_outcome(true)),
                "{label}, --strict"
            );
        }
    }

    // `MUNUNU_STRICT=1` is `--strict`; `--fail-on unknown` alone also fails the empty run.
    let by_env = assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .current_dir(dir)
        .env("MUNUNU_STRICT", "1")
        .args(["--quiet", "verify", &empty_project, "--json"])
        .output()?;
    assert_eq!(by_env.status.code(), Some(3), "{by_env:?}");
    let by_fail_on = run(
        "verify",
        &[&empty_project, "--json", "--fail-on", "unknown"],
        false,
    );
    assert_eq!(by_fail_on.status.code(), Some(3), "{by_fail_on:?}");
    // The text form says it too, last.
    let text = run("verify", &[&empty_project], false);
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert_eq!(
        stdout.lines().last(),
        Some("verdict: unknown: no properties found"),
        "{stdout}"
    );
    assert_eq!(
        text.status.code(),
        Some(0),
        "the default exit code is unchanged"
    );

    // mununu#1415 — `--dump-json` keeps working, and `--json` is that document plus `verdict`.
    let dump = dir.join("synth.json");
    let dumped = run(
        "context synth",
        &[
            &plant,
            "--automaton",
            "M",
            "--formula",
            "avoid",
            "--dump-json",
            dump.to_str().unwrap(),
        ],
        false,
    );
    assert_eq!(dumped.status.code(), Some(0), "{dumped:?}");
    let file: Value = serde_json::from_str(&fs::read_to_string(&dump)?)?;
    assert!(file.get("verdict").is_none(), "the file is what it was");
    let printed = run(
        "context synth",
        &[&plant, "--automaton", "M", "--formula", "avoid", "--json"],
        false,
    );
    let mut printed: Value = serde_json::from_slice(&printed.stdout)?;
    printed
        .as_object_mut()
        .expect("an object")
        .remove("verdict");
    assert_eq!(printed, file, "`--json` prints the `--dump-json` document");
    Ok(())
}

/// A `mununu` command on a host that carries nothing of the removed licence file: `home` is its
/// home directory, and no variable of the developer's own shell reaches it.
fn mununu_with_home(home: &Path) -> assert_cmd::Command {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("MUNUNU_LICENSE_FILE")
        .env_remove("MUNUNU_USAGE_LEDGER")
        .env_remove("MUNUNU_DEPLOYMENT_CONFIG");
    cmd
}

/// The licence gate is gone. Up to 0.5.12 a host with no licence file ran for 30 days from the
/// date in `~/.mununu/first-run` and then every verb exited 1 before doing anything. Here that
/// date is years old and there is no licence file: the verb runs and exits by its verdict, says
/// nothing about a licence, and neither rewrites the old date file nor creates one on a host
/// that has none.
#[test]
fn a_verb_runs_with_no_licence_file_however_old_the_first_run_date_is() -> Result<(), Box<dyn Error>>
{
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;
    let eval = |home: &Path| {
        mununu_with_home(home)
            .current_dir(temp.path())
            .args([
                "context",
                "eval",
                context_path.to_str().unwrap(),
                "--sidecar",
                sidecar_path.to_str().unwrap(),
                "--formula",
                "reachability",
                "--automaton",
                "Simple",
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains("States satisfying: 2/2"))
            .stderr(predicate::str::contains("licence").not())
            .stderr(predicate::str::contains("evaluation").not())
    };

    let old_home = temp.path().join("old-home");
    let stamp = old_home.join(".mununu").join("first-run");
    fs::create_dir_all(stamp.parent().unwrap())?;
    fs::write(&stamp, "2020-01-01\n")?;
    eval(&old_home);
    assert_eq!(fs::read_to_string(&stamp)?, "2020-01-01\n");

    let fresh_home = temp.path().join("fresh-home");
    fs::create_dir_all(&fresh_home)?;
    eval(&fresh_home);
    assert!(
        !fresh_home.join(".mununu").exists(),
        "a run must not record a first-run date"
    );
    Ok(())
}

/// A deployment written for 0.5.12 or earlier keeps working: a licence file that is not one, the
/// variable that names it, a `[licensing]` table and the ledger variable are all ignored. The
/// verb's stdout is the same with and without them; `licence status` names each as ignored; the
/// ledger that was asked for is not written.
#[test]
fn an_old_licence_file_variable_and_licensing_table_are_ignored_and_the_status_says_so()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context_path, sidecar_path) = write_simple_context(temp.path())?;
    let home = temp.path().join("home");
    fs::create_dir_all(&home)?;
    let licence = temp.path().join("mununu.lic");
    fs::write(&licence, "not a licence")?;
    let ledger = temp.path().join("usage.ndjson");
    let config = temp.path().join("mununu.toml");
    fs::write(
        &config,
        "[licensing]\nfile = \"mununu.lic\"\nledger = \"usage.ndjson\"\n",
    )?;
    let eval_args = [
        "context",
        "eval",
        context_path.to_str().unwrap(),
        "--sidecar",
        sidecar_path.to_str().unwrap(),
        "--formula",
        "reachability",
        "--automaton",
        "Simple",
    ];
    let plain = mununu_with_home(&home)
        .current_dir(temp.path())
        .args(eval_args)
        .assert()
        .success();
    let with_leftovers = mununu_with_home(&home)
        .current_dir(temp.path())
        .env("MUNUNU_LICENSE_FILE", &licence)
        .env("MUNUNU_USAGE_LEDGER", &ledger)
        .arg("--deployment-config")
        .arg(&config)
        .args(eval_args)
        .assert()
        .success();
    assert_eq!(
        String::from_utf8(plain.get_output().stdout.clone())?,
        String::from_utf8(with_leftovers.get_output().stdout.clone())?
    );
    assert!(!ledger.exists(), "no usage ledger is written");

    let status = |json: bool| {
        let mut cmd = mununu_with_home(&home);
        cmd.current_dir(temp.path())
            .env("MUNUNU_LICENSE_FILE", &licence)
            .env("MUNUNU_USAGE_LEDGER", &ledger)
            .arg("--deployment-config")
            .arg(&config)
            .args(["licence", "status"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.assert().success();
        String::from_utf8(out.get_output().stdout.clone())
    };
    let text = status(false)?;
    assert!(
        text.starts_with("licence: Apache-2.0 (open source; no licence file is needed or read)\n"),
        "{text}"
    );
    for needle in [
        "`[licensing] file` and `[licensing] ledger` in",
        "mununu.toml are ignored",
        "MUNUNU_LICENSE_FILE is set and ignored",
        "MUNUNU_USAGE_LEDGER is set and ignored",
    ] {
        assert!(text.contains(needle), "{needle:?} not in:\n{text}");
    }
    let json: serde_json::Value = serde_json::from_str(&status(true)?)?;
    assert_eq!(json["state"], "open-source");
    assert_eq!(json["licence"], "Apache-2.0");
    // A host may also have the old system-wide file, which adds its own note.
    let notes = |v: &serde_json::Value| -> Vec<String> {
        let all = v["notes"].as_array().cloned().unwrap_or_default();
        all.iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .filter(|n| !n.starts_with("/etc/mununu/mununu.lic"))
            .collect()
    };
    assert_eq!(notes(&json).len(), 3, "{json}");

    // With nothing left over, the document is the two constant fields.
    let clean = mununu_with_home(&home)
        .args(["licence", "status", "--json"])
        .assert()
        .success();
    let clean: serde_json::Value = serde_json::from_slice(&clean.get_output().stdout)?;
    assert_eq!(clean["state"], "open-source");
    assert_eq!(clean["licence"], "Apache-2.0");
    assert_eq!(notes(&clean), Vec::<String>::new(), "{clean}");
    assert!(clean.as_object().is_some_and(|o| o.len() <= 3), "{clean}");
    Ok(())
}

/// The plant of the three tests below. `req`, `done` and `tick` are the environment's; `serve`,
/// `defer`, `left` and `right` the controller's. `Choose` decides (`serve` to `Serve`, `defer`
/// to `Lost`); `fork` has a good and a bad target; after `split` both targets are winning and
/// need different labels.
const SYNTH_PLANTS: &str = r#"
        automaton Gate {
            controllable { label serve; label defer; }
            states { state Idle initial; state Choose; state Serve; state Lost; }
            transitions {
                transition Idle -> Choose on label req;
                transition Choose -> Serve on label serve;
                transition Choose -> Lost on label defer;
                transition Serve -> Idle on label done;
                transition Lost -> Lost on label tick;
            }
        }
        automaton Fork {
            controllable { label fork; }
            states { state FA initial; state FG; state FB; }
            transitions {
                transition FA -> FG on label fork;
                transition FA -> FB on label fork;
                transition FG -> FG on label tock;
                transition FB -> FB on label tock;
            }
        }
        automaton Blind {
            controllable { label split; label left; label right; }
            states { state LA initial; state LL; state LR; state LG; state LB; }
            transitions {
                transition LA -> LL on label split;
                transition LA -> LR on label split;
                transition LL -> LG on label left;
                transition LL -> LB on label right;
                transition LR -> LB on label left;
                transition LR -> LG on label right;
                transition LG -> LG on label tack;
                transition LB -> LB on label tack;
            }
        }
"#;

const SYNTH_ALPHABET: &str = "label req; label serve; label defer; label done; label tick; \
     label fork; label tock; label split; label left; label right; label tack;";

/// Writes the plants with `formulas` (and `more` automata and blocks) and returns the path.
fn write_synth_plants(
    dir: &Path,
    name: &str,
    more_automata: &str,
    rest: &str,
) -> Result<PathBuf, Box<dyn Error>> {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "context plants {{\n    alphabet {{ {SYNTH_ALPHABET} }}\n    automata {{\n\
             {SYNTH_PLANTS}\n{more_automata}\n    }}\n{rest}\n}}\n"
        ),
    )?;
    Ok(path)
}

/// `context eval … --json` on `file`: the document.
fn eval_json(
    file: &Path,
    automaton: &str,
    formula: &str,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
    cmd.args([
        "--quiet",
        "context",
        "eval",
        "--automaton",
        automaton,
        "--formula",
        formula,
        "--json",
    ]);
    cmd.arg(file);
    Ok(serde_json::from_slice(&cmd.output()?.stdout)?)
}

/// mununu#1485 — the answer of `context eval` and of `context synth` does not depend on the
/// name of a state. The plant of the issue (`a` may go to the goal or to the bad state, `b` to
/// the goal only) with the goal named `G1`, the name the translation of `ltl G (F …)` gave
/// its own fixpoint variable, and `GF1` / `P2`, the names the game translation gives: the
/// recurrence does not hold on every path of the plant (`eval` said `holds` for `G1`), and a
/// controller exists that enables `b` alone (`synth` said `violated` for `G1` and `P2`). A
/// recurrence of the bad state is unrealizable under every name.
#[test]
fn x1485_context_eval_and_synth_do_not_depend_on_the_name_of_a_state() -> Result<(), Box<dyn Error>>
{
    let temp = tempdir()?;
    for goal in ["Win", "G1", "F2", "GF1", "P2"] {
        let file = temp.path().join(format!("{goal}.ctxdsl"));
        fs::write(
            &file,
            format!(
                "context named {{
                    alphabet {{ label a; label b; label u1; label x; }}
                    automata {{ automaton P {{
                        controllable {{ label a; label b; }}
                        states {{ state S0 initial; state {goal}; state Bad; }}
                        transitions {{
                            transition S0 -> {goal} on label a;
                            transition S0 -> Bad on label a;
                            transition S0 -> {goal} on label b;
                            transition {goal} -> S0 on label u1;
                            transition Bad -> Bad on label x;
                        }}
                    }} }}
                    mu_formulas {{
                        formula recur {{ over P; body = ltl G (F ({goal})); }}
                        formula recur_bad {{ over P; body = ltl G (F (Bad)); }}
                    }}
                }}"
            ),
        )?;
        let doc = eval_json(&file, "P", "recur")?;
        assert_eq!(doc["verdict"]["outcome"], "violated", "{goal}: {doc}");
        let (code, doc) = synth_json(&file, "P", "recur", &[])?;
        assert_eq!(code, 0, "{goal}: {doc}");
        assert_eq!(doc["verdict"]["outcome"], "holds", "{goal}: {doc}");
        assert_eq!(
            doc["diagnostics"]["controller_check"], "enforces",
            "{goal}: {doc}"
        );
        let (code, doc) = synth_json(&file, "P", "recur_bad", &[])?;
        assert_eq!(code, 2, "{goal}: {doc}");
        assert_eq!(doc["verdict"]["outcome"], "violated", "{goal}: {doc}");
    }
    Ok(())
}

/// The maintainer's ruling of 2026-12-31 — an objective with a plain diamond is solved as
/// written, and `context synth` says that it asks for a possible run and names the
/// controllable box: on stdout, and as the typed note `plain-diamond` of the JSON document and
/// of its verdict. The controllable-box form of the same goal has no such note.
#[test]
fn context_synth_says_that_a_plain_diamond_asks_for_a_possible_run() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let file = temp.path().join("plain_diamond.ctxdsl");
    fs::write(
        &file,
        r#"
context plain_diamond {
    alphabet { label go; label slip; label stay; }
    automata {
        automaton P {
            controllable { label go; }
            states { state Start initial; state Goal; state Trap; }
            transitions {
                transition Start -> Goal on label go;
                transition Start -> Trap on label slip;
                transition Goal -> Goal on label stay;
                transition Trap -> Trap on label stay;
            }
        }
    }
    mu_formulas {
        formula may_reach { over P; body = mu X. (Goal || <> X); }
        formula must_reach { over P; body = mu X. (Goal || ([(ctrl = controllable)] X && <> true)); }
    }
}
"#,
    )?;
    let noted = |doc: &serde_json::Value| -> (bool, bool) {
        let typed = doc["notes"]
            .as_array()
            .is_some_and(|n| n.iter().any(|note| note["kind"] == "plain-diamond"));
        let carried = doc["verdict"]["notes"].as_array().is_some_and(|n| {
            n.iter().any(|l| {
                l.as_str()
                    .is_some_and(|l| l.starts_with("plain-diamond: ") && l.contains("possible run"))
            })
        });
        (typed, carried)
    };
    let (code, doc) = synth_json(&file, "P", "may_reach", &[])?;
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["verdict"]["outcome"], "holds", "{doc}");
    assert_eq!(doc["verdict"]["strict_outcome"], "holds", "{doc}");
    assert_eq!(noted(&doc), (true, true), "{doc}");
    let (code, doc) = synth_json(&file, "P", "must_reach", &[])?;
    assert_eq!(code, 2, "{doc}");
    assert_eq!(doc["verdict"]["outcome"], "violated", "{doc}");
    assert_eq!(noted(&doc), (false, false), "{doc}");

    assert_cmd::cargo::cargo_bin_cmd!("mununu")
        .args(["--quiet", "context", "synth", "--automaton", "P"])
        .args(["--formula", "may_reach"])
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::str::contains("Realizable: yes"))
        .stdout(predicate::str::contains(
            "The objective has a plain diamond",
        ))
        .stdout(predicate::str::contains("[(ctrl = controllable)]"));
    Ok(())
}

/// The maintainer's ruling of 2026-12-31 — "stops the plant" means a state with no move at all.
/// In `M0` the one controllable label forks to `Good` and to `Bad`, and the environment's `ok`
/// leads to `Good`: a controller that withholds `go` and waits keeps the plant out of `Bad`
/// and reaches `Good` again and again, with and without `--may-disable-all` (it was `violated`
/// in both readings: the controller had to leave `go`). The report names `M0` as a state
/// where every controllable move is withheld. The controller written out, composed with the
/// plant, satisfies both objectives over every path. With the environment's move a loop on
/// `M0` (`Quiet`) the environment may stay silent for ever: the safety objective is still
/// kept, the recurrence is not. With no move of the environment (`Alone`) withholding `go` is
/// a full stop: only `--may-disable-all` allows it, and it reaches nothing.
#[test]
fn x1485_context_synth_lets_a_controller_wait_where_the_environment_has_a_move()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let plant = |name: &str, env: &str| {
        format!(
            "automaton {name} {{
                controllable {{ label go_{name}; }}
                states {{ state M0 initial; state Good; state Bad; }}
                transitions {{
                    transition M0 -> Good on label go_{name};
                    transition M0 -> Bad on label go_{name};
                    {env}
                    transition Good -> M0 on label again;
                    transition Bad -> Bad on label again;
                }}
            }}"
        )
    };
    let plants = format!(
        "{}\n{}\n{}",
        plant("Wait", "transition M0 -> Good on label ok;"),
        plant("Quiet", "transition M0 -> M0 on label ok;"),
        plant("Alone", "")
    );
    let alphabet =
        "alphabet { label go_Wait; label go_Quiet; label go_Alone; label ok; label again; }";
    let formulas: String = ["Wait", "Quiet", "Alone"]
        .iter()
        .map(|p| {
            format!(
                "formula safe_{p} {{ over {p}; body = ltl G (!Bad); }}
                 formula recur_{p} {{ over {p}; body = ltl G (F (Good)); }}\n"
            )
        })
        .collect();
    let file = temp.path().join("wait.ctxdsl");
    fs::write(
        &file,
        format!(
            "context waiting {{ {alphabet} automata {{ {plants} }} mu_formulas {{ {formulas} }} }}"
        ),
    )?;
    // (plant, objective, the outcome by default, the outcome under `--may-disable-all`)
    for (p, objective, default, stop) in [
        ("Wait", "safe", "holds", "holds"),
        ("Wait", "recur", "holds", "holds"),
        ("Quiet", "safe", "holds", "holds"),
        ("Quiet", "recur", "violated", "violated"),
        ("Alone", "safe", "violated", "holds"),
        ("Alone", "recur", "violated", "violated"),
    ] {
        let name = format!("{objective}_{p}");
        for (extra, expected) in [(&[][..], default), (&["--may-disable-all"][..], stop)] {
            let emitted = temp.path().join(format!("{name}.k.ctxdsl"));
            let mut args = extra.to_vec();
            args.extend(["--emit-dsl", emitted.to_str().unwrap()]);
            let (code, doc) = synth_json(&file, p, &name, &args)?;
            let at = format!("{name} {extra:?}: {doc}");
            assert_eq!(doc["verdict"]["outcome"], expected, "{at}");
            assert_eq!(code, if expected == "holds" { 0 } else { 2 }, "{at}");
            if expected != "holds" {
                continue;
            }
            assert_eq!(doc["verdict"]["strict_outcome"], "holds", "{at}");
            assert_eq!(doc["diagnostics"]["controller_check"], "enforces", "{at}");
            assert_eq!(
                doc["diagnostics"]["all_controllable_disabled"],
                serde_json::json!(["M0"]),
                "{at}"
            );
            // A stop is reported only where the closed loop has no move at all.
            let stops = &doc["diagnostics"]["closed_loop_deadlocks"];
            if p == "Alone" {
                assert_eq!(*stops, serde_json::json!(["M0"]), "{at}");
                continue;
            }
            assert!(stops.is_null(), "{at}");
            // The controller as written, composed with its plant: every path satisfies it.
            let k = emitted_controller_as_k(&fs::read_to_string(&emitted)?, true);
            let body = if objective == "safe" {
                "ltl G (!Bad)"
            } else {
                "ltl G (F (Good))"
            };
            let composed = temp.path().join(format!("{name}.loop.ctxdsl"));
            fs::write(
                &composed,
                format!(
                    "context waiting {{ {alphabet} automata {{ {plants}\n{k} }}
                     composition {{ asynchronous sys {{ members [{p}, K]; }} }}
                     mu_formulas {{ formula every_path {{ over sys; body = {body}; }} }} }}"
                ),
            )?;
            let doc = eval_json(&composed, "sys", "every_path")?;
            assert_eq!(doc["verdict"]["outcome"], "holds", "{at}: composed: {doc}");
        }
    }
    Ok(())
}

/// `context synth … --json` on `file`: the exit code and the document.
fn synth_json(
    file: &Path,
    automaton: &str,
    formula: &str,
    extra: &[&str],
) -> Result<(i32, serde_json::Value), Box<dyn Error>> {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
    cmd.args([
        "--quiet",
        "--strict",
        "context",
        "synth",
        "--automaton",
        automaton,
        "--formula",
        formula,
        "--json",
    ]);
    cmd.args(extra);
    cmd.arg(file);
    let output = cmd.output()?;
    let doc = serde_json::from_slice(&output.stdout)?;
    Ok((output.status.code().unwrap_or(-1), doc))
}

/// mununu#1469 — the reproducer. A controller enables labels; which transition of an enabled
/// label fires is the plant's choice. `fork` has a good and a bad target, so no controller
/// keeps the plant out of `FB` or brings it to `FG`: unrealizable, in every mode and with the
/// formula written by hand. Before, each was reported realizable and `enforces`. Under
/// `--may-disable-all` the safety objective is met by enabling nothing; reachability is not.
#[test]
fn x1469_context_synth_does_not_resolve_a_forking_label_in_the_controllers_favour()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let file = write_synth_plants(
        temp.path(),
        "plants.ctxdsl",
        "",
        "    mu_formulas {
        formula safe { over Fork; body = ltl G (!FB); }
        formula reach { over Fork; body = ltl F FG; }
        formula next { over Fork; body = ltl X FG; }
        formula safe_by_hand { over Fork; body = nu X. ((!FB) && [(ctrl = controllable)] X); }
        formula reach_by_hand { over Fork; body = mu X. (FG || ([(ctrl = controllable)] X && <> true)); }
    }",
    )?;
    for formula in ["safe", "reach", "next", "safe_by_hand", "reach_by_hand"] {
        for mode in [
            None,
            Some("projection"),
            Some("functional"),
            Some("permissive"),
            Some("signature-memory"),
            Some("product-game"),
            Some("parity-game"),
        ] {
            let extra: Vec<&str> = mode
                .map(|m| vec!["--controller-mode", m])
                .unwrap_or_default();
            let (code, doc) = synth_json(&file, "Fork", formula, &extra)?;
            let at = format!("{formula} / {mode:?}: {doc}");
            assert_eq!(doc["verdict"]["outcome"], "violated", "{at}");
            assert_eq!(doc["realizable"], false, "{at}");
            assert_eq!(doc["controller"]["state_count"], 0, "{at}");
            assert_eq!(code, 2, "{at}");
        }
    }
    let (code, doc) = synth_json(&file, "Fork", "safe", &["--may-disable-all"])?;
    assert_eq!(
        (code, &doc["verdict"]["outcome"]),
        (0, &"holds".into()),
        "{doc}"
    );
    assert_eq!(doc["diagnostics"]["controller_check"], "enforces", "{doc}");
    let (code, doc) = synth_json(&file, "Fork", "reach", &["--may-disable-all"])?;
    assert_eq!(
        (code, &doc["verdict"]["outcome"]),
        (2, &"violated".into()),
        "{doc}"
    );
    Ok(())
}

/// The automaton of a controller written by `--emit-dsl`, as an automaton `K` whose states
/// are renamed `K_<state>` (so a predicate of the objective names the plant's state only).
fn emitted_controller_as_k(emitted: &str, keep_withheld_labels: bool) -> String {
    let mut states = String::new();
    let mut transitions = String::new();
    let mut carried = String::new();
    let (mut in_automaton, mut in_alphabet) = (false, false);
    for raw in emitted.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.starts_with("automaton ") {
            in_automaton = true;
            continue;
        }
        if !in_automaton {
            continue;
        }
        // The automaton's own `alphabet { }` block: the labels the controller carries. The
        // ones it never enables are marked so by the emitter.
        if line.starts_with("alphabet {") {
            in_alphabet = true;
            continue;
        }
        if in_alphabet {
            if line == "}" {
                in_alphabet = false;
            } else if line.starts_with("label ")
                && (keep_withheld_labels || !raw.contains("never enabled"))
            {
                carried.push_str(line);
                carried.push(' ');
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("state ") {
            states.push_str(&format!("state K_{rest} "));
        } else if let Some(rest) = line.strip_prefix("transition ") {
            let (from, rest) = rest.split_once(" -> ").expect("a transition");
            let (to, labels) = rest.split_once(" on ").expect("a transition");
            transitions.push_str(&format!("transition K_{from} -> K_{to} on {labels}\n"));
        }
    }
    format!(
        "        automaton K {{\n alphabet {{ {carried} }}\n states {{ {states} }}\n \
         transitions {{\n{transitions} }}\n }}"
    )
}

/// The automaton of a controller written by `--emit-dsl`, VERBATIM: the text from
/// `automaton <name> {` to its closing brace, and the name.
fn emitted_controller_verbatim(emitted: &str) -> (String, String) {
    // The header comment also says "automaton": the block is the one inside `automata { }`.
    let automata = emitted.find("automata {").expect("an automata block");
    let start = automata
        + emitted[automata..]
            .find("automaton ")
            .expect("an automaton");
    let rest = &emitted[start..];
    let open = rest.find('{').expect("the automaton's block");
    let name = rest["automaton ".len()..open].trim().to_owned();
    let mut depth = 0usize;
    let mut end = rest.len();
    for (at, c) in rest.char_indices().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = at + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    (name, rest[..end].to_owned())
}

/// The maintainer's ruling of 2026-12-31 — the controller `context synth --emit-dsl` writes
/// is pasted beside its plant AS WRITTEN and composed with it. It lists the labels it takes
/// part in in its own `alphabet { }` block (those it never enables included, with no state
/// made up to hold them) and classifies none: the composition is built with no "controllable
/// in more than one automaton" error and no mununu#592 note, the objective holds over every
/// path of it, and a label the plant declares controllable is still controllable there.
#[test]
fn context_synth_writes_a_controller_that_composes_with_its_plant_as_written()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let file = write_synth_plants(
        temp.path(),
        "plants.ctxdsl",
        "",
        "    mu_formulas {\n        formula safe { over Gate; body = ltl G (!Lost); }\n    }",
    )?;
    let emitted = temp.path().join("safe.k.ctxdsl");
    let (code, doc) = synth_json(
        &file,
        "Gate",
        "safe",
        &["--emit-dsl", emitted.to_str().unwrap()],
    )?;
    assert_eq!(code, 0, "{doc}");
    let text = fs::read_to_string(&emitted)?;
    assert!(
        !text.contains("withheld_labels"),
        "no state is made up to hold a label: {text}"
    );
    assert!(
        text.contains("label defer; // never enabled by the controller"),
        "{text}"
    );
    // The written controller is itself a model that loads.
    let (name, automaton) = emitted_controller_verbatim(&text);
    let composed = write_synth_plants(
        temp.path(),
        "safe.loop.ctxdsl",
        &automaton,
        &format!(
            "    composition {{ asynchronous sys {{ members [Gate, {name}]; }} }}\n    \
             mu_formulas {{\n        \
             formula every_path {{ over sys; body = ltl G (!Lost); }}\n        \
             formula serve_is_the_controllers {{ over sys; \
             body = mu X. (<(labels = {{serve}}, ctrl = controllable)> true || <> X); }}\n        \
             formula defer_is_stopped {{ over sys; \
             body = nu X. ([(labels = {{defer}})] false && [] X); }}\n    }}"
        ),
    )?;
    for formula in ["every_path", "serve_is_the_controllers", "defer_is_stopped"] {
        let output = assert_cmd::cargo::cargo_bin_cmd!("mununu")
            .args([
                "context",
                "eval",
                "--automaton",
                "sys",
                "--formula",
                formula,
            ])
            .arg("--json")
            .arg(&composed)
            .output()?;
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !said.contains("mununu#592") && !said.contains("more than one automaton"),
            "{formula}: {said}"
        );
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(doc["verdict"]["outcome"], "holds", "{formula}: {said}");
    }
    // Synthesis over the composition still has `serve` to decide: the same objective is
    // realizable there, and withholding nothing more is needed.
    let (code, doc) = synth_json(&composed, "sys", "every_path", &[])?;
    assert_eq!(
        (code, &doc["verdict"]["outcome"]),
        (0, &"holds".into()),
        "{doc}"
    );
    Ok(())
}

/// mununu#1420 — the reproducer. `--controller-mode parity-game` writes a controller that is an
/// automaton over the plant's labels, checked on the plant composed with it like every other
/// mode's: the run is a strict `holds` (it was a strict `unknown` beside `not-checked`, and
/// the controller was a graph of game positions no composition reads), and the text
/// `--emit-dsl` writes, pasted beside the plant as written, satisfies the objective over every
/// path. Safety, recurrence and response, so both fixpoints and their nesting are covered.
#[test]
fn x1420_context_synth_checks_the_parity_game_controller_on_the_plant_composed_with_it()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let objectives = [
        ("safe", "ltl G (!Lost)"),
        ("recur", "ltl G (F Serve)"),
        ("respond", "ltl G (Idle -> F Serve)"),
    ];
    let formulas: String = objectives
        .iter()
        .map(|(name, body)| format!("        formula {name} {{ over Gate; body = {body}; }}\n"))
        .collect();
    let file = write_synth_plants(
        temp.path(),
        "plants.ctxdsl",
        "",
        &format!("    mu_formulas {{\n{formulas}    }}"),
    )?;
    for (formula, body) in objectives {
        let emitted = temp.path().join(format!("{formula}.k.ctxdsl"));
        let (code, doc) = synth_json(
            &file,
            "Gate",
            formula,
            &[
                "--controller-mode",
                "parity-game",
                "--emit-dsl",
                emitted.to_str().unwrap(),
            ],
        )?;
        let at = format!("{formula}: {doc}");
        assert_eq!(code, 0, "{at}");
        assert_eq!(doc["verdict"]["outcome"], "holds", "{at}");
        assert_eq!(doc["verdict"]["strict_outcome"], "holds", "{at}");
        assert_eq!(doc["diagnostics"]["controller_mode"], "parity-game", "{at}");
        assert_eq!(doc["diagnostics"]["controller_check"], "enforces", "{at}");
        let text = fs::read_to_string(&emitted)?;
        let (name, automaton) = emitted_controller_verbatim(&text);
        let composed = write_synth_plants(
            temp.path(),
            &format!("{formula}.loop.ctxdsl"),
            &automaton,
            &format!(
                "    composition {{ asynchronous sys {{ members [Gate, {name}]; }} }}\n    \
                 mu_formulas {{ formula every_path {{ over sys; body = {body}; }} }}"
            ),
        )?;
        let closed = eval_json(&composed, "sys", "every_path")?;
        assert_eq!(closed["verdict"]["outcome"], "holds", "{formula}: {closed}");
    }
    Ok(())
}

/// mununu#1470 — the reproducer. The controller `context synth` writes out, composed with its
/// plant as written, satisfies the objective over every path — which is what the check now
/// runs on. `X (X Serve)` used to get a controller cut at the first step (one state, no move)
/// that the check passed, because it read the objective on the controller alone; composed
/// with the plant it lets `defer` through. A controller that withholds a label in every state
/// (`G !Lost`: `defer`) keeps the label in the text, on a state no move reaches: without those
/// lines the composition leaves `defer` to the plant (the negative control).
#[test]
fn x1470_context_synth_writes_a_controller_that_keeps_the_objective_composed_with_its_plant()
-> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let formulas = [
        ("next_next", "ltl X (X Serve)"),
        ("next", "ltl X Choose"),
        ("safe", "ltl G (!Lost)"),
        ("respond", "ltl G (Choose -> F Serve)"),
    ];
    let declared: String = formulas
        .iter()
        .map(|(name, body)| format!("        formula {name} {{ over Gate; body = {body}; }}\n"))
        .collect();
    let file = write_synth_plants(
        temp.path(),
        "plants.ctxdsl",
        "",
        &format!("    mu_formulas {{\n{declared}    }}"),
    )?;
    let closed_loop = |name: &str, body: &str, keep: bool| -> Result<String, Box<dyn Error>> {
        let emitted = temp.path().join(format!("{name}.k.ctxdsl"));
        let (code, doc) = synth_json(
            &file,
            "Gate",
            name,
            &["--emit-dsl", emitted.to_str().unwrap()],
        )?;
        assert_eq!(code, 0, "{name}: {doc}");
        assert_eq!(doc["verdict"]["strict_outcome"], "holds", "{name}: {doc}");
        assert_eq!(doc["diagnostics"]["controller_check"], "enforces", "{name}");
        let k = emitted_controller_as_k(&fs::read_to_string(&emitted)?, keep);
        let composed = write_synth_plants(
            temp.path(),
            &format!("{name}.loop.ctxdsl"),
            &k,
            &format!(
                "    composition {{ asynchronous sys {{ members [Gate, K]; }} }}\n    \
                 mu_formulas {{ formula every_path {{ over sys; body = {body}; }} }}"
            ),
        )?;
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("mununu");
        cmd.args([
            "--quiet",
            "context",
            "eval",
            "--automaton",
            "sys",
            "--formula",
            "every_path",
            "--json",
        ]);
        cmd.arg(&composed);
        let doc: serde_json::Value = serde_json::from_slice(&cmd.output()?.stdout)?;
        Ok(doc["verdict"]["outcome"]
            .as_str()
            .unwrap_or("no outcome")
            .to_owned())
    };
    for (name, body) in formulas {
        assert_eq!(
            closed_loop(name, body, true)?,
            "holds",
            "`{body}`: the controller as written, composed with its plant"
        );
    }
    assert_eq!(
        closed_loop("safe", "ltl G (!Lost)", false)?,
        "violated",
        "without the labels the controller never enables, the composition leaves `defer` free"
    );
    Ok(())
}

/// mununu#1471 — the reproducer. On `Blind` the game is won state by state (after `split` each
/// target has a winning label) and no controller wins: it sees `split`, not the target taken.
/// The controller that is built fails its check on the plant composed with it, in every mode,
/// and is withheld: the outcome is `unknown`, `realizable` is not stated (it was `true`, with
/// `enforces`), no controller is written, and the note says what failed and, with no mode
/// named, which modes were tried. `parity-game` is checked like the others since mununu#1420.
#[test]
fn x1471_context_synth_withholds_a_controller_that_fails_its_check() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let file = write_synth_plants(
        temp.path(),
        "plants.ctxdsl",
        "",
        "    mu_formulas { formula safe { over Blind; body = ltl G (!LB); } }",
    )?;
    let emitted = temp.path().join("k.ctxdsl");
    for mode in [
        None,
        Some("projection"),
        Some("functional"),
        Some("permissive"),
        Some("signature-memory"),
        Some("product-game"),
        Some("parity-game"),
    ] {
        let mut extra = vec!["--emit-dsl", emitted.to_str().unwrap()];
        if let Some(mode) = mode {
            extra.extend(["--controller-mode", mode]);
        }
        let (code, doc) = synth_json(&file, "Blind", "safe", &extra)?;
        let at = format!("{mode:?}: {doc}");
        assert_eq!(code, 3, "{at}");
        assert_eq!(doc["verdict"]["outcome"], "unknown", "{at}");
        assert_eq!(doc["verdict"]["strict_outcome"], "unknown", "{at}");
        assert!(doc.get("realizable").is_none(), "{at}");
        assert!(doc["verdict"].get("realizable").is_none(), "{at}");
        assert_eq!(doc["controller_withheld"], true, "{at}");
        assert_eq!(doc["controller"]["state_count"], 0, "{at}");
        assert_eq!(doc["diagnostics"]["controller_check"], "violates", "{at}");
        assert!(
            !emitted.exists(),
            "{at}: a withheld controller is not written"
        );
        let note = &doc["notes"][0];
        assert_eq!(note["kind"], "controller-does-not-enforce", "{at}");
        let detail = note["detail"].as_str().unwrap_or_default();
        assert!(detail.starts_with("Not decided"), "{at}");
        let failed = &doc["diagnostics"]["controller_modes_failed"];
        match mode {
            None => {
                assert!(detail.contains("No mode builds"), "{at}");
                assert_eq!(
                    failed,
                    &serde_json::json!(["projection", "functional", "product-game", "permissive"]),
                    "{at}"
                );
            }
            Some(mode) => {
                assert!(detail.contains(&format!("mode `{mode}`")), "{at}");
                assert!(failed.is_null(), "{at}");
            }
        }
    }
    Ok(())
}

/// Runs `mununu` with stdout (`stderr: false`) or stderr a pipe that nothing reads any more.
fn run_with_a_closed_pipe(
    dir: &Path,
    args: &[&str],
    stderr: bool,
) -> Result<std::process::Output, Box<dyn Error>> {
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin!("mununu"));
    command.current_dir(dir).args(args);
    command.stdin(std::process::Stdio::null());
    if stderr {
        command.stdout(std::process::Stdio::piped()).stderr(writer);
    } else {
        command.stdout(writer).stderr(std::process::Stdio::piped());
    }
    Ok(command.spawn()?.wait_with_output()?)
}

/// mununu#1527 — a reader that closed the pipe (`| head`) ends the run with no panic message and
/// with a code no verdict has. What varies is who writes: a report, a verdict that `holds`, the
/// document that stands for an error, a whole text printed at once, and stderr.
#[test]
fn x1527_a_closed_output_ends_the_run_quietly_and_never_as_a_pass() -> Result<(), Box<dyn Error>> {
    let temp = tempdir()?;
    let (context, sidecar) = write_simple_context(temp.path())?;
    let (context, sidecar) = (context.to_str().unwrap(), sidecar.to_str().unwrap());
    let eval = [
        "--quiet",
        "context",
        "eval",
        context,
        "--sidecar",
        sidecar,
        "--formula",
        "reachability",
        "--automaton",
        "Simple",
    ];
    // With a reader the evaluation passes: 0 is the code a cut report must not have.
    let read = std::process::Command::new(assert_cmd::cargo::cargo_bin!("mununu"))
        .current_dir(temp.path())
        .args(eval)
        .output()?;
    assert_eq!(read.status.code(), Some(0), "{read:?}");

    for args in [
        &["--quiet", "context", "summarize", context][..],
        &eval[..],
        &[&eval[..], &["--print-structure"]].concat()[..],
        &[&eval[..], &["--print-ctxdsl"]].concat()[..],
        &["--quiet", "sv", "cdc-lint", "absent.sv", "--json"][..],
    ] {
        let out = run_with_a_closed_pipe(temp.path(), args, false)?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(141), "{args:?}: {stderr}");
        assert!(
            !stderr.contains("panicked") && !stderr.contains("failed printing"),
            "{args:?}: {stderr}"
        );
    }

    let out = run_with_a_closed_pipe(
        temp.path(),
        &["context", "summarize", "absent.ctxdsl"],
        true,
    )?;
    assert_eq!(out.status.code(), Some(141), "stderr closed: {out:?}");
    Ok(())
}

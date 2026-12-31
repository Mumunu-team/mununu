//! The maintainer's ruling of 2026-12-31 — a plain diamond `<>` in a hand-written objective is
//! solved and checked as written, and the result says what it asks: a run that is possible,
//! not every run the controller leaves.
//!
//! What varies: the shape of the step (a plain diamond, with and without labels; a plain box
//! under a negation, which is one; `<> true`; a controllable box; a controllable diamond; a
//! plain box; the `ltl` game forms) × the controller mode × whether the objective is realizable.
//! The note is present exactly for the shapes that ask for a possible run, in every mode and
//! for either answer, and the answer itself is the one the formula as written has on the
//! plant.

use mununu_core::context::{
    ControllerMode, ControllerSynthesisOptions, NOTE_PLAIN_DIAMOND, SynthesisSurface,
};
use mununu_core::context_dsl::{self, realize::realize};

/// `go` (controllable) reaches `Goal`, `slip` (the environment's) reaches `Trap`: some run
/// reaches the goal, and no controller brings every run there.
fn document(body: &str) -> String {
    format!(
        "context plain_diamond {{
            alphabet {{ label go; label slip; label stay; }}
            automata {{ automaton P {{
                controllable {{ label go; }}
                states {{ state Start initial; state Goal; state Trap; }}
                transitions {{
                    transition Start -> Goal on label go;
                    transition Start -> Trap on label slip;
                    transition Goal -> Goal on label stay;
                    transition Trap -> Trap on label stay;
                }}
            }} }}
            mu_formulas {{ formula objective {{ over P; body = {body}; }} }}
        }}"
    )
}

const C: &str = "[(ctrl = controllable)]";

/// `(body, the note is expected, the formula holds at the initial state as written)`.
fn shapes() -> Vec<(String, bool, bool)> {
    vec![
        // A possible run: the note.
        ("mu X. (Goal || <> X)".to_owned(), true, true),
        ("<> Goal".to_owned(), true, true),
        ("<(labels = {go})> Goal".to_owned(), true, true),
        ("!([] (!Goal))".to_owned(), true, true),
        ("nu X. ((!Trap) && <> X)".to_owned(), true, true),
        // A possible run that does not exist: the note, and unrealizable.
        ("<> (Goal && Trap)".to_owned(), true, false),
        ("mu X. ((Goal && Trap) || <> X)".to_owned(), true, false),
        // Not a possible-run question: no note.
        ("<> true".to_owned(), false, true),
        (format!("mu X. (Goal || ({C} X && <> true))"), false, false),
        (format!("nu X. ((!Trap) && {C} X)"), false, false),
        ("nu X. ((!Trap) && [] X)".to_owned(), false, false),
        ("<(ctrl = controllable)> Goal".to_owned(), false, true),
        ("ltl F Goal".to_owned(), false, false),
        ("ltl G (F Goal)".to_owned(), false, false),
        ("ltl G (!Trap)".to_owned(), false, false),
        ("ltl X Goal".to_owned(), false, false),
        ("ltl (!Trap) U Goal".to_owned(), false, false),
        ("ltl G (Start -> F Goal)".to_owned(), false, false),
    ]
}

#[test]
fn a_plain_diamond_is_solved_as_written_and_the_result_says_it_asks_for_a_possible_run() {
    let modes = [
        None,
        Some(ControllerMode::Projection),
        Some(ControllerMode::Functional),
        Some(ControllerMode::Permissive),
        Some(ControllerMode::SignatureMemory),
        Some(ControllerMode::ProductGame),
        Some(ControllerMode::ParityGame),
    ];
    for (body, noted, holds_as_written) in shapes() {
        let src = document(&body);
        let doc = context_dsl::parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let r = realize(&doc, &[]).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let env = r.environment_for("P");
        let rf = &r.formulas["objective"];
        let objective = rf.objective_for_synthesis();
        let formula = objective.formula().expect("an objective synthesis reads");
        // The formula as written, on the plant.
        let sat = r
            .context
            .evaluate_mu("P", formula, &env, None)
            .unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let plant = r.context.clts("P").expect("the plant");
        let at_initial = plant
            .initial_states()
            .iter()
            .all(|s| sat.get(s.index()).is_some_and(|bit| *bit));
        assert_eq!(at_initial, holds_as_written, "{body}: as written");
        for mode in modes {
            let at = format!(
                "{body} / {}",
                mode.map_or("(default)", ControllerMode::name)
            );
            let synthesis = r
                .context
                .synthesise_controller_with_options(
                    "P",
                    rf.objective_for_synthesis(),
                    &env,
                    ControllerSynthesisOptions {
                        mode,
                        surface: SynthesisSurface::Cli,
                        ..Default::default()
                    },
                )
                .unwrap_or_else(|e| panic!("{at}: {e}"));
            let notes: Vec<_> = synthesis
                .diagnostics
                .notes
                .iter()
                .filter(|n| n.kind == NOTE_PLAIN_DIAMOND)
                .collect();
            assert_eq!(notes.len(), usize::from(noted), "{at}: {notes:?}");
            // The answer is the formula's as written: never `violated` where it holds on the
            // plant, never `holds` where it does not. One cell is left out: `parity-game`
            // reads a controllable diamond as the controllable box and answers `violated`
            // where the fixpoint holds (mununu#1490, open; measured the same on the parent).
            if mode == Some(ControllerMode::ParityGame) && body.starts_with("<(ctrl") {
                assert_eq!(synthesis.outcome(), "violated", "{at}: mununu#1490 moved");
                continue;
            }
            match synthesis.outcome() {
                "holds" => assert!(holds_as_written, "{at}"),
                "violated" => assert!(!holds_as_written, "{at}"),
                other => assert_eq!(other, "unknown", "{at}"),
            }
            for note in notes {
                assert_eq!(note.level, "scope-caveat", "{at}");
                assert!(
                    note.summary.contains("possible run"),
                    "{at}: {}",
                    note.summary
                );
                assert!(
                    note.detail.contains("[(ctrl = controllable)]"),
                    "{at}: the note names the controllable box: {}",
                    note.detail
                );
                assert!(
                    synthesis.diagnostics.messages.contains(&note.detail),
                    "{at}: the note's text is also a message"
                );
            }
        }
    }
}

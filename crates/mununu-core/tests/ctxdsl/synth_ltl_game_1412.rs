//! mununu#1412 — under controller synthesis an `ltl` body is a game objective, and a formula
//! that restricts no controllable move says so when it comes out unrealizable.
//!
//! What varies: the LTL shape × the controller mode × single automaton / composition × a plant
//! with and without controllable labels. `context eval` is the control: it reads the same `ltl`
//! body over every path, as before.

use mununu_core::context::{ControllerMode, ControllerSynthesisOptions, DiagnosticsOptions};
use mununu_core::context_dsl::{self, RealizedContext, realize::realize};
use mununu_core::ltl;

const MODES: [ControllerMode; 6] = [
    ControllerMode::Projection,
    ControllerMode::Functional,
    ControllerMode::Permissive,
    ControllerMode::SignatureMemory,
    ControllerMode::ProductGame,
    ControllerMode::ParityGame,
];

/// An interlock: `fire` may be taken only with the key on, and the environment may turn the key
/// off while firing. A controller keeps the interlock by withholding `fire`.
fn modes(controllable: &str) -> String {
    format!(
        r#"
context weapon_modes {{
    alphabet {{
        label key_on; label key_off; label arm; label disarm;
        label fire; label cease; label fault; label unused;
    }}
    automata {{
        automaton Modes {{
            {controllable}
            variables {{ var key : i64 = 0; }}
            states {{ state Standby initial; state Armed; state Firing; state Safe; }}
            transitions {{
                transition Standby -> Standby on label key_on effects {{ key = 1; }};
                transition Standby -> Standby on label key_off effects {{ key = 0; }};
                transition Standby -> Armed on label arm guard key == 1;
                transition Armed -> Standby on label disarm;
                transition Armed -> Standby on label key_off effects {{ key = 0; }};
                transition Armed -> Firing on label fire guard key == 1;
                transition Firing -> Armed on label cease;
                transition Firing -> Firing on label key_off effects {{ key = 0; }};
                transition Armed -> Safe on label fault;
                transition Firing -> Safe on label fault;
            }}
        }}
    }}
    mu_formulas {{
        formula box_plain {{ over Modes; body = nu X. (!(Firing && key == 0) && [] X); }}
        formula box_game {{ over Modes; body = nu X. (!(Firing && key == 0) && [(ctrl = controllable)] X); }}
        formula ltl_safety {{ over Modes; body = ltl G (!(Firing && key == 0)); }}
        formula ltl_weak_until {{ over Modes; body = ltl (!Firing) W Safe; }}
        formula game_weak_until {{ over Modes; body = nu W. ((Safe || (!Firing)) && (Safe || ([(ctrl = controllable)] W))); }}
        formula ltl_next {{ over Modes; body = ltl X (!Firing); }}
        formula game_next {{ over Modes; body = [(ctrl = controllable)] (!Firing); }}
        formula ltl_response {{ over Modes; body = ltl G (Armed -> F Standby); }}
        formula eltl_safety {{ over Modes; body = eltl G (!(Firing && key == 0)); }}
    }}
}}
"#
    )
}

const CONTROLLABLE: &str = "controllable { label arm; label disarm; label fire; label cease; }";
/// Nothing a controller could withhold: the one controllable label labels no transition. (With
/// no `controllable` block, or an empty one, the labels of an automaton are controllable by the
/// older inference.)
const NOTHING_CONTROLLABLE: &str = "controllable { label unused; }";

/// The five modes that read the winning region off the fixpoint evaluator. `ParityGame` solves
/// its own game and, on a plant whose states mix controllable and uncontrollable moves, answers
/// some hand-written controllable-box formulas differently (`nu X. ((!Firing) &&
/// [(ctrl = controllable)] X)` is unrealizable there and realizable in the other five): not
/// this change's subject, so that mode is held only to agreeing with the hand-written form.
fn reads_the_evaluator(mode: ControllerMode) -> bool {
    !matches!(mode, ControllerMode::ParityGame)
}

/// A door the controller may open or leave closed; once opening, the environment finishes.
const DOOR: &str = r#"
context door {
    alphabet { label open; label wait; label done; label jam; label reset; }
    automata {
        automaton Door {
            controllable { label open; label wait; label reset; }
            states { state Closed initial; state Opening; state Open; state Jammed; }
            transitions {
                transition Closed -> Opening on label open;
                transition Closed -> Closed on label wait;
                transition Opening -> Open on label done;
                transition Open -> Open on label wait;
                transition Jammed -> Closed on label reset;
            }
        }
    }
    mu_formulas {
        formula ltl_reach { over Door; body = ltl F Open; }
        formula game_reach { over Door; body = mu X. (Open || (([(ctrl = controllable)] X) && (<> true))); }
        formula ltl_until { over Door; body = ltl (!Jammed) U Open; }
    }
}
"#;

/// A state whose only controllable move is bad while the environment's moves are good.
const MIXED: &str = r#"
context mixed {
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
        formula ltl_safety { over M; body = ltl G (!Bad); }
        formula box_game { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
    }
}
"#;

/// Two members share `charge`: controllable in `Orch`, carried by `Pay` too, so in the
/// composition it is uncontrollable (mununu#592).
const SHARED: &str = r#"
context shared {
    alphabet { label start; label charge; label stop; }
    automata {
        automaton Orch {
            controllable { label start; label charge; label stop; }
            states { state Idle initial; state Busy; state Done; }
            transitions {
                transition Idle -> Busy on label start;
                transition Busy -> Done on label charge;
                transition Busy -> Idle on label stop;
            }
        }
        automaton Pay {
            states { state Zero initial; state Once; state Twice; }
            transitions {
                transition Zero -> Once on label charge;
                transition Once -> Twice on label charge;
            }
        }
    }
    composition { asynchronous sys { members [Orch, Pay]; } }
    mu_formulas {
        formula ltl_safety { over sys; body = ltl G (!Twice); }
        formula box_game { over sys; body = nu X. ((!Twice) && [(ctrl = controllable)] X); }
    }
}
"#;

fn realized(src: &str) -> RealizedContext {
    let doc = context_dsl::parse(src).expect("the context parses");
    realize(&doc, &[]).expect("the context realises")
}

/// `(the game is won, controller states, messages)` of synthesising `formula` over
/// `automaton`. The game is won when a controller is returned, and also when one was built,
/// failed its check and is withheld (mununu#1471: `projection` on a reachability objective):
/// this file is about which game an `ltl` body is read as, and
/// `tests/ctxdsl/synth_controller_enforces_1433.rs` records which cells withhold.
fn synth(
    r: &RealizedContext,
    automaton: &str,
    formula: &str,
    mode: ControllerMode,
    counterexample: bool,
) -> (bool, usize, Vec<String>) {
    let rf = r.formulas.get(formula).expect("the formula is declared");
    let env = r.environment_for(automaton);
    let diag = DiagnosticsOptions {
        counterexample,
        deadlock_traces: false,
        max_counter_traces: Some(1),
        proof_obligations: false,
    };
    let s = r
        .context
        .synthesise_controller_with_options(
            automaton,
            rf.objective_for_synthesis(),
            &env,
            ControllerSynthesisOptions {
                diagnostics: Some(&diag),
                mode: Some(mode),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{formula} in {mode:?}: {e}"));
    (
        s.realizable || s.withheld,
        s.controller.state_count(),
        s.diagnostics.messages,
    )
}

fn has_note(messages: &[String]) -> bool {
    messages
        .iter()
        .any(|m| m.contains("restricts no controllable move"))
}

/// The reproducer: `ltl G p` where withholding one controllable label keeps `p`. Before the
/// fix the body reached synthesis as the every-path formula and every mode answered
/// "unrealizable"; now it is the safety game and agrees with the hand-written controllable box.
#[test]
fn x1412_an_ltl_safety_objective_is_a_game_under_synthesis() {
    let r = realized(&modes(CONTROLLABLE));
    for mode in MODES {
        let (ltl_ok, ltl_states, ltl_msgs) = synth(&r, "Modes", "ltl_safety", mode, false);
        let (game_ok, game_states, _) = synth(&r, "Modes", "box_game", mode, false);
        assert!(
            game_ok,
            "{mode:?}: the hand-written game form is realizable"
        );
        assert!(
            ltl_ok,
            "{mode:?}: `ltl G p` is realizable by withholding `fire`"
        );
        assert_eq!(ltl_states, game_states, "{mode:?}: the same controller");
        assert!(!has_note(&ltl_msgs), "{mode:?}");
    }
}

/// `context eval` is untouched: the realised formula is still the every-path translation, and
/// on this plant (where `fire` then `key_off` is a path) it is violated at the initial state.
#[test]
fn x1412_model_checking_an_ltl_body_still_reads_every_path() {
    let r = realized(&modes(CONTROLLABLE));
    let rf = r.formulas.get("ltl_safety").unwrap();
    let path = ltl::translate(&ltl::parse("G (!(Firing && key == 0))").unwrap()).unwrap();
    assert_eq!(rf.formula, path, "the formula `context eval` checks");
    assert_ne!(
        rf.objective_for_synthesis().formula(),
        Some(&rf.formula),
        "synthesis solves another formula"
    );
    let env = r.environment_for("Modes");
    let sat = r
        .context
        .evaluate_mu("Modes", &rf.formula, &env, None)
        .unwrap();
    let clts = r.context.clts("Modes").unwrap();
    assert!(
        clts.initial_states().iter().any(|s| !sat[s.index()]),
        "violated over every path, as before"
    );
}

/// The other shapes of the game fragment, each against what is known of the plant.
#[test]
fn x1412_the_game_fragment_shape_by_shape() {
    let r = realized(&modes(CONTROLLABLE));
    let door = realized(DOOR);
    for mode in MODES {
        // `(!Firing) W Safe`: withhold `fire` for ever. `X !Firing`: one step from Standby.
        for (ltl_body, hand) in [
            ("ltl_weak_until", "game_weak_until"),
            ("ltl_next", "game_next"),
        ] {
            let (a, a_states, _) = synth(&r, "Modes", ltl_body, mode, false);
            let (b, b_states, _) = synth(&r, "Modes", hand, mode, false);
            assert_eq!((a, a_states), (b, b_states), "{mode:?} {ltl_body}");
            if reads_the_evaluator(mode) {
                assert!(a, "{mode:?} {ltl_body}");
            }
        }
        // Reachability: the controller takes `open`, the environment can only finish. Over
        // every path `F Open` is false (the `wait` loop), so this was "unrealizable".
        let (reach, reach_states, _) = synth(&door, "Door", "ltl_reach", mode, false);
        let (hand, hand_states, _) = synth(&door, "Door", "game_reach", mode, false);
        assert!(hand, "{mode:?}: the hand-written reachability game");
        assert!(reach, "{mode:?}: `ltl F Open`");
        assert_eq!(reach_states, hand_states, "{mode:?}");
        assert!(
            synth(&door, "Door", "ltl_until", mode, false).0,
            "{mode:?} U"
        );
    }
}

/// A mu-calculus or `eltl` body is synthesised as written. An `ltl` body is never solved as its
/// every-path formula: it has a game reading (response gained one in mununu#1427) or synthesis
/// gives no answer (`tests/ctxdsl/synth_ltl_liveness_1427.rs` enumerates the shapes).
#[test]
fn x1412_a_body_that_is_not_ltl_is_synthesised_as_written() {
    let r = realized(&modes(CONTROLLABLE));
    for name in ["eltl_safety", "box_plain", "box_game"] {
        let rf = r.formulas.get(name).unwrap();
        assert_eq!(
            rf.objective_for_synthesis().formula(),
            Some(&rf.formula),
            "{name}"
        );
    }
    let response = r.formulas.get("ltl_response").unwrap();
    assert!(response.synthesis_objective.is_some());
    assert_ne!(
        response.objective_for_synthesis().formula(),
        Some(&response.formula)
    );
}

/// Part 2: a mu-calculus body with no controllability guard, on a plant with controllable
/// labels, unrealizable — the result names the controllable box, and a trace shown with it is
/// called a path of the plant. The controllable-box formula gets neither note; nor does the
/// plain box on a plant with nothing to withhold.
#[test]
fn x1412_an_unrealizable_formula_that_restricts_no_controllable_move_says_so() {
    let r = realized(&modes(CONTROLLABLE));
    let free = realized(&modes(NOTHING_CONTROLLABLE));
    for mode in MODES {
        let (ok, states, msgs) = synth(&r, "Modes", "box_plain", mode, true);
        assert!(!ok, "{mode:?}: the plant as written violates it");
        assert_eq!(states, 0);
        assert!(has_note(&msgs), "{mode:?}: {msgs:?}");
        assert!(
            msgs.iter().any(|m| m.contains("[(ctrl = controllable)] X")),
            "{mode:?}: the note names the syntax"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("not a strategy of the environment")),
            "{mode:?}: the trace is relabelled"
        );
        // Without the counterexample request there is no trace to relabel.
        let (_, _, quiet) = synth(&r, "Modes", "box_plain", mode, false);
        assert!(has_note(&quiet));
        assert!(!quiet.iter().any(|m| m.contains("not a strategy")));
        // Negative controls.
        let (ok, _, msgs) = synth(&r, "Modes", "box_game", mode, true);
        assert!(ok && !has_note(&msgs), "{mode:?}: {msgs:?}");
        let (ok, _, msgs) = synth(&free, "Modes", "box_plain", mode, true);
        assert!(!ok && !has_note(&msgs), "{mode:?}: nothing to withhold");
    }
}

/// A plant with no controllable label: the game reading and the path reading are the same
/// question, so no answer moves.
#[test]
fn x1412_without_controllable_labels_the_game_reading_changes_nothing() {
    let free = realized(&modes(NOTHING_CONTROLLABLE));
    let env = free.environment_for("Modes");
    for name in ["ltl_safety", "ltl_weak_until", "ltl_next"] {
        let rf = free.formulas.get(name).unwrap();
        assert!(rf.synthesis_objective.is_some(), "{name}");
        let path = free
            .context
            .evaluate_mu("Modes", &rf.formula, &env, None)
            .unwrap();
        let game = free
            .context
            .evaluate_mu(
                "Modes",
                rf.objective_for_synthesis().formula().expect("a game"),
                &env,
                None,
            )
            .unwrap();
        assert_eq!(path, game, "{name}: the same states");
    }
}

/// Monotone on the game fragment: wherever the every-path formula holds, the game reading holds
/// (a controller that withholds nothing wins), so no "realizable" becomes "unrealizable".
#[test]
fn x1412_a_state_that_satisfied_the_path_reading_satisfies_the_game_reading() {
    for (src, automaton) in [
        (modes(CONTROLLABLE), "Modes"),
        (DOOR.to_owned(), "Door"),
        (MIXED.to_owned(), "M"),
        (SHARED.to_owned(), "sys"),
    ] {
        let r = realized(&src);
        let env = r.environment_for(automaton);
        for rf in r.formulas.values() {
            let Some(game) = &rf.synthesis_objective else {
                continue;
            };
            let path = r
                .context
                .evaluate_mu(automaton, &rf.formula, &env, None)
                .unwrap();
            let game = r.context.evaluate_mu(automaton, game, &env, None).unwrap();
            for (i, p) in path.iter().enumerate() {
                assert!(!*p || game[i], "{automaton}/{}: state {i}", rf.name);
            }
        }
    }
}

/// Composition: a label controllable in one member and carried by another is uncontrollable in
/// the product (mununu#592). The `ltl` body agrees with the hand-written game form there too.
#[test]
fn x1412_over_a_composition_the_ltl_objective_agrees_with_the_controllable_box() {
    let r = realized(SHARED);
    for mode in MODES {
        let (a, a_states, _) = synth(&r, "sys", "ltl_safety", mode, false);
        let (b, b_states, _) = synth(&r, "sys", "box_game", mode, false);
        assert_eq!((a, a_states), (b, b_states), "{mode:?}");
    }
}

/// Recorded, not endorsed: a state whose every CONTROLLABLE move is bad while the environment's
/// are good. The controllable box asks for a good controllable move wherever one exists, so it
/// answers "unrealizable"; a supervisor in the Ramadge–Wonham sense would disable `bad`. The
/// `ltl` body inherits the box's answer, whatever it is: this test pins that the two agree, and
/// prints the answer so the open case in `docs/defect-classes.md` stays measured.
#[test]
fn x1412_where_every_controllable_move_is_bad_the_ltl_objective_follows_the_box() {
    let r = realized(MIXED);
    for mode in MODES {
        let (a, _, _) = synth(&r, "M", "ltl_safety", mode, false);
        let (b, _, _) = synth(&r, "M", "box_game", mode, false);
        println!("mixed state, {mode:?}: ltl realizable = {a}, controllable box realizable = {b}");
        assert_eq!(a, b, "{mode:?}");
    }
}

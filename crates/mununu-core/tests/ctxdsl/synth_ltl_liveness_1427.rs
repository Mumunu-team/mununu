//! mununu#1427 — under controller synthesis `ltl G F b` (recurrence) and `ltl G (a -> F b)`
//! (response) are games, and an `ltl` shape with no game reading is "not decided", never
//! "unrealizable" from its every-path formula.
//!
//! What varies: the `ltl` shape (every `LtlFormula` variant is enumerated at the translator,
//! `ltl::universal::tests::x1427_every_ltl_shape_is_a_game_or_is_not_read`) × the controller
//! mode × with and without `may_disable_all` × a plant with and without controllable labels.

use mununu_core::context::{
    ControllerMode, ControllerSynthesis, ControllerSynthesisOptions, SynthesisSurface,
};
use mununu_core::context_dsl::{self, RealizedContext, realize::realize};
use mununu_core::mu_calculus::EvaluationOptions;

/// The four-state mode automaton of the issue. `arm`, `disarm`, `fire`, `cease` are the
/// controller's; `key_on`, `key_off`, `fault` are the environment's; `Safe` is a deadlock.
///
/// `h_*` are the hand-written fixpoints of the game reading. `i_*` are the two fixpoints
/// quoted in the issue, kept verbatim as a measurement: they have no `<> true` (a deadlock
/// counts as progress) and the response one has a bare goal.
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
        formula l_g {{ over Modes; body = ltl G Standby; }}
        formula h_g {{ over Modes; body = nu X. (Standby && [(ctrl = controllable)] X); }}
        formula l_gf {{ over Modes; body = ltl G F Standby; }}
        formula h_gf {{ over Modes; body = nu Y. (mu X. ((Standby && [(ctrl = controllable)] Y) || (([(ctrl = controllable)] X) && (<> true)))); }}
        formula l_resp {{ over Modes; body = ltl G (Armed -> F Standby); }}
        formula h_resp {{ over Modes; body = nu Y. ((!Armed || (mu X. ((Standby && [(ctrl = controllable)] Y) || (([(ctrl = controllable)] X) && (<> true))))) && [(ctrl = controllable)] Y); }}
        formula i_gf {{ over Modes; body = nu Y. (mu X. ((Standby && [(ctrl = controllable)] Y) || [(ctrl = controllable)] X)); }}
        formula i_resp {{ over Modes; body = nu Y. ((!Armed || (mu X. (Standby || [(ctrl = controllable)] X))) && [(ctrl = controllable)] Y); }}
        formula l_gf_firing {{ over Modes; body = ltl G F Firing; }}
        formula l_next_resp {{ over Modes; body = ltl G (Armed -> X Standby); }}
        formula l_two {{ over Modes; body = ltl (G (!Firing)) && (F Armed); }}
        formula l_true {{ over Modes; body = ltl (G (Standby || Armed || Firing || Safe)) && (G (!(Standby && Safe))); }}
    }}
}}
"#
    )
}

const CONTROLLABLE: &str = "controllable { label arm; label disarm; label fire; label cease; }";
/// Nothing a controller could withhold: the one controllable label labels no transition.
const NOTHING_CONTROLLABLE: &str = "controllable { label unused; }";

/// A plant on which the response fixpoint with a BARE goal is wrong. From `S` (a request) the
/// controller picks `T`, which answers it and is then driven to `Z` (a request nothing
/// answers), or `U`, which stays safe for ever and never answers. No strategy wins; the two
/// conjuncts of the bare form are each satisfiable, by two different moves.
const TRAP: &str = r#"
context trap {
    alphabet { label to_t; label to_u; label step; }
    automata {
        automaton M {
            controllable { label to_t; label to_u; }
            states { state S initial; state T; state U; state Z; }
            transitions {
                transition S -> T on label to_t;
                transition S -> U on label to_u;
                transition T -> Z on label step;
                transition Z -> Z on label step;
                transition U -> U on label step;
            }
        }
    }
    mu_formulas {
        formula l_resp { over M; body = ltl G ((S || Z) -> F T); }
        formula bare { over M; body = nu Y. ((!(S || Z) || (mu X. (T || (([(ctrl = controllable)] X) && (<> true))))) && [(ctrl = controllable)] Y); }
        formula l_resp_ok { over M; body = ltl G (Z -> F T); }
    }
}
"#;

const EVALUATOR_MODES: [ControllerMode; 5] = [
    ControllerMode::Projection,
    ControllerMode::Functional,
    ControllerMode::Permissive,
    ControllerMode::SignatureMemory,
    ControllerMode::ProductGame,
];

fn realized(src: &str) -> RealizedContext {
    let doc = context_dsl::parse(src).expect("the context parses");
    realize(&doc, &[]).expect("the context realises")
}

fn synth_on(
    r: &RealizedContext,
    automaton: &str,
    formula: &str,
    mode: ControllerMode,
    may_disable_all: bool,
    surface: SynthesisSurface,
) -> ControllerSynthesis {
    let rf = r.formulas.get(formula).expect("the formula is declared");
    let env = r.environment_for(automaton);
    r.context
        .synthesise_controller_with_options(
            automaton,
            rf.objective_for_synthesis(),
            &env,
            ControllerSynthesisOptions {
                mode: Some(mode),
                may_disable_all,
                surface,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| {
            panic!("{formula} in {mode:?} (may_disable_all {may_disable_all}): {e}")
        })
}

fn synth(
    r: &RealizedContext,
    formula: &str,
    mode: ControllerMode,
    may_disable_all: bool,
) -> ControllerSynthesis {
    synth_on(
        r,
        "Modes",
        formula,
        mode,
        may_disable_all,
        SynthesisSurface::Model,
    )
}

/// The reproducer. Under `may_disable_all` the controller never arms: `G Standby` is
/// realizable, and so are `G F Standby` and `G (Armed -> F Standby)`, which it implies. Before
/// the fix the last two were solved as their every-path formulas and came back unrealizable.
#[test]
fn x1427_the_mode_automaton_recurrence_and_response_are_realizable_when_the_controller_may_idle() {
    let r = realized(&modes(CONTROLLABLE));
    for mode in [ControllerMode::Projection, ControllerMode::Functional] {
        for formula in ["l_g", "l_gf", "l_resp"] {
            let s = synth(&r, formula, mode, true);
            assert_eq!(s.not_decided, None, "{mode:?} {formula}");
            assert!(s.realizable, "{mode:?} {formula}");
            assert_eq!(s.outcome(), "holds", "{mode:?} {formula}");
        }
    }
}

/// Each `ltl` form against its hand-written fixpoint, in `projection` and `functional`, with
/// and without the opt-in: the same answer and the same controller.
///
/// The expected answer is "realizable" for all three in both readings (the ruling of
/// 2026-12-31): in `Standby` the environment has `key_on` and `key_off`, so the controller
/// withholds `arm`, its only controllable move there, and the plant stays in `Standby`. (Under
/// the rule of 2026-12-29 the controller had to leave `arm`, and all three were lost by
/// default.)
#[test]
fn x1427_the_mode_automaton_each_ltl_form_agrees_with_its_hand_written_fixpoint() {
    let r = realized(&modes(CONTROLLABLE));
    for mode in [ControllerMode::Projection, ControllerMode::Functional] {
        for may_disable_all in [false, true] {
            for (ltl, hand) in [("l_g", "h_g"), ("l_gf", "h_gf"), ("l_resp", "h_resp")] {
                let a = synth(&r, ltl, mode, may_disable_all);
                let b = synth(&r, hand, mode, may_disable_all);
                let at = format!("{mode:?}, may_disable_all {may_disable_all}, {ltl} / {hand}");
                assert_eq!(
                    (a.realizable, a.controller.state_count()),
                    (b.realizable, b.controller.state_count()),
                    "{at}"
                );
                assert!(a.realizable, "{at}");
            }
        }
    }
    // The other evaluator modes agree with the hand-written form too, where they take the
    // opt-in at all (`product-game` refuses it for a formula with a least fixpoint).
    for mode in EVALUATOR_MODES {
        for (ltl, hand) in [("l_g", "h_g"), ("l_gf", "h_gf"), ("l_resp", "h_resp")] {
            let a = synth(&r, ltl, mode, false);
            let b = synth(&r, hand, mode, false);
            assert_eq!(
                (a.realizable, a.controller.state_count()),
                (b.realizable, b.controller.state_count()),
                "{mode:?} {ltl} / {hand}"
            );
            assert!(a.realizable, "{mode:?} {ltl}");
        }
    }
    // A recurrence no reading wins: `Firing` infinitely often is lost to `fault`.
    for may_disable_all in [false, true] {
        let s = synth(
            &r,
            "l_gf_firing",
            ControllerMode::Projection,
            may_disable_all,
        );
        assert_eq!(s.outcome(), "violated", "may_disable_all {may_disable_all}");
    }
}

/// A plant on which both liveness games are won under the default reading: the controller's
/// only move leads to `Bad`, and the environment's `back` returns to `Ok`. `Stuck` has no
/// `back` and no move of the environment in `Ok`: the controller's one move there is bad, and
/// withholding it is a full stop.
const LOOP: &str = r#"
context looped {
    alphabet { label tick; label bad; label back; label tock; label worse; }
    automata {
        automaton M {
            controllable { label bad; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Ok on label tick;
                transition Ok -> Bad on label bad;
                transition Bad -> Ok on label back;
            }
        }
        automaton Stuck {
            controllable { label worse; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label worse;
                transition Bad -> Bad on label tock;
            }
        }
    }
    mu_formulas {
        formula l_gf { over M; body = ltl G F Ok; }
        formula h_gf { over M; body = nu Y. (mu X. ((Ok && [(ctrl = controllable)] Y) || (([(ctrl = controllable)] X) && (<> true)))); }
        formula l_resp { over M; body = ltl G (Bad -> F Ok); }
        formula h_resp { over M; body = nu Y. ((!Bad || (mu X. ((Ok && [(ctrl = controllable)] Y) || (([(ctrl = controllable)] X) && (<> true))))) && [(ctrl = controllable)] Y); }
        formula s_gf { over Stuck; body = ltl G F Ok; }
        formula s_resp { over Stuck; body = ltl G (Bad -> F Ok); }
    }
}
"#;

/// Realizable by default: each `ltl` form against its hand-written fixpoint in the five modes
/// that read the evaluator (answer and controller size), and in `parity-game`, which is held
/// to agreeing with the hand-written form only (mununu#1420). On `Stuck` both are lost by
/// default (the controller must take `worse`: withholding it would stop the plant) and won
/// when it may stop in `Ok`.
#[test]
fn x1427_a_plant_that_returns_wins_both_liveness_games_in_every_mode() {
    let r = realized(LOOP);
    let run = |automaton: &str, formula: &str, mode, idle| {
        let s = synth_on(&r, automaton, formula, mode, idle, SynthesisSurface::Model);
        (s.realizable, s.controller.state_count())
    };
    for mode in EVALUATOR_MODES {
        for (ltl, hand) in [("l_gf", "h_gf"), ("l_resp", "h_resp")] {
            let a = run("M", ltl, mode, false);
            assert_eq!(a, run("M", hand, mode, false), "{mode:?} {ltl} / {hand}");
            assert!(a.0, "{mode:?} {ltl}");
        }
        for lost in ["s_gf", "s_resp"] {
            assert!(!run("Stuck", lost, mode, false).0, "{mode:?} {lost}");
            if mode != ControllerMode::ProductGame {
                assert!(run("Stuck", lost, mode, true).0, "{mode:?} {lost}, idle");
            }
        }
    }
    for (ltl, hand) in [("l_gf", "h_gf"), ("l_resp", "h_resp")] {
        assert_eq!(
            run("M", ltl, ControllerMode::ParityGame, false),
            run("M", hand, ControllerMode::ParityGame, false),
            "parity-game {ltl} / {hand}"
        );
    }
}

/// A measurement, kept as a test: the two fixpoints quoted in the issue are NOT the `ltl`
/// reading. They have no `<> true`, so the deadlock `Safe` satisfies the progress fixpoint
/// vacuously and "reach `Safe` and stop" counts as visiting `Standby` again. Since the ruling
/// of 2026-12-31 the `ltl` forms are realizable on this plant too, for another reason: the
/// controller withholds `arm` and the environment's key moves keep the plant in `Standby`.
#[test]
fn x1427_the_fixpoints_quoted_in_the_issue_count_a_deadlock_as_progress() {
    let r = realized(&modes(CONTROLLABLE));
    for mode in [ControllerMode::Projection, ControllerMode::Functional] {
        for (issue_form, ltl) in [("i_gf", "l_gf"), ("i_resp", "l_resp")] {
            // The game is won. In `projection` the controller built for it fails its check
            // and is withheld (mununu#1471), so the run is not decided there.
            let issue = synth(&r, issue_form, mode, false);
            assert!(
                issue.realizable || issue.withheld,
                "{mode:?} {issue_form}: won by default, through the deadlock"
            );
            assert_ne!(issue.outcome(), "violated", "{mode:?} {issue_form}");
            assert!(synth(&r, ltl, mode, false).realizable, "{mode:?} {ltl}");
            // With the opt-in both games are won, for different reasons (a controller that
            // fails its check is withheld, as above).
            for formula in [issue_form, ltl] {
                let s = synth(&r, formula, mode, true);
                assert!(s.realizable || s.withheld, "{mode:?} {formula}, idle");
            }
        }
    }
}

/// The response goal is `b && Cpre(Y)`, not `b`. On `TRAP` the bare form accepts the initial
/// state and no strategy wins; the `ltl` reading answers "unrealizable" in both readings of the
/// controllable box. The control: a response the controller does keep, by going to `U`.
#[test]
fn x1427_the_response_goal_must_stay_winnable() {
    let r = realized(TRAP);
    for mode in EVALUATOR_MODES {
        for may_disable_all in [false, true] {
            if may_disable_all && mode == ControllerMode::ProductGame {
                continue; // refused for a least fixpoint, mununu#1412
            }
            let run = |formula: &str| {
                synth_on(
                    &r,
                    "M",
                    formula,
                    mode,
                    may_disable_all,
                    SynthesisSurface::Model,
                )
            };
            let at = format!("{mode:?}, may_disable_all {may_disable_all}");
            // The bare form is fooled: its game is won state by state. No controller wins it,
            // so the one that is built fails its check and is withheld, and the run is not
            // decided (mununu#1471; it was `realizable` beside a controller that loses).
            let bare = run("bare");
            assert!(bare.withheld && !bare.realizable, "{at}: the bare form");
            assert_eq!(bare.outcome(), "unknown", "{at}");
            let ltl = run("l_resp");
            assert_eq!(ltl.outcome(), "violated", "{at}");
            assert!(run("l_resp_ok").realizable, "{at}");
        }
    }
}

/// An `ltl` shape with no game reading: not decided, in every mode and both readings, with the
/// reason as the result's message. Nothing is evaluated, so the answer cannot depend on the
/// plant: `l_true` holds on every path of this plant and is not decided either (a controller
/// exists trivially, but the controller synthesis would build from the every-path formula is
/// not shown to keep the objective, so no "realizable" is given).
#[test]
fn x1427_a_shape_that_is_not_read_is_not_decided() {
    let r = realized(&modes(CONTROLLABLE));
    let free = realized(&modes(NOTHING_CONTROLLABLE));
    let all_modes = EVALUATOR_MODES
        .into_iter()
        .chain([ControllerMode::ParityGame]);
    for mode in all_modes {
        for may_disable_all in [false, true] {
            for formula in ["l_next_resp", "l_two", "l_true"] {
                for ctx in [&r, &free] {
                    let s = synth(ctx, formula, mode, may_disable_all);
                    let at = format!("{mode:?}, may_disable_all {may_disable_all}, {formula}");
                    assert_eq!(s.outcome(), "unknown", "{at}");
                    assert!(!s.realizable, "{at}");
                    assert_eq!(s.controller.state_count(), 0, "{at}");
                    let reason = s.not_decided.as_deref().expect("a reason");
                    assert_eq!(s.diagnostics.messages, [reason], "{at}");
                    // The reason is the one typed note, for the run-level verdict.
                    let notes: Vec<(&str, &str)> = s
                        .diagnostics
                        .notes
                        .iter()
                        .map(|n| (n.kind.as_str(), n.detail.as_str()))
                        .collect();
                    assert_eq!(
                        notes,
                        [(mununu_core::context::NOTE_OBJECTIVE_NOT_READ, reason)],
                        "{at}"
                    );
                    for part in [
                        "Not decided",
                        "mununu limitation",
                        "`G F b` and `G (b -> F c)`",
                        "[(ctrl = controllable)]",
                    ] {
                        assert!(reason.contains(part), "{at}: `{part}` in: {reason}");
                    }
                    assert!(
                        !reason.contains("restricts no controllable move"),
                        "{at}: not the plain-box note"
                    );
                }
            }
        }
    }
    // The every-path formula of such a body is still what `context eval` checks.
    let rf = r.formulas.get("l_true").unwrap();
    let env = r.environment_for("Modes");
    let sat = r
        .context
        .evaluate_mu("Modes", &rf.formula, &env, None)
        .unwrap();
    let clts = r.context.clts("Modes").unwrap();
    assert!(clts.initial_states().iter().all(|s| sat[s.index()]));
}

/// Every `ltl` body of a realised model is a game or carries the reason it is not: the seam
/// between the translator and synthesis. A mu-calculus body carries neither.
#[test]
fn x1427_every_realised_ltl_body_is_a_game_or_names_why_not() {
    for src in [modes(CONTROLLABLE), TRAP.to_owned()] {
        let r = realized(&src);
        for rf in r.formulas.values() {
            let is_ltl = rf.raw.starts_with("ltl ");
            assert_eq!(
                rf.synthesis_objective.is_some() || rf.synthesis_not_read.is_some(),
                is_ltl,
                "{}: {}",
                rf.name,
                rf.raw
            );
            assert!(
                !(rf.synthesis_objective.is_some() && rf.synthesis_not_read.is_some()),
                "{}",
                rf.name
            );
        }
    }
}

/// A plant with no controllable label: the liveness games and the every-path reading are the
/// same question, state by state, so no verdict of such a model moves.
#[test]
fn x1427_without_controllable_labels_the_liveness_games_are_the_path_reading() {
    for src in [
        modes(NOTHING_CONTROLLABLE),
        TRAP.replace(
            "controllable { label to_t; label to_u; }",
            "controllable { label unused; }",
        )
        .replace("label step; }", "label step; label unused; }"),
    ] {
        let r = realized(&src);
        let automaton = if src.contains("automaton Modes") {
            "Modes"
        } else {
            "M"
        };
        let env = r.environment_for(automaton);
        let mut compared = 0;
        for rf in r.formulas.values() {
            let Some(game) = &rf.synthesis_objective else {
                continue;
            };
            for idle in [false, true] {
                let options = EvaluationOptions {
                    controller_may_idle: idle,
                    ..Default::default()
                };
                let path = r
                    .context
                    .evaluate_mu(automaton, &rf.formula, &env, None)
                    .unwrap();
                let won = r
                    .context
                    .evaluate_mu(automaton, game, &env, Some(&options))
                    .unwrap();
                assert_eq!(path, won, "{} (idle {idle}): the same states", rf.name);
            }
            compared += 1;
        }
        assert!(compared >= 2, "{automaton}: {compared} ltl bodies compared");
    }
}

/// Monotone: wherever the every-path formula holds, the game reading holds (a controller that
/// withholds nothing wins), so no "realizable" of a recurrence or response becomes "no".
#[test]
fn x1427_a_state_that_satisfied_the_path_reading_satisfies_the_liveness_game() {
    for (src, automaton) in [(modes(CONTROLLABLE), "Modes"), (TRAP.to_owned(), "M")] {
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
            let won = r.context.evaluate_mu(automaton, game, &env, None).unwrap();
            for (i, bit) in path.iter().enumerate() {
                assert!(!*bit || won[i], "{}: state {i}", rf.name);
            }
        }
    }
}

/// A plant on which the opt-in decides: `arm` is the only move of `Standby`, so withholding it
/// stops the plant, and taking it leads to `Armed`, where the environment's `fault` ends in the
/// deadlock `Safe`.
const LATCH: &str = r#"
context latch {
    alphabet { label arm; label disarm; label fire; label fault; }
    automata {
        automaton Modes {
            controllable { label arm; label disarm; label fire; }
            states { state Standby initial; state Armed; state Firing; state Safe; }
            transitions {
                transition Standby -> Armed on label arm;
                transition Armed -> Standby on label disarm;
                transition Armed -> Firing on label fire;
                transition Armed -> Safe on label fault;
                transition Firing -> Safe on label fault;
            }
        }
    }
    mu_formulas {
        formula l_g { over Modes; body = ltl G Standby; }
        formula h_g { over Modes; body = nu X. (Standby && [(ctrl = controllable)] X); }
        formula l_gf { over Modes; body = ltl G F Standby; }
        formula l_resp { over Modes; body = ltl G (Armed -> F Standby); }
        formula l_gf_firing { over Modes; body = ltl G F Firing; }
    }
}
"#;

/// An unrealizable answer whose cause is a state where every move is controllable and bad
/// names the opt-in, in the words of the surface that asked; where the opt-in would not help,
/// or was already taken, it is not mentioned.
#[test]
fn x1427_an_unrealizable_answer_names_the_opt_in_of_its_own_surface() {
    let r = realized(LATCH);
    let remedies = [
        (SynthesisSurface::Cli, "pass `--may-disable-all`"),
        (
            SynthesisSurface::Api,
            "set `options.may_disable_all` to `true` in the request",
        ),
        (
            SynthesisSurface::Model,
            "add `may_disable_all = true;` to the `controller` block",
        ),
    ];
    let hint = |s: &ControllerSynthesis| -> Option<String> {
        s.diagnostics
            .messages
            .iter()
            .find(|m| m.contains("A controller exists if it may stop the plant"))
            .cloned()
    };
    for mode in [ControllerMode::Projection, ControllerMode::Functional] {
        for formula in ["l_g", "h_g", "l_gf", "l_resp"] {
            for (surface, remedy) in remedies {
                let s = synth_on(&r, "Modes", formula, mode, false, surface);
                assert!(!s.realizable);
                let text = hint(&s).unwrap_or_else(|| {
                    panic!(
                        "{mode:?} {formula}: no hint in {:?}",
                        s.diagnostics.messages
                    )
                });
                assert!(text.contains(remedy), "{surface:?}: {text}");
                assert!(text.contains("Standby"), "the state is named: {text}");
                // The hint is typed where it is established: one note, the same text.
                let typed: Vec<&mununu_core::context::SynthesisNote> = s
                    .diagnostics
                    .notes
                    .iter()
                    .filter(|n| n.kind == mununu_core::context::NOTE_MAY_DISABLE_ALL_WOULD_CHANGE)
                    .collect();
                assert_eq!(typed.len(), 1, "{mode:?} {formula}");
                assert_eq!(typed[0].detail, text);
                assert!(
                    typed[0].summary.contains(remedy) && typed[0].summary.contains("Standby"),
                    "{}",
                    typed[0].summary
                );
                for (other, theirs) in remedies {
                    assert!(
                        other == surface || !text.contains(theirs),
                        "{surface:?} names the remedy of {other:?}: {text}"
                    );
                }
            }
        }
        // The opt-in would not help: nothing is said of it.
        let lost = synth_on(
            &r,
            "Modes",
            "l_gf_firing",
            mode,
            false,
            SynthesisSurface::Cli,
        );
        assert!(!lost.realizable && hint(&lost).is_none());
        assert!(
            !lost
                .diagnostics
                .notes
                .iter()
                .any(|n| n.kind == mununu_core::context::NOTE_MAY_DISABLE_ALL_WOULD_CHANGE)
        );
        // Already taken, and realizable: nothing to say.
        let won = synth_on(&r, "Modes", "l_g", mode, true, SynthesisSurface::Cli);
        assert!(won.realizable && hint(&won).is_none());
    }
    // `parity-game` has no opt-in to name.
    let s = synth_on(
        &r,
        "Modes",
        "h_g",
        ControllerMode::ParityGame,
        false,
        SynthesisSurface::Cli,
    );
    assert!(hint(&s).is_none());
}

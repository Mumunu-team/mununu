//! mununu#1412 — the opt-in reading of the synthesis game: `may_disable_all`.
//!
//! By default the controller may withhold every controllable move of a state only where a move
//! of the environment remains (the ruling of 2026-12-31; before it, it had to leave one
//! controllable move wherever the plant has one). With `may_disable_all` (the clause of a
//! `controller`, the API's `options.may_disable_all`, the CLI's `--may-disable-all`) it may
//! also stop the plant: withhold every move of a state with no move of the environment. The
//! stop is a step that stays in the state.
//!
//! What varies: the fixpoint polarity of the formula × the controller mode × single automaton /
//! composition × the plant shape (no controllable move; a good controllable move; every
//! controllable move bad, with and without an uncontrollable move beside it).

use mununu_core::adapter::SourceFormat;
use mununu_core::adapter::emit;
use mununu_core::adapter::ir::*;
use mununu_core::adapter::systemverilog::emit_controller::controller_to_systemverilog;
use mununu_core::adapter::xstate::emit_controller::controller_to_xstate_json;
use mununu_core::context::{
    ContextError, ControllerMode, ControllerSynthesis, ControllerSynthesisOptions,
};
use mununu_core::context_dsl::realize::FormulaTargetsKind;
use mununu_core::context_dsl::{self, RealizedContext, realize::realize};
use mununu_core::mu_calculus::EvaluationOptions;

/// The five modes that read the winning region off the fixpoint evaluator.
const EVALUATOR_MODES: [ControllerMode; 5] = [
    ControllerMode::Projection,
    ControllerMode::Functional,
    ControllerMode::Permissive,
    ControllerMode::SignatureMemory,
    ControllerMode::ProductGame,
];

/// The modes that take the reading for a formula with a least fixpoint (`product-game` refuses
/// it there).
const LEAST_FIXPOINT_MODES: [ControllerMode; 4] = [
    ControllerMode::Projection,
    ControllerMode::Functional,
    ControllerMode::Permissive,
    ControllerMode::SignatureMemory,
];

/// The interlock of mununu#1419's tests with `fire` the ONLY controllable label: in `Armed`
/// every controllable move is bad (the environment may turn the key off while firing), and the
/// environment has moves of its own there.
const INTERLOCK: &str = r#"
context weapon_modes {
    alphabet {
        label key_on; label key_off; label arm; label disarm;
        label fire; label cease; label fault;
    }
    automata {
        automaton Modes {
            controllable { label fire; }
            variables { var key : i64 = 0; }
            states { state Standby initial; state Armed; state Firing; state Safe; }
            transitions {
                transition Standby -> Standby on label key_on effects { key = 1; };
                transition Standby -> Standby on label key_off effects { key = 0; };
                transition Standby -> Armed on label arm guard key == 1;
                transition Armed -> Standby on label disarm;
                transition Armed -> Standby on label key_off effects { key = 0; };
                transition Armed -> Firing on label fire guard key == 1;
                transition Firing -> Armed on label cease;
                transition Firing -> Firing on label key_off effects { key = 0; };
                transition Armed -> Safe on label fault;
                transition Firing -> Safe on label fault;
            }
        }
    }
    mu_formulas {
        formula box_game { over Modes; body = nu X. (!(Firing && key == 0) && [(ctrl = controllable)] X); }
        formula ltl_safety { over Modes; body = ltl G (!(Firing && key == 0)); }
    }
}
"#;

/// A state whose only controllable move is bad while the environment's move is good, and
/// (`Alone`) a plant where the bad controllable move is the only move there is.
const MIXED: &str = r#"
context mixed {
    alphabet {
        label tick; label bad; label bad_a; label bad_f; label go_f; label go_p; label harm;
    }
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
        automaton Alone {
            controllable { label bad_a; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Bad on label bad_a;
                transition Bad -> Bad on label tick;
            }
        }
        automaton Free {
            controllable { label bad_f; label go_f; }
            states { state Ok initial; state Bad; state Goal; }
            transitions {
                transition Ok -> Bad on label bad_f;
                transition Ok -> Goal on label go_f;
                transition Bad -> Bad on label tick;
                transition Goal -> Goal on label tick;
            }
        }
        automaton Plain {
            controllable { label go_p; }
            states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Ok on label tick;
                transition Ok -> Bad on label harm;
                transition Bad -> Bad on label tick;
            }
        }
    }
    mu_formulas {
        formula safe { over M; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula ltl_safe { over M; body = ltl G (!Bad); }
        formula reach { over M; body = mu Y. (Bad || [(ctrl = controllable)] Y); }
        formula escape { over M; body = mu Y. ((!Ok) || [(ctrl = controllable)] Y); }
        formula diamond { over M; body = nu X. ((!Bad) && <(ctrl = controllable)> X); }
        formula labelled { over M; body = nu X. ((!Bad) && [(labels = {bad}, ctrl = controllable)] X); }
        formula alone_safe { over Alone; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula alone_ltl_safe { over Alone; body = ltl G (!Bad); }
        formula never { over M; body = mu Y. ((Ok && Bad) || [(ctrl = controllable)] Y); }
        formula alone_never { over Alone; body = mu Y. ((Ok && Bad) || [(ctrl = controllable)] Y); }
        formula alone_goal { over Alone; body = mu Y. (Bad || [(ctrl = controllable)] Y); }
        formula free_safe { over Free; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula free_reach { over Free; body = mu Y. (Goal || [(ctrl = controllable)] Y); }
        formula plain_safe { over Plain; body = nu X. ((!Bad) && [(ctrl = controllable)] X); }
        formula plain_reach { over Plain; body = mu Y. (Bad || [(ctrl = controllable)] Y); }
    }
    controllers {
        controller keep { source M; satisfying safe; may_disable_all = true; }
        controller strict { source M; satisfying ltl_safe; may_disable_all = false; }
        controller unsaid { source Alone; satisfying alone_safe; }
        controller stop { source Alone; satisfying alone_ltl_safe; may_disable_all = true; }
    }
}
"#;

/// `Stay` holds by idling in `Here`; the only controllable move of `Here` leaves it, to a state
/// that is still winning (it can come back). A strategy that moves whenever a winning target
/// exists would leave `Here` for ever and again.
const STAY: &str = r#"
context stay {
    alphabet { label leave; label back; }
    automata {
        automaton P {
            controllable { label leave; label back; }
            states { state Here initial; state There; }
            transitions {
                transition Here -> There on label leave;
                transition There -> Here on label back;
            }
        }
    }
    mu_formulas {
        formula settle { over P; body = mu Y. ((nu X. (Here && [(ctrl = controllable)] X)) || [(ctrl = controllable)] Y); }
    }
}
"#;

/// Two members share `charge`: controllable in `Orch`, carried by `Pay` too, so in the
/// composition it is uncontrollable (mununu#592). After one charge the only controllable move
/// of `Idle` (`start`) leads to a second charge.
const SHARED: &str = r#"
context shared {
    alphabet { label start; label charge; }
    automata {
        automaton Orch {
            controllable { label start; label charge; }
            states { state Idle initial; state Busy; }
            transitions {
                transition Idle -> Busy on label start;
                transition Busy -> Idle on label charge;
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
        formula box_game { over sys; body = nu X. ((!Twice) && [(ctrl = controllable)] X); }
        formula ltl_safety { over sys; body = ltl G (!Twice); }
    }
}
"#;

fn realized(src: &str) -> RealizedContext {
    let doc = context_dsl::parse(src).expect("the context parses");
    realize(&doc, &[]).expect("the context realises")
}

fn synth(
    r: &RealizedContext,
    automaton: &str,
    formula: &str,
    mode: ControllerMode,
    may_disable_all: bool,
) -> Result<ControllerSynthesis, ContextError> {
    let rf = r.formulas.get(formula).expect("the formula is declared");
    let env = r.environment_for(automaton);
    r.context.synthesise_controller_with_options(
        automaton,
        rf.objective_for_synthesis(),
        &env,
        ControllerSynthesisOptions {
            mode: Some(mode),
            may_disable_all,
            ..Default::default()
        },
    )
}

fn realizable(
    r: &RealizedContext,
    automaton: &str,
    formula: &str,
    mode: ControllerMode,
    may_disable_all: bool,
) -> bool {
    synth(r, automaton, formula, mode, may_disable_all)
        .unwrap_or_else(|e| panic!("{formula} in {mode:?}: {e}"))
        .realizable
}

/// The names of the states of `automaton` that satisfy `formula` under the given reading: the
/// controllable-predecessor operator at the seam where synthesis reads it.
fn winning(r: &RealizedContext, automaton: &str, formula: &str, idle: bool) -> Vec<String> {
    let rf = r.formulas.get(formula).expect("the formula is declared");
    let env = r.environment_for(automaton);
    let options = EvaluationOptions {
        controller_may_idle: idle,
        ..Default::default()
    };
    let bits = r
        .context
        .evaluate_mu(
            automaton,
            rf.objective_for_synthesis().formula().expect("a formula"),
            &env,
            Some(&options),
        )
        .expect("the formula evaluates");
    let clts = r.context.clts(automaton).expect("the automaton exists");
    let mut names: Vec<String> = clts
        .states()
        .filter(|s| bits.get(s.index()).is_some_and(|b| *b))
        .map(|s| clts.state_name(s).unwrap_or("?").to_owned())
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------------------------
// The operator, at the seam
// ---------------------------------------------------------------------------------------------

/// Greatest fixpoint: a state whose every controllable move is bad is kept by withholding them
/// all. With an uncontrollable move beside them (`M`) that is waiting, allowed by default (the
/// ruling of 2026-12-31); with none (`Alone`) it is a full stop, which only the opt-in allows.
#[test]
fn x1412_idle_keeps_a_safety_state_whose_every_controllable_move_is_bad() {
    let r = realized(MIXED);
    assert_eq!(winning(&r, "M", "safe", false), vec!["Ok"]);
    assert_eq!(
        winning(&r, "Alone", "alone_safe", false),
        Vec::<String>::new()
    );
    for (automaton, formula) in [("M", "safe"), ("Alone", "alone_safe")] {
        assert_eq!(winning(&r, automaton, formula, true), vec!["Ok"]);
    }
}

/// Least fixpoint, the vacuous-liveness trap: idling never reaches anything. On `Alone` the only
/// move of `Ok` is a controllable one, so a controller that may disable everything can stop
/// there; a reading that called the box true for that reason would put `Ok` in every least
/// fixpoint. `alone_never` asks to reach a goal no state is, `alone_stay` is the same state
/// under the greatest fixpoint: kept by idling there, never "arrived" by idling here.
#[test]
fn x1412_idle_does_not_satisfy_a_least_fixpoint_obligation() {
    let r = realized(MIXED);
    assert_eq!(winning(&r, "Alone", "alone_safe", true), vec!["Ok"]);
    for idle in [false, true] {
        assert_eq!(
            winning(&r, "Alone", "alone_never", idle),
            Vec::<String>::new(),
            "idle = {idle}"
        );
        // With the environment's move beside the bad one, the same.
        assert_eq!(
            winning(&r, "M", "never", idle),
            Vec::<String>::new(),
            "idle = {idle}"
        );
    }
    for mode in LEAST_FIXPOINT_MODES {
        assert!(
            !realizable(&r, "Alone", "alone_never", mode, true),
            "{mode:?}"
        );
        assert!(!realizable(&r, "M", "never", mode, true), "{mode:?}");
    }
    // Reaching `Bad` takes the move, under both readings: the opt-in does not stop a
    // controller that has somewhere to go.
    assert_eq!(
        winning(&r, "Alone", "alone_goal", false),
        winning(&r, "Alone", "alone_goal", true)
    );
    assert!(winning(&r, "Alone", "alone_goal", true).contains(&"Ok".to_string()));
}

/// Where no state has to idle the two readings give the same set: no controllable move at all
/// (`Plain`), and a good controllable move beside the bad one (`Free`).
#[test]
fn x1412_idle_changes_nothing_where_no_state_has_to_idle() {
    let r = realized(MIXED);
    for (automaton, formula) in [
        ("Plain", "plain_safe"),
        ("Plain", "plain_reach"),
        ("Free", "free_safe"),
        ("Free", "free_reach"),
    ] {
        assert_eq!(
            winning(&r, automaton, formula, false),
            winning(&r, automaton, formula, true),
            "{automaton} / {formula}"
        );
    }
}

/// Monotone: every state the default reading keeps, the opt-in reading keeps, for every formula
/// of every fixture; so opting in never turns a realizable objective unrealizable.
#[test]
fn x1412_idle_never_loses_a_state_or_a_realizable_objective() {
    for src in [INTERLOCK, MIXED, STAY, SHARED] {
        let r = realized(src);
        let mut names: Vec<&String> = r.formulas.keys().collect();
        names.sort();
        for name in names {
            let automaton = match &r.formulas[name].targets {
                FormulaTargetsKind::Named(names) if names.len() == 1 => names[0].clone(),
                _ => continue,
            };
            let default = winning(&r, &automaton, name, false);
            let opt_in = winning(&r, &automaton, name, true);
            assert!(
                default.iter().all(|s| opt_in.contains(s)),
                "{automaton} / {name}: {default:?} is not within {opt_in:?}"
            );
            for mode in EVALUATOR_MODES {
                let before = realizable(&r, &automaton, name, mode, false);
                // `product-game` refuses the reading for a formula with a least fixpoint.
                let Ok(after) = synth(&r, &automaton, name, mode, true) else {
                    assert_eq!(mode, ControllerMode::ProductGame, "{name}");
                    continue;
                };
                assert!(
                    !before || after.realizable,
                    "{automaton} / {name} / {mode:?}"
                );
            }
        }
    }
}

/// The 3-valued evaluation does not implement the reading and says so, rather than answering
/// under the default one.
#[test]
fn x1412_idle_is_refused_by_the_three_valued_evaluation() {
    let r = realized(MIXED);
    let rf = &r.formulas["safe"];
    let env = r.environment_for("M");
    let options = EvaluationOptions {
        controller_may_idle: true,
        ..Default::default()
    };
    let err = r
        .context
        .evaluate_mu_tri(
            "M",
            rf.objective_for_synthesis().formula().expect("a formula"),
            &env,
            Some(&options),
        )
        .expect_err("refused");
    assert!(err.to_string().contains("3-valued"), "{err}");
}

// ---------------------------------------------------------------------------------------------
// Synthesis
// ---------------------------------------------------------------------------------------------

/// The interlock with `fire` the only controllable label: realizable in every mode that reads
/// the evaluator, by default and with the opt-in (the ruling of 2026-12-31; under the rule of
/// 2026-12-29 it was unrealizable by default), for the hand-written game and for the `ltl`
/// body (which reaches synthesis as the same objective). The result names the states where
/// everything controllable is disabled, in both readings; the environment can still move
/// there, so none is a deadlock of the closed loop.
#[test]
fn x1412_the_interlock_is_realizable_by_withholding_fire_where_the_environment_moves() {
    let r = realized(INTERLOCK);
    for (formula, mode, idle) in ["box_game", "ltl_safety"].into_iter().flat_map(|formula| {
        EVALUATOR_MODES
            .into_iter()
            .flat_map(move |mode| [false, true].map(|idle| (formula, mode, idle)))
    }) {
        {
            let s = synth(&r, "Modes", formula, mode, idle).expect("synthesis runs");
            assert!(s.realizable, "{formula} {mode:?} {idle}");
            assert_eq!(s.diagnostics.may_disable_all, idle);
            assert!(
                !s.diagnostics.all_controllable_disabled.is_empty()
                    && s.diagnostics
                        .all_controllable_disabled
                        .iter()
                        .all(|name| name.starts_with("Armed")),
                "{formula} {mode:?}: {:?}",
                s.diagnostics.all_controllable_disabled
            );
            assert!(
                s.diagnostics.closed_loop_deadlocks.is_empty(),
                "{:?}",
                s.diagnostics.closed_loop_deadlocks
            );
            let clts = &s.controller;
            assert!(
                clts.states()
                    .all(|st| !clts.state_name(st).unwrap_or("").starts_with("Firing")),
                "{formula} {mode:?}: the controller never fires"
            );
        }
    }
}

/// `parity-game` solves its own game and has no idle move: the reading is refused there with
/// the modes that have it, and its default answer is untouched (mununu#1420 stays as recorded).
#[test]
fn x1412_parity_game_refuses_may_disable_all_and_names_the_other_modes() {
    let r = realized(MIXED);
    let before = realizable(&r, "M", "safe", ControllerMode::ParityGame, false);
    let err = synth(&r, "M", "safe", ControllerMode::ParityGame, true).expect_err("refused");
    let text = err.to_string();
    assert!(
        text.contains("parity-game") && text.contains("functional") && text.contains("projection"),
        "{text}"
    );
    assert_eq!(
        before,
        realizable(&r, "M", "safe", ControllerMode::ParityGame, false)
    );
    println!("parity-game, every controllable move bad, default reading: realizable = {before}");
}

/// `product-game` takes the reading for a safety objective and refuses it for a formula with a
/// least fixpoint (its obligation memory has no idle move).
#[test]
fn x1412_product_game_takes_the_reading_for_safety_only() {
    let r = realized(MIXED);
    assert!(realizable(
        &r,
        "M",
        "safe",
        ControllerMode::ProductGame,
        true
    ));
    let err = synth(&r, "M", "reach", ControllerMode::ProductGame, true).expect_err("refused");
    assert!(
        err.to_string().contains("product-game") && err.to_string().contains("least fixpoint"),
        "{err}"
    );
}

/// The closed loop that stops: on `Alone` the bad controllable move is the only move, so the
/// controller that disables it deadlocks. Accepted for safety under the opt-in, and reported in
/// a field a program reads. On `M` the environment's `tick` keeps the loop alive.
#[test]
fn x1412_a_closed_loop_that_stops_is_reported_as_a_deadlock() {
    let r = realized(MIXED);
    for mode in EVALUATOR_MODES {
        let alone = synth(&r, "Alone", "alone_safe", mode, true).expect("runs");
        assert!(alone.realizable, "{mode:?}");
        assert_eq!(alone.diagnostics.all_controllable_disabled, vec!["Ok"]);
        assert_eq!(alone.diagnostics.closed_loop_deadlocks, vec!["Ok"]);

        let mixed = synth(&r, "M", "safe", mode, true).expect("runs");
        assert!(mixed.realizable, "{mode:?}");
        assert_eq!(mixed.diagnostics.all_controllable_disabled, vec!["Ok"]);
        assert!(mixed.diagnostics.closed_loop_deadlocks.is_empty());
        let json = serde_json::to_value(&mixed.diagnostics).expect("serialises");
        assert_eq!(json["may_disable_all"], true);
        assert_eq!(json["all_controllable_disabled"][0], "Ok");
    }
}

/// The default reading's output carries neither `may_disable_all` nor a deadlock of the closed
/// loop: absent clause, absent option. `all_controllable_disabled` is reported in both readings
/// since the ruling of 2026-12-31: on `M` the controller withholds `bad` in `Ok` and waits for
/// the environment's `tick`; on `Free` it keeps a move and the field is absent.
#[test]
fn x1412_the_default_reading_reports_no_stop() {
    let r = realized(MIXED);
    for (automaton, formula, waits) in [("M", "safe", true), ("Free", "free_safe", false)] {
        let s = synth(&r, automaton, formula, ControllerMode::Functional, false).expect("runs");
        let json = serde_json::to_value(&s.diagnostics).expect("serialises");
        for field in ["may_disable_all", "closed_loop_deadlocks"] {
            assert!(json.get(field).is_none(), "{formula}: {field} in {json}");
        }
        assert_eq!(
            json.get("all_controllable_disabled"),
            waits.then(|| serde_json::json!(["Ok"])).as_ref(),
            "{formula}: {json}"
        );
        // No message says the answer was computed under the reading. (An unrealizable answer
        // the opt-in would change names it as a remedy, mununu#1427:
        // `x1427_an_unrealizable_answer_names_the_opt_in_of_its_own_surface`.)
        assert!(
            !s.diagnostics
                .messages
                .iter()
                .any(|m| m.contains("Reading: may_disable_all")),
            "{:?}",
            s.diagnostics.messages
        );
    }
}

/// A controller that must STAY where it is idles there, rather than take a controllable move to
/// a state that is winning only because it can come back.
#[test]
fn x1412_functional_idles_rather_than_leave() {
    let r = realized(STAY);
    assert_eq!(winning(&r, "P", "settle", false), Vec::<String>::new());
    assert_eq!(winning(&r, "P", "settle", true), vec!["Here", "There"]);
    for mode in [
        ControllerMode::Functional,
        ControllerMode::SignatureMemory,
        ControllerMode::Permissive,
    ] {
        let s = synth(&r, "P", "settle", mode, true).expect("runs");
        assert!(s.realizable, "{mode:?}");
        let clts = &s.controller;
        let here = clts
            .states()
            .find(|st| clts.state_name(*st).unwrap_or("").starts_with("Here"))
            .expect("Here is kept");
        assert!(
            clts.outgoing(here).is_empty(),
            "{mode:?}: the controller leaves Here"
        );
        assert_eq!(s.diagnostics.all_controllable_disabled, vec!["Here"]);
        assert_eq!(s.diagnostics.closed_loop_deadlocks, vec!["Here"]);
    }
}

/// The steps the reading does not change say so: a controllable diamond asks for a move that is
/// taken, and a box that names labels is not a step idling takes.
#[test]
fn x1412_the_steps_the_reading_does_not_change_are_named() {
    let r = realized(MIXED);
    for (formula, word) in [("diamond", "diamond"), ("labelled", "names labels")] {
        assert_eq!(
            winning(&r, "M", formula, false),
            winning(&r, "M", formula, true),
            "{formula}"
        );
        let s = synth(&r, "M", formula, ControllerMode::Functional, true).expect("runs");
        println!(
            "{formula} under may_disable_all: realizable = {}",
            s.realizable
        );
        assert!(
            s.diagnostics
                .messages
                .iter()
                .any(|m| m.contains("does not change") && m.contains(word)),
            "{formula}: {:?}",
            s.diagnostics.messages
        );
    }
}

/// Composition (mununu#592): `charge` is uncontrollable in the product, and after one charge
/// the only controllable move of `Idle` leads to a second. Unrealizable?  No: by default the
/// state `(Idle, Once)` is lost, and with it the initial state; with the opt-in the controller
/// stops starting after the first charge. The `ltl` body follows the hand-written game.
#[test]
fn x1412_over_a_composition_the_controller_stops_starting() {
    let r = realized(SHARED);
    for formula in ["box_game", "ltl_safety"] {
        for mode in EVALUATOR_MODES {
            assert!(!realizable(&r, "sys", formula, mode, false), "{mode:?}");
            let s = synth(&r, "sys", formula, mode, true).expect("runs");
            assert!(s.realizable, "{formula} {mode:?}");
            assert_eq!(
                s.diagnostics.all_controllable_disabled.len(),
                1,
                "{:?}",
                s.diagnostics.all_controllable_disabled
            );
            assert_eq!(
                s.diagnostics.closed_loop_deadlocks, s.diagnostics.all_controllable_disabled,
                "nothing else moves once the controller stops starting"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The clause, the precedence, the exports
// ---------------------------------------------------------------------------------------------

/// `may_disable_all = <bool>;` in a `controller`: read as written, absent when not written, and
/// carried to the synthesis options the declaration resolves to.
#[test]
fn x1412_the_controller_clause_is_parsed_and_reaches_synthesis() {
    let r = realized(MIXED);
    assert_eq!(r.controllers["keep"].options.may_disable_all(), Some(true));
    assert_eq!(
        r.controllers["strict"].options.may_disable_all(),
        Some(false)
    );
    assert_eq!(r.controllers["unsaid"].options.may_disable_all(), None);
    assert_eq!(r.controllers["stop"].options.may_disable_all(), Some(true));
    // `strict` says the default aloud, and on `M` the default wins by waiting for `tick`;
    // `unsaid` and `stop` ask the same of `Alone`, where only a full stop keeps `Ok`.
    for (name, expected) in [
        ("keep", true),
        ("strict", true),
        ("unsaid", false),
        ("stop", true),
    ] {
        let rc = &r.controllers[name];
        let rf = &r.formulas[&rc.formula];
        let env = r.environment_for(&rc.source);
        let s = r
            .context
            .synthesise_controller_with_options(
                &rc.source,
                rf.objective_for_synthesis(),
                &env,
                rc.options.as_synthesis_options(),
            )
            .expect("runs");
        assert_eq!(s.realizable, expected, "{name}");
    }
}

/// A misspelt value, and a misspelt clause, are parse errors that list what is accepted. The
/// clause name is not a reserved word: a state may still be called `may_disable_all`.
#[test]
fn x1412_a_misspelt_clause_lists_what_is_accepted() {
    let model = |clause: &str| {
        format!(
            "context c {{ automata {{ automaton A {{ states {{ state may_disable_all initial; }} \
             transitions {{ }} }} }} mu_formulas {{ formula f {{ over A; body = true; }} }} \
             controllers {{ controller k {{ source A; satisfying f; {clause} }} }} }}"
        )
    };
    context_dsl::parse(&model("may_disable_all = true;")).expect("the clause parses");
    let value = context_dsl::parse(&model("may_disable_all = yes;"))
        .expect_err("refused")
        .to_string();
    assert!(
        value.contains("`true` or `false` after `may_disable_all =`"),
        "{value}"
    );
    let name = context_dsl::parse(&model("may_disable_al = true;"))
        .expect_err("refused")
        .to_string();
    assert!(
        name.contains("export, minimize, may_disable_all, or diagnostics"),
        "{name}"
    );
}

/// The emitter writes the clause and the parser reads it back, for the three values; `None`
/// writes nothing.
#[test]
fn x1412_the_clause_round_trips_through_the_emitter() {
    for clause in [None, Some(true), Some(false)] {
        let ir = AdapterIR {
            metadata: Metadata {
                title: "round_trip".to_string(),
                source_format: SourceFormat::Promela,
                description: None,
                game_semantics: None,
                known_status: None,
            },
            signals: vec![],
            automata: vec![AutomatonSpec {
                name: "A".to_string(),
                states: vec![StateSpec {
                    name: "S".to_string(),
                    is_initial: true,
                    valuations: None,
                    three_valued: None,
                }],
                transitions: vec![TransitionSpec {
                    source: "S".to_string(),
                    target: "S".to_string(),
                    labels: vec!["step".to_string()],
                    modality: mununu_core::context_dsl::ast::TransitionModalitySpec::Sharp,
                    additional_targets: Vec::new(),
                }],
                controllable_labels: vec!["step".to_string()],
                internal_labels: vec![],
            }],
            compositions: vec![],
            properties: vec![PropertySpec {
                name: "p".to_string(),
                kind: PropertyKind::Safety,
                formula: PropertyFormula::MuCalculus(
                    "nu X. ([(ctrl = controllable)] X)".to_string(),
                ),
                role: PropertyRole::Guarantee,
                over: None,
                description: None,
            }],
            controller: Some(ControllerSpec {
                name: "k".to_string(),
                source_automaton: "A".to_string(),
                formula_name: "p".to_string(),
                may_disable_all: clause,
            }),
        };
        let text = emit::emit(&ir).expect("emits").ctxdsl;
        assert_eq!(text.contains("may_disable_all"), clause.is_some(), "{text}");
        let doc = context_dsl::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        let r = realize(&doc, &[]).expect("realises");
        assert_eq!(r.controllers["k"].options.may_disable_all(), clause);
    }
}

/// A request may only opt in. The model's `false` is not overridden (an error naming the
/// controller and the clause); the model's `true` stands without the request; with no clause
/// the request decides; two declarations for one pair that disagree are refused.
#[test]
fn x1412_a_request_opts_in_and_never_overrides_the_model() {
    let r = realized(MIXED);
    assert!(r.may_disable_all_for("M", "safe", false).expect("clause"));
    assert!(r.may_disable_all_for("M", "safe", true).expect("both"));
    assert!(
        !r.may_disable_all_for("M", "ltl_safe", false)
            .expect("clause")
    );
    let conflict = r
        .may_disable_all_for("M", "ltl_safe", true)
        .expect_err("refused")
        .to_string();
    assert!(
        conflict.contains("`strict`") && conflict.contains("may_disable_all = false;"),
        "{conflict}"
    );
    assert!(
        !r.may_disable_all_for("Alone", "alone_safe", false)
            .expect("none")
    );
    assert!(
        r.may_disable_all_for("Alone", "alone_safe", true)
            .expect("request")
    );
    assert!(r.may_disable_all_for("M", "reach", true).expect("no decl"));

    let two = realized(&MIXED.replace(
        "controller unsaid { source Alone; satisfying alone_safe; }",
        "controller other { source M; satisfying safe; may_disable_all = false; }",
    ));
    let disagree = two
        .may_disable_all_for("M", "safe", false)
        .expect_err("refused")
        .to_string();
    assert!(
        disagree.contains("`keep`") && disagree.contains("`other`"),
        "{disagree}"
    );
}

/// The exports of a controller with a state in which every controllable move is disabled: the
/// XState machine and the SystemVerilog module are produced, keep the state, and carry no
/// transition on the disabled label. With the environment's move gone too (`Alone`) the state
/// is still emitted.
#[test]
fn x1412_the_exports_carry_a_state_with_every_controllable_move_disabled() {
    let r = realized(MIXED);
    for (automaton, formula, label) in [("M", "safe", "bad"), ("Alone", "alone_safe", "bad_a")] {
        let s = synth(&r, automaton, formula, ControllerMode::Functional, true).expect("runs");
        let xstate = controller_to_xstate_json(&s.controller, automaton, true);
        let json: serde_json::Value = serde_json::from_str(&xstate).expect("valid JSON");
        assert!(json["states"]["Ok"].is_object(), "{xstate}");
        assert!(
            !xstate.contains(&format!("\"{label}\"")),
            "{automaton}: the disabled move is exported: {xstate}"
        );
        let sv = controller_to_systemverilog(&s.controller, automaton, true);
        assert!(sv.contains("module") && sv.contains("endmodule"), "{sv}");
        assert!(sv.contains("Ok"), "{sv}");
    }
}

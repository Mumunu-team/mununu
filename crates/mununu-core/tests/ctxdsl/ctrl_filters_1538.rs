//! mununu#1538 — the other filters of a `ctrl` guard limit the controller's choice, not what it
//! has to answer for.
//!
//! The maintainer's ruling (2027-01-01): every environment move still has to lead into `p`,
//! whether or not it passes `labels`, `req_next` or `forb_next`; the environment's two operators
//! stay the exact negations of the controller's. Derived from it, and pinned here:
//!
//! - `req_cur` / `forb_cur` are about the state: where they fail the box is true and the diamond
//!   false.
//! - a controllable label is a choice that answers the step when EVERY outcome passes the filters
//!   and is in `p`, because the plant picks the outcome (mununu#1469).
//!
//! What varies: the edges of a state (each label of two players, into each of four states that
//! differ in `p` and in the variable a filter names), the filter, the operator, and the reader.
//! The law is written here once and shares nothing with the readers.

use mununu_core::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability, StateId};
use mununu_core::context::{Context, ControllerCheck, ControllerMode, ControllerSynthesisOptions};
use mununu_core::mu_calculus::evaluator::{Environment, evaluate, evaluate_tri};
use mununu_core::mu_calculus::invert::invert;
use mununu_core::mu_calculus::parity_game::{Player, Position, build_parity_game, solve};
use mununu_core::mu_calculus::{Formula, parser};
use std::collections::BTreeMap;

type Model = Clts<DefaultStateIdx, DefaultLabelIdx>;

/// One label of the environment and two of the controller.
const LABELS: [&str; 3] = ["u", "c", "d"];
/// The targets: whether `p` holds there, and whether the variable `w` does.
const TARGETS: [(&str, bool, bool); 4] = [
    ("good_w", true, true),
    ("good", true, false),
    ("bad_w", false, true),
    ("bad", false, false),
];

/// Bit `4 * label + target` of `bits` is an edge of `s0`.
fn edge(bits: u32, label: usize, target: usize) -> bool {
    bits >> (4 * label + target) & 1 == 1
}

/// A filter of the guard: how it is written, which label names and which targets pass it, and
/// whether the state condition holds at `s0`, where `v` is a variable and `w` is not.
struct Filter {
    text: &'static str,
    label: fn(&str) -> bool,
    next: fn(bool) -> bool,
    here: bool,
}

const FILTERS: [Filter; 10] = [
    filter("", any, either, true),
    filter("labels = {c}", |l| l == "c", either, true),
    filter("labels = {u}", |l| l == "u", either, true),
    filter("labels = {u, c}", |l| l != "d", either, true),
    filter("req_next = {w}", any, |w| w, true),
    filter("forb_next = {w}", any, |w| !w, true),
    filter("labels = {d}, req_next = {w}", |l| l == "d", |w| w, true),
    filter("req_cur = {v}", any, either, true),
    filter("req_cur = {w}", any, either, false),
    filter("forb_cur = {v}, labels = {c}", |l| l == "c", either, false),
];

const fn filter(
    text: &'static str,
    label: fn(&str) -> bool,
    next: fn(bool) -> bool,
    here: bool,
) -> Filter {
    Filter {
        text,
        label,
        next,
        here,
    }
}

fn any(_: &str) -> bool {
    true
}

fn either(_: bool) -> bool {
    true
}

/// `[(ctrl = controllable, F)]` (`boxed`) or `<(ctrl = controllable, F)>` into the states where
/// `p` is `want`.
fn controller(bits: u32, filter: &Filter, boxed: bool, want: bool) -> bool {
    if !filter.here {
        return boxed;
    }
    // Each label's outcomes as (in the target, passes the filter).
    let outcomes = |label: usize| -> Vec<(bool, bool)> {
        (0..4)
            .filter(|t| edge(bits, label, *t))
            .map(|t| {
                let (_, p, w) = TARGETS[t];
                (p == want, (filter.label)(LABELS[label]) && (filter.next)(w))
            })
            .collect()
    };
    let environment = outcomes(0);
    let labels = [outcomes(1), outcomes(2)];
    let good_label = labels
        .iter()
        .any(|o| !o.is_empty() && o.iter().all(|(good, passes)| *good && *passes));
    let nothing_to_choose = labels.iter().flatten().all(|(_, passes)| !passes);
    let moves = !environment.is_empty();
    environment.iter().all(|(good, _)| *good)
        && (good_label
            || if boxed {
                nothing_to_choose || moves
            } else {
                nothing_to_choose && moves
            })
}

/// The one-step plant of `bits`. `stay`: each target has a move of the environment back to itself.
fn model(bits: u32, stay: bool) -> (Model, Environment) {
    let mut b = Model::builder();
    let s0 = b.state_id_or_insert("s0").expect("a state");
    b.initial("s0");
    b.with_variables_for_state(s0, ["v"]);
    let targets: Vec<StateId<DefaultStateIdx>> = TARGETS
        .iter()
        .map(|(name, _, w)| {
            let id = b.state_id_or_insert(*name).expect("a state");
            if *w {
                b.with_variables_for_state(id, ["w"]);
            }
            id
        })
        .collect();
    for (label, name) in LABELS.into_iter().enumerate() {
        let l = b.labels().intern([name]).expect("a label");
        let owner = if label == 0 {
            LabelControllability::Uncontrollable
        } else {
            LabelControllability::Controllable
        };
        b.set_label_controllability(l, owner);
        for (target, id) in targets.iter().enumerate() {
            if edge(bits, label, target) {
                b.transition_ids(s0, &[l], *id);
            }
        }
    }
    if stay {
        let l = b.labels().intern(["stay"]).expect("a label");
        b.set_label_controllability(l, LabelControllability::Uncontrollable);
        for id in targets {
            b.transition_ids(id, &[l], id);
        }
    }
    let p = std::iter::once(false).chain(TARGETS.iter().map(|t| t.1));
    let env = Environment::new(5).with_predicate("p", p.collect());
    (b.build().expect("a model"), env)
}

fn eve_wins(formula: &Formula, clts: &Model, env: &Environment) -> bool {
    let game = build_parity_game(formula, clts, env).expect("a game");
    let root = game.position_idx[&Position {
        state: 0,
        node: game.formula.root(),
        choice: 0,
    }];
    solve(&game).winner[root] == Player::Eve
}

fn guard(filter: &Filter, ctrl: &str, more: &str) -> String {
    [ctrl, filter.text, more]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every one-step model over three labels and four targets, every filter and operator: each
/// reader gives the answer of the law, a step bound of 1 included, the formula with the dual
/// negated gives the same and the inverted one the opposite. The filters used to remove a move of
/// the environment before the operator was read.
#[test]
fn x1538_the_filters_limit_only_the_controllers_choice() {
    let mut misses: BTreeMap<String, usize> = BTreeMap::new();
    let mut decided_by_an_environment_move = 0;
    for filter in &FILTERS {
        for boxed in [true, false] {
            let (open, close, dual_open, dual_close) = if boxed {
                ("[", "]", "<", ">")
            } else {
                ("<", ">", "[", "]")
            };
            for controllers in [true, false] {
                let (own, other) = if controllers {
                    ("ctrl = controllable", "ctrl = environment")
                } else {
                    ("ctrl = environment", "ctrl = controllable")
                };
                let operator = format!("{open}({}){close}", guard(filter, own, ""));
                let dual = format!("{dual_open}({}){dual_close}", guard(filter, other, ""));
                let bounded = guard(filter, own, "steps <= 1");
                let parse =
                    |text: String| parser::parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
                let formula = parse(format!("{operator} p"));
                let rows = [
                    ("", formula.clone(), false),
                    (
                        ", the dual negated",
                        parse(format!("! ({dual} (! p))")),
                        false,
                    ),
                    (", inverted", invert(&formula).unwrap(), true),
                    (
                        ", a bound of 1",
                        parse(format!("{open}({bounded}){close} p")),
                        false,
                    ),
                ];
                for bits in 0..1u32 << 12 {
                    let holds = if controllers {
                        controller(bits, filter, boxed, true)
                    } else {
                        !controller(bits, filter, !boxed, false)
                    };
                    let (clts, env) = model(bits, false);
                    for (name, formula, negated) in &rows {
                        let expected = holds != *negated;
                        let three = evaluate_tri(formula, &clts, &env).unwrap();
                        for (reader, answer) in [
                            ("2-valued", evaluate(formula, &clts, &env).unwrap()[0]),
                            ("3-valued, surely", three.must_true()[0]),
                            ("3-valued, possibly", three.may_true()[0]),
                            ("game", eve_wins(formula, &clts, &env)),
                        ] {
                            *misses
                                .entry(format!("{operator}: {reader}{name}"))
                                .or_default() += usize::from(answer != expected);
                        }
                    }
                    // An environment move outside the filter into the bad states decides it.
                    decided_by_an_environment_move += usize::from(
                        controllers
                            && filter.text == "labels = {c}"
                            && !holds
                            && (edge(bits, 0, 2) || edge(bits, 0, 3)),
                    );
                }
            }
        }
    }
    misses.retain(|_, n| *n > 0);
    assert!(
        misses.is_empty(),
        "models of 4096 read otherwise: {misses:#?}"
    );
    assert!(decided_by_an_environment_move > 1000);
}

/// `context synth` of `[(ctrl = controllable, labels = {c})] Good` on every one-step plant with a
/// filter on labels or on the target, in every mode: realizable exactly where the law says, and a
/// controller that is handed out keeps no move out of `Good` that answers the step, the
/// environment's moves included. A mode whose controller the check refuses answers `unknown`,
/// never otherwise, and with no mode named one of them passes, unless the guard has a condition
/// on the state (`req_cur`, `forb_cur`).
#[test]
fn x1538_a_controller_for_a_filtered_box_answers_the_environment_too() {
    let modes = [
        None,
        Some(ControllerMode::Projection),
        Some(ControllerMode::Functional),
        Some(ControllerMode::Permissive),
        Some(ControllerMode::SignatureMemory),
        Some(ControllerMode::ProductGame),
        Some(ControllerMode::ParityGame),
    ];
    let mut answers: BTreeMap<String, usize> = BTreeMap::new();
    for filter in &FILTERS[1..] {
        let objective = |more| {
            let text = format!("[({})] p", guard(filter, "ctrl = controllable", more));
            parser::parse(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"))
        };
        let (step, bounded) = (objective(""), objective("steps <= 2"));
        // For the environment two targets are enough: one in `p` with `w`, one in neither.
        for bits in (0..1u32 << 12).filter(|b| b & 0b0110 == 0) {
            let (clts, env) = model(bits, true);
            let context = Context::builder()
                .register_clts("P", clts)
                .finish_with_checks()
                .expect("a context");
            let expected = controller(bits, filter, true, true);
            // A second step asks nothing new: every target has only its own `stay`.
            let asked = modes.map(|mode| ("one step", &step, mode));
            for (name, formula, mode) in asked.into_iter().chain([("bounded", &bounded, None)]) {
                let at = format!("{bits:012b} {} {name} {mode:?}", filter.text);
                let synthesis = context
                    .synthesise_controller_with_options(
                        "P",
                        formula,
                        &env,
                        ControllerSynthesisOptions {
                            mode,
                            ..Default::default()
                        },
                    )
                    .unwrap_or_else(|e| panic!("{at}: {e}"));
                let outcome = synthesis.outcome();
                match outcome {
                    "holds" => {
                        assert!(expected, "{at}");
                        assert_eq!(
                            synthesis.diagnostics.controller_check,
                            Some(ControllerCheck::Enforces),
                            "{at}"
                        );
                    }
                    "violated" => assert!(!expected, "{at}"),
                    // A leading box with a state condition is built as part of the plant it is won
                    // on, its targets included, so no mode need find a controller there.
                    other => assert!(
                        expected && (mode.is_some() || filter.text.contains("_cur")),
                        "{at}: {other}"
                    ),
                }
                if filter.text.contains("_cur") {
                    continue;
                }
                let name = match (name, mode) {
                    ("bounded", _) => "with a bound",
                    (_, mode) => mode.map_or("no mode named", |m| m.name()),
                };
                *answers.entry(format!("{name}: {outcome}")).or_default() += 1;
            }
        }
    }
    for name in ["no mode named", "with a bound", "parity-game"] {
        assert!(answers[&format!("{name}: holds")] > 1000, "{answers:#?}");
        assert!(
            !answers.contains_key(&format!("{name}: unknown")),
            "{answers:#?}"
        );
    }
}

/// mununu#1507 — a name no predicate has is refused in each of the four filters of a player's
/// guard, by every reader and every way of building a controller; it used to match nothing, and
/// the guard then asked nothing. The controls: the same guards over `w`, which the model has.
#[test]
fn x1507_a_name_no_predicate_has_is_refused_in_each_filter_of_a_ctrl_guard() {
    let modes = [
        None,
        Some(ControllerMode::Projection),
        Some(ControllerMode::Functional),
        Some(ControllerMode::Permissive),
        Some(ControllerMode::SignatureMemory),
        Some(ControllerMode::ProductGame),
        Some(ControllerMode::ParityGame),
    ];
    // `u` into `good_w`, `c` into `good`.
    let (clts, env) = model(0b0000_0010_0001, true);
    let context = Context::builder()
        .register_clts("P", clts.clone())
        .finish_with_checks()
        .expect("a context");
    for filter in ["req_cur", "forb_cur", "req_next", "forb_next"] {
        for player in ["controllable", "environment"] {
            for (open, close) in [("[", "]"), ("<", ">")] {
                for (name, known) in [("w", true), ("wz", false)] {
                    let text = format!("{open}(ctrl = {player}, {filter} = {{{name}}}){close} p");
                    let formula = parser::parse(&text).expect("parses");
                    let mut answers: Vec<(String, Result<(), String>)> = vec![
                        (
                            "2-valued".into(),
                            evaluate(&formula, &clts, &env)
                                .map(drop)
                                .map_err(|e| e.to_string()),
                        ),
                        (
                            "3-valued".into(),
                            evaluate_tri(&formula, &clts, &env)
                                .map(drop)
                                .map_err(|e| e.to_string()),
                        ),
                        (
                            "game".into(),
                            build_parity_game(&formula, &clts, &env)
                                .map(drop)
                                .map_err(|e| e.to_string()),
                        ),
                    ];
                    for mode in modes {
                        let synthesis = context.synthesise_controller_with_options(
                            "P",
                            &formula,
                            &env,
                            ControllerSynthesisOptions {
                                mode,
                                ..Default::default()
                            },
                        );
                        answers.push((
                            format!("synthesis {mode:?}"),
                            synthesis.map(drop).map_err(|e| e.to_string()),
                        ));
                    }
                    for (reader, answer) in answers {
                        match answer {
                            Ok(()) => assert!(known, "{reader} answers {text}"),
                            Err(why) => {
                                assert!(!known && why.contains("wz"), "{reader} on {text}: {why}")
                            }
                        }
                    }
                }
            }
        }
    }
}

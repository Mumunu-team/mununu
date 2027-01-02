//! mununu#1521 — the four operators with a `ctrl` guard mean one thing, whoever reads them.
//!
//! The maintainer's rulings: `[(ctrl = controllable)]` is mununu#1469 and mununu#1485,
//! `<(ctrl = environment)>` is its exact negation dual, `<(ctrl = controllable)>` asks for a step
//! that the controller forces, and `[(ctrl = environment)]` is the negation dual of that.
//!
//! What varies: which moves a state has (every set of edges under two labels of the environment
//! and two of the controller, each into the set or out of it, none included), the operator, and
//! who reads it (the 2-valued evaluator, the 3-valued one, the parity game, each synthesis mode
//! with the check of its controller). The law is written here once, from the rulings, and
//! shares nothing with the readers.

use mununu_core::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability, StateId};
use mununu_core::context::{
    ControllerCheck, ControllerMode, ControllerSynthesisOptions, SynthesisSurface,
};
use mununu_core::context_dsl::{self, realize::realize};
use mununu_core::mu_calculus::evaluator::{Environment, evaluate, evaluate_tri};
use mununu_core::mu_calculus::invert::invert;
use mununu_core::mu_calculus::parity_game::{Player, Position, build_parity_game, solve};
use mununu_core::mu_calculus::{Formula, parser};
use std::collections::BTreeMap;

type Model = Clts<DefaultStateIdx, DefaultLabelIdx>;

/// The labels of a one-step model: the environment's two, then the controller's two.
const LABELS: [&str; 4] = ["u", "v", "c", "d"];

/// Bit `2 * label + target` of `bits` is an edge of `s0`: target 0 is the state where `p` holds,
/// target 1 the one where it does not.
fn edge(bits: u32, label: usize, target: usize) -> bool {
    bits >> (2 * label + target) & 1 == 1
}

fn has(bits: u32, label: usize) -> bool {
    edge(bits, label, 0) || edge(bits, label, 1)
}

/// `[(ctrl = controllable)]` into the target: every environment move leads there, and the
/// controller has no label, or one that only leads there, or a move of the environment to
/// wait for.
fn controller_box(bits: u32, target: usize) -> bool {
    let only = |label: usize| has(bits, label) && !edge(bits, label, 1 - target);
    !edge(bits, 0, 1 - target)
        && !edge(bits, 1, 1 - target)
        && ((!has(bits, 2) && !has(bits, 3)) || only(2) || only(3) || has(bits, 0) || has(bits, 1))
}

/// `<(ctrl = controllable)>` into the target: every environment move leads there, and the step
/// is taken, by a label that only leads there, or by the environment where the controller has
/// none.
fn controller_diamond(bits: u32, target: usize) -> bool {
    let only = |label: usize| has(bits, label) && !edge(bits, label, 1 - target);
    !edge(bits, 0, 1 - target)
        && !edge(bits, 1, 1 - target)
        && (only(2)
            || only(3)
            || (!has(bits, 2) && !has(bits, 3) && (has(bits, 0) || has(bits, 1))))
}

fn one_step(bits: u32) -> (Model, Environment) {
    let mut b = Model::builder();
    let ids: Vec<StateId<DefaultStateIdx>> = ["s0", "good", "bad"]
        .into_iter()
        .map(|s| b.state_id_or_insert(s).expect("a state"))
        .collect();
    b.initial("s0");
    for (label, name) in LABELS.into_iter().enumerate() {
        let l = b.labels().intern([name]).expect("a label");
        let owner = if label < 2 {
            LabelControllability::Uncontrollable
        } else {
            LabelControllability::Controllable
        };
        b.set_label_controllability(l, owner);
        for target in 0..2 {
            if edge(bits, label, target) {
                b.transition_ids(ids[0], &[l], ids[1 + target]);
            }
        }
    }
    let env = Environment::new(3).with_predicate("p", [false, true, false].into_iter().collect());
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

/// Every one-step model, every operator, into `p` and into `!p`: each reader gives the answer of
/// the law, and the two duality laws hold in each. Before mununu#1521 the 2-valued evaluator,
/// the 3-valued one and the game gave `<(ctrl = environment)>` three readings that missed the
/// law on 30, 14 and 8 of the 256 models, and disagreed on `<(ctrl = controllable)>` on up to
/// 145.
#[test]
fn x1521_every_reader_gives_the_four_operators_one_meaning() {
    type Law = fn(u32, usize) -> bool;
    let environment_diamond: Law = |bits, target| !controller_box(bits, 1 - target);
    let environment_box: Law = |bits, target| !controller_diamond(bits, 1 - target);
    let operators: [(&str, &str, Law); 4] = [
        (
            "[(ctrl = controllable)]",
            "<(ctrl = environment)>",
            controller_box,
        ),
        (
            "<(ctrl = controllable)>",
            "[(ctrl = environment)]",
            controller_diamond,
        ),
        (
            "<(ctrl = environment)>",
            "[(ctrl = controllable)]",
            environment_diamond,
        ),
        (
            "[(ctrl = environment)]",
            "<(ctrl = controllable)>",
            environment_box,
        ),
    ];
    let mut misses: BTreeMap<String, usize> = BTreeMap::new();
    for (operator, dual, law) in operators {
        let mut holds = 0;
        for (target, into, out) in [(0, "p", "(! p)"), (1, "(! p)", "p")] {
            let formula = parser::parse(&format!("{operator} {into}")).unwrap();
            let negated_dual = parser::parse(&format!("! ({dual} {out})")).unwrap();
            let inverted = invert(&formula).unwrap();
            for bits in 0..256u32 {
                let expected = law(bits, target);
                holds += usize::from(expected);
                let (clts, env) = one_step(bits);
                let mut miss = |reader: &str, answer: bool, expected: bool| {
                    *misses
                        .entry(format!("{operator} {into}: {reader}"))
                        .or_default() += usize::from(answer != expected);
                };
                for (name, formula, expected) in [
                    ("", &formula, expected),
                    (", the dual negated", &negated_dual, expected),
                    (", inverted", &inverted, !expected),
                ] {
                    let two = evaluate(formula, &clts, &env).unwrap()[0];
                    let three = evaluate_tri(formula, &clts, &env).unwrap();
                    miss(&format!("2-valued{name}"), two, expected);
                    miss(
                        &format!("3-valued, surely{name}"),
                        three.must_true()[0],
                        expected,
                    );
                    miss(
                        &format!("3-valued, possibly{name}"),
                        three.may_true()[0],
                        expected,
                    );
                    miss(
                        &format!("game{name}"),
                        eve_wins(formula, &clts, &env),
                        expected,
                    );
                }
            }
        }
        assert!(holds > 20 && holds < 492, "{operator}: {holds}");
    }
    misses.retain(|_, n| *n > 0);
    assert!(
        misses.is_empty(),
        "models of 256 read otherwise: {misses:#?}"
    );
}

fn document(bits: u32, body: &str) -> String {
    let mut edges = String::new();
    for (label, name) in LABELS.iter().enumerate() {
        for (target, state) in ["Goal", "Trap"].into_iter().enumerate() {
            if edge(bits, label, target) {
                edges += &format!("transition Start -> {state} on label {name};\n");
            }
        }
    }
    format!(
        "context one_step {{
            alphabet {{ label u; label v; label c; label d; label stay; }}
            automata {{ automaton P {{
                controllable {{ label c; label d; }}
                states {{ state Start initial; state Goal; state Trap; }}
                transitions {{
                    {edges}
                    transition Goal -> Goal on label stay;
                    transition Trap -> Trap on label stay;
                }}
            }} }}
            mu_formulas {{ formula objective {{ over P; body = {body}; }} }}
        }}"
    )
}

/// `context synth` on every one-step plant, in every mode: realizable exactly where the
/// controller can force the step, and the controller it then hands out is checked and takes the
/// step. Two objectives: the step alone, and reaching the goal by such steps. `may_disable_all`
/// changes nothing, because a stopped plant takes no step.
///
/// Until mununu#1521 the modes disagreed (mununu#1490: the game read the diamond as the box) and
/// the controller of such an objective was not checked.
#[test]
fn x1521_a_controller_for_a_diamond_takes_the_step() {
    let modes = [
        None,
        Some(ControllerMode::Projection),
        Some(ControllerMode::Functional),
        Some(ControllerMode::Permissive),
        Some(ControllerMode::SignatureMemory),
        Some(ControllerMode::ProductGame),
        Some(ControllerMode::ParityGame),
    ];
    let mut realizable = 0;
    for body in [
        "<(ctrl = controllable)> Goal",
        "mu X. (Goal || <(ctrl = controllable)> X)",
    ] {
        for bits in 0..256u32 {
            let src = document(bits, body);
            let doc = context_dsl::parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let r = realize(&doc, &[]).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let env = r.environment_for("P");
            let expected = controller_diamond(bits, 0);
            realizable += usize::from(expected);
            for mode in modes {
                for may_disable_all in [false, true] {
                    // These two refuse the option, for any objective and for a reachability.
                    let refused = may_disable_all
                        && (mode == Some(ControllerMode::ParityGame)
                            || (mode == Some(ControllerMode::ProductGame)
                                && body.starts_with("mu")));
                    if refused {
                        continue;
                    }
                    let at = format!("{bits:08b} {body} {mode:?} {may_disable_all}");
                    let synthesis = r
                        .context
                        .synthesise_controller_with_options(
                            "P",
                            r.formulas["objective"].objective_for_synthesis(),
                            &env,
                            ControllerSynthesisOptions {
                                mode,
                                may_disable_all,
                                surface: SynthesisSurface::Cli,
                                ..Default::default()
                            },
                        )
                        .unwrap_or_else(|e| panic!("{at}: {e}"));
                    let outcome = if expected { "holds" } else { "violated" };
                    assert_eq!(synthesis.outcome(), outcome, "{at}");
                    if expected {
                        assert_eq!(
                            synthesis.diagnostics.controller_check,
                            Some(ControllerCheck::Enforces),
                            "{at}"
                        );
                    }
                }
            }
        }
    }
    assert!(realizable > 40, "{realizable}");
}

//! mununu#1519 — a step bound is the step repeated, for every kind of step.
//!
//! `<(steps <= N)>` and `[(steps <= N)]` were decided by a second evaluator beside the one of
//! the unbounded step, and the two had drifted: in a state with a move of the environment the
//! plain diamond asked every transition of a label to reach the target, where `<>` asks for one.
//!
//! What varies: the kind, `ctrl`, the guard's filters, the bound, 2- or 3-valued, and what a
//! state's edges are (the owner of the label, several targets under one label, may-only and
//! hyper-must edges, none at all). Each is compared with the formula that writes the steps out.

use mununu_core::clts::{
    Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability, TransitionModality, Tristate,
};
use mununu_core::mu_calculus::evaluator::{Environment, evaluate, evaluate_tri};
use mununu_core::mu_calculus::parity_game::{Player, Position, build_parity_game, solve};
use mununu_core::mu_calculus::parser;
use std::collections::BTreeSet;

type Model = Clts<DefaultStateIdx, DefaultLabelIdx>;

/// A small fixed generator (splitmix64): the same models on every host.
struct Draw(u64);

impl Draw {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % below
    }
}

const STATES: usize = 4;

/// What one drawn model is: its edges, and the same sets for the two evaluators.
struct Drawn {
    clts: Model,
    env: Environment,
    edges: Vec<(usize, usize)>,
    p: [bool; STATES],
}

/// A drawn model. `sharp`: every edge a must-edge with one target and `p` decided, so that the
/// 2-valued reading is the whole of it. Otherwise may-only edges, hyper-must edges beside the
/// may edges to their members, and states where `p` is undecided occur too.
fn draw_model(draw: &mut Draw, sharp: bool) -> Drawn {
    let mut b = Model::builder();
    let ids: Vec<_> = (0..STATES)
        .map(|s| b.state_id_or_insert(format!("s{s}")).expect("a state"))
        .collect();
    b.initial("s0");
    let mut labels = Vec::new();
    for (name, owner) in [
        ("u", LabelControllability::Uncontrollable),
        ("v", LabelControllability::Uncontrollable),
        ("c", LabelControllability::Controllable),
        ("d", LabelControllability::Controllable),
    ] {
        let l = b.labels().intern([name]).expect("a label");
        b.set_label_controllability(l, owner);
        labels.push(l);
    }
    let mut edges = Vec::new();
    for from in 0..STATES {
        for label in &labels {
            for to in 0..STATES {
                if draw.next(5) != 0 {
                    continue;
                }
                edges.push((from, to));
                match draw.next(4) {
                    1 if !sharp => {
                        let may = TransitionModality::MayOnly;
                        b.transition_ids_with_modality(ids[from], &[*label], ids[to], may);
                    }
                    2 if !sharp => {
                        let other = (to + 1) % STATES;
                        for member in [to, other] {
                            let may = TransitionModality::MayOnly;
                            b.transition_ids_with_modality(ids[from], &[*label], ids[member], may);
                        }
                        let hyper = TransitionModality::must_hyper(
                            [ids[to], ids[other]].into_iter().collect(),
                        );
                        b.transition_ids_with_modality(ids[from], &[*label], ids[to], hyper);
                    }
                    _ => {
                        b.transition_ids(ids[from], &[*label], ids[to]);
                    }
                }
            }
        }
    }
    for id in ids.iter().skip(1).step_by(2) {
        b.with_variables_for_state(*id, ["w"]);
    }
    let mut p = [false; STATES];
    for s in 0..STATES {
        p[s] = draw.next(3) == 0;
        if !sharp {
            let value = match (p[s], draw.next(3)) {
                (_, 0) => Tristate::KleeneBot,
                (true, _) => Tristate::KleeneT,
                (false, _) => Tristate::KleeneF,
            };
            b.with_3valued_predicate(ids[s], "p".to_string(), value);
        }
    }
    let mut env = Environment::new(STATES);
    if sharp {
        env = env.with_predicate("p", p.iter().copied().collect());
    }
    Drawn {
        clts: b.build().expect("a model"),
        env,
        edges,
        p,
    }
}

/// The guard filters, `ctrl` and the bound apart.
const FILTERS: [&str; 7] = [
    "",
    "labels = {c}",
    "labels = {u, d}",
    "req_cur = {w}",
    "forb_cur = {w}",
    "req_next = {w}",
    "labels = {u, c}, forb_next = {w}",
];
const CONTROLS: [&str; 3] = ["", "ctrl = controllable", "ctrl = environment"];

fn modality(open: &str, close: &str, parts: [&str; 3]) -> String {
    let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        format!("{open}{close}")
    } else {
        format!("{open}({}){close}", parts.join(", "))
    }
}

/// `D_1 = <> p`, `D_{k+1} = <> (p || D_k)`; `[]` with `&&`.
fn written_out(step: &str, join: &str, bound: u32) -> String {
    (1..bound).fold(format!("{step} p"), |inner, _| {
        format!("{step} (p {join} ({inner}))")
    })
}

/// A bound of N is the formula with the N steps written out, and a bound of 1 is the step: on
/// every model, every kind, `ctrl` and filter, 2-valued and 3-valued. A bound past the number
/// of states adds nothing to one that reaches it.
#[test]
fn x1519_a_step_bound_is_the_step_repeated() {
    let mut draw = Draw(1519);
    let models: Vec<(bool, Drawn)> = (0..160)
        .map(|i| (i % 2 == 0, draw_model(&mut draw, i % 2 == 0)))
        .collect();
    for (open, close, join) in [("<", ">", "||"), ("[", "]", "&&")] {
        for ctrl in CONTROLS {
            for filter in FILTERS {
                let step = modality(open, close, [filter, ctrl, ""]);
                // Which of the three answers the row gives somewhere, over all bounds.
                let mut answers = BTreeSet::new();
                for (bound, text_bound) in [(1, 1), (2, 2), (3, 3), (4, 4), (5, 1_000_000)] {
                    let steps = format!("steps <= {text_bound}");
                    let bounded = format!("{} p", modality(open, close, [filter, ctrl, &steps]));
                    let unfolded = written_out(&step, join, bound);
                    let (b, u) = (
                        parser::parse(&bounded).unwrap_or_else(|e| panic!("{bounded}: {e}")),
                        parser::parse(&unfolded).unwrap_or_else(|e| panic!("{unfolded}: {e}")),
                    );
                    for (i, (sharp, m)) in models.iter().enumerate() {
                        if *sharp {
                            assert_eq!(
                                evaluate(&b, &m.clts, &m.env).unwrap(),
                                evaluate(&u, &m.clts, &m.env).unwrap(),
                                "2-valued: `{bounded}` is not `{unfolded}` on model {i}"
                            );
                        }
                        let (b, u) = (
                            evaluate_tri(&b, &m.clts, &m.env).unwrap(),
                            evaluate_tri(&u, &m.clts, &m.env).unwrap(),
                        );
                        for s in 0..STATES {
                            let verdict = b.verdict_at(s);
                            assert_eq!(
                                verdict,
                                u.verdict_at(s),
                                "3-valued: `{bounded}` is not `{unfolded}` at s{s} of model {i}"
                            );
                            answers.insert(format!("{verdict:?}"));
                        }
                    }
                }
                assert_eq!(answers.len(), 3, "`{step}` gives only {answers:?}");
            }
        }
    }
}

/// The plain bounded operators against a walk of the edges that shares nothing with the
/// evaluator: `<(steps <= N)> p` says a path of 1 to N edges ends in `p`, `[(steps <= N)] p`
/// that every such path does. Zero edges count for neither: `p` at the state itself does not
/// make the diamond true, nor its absence the box false.
#[test]
fn x1519_the_plain_bounded_operators_walk_one_to_n_edges() {
    let mut draw = Draw(2027);
    let (mut only_here, mut only_elsewhere) = (0, 0);
    for i in 0..400 {
        let m = draw_model(&mut draw, true);
        for bound in 1..=4u32 {
            let set = |text: String| {
                evaluate(&parser::parse(&text).unwrap(), &m.clts, &m.env).expect("it evaluates")
            };
            let (diamond, boxed) = (
                set(format!("<(steps <= {bound})> p")),
                set(format!("[(steps <= {bound})] p")),
            );
            for s in 0..STATES {
                let mut at = BTreeSet::from([s]);
                let mut ends = BTreeSet::new();
                for _ in 0..bound {
                    at = m
                        .edges
                        .iter()
                        .filter(|(from, _)| at.contains(from))
                        .map(|(_, to)| *to)
                        .collect();
                    ends.extend(at.iter().copied());
                }
                assert_eq!(
                    diamond[s],
                    ends.iter().any(|e| m.p[*e]),
                    "<(steps <= {bound})> p at s{s} of model {i}"
                );
                assert_eq!(
                    boxed[s],
                    ends.iter().all(|e| m.p[*e]),
                    "[(steps <= {bound})] p at s{s} of model {i}"
                );
                only_here += usize::from(m.p[s] && !diamond[s]);
                only_elsewhere += usize::from(!m.p[s] && boxed[s]);
            }
        }
    }
    assert!(only_here > 0 && only_elsewhere > 0);
}

/// `steps <= 0` takes no step: `p` here, in both modalities and both evaluators, where the
/// guard's own state filter holds; false under a label or a next-state filter.
#[test]
fn x1519_a_bound_of_zero_reads_the_state_itself() {
    let mut draw = Draw(0);
    for _ in 0..40 {
        let m = draw_model(&mut draw, true);
        for (open, close) in [("<", ">"), ("[", "]")] {
            for ctrl in CONTROLS {
                for (filter, holds_at) in [
                    ("", (|_| true) as fn(usize) -> bool),
                    ("req_cur = {w}", |s| s % 2 == 1),
                    ("forb_cur = {w}", |s| s % 2 == 0),
                    ("labels = {c}", |_| false),
                    ("req_next = {w}", |_| false),
                ] {
                    let text = format!("{} p", modality(open, close, [filter, ctrl, "steps <= 0"]));
                    let f = parser::parse(&text).unwrap();
                    let two = evaluate(&f, &m.clts, &m.env).unwrap();
                    let three = evaluate_tri(&f, &m.clts, &m.env).unwrap();
                    for s in 0..STATES {
                        let expected = m.p[s] && holds_at(s);
                        assert_eq!(two[s], expected, "{text} at s{s}");
                        assert_eq!(three.may_true()[s], expected, "{text} at s{s}");
                        assert_eq!(three.must_true()[s], expected, "{text} at s{s}");
                    }
                }
            }
        }
    }
}

/// On a model where every edge is a must-edge and `p` is decided there is nothing to withhold:
/// the 3-valued answer is the 2-valued one, for both kinds and both players, with the filters of
/// a guard and the bounds too. Until mununu#1519 the two read the controllable box differently,
/// and until mununu#1521 the other three.
#[test]
fn x1519_the_two_evaluators_read_one_ctrl_step() {
    let mut draw = Draw(1469);
    for i in 0..400 {
        let m = draw_model(&mut draw, true);
        for (open, close) in [("<", ">"), ("[", "]")] {
            for ctrl in &CONTROLS[1..] {
                for bound in ["", "steps <= 1", "steps <= 3"] {
                    for filter in FILTERS {
                        let text = format!("{} p", modality(open, close, [filter, ctrl, bound]));
                        let f = parser::parse(&text).unwrap();
                        let two = evaluate(&f, &m.clts, &m.env).unwrap();
                        let three = evaluate_tri(&f, &m.clts, &m.env).unwrap();
                        assert_eq!(*three.must_true(), two, "{text}: model {i}");
                        assert_eq!(*three.may_true(), two, "{text}: model {i}");
                    }
                }
            }
        }
    }
}

/// The parity game, which `context synth --controller-mode parity-game` solves, plays one step
/// at a time and did not read the bound: `steps <= 2` was played as one step, `steps <= 0` as
/// one too. Its winner at the initial state is the evaluator's answer there.
#[test]
fn x1519_the_parity_game_reads_the_step_bound() {
    let mut draw = Draw(1420);
    let (mut won, mut lost) = (0, 0);
    for i in 0..200 {
        let m = draw_model(&mut draw, true);
        for (open, close) in [("<", ">"), ("[", "]")] {
            for filter in FILTERS {
                for bound in [0, 1, 2, 3, 1_000_000] {
                    let steps = format!("steps <= {bound}");
                    for row in CONTROLS.map(|c| modality(open, close, [filter, c, &steps])) {
                        for text in [
                            format!("{row} p"),
                            format!("nu X. ((p || {row} X) && [] X)"),
                        ] {
                            let f = parser::parse(&text).unwrap();
                            let expected = evaluate(&f, &m.clts, &m.env).unwrap()[0];
                            let game = build_parity_game(&f, &m.clts, &m.env).expect("a game");
                            let root = game.position_idx[&Position {
                                state: 0,
                                node: game.formula.root(),
                                choice: 0,
                            }];
                            let eve = solve(&game).winner[root] == Player::Eve;
                            assert_eq!(eve, expected, "{text}: model {i}");
                            won += usize::from(eve);
                            lost += usize::from(!eve);
                        }
                    }
                }
            }
        }
    }
    assert!(won > 1000 && lost > 1000, "{won} won, {lost} lost");
}

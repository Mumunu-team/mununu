//! mununu#1517 — `invert(f)` is the complement of `f`, measured on models rather than read off
//! the shape of the result.
//!
//! What varies: the kind of node, what it stands under (nothing, one `!`, two), and whether a
//! `!` is between a fixpoint and its variable. The evaluator is the oracle: both formulas are
//! evaluated on every model and the two sets must partition its states.

use mununu_core::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability};
use mununu_core::mu_calculus::evaluator::{Environment, evaluate, evaluate_tri};
use mununu_core::mu_calculus::invert::invert;
use mununu_core::mu_calculus::{Formula, Node, parser};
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

/// The labels: two the environment owns, two the controller owns.
const LABELS: [(&str, LabelControllability); 4] = [
    ("u", LabelControllability::Uncontrollable),
    ("v", LabelControllability::Uncontrollable),
    ("c", LabelControllability::Controllable),
    ("d", LabelControllability::Controllable),
];

/// A model with the given `(source, label, target)` edges; the variable `w` is set in every
/// odd state.
fn model(states: usize, edges: &[(usize, usize, usize)]) -> Model {
    let mut b = Model::builder();
    let ids: Vec<_> = (0..states)
        .map(|s| b.state_id_or_insert(format!("s{s}")).expect("a state"))
        .collect();
    b.initial("s0");
    let labels: Vec<_> = LABELS
        .iter()
        .map(|(name, owner)| {
            let l = b.labels().intern([*name]).expect("a label");
            b.set_label_controllability(l, *owner);
            l
        })
        .collect();
    for (from, label, to) in edges {
        b.transition_ids(ids[*from], &[labels[*label]], ids[*to]);
    }
    for id in ids.iter().skip(1).step_by(2) {
        b.with_variables_for_state(*id, ["w"]);
    }
    b.build().expect("a model")
}

fn set_of(states: usize, holds: impl Fn(usize) -> bool) -> bitvec::vec::BitVec<usize> {
    (0..states).map(holds).collect()
}

/// Random models: each edge present with probability 1/4, `p` and `q` random sets. Deadlocks
/// and states with several targets under one label both occur.
fn models(count: usize) -> Vec<(Model, Environment)> {
    let mut draw = Draw(1517);
    (0..count)
        .map(|_| {
            let mut edges = Vec::new();
            for from in 0..STATES {
                for label in 0..LABELS.len() {
                    for to in 0..STATES {
                        if draw.next(4) == 0 {
                            edges.push((from, label, to));
                        }
                    }
                }
            }
            let (p, q) = (draw.next(1 << STATES), draw.next(1 << STATES));
            let env = Environment::new(STATES)
                .with_predicate("p", set_of(STATES, |s| p >> s & 1 == 1))
                .with_predicate("q", set_of(STATES, |s| q >> s & 1 == 1));
            (model(STATES, &edges), env)
        })
        .collect()
}

/// The states where `formula` and its negation give the same answer: empty when the negation is
/// the complement.
fn overlap(formula: &Formula, clts: &Model, env: &Environment) -> Vec<usize> {
    let negation = invert(formula).expect("a monotone formula");
    let (f, n) = (
        evaluate(formula, clts, env).expect("the formula evaluates"),
        evaluate(&negation, clts, env).expect("the negation evaluates"),
    );
    (0..clts.state_count()).filter(|s| f[*s] == n[*s]).collect()
}

/// The kind of a node, one word each. No wildcard: a new kind fails to compile here, and its
/// word is then missing from the table below.
fn kind(node: &Node) -> &'static str {
    match node {
        Node::True => "true",
        Node::False => "false",
        Node::Predicate(_) => "predicate",
        Node::Variable(_) => "variable",
        Node::Not(_) => "not",
        Node::And(..) => "and",
        Node::Or(..) => "or",
        Node::Modal { .. } => "modal",
        Node::Mu { .. } => "mu",
        Node::Nu { .. } => "nu",
    }
}

const KINDS: [&str; 10] = [
    "true",
    "false",
    "predicate",
    "variable",
    "not",
    "and",
    "or",
    "modal",
    "mu",
    "nu",
];

/// Every kind of node, each guard but `ctrl` (the last test here) and `steps` (the bounded box
/// and diamond are not complements of each other, with or without a `!`: open), and each place a `!` can stand in beside it.
const FORMULAS: &[&str] = &[
    "true",
    "false",
    "p",
    "! p",
    "p && q",
    "! p && q",
    "! p && ! q",
    "! p && p",
    "p || q",
    "! p || ! q",
    "! (p && ! q) || q",
    "[] p",
    "<> p",
    "[] (! p)",
    "<> (! p)",
    "[(labels = {c})] p",
    "<(labels = {u})> (! p)",
    "[(req_cur = {w})] p",
    "<(forb_cur = {w})> (! p)",
    "[(req_next = {w})] (! p)",
    "<(labels = {u}, forb_next = {w})> p",
    "[] false",
    "<> true",
    "<(steps <= 2)> p",
    "[(steps <= 2)] (! p)",
    "<(labels = {u}, steps <= 3)> p",
    "[(steps <= 0)] p",
    // reachability, invariance and their `!` twins
    "mu X. (p || <> X)",
    "mu X. (! p || <> X)",
    "mu X. ((! p && ! q) || [] X)",
    "nu X. (! p && [] X)",
    "nu X. (p && <> X)",
    "nu X. ((! p || q) && [] X)",
    // a `!` between the fixpoint and its variable, in pairs
    "mu X. (p || ! (! X))",
    "mu X. (p || ! ([] (! X)))",
    "nu X. ! (p || <> (! X))",
    "mu X. ! (! p && ! (<> X))",
    "nu X. (! (! (p && [] X)))",
    // a fixpoint under a `!`, beside an open variable or not
    "! (mu X. (p || <> X)) || q",
    "nu X. ((! (mu Y. (p || <> Y))) && [] X)",
    "nu X. (mu Y. ((! p && <> X) || <> Y))",
    "mu X. (nu Y. ((! p || [] X) && [] Y))",
    "nu X. ! (nu Y. ((! p || <> (! X)) && <> Y))",
    "mu X. (q || ! (nu Y. ((! X) && p && [] Y)))",
    // a variable bound twice
    "mu X. (p || <> (nu X. (! q && [] X)) || <> X)",
];

/// The negation holds exactly where the formula does not: each row alone, under `!` and under
/// `! !`, on every model; and the 3-valued evaluation swaps its two definite answers.
#[test]
fn x1517_the_negation_is_the_complement_of_the_formula() {
    let models = models(300);
    let mut seen = BTreeSet::new();
    for row in FORMULAS {
        for text in [
            row.to_string(),
            format!("! ({row})"),
            format!("! (! ({row}))"),
        ] {
            let formula = parser::parse(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
            let negation = invert(&formula).unwrap_or_else(|e| panic!("{text}: {e}"));
            seen.extend(formula.nodes().iter().map(kind));
            let mut both_answers = BTreeSet::new();
            for (i, (clts, env)) in models.iter().enumerate() {
                let same = overlap(&formula, clts, env);
                assert!(
                    same.is_empty(),
                    "{text}: model {i}: the formula and its negation agree at {same:?}"
                );
                both_answers.extend(evaluate(&formula, clts, env).unwrap());
                let (f, n) = (
                    evaluate_tri(&formula, clts, env).expect("3-valued"),
                    evaluate_tri(&negation, clts, env).expect("3-valued"),
                );
                let f = !f;
                for s in 0..STATES {
                    assert_eq!(f.verdict_at(s), n.verdict_at(s), "{text}: model {i}");
                }
            }
            // A row that is the same everywhere measures nothing; only these are meant to be.
            let constant = ["true", "false", "! p && p"].contains(row);
            assert_eq!(both_answers.len(), if constant { 1 } else { 2 }, "{text}");
        }
    }
    assert_eq!(seen, BTreeSet::from(KINDS), "a kind of node no row has");
}

/// A random monotone formula. `scope` holds the open variables with the polarity of their
/// binder; `negated` is the polarity here.
fn formula_text(
    draw: &mut Draw,
    depth: u32,
    negated: bool,
    scope: &mut Vec<(String, bool)>,
) -> String {
    if depth == 0 {
        let usable: Vec<&String> = scope
            .iter()
            .filter(|(_, at)| *at == negated)
            .map(|(name, _)| name)
            .collect();
        let pick = draw.next(4 + 3 * usable.len() as u64) as usize;
        return match pick {
            0 | 1 => "p".to_string(),
            2 | 3 => "q".to_string(),
            n => usable[(n - 4) / 3].clone(),
        };
    }
    let mut sub =
        |draw: &mut Draw, flip: bool| formula_text(draw, depth - 1, negated ^ flip, scope);
    match draw.next(8) {
        0 | 1 => format!("! ({})", sub(draw, true)),
        2 => format!("({}) && ({})", sub(draw, false), sub(draw, false)),
        3 => format!("({}) || ({})", sub(draw, false), sub(draw, false)),
        4 => format!("[] ({})", sub(draw, false)),
        5 => format!("<> ({})", sub(draw, false)),
        n => {
            let name = format!("X{}", scope.len());
            scope.push((name.clone(), negated));
            let body = formula_text(draw, depth - 1, negated, scope);
            scope.pop();
            format!("{} {name}. ({body})", if n == 6 { "mu" } else { "nu" })
        }
    }
}

/// The same law on drawn formulas, where `!`, fixpoints and variables nest in ways the table
/// does not list.
#[test]
fn x1517_the_negation_of_a_drawn_formula_is_its_complement() {
    let models = models(12);
    let mut draw = Draw(20_270_101);
    let mut with_a_negated_subformula = 0;
    for _ in 0..1500 {
        let text = formula_text(&mut draw, 5, false, &mut Vec::new());
        let formula = parser::parse(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        with_a_negated_subformula += usize::from(text.contains('!'));
        for (i, (clts, env)) in models.iter().enumerate() {
            assert!(overlap(&formula, clts, env).is_empty(), "{text}: model {i}");
        }
    }
    assert!(with_a_negated_subformula > 750);
}

/// The one-step models: `s0` has any set of edges to `s1`, where `p` holds, and to `s2`, where
/// it does not, under each of the four labels. Bit `2 * label + target` is an edge.
fn one_step(bits: u32) -> (Model, Environment) {
    let mut edges = vec![(1, 0, 1), (2, 0, 2)];
    for label in 0..LABELS.len() {
        for target in 0..2 {
            if bits >> (2 * label + target) & 1 == 1 {
                edges.push((0, label, 1 + target));
            }
        }
    }
    let env = Environment::new(3).with_predicate("p", set_of(3, |s| s == 1));
    (model(3, &edges), env)
}

/// A formula with a controllability guard has its own law. `[(ctrl = controllable)] p` is the
/// controller's step, as the maintainer's rulings read it (mununu#1469, mununu#1485). Its
/// complement is the environment's: a move the controller does not own leads out of `p`; or the
/// controller owns a move here, no other move remains, and each of its labels has a transition
/// out of `p`.
///
/// On every one-step model:
/// - the box is the complement of that law;
/// - a `!` above a guarded box is removed, not pushed through it (the case of mununu#1517);
/// - OPEN: the evaluator's reading of `<(ctrl = environment)>`, the formula the negation is
///   written with, is another one in 30 of the 256. It counts one controllable label that leads
///   out of `p` as a win for the environment, and a state with no controllable move as won. The
///   environment's region of a game formula is then too large. The number is here so that the
///   change which repairs the reading has to come to this test and make it 0.
#[test]
fn x1517_the_game_dual_is_the_environments_step_and_the_evaluator_reads_another() {
    let step = parser::parse("[(ctrl = controllable)] p").unwrap();
    let to_not_p = parser::parse("[(ctrl = controllable)] (! p)").unwrap();
    let negated = parser::parse("! ([(ctrl = controllable)] p)").unwrap();
    let mut read_otherwise = 0;
    for bits in 0..256u32 {
        let (clts, env) = one_step(bits);
        let edge = |label: usize, target: usize| bits >> (2 * label + target) & 1 == 1;
        let moves = |label: usize| edge(label, 0) || edge(label, 1);
        // `out` is the target the environment wants: 1 is `! p`, 0 is `p`.
        let environment_step = |out: usize| {
            (edge(0, out) || edge(1, out))
                || ((moves(2) || moves(3))
                    && !(moves(0) || moves(1))
                    && [2, 3].into_iter().all(|c| !moves(c) || edge(c, out)))
        };
        let at_s0 = |f: &Formula| evaluate(f, &clts, &env).expect("it evaluates")[0];

        assert_eq!(at_s0(&step), !environment_step(1), "{bits:08b}");
        assert_eq!(at_s0(&to_not_p), !environment_step(0), "{bits:08b}");
        assert!(
            at_s0(&invert(&negated).unwrap()) == at_s0(&step),
            "{bits:08b}"
        );
        read_otherwise += usize::from(at_s0(&invert(&step).unwrap()) != environment_step(1));
    }
    assert_eq!(read_otherwise, 30);
}

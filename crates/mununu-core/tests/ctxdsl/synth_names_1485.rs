//! mununu#1485 — an answer does not depend on identifiers.
//!
//! `context synth` answered `ltl G (F (G1))` `violated` on a plant where renaming the state
//! `G1` to `Win` gave `holds`, and `context eval` answered the same formula `holds` on a plant
//! that violates it. The translation of an `ltl` body writes μ-calculus text and names its
//! fixpoint variables `G1`, `F2`, `P2`, `GF1`, …; an atom spelled like one of them was read as
//! the variable.
//!
//! What varies: the name of each state (among them every name a translation gives a
//! variable), and the order in which states and transitions are declared. Every plant ×
//! objective is answered once under neutral names and then under each renaming and order; the
//! answers (the every-path verdict of `context eval`, and the synthesis outcome in every mode)
//! must be the same.

use mununu_core::context::{ControllerMode, ControllerSynthesisOptions, SynthesisSurface};
use mununu_core::context_dsl::{self, realize::realize};

/// A plant by roles: states are numbered, `0` is initial.
struct Plant {
    name: &'static str,
    states: usize,
    /// `(from, label, to)`.
    moves: &'static [(usize, &'static str, usize)],
    controllable: &'static [&'static str],
    /// Objectives, with `{n}` for the name of state `n`.
    objectives: &'static [&'static str],
}

const PLANTS: [Plant; 5] = [
    // The plant of the issue: the controllable `a` has a good and a bad target, `b` the good
    // one only.
    Plant {
        name: "forked label and a second label",
        states: 3,
        moves: &[
            (0, "a", 1),
            (0, "a", 2),
            (0, "b", 1),
            (1, "u1", 0),
            (2, "x", 2),
        ],
        controllable: &["a", "b"],
        objectives: &[
            "ltl G (F ({1}))",
            "ltl F ({1})",
            "ltl G (!({2}))",
            "ltl G (({0}) -> F ({1}))",
            "ltl (!({2})) U ({1})",
            "ltl (!({2})) W ({1})",
            "ltl X ({1})",
            "ltl G (F ({2}))",
            "eltl G (F ({1}))",
        ],
    },
    // The second plant of the issue: one controllable label, two targets, both good.
    Plant {
        name: "one label, two good targets",
        states: 3,
        moves: &[(0, "b", 1), (0, "b", 2), (1, "u1", 0), (2, "u2", 0)],
        controllable: &["b"],
        objectives: &[
            "ltl G (F (({1}) || ({2})))",
            "ltl G (F ({1}))",
            "ltl F (({1}) || ({2}))",
            "ltl G (({0}) -> F (({1}) || ({2})))",
        ],
    },
    // No label has two targets.
    Plant {
        name: "one target per label",
        states: 3,
        moves: &[(0, "a", 1), (0, "b", 2), (1, "u1", 0), (2, "x", 2)],
        controllable: &["a", "b"],
        objectives: &[
            "ltl G (F ({1}))",
            "ltl F ({2})",
            "ltl G (!({2}))",
            "ltl G (({0}) -> F ({1}))",
        ],
    },
    // The environment's label has two targets: nothing the controller does keeps `2` away.
    Plant {
        name: "the environment forks",
        states: 4,
        moves: &[
            (0, "a", 3),
            (3, "u1", 1),
            (3, "u1", 2),
            (1, "u2", 0),
            (2, "x", 2),
        ],
        controllable: &["a"],
        objectives: &["ltl G (F ({1}))", "ltl F ({1})", "ltl G (!({2}))"],
    },
    // Every path of the plant satisfies the recurrence: the every-path verdict is `holds`.
    Plant {
        name: "a ring",
        states: 3,
        moves: &[(0, "a", 1), (1, "u1", 2), (2, "u2", 0)],
        controllable: &["a"],
        objectives: &[
            "ltl G (F ({1}))",
            "ltl G (({0}) -> F ({2}))",
            "ltl (!({2})) U ({1})",
        ],
    },
];

/// Names a translation gives a fixpoint variable (`G1`, `F2`, `U1`, `W1`, `GF1`, `GR1`, `P2`,
/// …, and the `Z`, `Y0`, `W` of the fair reading), and names it never does.
const NAMES: [&str; 22] = [
    "G1", "G2", "F1", "F2", "F3", "U1", "U2", "W1", "W2", "GF1", "GR1", "P1", "P2", "P3", "Z",
    "Y0", "Win", "Gx", "T1", "Left", "Bad", "S0",
];

fn document(plant: &Plant, names: &[String], reversed: bool, objective: &str) -> String {
    let mut body = objective.to_owned();
    for (n, name) in names.iter().enumerate() {
        body = body.replace(&format!("{{{n}}}"), name);
    }
    let mut states: Vec<String> = (0..plant.states)
        .map(|n| {
            format!(
                "state {}{};",
                names[n],
                if n == 0 { " initial" } else { "" }
            )
        })
        .collect();
    let mut moves: Vec<String> = plant
        .moves
        .iter()
        .map(|(from, label, to)| {
            format!(
                "transition {} -> {} on label {label};",
                names[*from], names[*to]
            )
        })
        .collect();
    let mut labels: Vec<&str> = plant.moves.iter().map(|(_, label, _)| *label).collect();
    labels.sort_unstable();
    labels.dedup();
    if reversed {
        states.reverse();
        moves.reverse();
        labels.reverse();
    }
    let alphabet: String = labels.iter().map(|l| format!("label {l}; ")).collect();
    let controllable: String = plant
        .controllable
        .iter()
        .map(|l| format!("label {l}; "))
        .collect();
    format!(
        "context c1485 {{
            alphabet {{ {alphabet} }}
            automata {{ automaton P {{
                controllable {{ {controllable} }}
                states {{ {} }}
                transitions {{ {} }}
            }} }}
            mu_formulas {{ formula objective {{ over P; body = {body}; }} }}
        }}",
        states.join(" "),
        moves.join(" ")
    )
}

/// The answers for one document: the every-path verdict, then the synthesis outcome with no
/// mode named and in each mode.
fn answers(src: &str) -> Vec<String> {
    let doc = context_dsl::parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let r = realize(&doc, &[]).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let env = r.environment_for("P");
    let rf = &r.formulas["objective"];
    let plant = r.context.clts("P").expect("the plant");
    let holds = r
        .context
        .evaluate_mu("P", &rf.formula, &env, None)
        .unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let every_path = plant
        .initial_states()
        .iter()
        .all(|s| holds.get(s.index()).is_some_and(|bit| *bit));
    let mut out = vec![format!(
        "eval={}",
        if every_path { "holds" } else { "violated" }
    )];
    let modes = [
        None,
        Some(ControllerMode::Projection),
        Some(ControllerMode::Functional),
        Some(ControllerMode::Permissive),
        Some(ControllerMode::SignatureMemory),
        Some(ControllerMode::ProductGame),
        Some(ControllerMode::ParityGame),
    ];
    for may_disable_all in [false, true] {
        for mode in modes {
            let at = format!(
                "{}{}",
                mode.map_or("default", ControllerMode::name),
                if may_disable_all { "+mda" } else { "" }
            );
            let outcome = match r.context.synthesise_controller_with_options(
                "P",
                rf.objective_for_synthesis(),
                &env,
                ControllerSynthesisOptions {
                    mode,
                    may_disable_all,
                    surface: SynthesisSurface::Cli,
                    ..Default::default()
                },
            ) {
                Ok(synthesis) => format!(
                    "{}/{}",
                    synthesis.outcome(),
                    synthesis
                        .diagnostics
                        .controller_check
                        .as_ref()
                        .map_or("-", |check| check.name())
                ),
                Err(_) => "refused".to_owned(),
            };
            out.push(format!("{at}={outcome}"));
        }
    }
    out
}

/// mununu#1485 — the same plant and objective under every name and declaration order give
/// the same answers.
#[test]
fn x1485_an_answer_does_not_depend_on_the_names_of_the_states() {
    let mut differing: Vec<String> = Vec::new();
    let mut variants = 0usize;
    for plant in &PLANTS {
        let neutral: Vec<String> = (0..plant.states).map(|n| format!("Q{n}q")).collect();
        for objective in plant.objectives {
            let expected = answers(&document(plant, &neutral, false, objective));
            // Not every answer is the same answer: the plants are not degenerate.
            let mut namings: Vec<Vec<String>> = vec![neutral.clone()];
            for role in 0..plant.states {
                for name in NAMES {
                    let mut names = neutral.clone();
                    names[role] = name.to_owned();
                    namings.push(names);
                }
            }
            // Every state under a name a translation uses, at once.
            for shift in 0..NAMES.len() {
                namings.push(
                    (0..plant.states)
                        .map(|n| NAMES[(shift + n) % NAMES.len()].to_owned())
                        .collect(),
                );
            }
            for names in &namings {
                for reversed in [false, true] {
                    variants += 1;
                    let src = document(plant, names, reversed, objective);
                    let found = answers(&src);
                    if found != expected {
                        let moved: Vec<String> = expected
                            .iter()
                            .zip(&found)
                            .filter(|(e, f)| e != f)
                            .map(|(e, f)| format!("{e} became {f}"))
                            .collect();
                        differing.push(format!(
                            "{} / {objective} / names {names:?} / reversed {reversed}: {}",
                            plant.name,
                            moved.join(", ")
                        ));
                    }
                }
            }
        }
    }
    assert!(variants > 2000, "{variants} variants");
    assert!(
        differing.is_empty(),
        "{} of {variants} variants answer differently from the neutral names:\n{}",
        differing.len(),
        differing
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The answers themselves, under the neutral names, for the plant and objective of the issue
/// and its neighbours: the test above compares answers, this one pins what they are.
#[test]
fn x1485_the_plant_of_the_issue_is_realizable_and_does_not_hold_on_every_path() {
    let plant = &PLANTS[0];
    for names in [
        ["S0", "G1", "Bad"],
        ["S0", "Win", "Bad"],
        ["S0", "GF1", "P2"],
    ] {
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        let found = answers(&document(plant, &names, false, "ltl G (F ({1}))"));
        // `a` may go to the bad state, so not every path of the plant; enabling `b` alone wins.
        assert_eq!(found[0], "eval=violated", "{names:?}");
        assert_eq!(found[1], "default=holds/enforces", "{names:?}");
        // The bad state is never left: no controller makes it recur... and none is claimed.
        let found = answers(&document(plant, &names, false, "ltl G (F ({2}))"));
        assert_eq!(found[0], "eval=violated", "{names:?}");
        assert_eq!(found[1], "default=violated/-", "{names:?}");
    }
}

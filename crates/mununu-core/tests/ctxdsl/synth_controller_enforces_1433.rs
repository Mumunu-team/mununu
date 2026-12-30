//! mununu#1433 — the controller `context synth` hands out is a controller for its objective, or
//! the report says it is not.
//!
//! What varies: the objective's shape × the controller mode × with and without
//! `may_disable_all`. Every cell synthesises on a small plant and then checks the controller
//! the way a user would: it is written out as an automaton, composed with the plant, and the
//! objective is model-checked over every path of the composition. The engine is the oracle;
//! the check synthesis runs on its own output (`diagnostics.controller_check`) is held to
//! agreeing with it in every cell.

use mununu_core::clts::{Clts, DefaultLabelIdx, DefaultStateIdx};
use mununu_core::context::{
    ControllerCheck, ControllerMode, ControllerSynthesis, ControllerSynthesisOptions,
    NOTE_CONTROLLER_DOES_NOT_ENFORCE, NOTE_CONTROLLER_NOT_CHECKED, SynthesisSurface,
};
use mununu_core::context_dsl::{self, RealizedContext, realize::realize};

/// The alphabet every plant below draws from.
const ALPHABET: &str = "label start; label finish; label stall; label pause; label resume; \
     label wait; label go; label skip; label tick; label bad; label back; label tock; \
     label worse; label to_t; label to_u; label step; label lback; label la; label lc; label ld; \
     label lf; label lg; label lh; label le; label lx;";

/// The plants. `Shop` is the automaton of the issue with a second way to stay away from
/// `Idle` (`Hold`, where `wait` loops): `start` is the environment's, the rest the controller's.
/// `Fork` has a first step that decides (`go` to `A1`, `skip` to `A2`, declared `skip` first).
/// `Keep` and `Sink` need the idle step: every controllable move is bad. `Trap` is the plant of
/// mununu#1427 on which the response fixpoint with a bare goal accepts the initial state and no
/// strategy wins.
const PLANTS: [Plant; 6] = [
    Plant {
        name: "Shop",
        controllable: "label finish; label stall; label pause; label resume; label wait;",
        body: "states { state Idle initial; state Work; state Stuck; state Hold; }
            transitions {
                transition Idle -> Work on label start;
                transition Work -> Stuck on label stall;
                transition Work -> Hold on label pause;
                transition Work -> Idle on label finish;
                transition Stuck -> Stuck on label stall;
                transition Hold -> Hold on label wait;
                transition Hold -> Work on label resume;
            }",
    },
    Plant {
        name: "Fork",
        controllable: "label go; label skip;",
        body: "states { state A0 initial; state A1; state A2; }
            transitions {
                transition A0 -> A2 on label skip;
                transition A0 -> A1 on label go;
                transition A1 -> A1 on label tick;
                transition A2 -> A1 on label tick;
            }",
    },
    Plant {
        name: "Keep",
        controllable: "label bad;",
        body: "states { state Ok initial; state Bad; }
            transitions {
                transition Ok -> Ok on label tick;
                transition Ok -> Bad on label bad;
                transition Bad -> Ok on label back;
            }",
    },
    Plant {
        name: "Sink",
        controllable: "label worse;",
        body: "states { state Up initial; state Down; }
            transitions {
                transition Up -> Up on label tock;
                transition Up -> Down on label worse;
                transition Down -> Down on label tock;
            }",
    },
    Plant {
        name: "Lure",
        controllable: "label lback; label la; label lc; label ld; label lf; label lg; label lh; label le;",
        body: "states { state S0 initial; state B1; state Dead; state M; state B3; state N; state N2; state B2; }
            transitions {
                transition S0 -> B1 on label la;
                transition S0 -> M on label lc;
                transition B1 -> Dead on label lx;
                transition B3 -> Dead on label lx;
                transition Dead -> Dead on label lx;
                transition M -> N on label ld;
                transition M -> B3 on label lf;
                transition M -> S0 on label lback;
                transition N -> N2 on label lg;
                transition N2 -> B2 on label lh;
                transition B2 -> S0 on label le;
            }",
    },
    Plant {
        name: "Trap",
        controllable: "label to_t; label to_u;",
        body: "states { state S initial; state T; state U; state Z; }
            transitions {
                transition S -> T on label to_t;
                transition S -> U on label to_u;
                transition T -> Z on label step;
                transition Z -> Z on label step;
                transition U -> U on label step;
            }",
    },
];

struct Plant {
    name: &'static str,
    /// The labels the controller decides.
    controllable: &'static str,
    body: &'static str,
}

fn plant(name: &str) -> &'static Plant {
    PLANTS
        .iter()
        .find(|p| p.name == name)
        .expect("a plant of the table")
}

/// The plants as CTXDSL automata. `closed_with` names the plant a controller automaton `K` is
/// composed with: there the labels the controller decides are claimed by `K` (a label is
/// controllable in one automaton), which is also what makes `K` block a move it does not take:
/// a label an automaton claims and does not offer is blocked in the composition (mununu#592).
fn plants(closed_with: Option<&str>) -> String {
    PLANTS
        .iter()
        .map(|p| {
            let claims = if closed_with == Some(p.name) {
                ""
            } else {
                p.controllable
            };
            format!(
                "        automaton {} {{\n            controllable {{ {claims} }}\n            \
                 {}\n        }}\n",
                p.name, p.body
            )
        })
        .collect()
}

const C: &str = "[(ctrl = controllable)]";

/// One objective shape: the plant, the body synthesis solves and the body model-checked over
/// every path of the closed loop (for an `ltl` body they are the same text: `context synth`
/// reads it as a game, `context eval` over every path).
struct Shape {
    name: &'static str,
    plant: &'static str,
    objective: String,
    every_path: String,
}

fn shape(name: &'static str, plant: &'static str, objective: &str, every_path: &str) -> Shape {
    Shape {
        name,
        plant,
        objective: objective.replace("C ", &format!("{C} ")),
        every_path: every_path.to_owned(),
    }
}

/// `ltl` shapes: one per entry of `ltl::universal::GAME_SHAPES`.
fn ltl(name: &'static str, plant: &'static str, body: &str) -> Shape {
    shape(name, plant, &format!("ltl {body}"), &format!("ltl {body}"))
}

/// The shapes, by the classes `Formula::property_class` tells apart (propositional, safety,
/// reachability, mixed, liveness) and by the `ltl` forms synthesis reads as a game.
fn shapes() -> Vec<Shape> {
    vec![
        // No fixpoint.
        shape("propositional", "Shop", "Idle", "Idle"),
        ltl("ltl X b", "Fork", "X A1"),
        // A greatest fixpoint only.
        ltl("ltl G b", "Shop", "G (!Stuck)"),
        ltl("ltl b W c", "Shop", "(!Stuck) W Hold"),
        ltl("ltl b R c", "Shop", "Hold R (!Stuck)"),
        shape(
            "nu, by hand",
            "Shop",
            "nu X. ((!Stuck) && C X)",
            "nu X. ((!Stuck) && [] X)",
        ),
        ltl("ltl G b, idle needed", "Keep", "G Ok"),
        // A least fixpoint only.
        ltl("ltl F b", "Shop", "F Hold"),
        ltl("ltl b U c", "Shop", "(!Stuck) U Hold"),
        ltl("ltl X F b", "Shop", "X (F Hold)"),
        ltl("ltl a || F b", "Shop", "Stuck || (F Hold)"),
        shape(
            "mu, by hand",
            "Shop",
            "mu X. (Hold || (C X && <> true))",
            "mu X. (Hold || ([] X && <> true))",
        ),
        // Both kinds, no alternation.
        shape(
            "nu && mu, by hand",
            "Shop",
            "(nu X. ((!Stuck) && C X)) && (mu Y. (Hold || (C Y && <> true)))",
            "ltl (G (!Stuck)) && (F Hold)",
        ),
        // Alternation depth 2.
        ltl("ltl G F b", "Shop", "G F Idle"),
        ltl("ltl G (a -> F b)", "Shop", "G (Work -> F Idle)"),
        ltl("ltl G F b, idle needed", "Sink", "G F Up"),
        ltl("ltl G F b, goals that lose", "Lure", "G F (B1 || B2 || B3)"),
        ltl(
            "ltl G (a -> F b), goals that lose",
            "Lure",
            "G (S0 -> F (B1 || B2 || B3))",
        ),
        shape(
            "two recurrences, by hand",
            "Shop",
            "nu Y. ((mu X1. ((Idle && C Y) || (C X1 && <> true))) \
             && (mu X2. ((Hold && C Y) || (C X2 && <> true))))",
            "ltl (G F Idle) && (G F Hold)",
        ),
        shape(
            "two reachabilities, by hand",
            "Shop",
            "(mu X. (Hold || (C X && <> true))) && (mu Y. (Stuck || (C Y && <> true)))",
            "ltl (F Hold) && (F Stuck)",
        ),
        shape(
            "GR(1), by hand",
            "Shop",
            "nu Z. (mu Y. (nu X. ((Hold && C Z) || C Y || ((!Work) && C X))))",
            "nu Z. (mu Y. (nu X. ((Hold && [] Z) || [] Y || ((!Work) && [] X))))",
        ),
        shape(
            "response with a bare goal, by hand",
            "Trap",
            "nu Y. ((!(S || Z) || (mu X. (T || (C X && <> true)))) && C Y)",
            "ltl G ((S || Z) -> F T)",
        ),
    ]
}

fn document(automata: &str, composition: &str, formulas: &str) -> String {
    format!(
        "context c1433 {{\n    alphabet {{ {ALPHABET} label idle__; }}\n    automata {{\n\
         {automata}\n    }}\n{composition}\n    mu_formulas {{\n{formulas}\n    }}\n}}\n"
    )
}

fn realized(src: &str) -> RealizedContext {
    let doc = context_dsl::parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    realize(&doc, &[]).unwrap_or_else(|e| panic!("{e:?}\n{src}"))
}

fn ident(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("k_{clean}")
}

/// The controller as a CTXDSL automaton `K` that claims the labels the controller decides
/// (`claims`), so a controllable move it does not take is blocked in the composition. A state
/// the controller idles in (`idles`, by controller state name) takes `idle__`, a label of its
/// own, so in the composition it is a step that stays in the state.
fn controller_automaton(
    controller: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    claims: &str,
    idles: &[String],
) -> String {
    let name = |s| ident(controller.state_name(s).expect("a named state"));
    let mut states = String::new();
    let mut transitions = String::new();
    for s in controller.states() {
        let initial = if controller.initial_states().contains(&s) {
            " initial"
        } else {
            ""
        };
        states.push_str(&format!("state {}{initial}; ", name(s)));
        for t in controller.outgoing(s) {
            let labels: Vec<String> = t
                .labels()
                .iter()
                .flat_map(|l| {
                    controller
                        .label_payload(*l)
                        .expect("a named label")
                        .to_vec()
                })
                .collect();
            assert_eq!(labels.len(), 1, "one label a step: {labels:?}");
            transitions.push_str(&format!(
                "transition {} -> {} on label {};\n",
                name(s),
                name(t.target()),
                labels[0]
            ));
        }
        if idles
            .iter()
            .any(|idle| idle == controller.state_name(s).expect("a named state"))
        {
            transitions.push_str(&format!(
                "transition {0} -> {0} on label idle__;\n",
                name(s)
            ));
        }
    }
    format!(
        "automaton K {{\n controllable {{ {claims} }}\n states {{ {states} }}\n \
         transitions {{\n{transitions} }}\n }}"
    )
}

/// The oracle: plant and controller composed, the objective over every path of the result.
fn closed_loop_satisfies(shape: &Shape, synthesis: &ControllerSynthesis) -> bool {
    let controller = &synthesis.controller;
    // The states the controller idles in, by the plant's own facts: the plant has a
    // controllable move there and the controller keeps none.
    let plant_doc = realized(&document(&plants(None), "", ""));
    let plant = plant_doc.context.clts(shape.plant).expect("the plant");
    let idles: Vec<String> = if synthesis.diagnostics.may_disable_all {
        controller
            .states()
            .filter(|s| {
                let name = controller.state_name(*s).expect("a named state");
                let base = name.split("__").next().expect("a plant state name");
                let plant_state = plant
                    .states()
                    .find(|p| plant.state_name(*p) == Some(base))
                    .unwrap_or_else(|| panic!("`{name}` is no plant state"));
                plant
                    .outgoing(plant_state)
                    .iter()
                    .any(|t| t.is_controllable(plant))
                    && !controller
                        .outgoing(*s)
                        .iter()
                        .any(|t| t.is_controllable(controller))
            })
            .map(|s| controller.state_name(s).expect("a named state").to_owned())
            .collect()
    } else {
        Vec::new()
    };
    let automata = format!(
        "{}\n{}",
        plants(Some(shape.plant)),
        controller_automaton(controller, self::plant(shape.plant).controllable, &idles)
    );
    let composition = format!(
        "    composition {{ asynchronous closed {{ members [{}, K]; }} }}",
        shape.plant
    );
    let formulas = format!(
        "formula every_path {{ over closed; body = {}; }}",
        shape.every_path
    );
    let r = realized(&document(&automata, &composition, &formulas));
    let rf = &r.formulas["every_path"];
    let env = r.environment_for("closed");
    let holds = r
        .context
        .evaluate_mu("closed", &rf.formula, &env, None)
        .expect("the closed loop evaluates");
    let closed = r.context.clts("closed").expect("the composition");
    closed
        .initial_states()
        .iter()
        .all(|s| holds.get(s.index()).is_some_and(|bit| *bit))
}

const MODES: [ControllerMode; 6] = [
    ControllerMode::Projection,
    ControllerMode::Functional,
    ControllerMode::Permissive,
    ControllerMode::SignatureMemory,
    ControllerMode::ProductGame,
    ControllerMode::ParityGame,
];

/// One cell of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cell {
    /// The mode refuses the request (the message).
    Refused(String),
    Unrealizable,
    /// Realizable; whether the composition satisfies the objective, what synthesis's own check
    /// said, the typed notes (kind, level, detail) and the mode that ran.
    Built {
        enforces: bool,
        check: &'static str,
        notes: Vec<(String, String, String)>,
        mode: &'static str,
    },
}

impl Cell {
    /// The cell as one letter of the recorded table.
    fn letter(&self) -> char {
        match self {
            Cell::Refused(_) => 'R',
            Cell::Unrealizable => 'U',
            Cell::Built { enforces: true, .. } => 'E',
            Cell::Built {
                enforces: false, ..
            } => 'V',
        }
    }
}

fn synthesise(
    r: &RealizedContext,
    shape: &Shape,
    mode: Option<ControllerMode>,
    idle: bool,
) -> Result<ControllerSynthesis, String> {
    let rf = &r.formulas["objective"];
    let env = r.environment_for(shape.plant);
    r.context
        .synthesise_controller_with_options(
            shape.plant,
            rf.objective_for_synthesis(),
            &env,
            ControllerSynthesisOptions {
                mode,
                may_disable_all: idle,
                surface: SynthesisSurface::Cli,
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())
}

fn cell(r: &RealizedContext, shape: &Shape, mode: Option<ControllerMode>, idle: bool) -> Cell {
    let synthesis = match synthesise(r, shape, mode, idle) {
        Err(e) => return Cell::Refused(e),
        Ok(s) => s,
    };
    assert!(synthesis.not_decided.is_none(), "{}: not read", shape.name);
    if !synthesis.realizable {
        return Cell::Unrealizable;
    }
    let check = synthesis
        .diagnostics
        .controller_check
        .as_ref()
        .map_or("absent", ControllerCheck::name);
    for note in &synthesis.diagnostics.notes {
        assert!(
            synthesis.diagnostics.messages.contains(&note.detail),
            "{}: a note's text is also a message a reader of the messages sees",
            shape.name
        );
    }
    Cell::Built {
        // The parity-game controller is a graph of game positions, not of plant states: it
        // cannot be composed with the plant by name.
        enforces: mode != Some(ControllerMode::ParityGame)
            && closed_loop_satisfies(shape, &synthesis),
        check,
        notes: synthesis
            .diagnostics
            .notes
            .iter()
            // The notes of this class; a run under `may_disable_all` also carries the note
            // that says so.
            .filter(|n| {
                [
                    NOTE_CONTROLLER_DOES_NOT_ENFORCE,
                    NOTE_CONTROLLER_NOT_CHECKED,
                ]
                .contains(&n.kind.as_str())
            })
            .map(|n| (n.kind.clone(), n.level.clone(), n.detail.clone()))
            .collect(),
        mode: synthesis.diagnostics.controller_mode.unwrap_or("absent"),
    }
}

fn objective_document(shape: &Shape) -> RealizedContext {
    realized(&document(
        &plants(None),
        "",
        &format!(
            "formula objective {{ over {}; body = {}; }}",
            shape.plant, shape.objective
        ),
    ))
}

/// The recorded table: per shape, without and with `may_disable_all`, one letter for the
/// default and one for each mode of `MODES` in order — `E` the closed loop satisfies the
/// objective, `V` it does not (and the report says so), `R` the mode refuses the request,
/// `U` the objective is unrealizable.
const TABLE: [(&str, &str, &str); 22] = [
    ("propositional", "EEEEEE", "EEEEEE"),
    ("ltl X b", "EVEVEE", "EVEVEE"),
    ("ltl G b", "EEEEEE", "EEEEEE"),
    ("ltl b W c", "EEEEEE", "EEEEEE"),
    ("ltl b R c", "EEEEEE", "EEEEEE"),
    ("nu, by hand", "EEEEEE", "EEEEEE"),
    ("ltl G b, idle needed", "UUUUUU", "EEEEEE"),
    ("ltl F b", "EVEEEE", "EVEEER"),
    ("ltl b U c", "EVEEEE", "EVEEER"),
    ("ltl X F b", "EVEEEE", "EVEEER"),
    ("ltl a || F b", "EVEEEE", "EVEEER"),
    ("mu, by hand", "EVEEEE", "EVEEER"),
    ("nu && mu, by hand", "EVEEEE", "EVEEER"),
    ("ltl G F b", "EVEEEE", "EVEEER"),
    ("ltl G (a -> F b)", "EVEEEE", "EVEEER"),
    ("ltl G F b, idle needed", "UUUUUU", "EEEEER"),
    ("ltl G F b, goals that lose", "EVEEEE", "EVEEER"),
    ("ltl G (a -> F b), goals that lose", "EVEVEE", "EVEVER"),
    ("two recurrences, by hand", "EVVVVE", "VVVVVR"),
    ("two reachabilities, by hand", "VVVVVV", "VVVVVR"),
    ("GR(1), by hand", "EVEVEE", "EVEVER"),
    ("response with a bare goal, by hand", "VVVVVV", "VVVVVR"),
];

/// The cells in which, with no mode named, no controller that enforces the objective is found:
/// the mode chosen by the objective fails the check and so does every mode tried after it.
/// Each is reported (`controller-does-not-enforce`, "no mode builds a controller …"), none is
/// silent; they are the open part of the class, recorded in `docs/defect-classes.md`
/// §`controller-does-not-enforce`:
///
/// - two least fixpoints under `may_disable_all`: the mode with one counter per goal
///   (`product-game`) refuses the idle step, and one positional choice cannot serve two goals.
/// - two reachabilities joined by `&&`: each is winnable alone, the conjunction of the two
///   winning regions is not the winning region of the conjunction (the formula is read per
///   state, a run cannot be asked to do both). No controller exists; the answer `realizable`
///   is the branching-time reading of a hand-written formula.
/// - the response with a bare goal of mununu#1427 (`Trap`): likewise no controller exists.
const OPEN_DEFAULT: [(&str, bool); 5] = [
    ("two recurrences, by hand", true),
    ("two reachabilities, by hand", false),
    ("two reachabilities, by hand", true),
    ("response with a bare goal, by hand", false),
    ("response with a bare goal, by hand", true),
];

/// mununu#1433 — the class. For every objective shape × controller mode × `may_disable_all`,
/// the controller synthesis returns is composed with the plant and the objective is
/// model-checked over every path of the composition. Every cell is one of: the closed loop
/// satisfies the objective; or the report carries the typed note `controller-does-not-enforce`
/// whose text names the mode and the flag that asks for the default; or the mode refuses the
/// request; or the objective is unrealizable. No cell hands out a violating controller in
/// silence, the check synthesis runs on its own output agrees with the composition in every
/// cell, and with no mode named an objective with a least fixpoint never gets `projection`.
#[test]
fn x1433_every_mode_enforces_the_objective_or_says_it_does_not() {
    let mut open = Vec::new();
    let mut measured = Vec::new();
    for shape in shapes() {
        let r = objective_document(&shape);
        let formula = r.formulas["objective"]
            .objective_for_synthesis()
            .formula()
            .expect("an objective synthesis reads")
            .clone();
        let least_fixpoints = formula.mu_obligations().len();
        let mut rows = Vec::new();
        for idle in [false, true] {
            // The default by the objective: the rule of the issue.
            let default = ControllerMode::default_for(&formula, idle);
            let expected_default = match (least_fixpoints, idle) {
                (0, _) => ControllerMode::Projection,
                (1, _) | (_, true) => ControllerMode::Functional,
                (_, false) => ControllerMode::ProductGame,
            };
            assert_eq!(default, expected_default, "{}", shape.name);
            let mut row = String::new();
            for mode in std::iter::once(None).chain(MODES.into_iter().map(Some)) {
                let at = format!(
                    "{} / {} / may_disable_all={idle}",
                    shape.name,
                    mode.map_or("(default)", ControllerMode::name)
                );
                let c = cell(&r, &shape, mode, idle);
                if mode == Some(ControllerMode::ParityGame) {
                    // Not composable by name, so not checked, and the report says that too.
                    match &c {
                        Cell::Refused(why) => assert!(idle, "{at}: {why}"),
                        Cell::Unrealizable => {}
                        Cell::Built { check, notes, .. } => {
                            assert_eq!(*check, "not-checked", "{at}");
                            assert_eq!(notes.len(), 1, "{at}: {notes:?}");
                            assert_eq!(notes[0].0, NOTE_CONTROLLER_NOT_CHECKED, "{at}");
                            assert_eq!(notes[0].1, "scope-caveat", "{at}");
                        }
                    }
                    continue;
                }
                row.push(c.letter());
                match &c {
                    Cell::Refused(why) => {
                        // The one refusal: the mode with a counter has no idle step when the
                        // objective has a least fixpoint. Never the default.
                        assert!(
                            mode == Some(ControllerMode::ProductGame)
                                && idle
                                && least_fixpoints > 0,
                            "{at}: {why}"
                        );
                    }
                    Cell::Unrealizable => {}
                    Cell::Built {
                        enforces,
                        check,
                        notes,
                        mode: ran,
                    } => {
                        match mode {
                            Some(mode) => assert_eq!(*ran, mode.name(), "{at}"),
                            // No mode named: the mode chosen by the objective, or, where
                            // its controller fails the check, another whose controller
                            // passes it (`ltl X b`: `projection` fails, `functional` passes).
                            None if *ran != default.name() => {
                                assert!(*enforces, "{at}: ran `{ran}`");
                                let first = cell(&r, &shape, Some(default), idle);
                                assert_eq!(first.letter(), 'V', "{at}: {first:?}");
                            }
                            None => {}
                        }
                        // The check of synthesis and the composition agree.
                        assert_eq!(
                            *check,
                            if *enforces { "enforces" } else { "violates" },
                            "{at}: the check on the controller against the composition"
                        );
                        if *enforces {
                            assert!(notes.is_empty(), "{at}: {notes:?}");
                            continue;
                        }
                        assert_eq!(notes.len(), 1, "{at}: {notes:?}");
                        let (kind, level, detail) = &notes[0];
                        assert_eq!(kind, NOTE_CONTROLLER_DOES_NOT_ENFORCE, "{at}");
                        assert_eq!(level, "soundness-caveat", "{at}");
                        assert!(detail.contains(&format!("mode `{ran}`")), "{at}: {detail}");
                        if mode.is_none() {
                            // Every candidate was tried: nothing to pass, and the note says
                            // whose limit it is.
                            assert!(detail.contains("no mode builds"), "{at}: {detail}");
                            assert!(detail.contains("A mununu limitation"), "{at}: {detail}");
                            assert!(!detail.contains("--controller-mode"), "{at}: {detail}");
                            open.push((shape.name, idle));
                        } else if *ran == default.name() {
                            // The mode chosen first, asked for by name: naming none tries
                            // the others.
                            assert!(
                                detail.contains("leave `--controller-mode` out"),
                                "{at}: {detail}"
                            );
                        } else {
                            assert!(
                                detail.contains(&format!(
                                    "pass `--controller-mode {}`, or leave the flag out",
                                    default.name()
                                )),
                                "{at}: {detail}"
                            );
                        }
                        assert!(!detail.contains("ControllerMode"), "{at}: {detail}");
                    }
                }
            }
            // With no mode named, a least fixpoint never gets `projection`.
            if least_fixpoints > 0 {
                assert_ne!(default, ControllerMode::Projection, "{}", shape.name);
            }
            rows.push(row);
        }
        measured.push((shape.name, rows[0].clone(), rows[1].clone()));
    }
    let recorded: Vec<(&str, String, String)> = TABLE
        .iter()
        .map(|(name, off, on)| (*name, (*off).to_owned(), (*on).to_owned()))
        .collect();
    assert_eq!(measured, recorded, "the table (default, then each mode)");
    assert_eq!(open, OPEN_DEFAULT, "the default cells that do not enforce");
}

/// mununu#1433 — the rank a strategy follows is the rank in the winning region. On `Lure`
/// every goal state but `B2` leads to `Dead`; the inner least fixpoint of `G F goal` is solved
/// once per round of the outer greatest one, and in the first round `B1` and `B3` still count
/// as goals, so `M` is one step from a goal and `S0` two. Those ranks were kept (the first
/// write won), and the controller that follows them walks `S0 -> M -> S0` for ever, never at a
/// goal. The ranks of the last round send it the long way, through `B2`.
#[test]
fn x1433_the_rank_a_strategy_follows_is_the_rank_in_the_winning_region() {
    let shape = shapes()
        .into_iter()
        .find(|s| s.name == "ltl G F b, goals that lose")
        .expect("the shape");
    let r = objective_document(&shape);
    for mode in [
        ControllerMode::Functional,
        ControllerMode::SignatureMemory,
        ControllerMode::ProductGame,
    ] {
        let synthesis = synthesise(&r, &shape, Some(mode), false).expect("synthesis runs");
        assert!(synthesis.realizable);
        let controller = &synthesis.controller;
        let labels: Vec<String> = controller
            .states()
            .flat_map(|s| controller.outgoing(s).to_vec())
            .flat_map(|t| {
                t.labels()
                    .iter()
                    .flat_map(|l| {
                        controller
                            .label_payload(*l)
                            .expect("a named label")
                            .to_vec()
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            !labels.iter().any(|l| l == "lback"),
            "{}: the short way back never reaches a goal: {labels:?}",
            mode.name()
        );
        assert!(
            labels.iter().any(|l| l == "le"),
            "{}: {labels:?}",
            mode.name()
        );
        assert_eq!(
            synthesis.diagnostics.controller_check,
            Some(ControllerCheck::Enforces),
            "{}",
            mode.name()
        );
    }
}

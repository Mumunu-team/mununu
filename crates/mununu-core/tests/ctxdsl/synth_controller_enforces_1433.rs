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
     label lf; label lg; label lh; label le; label lx; label fa; label fb; label fu; label fx; \
     label fy;";

/// The plants. `Shop` is the automaton of the issue with a second way to stay away from
/// `Idle` (`Hold`, where `wait` loops): `start` is the environment's, the rest the controller's.
/// `Fork` has a first step that decides (`go` to `A1`, `skip` to `A2`, declared `skip` first).
/// `Keep` and `Sink` need the idle step: every controllable move is bad. `Trap` is the plant of
/// mununu#1427 on which the response fixpoint with a bare goal accepts the initial state and no
/// strategy wins.
const PLANTS: [Plant; 14] = [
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
    // mununu#1469 — what varies is how the plant answers a label at the deciding state. Each
    // plant has a start state, a good one and a bad one (`tick` loops on both).
    // `Det`: each label has one target.
    Plant {
        name: "Det",
        controllable: "label fa; label fb;",
        body: "states { state DA initial; state DG; state DB; }
            transitions {
                transition DA -> DG on label fa;
                transition DA -> DB on label fb;
                transition DG -> DG on label tick;
                transition DB -> DB on label tick;
            }",
    },
    // `CtrlFork`: the one controllable label has a good and a bad target.
    Plant {
        name: "CtrlFork",
        controllable: "label fa;",
        body: "states { state CA initial; state CG; state CB; }
            transitions {
                transition CA -> CG on label fa;
                transition CA -> CB on label fa;
                transition CG -> CG on label tick;
                transition CB -> CB on label tick;
            }",
    },
    // `BothGood`: a controllable label with two targets, both good; another label is bad.
    Plant {
        name: "BothGood",
        controllable: "label fa; label fb;",
        body: "states { state BA initial; state BG; state BH; state BB; }
            transitions {
                transition BA -> BG on label fa;
                transition BA -> BH on label fa;
                transition BA -> BB on label fb;
                transition BG -> BG on label tick;
                transition BH -> BG on label tick;
                transition BB -> BB on label tick;
            }",
    },
    // `EnvFork`: the environment's label has a good and a bad target.
    Plant {
        name: "EnvFork",
        controllable: "label fa;",
        body: "states { state EA initial; state EG; state EB; }
            transitions {
                transition EA -> EG on label fa;
                transition EA -> EG on label fu;
                transition EA -> EB on label fu;
                transition EG -> EG on label tick;
                transition EB -> EB on label tick;
            }",
    },
    // `Mixed`: one controllable label forks to the bad state, another has the good target only.
    Plant {
        name: "Mixed",
        controllable: "label fa; label fb;",
        body: "states { state MA initial; state MG; state MB; }
            transitions {
                transition MA -> MG on label fa;
                transition MA -> MB on label fa;
                transition MA -> MG on label fb;
                transition MG -> MG on label tick;
                transition MB -> MB on label tick;
            }",
    },
    // `Blind`: both targets of the first label are winning states, by different labels. A
    // controller sees the label, not the target taken, so no controller wins; the game, read
    // state by state, says it is won.
    Plant {
        name: "Blind",
        controllable: "label fa; label fx; label fy;",
        body: "states { state LA initial; state LL; state LR; state LG; state LB; }
            transitions {
                transition LA -> LL on label fa;
                transition LA -> LR on label fa;
                transition LL -> LG on label fx;
                transition LL -> LB on label fy;
                transition LR -> LB on label fx;
                transition LR -> LG on label fy;
                transition LG -> LG on label tick;
                transition LB -> LB on label tick;
            }",
    },
    // The ruling of 2026-12-31 — what varies is what remains when the controller withholds
    // every controllable move of the deciding state. `CtrlFork` above: nothing (a full stop).
    // `EnvFork` above: a move of the environment with a bad target. `Wait`: a move of the
    // environment into the good state.
    Plant {
        name: "Wait",
        controllable: "label fa;",
        body: "states { state WA initial; state WG; state WB; }
            transitions {
                transition WA -> WG on label fa;
                transition WA -> WB on label fa;
                transition WA -> WG on label fu;
                transition WG -> WA on label back;
                transition WB -> WB on label tick;
            }",
    },
    // `WaitLoop`: the only move of the environment stays in the state (an environment that may
    // stay silent for ever, written as a model writes it).
    Plant {
        name: "WaitLoop",
        controllable: "label fa;",
        body: "states { state QA initial; state QG; state QB; }
            transitions {
                transition QA -> QG on label fa;
                transition QA -> QB on label fa;
                transition QA -> QA on label tick;
                transition QG -> QA on label back;
                transition QB -> QB on label tick;
            }",
    },
];

struct Plant {
    name: &'static str,
    /// The labels the controller decides.
    controllable: &'static str,
    body: &'static str,
}

/// The plant `only` as a CTXDSL automaton that claims the labels its controller decides: the
/// plant as its author wrote it, which is what a controller is composed with. (One plant a
/// document: a label is controllable in one automaton, and the plants share labels.)
fn plants(only: &str) -> String {
    PLANTS
        .iter()
        .filter(|p| p.name == only)
        .map(|p| {
            format!(
                "        automaton {} {{\n            controllable {{ {} }}\n            \
                 {}\n        }}\n",
                p.name, p.controllable, p.body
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
        // (The name is of the rule of 2026-12-29, under which `Keep` and `Sink` needed the
        // opt-in. Since the ruling of 2026-12-31 the controller withholds the bad move and
        // waits for the environment's, by default.)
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

/// The controller as a CTXDSL automaton `K`, the way `--emit-dsl` writes it: its states and
/// moves, and one state no move reaches that carries the labels the controller holds and never
/// enables (`Clts::symbols_on_no_transition`), which keeps them in `K`'s alphabet so the
/// composition stops them. A state the controller idles in (`idles`, by controller state name)
/// takes `idle__`, a label of its own, so in the composition it is a step that stays in the
/// state.
fn controller_automaton(
    controller: &Clts<DefaultStateIdx, DefaultLabelIdx>,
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
    // The labels the controller holds, as the emitters write them (the ruling of 2026-12-31):
    // in the automaton's own `alphabet { }` block, those it never enables included.
    let mut carried: Vec<String> = controller.alphabet().into_iter().collect();
    carried.sort();
    let carried: String = carried.iter().map(|l| format!("label {l}; ")).collect();
    format!(
        "automaton K {{\n alphabet {{ {carried} }}\n states {{ {states} }}\n transitions \
         {{\n{transitions} }}\n }}"
    )
}

/// The oracle: plant and controller composed, the objective over every path of the result.
fn closed_loop_satisfies(shape: &Shape, synthesis: &ControllerSynthesis) -> bool {
    let controller = &synthesis.controller;
    // The states the controller stops the plant in, by the plant's own facts: the plant has
    // a move there and the controller keeps none at all (the ruling of 2026-12-31: a state
    // where a move of the environment remains is not a stop, and takes no idle step).
    let plant_doc = realized(&document(&plants(shape.plant), "", ""));
    let plant = plant_doc.context.clts(shape.plant).expect("the plant");
    let idles: Vec<String> = if synthesis.diagnostics.may_disable_all {
        controller
            .states()
            .filter(|s| {
                let name = controller.state_name(*s).expect("a named state");
                let base = name.split("__").next().expect("a plant state name");
                // A state that follows no plant state (`…__free` after the plant stopped)
                // idles nowhere.
                let Some(plant_state) = plant.states().find(|p| plant.state_name(*p) == Some(base))
                else {
                    return false;
                };
                !plant.outgoing(plant_state).is_empty() && controller.outgoing(*s).is_empty()
            })
            .map(|s| controller.state_name(s).expect("a named state").to_owned())
            .collect()
    } else {
        Vec::new()
    };
    let automata = format!(
        "{}\n{}",
        plants(shape.plant),
        controller_automaton(controller, &idles)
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
    /// A controller was built, failed its check and is withheld: the typed notes (kind, level,
    /// detail), the mode that ran and the modes that failed.
    Withheld {
        notes: Vec<(String, String, String)>,
        mode: &'static str,
        failed: Vec<&'static str>,
    },
    /// A controller is returned: what synthesis's own check said, the typed notes, the mode
    /// that ran and the modes that failed before it. A checked controller has been composed
    /// with the plant here and the objective holds over every path of the composition.
    Built {
        check: &'static str,
        notes: Vec<(String, String, String)>,
        mode: &'static str,
        failed: Vec<&'static str>,
    },
}

impl Cell {
    /// The cell as one letter of the recorded table.
    fn letter(&self) -> char {
        match self {
            Cell::Refused(_) => 'R',
            Cell::Unrealizable => 'U',
            Cell::Withheld { .. } => 'W',
            Cell::Built { check, .. } if *check == "enforces" => 'E',
            Cell::Built { .. } => 'N',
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
    let at = format!(
        "{} / {} / may_disable_all={idle}",
        shape.name,
        mode.map_or("(default)", ControllerMode::name)
    );
    let synthesis = match synthesise(r, shape, mode, idle) {
        Err(e) => return Cell::Refused(e),
        Ok(s) => s,
    };
    for note in &synthesis.diagnostics.notes {
        assert!(
            synthesis.diagnostics.messages.contains(&note.detail),
            "{at}: a note's text is also a message a reader of the messages sees"
        );
    }
    // The notes of this class; a run under `may_disable_all` also carries the note that says
    // so.
    let notes: Vec<(String, String, String)> = synthesis
        .diagnostics
        .notes
        .iter()
        .filter(|n| {
            [
                NOTE_CONTROLLER_DOES_NOT_ENFORCE,
                NOTE_CONTROLLER_NOT_CHECKED,
            ]
            .contains(&n.kind.as_str())
        })
        .map(|n| (n.kind.clone(), n.level.clone(), n.detail.clone()))
        .collect();
    let ran = synthesis.diagnostics.controller_mode.unwrap_or("absent");
    let failed = synthesis.diagnostics.controller_modes_failed.clone();
    if synthesis.withheld {
        // The new result state of mununu#1471: not decided, no controller, no `realizable`.
        assert!(synthesis.not_decided.is_some(), "{at}");
        assert_eq!(synthesis.realizable_stated(), None, "{at}");
        assert_eq!(synthesis.outcome(), "unknown", "{at}");
        assert_eq!(synthesis.controller.state_count(), 0, "{at}");
        assert_eq!(
            synthesis.diagnostics.controller_check,
            Some(ControllerCheck::Violates),
            "{at}"
        );
        return Cell::Withheld {
            notes,
            mode: ran,
            failed,
        };
    }
    assert!(synthesis.not_decided.is_none(), "{at}: not read");
    if !synthesis.realizable {
        return Cell::Unrealizable;
    }
    let check = synthesis
        .diagnostics
        .controller_check
        .as_ref()
        .map_or("absent", ControllerCheck::name);
    // The oracle. The parity-game controller is a graph of game positions, not of plant
    // states: it cannot be composed with the plant by name, and its check says `not-checked`.
    if ran != ControllerMode::ParityGame.name() {
        assert_eq!(
            check, "enforces",
            "{at}: a controller that is returned passed"
        );
        assert!(
            closed_loop_satisfies(shape, &synthesis),
            "{at}: the controller returned, composed with the plant as `--emit-dsl` writes it, \
             does not satisfy the objective over every path"
        );
    }
    Cell::Built {
        check,
        notes,
        mode: ran,
        failed,
    }
}

fn objective_document(shape: &Shape) -> RealizedContext {
    realized(&document(
        &plants(shape.plant),
        "",
        &format!(
            "formula objective {{ over {}; body = {}; }}",
            shape.plant, shape.objective
        ),
    ))
}

/// The recorded table: per shape, without and with `may_disable_all`, one letter for the
/// default and one for each mode of `MODES` in order — `E` a controller is returned and the
/// closed loop satisfies the objective, `W` a controller was built, failed its check and is
/// withheld (the run is not decided), `N` a controller is returned unchecked (`parity-game`),
/// `R` the mode refuses the request, `U` the objective is unrealizable.
const TABLE: [(&str, &str, &str); 22] = [
    ("propositional", "EEEEEEN", "EEEEEER"),
    ("ltl X b", "EEEEEEN", "EEEEEER"),
    ("ltl G b", "EEEEEEN", "EEEEEER"),
    ("ltl b W c", "EEEEEEN", "EEEEEER"),
    ("ltl b R c", "EEEEEEN", "EEEEEER"),
    ("nu, by hand", "EEEEEEN", "EEEEEER"),
    ("ltl G b, idle needed", "EEEEEEN", "EEEEEER"),
    ("ltl F b", "EWEEEEN", "EWEEERR"),
    ("ltl b U c", "EWEEEEN", "EWEEERR"),
    ("ltl X F b", "EWEEEEN", "EWEEERR"),
    ("ltl a || F b", "EWEEEEN", "EWEEERR"),
    ("mu, by hand", "EWEEEEN", "EWEEERR"),
    ("nu && mu, by hand", "EWEEEEN", "EWEEERR"),
    ("ltl G F b", "EWEEEEN", "EWEEERR"),
    ("ltl G (a -> F b)", "EWEEEEN", "EWEEERR"),
    ("ltl G F b, idle needed", "EEEEEEN", "EEEEERR"),
    ("ltl G F b, goals that lose", "EWEEEEN", "EWEEERR"),
    ("ltl G (a -> F b), goals that lose", "EWEWEEN", "EWEWERR"),
    ("two recurrences, by hand", "EWWWWEN", "WWWWWRR"),
    ("two reachabilities, by hand", "WWWWWWN", "WWWWWRR"),
    ("GR(1), by hand", "EWEWEEN", "EWEWERR"),
    ("response with a bare goal, by hand", "WWWWWWN", "WWWWWRR"),
];

/// mununu#1433, mununu#1470, mununu#1471 — the class. For every objective shape × controller
/// mode × `may_disable_all`, a controller synthesis returns checked is composed with the plant
/// (the plant as written, the controller as `--emit-dsl` writes it) and the objective is
/// model-checked over every path of the composition: it holds, in every cell. Every other cell
/// is one of: the controller failed synthesis's own check and is withheld, with the typed note
/// `controller-does-not-enforce`, no `realizable` and the outcome `unknown`; the controller is
/// returned unchecked with the typed note `controller-not-checked` (`parity-game`); the mode
/// refuses the request; the objective is unrealizable. With no mode named the first mode is
/// `projection` for an objective with no least fixpoint and `functional` otherwise, and a
/// result built by another mode names the modes that failed before it.
#[test]
fn x1433_every_mode_enforces_the_objective_or_says_it_does_not() {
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
            // The first mode tried, by the objective (the ruling of 2026-12-30: with two or
            // more least fixpoints `functional` first, `product-game` when it fails).
            let default = ControllerMode::default_for(&formula, idle);
            let expected_default = if least_fixpoints == 0 {
                ControllerMode::Projection
            } else {
                ControllerMode::Functional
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
                row.push(c.letter());
                match &c {
                    // The refusals: the two modes with no idle step.
                    Cell::Refused(why) => assert!(
                        idle && matches!(
                            mode,
                            Some(ControllerMode::ProductGame | ControllerMode::ParityGame)
                        ),
                        "{at}: {why}"
                    ),
                    Cell::Unrealizable => {}
                    Cell::Withheld {
                        notes,
                        mode: ran,
                        failed,
                    } => {
                        assert_eq!(notes.len(), 1, "{at}: {notes:?}");
                        let (kind, level, detail) = &notes[0];
                        assert_eq!(kind, NOTE_CONTROLLER_DOES_NOT_ENFORCE, "{at}");
                        assert_eq!(level, "soundness-caveat", "{at}");
                        assert!(detail.starts_with("Not decided"), "{at}: {detail}");
                        assert!(detail.contains(&format!("mode `{ran}`")), "{at}: {detail}");
                        assert!(detail.contains("withheld"), "{at}: {detail}");
                        assert!(!detail.contains("ControllerMode"), "{at}: {detail}");
                        match mode {
                            // Every candidate was tried: nothing to pass, and the note says
                            // whose limit it is and names the modes.
                            None => {
                                assert!(detail.contains("No mode builds"), "{at}: {detail}");
                                assert!(detail.contains("A mununu limitation"), "{at}: {detail}");
                                assert!(!detail.contains("--controller-mode"), "{at}: {detail}");
                                assert_eq!(failed.first(), Some(&default.name()), "{at}");
                                assert!(failed.len() > 1, "{at}: {failed:?}");
                            }
                            Some(mode) => {
                                assert_eq!(*ran, mode.name(), "{at}");
                                assert!(
                                    detail.contains("leave `--controller-mode` out"),
                                    "{at}: {detail}"
                                );
                                assert!(failed.is_empty(), "{at}: {failed:?}");
                            }
                        }
                    }
                    Cell::Built {
                        check,
                        notes,
                        mode: ran,
                        failed,
                    } => {
                        match mode {
                            Some(mode) => {
                                assert_eq!(*ran, mode.name(), "{at}");
                                assert!(failed.is_empty(), "{at}: {failed:?}");
                            }
                            // No mode named: the first choice, or, where its controller
                            // failed the check, another whose controller passes it, and the
                            // result names the first choice as failed.
                            None if *ran != default.name() => {
                                assert_eq!(failed.first(), Some(&default.name()), "{at}");
                                let first = cell(&r, &shape, Some(default), idle);
                                assert_eq!(first.letter(), 'W', "{at}: {first:?}");
                            }
                            None => assert!(failed.is_empty(), "{at}: {failed:?}"),
                        }
                        if *check == "enforces" {
                            assert!(notes.is_empty(), "{at}: {notes:?}");
                            continue;
                        }
                        // Returned unchecked: `parity-game` only, and the report says so.
                        assert_eq!(mode, Some(ControllerMode::ParityGame), "{at}");
                        assert_eq!(*check, "not-checked", "{at}");
                        assert_eq!(notes.len(), 1, "{at}: {notes:?}");
                        assert_eq!(notes[0].0, NOTE_CONTROLLER_NOT_CHECKED, "{at}");
                        assert_eq!(notes[0].1, "scope-caveat", "{at}");
                        assert!(notes[0].2.contains("not checked"), "{at}");
                    }
                }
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

/// The plants of mununu#1469 with their good and bad states, and the objectives asked of each:
/// one per class (a step, a safety, a reachability, and the two fixpoints by hand).
fn label_contract_shapes() -> Vec<Shape> {
    let mut all = Vec::new();
    for (plant, good, bad, steps) in [
        ("Det", "DG", "DB", 1),
        ("CtrlFork", "CG", "CB", 1),
        ("BothGood", "(BG || BH)", "BB", 1),
        ("EnvFork", "EG", "EB", 1),
        ("Mixed", "MG", "MB", 1),
        ("Blind", "LG", "LB", 2),
    ] {
        let next = if steps == 1 {
            format!("X {good}")
        } else {
            format!("X (X {good})")
        };
        let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
        all.push(ltl(leak(format!("{plant}: ltl X b")), plant, &next));
        all.push(ltl(
            leak(format!("{plant}: ltl G b")),
            plant,
            &format!("G (!{bad})"),
        ));
        all.push(ltl(
            leak(format!("{plant}: ltl F b")),
            plant,
            &format!("F {good}"),
        ));
        all.push(shape(
            leak(format!("{plant}: nu, by hand")),
            plant,
            &format!("nu X. ((!{bad}) && C X)"),
            &format!("nu X. ((!{bad}) && [] X)"),
        ));
        all.push(shape(
            leak(format!("{plant}: mu, by hand")),
            plant,
            &format!("mu X. ({good} || (C X && <> true))"),
            &format!("mu X. ({good} || ([] X && <> true))"),
        ));
    }
    all
}

/// The recorded cells of mununu#1469, as `TABLE` records them.
const LABEL_CONTRACT_TABLE: [(&str, &str, &str); 30] = [
    ("Det: ltl X b", "EEEEEEN", "EEEEEER"),
    ("Det: ltl G b", "EEEEEEN", "EEEEEER"),
    ("Det: ltl F b", "EEEEEEN", "EEEEERR"),
    ("Det: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("Det: mu, by hand", "EEEEEEN", "EEEEERR"),
    ("CtrlFork: ltl X b", "UUUUUUU", "UUUUUUR"),
    ("CtrlFork: ltl G b", "UUUUUUU", "EEEEEER"),
    ("CtrlFork: ltl F b", "UUUUUUU", "UUUUURR"),
    ("CtrlFork: nu, by hand", "UUUUUUU", "EEEEEER"),
    ("CtrlFork: mu, by hand", "UUUUUUU", "UUUUURR"),
    ("BothGood: ltl X b", "EEEEEEN", "EEEEEER"),
    ("BothGood: ltl G b", "EEEEEEN", "EEEEEER"),
    ("BothGood: ltl F b", "EEEEEEN", "EEEEERR"),
    ("BothGood: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("BothGood: mu, by hand", "EEEEEEN", "EEEEERR"),
    ("EnvFork: ltl X b", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: ltl G b", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: ltl F b", "UUUUUUU", "UUUUURR"),
    ("EnvFork: nu, by hand", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: mu, by hand", "UUUUUUU", "UUUUURR"),
    ("Mixed: ltl X b", "EEEEEEN", "EEEEEER"),
    ("Mixed: ltl G b", "EEEEEEN", "EEEEEER"),
    ("Mixed: ltl F b", "EEEEEEN", "EEEEERR"),
    ("Mixed: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("Mixed: mu, by hand", "EEEEEEN", "EEEEERR"),
    ("Blind: ltl X b", "WWWWWWN", "WWWWWWR"),
    ("Blind: ltl G b", "WWWWWWN", "EEEEEER"),
    ("Blind: ltl F b", "WWWWWWN", "WWWWWRR"),
    ("Blind: nu, by hand", "WWWWWWN", "EEEEEER"),
    ("Blind: mu, by hand", "WWWWWWN", "WWWWWRR"),
];

/// mununu#1469 — a controller enables or disables labels; which transition of an enabled label
/// fires is the plant's choice (the maintainer's ruling of 2026-12-30). What varies: how the
/// plant answers a label at the deciding state (one target; a good and a bad target of one
/// controllable label; two good targets; a good and a bad target of the environment's label; a
/// second label with the good target only; two winning targets that need different labels
/// next) × the objective's shape × the controller mode × `may_disable_all`. In every cell a
/// controller that is returned checked satisfies the objective composed with its plant; a
/// label with a bad target is never counted in the controller's favour, in any mode (`U`
/// where it is the only way); and where the game is won state by state and no controller
/// wins (`Blind`), the controller is withheld and the run is not decided.
#[test]
fn x1469_a_controllable_label_with_two_targets_is_the_plants_choice() {
    let mut measured = Vec::new();
    for shape in label_contract_shapes() {
        let r = objective_document(&shape);
        let mut rows = Vec::new();
        for idle in [false, true] {
            let mut row = String::new();
            for mode in std::iter::once(None).chain(MODES.into_iter().map(Some)) {
                // `cell` composes every checked controller it is handed with the plant and
                // holds the objective over every path.
                row.push(cell(&r, &shape, mode, idle).letter());
            }
            // The verdict of the game does not depend on the mode: a mode answers
            // `unrealizable` exactly when every other one does.
            assert!(
                !row.contains('U') || row.chars().all(|c| c == 'U' || c == 'R'),
                "{}: may_disable_all={idle}: {row}",
                shape.name
            );
            rows.push(row);
        }
        // The other reader of the controllable box: model checking (`context eval`, the
        // evaluation a `verify` project runs) reads the same formula with the same rule, so
        // it holds at the initial state exactly where synthesis does not say `unrealizable`.
        let rf = &r.formulas["objective"];
        let formula = rf
            .objective_for_synthesis()
            .formula()
            .expect("an objective synthesis reads");
        let env = r.environment_for(shape.plant);
        let holds = r
            .context
            .evaluate_mu(shape.plant, formula, &env, None)
            .expect("the plant evaluates");
        let plant = r.context.clts(shape.plant).expect("the plant");
        let at_initial = plant
            .initial_states()
            .iter()
            .all(|s| holds.get(s.index()).is_some_and(|bit| *bit));
        assert_eq!(
            at_initial,
            !rows[0].starts_with('U'),
            "{}: the game formula, model-checked",
            shape.name
        );
        measured.push((shape.name, rows[0].clone(), rows[1].clone()));
    }
    for (name, off, on) in &measured {
        let plant = name.split(':').next().expect("a plant name");
        let liveness = name.ends_with("F b") || name.ends_with("X b") || name.contains("mu,");
        match plant {
            // A label with a bad target, and no other way: unrealizable, in every mode. Under
            // `may_disable_all` the safety objectives are met by enabling nothing.
            "CtrlFork" => {
                assert!(off.chars().all(|c| c == 'U'), "{name}: {off}");
                assert_eq!(on.contains('U'), liveness, "{name}: {on}");
            }
            // The environment's label is never the controller's to resolve.
            "EnvFork" => {
                assert!(off.chars().all(|c| c == 'U'), "{name}: {off}");
                assert!(on.chars().all(|c| c == 'U' || c == 'R'), "{name}: {on}");
            }
            // A controller exists: with no mode named it is found and passes the check.
            "Det" | "BothGood" | "Mixed" => {
                assert!(off.starts_with('E'), "{name}: {off}");
                assert!(on.starts_with('E'), "{name}: {on}");
            }
            // No controller exists without the idle step: never `E`. With it, the two safety
            // shapes are met by enabling nothing once the plant has split.
            "Blind" => {
                assert!(!off.contains('E'), "{name}: {off}");
                assert_eq!(on.starts_with('E'), !liveness, "{name}: {on}");
            }
            other => panic!("no expectation for `{other}`"),
        }
    }
    let recorded: Vec<(&str, String, String)> = LABEL_CONTRACT_TABLE
        .iter()
        .map(|(name, off, on)| (*name, (*off).to_owned(), (*on).to_owned()))
        .collect();
    assert_eq!(measured, recorded, "the table (default, then each mode)");
}

/// mununu#1469 — the step-bounded controllable box (`steps <= n`) follows the same rule: it
/// holds where one controllable label has all its transitions inside the target, so the label
/// that forks to the bad state does not count, a second label with the good target only does,
/// and a label with one target is as before.
#[test]
fn x1469_the_step_bounded_controllable_box_reads_a_label_not_a_transition() {
    for (plant, body, holds) in [
        (
            "Det",
            "[(ctrl = controllable, steps <= 1)] (DA || DG)",
            true,
        ),
        (
            "CtrlFork",
            "[(ctrl = controllable, steps <= 1)] (CA || CG)",
            false,
        ),
        (
            "BothGood",
            "[(ctrl = controllable, steps <= 1)] (BA || BG || BH)",
            true,
        ),
        (
            "Mixed",
            "[(ctrl = controllable, steps <= 1)] (MA || MG)",
            true,
        ),
    ] {
        let r = realized(&document(
            &plants(plant),
            "",
            &format!("formula bounded {{ over {plant}; body = {body}; }}"),
        ));
        let env = r.environment_for(plant);
        let sat = r
            .context
            .evaluate_mu(plant, &r.formulas["bounded"].formula, &env, None)
            .expect("the plant evaluates");
        let clts = r.context.clts(plant).expect("the plant");
        let at_initial = clts
            .initial_states()
            .iter()
            .all(|s| sat.get(s.index()).is_some_and(|bit| *bit));
        assert_eq!(at_initial, holds, "{plant}: {body}");
    }
}

/// The plants of the ruling of 2026-12-31 with their start, good and bad states, and the
/// objectives asked of each: a step, a safety, a reachability, a recurrence, a response and the
/// two fixpoints by hand.
fn waiting_shapes() -> Vec<Shape> {
    let mut all = Vec::new();
    for (plant, start, good, bad) in [
        ("Wait", "WA", "WG", "WB"),
        ("WaitLoop", "QA", "QG", "QB"),
        ("CtrlFork", "CA", "CG", "CB"),
        ("EnvFork", "EA", "EG", "EB"),
        ("Keep", "Ok", "Ok", "Bad"),
        ("Sink", "Up", "Up", "Down"),
    ] {
        let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
        all.push(ltl(
            leak(format!("{plant}: ltl X b")),
            plant,
            &format!("X {good}"),
        ));
        all.push(ltl(
            leak(format!("{plant}: ltl G b")),
            plant,
            &format!("G (!{bad})"),
        ));
        all.push(ltl(
            leak(format!("{plant}: ltl F b")),
            plant,
            &format!("F {good}"),
        ));
        all.push(ltl(
            leak(format!("{plant}: ltl G F b")),
            plant,
            &format!("G (F {good})"),
        ));
        all.push(ltl(
            leak(format!("{plant}: ltl G (a -> F b)")),
            plant,
            &format!("G ({start} -> F {good})"),
        ));
        all.push(shape(
            leak(format!("{plant}: nu, by hand")),
            plant,
            &format!("nu X. ((!{bad}) && C X)"),
            &format!("nu X. ((!{bad}) && [] X)"),
        ));
        all.push(shape(
            leak(format!("{plant}: mu, by hand")),
            plant,
            &format!("mu X. ({good} || (C X && <> true))"),
            &format!("mu X. ({good} || ([] X && <> true))"),
        ));
    }
    all
}

/// The recorded cells of the ruling of 2026-12-31, as `TABLE` records them.
const WAITING_TABLE: [(&str, &str, &str); 42] = [
    ("Wait: ltl X b", "EEEEEEN", "EEEEEER"),
    ("Wait: ltl G b", "EEEEEEN", "EEEEEER"),
    ("Wait: ltl F b", "EEEEEEN", "EEEEERR"),
    ("Wait: ltl G F b", "EEEEEEN", "EEEEERR"),
    ("Wait: ltl G (a -> F b)", "EWEEEEN", "EWEEERR"),
    ("Wait: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("Wait: mu, by hand", "EEEEEEN", "EEEEERR"),
    ("WaitLoop: ltl X b", "UUUUUUU", "UUUUUUR"),
    ("WaitLoop: ltl G b", "EEEEEEN", "EEEEEER"),
    ("WaitLoop: ltl F b", "UUUUUUU", "UUUUURR"),
    ("WaitLoop: ltl G F b", "UUUUUUU", "UUUUURR"),
    ("WaitLoop: ltl G (a -> F b)", "UUUUUUU", "UUUUURR"),
    ("WaitLoop: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("WaitLoop: mu, by hand", "UUUUUUU", "UUUUURR"),
    ("CtrlFork: ltl X b", "UUUUUUU", "UUUUUUR"),
    ("CtrlFork: ltl G b", "UUUUUUU", "EEEEEER"),
    ("CtrlFork: ltl F b", "UUUUUUU", "UUUUURR"),
    ("CtrlFork: ltl G F b", "UUUUUUU", "UUUUURR"),
    ("CtrlFork: ltl G (a -> F b)", "UUUUUUU", "UUUUURR"),
    ("CtrlFork: nu, by hand", "UUUUUUU", "EEEEEER"),
    ("CtrlFork: mu, by hand", "UUUUUUU", "UUUUURR"),
    ("EnvFork: ltl X b", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: ltl G b", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: ltl F b", "UUUUUUU", "UUUUURR"),
    ("EnvFork: ltl G F b", "UUUUUUU", "UUUUURR"),
    ("EnvFork: ltl G (a -> F b)", "UUUUUUU", "UUUUURR"),
    ("EnvFork: nu, by hand", "UUUUUUU", "UUUUUUR"),
    ("EnvFork: mu, by hand", "UUUUUUU", "UUUUURR"),
    ("Keep: ltl X b", "EEEEEEN", "EEEEEER"),
    ("Keep: ltl G b", "EEEEEEN", "EEEEEER"),
    ("Keep: ltl F b", "EEEEEEN", "EEEEERR"),
    ("Keep: ltl G F b", "EEEEEEN", "EEEEERR"),
    ("Keep: ltl G (a -> F b)", "EEEEEEN", "EEEEERR"),
    ("Keep: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("Keep: mu, by hand", "EEEEEEN", "EEEEERR"),
    ("Sink: ltl X b", "EEEEEEN", "EEEEEER"),
    ("Sink: ltl G b", "EEEEEEN", "EEEEEER"),
    ("Sink: ltl F b", "EEEEEEN", "EEEEERR"),
    ("Sink: ltl G F b", "EEEEEEN", "EEEEERR"),
    ("Sink: ltl G (a -> F b)", "EEEEEEN", "EEEEERR"),
    ("Sink: nu, by hand", "EEEEEEN", "EEEEEER"),
    ("Sink: mu, by hand", "EEEEEEN", "EEEEERR"),
];

/// The maintainer's ruling of 2026-12-31 — "stops the plant" means a full deadlock only: a
/// controller may withhold every controllable move of a state as long as a move of the
/// environment remains. What varies: what remains at the deciding state when every
/// controllable move is withheld (a move of the environment into the good state; a move of the
/// environment that stays in the state; nothing; a move of the environment with a bad target;
/// the plants `Keep` and `Sink` of mununu#1412, where a `tick` of the environment loops) × the
/// objective's shape × the controller mode × `may_disable_all`. A run is a maximal path of the
/// closed loop: where only moves of the environment remain one of them is taken, so waiting
/// meets `F` and `G F` exactly where every such move makes progress, and an environment that
/// may stay silent (`WaitLoop`) meets neither. Every controller returned is composed with its
/// plant by `cell` and the objective holds over every path.
#[test]
fn x1485_a_controller_may_wait_where_the_environment_has_a_move() {
    let mut measured = Vec::new();
    for shape in waiting_shapes() {
        let r = objective_document(&shape);
        let mut rows = Vec::new();
        for idle in [false, true] {
            let mut row = String::new();
            for mode in std::iter::once(None).chain(MODES.into_iter().map(Some)) {
                row.push(cell(&r, &shape, mode, idle).letter());
            }
            assert!(
                !row.contains('U') || row.chars().all(|c| c == 'U' || c == 'R'),
                "{}: may_disable_all={idle}: {row}",
                shape.name
            );
            rows.push(row);
        }
        // The other reader of the controllable box, model checking, reads the same rule.
        let rf = &r.formulas["objective"];
        let formula = rf
            .objective_for_synthesis()
            .formula()
            .expect("an objective synthesis reads");
        let env = r.environment_for(shape.plant);
        let holds = r
            .context
            .evaluate_mu(shape.plant, formula, &env, None)
            .expect("the plant evaluates");
        let plant = r.context.clts(shape.plant).expect("the plant");
        let at_initial = plant
            .initial_states()
            .iter()
            .all(|s| holds.get(s.index()).is_some_and(|bit| *bit));
        assert_eq!(
            at_initial,
            !rows[0].starts_with('U'),
            "{}: the game formula, model-checked",
            shape.name
        );
        measured.push((shape.name, rows[0].clone(), rows[1].clone()));
    }
    for (name, off, on) in &measured {
        let plant = name.split(':').next().expect("a plant name");
        let safety = name.ends_with("G b") || name.contains("nu,");
        let won = |row: &str| row.starts_with('E');
        let lost = |row: &str| row.chars().all(|c| c == 'U' || c == 'R');
        match plant {
            // The environment's move makes progress: waiting wins everything, in both readings.
            "Wait" => assert!(won(off) && won(on), "{name}: {off} {on}"),
            // The environment may stay in the state for ever: waiting keeps a safety objective
            // and reaches nothing, in both readings (the state is never a full stop).
            "WaitLoop" => {
                assert_eq!(won(off), safety, "{name}: {off}");
                assert_eq!(lost(off), !safety, "{name}: {off}");
                // A state with a move of the environment is no stop, so the opt-in changes
                // nothing.
                assert_eq!(won(on), safety, "{name}: {on}");
                assert_eq!(lost(on), !safety, "{name}: {on}");
            }
            // Nothing remains: a full stop, which only `may_disable_all` allows, and which
            // reaches nothing.
            "CtrlFork" => {
                assert!(lost(off), "{name}: {off}");
                assert_eq!(won(on), safety, "{name}: {on}");
            }
            // The environment's move is bad: no controller, in either reading.
            "EnvFork" => assert!(lost(off) && lost(on), "{name}: {off} {on}"),
            // `tick` loops on the good state: the controller withholds the bad move and waits.
            "Keep" | "Sink" => assert!(won(off) && won(on), "{name}: {off} {on}"),
            other => panic!("no expectation for `{other}`"),
        }
    }
    let recorded: Vec<(&str, String, String)> = WAITING_TABLE
        .iter()
        .map(|(name, off, on)| (*name, (*off).to_owned(), (*on).to_owned()))
        .collect();
    assert_eq!(measured, recorded, "the table (default, then each mode)");
}

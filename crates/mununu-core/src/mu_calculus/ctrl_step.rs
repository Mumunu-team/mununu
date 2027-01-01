//! What a step with a `ctrl` guard means: the one definition of the four operators.
//!
//! > Source of truth: [`controller_takes_the_step`] — surface: (CLI+API), every verb that
//! > evaluates a formula with `ctrl = controllable` or `ctrl = environment`.
//!
//! A controller enables or withholds LABELS; which transition of an enabled label is taken is
//! the plant's choice (mununu#1469). Every transition the controller does not own belongs to
//! the environment and cannot be withheld.
//!
//! | operator | true at a state where |
//! |---|---|
//! | `[(ctrl = controllable)] p` | every environment move leads to `p`, and: no controllable move, or one controllable label whose outcomes are all in `p`, or a move that cannot be withheld to wait for (mununu#1469, mununu#1485) |
//! | `<(ctrl = controllable)> p` | every environment move leads to `p`, and a step is taken: one controllable label whose outcomes are all in `p`, or there are only environment moves, at least one (mununu#1521) |
//! | `<(ctrl = environment)> p` | `[(ctrl = controllable)] !p` is false |
//! | `[(ctrl = environment)] p` | `<(ctrl = controllable)> !p` is false |
//!
//! The other filters of the guard (labels, state conditions) say which transitions the step is
//! about: one outside them is not there for the step. The move to wait for is the exception: any
//! move of the state that the controller cannot withhold keeps the plant running.
//!
//! The readers: the 2-valued and the 3-valued evaluator ([`ctrl_step`]), the parity game
//! ([`may_leave_it_to_the_environment`]; its positions play the same choice move by move), and the
//! check of a controller on the plant (`context/enforcement.rs`, which reads the moves a
//! controller keeps). The exact two-player engine on RTL
//! (`adapter/btor2/symbolic_bitblast.rs`) plays one step of a design as an input of the
//! environment and then one of the controller; what that has in common with this is said there.
//!
//! engine: none of its own; a pure function of the transitions of one state.

use super::trit::Trit;
use super::{Control, ModalKind};

/// May the controller answer the step by enabling none of its own moves?
///
/// `controllable`, `environment`: whether the state has such a move inside the guard. `waits`:
/// whether the state has any move the controller cannot withhold.
///
/// In the box it may where it has nothing to enable or something to wait for; in the diamond, which
/// asks for a step that is taken, only where the environment's moves are all there is.
pub(crate) fn may_leave_it_to_the_environment(
    kind: ModalKind,
    controllable: bool,
    environment: bool,
    waits: bool,
) -> bool {
    match kind {
        ModalKind::Box => !controllable || waits,
        ModalKind::Diamond => !controllable && environment,
    }
}

/// What one state offers for a controllable step into a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Offers {
    /// There is an environment move inside the guard.
    environment: bool,
    /// Every environment move inside the guard leads into the set.
    environment_good: bool,
    /// There is a controllable move inside the guard.
    controllable: bool,
    /// One controllable label has all its outcomes in the set.
    label_good: bool,
    /// The state has a move the controller cannot withhold.
    waits: bool,
}

/// Does the controller bring the step into the set? `[(ctrl = controllable)]` and
/// `<(ctrl = controllable)>`; the environment's two operators are the negations.
fn controller_takes_the_step(kind: ModalKind, offers: Offers) -> bool {
    offers.environment_good
        && (offers.label_good
            || may_leave_it_to_the_environment(
                kind,
                offers.controllable,
                offers.environment,
                offers.waits,
            ))
}

/// One transition of a state, inside the guard of the step.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EdgeFacts {
    /// The controller owns the transition. Otherwise it is the environment's.
    pub controllable: bool,
    /// Which label set the transition carries, as an index among those of its source state.
    pub label: usize,
    /// The transition is surely there (`Sharp` or `MustHyperOnly`). Otherwise it may not be.
    pub is_must: bool,
    /// It surely leads into the set.
    pub reaches_must: bool,
    /// It possibly leads into the set.
    pub reaches_may: bool,
}

impl EdgeFacts {
    /// The same transition asked about the complement of the set.
    fn into_the_complement(self) -> Self {
        EdgeFacts {
            reaches_must: !self.reaches_may,
            reaches_may: !self.reaches_must,
            ..self
        }
    }
}

/// An environment operator as the negation of the controller's: the kind of the controller's
/// operator, and the edges asked about the complement.
fn negated(kind: ModalKind, edges: &[EdgeFacts]) -> (ModalKind, Vec<EdgeFacts>) {
    let dual = match kind {
        ModalKind::Box => ModalKind::Diamond,
        ModalKind::Diamond => ModalKind::Box,
    };
    let edges = edges
        .iter()
        .map(|e| EdgeFacts::into_the_complement(*e))
        .collect();
    (dual, edges)
}

fn not(answer: Trit) -> Trit {
    match answer {
        Trit::True => Trit::False,
        Trit::Unknown => Trit::Unknown,
        Trit::False => Trit::True,
    }
}

/// The answer of a modal step at one state, from its transitions inside the guard.
///
/// `waits` = (surely, possibly): whether the state has a move the controller cannot withhold,
/// inside the guard or not. Where every transition is surely there and every target decided (the
/// 2-valued evaluation), the answer is definite.
///
// SOUNDNESS: a definite answer is the answer of every completion of the edges (each may-only
// edge there or not, each undecided target good or bad); `unknown` may be weaker than needed.
// The law grows with every field of `Offers` but `controllable`, in which it falls, so reading
// each field at its worst over the completions gives a lower bound and at its best an upper one.
// Exhaustive over the completions of every state of up to three edges, for the four operators:
// `x1521_a_definite_ctrl_step_is_the_step_of_every_completion`.
pub(crate) fn ctrl_step(
    kind: ModalKind,
    control: Control,
    edges: &[EdgeFacts],
    waits: (bool, bool),
) -> Trit {
    match control {
        // No player: some transition, or every transition.
        Control::All => {
            let (surely, possibly) = match kind {
                ModalKind::Diamond => (
                    edges.iter().any(|e| e.is_must && e.reaches_must),
                    edges.iter().any(|e| e.reaches_may),
                ),
                ModalKind::Box => (
                    edges.iter().all(|e| e.reaches_must),
                    edges.iter().all(|e| !e.is_must || e.reaches_may),
                ),
            };
            trit(surely, possibly)
        }
        Control::Environment => {
            let (dual, edges) = negated(kind, edges);
            not(ctrl_step(dual, Control::Controllable, &edges, waits))
        }
        Control::Controllable => {
            let of =
                |controllable: bool| edges.iter().filter(move |e| e.controllable == controllable);
            let label_good = |def: bool| {
                let good = |e: &EdgeFacts| if def { e.reaches_must } else { e.reaches_may };
                of(true).any(|e| {
                    good(e)
                        && (e.is_must || !def)
                        && of(true)
                            .filter(|o| o.label == e.label && (def || o.is_must))
                            .all(good)
                })
            };
            let worst = Offers {
                environment: of(false).any(|e| e.is_must),
                environment_good: of(false).all(|e| e.reaches_must),
                controllable: of(true).next().is_some(),
                label_good: label_good(true),
                waits: waits.0,
            };
            let best = Offers {
                environment: of(false).any(|e| e.reaches_may),
                environment_good: of(false).all(|e| !e.is_must || e.reaches_may),
                controllable: of(true).any(|e| e.is_must),
                label_good: label_good(false),
                waits: waits.1,
            };
            trit(
                controller_takes_the_step(kind, worst),
                controller_takes_the_step(kind, best),
            )
        }
    }
}

fn trit(surely: bool, possibly: bool) -> Trit {
    if surely {
        Trit::True
    } else if possibly {
        Trit::Unknown
    } else {
        Trit::False
    }
}

/// What [`ctrl_step`] answers for a `ctrl` guard, whichever player owns which move, in a state
/// where a label stands for the moves of both
/// ([`crate::clts::CltsBuilder::set_label_of_both_players`]). `edges` are the transitions inside
/// the guard; `all_inside` says that they are all the transitions of the state.
///
/// The controller takes the step surely where every transition is inside the guard and good, and
/// (in the diamond) there surely is one. It surely does not where no transition can be good: in
/// the diamond at once, in the box where the step surely is asked for a move.
///
// SOUNDNESS: under every split of the moves, a step that only meets good transitions is won by
// the player that wants it, and one that meets none is lost. The split may also be inside one
// step (the environment picks its inputs, then the controller its own). Measured on every 1-bit
// design with one input of each player: `x1519_a_ctrl_step_over_a_cube_is_right_for_every_design`.
pub(crate) fn step_of_both_players(
    kind: ModalKind,
    control: Control,
    edges: &[EdgeFacts],
    all_inside: bool,
) -> Trit {
    if control == Control::Environment {
        let (dual, edges) = negated(kind, edges);
        return not(step_of_both_players(
            dual,
            Control::Controllable,
            &edges,
            all_inside,
        ));
    }
    let surely_moves = edges.iter().any(|e| e.is_must);
    let good = all_inside && edges.iter().all(|e| e.reaches_must);
    let bad = !edges.iter().any(|e| e.reaches_may);
    let (surely, surely_not) = match kind {
        ModalKind::Box => (good, bad && all_inside && surely_moves),
        ModalKind::Diamond => (good && surely_moves, bad),
    };
    trit(surely, !surely_not)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four rows of the table, at one state: no move, an environment move, a controllable
    /// label with one or two outcomes, each good or bad. The rows the rulings name are written
    /// out; the last two columns are read off the first two.
    #[test]
    fn x1521_the_four_operators_at_the_named_states() {
        let env = |good: bool| (false, 0, good);
        let ctrl = |label: usize, good: bool| (true, label, good);
        // `(moves, [ctrl] p, <ctrl> p)`.
        type Move = (bool, usize, bool);
        let rows: Vec<(&str, Vec<Move>, bool, bool)> = vec![
            ("no move", vec![], true, false),
            ("a good environment move", vec![env(true)], true, true),
            ("a bad environment move", vec![env(false)], false, false),
            (
                "the environment's moves differ",
                vec![env(true), env(false)],
                false,
                false,
            ),
            ("a good label", vec![ctrl(0, true)], true, true),
            ("a bad label", vec![ctrl(0, false)], false, false),
            (
                "one label, two outcomes",
                vec![ctrl(0, true), ctrl(0, false)],
                false,
                false,
            ),
            (
                "a good label and a bad one",
                vec![ctrl(0, true), ctrl(1, false)],
                true,
                true,
            ),
            // The box may wait for the environment; the diamond may not, because there is a
            // label to enable and none is good (mununu#1521).
            (
                "good environment moves beside labels that are all bad",
                vec![env(true), ctrl(0, false), ctrl(1, false)],
                true,
                false,
            ),
            (
                "a good label beside a bad environment move",
                vec![env(false), ctrl(0, true)],
                false,
                false,
            ),
        ];
        for (name, moves, boxed, diamond) in rows {
            let edges = |complement: bool| -> Vec<EdgeFacts> {
                moves
                    .iter()
                    .map(|&(controllable, label, good)| EdgeFacts {
                        controllable,
                        label,
                        is_must: true,
                        reaches_must: good != complement,
                        reaches_may: good != complement,
                    })
                    .collect()
            };
            let waits = moves.iter().any(|m| !m.0);
            let at = |kind, control, complement| {
                ctrl_step(kind, control, &edges(complement), (waits, waits))
            };
            let trit = |b: bool| if b { Trit::True } else { Trit::False };
            use Control::{Controllable, Environment};
            use ModalKind::{Box, Diamond};
            assert_eq!(at(Box, Controllable, false), trit(boxed), "{name}");
            assert_eq!(at(Diamond, Controllable, false), trit(diamond), "{name}");
            // `<env> !p` is `![ctrl] p`, `[env] !p` is `!<ctrl> p`.
            assert_eq!(at(Diamond, Environment, true), trit(!boxed), "{name}");
            assert_eq!(at(Box, Environment, true), trit(!diamond), "{name}");
        }
    }
}

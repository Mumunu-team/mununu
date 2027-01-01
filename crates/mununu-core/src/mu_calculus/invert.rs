//! Formula inversion for counterstrategy generation.
//!
//! Applies De Morgan's laws and fixpoint duality to produce the logical
//! negation of a μ-calculus formula. The inverted formula computes the
//! **environment's winning region** — the set of states where the environment
//! can force the original property to be violated.
//!
//! # Duality rules
//!
//! | Original               | Inverted                  |
//! |------------------------|---------------------------|
//! | `A && B`               | `¬A \|\| ¬B`             |
//! | `A \|\| B`             | `¬A && ¬B`               |
//! | `¬A`                   | `A`                       |
//! | `true`                 | `false`                   |
//! | `false`                | `true`                    |
//! | `P` (predicate)        | `¬P`                      |
//! | `mu X. Φ(X)`           | `nu X. ¬Φ(¬X)`           |
//! | `nu X. Φ(X)`           | `mu X. ¬Φ(¬X)`           |
//! | `[] Φ`                 | `<> ¬Φ`                   |
//! | `<> Φ`                 | `[] ¬Φ`                   |
//! | `[ctrl=controllable] Φ`| `<ctrl=environment> ¬Φ`   |
//! | `<ctrl=environment> Φ` | `[ctrl=controllable] ¬Φ`  |
//!
//! # One walk, by polarity
//!
//! The negation is pushed inwards by the walk of [`super::nnf`], which carries the polarity:
//! a `¬` flips it, so what stands under a `¬` is copied, not inverted (mununu#1517: a second
//! walk that lived here inverted it, and answered `¬p` for the negation of `¬p`).
//!
//! A variable of a fixpoint is never written negated. The dual binder denotes the complement of
//! the original one, so a reference under an even number of `¬` from its binder is the dual's
//! variable as it is, whatever binders and `¬` stand in between. A reference under an odd number
//! has no such reading, and neither has the formula it is in (a fixpoint that is not monotone
//! has no value): [`invert`] refuses it, as [`InvertError`].
//!
//! # With a controllability guard
//!
//! The dual of `[ctrl=controllable] Φ` by the table is the game dual. It is the complement of
//! the original only as far as the evaluator reads the two guards as complements of each other;
//! see `x1517_the_game_dual_…` in `tests/ctxdsl/invert_complement_1517.rs` for where it does.

use std::collections::HashMap;
use std::fmt;

use super::{Formula, FormulaVarId, Node, NodeId};

/// Why a formula has no negation ([`invert`]). `Display` is the text a user reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvertError {
    /// The variable is under an odd number of `!` from the fixpoint that binds it.
    NegatedVariable(String),
    /// No fixpoint binds the variable.
    UnboundVariable(String),
}

impl fmt::Display for InvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvertError::NegatedVariable(name) => write!(
                f,
                "the formula has no negation: `{name}` stands under an odd number of `!` inside \
                 the `mu {name}` or `nu {name}` that binds it, so that fixpoint has no value. \
                 Write the formula with every `{name}` under an even number of `!`"
            ),
            InvertError::UnboundVariable(name) => write!(
                f,
                "the formula has no negation: no `mu {name}` or `nu {name}` binds the variable \
                 `{name}`"
            ),
        }
    }
}

impl std::error::Error for InvertError {}

/// Produces the logical negation of `formula` by applying De Morgan's laws,
/// fixpoint duality, and modal operator flipping throughout the AST.
///
/// SOUNDNESS: exact for every node kind and every nesting of `¬`, with no `ctrl` guard and no
/// step bound: the result holds in a state of a 2-valued model exactly where `formula` does not
/// (`x1517_the_negation_is_the_complement_of_the_formula`). `Err` when the formula has no value
/// to negate.
pub fn invert(formula: &Formula) -> Result<Formula, InvertError> {
    check_variables(formula, formula.root(), false, &mut HashMap::new())?;
    Ok(super::nnf::negated(formula))
}

/// Every variable is bound, and under an even number of `¬` from its binder.
fn check_variables(
    formula: &Formula,
    node_id: NodeId,
    negated: bool,
    binders: &mut HashMap<FormulaVarId, bool>,
) -> Result<(), InvertError> {
    match formula.node(node_id) {
        Node::True | Node::False | Node::Predicate(_) => Ok(()),
        Node::Not(inner) => check_variables(formula, *inner, !negated, binders),
        Node::And(a, b) | Node::Or(a, b) => {
            check_variables(formula, *a, negated, binders)?;
            check_variables(formula, *b, negated, binders)
        }
        Node::Modal { target, .. } => check_variables(formula, *target, negated, binders),
        Node::Mu { var, body } | Node::Nu { var, body } => {
            let outer = binders.insert(*var, negated);
            check_variables(formula, *body, negated, binders)?;
            match outer {
                Some(polarity) => binders.insert(*var, polarity),
                None => binders.remove(var),
            };
            Ok(())
        }
        Node::Variable(var) => {
            let name = || formula.vars()[var.0].name.clone();
            match binders.get(var) {
                Some(at_binder) if *at_binder == negated => Ok(()),
                Some(_) => Err(InvertError::NegatedVariable(name())),
                None => Err(InvertError::UnboundVariable(name())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mu_calculus::{Control, ModalKind, parser};

    #[test]
    fn invert_safety_invariant() {
        // nu X. ([] X) → mu X. (<> (! X))
        let formula = parser::parse("nu X. ([] X)").unwrap();
        let inverted = invert(&formula).expect("a monotone formula");

        // Root should be Mu
        match inverted.node(inverted.root()) {
            Node::Mu { .. } => {}
            other => panic!("expected Mu, got {:?}", other),
        }
    }

    #[test]
    fn invert_reachability() {
        // mu X. (Full || <> X) → nu X. (! Full && [] (! X))
        let formula = parser::parse("mu X. (Full || <> X)").unwrap();
        let inverted = invert(&formula).expect("a monotone formula");

        // Root should be Nu
        match inverted.node(inverted.root()) {
            Node::Nu { .. } => {}
            other => panic!("expected Nu, got {:?}", other),
        }
    }

    /// mununu#1517: the negation of `¬p` is `p`; the one that was returned was `¬p`.
    #[test]
    fn invert_removes_one_negation_and_adds_one() {
        let of = |text: &str| {
            let inverted = invert(&parser::parse(text).unwrap()).expect("a monotone formula");
            match inverted.node(inverted.root()) {
                Node::Predicate(_) => "p",
                Node::Not(inner) if matches!(inverted.node(*inner), Node::Predicate(_)) => "!p",
                other => panic!("{text}: {other:?}"),
            }
        };
        assert_eq!(of("p"), "!p");
        assert_eq!(of("! p"), "p");
        assert_eq!(of("! (! p)"), "!p");
        assert_eq!(of("! (! (! p))"), "p");
    }

    /// A variable under an odd number of `¬` from its binder is refused, by name; an even
    /// number, and a binder that is itself under a `¬`, are not.
    #[test]
    fn invert_refuses_a_fixpoint_that_is_not_monotone() {
        for (text, refused) in [
            ("mu X. (! X)", Some("X")),
            ("nu Y. (p && ! ([] Y))", Some("Y")),
            ("mu X. (p || ! (nu Y. (X && [] Y)))", Some("X")),
            ("! (mu X. (! X))", Some("X")),
            ("mu X. (! (! X))", None),
            ("! (mu X. (p || <> X))", None),
            ("mu X. (! (nu Y. ((! X) && [] Y)))", None),
        ] {
            let got = invert(&parser::parse(text).unwrap());
            match refused {
                Some(name) => assert_eq!(
                    got.err(),
                    Some(InvertError::NegatedVariable(name.to_string())),
                    "{text}"
                ),
                None => assert!(got.is_ok(), "{text}: {:?}", got.err()),
            }
        }
        // A variable no fixpoint binds: the parser writes none, a builder can.
        let mut builder = crate::mu_calculus::FormulaBuilder::default();
        let var = builder.push_var("Z".to_string());
        let root = builder.push_node(Node::Variable(var));
        assert_eq!(
            invert(&builder.into_formula(root)).err(),
            Some(InvertError::UnboundVariable("Z".to_string()))
        );
    }

    #[test]
    fn invert_controllable_box() {
        // [ (ctrl = controllable) ] p → < (ctrl = environment) > (! p)
        let formula = parser::parse("[ (ctrl = controllable) ] p").unwrap();
        let inverted = invert(&formula).expect("a monotone formula");

        match inverted.node(inverted.root()) {
            Node::Modal { kind, guard, .. } => {
                assert_eq!(*kind, ModalKind::Diamond);
                assert_eq!(guard.control, Control::Environment);
            }
            other => panic!("expected Diamond with Environment, got {:?}", other),
        }
    }

    #[test]
    fn invert_game_reachability() {
        // mu X. (Full || [ (ctrl = controllable) ] X)
        // → nu X. (! Full && < (ctrl = environment) > (! X))
        let formula = parser::parse("mu X. (Full || [ (ctrl = controllable) ] X)").unwrap();
        let inverted = invert(&formula).expect("a monotone formula");

        // Root: Nu
        match inverted.node(inverted.root()) {
            Node::Nu { body, .. } => {
                // Body: And(Not(Full), Diamond(Environment, Not(X)))
                match inverted.node(*body) {
                    Node::And(_, _) => {}
                    other => panic!("expected And, got {:?}", other),
                }
            }
            other => panic!("expected Nu, got {:?}", other),
        }
    }
}

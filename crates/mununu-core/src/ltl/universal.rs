//! LTL with its path semantics: the universal translation of `ltl` bodies.
//!
//! > Source of truth: [`translate_universal`] — surface: (CLI+API+UI), through a CTXDSL
//! > `body = ltl …;` formula.
//!
//! An LTL formula holds on a model when it holds on EVERY path from the initial states. The
//! translator used to map it homomorphically onto CTL-style fixpoints with `F` and `U` read
//! existentially (`F p` ↦ `μX. (p ∨ <>X)`, i.e. `EF p`), and `¬` passed straight through, so a
//! property over every path was checked over SOME path: an imported Promela `ltl` claim, which
//! SPIN reads universally, could come back `holds` on a model where a path never reaches its goal.
//!
//! The formula is brought to negation normal form (`¬G φ = F ¬φ`, `¬(φ U ψ) = ¬ψ W (¬φ ∧ ¬ψ)`, …)
//! and translated exactly over the fragment where an LTL formula and its universal branching
//! reading agree (a syntactic subset of ACTL ∩ LTL, after Maidl 2000):
//!
//! ```text
//! φ ::= b | φ ∧ φ | b ∨ φ | X φ | G φ | F b | b U b | b W b
//! ```
//!
//! where `b` is propositional. Response `G (b → F b′)` and recurrence `G F b` fall inside it. A
//! formula outside it (`F G p`, `G p ∨ G q`, `F (p ∧ X q)`) is refused with a message that names
//! the subformula, rather than translated into something that means a different property. The
//! existential reading stays available as `body = eltl …;` ([`super::translator::translate_existential`]).
//!
//! `F` and `U` also require a successor (`<> true`): a path that ends in a deadlock never reaches
//! its goal, and the plain `μX. (b ∨ [] X)` would accept it vacuously.

use super::ast::LtlFormula;
use super::translator::TranslationError;
use crate::mu_calculus::Formula;

/// Translate `ltl` under its path (universal) semantics; see the module doc for the fragment.
pub fn translate_universal(ltl: &LtlFormula) -> Result<Formula, TranslationError> {
    translate_universal_fair(ltl, &[])
}

/// The universal translation as the mu-calculus TEXT the parser reads — for callers that carry
/// formulas as strings (the SV annotation scanner, whose rows re-parse their `formula` in the
/// per-property loop). The text is parse-checked before it is returned, so a caller never
/// stores a string the loop would refuse.
///
/// > Source of truth: this function — surface: (CLI+API), through `@mununu_guarantee ltl …`.
pub fn translate_universal_text(ltl: &LtlFormula) -> Result<String, TranslationError> {
    let mut fresh = Fresh::for_formula(ltl);
    let text = universal(&nnf(ltl, false), &mut fresh, &[])?;
    crate::mu_calculus::parser::parse(&text).map_err(|e| TranslationError::Translation {
        message: format!("internal: the universal translation `{text}` does not parse: {e:?}"),
    })?;
    Ok(text)
}

/// [`translate_universal`] over the FAIR paths only — those satisfying every `fairness`
/// constraint infinitely often (an asynchronous composition's `fairness weak;`). `F b` becomes the
/// fair `AF b` (`¬ E_C G ¬b`, [`crate::verify::fairness::fair_af`]) and `b U c` becomes
/// `(b W c) ∧ fair AF c`; `G` and `W` are unchanged, because weak fairness is machine-closed —
/// every finite prefix extends to a fair path, so a safety property over every path and over the
/// fair ones agree.
pub fn translate_universal_fair(
    ltl: &LtlFormula,
    fairness: &[crate::verify::fairness::Assumption],
) -> Result<Formula, TranslationError> {
    let mut fresh = Fresh::for_formula(ltl);
    let text = universal(&nnf(ltl, false), &mut fresh, fairness)?;
    crate::mu_calculus::parser::parse(&text).map_err(|e| TranslationError::Translation {
        message: format!("internal: the universal translation `{text}` does not parse: {e:?}"),
    })
}

/// The GAME reading of an `ltl` body, for controller synthesis (mununu#1412): the objective the
/// controller must win against every uncontrollable move, with the step read as the controllable
/// predecessor `[(ctrl = controllable)]` where the path reading has the plain box.
///
/// > Source of truth: this function — surface: (CLI+API), through `context synth` on a formula
/// > written `body = ltl …;`.
///
/// `Ok(Some(_))` on the fragment below, `Ok(None)` outside it (synthesis then gives no answer:
/// [`game_not_read_reason`]), `Err` where the path translation itself refuses the formula:
///
/// ```text
/// ψ ::= b | b ∧ ψ | b ∨ ψ | X ψ | G b | F b | b U b | b W b
///     | G F b | G (b ∨ F b)                                       (b propositional, after NNF)
/// ```
///
/// The first line takes ONE controllable choice per step, so the winning region is the fixpoint
/// with the controllable predecessor in the box's place (`G b` ↦ `νX. b ∧ Cpre(X)`, the safety
/// game; `F b` ↦ `μX. b ∨ Cpre(X)`, the reachability game). That substitution is NOT exact in
/// general: the box distributes over `∧` and the controllable predecessor does not (`Cpre(A) ∧
/// Cpre(B)` lets the controller answer `A` and `B` with two different moves), so substituted
/// into the path formula of `G p ∧ F q` or `G (p → X q)` it would accept states no single
/// strategy wins from.
///
/// The second line (mununu#1427) is therefore NOT the substitution. Recurrence and response are
/// the two liveness games with a standard fixpoint of their own:
///
/// ```text
/// G F b        ↦  νY. μX. ((b ∧ Cpre(Y)) ∨ (Cpre(X) ∧ <>true))                  (the Büchi game)
/// G (c ∨ F b)  ↦  νY. ((c ∨ μX. ((b ∧ Cpre(Y)) ∨ (Cpre(X) ∧ <>true))) ∧ Cpre(Y))
/// ```
///
/// `G (a → F b)` is the second with `c = ¬a`. In the response game the inner goal is `b ∧
/// Cpre(Y)`, not `b`: with a bare `b` the two conjuncts could be answered by two different
/// moves, one that reaches `b` and then leaves the winning region and one that stays in it and
/// never reaches `b`. With `b ∧ Cpre(Y)` the controller that follows the inner ranks while an
/// obligation is open, and a move into `Y` otherwise, wins (one bit of memory on the plant);
/// conversely the states a strategy wins from satisfy the fixpoint. `<> true`, as for `F`: a
/// path that stops has not reached its goal.
// SOUNDNESS: exact on the fragment above. First line: the standard safety / reachability game
// fixpoints. Second line: the Büchi game and the response game as argued in the doc comment.
// Outside it no game reading is produced (`None`) and synthesis gives no answer, so nothing is
// over- or under-claimed. Cases and their tests:
// `x1427_every_ltl_shape_is_a_game_or_is_not_read` (which shapes, over every `LtlFormula`
// variant), `x1427_the_response_goal_must_stay_winnable` in `tests/ctxdsl` (the bare-`b`
// response fixpoint accepts a plant no strategy wins on; this one does not),
// `x1427_the_mode_automaton_*` (the verdicts, with and without `may_disable_all`),
// `x1427_without_controllable_labels_the_liveness_games_are_the_path_reading`.
pub fn translate_game(ltl: &LtlFormula) -> Result<Option<Formula>, TranslationError> {
    // The path translation decides what is an `ltl` formula at all (and names what is not).
    translate_universal(ltl)?;
    let mut fresh = Fresh::for_formula(ltl);
    let Some(text) = game(&nnf(ltl, false), &mut fresh) else {
        return Ok(None);
    };
    crate::mu_calculus::parser::parse(&text)
        .map(Some)
        .map_err(|e| TranslationError::Translation {
            message: format!("internal: the game translation `{text}` does not parse: {e:?}"),
        })
}

/// The names of the fixpoint variables a translation introduces (mununu#1485).
///
/// The translations below write μ-calculus TEXT, and the formula parser reads an identifier
/// that is spelled like an enclosing fixpoint variable as that variable. A variable named
/// `G1` therefore captured an atom `G1` of the user's formula: `ltl G (F (G1))` over a state
/// named `G1` became `nu G1. ((mu F2. (G1 || …)) && [] G1)`, which holds in every state. So a
/// variable is never given a name the formula's atoms spell: the counter moves on past it.
/// With no such atom the names are the ones they always were (`G1`, `F2`, …).
// SOUNDNESS: without this an answer depended on the names of the states: a false `holds` of
// `context eval` and a false `violated` / `holds` of `context synth`. Cases (every prefix a
// translation uses × the every-path, fair and game translations) and the tests that pin
// them: `x1485_a_fixpoint_variable_never_captures_an_atom` here,
// `x1485_an_answer_does_not_depend_on_the_names_of_the_states` in `tests/ctxdsl`.
pub(crate) struct Fresh {
    counter: usize,
    taken: std::collections::HashSet<String>,
}

impl Fresh {
    fn for_formula(ltl: &LtlFormula) -> Self {
        let mut taken = std::collections::HashSet::new();
        atoms_of(ltl, &mut taken);
        Fresh { counter: 0, taken }
    }

    /// The next variable with this prefix that no atom of the formula spells.
    fn var(&mut self, prefix: &str) -> String {
        loop {
            self.counter += 1;
            let name = format!("{prefix}{}", self.counter);
            if !self.taken.contains(&name) {
                return name;
            }
        }
    }
}

/// Every identifier the atoms of `f` spell, into `out`.
fn atoms_of(f: &LtlFormula, out: &mut std::collections::HashSet<String>) {
    use LtlFormula as L;
    match f {
        L::True | L::False => {}
        L::Predicate(p) => out.extend(crate::mu_calculus::identifiers_in(p)),
        L::Not(a)
        | L::Next(a)
        | L::Always(a)
        | L::Eventually(a)
        | L::Recurrence(a)
        | L::Stabilization(a) => atoms_of(a, out),
        L::And(x, y) | L::Or(x, y) | L::Implies(x, y) => {
            atoms_of(x, out);
            atoms_of(y, out);
        }
        L::Until { left, right } | L::WeakUntil { left, right } | L::Release { left, right } => {
            atoms_of(left, out);
            atoms_of(right, out);
        }
        L::Response { trigger, response } => {
            atoms_of(trigger, out);
            atoms_of(response, out);
        }
    }
}

/// The controllable-predecessor step, as the formula parser reads it.
const CPRE: &str = "[(ctrl = controllable)]";

/// The game reading of an NNF formula as μ-calculus text; `None` outside the fragment of
/// [`translate_game`].
fn game(f: &LtlFormula, fresh: &mut Fresh) -> Option<String> {
    use LtlFormula as L;
    if is_propositional(f) {
        return Some(prop(f));
    }
    Some(match f {
        L::And(x, y) if is_propositional(x) => format!("({} && {})", prop(x), game(y, fresh)?),
        L::And(x, y) if is_propositional(y) => format!("({} && {})", game(x, fresh)?, prop(y)),
        L::Or(x, y) if is_propositional(x) => format!("({} || {})", prop(x), game(y, fresh)?),
        L::Or(x, y) if is_propositional(y) => format!("({} || {})", game(x, fresh)?, prop(y)),
        L::Next(a) => format!("({CPRE} {})", game(a, fresh)?),
        L::Always(a) if is_propositional(a) => {
            let x = fresh.var("G");
            format!("(nu {x}. ({} && {CPRE} {x}))", prop(a))
        }
        // `<> true` as in the path reading: a deadlock reaches nothing.
        L::Eventually(a) if is_propositional(a) => {
            let x = fresh.var("F");
            format!("(mu {x}. ({} || (({CPRE} {x}) && (<> true))))", prop(a))
        }
        L::Until { left, right } if is_propositional(left) && is_propositional(right) => {
            let x = fresh.var("U");
            format!(
                "(mu {x}. ({} || ({} && (({CPRE} {x}) && (<> true)))))",
                prop(right),
                prop(left)
            )
        }
        L::WeakUntil { left, right } if is_propositional(left) && is_propositional(right) => {
            let x = fresh.var("W");
            format!(
                "(nu {x}. (({q} || {p}) && ({q} || ({CPRE} {x}))))",
                q = prop(right),
                p = prop(left),
            )
        }
        // mununu#1427 — recurrence, the Büchi game. `<> true` as for `F`.
        L::Always(a) if matches!(&**a, L::Eventually(b) if is_propositional(b)) => {
            let L::Eventually(b) = &**a else {
                return None;
            };
            let y = fresh.var("GF");
            format!("(nu {y}. {})", progress(&prop(b), &y, fresh))
        }
        // mununu#1427 — response `G (c || F b)` (`G (a -> F b)` after NNF, `c = !a`).
        L::Always(a) => {
            let L::Or(l, r) = &**a else {
                return None;
            };
            let (c, b) = match (&**l, &**r) {
                (c, L::Eventually(b)) | (L::Eventually(b), c)
                    if is_propositional(c) && is_propositional(b) =>
                {
                    (c, b)
                }
                _ => return None,
            };
            let y = fresh.var("GR");
            format!(
                "(nu {y}. (({} || {}) && ({CPRE} {y})))",
                prop(c),
                progress(&prop(b), &y, fresh)
            )
        }
        _ => return None,
    })
}

/// `μX. ((b ∧ Cpre(Y)) ∨ (Cpre(X) ∧ <>true))`: the controller forces a `b`-state from which it
/// can step back into `y`. Shared by the recurrence and the response game.
fn progress(b: &str, y: &str, fresh: &mut Fresh) -> String {
    let x = fresh.var("P");
    format!("(mu {x}. (({b} && ({CPRE} {y})) || (({CPRE} {x}) && (<> true))))")
}

/// The `ltl` shapes controller synthesis reads as a game, in the words of the surface syntax.
/// One list: the reason below and the note of an unrealizable plain-box formula quote it.
pub const GAME_SHAPES: &str = "`G b`, `F b`, `b U c`, `b W c`, `b R c`, `G F b` and `G (b -> F c)`, a condition without \
     temporal operators joined to one of them by `&&` or `||`, and `X` in front of any of \
     them (b, c without temporal operators)";

/// Why synthesis gives no answer for an `ltl` body [`translate_game`] has no reading for
/// (mununu#1427): what the shape is, which shapes are read, and what the user can write
/// instead. The remedy is CTXDSL syntax, the same on every surface that runs synthesis.
pub fn game_not_read_reason(ltl: &LtlFormula) -> String {
    format!(
        "Not decided: controller synthesis does not read the `ltl` objective `{}` as a game \
         between the controller and the plant, so it gives no answer for it. This is a mununu \
         limitation; nothing is wrong with the model. The `ltl` shapes it reads as a game: \
         {GAME_SHAPES}. To get an answer, write the objective as a fixpoint whose steps are \
         the controllable box, e.g. `nu X. (safe && [(ctrl = controllable)] X)`.",
        show(ltl)
    )
}

/// Negation normal form: negations only on atoms. `neg` is the parity of the enclosing `¬`s.
/// `¬X φ = X ¬φ` holds on total models (every state has a successor).
fn nnf(f: &LtlFormula, neg: bool) -> LtlFormula {
    use LtlFormula as L;
    let b = |x: LtlFormula| Box::new(x);
    match f {
        L::True => {
            if neg {
                L::False
            } else {
                L::True
            }
        }
        L::False => {
            if neg {
                L::True
            } else {
                L::False
            }
        }
        L::Predicate(_) => {
            if neg {
                L::Not(b(f.clone()))
            } else {
                f.clone()
            }
        }
        L::Not(a) => nnf(a, !neg),
        L::And(x, y) if !neg => L::And(b(nnf(x, false)), b(nnf(y, false))),
        L::And(x, y) => L::Or(b(nnf(x, true)), b(nnf(y, true))),
        L::Or(x, y) if !neg => L::Or(b(nnf(x, false)), b(nnf(y, false))),
        L::Or(x, y) => L::And(b(nnf(x, true)), b(nnf(y, true))),
        L::Implies(x, y) => nnf(&L::Or(b(L::Not(x.clone())), y.clone()), neg),
        L::Next(a) => L::Next(b(nnf(a, neg))),
        L::Always(a) if !neg => L::Always(b(nnf(a, false))),
        L::Always(a) => L::Eventually(b(nnf(a, true))),
        L::Eventually(a) if !neg => L::Eventually(b(nnf(a, false))),
        L::Eventually(a) => L::Always(b(nnf(a, true))),
        L::Until { left, right } if !neg => L::Until {
            left: b(nnf(left, false)),
            right: b(nnf(right, false)),
        },
        // ¬(φ U ψ) = ¬ψ W (¬φ ∧ ¬ψ)
        L::Until { left, right } => L::WeakUntil {
            left: b(nnf(right, true)),
            right: b(L::And(b(nnf(left, true)), b(nnf(right, true)))),
        },
        L::WeakUntil { left, right } if !neg => L::WeakUntil {
            left: b(nnf(left, false)),
            right: b(nnf(right, false)),
        },
        // ¬(φ W ψ) = ¬ψ U (¬φ ∧ ¬ψ)
        L::WeakUntil { left, right } => L::Until {
            left: b(nnf(right, true)),
            right: b(L::And(b(nnf(left, true)), b(nnf(right, true)))),
        },
        // φ R ψ = ψ W (φ ∧ ψ)
        L::Release { left, right } => nnf(
            &L::WeakUntil {
                left: right.clone(),
                right: b(L::And(left.clone(), right.clone())),
            },
            neg,
        ),
        L::Recurrence(a) => nnf(&L::Always(b(L::Eventually(a.clone()))), neg),
        L::Stabilization(a) => nnf(&L::Eventually(b(L::Always(a.clone()))), neg),
        L::Response { trigger, response } => nnf(
            &L::Always(b(L::Implies(
                trigger.clone(),
                b(L::Eventually(response.clone())),
            ))),
            neg,
        ),
    }
}

fn is_propositional(f: &LtlFormula) -> bool {
    use LtlFormula as L;
    match f {
        L::True | L::False | L::Predicate(_) => true,
        L::Not(a) => is_propositional(a),
        L::And(x, y) | L::Or(x, y) | L::Implies(x, y) => is_propositional(x) && is_propositional(y),
        _ => false,
    }
}

/// Propositional formula, as μ-calculus text.
fn prop(f: &LtlFormula) -> String {
    use LtlFormula as L;
    match f {
        L::True => "true".to_string(),
        L::False => "false".to_string(),
        L::Predicate(p) if p.contains(' ') => format!("({p})"),
        L::Predicate(p) => p.clone(),
        L::Not(a) => format!("(!({}))", prop(a)),
        L::And(x, y) => format!("({} && {})", prop(x), prop(y)),
        L::Or(x, y) => format!("({} || {})", prop(x), prop(y)),
        L::Implies(x, y) => format!("((!({})) || {})", prop(x), prop(y)),
        _ => unreachable!("propositional by construction"),
    }
}

fn outside(f: &LtlFormula, why: &str) -> TranslationError {
    TranslationError::Translation {
        message: format!(
            "`{}` is outside the LTL fragment mununu checks over every path ({why}). Write it \
             in μ-calculus, use `body = eltl …;` for the some-path reading, or state it as a \
             GR(1) objective.",
            show(f)
        ),
    }
}

fn universal(
    f: &LtlFormula,
    fresh: &mut Fresh,
    fairness: &[crate::verify::fairness::Assumption],
) -> Result<String, TranslationError> {
    use LtlFormula as L;
    if is_propositional(f) {
        return Ok(prop(f));
    }
    Ok(match f {
        L::And(x, y) => format!(
            "({} && {})",
            universal(x, fresh, fairness)?,
            universal(y, fresh, fairness)?
        ),
        L::Or(x, y) if is_propositional(x) => {
            format!("({} || {})", prop(x), universal(y, fresh, fairness)?)
        }
        L::Or(x, y) if is_propositional(y) => {
            format!("({} || {})", universal(x, fresh, fairness)?, prop(y))
        }
        L::Or(..) => {
            return Err(outside(
                f,
                "a disjunction of two temporal formulas holds path by path, not state by state",
            ));
        }
        L::Next(a) => format!("([] {})", universal(a, fresh, fairness)?),
        L::Always(a) => {
            let x = fresh.var("G");
            format!("(nu {x}. ({} && [] {x}))", universal(a, fresh, fairness)?)
        }
        L::Eventually(a) if is_propositional(a) && !fairness.is_empty() => {
            crate::verify::fairness::fair_af(&prop(a), fairness)
        }
        L::Eventually(a) if is_propositional(a) => {
            let x = fresh.var("F");
            format!("(mu {x}. ({} || (([] {x}) && (<> true))))", prop(a))
        }
        L::Eventually(_) => {
            return Err(outside(f, "`F` applies to a propositional formula here"));
        }
        L::Until { left, right }
            if is_propositional(left) && is_propositional(right) && !fairness.is_empty() =>
        {
            let x = fresh.var("W");
            format!(
                "((nu {x}. (({q} || {p}) && ({q} || ([] {x})))) && {})",
                crate::verify::fairness::fair_af(&prop(right), fairness),
                q = prop(right),
                p = prop(left),
            )
        }
        L::Until { left, right } if is_propositional(left) && is_propositional(right) => {
            let x = fresh.var("U");
            format!(
                "(mu {x}. ({} || ({} && (([] {x}) && (<> true)))))",
                prop(right),
                prop(left)
            )
        }
        // `p W q` in the And-root spelling `nu W. ((q || p) && (q || [] W))` — the same reading
        // as `nu W. (q || (p && [] W))`, but the spelling the one-path safety monitor recognises
        // as a weak-until block (`bad_monitor::weak_until_parts`), so a VIOLATED `G (a -> X (!a W
        // b))` ships its counterexample path like any other safety row.
        L::WeakUntil { left, right } if is_propositional(left) && is_propositional(right) => {
            let x = fresh.var("W");
            format!(
                "(nu {x}. (({q} || {p}) && ({q} || ([] {x}))))",
                q = prop(right),
                p = prop(left),
            )
        }
        L::Until { .. } | L::WeakUntil { .. } => {
            return Err(outside(
                f,
                "`U` and `W` apply to propositional formulas here",
            ));
        }
        // NNF leaves no other connective.
        _ => return Err(outside(f, "not in negation normal form")),
    })
}

/// An LTL formula in the surface syntax, for messages.
pub fn show(f: &LtlFormula) -> String {
    use LtlFormula as L;
    match f {
        L::True => "true".to_string(),
        L::False => "false".to_string(),
        L::Predicate(p) => p.clone(),
        L::Not(a) => format!("!{}", show(a)),
        L::And(x, y) => format!("({} && {})", show(x), show(y)),
        L::Or(x, y) => format!("({} || {})", show(x), show(y)),
        L::Implies(x, y) => format!("({} -> {})", show(x), show(y)),
        L::Next(a) => format!("X {}", show(a)),
        L::Always(a) => format!("G {}", show(a)),
        L::Eventually(a) => format!("F {}", show(a)),
        L::Until { left, right } => format!("({} U {})", show(left), show(right)),
        L::WeakUntil { left, right } => format!("({} W {})", show(left), show(right)),
        L::Release { left, right } => format!("({} R {})", show(left), show(right)),
        L::Recurrence(a) => format!("G F {}", show(a)),
        L::Stabilization(a) => format!("F G {}", show(a)),
        L::Response { trigger, response } => {
            format!("G ({} -> F {})", show(trigger), show(response))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ltl::parser::parse;

    fn t(s: &str) -> Result<Formula, TranslationError> {
        translate_universal(&parse(s).expect("LTL parses"))
    }

    /// mununu#1485 — what varies: the translation (every path, fair paths, game) × the shape
    /// (every prefix a variable is named with) × the name of the atom. An atom is an atom
    /// whatever it is called: the translation of a shape has as many atoms and as many
    /// variable occurrences under a name a translation gives a variable (`G1`, `F2`, `P2`,
    /// `GF1`, `Z`, `Y0`, …) as under a name it never gives.
    #[test]
    fn x1485_a_fixpoint_variable_never_captures_an_atom() {
        use crate::mu_calculus::Node;
        use crate::verify::fairness::Assumption;
        let shapes = [
            "G (A)",
            "F (A)",
            "(A) U (B)",
            "(A) W (B)",
            "(A) R (B)",
            "G (F (A))",
            "G ((A) -> F (B))",
            "X (F (A))",
            "(A) || (F (B))",
            "(G (A)) && (F (B))",
            "G ((A) -> X ((B) W (A)))",
            "G (F ((A) || (B)))",
        ];
        let names = [
            "G1", "G2", "G3", "F1", "F2", "F3", "U1", "U2", "W1", "W2", "W3", "GF1", "GR1", "P1",
            "P2", "P3", "Z", "Z_1", "Y0", "Y1", "W", "W_1",
        ];
        let count = |f: &Formula| -> (usize, usize) {
            let atoms = f
                .nodes()
                .iter()
                .filter(|n| matches!(n, Node::Predicate(_)))
                .count();
            let variables = f
                .nodes()
                .iter()
                .filter(|n| matches!(n, Node::Variable(_)))
                .count();
            (atoms, variables)
        };
        let fair = [
            Assumption::State {
                atom: "Y0".to_owned(),
            },
            Assumption::State {
                atom: "Z".to_owned(),
            },
        ];
        type Translation<'a> = (&'a str, Box<dyn Fn(&LtlFormula) -> Option<Formula> + 'a>);
        let translations: [Translation<'_>; 3] = [
            ("every path", Box::new(|f| translate_universal(f).ok())),
            (
                "fair paths",
                Box::new(|f| translate_universal_fair(f, &fair).ok()),
            ),
            ("game", Box::new(|f| translate_game(f).ok().flatten())),
        ];
        let mut cells = 0;
        for (which, translate) in &translations {
            for shape in shapes {
                let spell = |a: &str, b: &str| shape.replace('A', a).replace('B', b);
                let neutral = parse(&spell("qa", "qb")).expect("LTL parses");
                let Some(expected) = translate(&neutral).map(|f| count(&f)) else {
                    continue;
                };
                for a in names {
                    for b in names {
                        if a == b {
                            continue;
                        }
                        let text = spell(a, b);
                        let formula = parse(&text).expect("LTL parses");
                        let found = translate(&formula)
                            .map(|f| count(&f))
                            .unwrap_or_else(|| panic!("{which}: `{text}` is not translated"));
                        assert_eq!(
                            found, expected,
                            "{which}: `{text}` has (atoms, variable occurrences) {found:?}, \
                             and {expected:?} under neutral names"
                        );
                        cells += 1;
                    }
                }
            }
        }
        assert!(cells > 10_000, "{cells} cells");
        // With no colliding atom the names are the ones they always were.
        assert_eq!(
            translate_universal_text(&parse("G (F (a))").expect("parses")).expect("translates"),
            "(nu G1. ((mu F2. (a || (([] F2) && (<> true)))) && [] G1))"
        );
    }

    #[test]
    fn the_fragment_translates_and_the_rest_is_refused() {
        for ok in [
            "G p",
            "F p",
            "G (p -> F q)",
            "G F p",
            "p U q",
            "p W q",
            "X G p",
            "!G p",
            "!(p U q)",
            "G (p -> X q)",
            "G (p || X q)",
            "p R q",
        ] {
            assert!(t(ok).is_ok(), "{ok}: {:?}", t(ok).err());
        }
        for bad in [
            "F G p",
            "G p || G q",
            "F (p && X q)",
            "(G p) U q",
            "!(G F p)",
        ] {
            let err = t(bad).expect_err(bad).to_string();
            assert!(err.contains("outside the LTL fragment"), "{bad}: {err}");
        }
    }

    #[test]
    fn x1412_the_game_reading_covers_exactly_the_single_step_fragment() {
        use crate::mu_calculus::{Control, Node};
        let g = |s: &str| translate_game(&parse(s).expect("LTL parses"));
        // One controllable choice per step: a game reading, every step the controllable box.
        for inside in [
            "G p",
            "F p",
            "p U q",
            "p W q",
            "p R q",
            "X G p",
            "X X p",
            "!G p",
            "!(p U q)",
            "!F p",
            "r && G p",
            "r || F p",
            "G (p && !q)",
        ] {
            let f = g(inside)
                .unwrap_or_else(|e| panic!("{inside}: {e}"))
                .unwrap_or_else(|| panic!("{inside}: no game reading"));
            let mut steps = 0;
            for node in f.nodes() {
                if let Node::Modal { guard, target, .. } = node {
                    // `<> true` (a successor exists) is the one plain modality.
                    if matches!(f.node(*target), Node::True) {
                        continue;
                    }
                    steps += 1;
                    assert_eq!(guard.control, Control::Controllable, "{inside}");
                }
            }
            assert!(steps > 0, "{inside}: no step modality");
        }
        // Two obligations on one step: the substitution would let two different controllable
        // moves answer them, so no game reading is produced and synthesis gives no answer
        // (mununu#1427; recurrence and response have fixpoints of their own, tested below).
        for outside in [
            "G (p -> X q)",
            "G (p || X q)",
            "G p && F q",
            "G p && G q",
            "X p && X q",
        ] {
            assert!(
                g(outside)
                    .unwrap_or_else(|e| panic!("{outside}: {e}"))
                    .is_none(),
                "{outside}"
            );
        }
        // What is no `ltl` formula stays refused, with the path translation's message.
        for refused in ["F G p", "G p || G q", "F (p && X q)"] {
            let err = g(refused).expect_err(refused).to_string();
            assert!(err.contains("outside the LTL fragment"), "{refused}: {err}");
        }
        // Negation is removed in the LTL formula, before any modality exists: `!G p` is the
        // reachability game for `!p`, a least fixpoint, never a negated or dualised box.
        let f = g("!G p").unwrap().unwrap();
        assert!(matches!(f.node(f.root()), Node::Mu { .. }));
    }

    /// What controller synthesis does with an `ltl` body.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Reading {
        /// [`translate_game`] has a reading; synthesis solves it.
        Game,
        /// No game reading; synthesis reports "not decided" with [`game_not_read_reason`].
        NotDecided,
        /// The path translation refuses the formula: the model does not load, for
        /// `context eval` and synthesis alike.
        Refused,
    }

    fn reading(f: &LtlFormula) -> Reading {
        match translate_game(f) {
            Ok(Some(_)) => Reading::Game,
            Ok(None) => Reading::NotDecided,
            Err(_) => Reading::Refused,
        }
    }

    /// One sample of the variant after `f`'s in [`LtlFormula`], `None` after the last. The
    /// match has no wildcard: a new variant does not compile until it is given a place in the
    /// chain, and then the test below demands its rows.
    fn next_variant(f: &LtlFormula) -> Option<LtlFormula> {
        use LtlFormula as L;
        let p = || Box::new(L::Predicate("p".into()));
        let q = || Box::new(L::Predicate("q".into()));
        Some(match f {
            L::True => L::False,
            L::False => L::Predicate("p".into()),
            L::Predicate(_) => L::Not(p()),
            L::Not(_) => L::And(p(), q()),
            L::And(..) => L::Or(p(), q()),
            L::Or(..) => L::Implies(p(), q()),
            L::Implies(..) => L::Next(p()),
            L::Next(_) => L::Always(p()),
            L::Always(_) => L::Eventually(p()),
            L::Eventually(_) => L::Until {
                left: p(),
                right: q(),
            },
            L::Until { .. } => L::WeakUntil {
                left: p(),
                right: q(),
            },
            L::WeakUntil { .. } => L::Release {
                left: p(),
                right: q(),
            },
            L::Release { .. } => L::Recurrence(p()),
            L::Recurrence(_) => L::Stabilization(p()),
            L::Stabilization(_) => L::Response {
                trigger: p(),
                response: q(),
            },
            L::Response { .. } => return None,
        })
    }

    /// mununu#1427 — every shape the `ltl` parser accepts, by root operator of the AST (every
    /// [`LtlFormula`] variant, enumerated through [`next_variant`]), over propositional
    /// operands and over a temporal operand where the variant takes one, with what synthesis
    /// does on it. No row is "solved as the every-path formula".
    #[test]
    fn x1427_every_ltl_shape_is_a_game_or_is_not_read() {
        use LtlFormula as L;
        use Reading::{Game, NotDecided, Refused};
        let p = || Box::new(L::Predicate("p".into()));
        let q = || Box::new(L::Predicate("q".into()));
        let g = |a: Box<L>| Box::new(L::Always(a));
        let f = |a: Box<L>| Box::new(L::Eventually(a));
        let x = |a: Box<L>| Box::new(L::Next(a));
        // (root variant with propositional operands, its reading,
        //  the same root over temporal operands with their readings)
        type Row = (L, Reading, Vec<(L, Reading)>);
        let rows: Vec<Row> = vec![
            (L::True, Game, vec![]),
            (L::False, Game, vec![]),
            (L::Predicate("p".into()), Game, vec![]),
            (
                L::Not(p()),
                Game,
                vec![
                    (L::Not(g(p())), Game),                          // F !p
                    (L::Not(f(p())), Game),                          // G !p
                    (L::Not(Box::new(L::Recurrence(p()))), Refused), // F G !p
                    (L::Not(Box::new(L::Stabilization(p()))), Game), // G F !p
                ],
            ),
            (
                L::And(p(), q()),
                Game,
                vec![
                    (L::And(p(), g(q())), Game),
                    (L::And(p(), Box::new(L::Recurrence(q()))), Game),
                    (L::And(g(p()), f(q())), NotDecided),
                    (L::And(g(p()), g(q())), NotDecided),
                    (L::And(x(p()), x(q())), NotDecided),
                ],
            ),
            (
                L::Or(p(), q()),
                Game,
                vec![(L::Or(p(), f(q())), Game), (L::Or(g(p()), g(q())), Refused)],
            ),
            (
                L::Implies(p(), q()),
                Game,
                vec![
                    (L::Implies(p(), g(q())), Game),
                    (L::Implies(g(p()), q()), Game), // F !p || q
                    (L::Implies(f(p()), f(q())), Refused),
                ],
            ),
            (
                L::Next(p()),
                Game,
                vec![
                    (L::Next(g(p())), Game),
                    (L::Next(Box::new(L::Recurrence(p()))), Game),
                    (L::Next(Box::new(L::And(g(p()), f(q())))), NotDecided),
                ],
            ),
            (
                L::Always(p()),
                Game,
                vec![
                    (L::Always(f(p())), Game), // recurrence, written out
                    (L::Always(Box::new(L::Implies(p(), f(q())))), Game), // response, written out
                    (L::Always(Box::new(L::Or(f(q()), p()))), Game),
                    (L::Always(Box::new(L::Implies(p(), x(q())))), NotDecided),
                    (L::Always(Box::new(L::Or(p(), x(q())))), NotDecided),
                    (L::Always(x(p())), NotDecided),
                    (L::Always(g(p())), NotDecided),
                    (
                        L::Always(Box::new(L::Until {
                            left: p(),
                            right: q(),
                        })),
                        NotDecided,
                    ),
                    (L::Always(Box::new(L::And(p(), f(q())))), NotDecided),
                ],
            ),
            (
                L::Eventually(p()),
                Game,
                vec![
                    (L::Eventually(g(p())), Refused),
                    (L::Eventually(Box::new(L::And(p(), x(q())))), Refused),
                ],
            ),
            (
                L::Until {
                    left: p(),
                    right: q(),
                },
                Game,
                vec![(
                    L::Until {
                        left: g(p()),
                        right: q(),
                    },
                    Refused,
                )],
            ),
            (
                L::WeakUntil {
                    left: p(),
                    right: q(),
                },
                Game,
                vec![(
                    L::WeakUntil {
                        left: p(),
                        right: f(q()),
                    },
                    Refused,
                )],
            ),
            (
                L::Release {
                    left: p(),
                    right: q(),
                },
                Game,
                vec![(
                    L::Release {
                        left: x(p()),
                        right: q(),
                    },
                    Refused,
                )],
            ),
            (
                L::Recurrence(p()),
                Game,
                vec![(L::Recurrence(x(p())), Refused)],
            ),
            (
                L::Stabilization(p()),
                Refused,
                vec![(L::Stabilization(x(p())), Refused)],
            ),
            (
                L::Response {
                    trigger: p(),
                    response: q(),
                },
                Game,
                vec![
                    (
                        L::Response {
                            trigger: p(),
                            response: x(q()),
                        },
                        Refused,
                    ),
                    (
                        L::Response {
                            trigger: g(p()),
                            response: q(),
                        },
                        Refused, // G (F !p || F q)
                    ),
                ],
            ),
        ];

        // The rows are the variants, each once, in the order of the chain.
        let mut variant = Some(L::True);
        for (seen, (root, expected, nested)) in rows.iter().enumerate() {
            let sample = variant
                .take()
                .expect("a row for a variant the chain does not have");
            assert_eq!(
                std::mem::discriminant(root),
                std::mem::discriminant(&sample),
                "row {seen} is `{}`, the chain has `{}`",
                show(root),
                show(&sample)
            );
            assert_eq!(reading(root), *expected, "`{}`", show(root));
            for (shape, expected) in nested {
                assert_eq!(
                    std::mem::discriminant(shape),
                    std::mem::discriminant(root),
                    "`{}` is listed under `{}`",
                    show(shape),
                    show(root)
                );
                assert_eq!(reading(shape), *expected, "`{}`", show(shape));
                // The reason of a shape that is not read names it, the shapes that are, and
                // the syntax to write instead; it is a limitation, and says so.
                if *expected == NotDecided {
                    let reason = game_not_read_reason(shape);
                    for part in [
                        show(shape).as_str(),
                        "mununu limitation",
                        GAME_SHAPES,
                        "[(ctrl = controllable)]",
                    ] {
                        assert!(reason.contains(part), "`{part}` in: {reason}");
                    }
                }
            }
            variant = next_variant(&sample);
        }
        assert!(
            variant.is_none(),
            "no row for `{}`",
            variant.as_ref().map(show).unwrap_or_default()
        );

        // The surface syntax reaches the same readings (the parser's own spellings).
        for (text, expected) in [
            ("G F p", Game),
            ("G (p -> F q)", Game),
            ("G (!p || F q)", Game),
            ("!(F G p)", Game),
            ("r && G F p", Game),
            ("X G F p", Game),
            ("G (p -> X q)", NotDecided),
            ("G p && F q", NotDecided),
            ("G F p && G F q", NotDecided),
            ("G F p -> G F q", Refused),
            ("F G p", Refused),
        ] {
            assert_eq!(reading(&parse(text).expect(text)), expected, "{text}");
        }
    }

    /// mununu#1427 — the two liveness games are their own fixpoints, not the substitution: a
    /// greatest fixpoint outside, the progress fixpoint inside, every step the controllable
    /// box, and the goal of the progress fixpoint a step back into the outer variable.
    #[test]
    fn x1427_recurrence_and_response_are_the_buchi_and_the_response_game() {
        use crate::mu_calculus::{Control, Node};
        for text in ["G F p", "G (p -> F q)"] {
            let f = translate_game(&parse(text).unwrap()).unwrap().unwrap();
            assert!(matches!(f.node(f.root()), Node::Nu { .. }), "{text}");
            assert_eq!(f.alternation_depth(), 2, "{text}");
            let mut steps = 0;
            for node in f.nodes() {
                if let Node::Modal { guard, target, .. } = node {
                    if matches!(f.node(*target), Node::True) {
                        continue;
                    }
                    steps += 1;
                    assert_eq!(guard.control, Control::Controllable, "{text}");
                }
            }
            // recurrence: Cpre(Y), Cpre(X); response: those and the outer Cpre(Y).
            assert_eq!(steps, if text == "G F p" { 2 } else { 3 }, "{text}");
        }
    }

    #[test]
    fn negation_is_pushed_to_the_atoms() {
        // `!G p` is `F !p`: a least fixpoint over boxes, not a negated greatest fixpoint.
        let f = t("!G p").unwrap();
        assert!(matches!(
            f.node(f.root()),
            crate::mu_calculus::Node::Mu { .. }
        ));
    }
}

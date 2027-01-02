//! Guarantees relativized to the assumptions (OpenTitan coverage, Phase 4).
//!
//! > Source of truth: [`relativize`] — surface: (CLI+API), through `sv verify-auto --assumes
//! > precondition` (the default).
//!
//! With the assumptions compiled into the monotone signal `ok` (`btor2::assume_monitor`), a
//! guarantee is checked on the traces along which every assumption has held so far by guarding
//! each **boolean block** of its formula by polarity:
//!
//! - where the formula quantifies UNIVERSALLY (an `assert`, a `[]`, a `nu` over boxes) the block
//!   `B` becomes `(!ok || B)` — a state where an assumption has broken owes nothing;
//! - where it quantifies EXISTENTIALLY (a `cover`, a `<>`, the `EF` of recoverability) it becomes
//!   `(ok && B)` — the witness must stay on assumption-respecting states;
//! - an existential fixpoint in a universal position (`AG EF b`'s `EF b`) is guarded as a whole,
//!   `(!kept || EF (kept && b))`, and dually, with `kept` the states from which SOME run keeps
//!   the assumptions for ever, `nu K. (ok && <> K)` ([`kept_for_ever`]).
//!
//! **Why `kept` and not `ok` there** (mununu#1498). `ok` says that no assumption has broken so
//! far. A state from which every continuation breaks one still has it: the choice that dooms the
//! run comes some cycles before the break (`assume property (!x2)`, `x2` a copy of the input two
//! cycles late). What that costs depends on what the answer rests on:
//!
//! | the block | the answer rests on | guarded by |
//! |---|---|---|
//! | `AG B` (a safety assertion) | VIOLATED: a run prefix on which every assumption holds, the documented reading (a break after the failure does not undo it). HOLDS: no such prefix, the stronger statement | `ok` |
//! | `EF t` (a cover) | HOLDS: a run prefix that reaches `t`, the same reading (the ruling of 2026-12-30). VIOLATED: no prefix reaches it, the stronger statement | `ok` |
//! | `AG AF b`, `AG (a -> AF b)`, `EG p` | a whole run that keeps `ok` for ever, or that there is none: exact | `ok` |
//! | `AG EF b`, `EF AG b`, an `EF` or an `EG` inside an `AG` | whether SOME continuation of a reached state exists: at a doomed state none that keeps the assumptions does, and what its prefixes reach is no evidence for either answer | `kept` |
//!
//! Both signals are monotone along every path (`ok` never comes back, and a state with a successor
//! in `kept` is in it), so guarding the blocks equals rewriting every modality
//! (`AG (!ok || B)` ≡ `!ok || AG_{ok} B`), and keeps the formula in the shapes the reachability and
//! liveness-to-safety rescue lanes reduce. A shape this cannot guard soundly — a negated modality,
//! a fixpoint mixing `[]` and `<>`, a guarded modality — is refused, and the caller checks that
//! guarantee WITHOUT the assumptions (the stronger obligation).

use crate::mu_calculus::{Formula, Guard, ModalKind, Node, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polarity {
    Universal,
    Existential,
}

fn is_boolean(f: &Formula, id: NodeId) -> bool {
    match f.node(id) {
        Node::True | Node::False | Node::Predicate(_) => true,
        Node::Not(a) => is_boolean(f, *a),
        Node::And(a, b) | Node::Or(a, b) => is_boolean(f, *a) && is_boolean(f, *b),
        _ => false,
    }
}

/// The quantifier a fixpoint's own modalities use (nested fixpoints excluded): `None` when it has
/// none, `Err` when it mixes `[]` and `<>`.
fn fixpoint_polarity(f: &Formula, body: NodeId) -> Result<Option<Polarity>, String> {
    fn walk(f: &Formula, id: NodeId, seen: &mut (bool, bool)) {
        match f.node(id) {
            Node::Modal { kind, target, .. } => {
                match kind {
                    ModalKind::Box => seen.0 = true,
                    ModalKind::Diamond => seen.1 = true,
                }
                walk(f, *target, seen);
            }
            Node::Not(a) => walk(f, *a, seen),
            Node::And(a, b) | Node::Or(a, b) => {
                walk(f, *a, seen);
                walk(f, *b, seen);
            }
            _ => {}
        }
    }
    let mut seen = (false, false);
    walk(f, body, &mut seen);
    match seen {
        (true, true) => Err("a fixpoint that mixes `[]` and `<>`".to_string()),
        (true, false) => Ok(Some(Polarity::Universal)),
        (false, true) => Ok(Some(Polarity::Existential)),
        (false, false) => Ok(None),
    }
}

/// Print a node back in the syntax `mu_calculus::parser` reads.
pub(crate) fn print(f: &Formula, id: NodeId) -> Result<String, String> {
    Ok(match f.node(id) {
        Node::True => "true".to_string(),
        Node::False => "false".to_string(),
        Node::Predicate(p) => {
            if p.contains(' ') {
                format!("({p})")
            } else {
                p.clone()
            }
        }
        Node::Variable(v) => f.var(*v).name.clone(),
        Node::Not(a) => format!("(!({}))", print(f, *a)?),
        Node::And(a, b) => format!("({} && {})", print(f, *a)?, print(f, *b)?),
        Node::Or(a, b) => format!("({} || {})", print(f, *a)?, print(f, *b)?),
        Node::Modal {
            kind,
            guard,
            target,
        } => {
            if *guard != Guard::default() {
                return Err("a guarded modality".to_string());
            }
            let op = if *kind == ModalKind::Box { "[]" } else { "<>" };
            format!("{op} {}", print(f, *target)?)
        }
        // Parenthesised whole: a binder's scope extends as far right as it can, so an unwrapped
        // `mu Y. (A) && B` re-parses as `mu Y. ((A) && B)`.
        Node::Mu { var, body } => format!("(mu {}. ({}))", f.var(*var).name, print(f, *body)?),
        Node::Nu { var, body } => format!("(nu {}. ({}))", f.var(*var).name, print(f, *body)?),
    })
}

/// The two spellings of one guard: `excused` releases a universal block (`(excused || B)`),
/// `owed` keeps an existential one (`(owed && B)`) — `excused ≡ ¬owed`. For the assumptions
/// `owed` is the monitor signal `ok`; for a kept `disable iff (D)`, `excused` is `D`.
struct Guards {
    excused: String,
    owed: String,
    /// The guards from the first fixpoint of the opposite quantifier on (mununu#1498): the
    /// assumptions' own, over the states from which some run keeps them for ever. `None` when
    /// they are these.
    at_alternation: Option<Box<Guards>>,
}

/// The variable [`kept_for_ever`] and [`broken_on_every_run`] bind: no signal of a design has
/// this name, so it captures no atom of what is written inside.
const KEPT: &str = "mununu_kept";

/// The states from which some run keeps `ok` for ever: `nu K. (ok && <> K)`. With no signal,
/// the states from which some run of the model never ends (`nu K. <> K`), which is what a
/// BTOR2 `constraint` leaves: the engine's `<>` follows only steps on which every constraint
/// holds.
// SOUNDNESS: exact, for a signal that is true at every cycle at which it is asked and for a
// finite model: a greatest fixpoint of the predecessor. Cases:
// `x1498_every_shape_is_guarded_by_what_its_answer_rests_on`, and on models
// `x1498_a_state_that_can_no_longer_keep_an_assumption_is_on_no_run`.
pub fn kept_for_ever(ok: Option<&str>) -> String {
    match ok {
        Some(ok) => format!("(nu {KEPT}. (({ok}) && <> {KEPT}))"),
        None => format!("(nu {KEPT}. (<> {KEPT}))"),
    }
}

/// The complement of [`kept_for_ever`], written as its dual: every run breaks `ok` at some
/// cycle, or (with no signal) every run of the model ends.
pub fn broken_on_every_run(ok: Option<&str>) -> String {
    match ok {
        Some(ok) => format!("(mu {KEPT}. ((!({ok})) || [] {KEPT}))"),
        None => format!("(mu {KEPT}. ([] {KEPT}))"),
    }
}

/// The guards of [`kept_for_ever`], at every block.
fn guards_on_complete_runs(ok: Option<&str>) -> Guards {
    Guards {
        excused: broken_on_every_run(ok),
        owed: kept_for_ever(ok),
        at_alternation: None,
    }
}

fn guard(block: String, g: &Guards, pol: Polarity) -> String {
    match pol {
        Polarity::Universal => format!("({} || {block})", g.excused),
        Polarity::Existential => format!("({} && {block})", g.owed),
    }
}

fn rel(f: &Formula, id: NodeId, g: &Guards, pol: Polarity) -> Result<String, String> {
    if is_boolean(f, id) {
        // A negated block under a universal guard prints as `!(owed && X)` — the same boolean as
        // `excused || !X`, in the single-negation shape the liveness rescue reduces as an
        // antecedent. Not for the guards of `kept_for_ever`: a negated fixpoint is written as
        // its dual.
        if pol == Polarity::Universal
            && !g.owed.contains(KEPT)
            && let Node::Not(inner) = f.node(id)
        {
            return Ok(format!("(!(({} && {})))", g.owed, print(f, *inner)?));
        }
        return Ok(guard(print(f, id)?, g, pol));
    }
    Ok(match f.node(id) {
        Node::Variable(v) => f.var(*v).name.clone(),
        Node::Not(_) => return Err("a negated modality".to_string()),
        Node::And(a, b) => format!("({} && {})", rel(f, *a, g, pol)?, rel(f, *b, g, pol)?),
        Node::Or(a, b) => format!("({} || {})", rel(f, *a, g, pol)?, rel(f, *b, g, pol)?),
        Node::Modal {
            kind,
            guard: modal_guard,
            target,
        } => {
            if *modal_guard != Guard::default() {
                return Err("a guarded modality".to_string());
            }
            let (op, inner) = match kind {
                ModalKind::Box => ("[]", Polarity::Universal),
                ModalKind::Diamond => ("<>", Polarity::Existential),
            };
            if inner != pol {
                // `<>` under a universal block (or `[]` under an existential one) outside a
                // fixpoint of its own polarity: not a shape the translator emits.
                return Err(
                    "a modality of the opposite polarity outside its own fixpoint".to_string(),
                );
            }
            format!("{op} {}", rel(f, *target, g, inner)?)
        }
        Node::Mu { var, body } | Node::Nu { var, body } => {
            let kw = if matches!(f.node(id), Node::Mu { .. }) {
                "mu"
            } else {
                "nu"
            };
            let own = fixpoint_polarity(f, *body)?.unwrap_or(pol);
            // mununu#1498 — the quantifier changes here: from this fixpoint in, and for its
            // own guard, a state counts only when some run keeps the assumptions from it.
            let g = if own == pol {
                g
            } else {
                g.at_alternation.as_deref().unwrap_or(g)
            };
            let inner = format!("({kw} {}. ({}))", f.var(*var).name, rel(f, *body, g, own)?);
            if own == pol {
                inner
            } else {
                guard(inner, g, pol)
            }
        }
        Node::True | Node::False | Node::Predicate(_) => unreachable!("boolean, handled above"),
    })
}

/// A kept `disable iff (D)` applied to a property BODY (before its `nu X. (… && [] X)` wrapper, or
/// a cover's `mu X. (… || <> X)`): an attempt is aborted when `D` holds at ANY cycle from its
/// start to its end (IEEE 1800-2023 16.12, mununu#1508). The body is the attempt as it stands at
/// one cycle; what it still owes later is the target of a modality. So the guard is put
///
/// - on what the attempt is at its start, and on the target of EVERY modality: `(D || …)` where
///   the body quantifies universally, `(!D && …)` where existentially;
/// - on the body of every fixpoint, so that a recursion through it (`[] Y`) meets it too;
/// - on every boolean block, as before, which leaves a target that the blocks already settle
///   (`[] c`, `[] (!b || [] c)`) with one guard.
///
/// | the body | under `D` |
/// |---|---|
/// | `[] [] c` (`##2 c`) | `(D \|\| [] (D \|\| [] (D \|\| c)))` |
/// | `[] (b && [] c)` | `(D \|\| [] (D \|\| ((D \|\| b) && [] (D \|\| c))))` |
/// | `a && <> <> c` (a cover) | `(!D && a) && <> (!D && <> (!D && c))` |
///
/// It guarded the blocks and the start alone (mununu#705, #708), so a cycle at which the attempt
/// only waits did not look at `D`: a pipeline flushed in the middle of `vld |-> ##2 v2` was
/// VIOLATED, and a cover with such a gap had to be refused.
// SOUNDNESS: exact on a run. At a cycle where `D` holds the guarded body is true (false for a
// cover) whatever it says, by the guard of its start; where `D` does not, each block reads as
// written and each modality leads to the guarded rest, which is the attempt one cycle later. So
// an `assert` fails iff the attempt fails in cycles before the first `D`, and a `cover` is hit
// iff its match ends before it. Test, on every shape the translator writes and on random runs,
// against a reader of the attempt cut at the first `D`:
// `x1508_a_disable_at_any_cycle_of_an_attempt_aborts_it`.
pub fn guard_with_disable(body: &str, disable: &str, existential: bool) -> Result<String, String> {
    let f = crate::mu_calculus::parser::parse(body)
        .map_err(|e| format!("formula does not parse: {e}"))?;
    let g = Guards {
        excused: disable.to_string(),
        owed: format!("(!({disable}))"),
        at_alternation: None,
    };
    let pol = if existential {
        Polarity::Existential
    } else {
        Polarity::Universal
    };
    let out = abort_from(&f, f.root(), &g, pol)?;
    crate::mu_calculus::parser::parse(&out)
        .map_err(|e| format!("the guarded body does not parse ({e}): {out}"))?;
    Ok(out)
}

/// What the attempt still owes at one cycle, aborted when the guard fires at it: `id` with every
/// later cycle guarded, and guarded itself unless its blocks already settle it.
fn abort_from(f: &Formula, id: NodeId, g: &Guards, pol: Polarity) -> Result<String, String> {
    let rest = abort_later(f, id, g, pol)?;
    Ok(if guards_the_start(f, id, pol == Polarity::Existential) {
        rest
    } else {
        guard(rest, g, pol)
    })
}

fn abort_later(f: &Formula, id: NodeId, g: &Guards, pol: Polarity) -> Result<String, String> {
    if is_boolean(f, id) {
        return rel(f, id, g, pol);
    }
    Ok(match f.node(id) {
        Node::Variable(v) => f.var(*v).name.clone(),
        Node::And(a, b) => format!(
            "({} && {})",
            abort_later(f, *a, g, pol)?,
            abort_later(f, *b, g, pol)?
        ),
        Node::Or(a, b) => format!(
            "({} || {})",
            abort_later(f, *a, g, pol)?,
            abort_later(f, *b, g, pol)?
        ),
        Node::Modal {
            kind,
            guard: modal_guard,
            target,
        } => {
            if *modal_guard != Guard::default() {
                return Err("a guarded modality".to_string());
            }
            let op = match (kind, pol) {
                (ModalKind::Box, Polarity::Universal) => "[]",
                (ModalKind::Diamond, Polarity::Existential) => "<>",
                _ => return Err("a modality of the opposite polarity".to_string()),
            };
            format!("{op} {}", abort_from(f, *target, g, pol)?)
        }
        Node::Mu { var, body } => {
            format!(
                "(mu {}. ({}))",
                f.var(*var).name,
                abort_from(f, *body, g, pol)?
            )
        }
        Node::Nu { var, body } => {
            format!(
                "(nu {}. ({}))",
                f.var(*var).name,
                abort_from(f, *body, g, pol)?
            )
        }
        Node::Not(_) => return Err("a negated modality".to_string()),
        Node::True | Node::False | Node::Predicate(_) => unreachable!("boolean, handled above"),
    })
}

/// mununu#1465 (round 6) — `body` with every boolean block replaced by `false`: what is left of
/// a property body when nothing is known of what it says, only where it looks. Guarded by a
/// kept `disable iff` ([`guard_with_disable`]) it reads "the disable is true at a cycle this
/// attempt looks at, on every way the attempt can go", which is the question of whether an
/// attempt can run to its end un-aborted. `Err` for a shape [`guard_with_disable`] refuses.
// SOUNDNESS: a block stands in a positive position of the body (a negation is inside a block,
// never around a modality), so the body is monotone in each block and `false` gives the
// strongest body there is: when the guarded result holds, the guarded body holds whatever its
// blocks say. Test: `x1465_the_body_with_every_block_false_is_the_strongest_body`.
pub fn with_every_block_false(body: &str) -> Result<String, String> {
    fn walk(f: &Formula, id: NodeId) -> Result<String, String> {
        if is_boolean(f, id) {
            return Ok("false".to_string());
        }
        Ok(match f.node(id) {
            Node::Variable(v) => f.var(*v).name.clone(),
            Node::Not(_) => return Err("a negated modality".to_string()),
            Node::And(a, b) => format!("({} && {})", walk(f, *a)?, walk(f, *b)?),
            Node::Or(a, b) => format!("({} || {})", walk(f, *a)?, walk(f, *b)?),
            Node::Modal {
                kind,
                guard,
                target,
            } => {
                if *guard != Guard::default() {
                    return Err("a guarded modality".to_string());
                }
                let op = if *kind == ModalKind::Box { "[]" } else { "<>" };
                format!("{op} {}", walk(f, *target)?)
            }
            Node::Mu { var, body } => format!("(mu {}. ({}))", f.var(*var).name, walk(f, *body)?),
            Node::Nu { var, body } => format!("(nu {}. ({}))", f.var(*var).name, walk(f, *body)?),
            // A boolean: taken by the test above.
            Node::True | Node::False | Node::Predicate(_) => "false".to_string(),
        })
    }
    let f = crate::mu_calculus::parser::parse(body)
        .map_err(|e| format!("formula does not parse: {e}"))?;
    walk(&f, f.root())
}

/// Whether guarding the boolean blocks of `id` already settles it at the cycle it is read when the
/// guard fires: a guarded block there is true (universal) or false (existential), so a disjunction
/// needs one such side and a conjunction both — dually for the existential reading. A fixpoint
/// and its variable are settled: [`abort_later`] guards the fixpoint's body.
fn guards_the_start(f: &Formula, id: NodeId, existential: bool) -> bool {
    if is_boolean(f, id) {
        return true;
    }
    let side = |n: &NodeId| guards_the_start(f, *n, existential);
    match f.node(id) {
        Node::Or(a, b) if !existential => side(a) || side(b),
        Node::And(a, b) if existential => side(a) || side(b),
        Node::Or(a, b) | Node::And(a, b) => side(a) && side(b),
        Node::Mu { .. } | Node::Nu { .. } | Node::Variable(_) => true,
        _ => false,
    }
}

/// Relativize `formula` to the monotone assumption signal `ok`. `existential` is true for a
/// `cover` (its root quantifies existentially). `Err(reason)` for a shape this does not guard.
pub fn relativize(formula: &str, ok: &str, existential: bool) -> Result<String, String> {
    guard_blocks(
        formula,
        &Guards {
            excused: format!("(!({ok}))"),
            owed: ok.to_string(),
            at_alternation: Some(Box::new(guards_on_complete_runs(Some(ok)))),
        },
        existential,
    )
}

/// [`relativize`] with every block guarded by [`kept_for_ever`]: `formula` on the runs that keep
/// the assumptions for ever, and on no prefix of another run. For a question about a row whose
/// own answer rests on whole runs (is the antecedent of `AG (a -> AF b)` reached where a run
/// goes on), where a doomed prefix is no evidence.
pub fn relativize_to_complete_runs(
    formula: &str,
    ok: &str,
    existential: bool,
) -> Result<String, String> {
    guard_blocks(formula, &guards_on_complete_runs(Some(ok)), existential)
}

/// mununu#1498 — [`relativize`] for a model whose restriction is in its transition relation
/// (BTOR2 `constraint` lines) and has no signal: a block of the outer quantifier is left as it
/// is, because the engine's modalities already follow only the steps the constraints allow; from
/// the first fixpoint of the opposite quantifier on, a state counts only when some run of the
/// model goes on from it for ever.
pub fn relativize_to_unending_runs(formula: &str, existential: bool) -> Result<String, String> {
    guard_blocks(
        formula,
        &Guards {
            excused: "false".to_string(),
            owed: "true".to_string(),
            at_alternation: Some(Box::new(guards_on_complete_runs(None))),
        },
        existential,
    )
}

/// Whether `formula`'s root quantifies existentially (2026-10-30): a `mu` / `nu` whose body
/// reaches only `<>` modalities — `EF t` is `mu X. (t || <> X)` — so that [`relativize`] guards
/// it as it guards a cover. A guarantee row is an `assert` whatever its shape, and guarding an EF
/// root universally yields `(!ok) || EF (ok && t)`, which an initial state that already breaks
/// the assumption satisfies at once: a vacuous HOLDS on the one row that exists to rule vacuity
/// out (measured 2026-10-30: a 2-bit counter under `assume property (!inc)`, `rtl_reachable
/// TARGET="q == 3"` HOLDS although no assumption-keeping trace reaches it). A root that is not a
/// fixpoint, or whose body mixes `[]` and `<>`, is read as universal, as before.
pub fn root_is_existential(formula: &str) -> bool {
    let Ok(f) = crate::mu_calculus::parser::parse(formula) else {
        return false;
    };
    match f.node(f.root()) {
        Node::Mu { body, .. } | Node::Nu { body, .. } => {
            matches!(
                fixpoint_polarity(&f, *body),
                Ok(Some(Polarity::Existential))
            )
        }
        _ => false,
    }
}

fn guard_blocks(formula: &str, g: &Guards, existential: bool) -> Result<String, String> {
    let f = crate::mu_calculus::parser::parse(formula)
        .map_err(|e| format!("formula does not parse: {e}"))?;
    let pol = if existential {
        Polarity::Existential
    } else {
        Polarity::Universal
    };
    let out = rel(&f, f.root(), g, pol)?;
    crate::mu_calculus::parser::parse(&out)
        .map_err(|e| format!("relativized formula does not parse ({e}): {out}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printed(s: &str) -> String {
        let f = crate::mu_calculus::parser::parse(s).expect("parses");
        print(&f, f.root()).expect("prints")
    }

    #[test]
    fn the_printer_round_trips_every_translator_shape() {
        for s in [
            "nu X. ((x == 3) && [] X)",
            "nu X. (((!((a && b))) || [] (c != 0)) && [] X)",
            "nu X. ((mu Y. ((cnt == 0) || [] Y)) && [] X)",
            "mu X. ((st == 2) || <> X)",
            "nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)",
            "nu X. ((mununu_x_00ff00ff00ff00ff || (!(e__bits1_1))) && [] X)",
            "nu X. (true && [] X)",
        ] {
            let once = printed(s);
            assert_eq!(printed(&once), once, "{s}");
        }
    }

    /// mununu#1465 (round 6) — what varies is the shape of the body; the cases are the shapes
    /// the translator writes for an `assert`.
    #[test]
    fn x1465_the_body_with_every_block_false_is_the_strongest_body() {
        for (body, want) in [
            // A boolean: `st != 3`.
            ("(st != 3)", "false"),
            // `a |-> c`, `a |=> c`.
            ("((!(a)) || c)", "false"),
            ("((!(a)) || [] c)", "(false || [] false)"),
            // `a ##1 b |=> c`.
            (
                "((!(a)) || [] ((!(b)) || [] c))",
                "(false || [] (false || [] false))",
            ),
            // `a |-> s_eventually c`.
            (
                "((!(a)) || (mu Y. (c || [] Y)))",
                "(false || (mu Y. ((false || [] Y))))",
            ),
            // Two members.
            ("((x == 1) && [] (y == 2))", "(false && [] false)"),
        ] {
            assert_eq!(
                printed(&with_every_block_false(body).expect("a body")),
                printed(want),
                "{body}"
            );
        }
        // Under the disable: `disable iff (tog) go |=> st != 3` asks "the disable is true at
        // the first cycle or at the second, of every attempt".
        let asked = with_every_block_false("((!(go)) || [] (st != 3))")
            .and_then(|b| guard_with_disable(&b, "tog", false))
            .expect("guarded");
        assert_eq!(
            printed(&asked),
            printed("((tog || false) || [] (tog || false))")
        );
        assert!(with_every_block_false("(!([] (a)))").is_err());
    }

    #[test]
    fn blocks_are_guarded_by_polarity() {
        // Compared after a parse + print, so only the structure matters.
        let r = |s: &str, ex: bool| printed(&relativize(s, "ok", ex).expect("relativizes"));
        let same = |a: &str| printed(a);
        assert_eq!(
            r("nu X. ((x == 3) && [] X)", false),
            same("nu X. (((!(ok)) || (x == 3)) && [] X)")
        );
        // `a |=> c`: both the antecedent block (folded to `!(ok && a)`) and the consequent block.
        assert_eq!(
            r("nu X. (((!(a)) || [] c) && [] X)", false),
            same("nu X. (((!((ok && a))) || [] ((!(ok)) || c)) && [] X)")
        );
        // A cover: existential.
        assert_eq!(
            r("mu X. ((st == 2) || <> X)", true),
            same("mu X. ((ok && (st == 2)) || <> X)")
        );
        // Liveness: AF under AG — universal throughout.
        assert_eq!(
            r("nu X. ((mu Y. ((cnt == 0) || [] Y)) && [] X)", false),
            same("nu X. ((mu Y. (((!(ok)) || (cnt == 0)) || [] Y)) && [] X)")
        );
    }

    /// 2026-10-30 — the root's polarity decides how an `assert` row is guarded: an EF root is
    /// existential (guarded like a cover), every safety / AG EF / AG AF root is universal.
    #[test]
    fn an_ef_root_is_existential_and_a_universal_root_is_not() {
        assert!(root_is_existential("mu X. ((q == 3) || <> X)"));
        assert!(root_is_existential("nu X. ((q != 3) && <> X)"));
        assert!(!root_is_existential("nu X. ((q != 3) && [] X)"));
        assert!(!root_is_existential(
            "nu Y. ((mu X. ((st == 0) || <> X)) && [] Y)"
        ));
        assert!(!root_is_existential("nu X. ((mu Y. (p || [] Y)) && [] X)"));
        assert!(!root_is_existential("(!(a)) || b"));
        assert!(!root_is_existential("not a formula ("));
    }

    /// mununu#1498 — the class: the guard of a block. What varies is the block's quantifier
    /// against the one it stands under; the cases are the alternations [`rel`] walks through.
    /// A block of the root's own quantifier is guarded by the signal (a run prefix is the
    /// documented evidence), everything from the first change of quantifier in by the states
    /// from which some run keeps the assumptions for ever.
    #[test]
    fn x1498_every_shape_is_guarded_by_what_its_answer_rests_on() {
        let kept = kept_for_ever(Some("ok"));
        let broken = broken_on_every_run(Some("ok"));
        for (shape, existential, want) in [
            // One quantifier: the signal, whatever the fixpoints.
            (
                "nu X. (p && [] X)",
                false,
                "nu X. (((!(ok)) || p) && [] X)".to_string(),
            ),
            (
                "mu X. (p || <> X)",
                true,
                "mu X. ((ok && p) || <> X)".to_string(),
            ),
            (
                "nu X. (p && <> X)",
                true,
                "nu X. ((ok && p) && <> X)".to_string(),
            ),
            (
                "nu X. ((mu Y. (p || [] Y)) && [] X)",
                false,
                "nu X. ((mu Y. (((!(ok)) || p) || [] Y)) && [] X)".to_string(),
            ),
            // `AG EF p`, `AG EG p`, `EF AG p`.
            (
                "nu Y. ((mu X. (p || <> X)) && [] Y)",
                false,
                format!("nu Y. (({broken} || (mu X. (({kept} && p) || <> X))) && [] Y)"),
            ),
            (
                "nu Y. ((nu X. (p && <> X)) && [] Y)",
                false,
                format!("nu Y. (({broken} || (nu X. (({kept} && p) && <> X))) && [] Y)"),
            ),
            (
                "mu X. ((nu Y. (p && [] Y)) || <> X)",
                true,
                format!("mu X. (({kept} && (nu Y. (({broken} || p) && [] Y))) || <> X)"),
            ),
            // `AG (a -> EF p)`: the antecedent is of the outer quantifier. The guards of what
            // is inside hold where the signal does, so the two agree.
            (
                "nu Y. (((!(a)) || (mu X. (p || <> X))) && [] Y)",
                false,
                format!(
                    "nu Y. (((!(ok && a)) || ({broken} || (mu X. (({kept} && p) || <> X)))) && [] Y)"
                ),
            ),
        ] {
            let got = relativize(shape, "ok", existential).expect("relativizes");
            assert_eq!(printed(&got), printed(&want), "{shape}");
            // Guarded a second time or printed and read back, it is the same formula: the
            // variable of the guard is bound in each occurrence of its own.
            assert_eq!(printed(&printed(&got)), printed(&got), "{shape}");
        }
        // With no signal (the constraints of the model): nothing at the root's quantifier.
        assert_eq!(
            printed(
                &relativize_to_unending_runs("nu Y. ((mu X. (p || <> X)) && [] Y)", false)
                    .expect("relativizes")
            ),
            printed(&format!(
                "nu Y. (({} || (mu X. (({} && p) || <> X))) && [] Y)",
                broken_on_every_run(None),
                kept_for_ever(None)
            ))
        );
        // A question about whole runs is guarded by them at every block.
        assert_eq!(
            printed(&relativize_to_complete_runs("nu X. ((!(a)) && [] X)", "ok", false).unwrap()),
            printed(&format!("nu X. (({broken} || (!(a))) && [] X)"))
        );
        // A kept `disable iff` is not an assumption: its guard is the condition everywhere.
        assert!(
            !guard_with_disable("(mu X. (p || [] X))", "d", false)
                .expect("guards")
                .contains(KEPT)
        );
        // The body of a kept `disable iff` has one quantifier: no property translates to both.
        assert!(guard_with_disable("(mu X. (p || <> X))", "d", false).is_err());
    }

    #[test]
    fn unguardable_shapes_are_refused() {
        assert!(relativize("nu X. ((!([] a)) && [] X)", "ok", false).is_err());
        assert!(relativize("nu X. (([] a || <> b) && [] X)", "ok", false).is_err());
    }
}

#[cfg(test)]
mod liveness_seam {
    /// The seam with the liveness-to-safety rescue: a shape it reduces before relativization it
    /// still reduces after (`AG AF b`, and `AG (a → AF b)` with the antecedent folded to
    /// `!(ok && a)`).
    #[test]
    fn relativized_liveness_shapes_stay_reducible() {
        for s in [
            "nu X. ((mu Y. ((cnt == 0) || [] Y)) && [] X)",
            "nu X. (((!(req)) || (mu Y. (gnt || [] Y))) && [] X)",
        ] {
            let orig = crate::mu_calculus::parser::parse(s).unwrap();
            let r = super::relativize(s, "ok", false).unwrap();
            let rel = crate::mu_calculus::parser::parse(&r).unwrap();
            assert!(crate::adapter::liveness_rescue::reduce_response_shape(&orig).is_some());
            assert!(
                crate::adapter::liveness_rescue::reduce_response_shape(&rel).is_some(),
                "{s} -> {r}"
            );
        }
    }
}

//! mununu#1413 — the names a request's atom may bind to, and the two things said about an atom
//! before any engine runs: that a name in it is no signal of the design (an input error, with
//! the candidates), and that a constant in it cannot be a value of the signal it is compared
//! with (a note; the verdict is unchanged).
//!
//! One place, read by every property verb that takes an atom from the request: the
//! recoverability verbs through [`crate::adapter::recoverability::verify_recoverability_explained`]
//! (`--target`, `--predicate`), the liveness verbs through
//! [`crate::adapter::liveness_rescue::unbuilt_monitor_message`] (`--request`, `--grant`,
//! `--response`, `--fairness`).
//!
//! A name is bindable when the model carries it as a symbol: a `state`, an `input`, a named
//! operator (yosys keeps a wire's name as an alias line) or an `output`. That is the union of
//! what the exact engine, the predicate-cube ladder and the liveness monitors resolve, so a name
//! refused here is one no engine could have bound.

use crate::adapter::btor2::ast::{Btor2File, Nid, Node};
use crate::adapter::btor2::predicate_expr::{CmpOp, PredicateExpr};
use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
use std::collections::BTreeMap;

/// The `kind` of the note for a comparison whose constant is not a value of the signal.
pub const CONSTANT_OUT_OF_RANGE: &str = "constant-out-of-range";

/// What a symbol of the model is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    /// A `state` line: a register (or a memory).
    Register,
    /// An `input` line.
    Input,
    /// A named operator line: an internal net.
    Net,
    /// An `output` line.
    Output,
}

/// One name an atom may bind to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    /// What the model carries it as.
    pub kind: SignalKind,
    /// Its width in bits; `None` for a memory.
    pub width: Option<u32>,
}

/// The width of the bit-vector `nid` produces, `None` for a memory or a line with no value.
fn width_at(file: &Btor2File, nid: Nid) -> Option<u32> {
    let sort = match &file.lookup(nid.abs())?.node {
        Node::Input { sort, .. }
        | Node::State { sort, .. }
        | Node::Const { sort, .. }
        | Node::Op { sort, .. } => *sort,
        _ => return None,
    };
    crate::adapter::btor2::parser::bv_width(file, sort)
}

/// Every name of `file` an atom may bind to. When a name is carried twice (a register and the
/// output that shows it), the first line wins: the two have one width.
pub fn bindable_signals(file: &Btor2File) -> BTreeMap<String, Signal> {
    let mut names = BTreeMap::new();
    for line in &file.lines {
        let (symbol, kind, width) = match &line.node {
            Node::State {
                symbol: Some(s), ..
            } => (s, SignalKind::Register, width_at(file, line.nid)),
            Node::Input {
                symbol: Some(s), ..
            } => (s, SignalKind::Input, width_at(file, line.nid)),
            Node::Op {
                symbol: Some(s), ..
            } => (s, SignalKind::Net, width_at(file, line.nid)),
            Node::Output {
                symbol: Some(s),
                signal,
            } => (s, SignalKind::Output, width_at(file, signal.nid())),
            _ => continue,
        };
        names
            .entry(symbol.clone())
            .or_insert(Signal { kind, width });
    }
    names
}

/// Whether `name` may be one the engines give a line that carries none (`st_n12`, `in0_n7`,
/// `input_7`, `nid_3`, `mununu_state_9`): such a name ends in the number of the line it
/// stands for. It is no symbol of the file, and the engine that gave it binds it, so it is
/// never refused here. A design whose lines are all named has no such name.
fn may_be_engine_given(file: &Btor2File, name: &str) -> bool {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if stem.is_empty() || stem.len() == name.len() {
        return false;
    }
    let Ok(nid) = name[stem.len()..].parse::<Nid>() else {
        return false;
    };
    file.lookup(nid).is_some_and(|line| {
        matches!(
            &line.node,
            Node::State { symbol: None, .. }
                | Node::Input { symbol: None, .. }
                | Node::Op { symbol: None, .. }
                | Node::Output { symbol: None, .. }
                | Node::Const { .. }
        )
    })
}

/// The first name of `expr` that is no signal of the model, if any.
fn first_unbound(
    file: &Btor2File,
    expr: &PredicateExpr,
    names: &BTreeMap<String, Signal>,
) -> Option<String> {
    expr.registers()
        .into_iter()
        .chain(expr.arrays())
        .find(|n| !names.contains_key(n) && !may_be_engine_given(file, n))
}

/// The error for an atom that names no signal: which part of the request, the atom as written,
/// the name, the nearest name when one is near, and what it could have been (every name when
/// they are few, the nearest when many). `candidates` is what this part of the request binds.
fn unbound_error<'a>(
    what: &str,
    text: &str,
    missing: &str,
    kinds: &str,
    candidates: impl Iterator<Item = &'a str> + Clone,
) -> String {
    let nearest = crate::adapter::nearest_names(missing, candidates.clone(), 1);
    let suggestion = match nearest.first() {
        Some(n) if looks_like(missing, n) => format!(" Did you mean `{n}`?"),
        _ => String::new(),
    };
    format!(
        "{what} `{text}` names `{missing}`, and the design has no {kinds} of that name.\
         {suggestion} Names it has: {}. Correct the name; nothing was run.",
        crate::adapter::candidate_list(missing, candidates)
    )
}

/// What a recoverability target or predicate binds.
const ANY_NAMED: &str = "register, input, output or named net";
/// What a liveness atom binds.
const CELL_OR_PORT: &str = "register, input or output";

/// Why the liveness monitor cannot bind `name`, for an atom it refused: no such signal (with
/// the registers, inputs and outputs it could have been), an internal net, or a memory. The
/// monitor compares a register, an input or an output; a net that only renames a register is
/// bound as that register and never reaches this.
pub fn monitor_name_error(file: &Btor2File, what: &str, text: &str, name: &str) -> String {
    let names = bindable_signals(file);
    let cells_and_ports = names
        .iter()
        .filter(|(_, s)| s.kind != SignalKind::Net && s.width.is_some())
        .map(|(n, _)| n.as_str());
    match names.get(name) {
        None => unbound_error(what, text, name, CELL_OR_PORT, cells_and_ports),
        Some(Signal {
            kind: SignalKind::Net,
            ..
        }) => format!(
            "{what} `{text}` names `{name}`, an internal net of the design, and this verb \
             compares a register, an input or an output. A mununu limitation: name one of \
             those instead ({}). Nothing was run.",
            crate::adapter::candidate_list(name, cells_and_ports)
        ),
        Some(Signal { width: None, .. }) => format!(
            "{what} `{text}` names `{name}`, a memory of the design, and an atom compares a \
             bit-vector with a constant. A mununu limitation: name a register, an input or \
             an output instead ({}). Nothing was run.",
            crate::adapter::candidate_list(name, cells_and_ports)
        ),
        Some(_) => format!(
            "{what} `{text}`: the liveness monitor could not be built on `{name}`, which is \
             a signal of the design. A mununu defect: please report it with the model. \
             Nothing was run."
        ),
    }
}

/// Whether `candidate` is close enough to `wanted` to be offered as the intended name: one is a
/// prefix of the other, or a few edits apart (two at least, so a transposition counts; a third
/// of the longer name at most; and never as many as the shorter name has characters).
fn looks_like(wanted: &str, candidate: &str) -> bool {
    let (w, c) = (wanted.to_lowercase(), candidate.to_lowercase());
    if w.starts_with(&c) || c.starts_with(&w) {
        return true;
    }
    let (wl, cl) = (w.chars().count(), c.chars().count());
    let distance = crate::adapter::edit_distance(&w, &c);
    distance <= (wl.max(cl) / 3).max(2) && distance < wl.min(cl)
}

/// Refuse a request whose atom names no signal of the model. `atoms` is each atom with the
/// part of the request it came from (`"target"`, `"predicate"`, `"request atom"`, …) and its
/// text as the user wrote it.
///
pub fn check_atoms_bind(
    file: &Btor2File,
    atoms: &[(&str, &str, &PredicateExpr)],
) -> Result<(), String> {
    let names = bindable_signals(file);
    for (what, text, expr) in atoms {
        if let Some(missing) = first_unbound(file, expr, &names) {
            return Err(unbound_error(
                what,
                text,
                &missing,
                ANY_NAMED,
                names.keys().map(String::as_str),
            ));
        }
    }
    Ok(())
}

/// [`check_atoms_bind`] on BTOR2 text. A model that does not parse is not this check's error:
/// the engine that reads it next says what is wrong with it.
pub fn check_atoms_bind_in(
    btor2: &str,
    atoms: &[(&str, &str, &PredicateExpr)],
) -> Result<(), String> {
    match crate::adapter::btor2::parser::parse(btor2) {
        Ok(file) => check_atoms_bind(&file, atoms),
        Err(_) => Ok(()),
    }
}

/// Every `signal OP constant` leaf of `expr`.
fn constant_comparisons(expr: &PredicateExpr, out: &mut Vec<(String, CmpOp, u128)>) {
    match expr {
        PredicateExpr::Cmp {
            register,
            op,
            value,
        } => out.push((register.clone(), *op, u128::from(*value))),
        PredicateExpr::And(a, b) | PredicateExpr::Or(a, b) => {
            constant_comparisons(a, out);
            constant_comparisons(b, out);
        }
        PredicateExpr::Not(a) => constant_comparisons(a, out),
        // A comparison of two signals has no constant to be out of range; an addend wraps at
        // the signal's width as the design's `+` does; a memory read compares a word.
        PredicateExpr::CmpReg { .. }
        | PredicateExpr::CmpRegAddend { .. }
        | PredicateExpr::Select { .. } => {}
    }
}

/// One note per comparison `signal OP constant` whose constant does not fit the signal's
/// width. The comparison is then a constant, so the verdict says nothing about the design
/// through it: a `violated` "always able to reach `st == 7`" on a 2-bit `st` is true of every
/// design. The verdict is not changed; the note lets a reader, or a program reading `kind`,
/// tell a mistyped value from a defect of the design.
///
/// A value that fits the width and is no member of the signal's enumeration is not seen here:
/// the model carries widths, not enumerations.
pub fn comparison_range_notes(
    file: &Btor2File,
    what: &str,
    text: &str,
    comparisons: &[(String, CmpOp, u128)],
) -> Vec<VerificationNote> {
    let names = bindable_signals(file);
    comparisons
        .iter()
        .filter_map(|(signal, op, value)| {
            let width = names.get(signal)?.width?;
            // One rule with the monitors' (mununu#1012): the signal is below the constant.
            let truth =
                crate::adapter::btor2::bad_monitor::out_of_range_cmp(Some(width), *op, *value)?;
            let max = (1u128 << width) - 1;
            let reading = if truth { "always true" } else { "never true" };
            Some(VerificationNote {
                kind: CONSTANT_OUT_OF_RANGE.to_string(),
                level: NoteLevel::ScopeCaveat,
                summary: format!(
                    "The {what} `{text}` compares `{signal}` ({width} bit(s), values 0 to \
                     {max}) with {value}: the comparison `{signal} {} {value}` is {reading}.",
                    op.symbol()
                ),
                detail: format!(
                    "No value of `{signal}` is {value}, so this part of the {what} is a \
                     constant and the verdict does not depend on the design through it. If \
                     {value} is a mistyped value, correct it; the values `{signal}` can take \
                     are 0 to {max}. The verdict is reported as computed."
                ),
                items: vec![
                    format!("signal={signal}"),
                    format!("width={width}"),
                    format!("constant={value}"),
                    format!("comparison={reading}"),
                ],
                property: None,
            })
        })
        .collect()
}

/// [`comparison_range_notes`] for every `signal OP constant` leaf of `expr`.
pub fn constant_range_notes(
    file: &Btor2File,
    what: &str,
    text: &str,
    expr: &PredicateExpr,
) -> Vec<VerificationNote> {
    let mut comparisons = Vec::new();
    constant_comparisons(expr, &mut comparisons);
    comparison_range_notes(file, what, text, &comparisons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::predicate_expr::parse_predicate_expr;

    /// A 2-bit register `st`, an input `req`, a named net `st_d` and an output `idle`.
    const MODEL: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 input 1 req
4 state 2 st
5 zero 2
6 init 2 4 5
7 one 2
8 eq 1 4 5
9 ite 2 3 7 4
10 ite 2 8 9 5 st_d
11 next 2 4 10
12 output 8 idle
";

    fn file() -> Btor2File {
        crate::adapter::btor2::parser::parse(MODEL).expect("the fixture parses")
    }

    fn check(text: &str) -> Result<(), String> {
        let expr = parse_predicate_expr(text).expect("the atom parses");
        check_atoms_bind(&file(), &[("target", text, &expr)])
    }

    /// mununu#1413 — every kind of name the model carries binds: a register, an input, a
    /// named net and an output. The output is the case the issue's candidate list left out.
    #[test]
    fn x1413_every_kind_of_name_the_model_carries_binds() {
        let names = bindable_signals(&file());
        let kinds: Vec<(&str, SignalKind, Option<u32>)> = names
            .iter()
            .map(|(n, s)| (n.as_str(), s.kind, s.width))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("idle", SignalKind::Output, Some(1)),
                ("req", SignalKind::Input, Some(1)),
                ("st", SignalKind::Register, Some(2)),
                ("st_d", SignalKind::Net, Some(2)),
            ]
        );
        for atom in [
            "st == 0",
            "req == 1",
            "st_d == 1",
            "idle == 1",
            "st == st_d",
        ] {
            assert_eq!(check(atom), Ok(()), "`{atom}` names signals of the model");
        }
    }

    /// mununu#1413 — a name the design does not have is refused with the atom, the name, the
    /// nearest name and every candidate, the output among them, in the user's words: no
    /// module path, and no claim that nothing can be changed.
    #[test]
    fn x1413_a_name_the_design_lacks_is_refused_with_the_candidates() {
        let error = check("idel == 1").expect_err("`idel` is no signal");
        assert_eq!(
            error,
            "target `idel == 1` names `idel`, and the design has no register, input, output \
             or named net of that name. Did you mean `idle`? Names it has: idle, req, st, \
             st_d. Correct the name; nothing was run."
        );
        for banned in [
            "adapter/",
            "::",
            "mununu limitation",
            "nothing in the design",
        ] {
            assert!(!error.contains(banned), "`{banned}` in: {error}");
        }
        // The second operand of a comparison of two signals is checked as the first is.
        let error = check("st == sst_d").expect_err("`sst_d` is no signal");
        assert!(error.contains("names `sst_d`") && error.contains("Did you mean `st_d`?"));
        // An enumeration's constant is a name the model does not carry: it carries values.
        let error = check("st == IDLE").expect_err("`IDLE` is no signal");
        assert!(error.contains("names `IDLE`"), "{error}");
        // A name with nothing near it gets the candidates and no guess.
        let error = check("zzzzzz == 1").expect_err("no signal");
        assert!(!error.contains("Did you mean"), "{error}");
    }

    /// A name an engine gives an unnamed line ends in that line's number; it is no symbol of
    /// the file and is never refused here. The same shape on a named line, or on no line, is.
    #[test]
    fn x1413_a_name_an_engine_gives_an_unnamed_line_is_left_to_the_engine() {
        // `st` (line 4) loses its name; line 3 (`req`) keeps its own.
        let model = MODEL.replace("4 state 2 st\n", "4 state 2\n");
        let file = crate::adapter::btor2::parser::parse(&model).expect("parses");
        let check = |text: &str| {
            let expr = parse_predicate_expr(text).expect("parses");
            check_atoms_bind(&file, &[("target", text, &expr)])
        };
        for name in ["st_n4", "st0_n4", "nid_4", "nid4", "mununu_state_4"] {
            assert_eq!(check(&format!("{name} == 0")), Ok(()), "{name}");
        }
        for name in ["in_n3", "input_3", "st_n99", "st_n", "sta"] {
            assert!(check(&format!("{name} == 0")).is_err(), "{name}");
        }
    }

    /// A model with no names binds only the names the engines give its lines, and says it has
    /// none; one that does not parse is another check's error.
    #[test]
    fn x1413_a_model_with_no_names_or_that_does_not_parse() {
        let unnamed = "1 sort bitvec 1\n2 state 1\n3 next 1 2 2\n";
        let check = |model: &str, text: &str| {
            let expr = parse_predicate_expr(text).expect("parses");
            check_atoms_bind_in(model, &[("target", text, &expr)])
        };
        assert_eq!(check(unnamed, "st_n2 == 0"), Ok(()));
        let error = check(unnamed, "x == 0").expect_err("no such name");
        assert!(error.contains("Names it has: (none declared)"), "{error}");
        assert_eq!(check("not btor2", "x == 0"), Ok(()));
    }

    /// mununu#1413 — a constant the signal's width cannot hold: one note per comparison, with
    /// what the comparison then always is. A constant that fits has none.
    #[test]
    fn x1413_a_constant_past_the_signals_width_is_noted_and_one_that_fits_is_not() {
        let notes = |text: &str| {
            let expr = parse_predicate_expr(text).expect("parses");
            constant_range_notes(&file(), "target", text, &expr)
        };
        let n = notes("st == 7");
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].kind, CONSTANT_OUT_OF_RANGE);
        assert_eq!(
            n[0].summary,
            "The target `st == 7` compares `st` (2 bit(s), values 0 to 3) with 7: the \
             comparison `st == 7` is never true."
        );
        assert_eq!(
            n[0].items,
            vec![
                "signal=st",
                "width=2",
                "constant=7",
                "comparison=never true"
            ]
        );
        for (text, reading) in [
            ("st != 4", "always true"),
            ("st < 4", "always true"),
            ("st <= 9", "always true"),
            ("st > 4", "never true"),
            ("st >= 4", "never true"),
            ("idle == 2", "never true"),
        ] {
            let n = notes(text);
            assert_eq!(n.len(), 1, "{text}");
            assert!(
                n[0].summary.ends_with(&format!("is {reading}.")),
                "{text}: {}",
                n[0].summary
            );
        }
        for text in ["st == 3", "st == 0", "idle == 1", "st == st_d", "st >= 3"] {
            assert!(notes(text).is_empty(), "`{text}` fits");
        }
        assert_eq!(notes("st == 7 && idle == 2").len(), 2);
    }
    /// mununu#1413 — the class, over the entries the property verbs call (`btor2` and `sv`
    /// alike: the `sv` verbs lift and then call these): every one refuses a name the design
    /// lacks before an engine runs, naming the part of the request, the name, the nearest name
    /// and the candidates. A new entry gets a row here.
    #[test]
    fn x1413_every_property_entry_refuses_a_name_the_design_lacks() {
        use crate::adapter::btor2::kmts_lift::PredicateSpec;
        use crate::adapter::btor2::symbolic_bitblast::ExactSymbolicOptions;
        use crate::adapter::liveness_rescue as live;
        use crate::adapter::recoverability as rec;

        let predicate = |register: &str| {
            vec![PredicateSpec {
                name: "p".to_string(),
                register: register.to_string(),
                value: 1,
            }]
        };
        let exact = ExactSymbolicOptions::default();
        // (entry, the request, its result as an error or nothing).
        type Row = (&'static str, Box<dyn Fn(&str, &str) -> Option<String>>);
        let recoverability: Vec<Row> = vec![
            (
                "verify_recoverability",
                Box::new(|t, _| rec::verify_recoverability(MODEL, t).err()),
            ),
            (
                "verify_recoverability_with_predicates",
                Box::new(move |t, p| {
                    rec::verify_recoverability_with_predicates(MODEL, t, &predicate(p)).err()
                }),
            ),
            (
                "verify_recoverability_attributed",
                Box::new(move |t, p| {
                    rec::verify_recoverability_attributed(MODEL, t, &predicate(p), &exact).err()
                }),
            ),
            (
                "verify_recoverability_explained",
                Box::new(move |t, p| {
                    rec::verify_recoverability_explained(MODEL, t, &predicate(p), &exact).err()
                }),
            ),
            (
                "verify_recoverability_refined",
                Box::new(move |t, p| {
                    rec::verify_recoverability_refined(MODEL, t, &predicate(p), &[], false).err()
                }),
            ),
            (
                "verify_recoverability_refined_explained",
                Box::new(move |t, p| {
                    rec::verify_recoverability_refined_explained(
                        MODEL,
                        t,
                        &predicate(p),
                        &[],
                        false,
                    )
                    .err()
                }),
            ),
        ];
        for (entry, run) in &recoverability {
            // The control: names of the design, an output as the target.
            assert_eq!(run("idle == 1", "st"), None, "{entry}: control");
            let error = run("idel == 1", "st").unwrap_or_else(|| panic!("{entry}: target"));
            assert!(
                error.starts_with("recoverability target `idel == 1` names `idel`")
                    && error.contains("Did you mean `idle`?")
                    && error.contains("idle, req, st, st_d"),
                "{entry}: {error}"
            );
            if *entry == "verify_recoverability" {
                continue; // takes no predicate
            }
            let error = run("idle == 1", "stt").unwrap_or_else(|| panic!("{entry}: predicate"));
            assert!(
                error.starts_with("predicate `stt == 1` names `stt`")
                    && error.contains("idle, req, st, st_d"),
                "{entry}: {error}"
            );
        }

        // The liveness entries return `None` for a monitor that cannot be built; the verbs
        // then ask `unbuilt_monitor_message`, which names the atom the monitor refused.
        let atom = |text: &str| live::parse_response_atom(text).expect("the atom parses");
        let good = (atom("st == 1"), atom("st == 0"), vec![atom("req == 1")]);
        type Build = Box<dyn Fn(&live::Atom, &live::Atom, &[live::Atom]) -> bool>;
        let liveness: Vec<(&str, Build)> = vec![
            (
                "response_liveness_rescue_atoms",
                Box::new(|a, c, _| {
                    live::response_liveness_rescue_atoms(MODEL, a, c, false).is_some()
                }),
            ),
            (
                "response_liveness_rescue_under_fairness",
                Box::new(|a, c, f| {
                    live::response_liveness_rescue_under_fairness(MODEL, a, c, f, false).is_some()
                }),
            ),
            (
                "response_liveness_rescue_conjunction",
                Box::new(|a, c, _| {
                    live::response_liveness_rescue_conjunction(
                        MODEL,
                        &[(a.clone(), c.clone())],
                        false,
                    )
                    .is_some()
                }),
            ),
        ];
        for (entry, built) in &liveness {
            assert!(built(&good.0, &good.1, &good.2), "{entry}: control");
            let cases = [
                (
                    "request atom",
                    atom("stt == 1"),
                    good.1.clone(),
                    good.2.clone(),
                ),
                (
                    "grant atom",
                    good.0.clone(),
                    atom("stt == 1"),
                    good.2.clone(),
                ),
                (
                    "fairness atom",
                    good.0.clone(),
                    good.1.clone(),
                    vec![atom("stt == 1")],
                ),
            ];
            for (role, a, c, f) in &cases {
                if *role == "fairness atom" && *entry != "response_liveness_rescue_under_fairness" {
                    continue; // the entry takes no fairness
                }
                assert!(!built(a, c, f), "{entry}: {role} builds no monitor");
                let message =
                    live::unbuilt_monitor_message(MODEL, &live::request_grant_roles(a, c, f));
                assert!(
                    message.starts_with(&format!("{role} `stt == 1` names `stt`"))
                        && message.contains("no register, input or output of that name")
                        && message.contains("Did you mean `st`?")
                        && message.contains("idle, req, st.")
                        && !message.contains("st_d"),
                    "{entry}: {role}: {message}"
                );
            }
        }
        // The roles of a `--response` request, and the two refusals that are not a missing
        // name: an internal net, which the monitor does not compare, and no response at all.
        let pairs = vec![(atom("st == 1"), atom("sst == 0"))];
        let message = live::unbuilt_monitor_message(MODEL, &live::response_roles(&pairs));
        assert!(
            message.starts_with("response consequent `sst == 0` names `sst`"),
            "{message}"
        );
        let (net, grant) = (atom("st_d == 1"), atom("st == 0"));
        assert!(live::response_liveness_rescue_atoms(MODEL, &net, &grant, false).is_none());
        let message =
            live::unbuilt_monitor_message(MODEL, &live::request_grant_roles(&net, &grant, &[]));
        assert!(
            message.contains("`st_d`, an internal net of the design")
                && message.contains("A mununu limitation")
                && message.contains("idle, req, st"),
            "{message}"
        );
        assert!(live::unbuilt_monitor_message(MODEL, &[]).starts_with("no response was given"));
    }

    /// mununu#1413 — the range note reaches the report of each family: the recoverability
    /// request's notes (target and predicate) and the liveness request's (every role), and
    /// the verdict beside it is the one computed.
    #[test]
    fn x1413_the_range_note_reaches_both_families_and_the_verdict_stands() {
        use crate::adapter::btor2::kmts_lift::PredicateSpec;
        use crate::adapter::liveness_rescue as live;
        use crate::adapter::recoverability as rec;
        use crate::verdict::PropertyVerdict;

        assert_eq!(
            rec::verify_recoverability(MODEL, "st == 7"),
            Ok(PropertyVerdict::Violated)
        );
        let predicate = PredicateSpec {
            name: "p".to_string(),
            register: "req".to_string(),
            value: 2,
        };
        let notes = rec::request_notes(
            &rec::TiedModel::untied(MODEL),
            &[],
            "st == 7",
            std::slice::from_ref(&predicate),
        );
        let ranged: Vec<&VerificationNote> = notes
            .iter()
            .filter(|n| n.kind == CONSTANT_OUT_OF_RANGE)
            .collect();
        assert_eq!(ranged.len(), 2, "{notes:?}");
        assert!(
            ranged[0]
                .summary
                .starts_with("The recoverability target `st == 7`")
        );
        assert!(ranged[1].summary.starts_with("The predicate `req == 2`"));
        assert!(
            rec::request_notes(&rec::TiedModel::untied(MODEL), &[], "st == 3", &[])
                .iter()
                .all(|n| n.kind != CONSTANT_OUT_OF_RANGE)
        );

        let atom = |text: &str| live::parse_response_atom(text).expect("parses");
        let (request, grant, fair) = (atom("st == 7"), atom("st == 0"), vec![atom("req != 2")]);
        let roles = live::request_grant_roles(&request, &grant, &fair);
        let notes = live::atom_range_notes(MODEL, &roles);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].summary.starts_with("The request atom `st == 7`"));
        assert!(
            notes[1]
                .summary
                .ends_with("the comparison `req != 2` is always true.")
        );
        // The monitor reads the comparison as the constant it is (mununu#1012): no request,
        // so the response holds.
        let (verdict, _) = live::response_liveness_rescue_atoms(MODEL, &request, &grant, false)
            .expect("the monitor builds");
        assert_eq!(verdict, live::LivenessVerdict::Holds);
    }
}

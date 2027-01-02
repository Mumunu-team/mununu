//! mununu#1487 — the rows of a `sv verify-auto` run on a model with one free tick per clock:
//! each property is sampled on the clock it is written on, or it is withheld with the reason.
//!
//! [`crate::adapter::btor2::tick_model`] compiles ONE property into a net of the model. This
//! module decides which clock samples each row, mints the helper nets (`$past` chains, slices,
//! counts, expressions) once per clock, and hands every row to the compiler. What it cannot
//! sample exactly leaves the translated list with its reason; nothing stays with the reading of
//! a one-clock model.
//!
//! | row | here |
//! |---|---|
//! | an assertion or a cover on one clock of the design | compiled to a net |
//! | an event that two clocks of the design answer to | withheld |
//! | an annotation `AG p` / `EF p` over one state | kept as written: it reads every state |
//! | any other row with no clocking event | withheld: nothing says when it samples |
//! | a row that reads the level of a clock | withheld: the model has none |
//!
//! Assumptions never reach this module: on such a model none is applied
//! ([`super::verify_auto`] lists them as not applied before the rows are compiled).
//!
//! engine: none of its own — a BTOR2 rewrite before every engine.

#![deny(clippy::unwrap_used)] // docs/policies/failure-paths.md Rule 2: abstain, never panic

use std::collections::{BTreeMap, BTreeSet};

use crate::adapter::AdapterError;
use crate::adapter::btor2::minted_expr::{
    ExprIr, UnresolvedExpression, augment_with_expressions_explained,
};
use crate::adapter::btor2::shadow::augment_with_past_shadows;
use crate::adapter::btor2::tick_model::{
    self, TICK_HIT_PREFIX, TICK_OK_PREFIX, TickClock, TickRow,
};
use crate::adapter::owner::{mununu_defect, mununu_limitation};
use crate::adapter::slang::translate::{
    AttemptQuestions, ClockingEvent, EventEdge, FormulaLanguage, SvaKind, TranslatedAssertion,
    TranslationReport, WrittenFormula,
};
use crate::adapter::yosys::ClockDomain;
use crate::mu_calculus::{Node as MuNode, parser::parse, simplify::simplify};

/// The suffixes a helper net's name adds to the name of the signal it is made from.
const HELPER_MARKS: [&str; 3] = ["__past", "__bits", "__popcount"];

/// What [`sample_rows_on_their_clocks`] did besides rewriting the rows.
#[derive(Debug, Default)]
pub(crate) struct SampledRows {
    /// The model with the helper nets and the rows' nets.
    pub btor2: String,
    /// The rows that are not checked, with the reason.
    pub withheld: Vec<(String, String)>,
    /// The expressions no clock's group could mint, with the rows that read them: the pair is
    /// read before the rows are rewritten to their nets.
    pub unresolved: Vec<(String, UnresolvedExpression)>,
    /// Per checked row, the names of the design it read before it became a net of the model:
    /// what its counterexample shows and slices.
    pub reads: BTreeMap<String, Vec<String>>,
}

/// The tick of a clock domain of a per-clock lift.
pub(crate) fn tick_of(d: &ClockDomain) -> TickClock {
    TickClock {
        input: d.net.clone(),
        rising: d.posedge,
    }
}

/// Rewrite every row of `extraction` to what it means on the ticked model `btor2`. The lists of
/// helper nets the rows needed are emptied: they are in the returned model.
///
/// `annotated` tells whether a row is an annotation (it has no clocking event to begin with)
/// and not an assertion whose event was not read.
pub(crate) fn sample_rows_on_their_clocks(
    btor2: &str,
    extraction: &mut TranslationReport,
    domains: &[ClockDomain],
    reset_pinned: bool,
    annotated: &dyn Fn(&str) -> bool,
) -> Result<SampledRows, AdapterError> {
    let helpers = Helpers {
        shadows: std::mem::take(&mut extraction.required_shadows)
            .into_iter()
            .map(|s| (s.base, s.depth))
            .collect(),
        slices: std::mem::take(&mut extraction.required_slices)
            .into_iter()
            .map(|s| (s.base, s.msb, s.lsb))
            .collect(),
        popcounts: std::mem::take(&mut extraction.required_popcounts),
        expressions: std::mem::take(&mut extraction.required_expressions)
            .into_iter()
            .map(|m| (m.name, m.expr))
            .collect(),
    };
    let mut out = SampledRows {
        btor2: btor2.to_string(),
        ..Default::default()
    };
    // The names whose value in the model is, or is made from, the tick of a clock.
    let mut of_a_clock: BTreeSet<String> = BTreeSet::new();
    for d in domains {
        of_a_clock.insert(d.net.clone());
        let readers = tick_model::readers_of_clock(btor2, &d.net).map_err(model_error)?;
        of_a_clock.extend(readers.nets);
    }

    // Which clock samples each row, or why none does.
    let rows = std::mem::take(&mut extraction.translated);
    let mut groups: Vec<(Option<TickClock>, Vec<Planned>)> =
        domains.iter().map(|d| (Some(tick_of(d)), vec![])).collect();
    groups.push((None, vec![]));
    for (index, row) in rows.into_iter().enumerate() {
        match plan_row(
            index,
            &row,
            extraction,
            domains,
            &helpers,
            &of_a_clock,
            annotated,
        ) {
            Ok((clock, planned)) => {
                if let Some((_, g)) = groups.iter_mut().find(|(c, _)| *c == clock) {
                    g.push(Planned { row, ..planned });
                }
            }
            Err(why) => out.withheld.push((row.name, why)),
        }
    }

    let mut kept: Vec<(usize, TranslatedAssertion)> = Vec::new();
    // The nets of the questions are numbered after those of the rows.
    let mut next_index = groups.iter().map(|(_, g)| g.len()).sum::<usize>() + out.withheld.len();
    for (clock, group) in groups {
        if group.is_empty() {
            continue;
        }
        let before = out.btor2.clone();
        let read: BTreeSet<String> = group.iter().flat_map(|p| p.reads.clone()).collect();
        let (mut text, unresolved) = helpers.mint(&before, &read, clock.as_ref())?;
        for u in unresolved {
            for p in group.iter().filter(|p| p.reads.contains(&u.name)) {
                out.unresolved.push((p.row.name.clone(), u.clone()));
            }
        }
        let mut renamed: Vec<(String, String)> = Vec::new();
        for p in group {
            let mut row = p.row;
            if let Some(clock) = &clock {
                // The same property with what `questions` put in its place, as a net of its own:
                // the questions that say whether a `holds` checked anything.
                let asked = compile_questions(
                    &mut text,
                    &p.questions,
                    p.disable.as_deref(),
                    clock,
                    reset_pinned,
                    &mut next_index,
                );
                let asked = match asked {
                    Ok(asked) => asked,
                    Err(why) => {
                        out.withheld.push((row.name, why));
                        continue;
                    }
                };
                let compiled = tick_model::compile_row(
                    &text,
                    &TickRow {
                        index: p.index,
                        formula: &p.formula,
                        cover: row.kind == SvaKind::Cover,
                        disable: p.disable.as_deref(),
                    },
                    clock,
                    reset_pinned,
                );
                match compiled {
                    Ok((extended, formula)) => {
                        text = extended;
                        // The row still says what its author wrote, not the net it became.
                        let written = std::mem::replace(&mut row.formula, formula);
                        row.written.get_or_insert(WrittenFormula {
                            language: FormulaLanguage::MuCalculus,
                            text: written,
                        });
                    }
                    Err(why) => {
                        out.withheld.push((row.name, why));
                        continue;
                    }
                }
                row.antecedent_never = asked.antecedent_never.clone();
                extraction
                    .attempt_questions
                    .retain(|q| q.property != row.name);
                if let Some(never_completes) = asked.never_completes {
                    extraction.attempt_questions.push(AttemptQuestions {
                        property: row.name.clone(),
                        never_completes,
                        matched_never_completes: asked
                            .matched_never_completes
                            .zip(asked.antecedent_never),
                    });
                }
                extraction.without_disable.retain(|(n, _)| *n != row.name);
                extraction
                    .without_disable
                    .extend(asked.without_disable.map(|f| (row.name.clone(), f)));
                renamed.push((row.name.clone(), format!("${}", clock.input)));
            }
            row.recoverability_companion = None;
            let of_the_design = p.reads.into_iter().filter(|n| !n.starts_with("mununu_"));
            out.reads.insert(row.name.clone(), of_the_design.collect());
            kept.push((p.index, row));
        }
        // The helper names of this clock leave room for the same names of the next one.
        out.btor2 = match &clock {
            Some(c) => tick_model::suffix_appended(&before, &text, &format!("${}", c.input), |n| {
                n.starts_with(TICK_OK_PREFIX) || n.starts_with(TICK_HIT_PREFIX)
            })
            .map_err(model_error)?,
            None => text.clone(),
        };
        // The conditions are read on the model as they are written, so a name the group minted
        // for one is the name it has now.
        let (had, has) = (symbols_of(&before)?, symbols_of(&text)?);
        for (property, condition) in &mut extraction.property_disables {
            if let Some((_, suffix)) = renamed.iter().find(|(row, _)| row == property) {
                *condition =
                    with_suffix(condition, suffix, |n| has.contains(n) && !had.contains(n));
            }
        }
    }
    kept.sort_by_key(|(i, _)| *i);
    extraction.translated = kept.into_iter().map(|(_, r)| r).collect();
    Ok(out)
}

fn model_error(why: String) -> AdapterError {
    AdapterError {
        kind: crate::adapter::AdapterErrorKind::UnsupportedConstruct,
        location: None,
        message: format!("verify_auto: the model with one tick per clock: {why}"),
    }
}

/// The names the lines of `btor2` define.
fn symbols_of(btor2: &str) -> Result<BTreeSet<String>, AdapterError> {
    let file = crate::adapter::btor2::parser::parse(btor2)?;
    Ok(crate::adapter::btor2::parser::collect_symbols(&file)
        .into_values()
        .collect())
}

/// `formula` with `suffix` after each name `renamed` accepts.
fn with_suffix(formula: &str, suffix: &str, renamed: impl Fn(&str) -> bool) -> String {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '.';
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    while let Some(start) = rest.find(is_ident) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !is_ident(c)).unwrap_or(rest.len());
        out.push_str(&rest[..end]);
        if renamed(&rest[..end]) {
            out.push_str(suffix);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// What is asked of an assertion that holds, to say whether its `holds` checked anything
/// (mununu#1411, mununu#1465, mununu#1508): each is the property with a stronger body, without
/// its `disable iff`. In a [`Planned`] row: the formulas over the samples of its clock; out of
/// [`compile_questions`]: over the nets they became.
///
/// SOUNDNESS: on a model with a tick per clock these questions read the samples as the row does.
/// Left over the states, an antecedent that is true only between two samples would pass for a
/// match, and a vacuous `holds` would ship. Test:
/// `x1487_what_a_row_does_not_check_is_asked_at_its_samples`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Questions {
    /// The property with `false` for its consequent: no attempt matches the antecedent.
    antecedent_never: Option<String>,
    /// Every block `false`: no attempt ends un-aborted. Only of a row with a `disable iff`.
    never_completes: Option<String>,
    /// The antecedent as written and every block of the consequent `false`. The same.
    matched_never_completes: Option<String>,
    /// The property without its `disable iff`. The same.
    without_disable: Option<String>,
}

/// Each of `questions` as a net of `text`, sampled by `clock` under `disable`. An `Err` is the
/// reason the row is not checked: a row whose vacuity cannot be asked would ship unasked.
fn compile_questions(
    text: &mut String,
    questions: &Questions,
    disable: Option<&str>,
    clock: &TickClock,
    reset_pinned: bool,
    next_index: &mut usize,
) -> Result<Questions, String> {
    let mut one = |formula: &Option<String>, disable: Option<&str>| {
        let Some(formula) = formula else {
            return Ok(None);
        };
        let row = TickRow {
            index: *next_index,
            formula,
            cover: false,
            disable,
        };
        *next_index += 1;
        let (extended, net) = tick_model::compile_row(text, &row, clock, reset_pinned)?;
        *text = extended;
        Ok::<_, String>(Some(net))
    };
    Ok(Questions {
        antecedent_never: one(&questions.antecedent_never, disable)?,
        never_completes: one(&questions.never_completes, disable)?,
        matched_never_completes: one(&questions.matched_never_completes, disable)?,
        without_disable: one(&questions.without_disable, None)?,
    })
}

/// A row with what its compilation needs.
struct Planned {
    index: usize,
    row: TranslatedAssertion,
    /// The formula without its `disable iff`.
    formula: String,
    disable: Option<String>,
    questions: Questions,
    /// Every name the row reads, the operands of its helper nets included.
    reads: BTreeSet<String>,
}

#[allow(clippy::too_many_arguments)]
fn plan_row(
    index: usize,
    row: &TranslatedAssertion,
    extraction: &TranslationReport,
    domains: &[ClockDomain],
    helpers: &Helpers,
    of_a_clock: &BTreeSet<String>,
    annotated: &dyn Fn(&str) -> bool,
) -> Result<(Option<TickClock>, Planned), String> {
    let clock = clock_of(&row.name, &extraction.clocking_events, domains)?;
    let (formula, disable, mut questions) = match extraction
        .undisabled_forms
        .iter()
        .find(|u| u.assertion == row.name)
    {
        None => (
            row.formula.clone(),
            None,
            Questions {
                antecedent_never: row.antecedent_never.clone(),
                ..Default::default()
            },
        ),
        Some(u) => {
            let (formula, condition) = u.form.clone()?;
            let questions = Questions {
                antecedent_never: u.antecedent_never.clone(),
                matched_never_completes: u.matched_never_completes.clone(),
                ..Default::default()
            };
            (formula, live_condition(&condition)?, questions)
        }
    };
    if disable.is_none() || row.kind != SvaKind::Assert {
        questions.matched_never_completes = None;
    } else if clock.is_some() {
        let strongest = tick_model::body_text(&formula)
            .and_then(|body| super::assume_guarantee::with_every_block_false(&body))?;
        questions.never_completes = Some(format!("nu X. (({strongest}) && [] X)"));
        questions.without_disable = Some(formula.clone());
    }
    if clock.is_none() {
        if !annotated(&row.name) {
            return Err(mununu_limitation(
                "the design has several clocks and the property names none, so nothing says \
                 when it samples",
                Some("write its clocking event (`@(posedge clk)`)"),
            ));
        }
        if !tick_model::reads_one_state(&formula) || formula.contains("__past") {
            return Err(mununu_limitation(
                "on a design with several clocks an annotation is checked when it reads one \
                 state (`AG p` or `EF p`): \"the next step\" is a tick of no particular clock",
                Some("write it as an SVA property on the clock it means"),
            ));
        }
    }
    let mut reads = helpers.names_read_by(&formula);
    if let Some(d) = &disable {
        reads.extend(helpers.names_read_by(d));
    }
    if let Some(n) = reads.iter().find(|n| of_a_clock.contains(*n)) {
        return Err(mununu_limitation(
            &format!(
                "the property reads the level of a clock (`{n}`), and on a design with several \
                 clocks the model says when a clock ticks and not its level"
            ),
            None,
        ));
    }
    Ok((
        clock,
        Planned {
            index,
            row: row.clone(),
            formula,
            disable,
            questions,
            reads,
        },
    ))
}

/// The condition of a `disable iff` with its constants folded: `None` when it is never true.
fn live_condition(condition: &str) -> Result<Option<String>, String> {
    let f = parse(condition)
        .map_err(|e| mununu_defect(&format!("the disable `{condition}` does not parse: {e}")))?;
    let f = simplify(&f);
    Ok(match f.node(f.root()) {
        MuNode::False => None,
        MuNode::True => Some("true".to_string()),
        _ => Some(condition.to_string()),
    })
}

/// The one clock `row` samples on; `Ok(None)` when it has no clocking event.
///
/// The name of an event is the last component of its signal, so the ports `clk` of two
/// instances on two clocks are one name. SOUNDNESS: a name two clocks answer to is an `Err`;
/// choosing one would check the property on a clock it is not written on. Pinned by
/// `x1487_a_row_samples_on_the_one_clock_its_event_names`.
fn clock_of(
    row: &str,
    events: &[ClockingEvent],
    domains: &[ClockDomain],
) -> Result<Option<TickClock>, String> {
    let mut found: BTreeSet<TickClock> = BTreeSet::new();
    let mut written: Vec<&str> = Vec::new();
    for e in events.iter().filter(|e| e.assertion == row) {
        written.push(&e.written);
        let rising = match e.edge {
            EventEdge::Rising => true,
            EventEdge::Falling => false,
            // (`withhold_rows_off_the_model_edge` took these rows out before)
            EventEdge::Either | EventEdge::Level | EventEdge::NotOneSignal => {
                return Err(mununu_limitation(
                    &format!(
                        "the property is clocked on `{}`, which is not one edge",
                        e.written
                    ),
                    Some("clock it on one edge of one clock"),
                ));
            }
        };
        for d in domains {
            for n in d
                .names
                .iter()
                .filter(|n| Some(&n.name) == e.signal.as_ref())
            {
                let net_rising = if rising == n.rising {
                    d.posedge
                } else {
                    !d.posedge
                };
                if net_rising != d.posedge {
                    return Err(mununu_limitation(
                        &format!(
                            "the property is clocked on `{}`, the edge of `{}` no storage of \
                             the design is on",
                            e.written, d.net
                        ),
                        None,
                    ));
                }
                found.insert(tick_of(d));
            }
        }
    }
    let mut it = found.iter();
    match (it.next(), it.next()) {
        (Some(one), None) => Ok(Some(one.clone())),
        (None, _) if written.is_empty() => Ok(None),
        (None, _) => Err(mununu_limitation(
            &format!(
                "the property is clocked on `{}`, which is no clock of the design's storage",
                written.join("`, `")
            ),
            None,
        )),
        (Some(a), Some(b)) => Err(mununu_limitation(
            &format!(
                "the property is clocked on `{}`, and that name is a port of several instances \
                 on different clocks (`{}`, `{}`), so it does not say which one samples it",
                written.join("`, `"),
                a.input,
                b.input
            ),
            Some("write the property in the module that declares the clocks"),
        )),
    }
}

/// The helper nets the rows of a run read, as the translator lists them.
struct Helpers {
    shadows: Vec<(String, u32)>,
    slices: Vec<(String, u32, u32)>,
    popcounts: Vec<String>,
    expressions: Vec<(String, ExprIr)>,
}

/// `name` and the signal it is a helper of (`x__past2` → `x`), each helper mark cut in turn.
fn with_stems(name: &str, out: &mut BTreeSet<String>) {
    out.insert(name.to_string());
    for mark in HELPER_MARKS {
        if let Some((stem, _)) = name.rsplit_once(mark)
            && !out.contains(stem)
        {
            with_stems(stem, out);
        }
    }
}

impl Helpers {
    /// Every name `formula` reads: its identifiers, the operands of the expressions it reads
    /// through a minted name, and the signals its helper nets are made from.
    fn names_read_by(&self, formula: &str) -> BTreeSet<String> {
        let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '.';
        let mut out = BTreeSet::new();
        for word in formula
            .split(|c: char| !is_ident(c))
            .filter(|w| !w.is_empty())
        {
            with_stems(word, &mut out);
        }
        for (name, expr) in &self.expressions {
            if out.contains(name) {
                for (leaf, _) in expr.leaves() {
                    with_stems(&leaf, &mut out);
                }
            }
        }
        out
    }

    /// The helper nets the names of `read` need, appended to `text`; the `$past` chains step on
    /// the tick of `clock` (without one no row reads a chain, and none is made).
    fn mint(
        &self,
        text: &str,
        read: &BTreeSet<String>,
        clock: Option<&TickClock>,
    ) -> Result<(String, Vec<UnresolvedExpression>), AdapterError> {
        let mut out = text.to_string();
        if let Some(clock) = clock {
            let file = crate::adapter::btor2::parser::parse(text)?;
            let bases: Vec<(&str, u32)> = self
                .shadows
                .iter()
                .filter(|(b, _)| read.contains(b) && crate::adapter::btor2::can_shadow(&file, b))
                .map(|(b, d)| (b.as_str(), *d))
                .collect();
            let chains = augment_with_past_shadows(text, &bases)?;
            out = tick_model::gate_appended(text, &chains, clock).map_err(model_error)?;
        }
        let slices: Vec<(&str, u32, u32)> = self
            .slices
            .iter()
            .filter(|(b, _, _)| read.contains(b))
            .map(|(b, m, l)| (b.as_str(), *m, *l))
            .collect();
        let out = crate::adapter::btor2::augment_with_slices(&out, &slices)?;
        let counts: Vec<&str> = self
            .popcounts
            .iter()
            .filter(|b| read.contains(*b))
            .map(String::as_str)
            .collect();
        let out = crate::adapter::btor2::augment_with_popcounts(&out, &counts)?;
        let exprs: Vec<(&str, &ExprIr)> = self
            .expressions
            .iter()
            .filter(|(n, _)| read.contains(n))
            .map(|(n, e)| (n.as_str(), e))
            .collect();
        augment_with_expressions_explained(&out, &exprs)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::adapter::slang::translate::{MintedExpression, ShadowSignal, UndisabledForm};
    use crate::adapter::yosys::{ClockName, ClockRoot};

    /// Two clocks, a data input on each side, and a net that is the level of `clk_a`.
    const MODEL: &str = "1 sort bitvec 1\n2 input 1 clk_a\n3 input 1 clk_b\n4 input 1 a\n\
                         5 input 1 b\n6 input 1 rst_n\n7 zero 1\n8 or 1 2 7 level_a\n";

    fn domain(net: &str, posedge: bool, names: &[(&str, bool)]) -> ClockDomain {
        ClockDomain {
            net: net.into(),
            posedge,
            cells: 1,
            root: ClockRoot::InputTicked,
            through: Vec::new(),
            passes: Vec::new(),
            names: names
                .iter()
                .map(|(n, rising)| ClockName {
                    name: n.to_string(),
                    rising: *rising,
                    shared: false,
                })
                .collect(),
        }
    }

    fn two() -> Vec<ClockDomain> {
        vec![
            domain("clk_a", true, &[("clk_a", true), ("clk", true)]),
            domain(
                "clk_b",
                false,
                &[("clk_b", false), ("nclk_b", true), ("clk", true)],
            ),
        ]
    }

    fn event(row: &str, edge: EventEdge, signal: &str) -> ClockingEvent {
        ClockingEvent {
            assertion: row.into(),
            edge,
            signal: Some(signal.into()),
            written: format!("{edge:?} {signal}"),
        }
    }

    fn assertion(name: &str, kind: SvaKind, formula: &str) -> TranslatedAssertion {
        TranslatedAssertion {
            name: name.into(),
            label: None,
            kind,
            formula: formula.into(),
            recoverability_companion: None,
            antecedent_never: None,
            written: None,
        }
    }

    /// The one clock of a row, over every relation of its event to the domains' names.
    #[test]
    fn x1487_a_row_samples_on_the_one_clock_its_event_names() {
        use EventEdge::*;
        let d = two();
        let clock = |edge, signal: &str| clock_of("p", &[event("p", edge, signal)], &d);
        let a = TickClock {
            input: "clk_a".into(),
            rising: true,
        };
        let b = TickClock {
            input: "clk_b".into(),
            rising: false,
        };
        assert_eq!(clock(Rising, "clk_a"), Ok(Some(a.clone())));
        assert_eq!(clock(Falling, "clk_b"), Ok(Some(b.clone())));
        // an inverted copy: its rising edge is the falling edge the storage is on
        assert_eq!(clock(Rising, "nclk_b"), Ok(Some(b)));
        for (edge, signal, needle) in [
            (Falling, "clk_a", "no storage of the design is on"),
            (Rising, "clk_b", "no storage of the design is on"),
            (Falling, "nclk_b", "no storage of the design is on"),
            (Either, "clk_a", "not one edge"),
            (Level, "clk_a", "not one edge"),
            (NotOneSignal, "clk_a", "not one edge"),
            (Rising, "strobe", "no clock of the design's storage"),
        ] {
            let why = clock(edge, signal).expect_err(signal);
            assert!(why.contains(needle), "{edge:?} {signal}: {why}");
        }
        // Another row's event says nothing of this one; two events on one clock are one clock,
        // on two clocks they are none.
        assert_eq!(clock_of("p", &[event("q", Rising, "clk_a")], &d), Ok(None));
        let same = [event("p", Rising, "clk_a"), event("p", Rising, "clk_a")];
        assert_eq!(clock_of("p", &same, &d), Ok(Some(a)));
        let both = [event("p", Rising, "clk_a"), event("p", Falling, "clk_b")];
        assert!(
            clock_of("p", &both, &d)
                .unwrap_err()
                .contains("several instances")
        );
        // One name, two clocks: `clk` of two instances.
        let posedges = vec![
            domain("clk_a", true, &[("clk", true)]),
            domain("clk_b", true, &[("clk", true)]),
        ];
        assert!(
            clock_of("p", &[event("p", Rising, "clk")], &posedges)
                .unwrap_err()
                .contains("several instances")
        );
    }

    /// Each row of the module's table, through the whole rewrite: what is compiled, what stays
    /// as written, what is withheld and with which reason; the order of the rows is kept.
    #[test]
    fn x1487_every_kind_of_row_is_compiled_kept_or_withheld() {
        let ag = |p: &str| format!("nu X. (({p}) && [] X)");
        let rows = [
            (
                "on_a",
                SvaKind::Assert,
                ag("(!(a)) || [] b"),
                Some((EventEdge::Rising, "clk_a")),
            ),
            ("ann", SvaKind::Assert, ag("a || b"), None),
            (
                "on_b",
                SvaKind::Cover,
                "mu X. ((a && b) || <> X)".into(),
                Some((EventEdge::Falling, "clk_b")),
            ),
            ("ann_next", SvaKind::Assert, ag("[] a"), None),
            ("ann_past", SvaKind::Assert, ag("a__past"), None),
            ("silent", SvaKind::Assert, ag("a"), None),
            (
                "reads_clock",
                SvaKind::Assert,
                ag("level_a"),
                Some((EventEdge::Rising, "clk_b_up")),
            ),
            (
                "live",
                SvaKind::Assert,
                ag("mu Y. (a || [] Y)"),
                Some((EventEdge::Rising, "clk_a")),
            ),
        ];
        let mut d = two();
        d[1].names.push(ClockName {
            name: "clk_b_up".into(),
            rising: true,
            shared: false,
        });
        let mut ex = TranslationReport {
            translated: rows
                .iter()
                .map(|(n, k, f, _)| assertion(n, *k, f))
                .collect(),
            clocking_events: rows
                .iter()
                .filter_map(|(n, _, _, e)| e.map(|(edge, s)| event(n, edge, s)))
                .collect(),
            ..Default::default()
        };
        let out = sample_rows_on_their_clocks(MODEL, &mut ex, &d, false, &|n| n.starts_with("ann"))
            .unwrap();
        let kept: Vec<(&str, &str)> = ex
            .translated
            .iter()
            .map(|t| (t.name.as_str(), t.formula.as_str()))
            .collect();
        assert_eq!(
            kept.iter().map(|k| k.0).collect::<Vec<_>>(),
            ["on_a", "ann", "on_b"]
        );
        assert!(
            kept[0].1.contains(TICK_OK_PREFIX) && kept[2].1.contains(TICK_HIT_PREFIX),
            "{kept:?}"
        );
        assert_eq!(
            kept[1].1, rows[1].2,
            "an annotation over one state reads every state"
        );
        assert_eq!(ex.translated[0].written.as_ref().unwrap().text, rows[0].2);
        for (row, needle) in [
            ("ann_next", "reads one state"),
            ("ann_past", "reads one state"),
            ("silent", "names none"),
            ("reads_clock", "level of a clock (`level_a`)"),
            ("live", ""),
        ] {
            let (_, why) = out
                .withheld
                .iter()
                .find(|(n, _)| n == row)
                .unwrap_or_else(|| panic!("{row}: {:?}", out.withheld));
            assert!(why.contains(needle), "{row}: {why}");
        }
        assert_eq!(out.withheld.len(), 5);
        crate::adapter::btor2::parser::parse(&out.btor2).unwrap();
    }

    /// A disable is taken from the undisabled form with its constants folded, and the same
    /// helper name on two clocks is two nets.
    #[test]
    fn x1487_a_disable_is_folded_and_each_clock_has_its_own_past() {
        assert_eq!(live_condition("(!(true))"), Ok(None));
        assert_eq!(live_condition("(true || a)"), Ok(Some("true".into())));
        assert_eq!(live_condition("(!(rst_n))"), Ok(Some("(!(rst_n))".into())));
        let f = "nu X. ((a__past) && [] X)";
        let guarded = "nu X. (((!(rst_n)) || a__past) && [] X)";
        let mut ex = TranslationReport {
            translated: vec![
                assertion("pa", SvaKind::Assert, guarded),
                assertion("pb", SvaKind::Assert, f),
            ],
            clocking_events: vec![
                event("pa", EventEdge::Rising, "clk_a"),
                event("pb", EventEdge::Falling, "clk_b"),
            ],
            required_shadows: vec![ShadowSignal {
                base: "a".into(),
                width: 1,
                depth: 1,
            }],
            undisabled_forms: vec![UndisabledForm {
                assertion: "pa".into(),
                form: Ok((f.into(), "(!(rst_n))".into())),
                antecedent_never: None,
                matched_never_completes: None,
            }],
            required_expressions: Vec::<MintedExpression>::new(),
            ..Default::default()
        };
        let out = sample_rows_on_their_clocks(MODEL, &mut ex, &two(), false, &|_| false).unwrap();
        assert!(out.withheld.is_empty(), "{:?}", out.withheld);
        assert!(ex.required_shadows.is_empty());
        let named = |n: &str| {
            out.btor2
                .lines()
                .filter(|l| l.split(' ').next_back() == Some(n))
                .count()
        };
        assert_eq!(
            (named("a__past$clk_a"), named("a__past$clk_b")),
            (1, 1),
            "{}",
            out.btor2
        );
    }
}

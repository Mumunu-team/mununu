//! mununu#1487 — the properties of a design with **several independent input clocks**, on the
//! model with one free tick per clock (`docs/design/one-tick-per-clock.md`).
//!
//! On that model one step is one instant at which any set of the clocks may have its active
//! edge: the lift enables every flop on the level of its own clock input
//! (`next q = ite(tick, d, q)`), and the input is free. A property clocked by `c` samples at the
//! steps on which `c` ticks, so "the next cycle" is the next such step and not the next model
//! step. This module compiles one property into one named net, `mununu_tick_ok<n>` (an
//! `assert`: true on every step unless an attempt that ends here fails) or `mununu_tick_hit<n>`
//! (a `cover`: true on the step where the sequence completes), so that every engine reads an
//! ordinary `AG net` / `EF net` and none learns about clocks.
//!
//! The chain compiler is the one a single-clock property uses
//! ([`super::bad_monitor::emit_bounded_chain_monitor`]) and the `$past` chains are
//! [`super::shadow::augment_with_past_shadows`]'s: every latch they append is then enabled by
//! the tick ([`gate_appended`]), which turns "one step ago" into "one tick of `c` ago".
//!
//! **`disable iff (D)`** is asynchronous: `D` at ANY step between two samples ends the attempt,
//! not only at a sample. A block of the property at the `k`-th sample is read as
//! `dead_k || block`, where `dead_k` is "`D` was true at some step since the attempt started,
//! this step included"; a failure at an earlier sample than the disable stays a failure.
//!
//! SOUNDNESS: exact for the bounded box chains [`super::bad_monitor::chain_is_exact`] accepts,
//! on the ticked model: the net is false at some step of a run if and only if an attempt whose
//! last sample is on that run fails. Every other shape is refused with its reason (`Err`), and
//! its row is not checked. Pinned by `x1487_the_net_agrees_with_the_attempts_of_the_trace`
//! (random runs against an evaluator that reads the formula over the samples, and shares no
//! code with this module).
//!
//! engine: none of its own — a BTOR2 rewrite before every engine.

#![deny(clippy::unwrap_used)] // docs/policies/failure-paths.md Rule 2: abstain, never panic

use std::collections::BTreeSet;

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Operand};
use crate::adapter::btor2::bad_monitor;
use crate::adapter::btor2::parser;
use crate::adapter::owner::{mununu_defect, mununu_limitation};
use crate::adapter::slang::assume_guarantee::print;
use crate::mu_calculus::{Formula, Guard, ModalKind, Node as MuNode, NodeId};

/// The prefix of the net an `assert` row reads.
pub const TICK_OK_PREFIX: &str = "mununu_tick_ok";
/// The prefix of the net a `cover` row reads.
pub const TICK_HIT_PREFIX: &str = "mununu_tick_hit";
/// What the names of the lines one compiled row adds end in, before the row's index.
const ROW_MARK: &str = "$row";
/// The prefix of the `dead_k` nets of a `disable iff`.
const DEAD_PREFIX: &str = "mununu_tick_dead";

/// A clock of the model: the input that carries its tick, and the level that means "ticks".
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TickClock {
    /// The clock input's name in the lifted model.
    pub input: String,
    /// `true`: the flops step on the rising edge and the input is 1 on a step where it ticks.
    pub rising: bool,
}

impl TickClock {
    /// Whether the clock ticks on a step of a path that gives its input `level`. An input an
    /// engine left out of a step is 0 there, as every other input of a path is.
    pub fn ticks(&self, level: Option<u64>) -> bool {
        (level.unwrap_or(0) != 0) == self.rising
    }
}

/// One property to compile.
#[derive(Debug, Clone, Copy)]
pub struct TickRow<'a> {
    /// Makes the row's helper names unique in the model.
    pub index: usize,
    pub formula: &'a str,
    pub cover: bool,
    /// The `disable iff` condition, as the formula writes it.
    pub disable: Option<&'a str>,
}

/// `text` with one line appended per entry, ids allocated above every existing one.
struct Appender {
    text: String,
    next: Nid,
}

impl Appender {
    fn new(text: &str) -> Result<Self, String> {
        Ok(Self {
            next: max_nid(text)? + 1,
            text: format!("{}\n", text.trim_end()),
        })
    }
    fn push(&mut self, line: impl std::fmt::Display) -> Nid {
        let n = self.next;
        self.next += 1;
        self.text.push_str(&format!("{n} {line}\n"));
        n
    }
}

fn max_nid(text: &str) -> Result<Nid, String> {
    Ok(parse(text)?.lines.iter().map(|l| l.nid).max().unwrap_or(0))
}

fn parse(text: &str) -> Result<Btor2File, String> {
    parser::parse(text)
        .map_err(|e| mununu_defect(&format!("the ticked model does not parse: {}", e.message)))
}

/// The lines of `after` that are not in `before`, which `after` extends.
fn appended_lines<'a>(before: &str, after: &'a str) -> Result<Vec<&'a str>, String> {
    after
        .strip_prefix(before.trim_end())
        .map(|rest| rest.lines().filter(|l| !l.trim().is_empty()).collect())
        .ok_or_else(|| mununu_defect("a model pass rewrote lines it was expected only to add to"))
}

/// The one-bit sort, the constant 0 and the tick of `clock`, appended to `text`.
/// `Err` when the clock is not a one-bit input of the model.
fn tick_nodes(text: &str, clock: &TickClock) -> Result<(Appender, Nid, Operand), String> {
    let file = parse(text)?;
    let (nid, sort) = bad_monitor::input_nid_and_sort(&file, &clock.input)
        .ok_or_else(|| mununu_defect(&format!("the model has no clock input `{}`", clock.input)))?;
    if parser::bv_width(&file, sort) != Some(1) {
        return Err(mununu_limitation(
            &format!("the clock `{}` is not one bit wide", clock.input),
            None,
        ));
    }
    let mut a = Appender::new(text)?;
    let tick = if clock.rising {
        nid
    } else {
        a.push(format!("not {sort} {nid}"))
    };
    Ok((a, sort, Operand(tick)))
}

/// Every latch `after` has and `before` has not takes its `next` value on a step where `clock`
/// ticks and holds it otherwise: a one-step delay becomes a one-tick delay.
pub fn gate_appended(before: &str, after: &str, clock: &TickClock) -> Result<String, String> {
    let added = appended_lines(before, after)?;
    let is_next = |l: &&&str| l.split_whitespace().nth(1) == Some("next");
    if !added.iter().any(|l| is_next(&l)) {
        return Ok(after.to_string());
    }
    let mut kept = format!("{}\n", before.trim_end());
    for l in added.iter().filter(|l| !is_next(l)) {
        kept.push_str(l);
        kept.push('\n');
    }
    // The ids of the dropped `next` lines are not reused: nothing may read them, and the new
    // ones go above every id of `after`.
    let floor = max_nid(after)? + 1;
    let (mut a, _, tick) = tick_nodes(&kept, clock)?;
    if a.next < floor {
        a.next = floor;
    }
    for l in added.iter().filter(|l| is_next(l)) {
        let mut t = l.split_whitespace().skip(2);
        let (Some(sort), Some(latch), Some(value)) = (t.next(), t.next(), t.next()) else {
            return Err(mununu_defect(&format!("a `next` line is malformed: `{l}`")));
        };
        let held = a.push(format!("ite {sort} {} {value} {latch}", tick.0));
        a.push(format!("next {sort} {latch} {held}"));
    }
    Ok(a.text)
}

/// Every symbol a line of `after` adds to `before` gets `suffix`, except the names `keep`
/// accepts: the helper names of one clock (`x__past`) leave room for the same names of the next.
pub fn suffix_appended(
    before: &str,
    after: &str,
    suffix: &str,
    keep: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let mut out = format!("{}\n", before.trim_end());
    for l in appended_lines(before, after)? {
        let words: Vec<&str> = l.split_whitespace().collect();
        let kind = words.get(1).copied().unwrap_or("");
        let symbol = words.last().copied().unwrap_or("");
        // A constant's last word is its value; every other line that ends in a word that is not
        // an id ends in its symbol.
        let named = !kind.starts_with("const") && kind != "sort" && symbol.parse::<Nid>().is_err();
        out.push_str(l);
        if named && !keep(symbol) {
            out.push_str(suffix);
        }
        out.push('\n');
    }
    Ok(out)
}

/// Whether the state `name` is a latch of a compiled row: the history its net reads.
pub fn is_row_latch(name: &str) -> bool {
    name.starts_with("mununu_") && name.contains(ROW_MARK)
}

/// `text` with every clock of `clocks` ticking at every step: its input becomes the constant
/// that ticks it, with no name, so that no reader of the ties of a model takes it for one. The
/// node ids stay.
///
/// SOUNDNESS: a run of the result is one run of the ticked model and not all of them. It is for
/// a question about a value the design settles at once each clock has ticked often enough,
/// asked from every register unknown: there the order of the ticks does not matter (each step
/// only learns bits, so every order reaches the same least fixpoint). Test:
/// `x1487_a_tie_is_read_on_a_model_with_a_tick_per_clock`.
pub fn every_clock_ticking(text: &str, clocks: &[TickClock]) -> String {
    if clocks.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            [nid, "input", sort, name, ..] => match clocks.iter().find(|c| c.input == *name) {
                Some(c) => {
                    out.push_str(&format!(
                        "{nid} {} {sort}",
                        if c.rising { "one" } else { "zero" }
                    ));
                }
                None => out.push_str(l),
            },
            _ => out.push_str(l),
        }
        out.push('\n');
    }
    out
}

/// The body of the property `formula` (`nu X. (BODY && [] X)`), as text.
pub fn body_text(formula: &str) -> Result<String, String> {
    let f = crate::mu_calculus::parser::parse(formula)
        .map_err(|e| mununu_defect(&format!("the formula `{formula}` does not parse: {e}")))?;
    let body = body_of(&f, false).ok_or_else(unbounded)?;
    print(&f, body)
}

/// The body of the row's outer fixpoint: `nu X. (BODY && [] X)` for an assert,
/// `mu X. (BODY || <> X)` for a cover.
fn body_of(f: &Formula, cover: bool) -> Option<NodeId> {
    let steps_to = |id: NodeId, wanted: ModalKind, var| {
        matches!(f.node(id), MuNode::Modal { kind, guard, target }
            if *kind == wanted && *guard == Guard::default()
                && matches!(f.node(*target), MuNode::Variable(v) if *v == var))
    };
    let (var, l, r, step) = match (f.node(f.root()), cover) {
        (MuNode::Nu { var, body }, false) => match f.node(*body) {
            MuNode::And(l, r) => (*var, *l, *r, ModalKind::Box),
            _ => return None,
        },
        (MuNode::Mu { var, body }, true) => match f.node(*body) {
            MuNode::Or(l, r) => (*var, *l, *r, ModalKind::Diamond),
            _ => return None,
        },
        _ => return None,
    };
    if steps_to(r, step, var) {
        Some(l)
    } else if steps_to(l, step, var) {
        Some(r)
    } else {
        None
    }
}

/// Whether `formula` is `AG p` or `EF p` with `p` a boolean over the signals of one state: it
/// reads every state the model has, and no clock.
pub fn reads_one_state(formula: &str) -> bool {
    crate::mu_calculus::parser::parse(formula).is_ok_and(|f| {
        body_of(&f, false)
            .or_else(|| body_of(&f, true))
            .is_some_and(|b| bad_monitor::is_witness_boolean(&f, b))
    })
}

/// The body as the chain compiler reads it: every boolean block at box depth `k` guarded by
/// `dead_k`, and a cover's body negated (a cover is missed on a run exactly when the negated
/// body holds at every attempt), its `<>` read as `[]`.
fn chain_text(
    f: &Formula,
    id: NodeId,
    depth: usize,
    cover: bool,
    dead: &dyn Fn(usize) -> Option<String>,
) -> Result<String, String> {
    if bad_monitor::is_witness_boolean(f, id) {
        let block = print(f, id)?;
        let block = if cover {
            format!("(!({block}))")
        } else {
            block
        };
        return Ok(match dead(depth) {
            Some(d) => format!("({d} || {block})"),
            None => block,
        });
    }
    let sub = |n: &NodeId, k| chain_text(f, *n, k, cover, dead);
    match f.node(id) {
        MuNode::And(a, b) => {
            let op = if cover { "||" } else { "&&" };
            Ok(format!("({} {op} {})", sub(a, depth)?, sub(b, depth)?))
        }
        MuNode::Or(a, b) => {
            let op = if cover { "&&" } else { "||" };
            Ok(format!("({} {op} {})", sub(a, depth)?, sub(b, depth)?))
        }
        MuNode::Modal {
            kind,
            guard,
            target,
        } if *guard == Guard::default()
            && *kind
                == if cover {
                    ModalKind::Diamond
                } else {
                    ModalKind::Box
                } =>
        {
            Ok(format!("[] {}", sub(target, depth + 1)?))
        }
        MuNode::Nu { .. } if !cover && bad_monitor::weak_until_parts(f, id).is_some() => {
            if dead(0).is_some() {
                return Err(mununu_limitation(
                    "an unbounded `until` or `throughout` under a `disable iff` is not checked \
                     on a design with several clocks",
                    Some(
                        "check it without the `disable iff`, with the condition written into \
                         its operands",
                    ),
                ));
            }
            print(f, id)
        }
        _ => Err(unbounded()),
    }
}

/// The reason of every shape that is not a bounded chain.
fn unbounded() -> String {
    mununu_limitation(
        "on a design with several clocks a property is checked when it looks a bounded number \
         of its clock's cycles ahead (`|->`, `|=>`, `##n`, `[*n]`, `$past`, a weak `until`); an \
         eventuality (`s_eventually`, `s_until`, `##[m:$]`) or a choice between two sequences \
         is not. An eventuality would also need the assumption that the clock keeps ticking",
        Some("bound the property with a maximum delay (`##[0:n]`)"),
    )
}

/// Compile `row`, sampled by `clock`, into `text`. `text` already carries the `$past` chains of
/// this clock, gated ([`gate_appended`]). Returns the extended model and the row's formula over
/// its named net; `Err` is the reason the row is not checked.
pub fn compile_row(
    text: &str,
    row: &TickRow<'_>,
    clock: &TickClock,
    reset_pinned: bool,
) -> Result<(String, String), String> {
    let parsed = |s: &str| {
        crate::mu_calculus::parser::parse(s)
            .map_err(|e| mununu_defect(&format!("the formula `{s}` does not parse: {e}")))
    };
    let f = parsed(row.formula)?;
    let body = body_of(&f, row.cover).ok_or_else(unbounded)?;

    // The chain without the disable, for its shape and its depth.
    let shape = parsed(&format!(
        "nu X. ({} && [] X)",
        chain_text(&f, body, 0, row.cover, &|_| None)?
    ))?;
    let shape_body = body_of(&shape, false).ok_or_else(unbounded)?;
    if !bad_monitor::chain_is_exact(&shape, shape_body) {
        return Err(unbounded());
    }
    let depth = bad_monitor::linear_depth(&shape, shape_body).ok_or_else(unbounded)?;

    let dead_net = |k: usize| format!("{DEAD_PREFIX}{}_{k}", row.index);
    let (text, guarded) = match row.disable {
        None => (text.to_string(), shape),
        Some(d) => {
            let text = disable_nets(text, d, depth, clock, reset_pinned, &dead_net)?;
            let guarded = chain_text(&f, body, 0, row.cover, &|k| Some(dead_net(k)))?;
            (text, parsed(&format!("nu X. ({guarded} && [] X)"))?)
        }
    };
    let guarded_body = body_of(&guarded, false).ok_or_else(unbounded)?;
    let (with_monitor, _) =
        bad_monitor::emit_bounded_chain_monitor(&text, &guarded, guarded_body, reset_pinned)
            .map_err(|e| e.message)?;

    // The monitor's latches step on the tick; its `bad` line becomes the row's net.
    let gated = gate_appended(&text, &with_monitor, clock)?;
    let mut bad: Option<Nid> = None;
    let mut kept = String::with_capacity(gated.len());
    for l in gated.lines() {
        let mut w = l.split_whitespace();
        if w.nth(1) == Some("bad") {
            bad = w.next().and_then(|n| n.parse().ok());
        } else {
            kept.push_str(l);
            kept.push('\n');
        }
    }
    let bad = bad.ok_or_else(|| mununu_defect("the chain compiler emitted no `bad` line"))?;
    let named = suffix_appended(&text, &kept, &format!("{ROW_MARK}{}", row.index), |_| false)?;
    let (mut a, sort, tick) = tick_nodes(&named, clock)?;
    let formula = if row.cover {
        let net = format!("{TICK_HIT_PREFIX}{}", row.index);
        a.push(format!("and {sort} {} {bad} {net}", tick.0));
        format!("mu X. ({net} || <> X)")
    } else {
        let net = format!("{TICK_OK_PREFIX}{}", row.index);
        let hit = a.push(format!("and {sort} {} {bad}", tick.0));
        a.push(format!("not {sort} {hit} {net}"));
        format!("nu X. ({net} && [] X)")
    };
    Ok((a.text, formula))
}

/// The nets `dead_0 … dead_depth` of `disable iff (condition)`: `dead_k` at a step is "the
/// condition was true at some step since the attempt that started `k` ticks ago, this step
/// included". `dead_k = D | L_k`, with `L_k' = D | (tick ? L_{k-1} : L_k)` and `L_0 = 0`.
fn disable_nets(
    text: &str,
    condition: &str,
    depth: usize,
    clock: &TickClock,
    reset_pinned: bool,
    net: &dyn Fn(usize) -> String,
) -> Result<String, String> {
    let f = crate::mu_calculus::parser::parse(condition)
        .map_err(|e| mununu_defect(&format!("the disable `{condition}` does not parse: {e}")))?;
    if !bad_monitor::is_witness_boolean(&f, f.root()) {
        return Err(mununu_limitation(
            &format!("the `disable iff` condition `{condition}` is not a boolean over signals"),
            None,
        ));
    }
    let (mut a, sort, tick) = tick_nodes(text, clock)?;
    let file = parse(&a.text)?;
    let mut added = Vec::new();
    let d = bad_monitor::compile_boolean_subtree(
        &f,
        f.root(),
        &file,
        reset_pinned,
        sort,
        &mut a.next,
        &mut added,
    )
    .map_err(|e| e.message)?;
    for l in added {
        a.text.push_str(&l);
        a.text.push('\n');
    }
    let zero = a.push(format!("zero {sort}"));
    // An `or` with 0 and not a `uext` by 0: the latter is an alias, and would rename the signal
    // the condition reads.
    a.push(format!("or {sort} {d} {zero} {}", net(0)));
    let mut previous = zero;
    for k in 1..=depth {
        let latch = a.push(format!("state {sort} {}_l", net(k)));
        a.push(format!("init {sort} {latch} {zero}"));
        let carried = a.push(format!("ite {sort} {} {previous} {latch}", tick.0));
        let value = a.push(format!("or {sort} {carried} {d}"));
        a.push(format!("next {sort} {latch} {value}"));
        a.push(format!("or {sort} {latch} {d} {}", net(k)));
        previous = latch;
    }
    Ok(a.text)
}

/// Who reads the input `clock` of a lifted model as data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClockReaders {
    /// A `next`, `init` or a property line depends on the clock's value.
    pub state: bool,
    /// The named nets and outputs that do, sorted.
    pub nets: BTreeSet<String>,
}

/// What in `text` — a lift in which the clock only steps the model, so no line reads it unless
/// the design does — depends on the value of the input `clock`.
pub fn readers_of_clock(text: &str, clock: &str) -> Result<ClockReaders, String> {
    let file = parse(text)?;
    let mut out = ClockReaders::default();
    let Some((nid, _)) = bad_monitor::input_nid_and_sort(&file, clock) else {
        return Ok(out); // the lift dropped it: nothing reads it
    };
    let mut reached: std::collections::HashSet<Nid> = [nid].into();
    // BTOR2 defines a line's operands above it, so one pass in file order is a closure.
    for l in &file.lines {
        let reads = |o: &Operand| reached.contains(&o.nid());
        match &l.node {
            Node::Op { args, symbol, .. } => {
                if args.iter().any(reads) {
                    reached.insert(l.nid);
                    // (`uext x 0 name` of the clock itself is another name of it)
                    out.nets.extend(symbol.clone());
                }
            }
            Node::Output { signal, symbol } => {
                if reads(signal) {
                    out.nets.extend(symbol.clone());
                }
            }
            Node::Next { value, .. } | Node::Init { value, .. } => out.state |= reads(value),
            Node::Bad { signal } | Node::Constraint { signal } | Node::Fair { signal } => {
                out.state |= reads(signal);
            }
            Node::Justice { signals } => out.state |= signals.iter().any(reads),
            Node::Sort { .. } | Node::Input { .. } | Node::State { .. } | Node::Const { .. } => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::adapter::btor2::{bit_blast, shadow};
    use rand::{Rng, SeedableRng, rngs::StdRng};
    use std::collections::HashMap;

    /// Two clock inputs and three free signals: every behaviour of the signals is a run.
    const FREE: &str = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 other\n4 input 1 a\n\
                        5 input 1 b\n6 input 1 d\n";

    fn clk(rising: bool) -> TickClock {
        TickClock {
            input: "clk".into(),
            rising,
        }
    }

    type Step = HashMap<String, u128>;

    /// The values of `nets` at every step of `run` from the initial state (every latch 0).
    fn simulate(text: &str, run: &[Step], nets: &[String]) -> Vec<Step> {
        let file = parser::parse(text).unwrap();
        let mut regs = HashMap::new();
        for l in &file.lines {
            if let Node::State { .. } = l.node {
                let name = parser::collect_symbols(&file)[&l.nid].clone();
                regs.insert(name, 0);
            }
        }
        run.iter()
            .map(|inputs| {
                let o = bit_blast::simulate_one_step_observe(&file, &regs, inputs, nets).unwrap();
                regs = o.next_state;
                for n in nets {
                    assert!(
                        o.observed.contains_key(n),
                        "`{n}` is not read by the simulator"
                    );
                }
                o.observed.into_iter().collect()
            })
            .collect()
    }

    /// The reference: `f` at sample `at`, reading samples up to `seen` only (`None`: not decided
    /// by them). `past` is the sample before, 0 before the first.
    fn eval(f: &Formula, id: NodeId, samples: &[&Step], at: usize, seen: usize) -> Option<bool> {
        let go = |n: &NodeId, k| eval(f, *n, samples, k, seen);
        match f.node(id) {
            MuNode::True => Some(true),
            MuNode::False => Some(false),
            MuNode::Predicate(p) => {
                if at > seen {
                    return None;
                }
                Some(match p.strip_suffix("__past") {
                    Some(base) => at > 0 && samples[at - 1][base] == 1,
                    None => samples[at][p.as_str()] == 1,
                })
            }
            MuNode::Not(a) => go(a, at).map(|v| !v),
            MuNode::And(a, b) => match (go(a, at), go(b, at)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            MuNode::Or(a, b) => match (go(a, at), go(b, at)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            MuNode::Modal { target, .. } => {
                if at >= seen {
                    None
                } else {
                    go(target, at + 1)
                }
            }
            // the weak until `nu Z. (e && (b || [] Z))`, unfolded
            MuNode::Nu { body, .. } => go(body, at),
            MuNode::Variable(_) => {
                let (nu, _) = weak_until(f);
                go(&nu, at)
            }
            MuNode::Mu { .. } => panic!("no shape of the table has an inner mu"),
        }
    }

    fn weak_until(f: &Formula) -> (NodeId, usize) {
        let body = body_of(f, false).unwrap();
        bad_monitor::weak_until_sites(f, body)[0]
    }

    /// The step at which the attempt that starts at each sample is decided to be `wanted`, if it
    /// is, without the disable having been true at any step from its start to that one.
    fn decided(
        f: &Formula,
        cover: bool,
        run: &[Step],
        ticks: &[usize],
        disable: bool,
    ) -> Vec<(usize, usize)> {
        let body = body_of(f, cover).unwrap();
        let samples: Vec<&Step> = ticks.iter().map(|t| &run[*t]).collect();
        (0..ticks.len())
            .filter_map(|i| {
                let m = (i..ticks.len()).find(|m| eval(f, body, &samples, i, *m) == Some(cover))?;
                let dead = disable && (ticks[i]..=ticks[m]).any(|s| run[s]["d"] == 1);
                (!dead).then_some((i, m))
            })
            .collect()
    }

    const ASSERTS: &[(&str, usize)] = &[
        ("nu X. ((a || b) && [] X)", 0),
        ("nu X. (((!(a)) || [] b) && [] X)", 1),
        ("nu X. (((!(a)) || (b && [] b)) && [] X)", 1),
        ("nu X. (((!(a)) || [] [] b) && [] X)", 2),
        (
            "nu X. (((!(a)) || [] ((!(b)) || [] (a && [] b))) && [] X)",
            3,
        ),
        ("nu X. ((([] a) && ((!(b)) || [] [] a)) && [] X)", 2),
        ("nu X. (((!(a__past)) || b) && [] X)", 0),
        ("nu X. (((!(a)) || [] (b__past && a)) && [] X)", 1),
    ];
    const COVERS: &[(&str, usize)] = &[
        ("mu X. ((a && b) || <> X)", 0),
        ("mu X. ((a && <> b) || <> X)", 1),
        ("mu X. ((a && <> <> (b && <> a)) || <> X)", 3),
    ];

    /// mununu#1487 — the net of a row, on random runs of free signals with free clocks, agrees
    /// with the attempts read from the samples: by every step, the net has reported a failure (a
    /// hit) exactly when some attempt has one that the disable did not end first.
    #[test]
    fn x1487_the_net_agrees_with_the_attempts_of_the_trace() {
        let mut rng = StdRng::seed_from_u64(1487);
        let until = "nu X. (((!(a)) || [] (nu Z. (b && (d || [] Z)))) && [] X)";
        let rows = ASSERTS
            .iter()
            .map(|(f, d)| (*f, *d, false))
            .chain(COVERS.iter().map(|(f, d)| (*f, *d, true)))
            .flat_map(|(f, d, c)| [(f, d, c, false), (f, d, c, true)])
            .chain([(until, 1, false, false)]);
        for (formula, depth, cover, disable) in rows {
            let f = crate::mu_calculus::parser::parse(formula).unwrap();
            let (mut hits, mut quiet) = (0, 0);
            for rising in [true, false] {
                let clock = clk(rising);
                let shadowed =
                    shadow::augment_with_past_shadows(FREE, &[("a", 1), ("b", 1)]).unwrap();
                let model = gate_appended(FREE, &shadowed, &clock).unwrap();
                let row = TickRow {
                    index: 7,
                    formula,
                    cover,
                    disable: disable.then_some("d"),
                };
                let (text, out) = compile_row(&model, &row, &clock, false).unwrap();
                let net = if cover {
                    format!("{TICK_HIT_PREFIX}7")
                } else {
                    format!("{TICK_OK_PREFIX}7")
                };
                assert!(out.contains(&net), "{out}");
                for _ in 0..150 {
                    let run: Vec<Step> = (0..14)
                        .map(|_| {
                            [
                                ("clk", 0.5),
                                ("other", 0.5),
                                ("a", 0.6),
                                ("b", 0.6),
                                ("d", 0.12),
                            ]
                            .iter()
                            .map(|(n, p)| (n.to_string(), u128::from(rng.gen_bool(*p))))
                            .collect()
                        })
                        .collect();
                    let ticks: Vec<usize> = (0..run.len())
                        .filter(|t| (run[*t]["clk"] == 1) == rising)
                        .collect();
                    let attempts = decided(&f, cover, &run, &ticks, disable);
                    let seen = simulate(&text, &run, std::slice::from_ref(&net));
                    let mut reported = false;
                    for (t, values) in seen.iter().enumerate() {
                        let fires = (values[&net] == 1) == cover;
                        assert!(
                            !fires || ticks.contains(&t),
                            "a report off the clock's tick"
                        );
                        reported |= fires;
                        let expected = attempts
                            .iter()
                            .any(|(i, m)| ticks.get((*m).max(i + depth)).is_some_and(|s| *s <= t));
                        assert_eq!(
                            reported, expected,
                            "{formula} disable={disable} rising={rising} step {t}: {run:?}"
                        );
                    }
                    if reported { hits += 1 } else { quiet += 1 }
                }
            }
            assert!(
                hits > 0 && quiet > 0,
                "{formula}: both answers occur ({hits}/{quiet})"
            );
        }
    }

    /// mununu#1487 — two readings of one property on one model get one verdict from the exact
    /// engine: the net this module compiles, and the formula with each box rewritten in the
    /// logic, `[] p` as "on every run, at the next step on which the clock ticks",
    /// `[] nu Y. ((tick && p) || (!tick && [] Y))`. Two counters, each on its own clock, and
    /// every shape on either clock and either edge.
    #[test]
    fn x1487_the_net_and_the_rewritten_boxes_get_one_verdict() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        // `x` counts 0, 1, 2, 0 on `clk` while `en`; `y` follows `x` on `other`.
        let model = |up: bool| {
            let tick = |n: u32| if up { n.to_string() } else { format!("-{n}") };
            format!(
                "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 clk\n4 input 1 other\n\
                 5 input 1 en\n6 zero 2\n7 constd 2 2\n8 state 2 x\n9 init 2 8 6\n\
                 10 state 2 y\n11 init 2 10 6\n12 eq 1 8 7\n13 one 2\n14 add 2 8 13\n\
                 15 ite 2 12 6 14\n16 ite 2 5 15 8\n17 ite 2 {} 16 8\n18 next 2 8 17\n\
                 19 ite 2 {} 8 10\n20 next 2 10 19\n",
                tick(3),
                tick(4)
            )
        };
        type Next<'a> = &'a dyn Fn(String) -> String;
        type Shape = fn(Next) -> String;
        let shapes: [(&str, Shape); 9] = [
            ("range", |_| "(x != 3)".into()),
            ("state", |_| "(x == y)".into()),
            ("step", |n| {
                format!("((!(x == 1)) || {})", n("((x == 1) || (x == 2))".into()))
            }),
            ("moves", |n| {
                format!("((!(x == 1)) || {})", n("(x == 2)".into()))
            }),
            ("follows", |n| {
                format!("((!(y == 1)) || {})", n("(y != 0)".into()))
            }),
            ("two", |n| {
                format!("((!(x == 2)) || {})", n(n("((x == 2) || (x != 3))".into())))
            }),
            ("two_bad", |n| {
                format!("((!(x == 2)) || {})", n(n("(x != 1)".into())))
            }),
            ("nested", |n| {
                let inner = format!("((!(x == 2)) || {})", n("(x != 1)".into()));
                format!("((!(x == 1)) || {})", n(inner))
            }),
            ("both", |n| {
                format!(
                    "({} && ((!(y == 0)) || {}))",
                    n("(x != 3)".into()),
                    n(n("(y != 3)".into()))
                )
            }),
        ];
        let (mut holds, mut fails) = (Vec::new(), Vec::new());
        for rising in [true, false] {
            let text = model(rising);
            for input in ["clk", "other"] {
                let clock = TickClock {
                    input: input.into(),
                    rising,
                };
                let tick = format!("({input} == {})", u8::from(rising));
                for (name, shape) in &shapes {
                    let row = TickRow {
                        index: 0,
                        formula: &format!("nu X. ({} && [] X)", shape(&|p| format!("([] {p})"))),
                        cover: false,
                        disable: None,
                    };
                    let (net_model, net) = compile_row(&text, &row, &clock, false).unwrap();
                    let fresh = std::cell::Cell::new(0);
                    let boxes = shape(&|p| {
                        let y = format!("Y{}", fresh.replace(fresh.get() + 1));
                        format!("([] (nu {y}. (({tick} && {p}) || ((!{tick}) && [] {y}))))")
                    });
                    let boxes = format!("nu X. (((!{tick}) || {boxes}) && [] X)");
                    let verdict = |m: &str, f: &str| {
                        let f = crate::mu_calculus::parser::parse(f).unwrap();
                        exact_symbolic_verdict(m, &f).unwrap()
                    };
                    let at = format!("{name} on {input}, rising = {rising}");
                    let by_net = verdict(&net_model, &net);
                    assert_eq!(by_net, verdict(&text, &boxes), "{at}: {net} / {boxes}");
                    match by_net {
                        ExactVerdict::Holds => holds.push(at),
                        ExactVerdict::Violated => fails.push(at),
                    }
                }
            }
        }
        assert!(
            holds.len() >= 8 && fails.len() >= 8,
            "both verdicts: {holds:?} / {fails:?}"
        );
    }

    /// Every shape that is not a bounded chain is refused, and the reason is about the property.
    #[test]
    fn x1487_a_shape_with_no_bounded_chain_is_refused() {
        for (formula, cover, disable) in [
            (
                "nu X. (((!(a)) || (mu Y. (b || [] Y))) && [] X)",
                false,
                None,
            ),
            ("nu X. ((([] a) || ([] b)) && [] X)", false, None),
            ("mu X. ((a && (mu Y. (b || <> Y))) || <> X)", true, None),
            ("nu X. ((mu Y. (a || <> Y)) && [] X)", false, None),
            (
                "nu X. (((!(a)) || [] (nu Z. (b && (a || [] Z)))) && [] X)",
                false,
                Some("d"),
            ),
        ] {
            let row = TickRow {
                index: 0,
                formula,
                cover,
                disable,
            };
            let reason = compile_row(FREE, &row, &clk(true), false).unwrap_err();
            assert!(reason.contains("several clocks"), "{formula}: {reason}");
        }
    }

    /// Two rows of two clocks with the same `$past` and the same latches live in one model.
    #[test]
    fn x1487_two_clocks_keep_their_own_past() {
        let mut text = FREE.to_string();
        let mut nets = Vec::new();
        for (i, input) in ["clk", "other"].into_iter().enumerate() {
            let clock = TickClock {
                input: input.into(),
                rising: true,
            };
            let before = text.clone();
            let t = shadow::augment_with_past_shadows(&before, &[("a", 1)]).unwrap();
            let t = gate_appended(&before, &t, &clock).unwrap();
            let row = TickRow {
                index: i,
                formula: "nu X. (((!(a)) || a__past) && [] X)",
                cover: false,
                disable: None,
            };
            let (t, _) = compile_row(&t, &row, &clock, false).unwrap();
            text = suffix_appended(&before, &t, &format!("$clk{i}"), |n| {
                n.starts_with(TICK_OK_PREFIX)
            })
            .unwrap();
            nets.push(format!("{TICK_OK_PREFIX}{i}"));
        }
        let step = |c: u128, o: u128, a: u128| -> Step {
            [("clk", c), ("other", o), ("a", a), ("b", 0), ("d", 0)]
                .map(|(n, v)| (n.to_string(), v))
                .into()
        };
        // `clk` samples a=1, then a=1; `other` samples a=1 once, its first sample: no past.
        let out = simulate(&text, &[step(1, 0, 1), step(1, 0, 1), step(0, 1, 1)], &nets);
        assert_eq!(
            out[1][&nets[0]], 1,
            "the past of `clk` is its own last sample"
        );
        assert_eq!(out[2][&nets[1]], 0, "`other` has no earlier sample");
    }

    /// A clock the design reads as data is found through nets and into registers.
    #[test]
    fn x1487_who_reads_the_clock_as_data() {
        let only_nets = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 a\n4 state 1 q\n\
                         5 next 1 4 3\n6 and 1 2 3 gated\n7 output 6 o\n";
        let r = readers_of_clock(only_nets, "clk").unwrap();
        assert!(!r.state);
        assert_eq!(r.nets, ["gated", "o"].map(String::from).into());
        let sampled = "1 sort bitvec 1\n2 input 1 clk\n3 input 1 a\n4 state 1 q\n\
                       5 and 1 2 3\n6 next 1 4 -5\n";
        assert!(readers_of_clock(sampled, "clk").unwrap().state);
        assert_eq!(
            readers_of_clock(sampled, "gone").unwrap(),
            ClockReaders::default()
        );
    }

    /// One step of the table below: which clocks tick, and the value of every input.
    struct Drive {
        ticks: [bool; 2],
        /// The control (active low) of each domain, then the data and the value loaded.
        ctl: [bool; 2],
        d: [u128; 2],
        load: [u128; 2],
    }

    /// The registers of one domain of the table: every control a flop can be read as.
    const KINDS: [(&str, bool, &str); 6] = [
        ("none", false, "{q} <= {n};"),
        ("sync", false, "if (!{c}) {q} <= 3'd0; else {q} <= {n};"),
        (
            "sync_en",
            false,
            "if (!{c}) {q} <= 3'd0; else if (en) {q} <= {n};",
        ),
        ("async", true, "if (!{c}) {q} <= 3'd0; else {q} <= {n};"),
        (
            "async_en",
            true,
            "if (!{c}) {q} <= 3'd5; else if (en) {q} <= {n};",
        ),
        ("load", true, "if (!{c}) {q} <= {l}; else {q} <= {n};"),
    ];

    /// mununu#1487 — the model with a tick per clock against an event simulation of the two
    /// clocks (iverilog), step by step: for each pair of edges, every control of [`KINDS`] in
    /// both domains, each register reading the other domain, 2,000 random steps in which none,
    /// one or both clocks have their edge. The bench changes the inputs while both clocks are
    /// idle, reads every register, then gives the edges of the step at one instant: what the
    /// model calls a step. The loaded value changes only while the load is released: a
    /// simulator does not follow a level-sensitive load, and the synthesised flop does.
    #[test]
    #[ignore = "requires slang + Yosys + iverilog (use the mununu-sva docker image); run with --ignored"]
    fn e2e_x1487_the_ticked_model_is_the_event_simulation_of_the_clocks() {
        const STEPS: usize = 2_000;
        let names: Vec<String> = ["a", "b"]
            .iter()
            .flat_map(|p| KINDS.iter().map(move |(k, ..)| format!("{p}_{k}")))
            .collect();
        for (case, edges) in [
            ["posedge", "posedge"],
            ["posedge", "negedge"],
            ["negedge", "posedge"],
            ["negedge", "negedge"],
        ]
        .into_iter()
        .enumerate()
        {
            // The design.
            let mut body = String::new();
            for (i, (p, other)) in [("a", "b"), ("b", "a")].into_iter().enumerate() {
                for (kind, at_once, text) in KINDS {
                    let sens = if at_once {
                        format!(" or negedge c_{p}")
                    } else {
                        String::new()
                    };
                    let text = text
                        .replace("{q}", &format!("{p}_{kind}"))
                        .replace("{n}", &format!("{p}_{kind} + {other}_{kind} + d_{p}"))
                        .replace("{c}", &format!("c_{p}"))
                        .replace("{l}", &format!("l_{p}"));
                    body += &format!("  initial {p}_{kind} = 3'd0;\n");
                    body += &format!("  always_ff @({} clk_{p}{sens}) {text}\n", edges[i]);
                }
            }
            let ports = "input logic clk_a, input logic clk_b, input logic c_a, input logic c_b, \
                         input logic en, input logic [2:0] d_a, input logic [2:0] d_b, \
                         input logic [2:0] l_a, input logic [2:0] l_b";
            let outs: Vec<String> = names
                .iter()
                .map(|n| format!("output logic [2:0] {n}"))
                .collect();
            let design = format!(
                "module two({ports}, {});\n{body}endmodule\n",
                outs.join(", ")
            );

            // The run.
            let mut rng = StdRng::seed_from_u64(1487 + case as u64);
            let mut run: Vec<Drive> = Vec::new();
            for _ in 0..STEPS {
                let mut next = Drive {
                    ticks: [rng.gen_bool(0.5), rng.gen_bool(0.5)],
                    ctl: [rng.gen_bool(0.8), rng.gen_bool(0.8)],
                    d: [rng.gen_range(0..8), rng.gen_range(0..8)],
                    load: [rng.gen_range(0..8), rng.gen_range(0..8)],
                };
                if let Some(last) = run.last() {
                    for i in 0..2 {
                        if !last.ctl[i] && !next.ctl[i] {
                            next.load[i] = last.load[i];
                        }
                    }
                }
                run.push(next);
            }
            // `en` is the low bit of the data of `a`: one free value fewer to carry.
            let en = |s: &Drive| s.d[0] & 1;

            // The event simulation.
            let idle = edges.map(|e| u8::from(e == "negedge"));
            let mut steps = String::new();
            for s in &run {
                steps += &format!(
                    "    step({}, {}, {}, {}, {}, {}, {}, {}, {});\n",
                    u8::from(s.ticks[0]),
                    u8::from(s.ticks[1]),
                    u8::from(s.ctl[0]),
                    u8::from(s.ctl[1]),
                    en(s),
                    s.d[0],
                    s.d[1],
                    s.load[0],
                    s.load[1],
                );
            }
            let wires = names.join(", ");
            let bench = format!(
                "module bench;
  logic clk_a = {ia}, clk_b = {ib}, c_a = 1, c_b = 1, en = 0;
  logic [2:0] d_a = 0, d_b = 0, l_a = 0, l_b = 0;
  wire [2:0] {wires};
  two dut(.*);
  task step(input ta, input tb, input ca, input cb, input e, input [2:0] da, input [2:0] db,
            input [2:0] la, input [2:0] lb);
    {{c_a, c_b, en, d_a, d_b, l_a, l_b}} = {{ca, cb, e, da, db, la, lb}};
    #1 $display(\"{fmt}\", {wires});
    {{clk_a, clk_b}} = {{ta ? ~clk_a : clk_a, tb ? ~clk_b : clk_b}};
    #1 clk_a = {ia}; clk_b = {ib};
    #1;
  endtask
  initial begin
    #1;
{steps}    $finish;
  end
endmodule
",
                ia = idle[0],
                ib = idle[1],
                fmt = vec!["%0d"; names.len()].join(" "),
            );
            let dir = tempfile::tempdir().unwrap();
            let (src, out) = (dir.path().join("bench.sv"), dir.path().join("bench.vvp"));
            std::fs::write(&src, format!("{design}{bench}")).unwrap();
            let built = std::process::Command::new("iverilog")
                .args(["-g2012", "-s", "bench", "-o"])
                .args([&out, &src])
                .output()
                .expect("iverilog runs");
            assert!(
                built.status.success(),
                "{edges:?}: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            let ran = std::process::Command::new("vvp")
                .arg(&out)
                .output()
                .expect("vvp runs");
            let simulated: Vec<Vec<u128>> = String::from_utf8_lossy(&ran.stdout)
                .lines()
                .filter_map(|l| l.split(' ').map(|v| v.parse().ok()).collect())
                .collect();
            assert_eq!(simulated.len(), STEPS, "{edges:?}: one line per step");

            // The model.
            let yopts = crate::adapter::yosys::YosysOptions {
                top: Some("two".into()),
                ..Default::default()
            };
            let lift = crate::adapter::yosys::sv_to_btor2_per_clock(&design, &yopts)
                .unwrap_or_else(|e| panic!("{edges:?}: {e}"));
            assert_eq!(lift.clock_domains.len(), 2, "{edges:?}");
            assert!(lift.clock_domains.iter().all(|d| d.has_its_own_tick()));
            let file = parser::parse(&lift.btor2).unwrap();
            let mut regs: HashMap<String, u128> = HashMap::new();
            let mut seen: Vec<std::collections::BTreeSet<u128>> = vec![Default::default(); 12];
            for (at, s) in run.iter().enumerate() {
                let clock = |i: usize| u128::from(s.ticks[i] != (idle[i] == 1));
                let inputs: HashMap<String, u128> = [
                    ("clk_a", clock(0)),
                    ("clk_b", clock(1)),
                    ("c_a", u128::from(s.ctl[0])),
                    ("c_b", u128::from(s.ctl[1])),
                    ("en", en(s)),
                    ("d_a", s.d[0]),
                    ("d_b", s.d[1]),
                    ("l_a", s.load[0]),
                    ("l_b", s.load[1]),
                ]
                .map(|(n, v)| (n.to_string(), v))
                .into();
                let step =
                    bit_blast::simulate_one_step_observe(&file, &regs, &inputs, &names).unwrap();
                for (i, name) in names.iter().enumerate() {
                    assert_eq!(
                        step.observed.get(name).copied(),
                        Some(simulated[at][i]),
                        "{edges:?}: `{name}` at step {at}"
                    );
                    seen[i].insert(simulated[at][i]);
                }
                regs = step.next_state;
            }
            // Not vacuous: every register took every one of its values.
            for (name, values) in names.iter().zip(&seen) {
                assert_eq!(values.len(), 8, "{edges:?}: `{name}` took {values:?}");
            }
        }
    }
}

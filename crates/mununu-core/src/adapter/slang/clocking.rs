//! The clocking event and the enabling condition of a concurrent assertion (mununu#1512).
//!
//! > Source of truth: [`with_clock_and_condition`] — surface: (CLI+API), through every `sv` verb
//! > that reads the assertions of the source.
//!
//! WHEN an assertion is evaluated is part of what it says. slang gives three things the
//! statement itself does not carry, and this module writes them into the property, as SVA the
//! translator already reads, before anything else looks at it:
//!
//! - the **leading clocking event** of a statement that writes none: the one of its procedural
//!   block, else the default clocking of its scope (IEEE 1800-2023 §16.16); a clocking block
//!   named as an event, and a property declared inside one, take the block's event;
//! - the **enabling condition** of a statement inside procedural code (§16.14.6): an attempt
//!   starts only in a cycle in which the block reaches the statement. Later cycles of the
//!   attempt are ordinary ones, so the condition `C` belongs to the first cycle alone:
//!   `C |-> P` for an `assert` or `assume`, `C` and the first cycle of `P` for a `cover`;
//! - the **`iff`** of the event: the ticks of the property are the ones with the condition
//!   true, so `##1`, `|=>` and `$past` count those. For a property of one cycle that is the
//!   condition of its start, as above. For any other the property is refused.
//!
//! Everything else is refused with its reason, never read as another property: the caller
//! lists the statement as unsupported, which leaves an `assert` or `cover` unchecked and an
//! `assume` not applied. Which edge the event is on, against the edge the model has a state
//! at, is a fact of the lift and is read later
//! ([`super::verify_auto::assumptions_off_the_model_edge`] and the row check beside it).
//!
//! | how the statement is written | read as |
//! |---|---|
//! | own event, or the event of a named property | as written |
//! | no event of its own | the procedural block's, else the default clocking's |
//! | `@(cb)`, a property declared in the clocking block `cb` | the event of `cb` |
//! | `@(posedge clk iff en)`, one cycle | started only with `en` |
//! | the same over several cycles, or reading `$past` and its family | refused |
//! | under `if` / `else` / `case` of `always @(posedge clk)` | started only on that branch |
//! | under `casez`, `casex`, `case … inside`, a pattern, a loop, `fork` | refused |
//! | in `initial`, `final`, `always_comb`, or after another timing control | refused |
//! | a condition on a variable the block assigns with `=` | refused |
//! | in a checker instantiated in procedural code | refused |

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::translate::SvaKind;
use crate::adapter::owner::mununu_limitation;

/// The default clocking in force where an assertion sits.
#[derive(Debug, Clone, Copy, Default)]
pub(super) enum DefaultClocking<'a> {
    #[default]
    None,
    /// The event of the clocking block.
    Event(&'a Value),
    /// `default clocking cb;` is not in slang's AST: with several clocking blocks in scope the
    /// AST does not say which is the default.
    NotSaid,
}

/// Where an assertion sits, beyond its instance.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Context<'a> {
    pub default_clocking: DefaultClocking<'a>,
    /// The enclosing `ProceduralBlock`. slang wraps an assertion written as a module item in an
    /// `always` with no event control, so every assertion has one.
    pub procedure: Option<&'a Value>,
    /// Inside a checker instantiated in procedural code: slang lists its assertions under the
    /// module, away from the statement that says when they run.
    pub procedural_checker: bool,
}

fn kind(n: &Value) -> &str {
    n.get("kind").and_then(Value::as_str).unwrap_or("")
}

/// The address of a `"<addr> <name>"` symbol reference.
fn addr_of(symbol: &str) -> Option<u64> {
    symbol.split(' ').next()?.parse().ok()
}

/// The default clocking a scope declares, else the one around it. A clocking block written
/// `default clocking … endclocking` carries `isDefault`. One made the default by name
/// (`default clocking cb;`) does not, and the statement that names it is not in the AST: a
/// statement with no event of its own is legal only under a default, so the only clocking
/// block in scope is it, and with more than one the AST does not say.
pub(super) fn scope_default_clocking<'a>(
    scope: &'a serde_json::Map<String, Value>,
    outer: DefaultClocking<'a>,
) -> DefaultClocking<'a> {
    let blocks: Vec<&Value> = scope
        .get("members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| {
            kind(m) == "ClockingBlock" && m.get("isGlobal").and_then(Value::as_bool) != Some(true)
        })
        .collect();
    let event = |b: &'a Value| match b.get("event") {
        Some(e) => DefaultClocking::Event(e),
        None => DefaultClocking::NotSaid,
    };
    if let Some(b) = blocks
        .iter()
        .find(|b| b.get("isDefault").and_then(Value::as_bool) == Some(true))
    {
        return event(b);
    }
    match (blocks.as_slice(), outer) {
        ([], outer) => outer,
        ([only], DefaultClocking::None) => event(only),
        _ => DefaultClocking::NotSaid,
    }
}

/// The clocking blocks of the design: the event of each, by the address of the block and by the
/// address of every property or sequence declared in it.
#[derive(Debug, Default)]
pub(super) struct ClockingBlocks {
    events: HashMap<u64, Value>,
    members: HashMap<u64, Value>,
}

impl ClockingBlocks {
    pub(super) fn collect(root: &Value) -> Self {
        fn walk(n: &Value, out: &mut ClockingBlocks) {
            match n {
                Value::Object(m) => {
                    if kind(n) == "ClockingBlock"
                        && let Some(event) = m.get("event")
                    {
                        if let Some(a) = m.get("addr").and_then(Value::as_u64) {
                            out.events.insert(a, event.clone());
                        }
                        for member in m
                            .get("members")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter(|x| matches!(kind(x), "Property" | "Sequence"))
                        {
                            if let Some(a) = member.get("addr").and_then(Value::as_u64) {
                                out.members.insert(a, event.clone());
                            }
                        }
                    }
                    m.values().for_each(|v| walk(v, out));
                }
                Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut out = Self::default();
        walk(root, &mut out);
        out
    }

    /// `spec` with every clocking block it names written out: `@(cb)` as the event of `cb`, and
    /// a property or sequence declared in `cb` under that event (§16.16: it has the clocking
    /// block's event as if written). Before the instances are inlined, which drops their names.
    pub(super) fn resolve(&self, spec: &Value) -> Value {
        if self.events.is_empty() {
            return spec.clone();
        }
        match spec {
            Value::Object(m) => {
                if kind(spec) == "SignalEvent"
                    && let Some(e) = m.get("expr")
                    && kind(e) == "ArbitrarySymbol"
                    && let Some(event) = e
                        .get("symbol")
                        .and_then(Value::as_str)
                        .and_then(addr_of)
                        .and_then(|a| self.events.get(&a))
                {
                    // `@(cb iff en)`: both conditions.
                    let mut event = event.clone();
                    if let Some(extra) = m.get("iff") {
                        let both = match event.get("iff") {
                            Some(own) => and(own.clone(), extra.clone()),
                            None => extra.clone(),
                        };
                        event["iff"] = both;
                    }
                    return event;
                }
                let mut out: serde_json::Map<String, Value> = m
                    .iter()
                    .map(|(k, v)| (k.clone(), self.resolve(v)))
                    .collect();
                if kind(spec) == "AssertionInstance"
                    && let Some(event) = m
                        .get("symbol")
                        .and_then(Value::as_str)
                        .and_then(addr_of)
                        .and_then(|a| self.members.get(&a))
                    && let Some(body) = out.remove("body")
                {
                    out.insert("body".into(), under_event(event.clone(), body));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(|v| self.resolve(v)).collect()),
            other => other.clone(),
        }
    }
}

fn under_event(event: Value, spec: Value) -> Value {
    json!({"kind": "Clocking", "clocking": event, "expr": spec})
}

fn not(e: Value) -> Value {
    json!({"kind": "UnaryOp", "op": "LogicalNot", "type": "logic", "operand": e})
}

fn binary(op: &str, a: Value, b: Value) -> Value {
    json!({"kind": "BinaryOp", "op": op, "type": "logic", "left": a, "right": b})
}

fn and(a: Value, b: Value) -> Value {
    binary("LogicalAnd", a, b)
}

/// One condition of the path to a statement: the expression, and whether it is true there.
#[derive(Debug, Clone)]
struct Literal {
    expr: Value,
    holds: bool,
}

impl Literal {
    fn value(&self) -> Value {
        if self.holds {
            self.expr.clone()
        } else {
            not(self.expr.clone())
        }
    }

    /// Does the condition hold `signal` at `level` (`rst_n`, `!rst_n`, `rst_n && en`)?
    fn holds_signal_at(&self, signal: u64, level: bool) -> bool {
        fn fixes(e: &Value, holds: bool, signal: u64, level: bool) -> bool {
            let part = |k: &str, holds| e.get(k).is_some_and(|x| fixes(x, holds, signal, level));
            let bit = matches!(
                e.get("type").and_then(Value::as_str),
                Some("logic" | "bit" | "reg")
            );
            match (kind(e), e.get("op").and_then(Value::as_str).unwrap_or("")) {
                ("UnaryOp", "LogicalNot") => part("operand", !holds),
                ("UnaryOp", "BitwiseNot") if bit => part("operand", !holds),
                ("BinaryOp", "LogicalAnd") if holds => part("left", true) || part("right", true),
                ("BinaryOp", "LogicalOr") if !holds => part("left", false) || part("right", false),
                _ => signal_addr(e) == Some(signal) && holds == level,
            }
        }
        fixes(&self.expr, self.holds, signal, level)
    }
}

/// The address of the one signal `e` names; `None` for an expression.
fn signal_addr(e: &Value) -> Option<u64> {
    matches!(kind(e), "NamedValue" | "HierarchicalValue")
        .then(|| e.get("symbol").and_then(Value::as_str).and_then(addr_of))?
}

/// The name of the signal `e`, for a message; `its condition` for an expression.
fn shown(e: &Value) -> String {
    e.get("symbol")
        .and_then(Value::as_str)
        .and_then(|s| s.split(' ').next_back())
        .map_or_else(|| "its condition".to_string(), |n| format!("`{n}`"))
}

/// What the rest of a procedural block does that decides when, and with what values, one of
/// its statements is reached.
#[derive(Default)]
struct Effects {
    /// A timing control, a `wait`, a `disable`, a jump, a `fork`: the statement is not reached
    /// in the cycle of the event, or not every time.
    interrupted: Option<String>,
    /// The variables written with a blocking assignment, a declaration or `++` (by address).
    blocking: HashSet<u64>,
    /// A task or function whose body the AST does not give.
    unread_call: Option<String>,
}

fn effects(
    node: &Value,
    subroutines: &HashMap<String, Value>,
    called: &mut HashSet<String>,
    out: &mut Effects,
) {
    fn written(n: &Value, out: &mut HashSet<u64>) {
        match n {
            Value::Object(m) => {
                if let Some(a) = signal_addr(n) {
                    out.insert(a);
                }
                m.values().for_each(|v| written(v, out));
            }
            Value::Array(a) => a.iter().for_each(|v| written(v, out)),
            _ => {}
        }
    }
    match node {
        Value::Object(m) => {
            let stop = |out: &mut Effects, what: &str| {
                out.interrupted.get_or_insert_with(|| what.to_string());
            };
            let op = m.get("op").and_then(Value::as_str).unwrap_or("");
            match kind(node) {
                // The assertion statements themselves: not effects (§16.14.6 leaves them out of
                // the search for a clock too).
                "ConcurrentAssertion" | "ImmediateAssertion" => return,
                "Timed" => stop(out, "another timing control"),
                "Wait" | "WaitFork" | "WaitOrder" => stop(out, "a `wait`"),
                "Disable" | "DisableFork" => stop(out, "a `disable`"),
                "ForeverLoop" => stop(out, "a `forever` loop"),
                "Block"
                    if m.get("blockKind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k != "Sequential") =>
                {
                    stop(out, "a `fork`")
                }
                "Assignment" if m.get("isNonBlocking").and_then(Value::as_bool) != Some(true) => {
                    if m.contains_key("timingControl") {
                        stop(out, "a delayed assignment");
                    }
                    if let Some(l) = m.get("left") {
                        written(l, &mut out.blocking);
                    }
                }
                "UnaryOp" if op.ends_with("increment") || op.ends_with("decrement") => {
                    if let Some(o) = m.get("operand") {
                        written(o, &mut out.blocking);
                    }
                }
                "VariableDeclaration" => {
                    out.blocking
                        .extend(m.get("symbol").and_then(Value::as_str).and_then(addr_of));
                }
                "Call" => {
                    let name = m.get("subroutine").and_then(Value::as_str).unwrap_or("");
                    if !name.starts_with('$') && called.insert(name.to_string()) {
                        let addr = name.split(' ').next().unwrap_or("");
                        match subroutines.get(addr).and_then(|s| s.get("body")) {
                            Some(body) => effects(body, subroutines, called, out),
                            None => {
                                out.unread_call.get_or_insert_with(|| {
                                    name.split(' ').next_back().unwrap_or("").to_string()
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
            m.values()
                .for_each(|v| effects(v, subroutines, called, out));
        }
        Value::Array(a) => a.iter().for_each(|v| effects(v, subroutines, called, out)),
        _ => {}
    }
}

/// The conditions on the way from `at` down to the statement `target` (the same JSON node).
/// `Ok(None)` when it is not under `at`; `Err` names a construct on the way whose condition is
/// not read.
fn path_to(at: &Value, target: &Value) -> Result<Option<Vec<Literal>>, String> {
    if std::ptr::eq(at, target) {
        return Ok(Some(Vec::new()));
    }
    let under = |n: Option<&Value>| match n {
        Some(n) => path_to(n, target),
        None => Ok(None),
    };
    let refused = |inside: Option<Vec<Literal>>, what: &str| match inside {
        Some(_) => Err(what.to_string()),
        None => Ok(None),
    };
    match kind(at) {
        "Block" => under(at.get("body")),
        "List" => {
            for s in at
                .get("list")
                .or_else(|| at.get("statements"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(p) = path_to(s, target)? {
                    return Ok(Some(p));
                }
            }
            Ok(None)
        }
        "Conditional" => {
            let conditions: Vec<&Value> = at
                .get("conditions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .collect();
            let pattern = conditions.is_empty()
                || conditions
                    .iter()
                    .any(|c| c.get("pattern").is_some() || c.get("expr").is_none());
            let all = conditions
                .iter()
                .filter_map(|c| c.get("expr").cloned())
                .reduce(and);
            for (branch, holds) in [("ifTrue", true), ("ifFalse", false)] {
                if let Some(mut p) = under(at.get(branch))? {
                    let Some(expr) = all.filter(|_| !pattern) else {
                        return Err("an `if` with a pattern (`matches`)".to_string());
                    };
                    p.insert(0, Literal { expr, holds });
                    return Ok(Some(p));
                }
            }
            Ok(None)
        }
        "Case" => {
            let selector = at.get("expr").cloned().unwrap_or(Value::Null);
            let mut earlier: Vec<Literal> = Vec::new();
            let mut found: Option<Vec<Literal>> = None;
            for item in at
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                // The first item whose expression matches is taken.
                let hit = item
                    .get("expressions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|e| binary("Equality", selector.clone(), e.clone()))
                    .reduce(|a, b| binary("LogicalOr", a, b));
                let inside = under(item.get("stmt"))?;
                let Some(hit) = hit else { continue };
                if let Some(mut p) = inside {
                    earlier.push(Literal {
                        expr: hit,
                        holds: true,
                    });
                    earlier.append(&mut p);
                    found = Some(std::mem::take(&mut earlier));
                    break;
                }
                earlier.push(Literal {
                    expr: hit,
                    holds: false,
                });
            }
            if found.is_none()
                && let Some(mut p) = under(at.get("defaultCase"))?
            {
                earlier.append(&mut p);
                found = Some(earlier);
            }
            if found.is_some() && at.get("condition").and_then(Value::as_str) != Some("Normal") {
                return Err("a `casez`, `casex`, `case … inside` or `case … matches`".to_string());
            }
            Ok(found)
        }
        // Any other statement that contains it: its condition is not read here.
        other => {
            let inside = match at {
                Value::Object(m) => {
                    let mut f = None;
                    for v in m.values() {
                        if let Some(p) = path_to(v, target)? {
                            f = Some(p);
                            break;
                        }
                    }
                    f
                }
                Value::Array(a) => {
                    for v in a {
                        if let Some(p) = path_to(v, target)? {
                            return Ok(Some(p));
                        }
                    }
                    None
                }
                _ => None,
            };
            let what = match other {
                "ForLoop" | "ForeachLoop" | "RepeatLoop" | "WhileLoop" | "DoWhileLoop"
                | "ForeverLoop" => "a loop",
                "Timed" => "another timing control",
                _ => "a statement mununu does not read",
            };
            refused(inside, what)
        }
    }
}

/// When a procedural block starts an attempt of one of its assertions.
#[derive(Debug, Default)]
struct Start {
    /// The event of the block the attempts are on, `iff` included; `None` for an assertion
    /// written as a module item.
    event: Option<Value>,
    /// The event is one the standard infers the assertion's clock from.
    infers_clock: bool,
    conditions: Vec<Literal>,
}

const PROCEDURAL_REMEDY: &str = "write the assertion as a module item with its condition in the \
     property: `assert property (@(posedge clk) en |-> …);`, `assume` the same way, and \
     `cover property (@(posedge clk) en && …);`";

/// Read the procedural block `procedure` for its statement `node`.
///
/// SOUNDNESS: exact for a block of the form `always @(E) S` with no other timing control: the
/// block reaches the statement in the cycle of `E`, and exactly when the conditions of the
/// branches it is under hold. The conditions are read as the property's signals are, at the
/// value before the edge. That is the value the block reads for a signal written with `<=` or
/// from outside, and not for one the block itself writes with `=`: refused. An event list with
/// an asynchronous reset runs the block at the reset's edge too, and an attempt started there
/// waits for the next clock edge (§16.14.6.1); it is read only when the statement is out of
/// reach at that edge (the reset branch) or is reached at every one. Test:
/// `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`.
fn start_of(
    node: &Value,
    procedure: &Value,
    own_event: Option<&Value>,
    subroutines: &HashMap<String, Value>,
) -> Result<Start, String> {
    let refuse = |what: String| Err(mununu_limitation(&what, Some(PROCEDURAL_REMEDY)));
    let block = procedure
        .get("procedureKind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let body = procedure.get("body").unwrap_or(&Value::Null);
    let keyword = match block {
        "Initial" => {
            return Err(mununu_limitation(
                "the statement is in an `initial` block, so it is evaluated once, from the first \
                 clock edge of the simulation, and the model starts after the reset phase",
                Some(
                    "write it as a module item to have it read at every clock edge, when that \
                     is what it means",
                ),
            ));
        }
        "Final" => "a `final` block",
        "AlwaysComb" => "an `always_comb` block",
        "AlwaysLatch" => "an `always_latch` block",
        _ => "",
    };
    if !keyword.is_empty() {
        return refuse(format!(
            "the statement is in {keyword}, which has no clock edge that says when an attempt \
             starts"
        ));
    }
    let (timing, body) = match kind(body) {
        "Timed" => (
            body.get("timing"),
            body.get("stmt")
                .or_else(|| body.get("body"))
                .or_else(|| body.get("statement"))
                .unwrap_or(&Value::Null),
        ),
        _ => (None, body),
    };
    let mut seen = Effects::default();
    effects(body, subroutines, &mut HashSet::new(), &mut seen);
    if let Some(what) = seen.interrupted {
        return refuse(format!(
            "the procedural block of the statement has {what}, so the block does not reach it in \
             the cycle of the block's event"
        ));
    }
    let conditions = match path_to(body, node) {
        Ok(Some(p)) => p,
        Ok(None) => return refuse("the statement was not found in its procedural block".into()),
        Err(what) => {
            return refuse(format!(
                "the statement is inside {what} of a procedural block, a condition mununu does \
                 not read"
            ));
        }
    };
    if let Some(name) = seen.unread_call.filter(|_| timing.is_some()) {
        return refuse(format!(
            "the procedural block of the statement calls `{name}`, whose body mununu could not \
             read"
        ));
    }
    let Some(timing) = timing else {
        if conditions.is_empty() {
            return Ok(Start::default());
        }
        return refuse(
            "the statement is under a condition in a procedural block with no event control".into(),
        );
    };
    for l in &conditions {
        if let Some(name) = reads_any(&l.expr, &seen.blocking) {
            return refuse(format!(
                "the statement is under a condition on `{name}`, which its procedural block \
                 writes with `=`: the block reads the new value, and a property is read on the \
                 values before the clock edge"
            ));
        }
    }

    // Which event of the block is the clock.
    let events: Vec<&Value> = match kind(timing) {
        "SignalEvent" => vec![timing],
        "EventList" => timing
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect(),
        _ => Vec::new(),
    };
    let mut read_in_body = HashSet::new();
    signals_outside_assertions(body, &mut read_in_body);
    let edge = |e: &Value| {
        matches!(
            e.get("edge").and_then(Value::as_str),
            Some("PosEdge" | "NegEdge")
        )
    };
    // §16.14.6: the one edge whose signal the block does not read elsewhere.
    let candidates: Vec<usize> = (0..events.len())
        .filter(|i| {
            let mut own = HashSet::new();
            signals_outside_assertions(events[*i].get("expr").unwrap_or(&Value::Null), &mut own);
            edge(events[*i]) && own.is_disjoint(&read_in_body)
        })
        .collect();
    let inferred = match candidates.as_slice() {
        [only] => Some(*only),
        _ => None,
    };
    let as_own = own_event.and_then(|own| {
        let own = (own.get("expr").and_then(signal_addr)?, own.get("edge"));
        events.iter().position(|e| {
            e.get("expr").and_then(signal_addr) == Some(own.0) && e.get("edge") == own.1
        })
    });
    let clock = match (as_own, inferred, events.as_slice()) {
        (Some(i), _, _) | (None, Some(i), _) => i,
        (None, None, [_]) => 0,
        _ => {
            return refuse(
                "the event control of the procedural block of the statement does not say which \
                 clock starts an attempt"
                    .into(),
            );
        }
    };
    if !conditions.is_empty() {
        for (i, other) in events.iter().enumerate() {
            if i == clock {
                continue;
            }
            // The level the other signal has just after its edge: the statement must be out of
            // reach there.
            let after = other.get("edge").and_then(Value::as_str) == Some("PosEdge");
            let out_of_reach = edge(other)
                && other
                    .get("expr")
                    .and_then(signal_addr)
                    .is_some_and(|a| conditions.iter().any(|l| l.holds_signal_at(a, !after)));
            if !out_of_reach {
                return refuse(format!(
                    "the procedural block of the statement also runs on an edge of {}, and the \
                     statement can be reached there: such an attempt waits for the next clock \
                     edge, which mununu does not read",
                    other.get("expr").map_or_else(|| "a signal".into(), shown)
                ));
            }
        }
    }
    Ok(Start {
        event: Some(events[clock].clone()),
        infers_clock: inferred == Some(clock),
        conditions,
    })
}

/// The first signal of `vars` that `e` reads, by name.
fn reads_any(e: &Value, vars: &HashSet<u64>) -> Option<String> {
    match e {
        Value::Object(m) => {
            if signal_addr(e).is_some_and(|a| vars.contains(&a)) {
                return e
                    .get("symbol")
                    .and_then(Value::as_str)
                    .and_then(|s| s.split(' ').next_back())
                    .map(str::to_string);
            }
            m.values().find_map(|v| reads_any(v, vars))
        }
        Value::Array(a) => a.iter().find_map(|v| reads_any(v, vars)),
        _ => None,
    }
}

fn signals_outside_assertions(n: &Value, out: &mut HashSet<u64>) {
    match n {
        Value::Object(m) => {
            if matches!(kind(n), "ConcurrentAssertion" | "ImmediateAssertion") {
                return;
            }
            out.extend(signal_addr(n));
            m.values().for_each(|v| signals_outside_assertions(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| signals_outside_assertions(v, out)),
        _ => {}
    }
}

/// The leading clocking event of a property: the innermost one above its first cycle, through a
/// `disable iff`. `None` when it has none.
fn leading_event(spec: &Value) -> Option<&Value> {
    match kind(spec) {
        "Clocking" => spec
            .get("expr")
            .and_then(leading_event)
            .or_else(|| spec.get("clocking")),
        "DisableIff" => leading_event(spec.get("expr")?),
        _ => None,
    }
}

fn has(n: &Value, found: &dyn Fn(&Value) -> bool) -> bool {
    found(n)
        || match n {
            Value::Object(m) => m.values().any(|v| has(v, found)),
            Value::Array(a) => a.iter().any(|v| has(v, found)),
            _ => false,
        }
}

/// Does `n` read a value of an earlier tick of its clock (`$past` and the functions made of it)?
fn reads_an_earlier_tick(n: &Value) -> bool {
    has(n, &|n| {
        kind(n) == "Call"
            && n.get("subroutine")
                .and_then(Value::as_str)
                .is_some_and(|s| {
                    s.starts_with('$')
                        && !matches!(
                            s,
                            "$sampled"
                                | "$isunknown"
                                | "$onehot"
                                | "$onehot0"
                                | "$countones"
                                | "$countbits"
                                | "$signed"
                                | "$unsigned"
                                | "$bits"
                                | "$clog2"
                        )
                })
    })
}

/// The property below its leading clocking events and its `disable iff`.
fn below_the_clock(spec: &Value) -> &Value {
    match (kind(spec), spec.get("expr")) {
        ("Clocking" | "DisableIff", Some(inner)) => below_the_clock(inner),
        _ => spec,
    }
}

/// `spec` with the events inside it that are its leading event again dropped: `@(posedge clk)
/// a |=> @(posedge clk) b` is on one clock. `Err` names an event that is another one, inside a
/// sequence or an implication.
///
/// SOUNDNESS: exact: the same edge of the same signal is the same ticks (an `iff` on either was
/// refused before). Two events are the same only when both are one edge of one named signal.
/// Test: `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`.
fn on_one_clock(spec: Value, lead: &Value) -> Result<Value, String> {
    fn same(a: &Value, b: &Value) -> bool {
        let signal = |e: &Value| e.get("expr").and_then(signal_addr);
        kind(a) == "SignalEvent"
            && kind(b) == "SignalEvent"
            && a.get("edge") == b.get("edge")
            && signal(a).is_some()
            && signal(a) == signal(b)
    }
    fn drop_same(n: &Value, lead: &Value) -> Value {
        match n {
            Value::Object(m) => {
                if kind(n) == "Clocking"
                    && n.get("clocking").is_some_and(|c| same(c, lead))
                    && let Some(inner) = n.get("expr")
                {
                    return drop_same(inner, lead);
                }
                Value::Object(
                    m.iter()
                        .map(|(k, v)| (k.clone(), drop_same(v, lead)))
                        .collect(),
                )
            }
            Value::Array(a) => Value::Array(a.iter().map(|v| drop_same(v, lead)).collect()),
            other => other.clone(),
        }
    }
    /// A clocking event left below an operator other than a property `and`, whose parts each
    /// have a clock of their own.
    fn another(n: &Value) -> bool {
        let is_and = kind(n) == "Binary" && n.get("op").and_then(Value::as_str) == Some("And");
        match kind(n) {
            "Clocking" | "DisableIff" => n.get("expr").is_some_and(another),
            _ if is_and => ["left", "right"]
                .iter()
                .any(|k| n.get(k).is_some_and(another)),
            _ => has(n, &|x| kind(x) == "Clocking"),
        }
    }
    let mut spec = spec;
    if matches!(kind(&spec), "Clocking" | "DisableIff") {
        let inner = spec.get("expr").cloned().unwrap_or(Value::Null);
        spec["expr"] = on_one_clock(inner, lead)?;
        return Ok(spec);
    }
    let spec = drop_same(&spec, lead);
    if another(&spec) {
        return Err(mununu_limitation(
            "the property is on more than one clocking event (another `@(…)` inside a sequence \
             or an implication)",
            Some("a property on one clocking event is read"),
        ));
    }
    Ok(spec)
}

/// Is the property decided in the cycle its attempt starts in? A clocking event inside it is
/// another clock, or the same one without the `iff`: no.
fn one_cycle(spec: &Value) -> bool {
    let at = |k: &str| spec.get(k).is_some_and(one_cycle);
    match kind(spec) {
        "Simple" => spec.get("repetition").is_none(),
        "Binary" => {
            matches!(
                spec.get("op").and_then(Value::as_str),
                Some("OverlappedImplication" | "And" | "Or")
            ) && at("left")
                && at("right")
        }
        _ => false,
    }
}

/// `spec` whose attempts start only where `condition` holds.
///
/// SOUNDNESS: `C |-> P` for an `assert` or `assume`, with `C` joined to the first boolean of an
/// antecedent the property already has (`C |-> (a |=> b)` is `(C && a) |=> b`); `C` and the
/// first boolean for a `cover`, where an attempt that does not start is no hit. Both are exact:
/// `C` is read in the attempt's first cycle and nowhere else. A `disable iff` stays outside, on
/// the whole attempt. A shape with no first boolean to join is refused. Tests:
/// `x1512_the_condition_is_read_in_the_first_cycle_only`,
/// `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`.
fn started_only_when(spec: Value, condition: &Value, cover: bool) -> Result<Value, String> {
    let refused = || {
        Err(mununu_limitation(
            "the statement is evaluated only under a condition (an `iff` on its clock, or the \
             procedural code it is in), and its first cycle is not one the condition can be \
             joined to",
            Some(PROCEDURAL_REMEDY),
        ))
    };
    /// `c` joined to the first cycle of a sequence.
    fn sequence(mut s: Value, c: &Value) -> Option<Value> {
        match kind(&s) {
            "Simple" if s.get("repetition").is_none() => {
                let e = s.get("expr")?.clone();
                s["expr"] = and(c.clone(), e);
                Some(s)
            }
            "SequenceConcat" => {
                let elements = s.get_mut("elements")?.as_array_mut()?;
                let first = elements.first_mut()?;
                let delay = |k: &str| first.get(k).and_then(Value::as_u64);
                match (delay("min")?, delay("max")) {
                    (0, Some(0)) => {
                        let inner = first.get("sequence")?.clone();
                        first["sequence"] = sequence(inner, c)?;
                    }
                    // `##k s`: the condition is a cycle of its own before the delay.
                    (min, _) if min > 0 => elements.insert(
                        0,
                        json!({"sequence": {"kind": "Simple", "expr": c}, "min": 0, "max": 0}),
                    ),
                    _ => return None,
                }
                Some(s)
            }
            "Binary" if s.get("op").and_then(Value::as_str) == Some("Or") => {
                s["left"] = sequence(s.get("left")?.clone(), c)?;
                s["right"] = sequence(s.get("right")?.clone(), c)?;
                Some(s)
            }
            _ => None,
        }
    }
    let part = |k: &str| spec.get(k).cloned().unwrap_or(Value::Null);
    let op = spec.get("op").and_then(Value::as_str).unwrap_or("");
    let mut out = spec.clone();
    match kind(&spec) {
        "Clocking" | "DisableIff" => {
            out["expr"] = started_only_when(part("expr"), condition, cover)?;
            Ok(out)
        }
        _ if cover => match sequence(spec, condition) {
            Some(s) => Ok(s),
            None => refused(),
        },
        "Binary" if op == "And" => {
            out["left"] = started_only_when(part("left"), condition, cover)?;
            out["right"] = started_only_when(part("right"), condition, cover)?;
            Ok(out)
        }
        "Binary" if matches!(op, "OverlappedImplication" | "NonOverlappedImplication") => {
            match sequence(part("left"), condition) {
                Some(left) => {
                    out["left"] = left;
                    Ok(out)
                }
                None => refused(),
            }
        }
        _ => Ok(json!({
            "kind": "Binary",
            "op": "OverlappedImplication",
            "left": {"kind": "Simple", "expr": condition},
            "right": spec,
        })),
    }
}

/// `event` without its `iff`, and the `iff`.
fn split_iff(event: &Value) -> (Value, Option<Value>) {
    let mut plain = event.clone();
    let iff = plain.as_object_mut().and_then(|m| m.remove("iff"));
    (plain, iff)
}

/// The property of `node` with everything that says when it is evaluated written into it.
///
/// `spec` is its `propertySpec` with the instances inlined and the scope's `default disable iff`
/// applied. The result has a leading clocking event with no `iff`; `Err` is the reason the
/// statement is not read. See the module documentation for the cases.
pub(super) fn with_clock_and_condition(
    spec: Value,
    node: &Value,
    kind_of: SvaKind,
    at: &Context<'_>,
    subroutines: &HashMap<String, Value>,
) -> Result<Value, String> {
    if at.procedural_checker {
        return Err(mununu_limitation(
            "the statement is in a checker instantiated in procedural code, and when its \
             attempts start depends on that code",
            Some("instantiate the checker as a module item"),
        ));
    }
    let own = leading_event(&spec).cloned();
    let start = match at.procedure {
        Some(p) => start_of(node, p, own.as_ref(), subroutines)?,
        None => Start::default(),
    };
    // What the block hands the attempt when it starts it, and not the value at each cycle: a
    // variable of its own, and `const'(x)`, which slang writes as a conversion to the same type.
    if start.event.is_some() {
        let name = reads_any(&spec, &variables_of(at.procedure));
        let frozen = !one_cycle(below_the_clock(&spec)) && has(&spec, &is_const_cast);
        if name.is_some() || frozen {
            return Err(mununu_limitation(
                &format!(
                    "the property reads {}, whose value is taken once, when the procedural \
                     block starts the attempt",
                    name.map_or_else(
                        || "a cast to the type the expression already has (`const'(…)`)".into(),
                        |n| format!("`{n}`, a variable of its procedural block")
                    )
                ),
                Some("write the property over the signals of the module, with no such cast"),
            ));
        }
    }

    let mut conditions: Vec<Value> = start.conditions.iter().map(Literal::value).collect();
    let clocked = has(&spec, &|n| kind(n) == "Clocking");
    let mut spec = spec;
    // Whether the block's event is the property's own leading event.
    let mut on_the_block = false;
    match (&own, &start.event) {
        // Its own clock, in a clocked block: the block starts an attempt, so its event must be
        // one the model has a state at as well, and its `iff` is a condition of the start.
        (Some(_), Some(event)) => {
            let (plain, iff) = split_iff(event);
            conditions.extend(iff);
            spec = under_event(plain, spec);
        }
        (Some(_), None) => {}
        (None, Some(event)) if start.infers_clock => {
            on_the_block = true;
            spec = under_event(event.clone(), spec);
        }
        (None, block) => match at.default_clocking {
            DefaultClocking::Event(default) => {
                spec = under_event(default.clone(), spec);
                if let Some(event) = block {
                    let (plain, iff) = split_iff(event);
                    conditions.extend(iff);
                    spec = under_event(plain, spec);
                }
            }
            // `(@(posedge clk) a) and (@(posedge clk) b)`: each part has its own.
            _ if clocked => {}
            DefaultClocking::NotSaid => {
                return Err(mununu_limitation(
                    "the statement has no clocking event of its own and several clocking blocks \
                     are in scope: the front end does not say which is the default",
                    Some("write the event in the statement (`@(posedge clk)`)"),
                ));
            }
            DefaultClocking::None => {
                return Err(
                    "the statement has no clocking event: none is written, its scope \
                            has no default clocking and its procedural block gives none. Write \
                            the event in the statement (`@(posedge clk)`)"
                        .to_string(),
                );
            }
        },
    }

    // The `iff` of the leading event; any other is refused.
    let (mut spec, gate) = strip_leading_iff(spec);
    if has(&spec, &|n| {
        matches!(kind(n), "SignalEvent") && n.get("iff").is_some()
    }) {
        return Err(mununu_limitation(
            "a clocking event inside the property, or one of an event list, has an `iff`: its \
             parts are then on different ticks",
            Some("use one clocking event for the whole property"),
        ));
    }
    if let Some(gate) = gate {
        let condition = shown(&gate);
        // SOUNDNESS: under `iff` the next tick is the next one with the condition true, and
        // `$past` is the last. A property of one cycle reads neither, so the condition of its
        // start is all the `iff` says; every other is refused, not read on the plain clock.
        // Test: `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`.
        if !one_cycle(below_the_clock(&spec))
            || reads_an_earlier_tick(&spec)
            || conditions.iter().any(reads_an_earlier_tick)
        {
            return Err(mununu_limitation(
                &format!(
                    "the clock of the statement ticks only with {condition} true (`iff`), and \
                     the property spans several cycles or reads `$past`, `$rose` or `$stable`: \
                     its cycles are those ticks, not the clock's"
                ),
                Some(
                    "a property of one cycle under `iff` is read, and so is one on the plain \
                     clock with the condition written in it, which counts every clock cycle",
                ),
            ));
        }
        // An attempt the block starts in a cycle with the `iff` false waits for the next tick
        // (§16.14.6.1), so the block's conditions are then of an earlier cycle.
        if !on_the_block && !conditions.is_empty() {
            return Err(mununu_limitation(
                &format!(
                    "the statement is started by procedural code and its own clock ticks only \
                     with {condition} true (`iff`): an attempt waits for that tick, after the \
                     cycle whose conditions started it"
                ),
                Some(PROCEDURAL_REMEDY),
            ));
        }
        conditions.push(gate);
    }
    let lead = leading_event(&spec).cloned().unwrap_or(Value::Null);
    spec = on_one_clock(spec, &lead)?;
    if let Some(c) = conditions.into_iter().reduce(and) {
        spec = started_only_when(spec, &c, kind_of == SvaKind::Cover)?;
    }
    Ok(spec)
}

/// The leading chain of `spec` without the `iff` of its innermost event, and that `iff`.
fn strip_leading_iff(mut spec: Value) -> (Value, Option<Value>) {
    let inner_leads = match kind(&spec) {
        "Clocking" => spec.get("expr").and_then(leading_event).is_some(),
        "DisableIff" => true,
        _ => return (spec, None),
    };
    if inner_leads {
        let (inner, gate) = strip_leading_iff(spec.get("expr").cloned().unwrap_or(Value::Null));
        spec["expr"] = inner;
        return (spec, gate);
    }
    let (plain, gate) = split_iff(spec.get("clocking").unwrap_or(&Value::Null));
    spec["clocking"] = plain;
    (spec, gate)
}

/// The variables declared inside the procedural block (by address).
fn variables_of(procedure: Option<&Value>) -> HashSet<u64> {
    fn declared(n: &Value, out: &mut HashSet<u64>) {
        match n {
            Value::Object(m) => {
                if kind(n) == "VariableDeclaration" {
                    out.extend(m.get("symbol").and_then(Value::as_str).and_then(addr_of));
                }
                m.values().for_each(|v| declared(v, out));
            }
            Value::Array(a) => a.iter().for_each(|v| declared(v, out)),
            _ => {}
        }
    }
    let mut vars = HashSet::new();
    if let Some(p) = procedure {
        declared(p, &mut vars);
    }
    vars
}

/// A conversion of an expression to the type it already has: how slang writes `const'(x)`. A
/// literal's own conversions are not one.
fn is_const_cast(n: &Value) -> bool {
    kind(n) == "Conversion"
        && n.get("constant").is_none()
        && n.get("operand")
            .is_some_and(|o| o.get("type").is_some() && o.get("type") == n.get("type"))
}

#[cfg(test)]
mod tests {
    use crate::adapter::slang::translate::translate_ast_json;

    /// mununu#1512 — every way slang gives a clocking event or a condition to a concurrent
    /// statement, over slang's own output for `testdata/sva_clock_forms.sv` (slang 11.0.448,
    /// `slang --ast-json - --quiet --single-unit`): each is carried, with the event the lift
    /// compares with the model's edge, or refused with its reason. The label of every statement
    /// of the source is in one of the two tables, so a form added to the source needs a row.
    #[test]
    fn x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused() {
        type Carried = (&'static str, &'static [&'static str], &'static str);
        #[rustfmt::skip]
        let carried: &[Carried] = &[
        // (label, clocking events, formula). A row on an event is read only if the model steps on it.
            ("own_pos", &["@(posedge clk)"], "nu X. ((a) && [] X)"),
            ("own_neg", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("own_both", &["@(edge clk)"], "nu X. ((a) && [] X)"),
            ("own_level", &["@(clk)"], "nu X. ((a) && [] X)"),
            ("own_list", &["an event list"], "nu X. ((a) && [] X)"),
            ("own_data", &["@(posedge en)"], "nu X. ((a) && [] X)"),
            ("own_expr", &["@(posedge …)"], "nu X. ((a) && [] X)"),
            ("own_other", &["@(posedge clk2)"], "nu X. ((a) && [] X)"),
            ("own_macro", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("own_named", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("own_named_iff", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("own_named_plain", &["@(posedge clk)"], "nu X. (((!(a) || [] b)) && [] X)"),
            ("own_named_event", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("own_restrict", &["@(posedge clk)"], "nu X. ((a) && [] X)"),
            ("iff_one", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("iff_impl", &["@(posedge clk)"], "nu X. (((!((en && a)) || b)) && [] X)"),
            ("iff_assume", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("iff_cover", &["@(posedge clk)"], "mu X. (((en && a)) || <> X)"),
            ("same_clock", &["@(posedge clk)"], "nu X. (((!(a) || [] b)) && [] X)"),
            ("seq_same", &["@(posedge clk)"], "nu X. (((!(a) || [] (!(b) || b))) && [] X)"),
            ("covers_seq", &["@(negedge clk)"], "mu X. (((a && <> b)) || <> X)"),
            ("proc_plain", &["@(posedge clk)"], "nu X. ((a) && [] X)"),
            ("proc_own", &["@(posedge clk)"], "nu X. (((!(a) || [] b)) && [] X)"),
            ("proc_else", &["@(posedge clk)"], "nu X. (((!((!(en))) || a)) && [] X)"),
            ("proc_if", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("proc_next", &["@(posedge clk)"], "nu X. (((!((en && a)) || [] b)) && [] X)"),
            ("proc_seq", &["@(posedge clk)"], "nu X. (((!((en && a)) || [] (!(b) || c))) && [] X)"),
            ("proc_delay", &["@(posedge clk)"], "nu X. (((!(en) || [] b)) && [] X)"),
            ("proc_live", &["@(posedge clk)"], "nu X. (((!(en) || (mu Y. (b || [] Y)))) && [] X)"),
            ("proc_until", &["@(posedge clk)"], "nu X. (((!(en) || (nu Z. ((b || a) && (b || [] Z))))) && [] X)"),
            ("proc_cover", &["@(posedge clk)"], "mu X. (((en && a)) || <> X)"),
            ("proc_cover_seq", &["@(posedge clk)"], "mu X. ((((en && a) && <> b)) || <> X)"),
            ("proc_assume_next", &["@(posedge clk)"], "nu X. (((!((en && a)) || [] b)) && [] X)"),
            ("proc_nested", &["@(posedge clk)"], "nu X. (((!((en && c)) || a)) && [] X)"),
            ("proc_default", &["@(posedge clk)"], "nu X. (((!(((!((s == 1))) && (!(((s == 2) || (s == 3)))))) || a)) && [] X)"),
            ("proc_case", &["@(posedge clk)"], "nu X. (((!((s == 1)) || a)) && [] X)"),
            ("proc_case_two", &["@(posedge clk)"], "nu X. (((!(((!((s == 1))) && ((s == 2) || (s == 3)))) || a)) && [] X)"),
            ("proc_iff", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("proc_iff_own", &["@(posedge clk)"], "nu X. (((!((en && a)) || [] b)) && [] X)"),
            ("proc_neg", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("proc_neg_own", &["@(negedge clk)", "@(posedge clk)"], "nu X. ((a) && [] X)"),
            ("proc_reset", &["@(posedge clk)"], "nu X. (((!((!((!(rst_n))))) || a)) && [] X)"),
            ("proc_reset_if", &["@(posedge clk)"], "nu X. (((!((((!((!(rst_n)))) && en) && a)) || [] b)) && [] X)"),
            ("chk_in", &["@(posedge clk)"], "nu X. ((a) && [] X)"),
            ("def_iff", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("def_own", &["@(posedge clk)"], "nu X. (((!(a) || [] b)) && [] X)"),
            ("def_nested", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
            ("def_block", &["@(posedge clk)"], "nu X. (((!(a) || [] b)) && [] X)"),
            ("named_default", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("cb_property", &["@(negedge clk)"], "nu X. (((!(a))) && [] X)"),
            ("cb_event", &["@(negedge clk)"], "nu X. ((a) && [] X)"),
            ("bound_iff", &["@(posedge clk)"], "nu X. (((!(en) || a)) && [] X)"),
        ];
        #[rustfmt::skip]
        let refused: &[(&str, &str)] = &[
            ("iff_next", "ticks only with `en` true"),
            ("iff_delay", "ticks only with `en` true"),
            ("iff_past", "ticks only with `en` true"),
            ("iff_rose", "ticks only with `en` true"),
            ("iff_live", "ticks only with `en` true"),
            ("iff_cover_seq", "ticks only with `en` true"),
            ("iff_ungated", "ticks only with `en` true"),
            ("proc_iff_next", "ticks only with `en` true"),
            ("def_iff_seq", "ticks only with `en` true"),
            ("iff_inside", "has an `iff`: its parts are"),
            ("two_clocks", "more than one clocking event"),
            ("two_edges", "more than one clocking event"),
            ("seq_clock", "more than one clocking event"),
            ("past_gate", "not a gated or clocked `$past`"),
            ("past_clock", "not a gated or clocked `$past`"),
            ("proc_cover_impl", "its first cycle is not one"),
            ("proc_rep", "its first cycle is not one"),
            ("proc_own_iff", "an attempt waits for that tick"),
            ("proc_casez", "inside a `casez`"),
            ("proc_loop", "inside a loop"),
            ("proc_frozen", "`const'(…)`"),
            ("proc_reset_open", "also runs on an edge of `rst_n`"),
            ("proc_blocking", "a condition on `var_b`"),
            ("proc_local", "reads `loc`, a variable of its procedural block"),
            ("proc_delayed", "has another timing control"),
            ("proc_comb", "an `always_comb` block"),
            ("proc_initial", "in an `initial` block"),
            ("proc_forever", "in an `initial` block"),
            ("chk_in", "a checker instantiated in procedural code"),
            ("two_blocks", "several clocking blocks are in scope"),
        ];
        let report = translate_ast_json(include_str!("testdata/sva_clock_forms.ast.json"))
            .expect("the fixture parses");
        let label = |l: &Option<String>| l.clone().expect("every statement has a label");
        for (name, events, formula) in carried {
            let t = report
                .translated
                .iter()
                .find(|t| t.label.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is not carried: {:?}", report.unsupported));
            assert_eq!(&t.formula, formula, "{name}");
            assert_eq!(&report.events_as_written(&t.name), events, "{name}");
        }
        for (name, reason) in refused {
            let u = report
                .unsupported
                .iter()
                .find(|u| u.label.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is not refused"));
            assert!(u.reason.contains(reason), "{name}: {}", u.reason);
            assert!(u.kind.is_some(), "{name}");
        }
        // The form of a disable is `x1281_`'s to pin; here, that both guards are in the formula.
        for name in ["iff_dis", "proc_dis"] {
            let t = report
                .translated
                .iter()
                .find(|t| t.label.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is not carried"));
            assert!(
                t.formula.contains("rst_n") && t.formula.contains("en"),
                "{name}"
            );
        }
        let mut listed: Vec<String> = carried
            .iter()
            .map(|c| c.0)
            .chain(refused.iter().map(|r| r.0))
            .chain(["iff_dis", "proc_dis"])
            .map(str::to_string)
            .collect();
        let mut found: Vec<String> = report
            .translated
            .iter()
            .map(|t| label(&t.label))
            .chain(report.unsupported.iter().map(|u| label(&u.label)))
            .collect();
        listed.sort();
        found.sort();
        assert_eq!(
            listed, found,
            "the tables and the fixture list the same statements"
        );
        assert_eq!(
            report.restricts.len(),
            1,
            "`restrict` is told from `assume`"
        );
    }
}

//! mununu#1553 — a register that an asynchronous reset writes and no reachable synchronous branch
//! does (`if (!rst_n) un <= 0; else if (HAS_UNLOCK && cmd) un <= 1;` with `HAS_UNLOCK` 0).
//!
//! The yosys-slang plugin before its release 2026-10-29 (sv-elab PR #397) built
//! the registers of such a process from its synchronous branch alone. A bit only the reset
//! writes got no cell: its net became `x`, or the constant of its declaration initializer. The
//! reset value is nowhere in what `read_slang` leaves, so no pass and no engine can find it, and
//! the register was read as a fresh free value at every step (or as its initializer for ever): a
//! wrong `holds` and a wrong `violated`, with a note that blamed the design for an `x` it does
//! not write. mununu#1318 is the same loss on a partial write.
//!
//! What this module does, once per lift and for every verb (both lifts call it):
//!
//! 1. asks the plugin in use whether it has the defect, with a two-line design
//!    ([`plugin_loses_reset_only_registers`]); on a plugin that lifts that design right nothing
//!    else here runs;
//! 2. reads from slang's AST which variables each asynchronous reset writes
//!    ([`reset_branches`]) and finds those whose net has no register in the snapshot ([`lost`]);
//! 3. gives the lift the same design with the hold written out ([`ResetBranch::hold`]): the
//!    synchronous branch starts with a copy of the reset branch in which every assignment
//!    assigns the target to itself. That is what the language says the branch does to a target
//!    it does not assign, and a later assignment of the branch replaces it, so the text has the
//!    same behaviour and the plugin sees a driver;
//! 4. refuses the design, by the register's name, when the hold cannot be written with certainty
//!    (the text is in an include file or in a macro, the reset branch calls a task, …).
//!
//! SOUNDNESS: nothing here concludes from a net being `x`. An `x` the design writes, and a net
//! nothing drives, are on no list of step 2 and keep their reading. Pinned by
//! `x1553_every_register_shape_the_plugin_loses_is_named_and_no_other`.
#![deny(clippy::unwrap_used)]

use super::*;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

/// The variables one asynchronous reset branch writes, and how to write their hold.
#[derive(Debug, Clone)]
pub(super) struct ResetBranch {
    /// Their paths under the top, the indices of generate and instance arrays left out
    /// ([`without_indices`]): one text is one process in every iteration.
    targets: BTreeSet<String>,
    /// The edit that writes the hold, or why it cannot be written.
    hold: Result<Hold, &'static str>,
}

/// Two insertions in one source: `before` at `start`, `end` at `end`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hold {
    file: String,
    start: usize,
    end: usize,
    before: String,
}

/// A design rewritten so that the plugin keeps its registers.
pub(super) struct Repaired {
    pub(super) content: String,
    pub(super) yopts: YosysOptions,
    /// The registers the plugin had lost, as the snapshot names them.
    pub(super) registers: Vec<String>,
    branches: Vec<ResetBranch>,
}

/// The start of the `lift-retry` reason this module writes; `lift_decisions::lift_retry_note`
/// words its detail from it.
pub(crate) const HOLD_WRITTEN: &str = "the yosys-slang plugin drops a register that only its \
                                       asynchronous reset writes";

/// The reason of the second lift, for the `lift-retry` note.
pub(super) fn retry_reason(registers: &[String]) -> String {
    format!(
        "{HOLD_WRITTEN} ({}); the lift succeeded with the hold of each one written out",
        registers.join(", ")
    )
}

/// The design to lift instead of `content`, when the plugin in use lost a register of it; `None`
/// when nothing was lost. `hier_json` is the snapshot of the lift of `content`. An error names
/// the registers the plugin lost and mununu cannot restore.
pub(super) fn repair(
    content: &str,
    yopts: &YosysOptions,
    hier_json: &str,
) -> Result<Option<Repaired>, AdapterError> {
    if yopts.frontend != SvFrontend::Slang || !plugin_loses_reset_only_registers()? {
        return Ok(None);
    }
    let tmp = TempDir::new("mununu-reset-only")?;
    let plan = plan_lift(content, yopts, tmp.path())?;
    stage_lift(&plan)?;
    // The sources as staged, by the name the script gives them; the techmap is the last entry.
    let sources: Vec<(String, String)> = plan
        .staged
        .iter()
        .take(1 + yopts.additional_sources.len())
        .map(|(p, text)| {
            let rel = p.strip_prefix(tmp.path()).unwrap_or(p);
            (rel.to_string_lossy().into_owned(), text.clone())
        })
        .collect();
    let ast = design_ast(&plan, tmp.path())?;
    repair_from(&ast, &sources, yopts, hier_json)
}

/// [`repair`] on the AST and the snapshot, with no tool.
fn repair_from(
    ast: &str,
    sources: &[(String, String)],
    yopts: &YosysOptions,
    hier_json: &str,
) -> Result<Option<Repaired>, AdapterError> {
    let branches = reset_branches(ast, sources)?;
    let mut registers = BTreeSet::new();
    let mut no_hold: BTreeSet<String> = BTreeSet::new();
    let mut why = "";
    let mut holds: Vec<&Hold> = Vec::new();
    for b in &branches {
        let gone = lost(hier_json, &b.targets);
        if gone.is_empty() {
            continue;
        }
        match &b.hold {
            Ok(h) => {
                if !holds.contains(&h) {
                    holds.push(h);
                }
            }
            Err(reason) => {
                no_hold.extend(gone.iter().cloned());
                why = reason;
            }
        }
        registers.extend(gone);
    }
    if !no_hold.is_empty() {
        return Err(refusal(&no_hold.into_iter().collect::<Vec<_>>(), why));
    }
    if registers.is_empty() {
        return Ok(None);
    }
    let mut texts: Vec<String> = sources.iter().map(|(_, t)| t.clone()).collect();
    // From the end of each file, so an insertion moves no offset still to be used.
    holds.sort_by_key(|h| std::cmp::Reverse(h.start));
    for h in holds {
        if let Some(i) = sources.iter().position(|(name, _)| *name == h.file) {
            texts[i].insert_str(h.end, " end ");
            texts[i].insert_str(h.start, &h.before);
        }
    }
    let mut texts = texts.into_iter();
    let content = texts.next().unwrap_or_default();
    let mut yopts = yopts.clone();
    for ((_, src), text) in yopts.additional_sources.iter_mut().zip(texts) {
        *src = text;
    }
    Ok(Some(Repaired {
        content,
        yopts,
        registers: registers.into_iter().collect(),
        branches,
    }))
}

impl Repaired {
    /// Whether the lift of the repaired design (`hier_json` is its snapshot) has a register for
    /// every target that had lost it: the repair is checked, not assumed.
    pub(super) fn check(&self, hier_json: &str) -> Result<(), AdapterError> {
        let still: Vec<String> = self
            .branches
            .iter()
            .flat_map(|b| lost(hier_json, &b.targets))
            .filter(|name| self.registers.contains(name) && !has_a_register(hier_json, name))
            .collect();
        if still.is_empty() {
            Ok(())
        } else {
            Err(refusal(
                &still,
                "the plugin lost it again with the hold written out",
            ))
        }
    }

    /// The error of the second lift, in the words of what was lost: a text mununu wrote is not
    /// something the user can correct.
    pub(super) fn lift_error(&self, e: AdapterError) -> AdapterError {
        if e.kind != AdapterErrorKind::ParseError {
            return e;
        }
        tracing::warn!("the lift with the hold written out failed: {}", e.message);
        refusal(
            &self.registers,
            "the design did not lift with the hold written out",
        )
    }
}

/// mununu#1553 — the refusal of a design whose lost register cannot be restored.
fn refusal(registers: &[String], why: &str) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::UnsupportedConstruct,
        message: format!(
            "adapter/yosys: this yosys-slang plugin lost the reset value of a register ({}): in \
             this elaboration only its asynchronous reset writes it, and the plugin gives such a \
             register no storage, so the model would read it as a value it does not have. The \
             register could not be restored here ({why}). Use yosys-slang 2026-10-29 or \
             newer (sv-elab PR #397; oss-cad-suite 2026-12-10, which the `mununu-sva` image \
             carries, has it), or assign the register to itself at the top of the else \
             branch (`q <= q;`)",
            registers.join(", ")
        ),
        location: None,
    }
}

/// The yosys binary, and the plugin loaded into it when one is.
type Plugin = (PathBuf, Option<String>);

/// Whether the plugin this lift runs with loses a register only the reset writes: a two-line
/// design, read once per process and plugin. A probe that does not run is not a "no".
fn plugin_loses_reset_only_registers() -> Result<bool, AdapterError> {
    static SEEN: Mutex<Option<HashMap<Plugin, bool>>> = Mutex::new(None);
    const PROBE: &str = "module mununu_probe(input logic c, r, output logic q);\n  always_ff \
                         @(posedge c or negedge r) if (!r) q <= 1'b1; else begin end\nendmodule\n";
    let yosys = locate_yosys()?;
    let plugin = slang_plugin_arg();
    let key = (yosys.clone(), plugin.clone());
    if let Ok(seen) = SEEN.lock()
        && let Some(known) = seen.as_ref().and_then(|m| m.get(&key))
    {
        return Ok(*known);
    }
    let tmp = TempDir::new("mununu-probe")?;
    write_file(&tmp.path().join("probe.sv"), PROBE)?;
    let out = tmp.path().join("probe.json");
    let run = plugin_run(
        &yosys,
        plugin.as_deref(),
        tmp.path(),
        "read_slang --top mununu_probe probe.sv; proc; write_json probe.json",
    )?;
    let json = std::fs::read_to_string(&out).unwrap_or_default();
    let Ok(modules) = snapshot_modules(&json) else {
        return Err(not_checked(&run.1));
    };
    let loses = !modules.values().any(|m| !register_bits(m).is_empty());
    if let Ok(mut seen) = SEEN.lock() {
        seen.get_or_insert_with(HashMap::new).insert(key, loses);
    }
    Ok(loses)
}

/// One yosys run in `dir` with the plugin: `(stdout, stderr)`, under the lift's wall.
fn plugin_run(
    yosys: &Path,
    plugin: Option<&str>,
    dir: &Path,
    script: &str,
) -> Result<(String, String), AdapterError> {
    let mut cmd = Command::new(yosys);
    cmd.current_dir(dir);
    if let Some(p) = plugin {
        cmd.arg("-m").arg(p);
    }
    cmd.arg("-q").arg("-p").arg(script);
    bounded(&mut cmd, "yosys")
}

/// Run `cmd` under the lift's wall: `(stdout, stderr)`. The exit status is the reader's business:
/// slang prints the AST of a design it also reports errors on.
fn bounded(cmd: &mut Command, tool: &str) -> Result<(String, String), AdapterError> {
    let outcome = match crate::adapter::lift_timeout() {
        Some(t) => crate::adapter::run_with_timeout(cmd, None, t),
        None => crate::adapter::run_to_end(cmd).map(Some),
    }
    .map_err(io_err)?;
    let (_, stdout, stderr) = lift_timeout_outcome(outcome, tool)?;
    Ok((stdout, stderr))
}

/// The design could not be checked for the plugin's defect.
fn not_checked(why: &str) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!(
            "adapter/yosys: this yosys-slang plugin gives no storage to a register that only its \
             asynchronous reset writes, and mununu could not check whether the design has one \
             ({}). Use yosys-slang 2026-10-29 or newer (oss-cad-suite 2026-12-10, which \
             the `mununu-sva` image carries, has it)",
            first_line(why.trim())
        ),
        location: None,
    }
}

/// The elaborated AST of a staged design, read with the arguments the lift's own `read_slang`
/// has (the same files, top, parameters and include directories). With the `slang` tool it
/// carries source positions; without it the plugin's own dump names the registers and a lost
/// one is refused.
fn design_ast(plan: &LiftPlan, dir: &Path) -> Result<String, AdapterError> {
    let read = plan.script.split(';').next().unwrap_or_default().trim();
    let args = read
        .split_whitespace()
        .skip(1)
        .filter(|a| {
            !matches!(
                *a,
                "--ignore-assertions" | "--ignore-timing" | "--empty-blackboxes"
            )
        })
        .collect::<Vec<_>>();
    if let Ok(slang) = crate::adapter::slang::locate_slang() {
        let mut cmd = Command::new(absolute_if_relative_path(&slang.path));
        cmd.current_dir(dir)
            .args(["--ast-json", "-", "--ast-json-source-info", "--quiet"])
            // The plugin defines it for the lift.
            .args(["-D", "SYNTHESIS"])
            .args(args);
        let (stdout, stderr) = bounded(&mut cmd, "slang")?;
        if stdout.trim_start().starts_with('{') {
            return Ok(stdout);
        }
        tracing::warn!("slang gave no AST, reading the plugin's: {}", stderr.trim());
    }
    let (stdout, stderr) = plugin_run(
        &locate_yosys()?,
        plan.plugin.as_deref(),
        dir,
        &format!("{read} --ast-compilation-only --dump-ast"),
    )?;
    match (stdout.find('{'), stdout.rfind('}')) {
        (Some(from), Some(to)) if from < to => Ok(stdout[from..=to].to_string()),
        _ => Err(not_checked(&stderr)),
    }
}

// ---------------------------------------------------------------------------------------------
// The AST: what each asynchronous reset writes.
// ---------------------------------------------------------------------------------------------

fn kind(n: &Value) -> &str {
    n.get("kind").and_then(Value::as_str).unwrap_or("")
}

/// The address in a symbol reference (`"93825261427424 a"`).
fn symbol_address(n: &Value, key: &str) -> Option<u64> {
    n.get(key)?.as_str()?.split(' ').next()?.parse().ok()
}

fn children(n: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    match n {
        Value::Object(o) => Box::new(o.values()),
        Value::Array(a) => Box::new(a.iter()),
        _ => Box::new(std::iter::empty()),
    }
}

/// Every node with an address, by it: slang writes a body several instances share once and names
/// it by address after that.
fn index<'a>(n: &'a Value, out: &mut HashMap<u64, &'a Value>) {
    if let Some(addr) = n.get("addr").and_then(Value::as_u64) {
        out.entry(addr).or_insert(n);
    }
    for c in children(n) {
        index(c, out);
    }
}

/// What a walk over the hierarchy finds: the paths of each static variable and the processes.
#[derive(Default)]
struct Found<'a> {
    paths: HashMap<u64, BTreeSet<String>>,
    processes: Vec<&'a Value>,
    seen: HashSet<u64>,
}

fn hierarchy<'a>(
    n: &'a Value,
    path: Option<&str>,
    by_addr: &HashMap<u64, &'a Value>,
    out: &mut Found<'a>,
) {
    let name = n.get("name").and_then(Value::as_str).unwrap_or("");
    let addr = n.get("addr").and_then(Value::as_u64);
    match kind(n) {
        "GenerateBlock" if n.get("isUninstantiated").and_then(Value::as_bool) == Some(true) => {
            return;
        }
        "Variable" | "Net" => {
            if n.get("lifetime").and_then(Value::as_str) != Some("Automatic")
                && let (Some(addr), Some(path)) = (addr, path)
            {
                out.paths
                    .entry(addr)
                    .or_default()
                    .insert(without_indices(&join(path, name)));
            }
            return;
        }
        // A task's variables are not nets of the design.
        "Subroutine" => return,
        "ProceduralBlock" => {
            if addr.is_none_or(|a| out.seen.insert(a)) {
                out.processes.push(n);
            }
            return;
        }
        "Instance" => {
            // The top's own name is not in a flattened net's.
            let inside = path.map_or_else(String::new, |p| join(p, name));
            let body = n.get("body").map(|b| {
                symbol_address(n, "body")
                    .and_then(|a| by_addr.get(&a).copied())
                    .unwrap_or(b)
            });
            if let Some(body) = body {
                for c in children(body) {
                    hierarchy(c, Some(&inside), by_addr, out);
                }
            }
            return;
        }
        "GenerateBlock" | "GenerateBlockArray" | "StatementBlock" | "InstanceArray"
            if !name.is_empty() =>
        {
            let inside = path.map(|p| join(p, name));
            for c in children(n) {
                hierarchy(c, inside.as_deref(), by_addr, out);
            }
            return;
        }
        _ => {}
    }
    for c in children(n) {
        hierarchy(c, path, by_addr, out);
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    }
}

/// `gg[0].u.q` as `gg.u.q`.
fn without_indices(name: &str) -> String {
    let mut depth = 0u32;
    name.chars()
        .filter(|c| {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect()
}

/// The asynchronous reset branches of a design: a process on two or more edges, and the first
/// branch of its outer `if`.
fn reset_branches(
    ast: &str,
    sources: &[(String, String)],
) -> Result<Vec<ResetBranch>, AdapterError> {
    use serde::Deserialize as _;
    let mut de = serde_json::Deserializer::from_str(ast);
    de.disable_recursion_limit();
    let root = Value::deserialize(&mut de).map_err(|e| not_checked(&e.to_string()))?;
    let mut by_addr = HashMap::new();
    index(&root, &mut by_addr);
    let mut found = Found::default();
    hierarchy(&root, None, &by_addr, &mut found);
    let text = Sources::new(sources);
    Ok(found
        .processes
        .iter()
        .filter_map(|p| {
            let body = p.get("body").filter(|b| kind(b) == "Timed")?;
            let edges = body
                .get("timing")
                .and_then(|t| t.get("events"))
                .and_then(Value::as_array)?
                .iter()
                .filter(|e| {
                    e.get("edge")
                        .and_then(Value::as_str)
                        .is_some_and(|e| e != "None")
                })
                .count();
            let branch = outer_if(body.get("stmt")?).filter(|_| edges >= 2)?;
            let reset = branch.get("ifTrue")?;
            let (written, counters) = written_by(reset, &by_addr);
            // A loop counter that only loops read is no register of the design.
            let read_elsewhere = counters.iter().any(|c| read_outside_its_loops(&root, *c));
            let targets = written
                .iter()
                .chain(counters.iter().filter(|_| read_elsewhere))
                .filter_map(|a| found.paths.get(a))
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>();
            if targets.is_empty() {
                return None;
            }
            let hold = if read_elsewhere {
                Err(
                    "a loop of its reset branch counts with a variable the design also reads \
                     elsewhere",
                )
            } else {
                hold_text(reset, branch.get("ifFalse"), &text)
            };
            Some(ResetBranch { targets, hold })
        })
        .collect())
}

/// The `if` that separates the reset from the clock: the process's statement, or the first `if`
/// of its block.
fn outer_if(stmt: &Value) -> Option<&Value> {
    match kind(stmt) {
        "Conditional" => Some(stmt),
        "Block" => outer_if(stmt.get("body")?),
        "List" => stmt
            .get("list")?
            .as_array()?
            .iter()
            .find(|s| kind(s) == "Conditional"),
        _ => None,
    }
}

/// The variables `reset` assigns that are declared outside it, and the variables its loops count
/// with (also declared outside it). A task it calls is read too.
fn written_by(reset: &Value, by_addr: &HashMap<u64, &Value>) -> (BTreeSet<u64>, BTreeSet<u64>) {
    #[derive(Default)]
    struct W {
        written: BTreeSet<u64>,
        counters: BTreeSet<u64>,
        declared: BTreeSet<u64>,
        called: BTreeSet<u64>,
    }
    fn go(n: &Value, by_addr: &HashMap<u64, &Value>, w: &mut W) {
        match kind(n) {
            "VariableDeclaration" => w.declared.extend(symbol_address(n, "symbol")),
            "Assignment" => {
                if let Some(left) = n.get("left") {
                    roots(left, &mut w.written);
                }
            }
            "UnaryOp" => {
                let op = n.get("op").and_then(Value::as_str).unwrap_or("");
                if op.ends_with("crement")
                    && let Some(operand) = n.get("operand")
                {
                    roots(operand, &mut w.written);
                }
            }
            "ForLoop" => {
                for key in ["initializers", "steps"] {
                    for e in n.get(key).map(children).into_iter().flatten() {
                        let target = e.get("left").or_else(|| e.get("operand"));
                        if let Some(t) = target {
                            roots(t, &mut w.counters);
                        }
                    }
                }
                if let Some(body) = n.get("body") {
                    go(body, by_addr, w);
                }
                return;
            }
            "Call" => {
                if let Some(a) = symbol_address(n, "subroutine")
                    && w.called.insert(a)
                    && let Some(task) = by_addr.get(&a)
                {
                    go(task, by_addr, w);
                }
            }
            _ => {}
        }
        for c in children(n) {
            go(c, by_addr, w);
        }
    }
    let mut w = W::default();
    go(reset, by_addr, &mut w);
    let outside =
        |set: &BTreeSet<u64>| -> BTreeSet<u64> { set.difference(&w.declared).copied().collect() };
    let counters = outside(&w.counters);
    (
        outside(&w.written).difference(&counters).copied().collect(),
        counters,
    )
}

/// The variables an assignment target names: the base of each select, not what selects.
fn roots(target: &Value, out: &mut BTreeSet<u64>) {
    match kind(target) {
        "NamedValue" | "HierarchicalValue" => out.extend(symbol_address(target, "symbol")),
        "Concatenation" | "Streaming" | "SimpleAssignmentPattern" => {
            for c in children(target) {
                roots(c, out);
            }
        }
        "" => {
            for c in children(target) {
                roots(c, out);
            }
        }
        _ => {
            for key in ["value", "operand", "expr"] {
                if let Some(v) = target.get(key) {
                    roots(v, out);
                }
            }
        }
    }
}

/// Whether the design reads or writes `var` anywhere but in a loop that first sets it.
fn read_outside_its_loops(n: &Value, var: u64) -> bool {
    if kind(n) == "ForLoop" {
        let mut set = BTreeSet::new();
        for e in n.get("initializers").map(children).into_iter().flatten() {
            if let Some(left) = e.get("left") {
                roots(left, &mut set);
            }
        }
        if set.contains(&var) {
            return false;
        }
    }
    if matches!(kind(n), "NamedValue" | "HierarchicalValue")
        && symbol_address(n, "symbol") == Some(var)
    {
        return true;
    }
    children(n).any(|c| read_outside_its_loops(c, var))
}

// ---------------------------------------------------------------------------------------------
// The text: the reset branch as a hold.
// ---------------------------------------------------------------------------------------------

/// The staged sources with the byte offset of each line.
struct Sources<'a> {
    files: HashMap<&'a str, (&'a str, Vec<usize>)>,
}

impl<'a> Sources<'a> {
    fn new(sources: &'a [(String, String)]) -> Self {
        let files = sources
            .iter()
            .map(|(name, text)| {
                let lines = std::iter::once(0)
                    .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                    .collect();
                (name.as_str(), (text.as_str(), lines))
            })
            .collect();
        Sources { files }
    }

    /// `(file, its text, start, end)` of a node, when it lies in one staged source.
    fn span(&self, n: &Value) -> Option<(&'a str, &'a str, usize, usize)> {
        let s = |k: &str| n.get(k).and_then(Value::as_str);
        let u = |k: &str| n.get(k).and_then(Value::as_u64).map(|v| v as usize);
        let file = s("source_file_start")?;
        if s("source_file_end")? != file {
            return None;
        }
        let (name, (text, lines)) = self.files.get_key_value(file)?;
        let at = |line: usize, column: usize| {
            lines
                .get(line.checked_sub(1)?)
                .map(|from| from + column.saturating_sub(1))
                .filter(|o| *o <= text.len() && text.is_char_boundary(*o))
        };
        let from = at(u("source_line_start")?, u("source_column_start")?)?;
        let to = at(u("source_line_end")?, u("source_column_end")?)?;
        (from <= to).then_some((name, text, from, to))
    }
}

const NOT_IN_A_SOURCE: &str = "its text is not in one of the sources given to the lift, or a \
                               macro writes it";
const NOT_PLAIN: &str = "its reset branch does more than assign values (a task call, an \
                         increment, a `while` loop, …)";

/// The edit that puts the hold of `reset` at the top of `sync`.
fn hold_text(
    reset: &Value,
    sync: Option<&Value>,
    sources: &Sources<'_>,
) -> Result<Hold, &'static str> {
    let sync = sync.ok_or("it has no synchronous branch to hold in")?;
    let (file, text, from, to) = sources.span(reset).ok_or(NOT_IN_A_SOURCE)?;
    let (sync_file, _, start, end) = sources.span(sync).ok_or(NOT_IN_A_SOURCE)?;
    // A span inside a macro collapses to the macro's call: the two branches are then not two
    // texts with an `else` between them.
    if sync_file != file || to > start || !is_an_else(&text[to..start]) {
        return Err(NOT_IN_A_SOURCE);
    }
    let to = with_its_ends(text, from, to).ok_or(NOT_IN_A_SOURCE)?;
    let end = with_its_ends(text, start, end).ok_or(NOT_IN_A_SOURCE)?;
    if !is_a_whole_statement(&code(&text[start..end])) {
        return Err(NOT_IN_A_SOURCE);
    }
    let mut assigns = Vec::new();
    plain_assignments(reset, &mut assigns)?;
    // The copy takes the path the reset takes only when no choice in it reads what it assigns.
    let mut written = BTreeSet::new();
    let mut read = BTreeSet::new();
    for (_, a) in &assigns {
        roots(&a["left"], &mut written);
    }
    choices_read(reset, &mut read);
    if !written.is_disjoint(&read) {
        return Err("a choice in its reset branch reads a value the branch assigns");
    }
    let mut copy = String::new();
    let mut at = from;
    let mut spans = Vec::new();
    for (statement, a) in assigns {
        let (sf, _, _, s1) = sources.span(statement).ok_or(NOT_IN_A_SOURCE)?;
        let (lf, _, l0, l1) = sources.span(&a["left"]).ok_or(NOT_IN_A_SOURCE)?;
        let (rf, _, r0, _) = sources.span(&a["right"]).ok_or(NOT_IN_A_SOURCE)?;
        // The value runs to the statement's `;`: a macro in it has a span of no width, so the
        // value's own end is not read. A target or a statement a macro writes has none either.
        if [sf, lf, rf] != [file; 3] || l0 == l1 || l1 > r0 || r0 >= s1 {
            return Err(NOT_IN_A_SOURCE);
        }
        if !code(&text[l1..r0]).contains('=') || !text[r0..s1].ends_with(';') {
            return Err(NOT_IN_A_SOURCE);
        }
        spans.push((r0, s1 - 1, l0, l1));
    }
    spans.sort_unstable();
    for (r0, r1, l0, l1) in spans {
        if r0 < at || l0 < at || r1 > to {
            return Err(NOT_IN_A_SOURCE);
        }
        copy.push_str(&text[at..r0]);
        copy.push_str(&text[l0..l1]);
        at = r1;
    }
    copy.push_str(&text[at..to]);
    let copy = without_labels(&code(&copy));
    if has_a_directive(&copy) {
        return Err("its reset branch holds a compiler directive");
    }
    Ok(Hold {
        file: file.to_string(),
        start,
        end,
        // On one line: every line of the design keeps its number.
        before: format!(" begin begin {copy} end "),
    })
}

/// Whether `text` separates the two branches of an `if`: an `else`. slang gives a block of one
/// statement the span of the statement, so an `end` may stand before it and a `begin` after it.
fn is_an_else(text: &str) -> bool {
    let text = without_labels(&code(text));
    let mut words = text.split_whitespace().skip_while(|w| *w == "end");
    words.next() == Some("else") && words.all(|w| w == "begin")
}

/// The end of the statement at `from`, whose span stops at `to`: the `end`s of the blocks that
/// are open there too, for a block of one statement has the span of the statement.
fn with_its_ends(text: &str, from: usize, mut to: usize) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    // The offset of the next character that is not white space or in a comment.
    let next = |mut at: usize| loop {
        let rest = &text[at..];
        at += if rest.starts_with("//") {
            rest.find('\n')?
        } else if rest.starts_with("/*") {
            rest.find("*/")? + 2
        } else {
            match rest.len() - rest.trim_start().len() {
                0 => return Some(at),
                blank => blank,
            }
        };
    };
    let inside = code(&text[from..to]);
    let count = |w: &str| inside.split(|c| !word(c)).filter(|t| *t == w).count();
    for _ in count("end")..count("begin") {
        let at = next(to)?;
        let rest = text[at..].strip_prefix("end")?;
        if rest.starts_with(word) {
            return None;
        }
        to = at + "end".len();
        if let Some(colon) = next(to).filter(|c| text[*c..].starts_with(':')) {
            let label = next(colon + 1)?;
            to = label + text[label..].find(|c| !word(c))?;
        }
    }
    Some(to)
}

/// Whether `text` ends where a statement does: `;`, `endcase`, `end` or `end : name`.
fn is_a_whole_statement(text: &str) -> bool {
    let text = text.trim_end();
    let ends_a_block = |t: &str| t.trim_end().ends_with("end");
    text.ends_with(';')
        || text.ends_with("endcase")
        || ends_a_block(text)
        || text.rsplit_once(':').is_some_and(|(before, name)| {
            ends_a_block(before)
                && name
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        })
}

/// The assignments of a branch that does nothing else, in any order, each with its statement.
fn plain_assignments<'a>(
    n: &'a Value,
    out: &mut Vec<(&'a Value, &'a Value)>,
) -> Result<(), &'static str> {
    let every = |key: &str, out: &mut Vec<(&'a Value, &'a Value)>| -> Result<(), &'static str> {
        match n.get(key) {
            Some(Value::Array(a)) => a.iter().try_for_each(|c| plain_assignments(c, out)),
            Some(c) => plain_assignments(c, out),
            None => Ok(()),
        }
    };
    match kind(n) {
        "Empty" | "VariableDeclaration" => Ok(()),
        "Block" => every("body", out),
        "List" => every("list", out),
        "ForLoop" | "ForeachLoop" => every("body", out),
        "Conditional" => {
            every("ifTrue", out)?;
            every("ifFalse", out)
        }
        "Case" => {
            for item in n.get("items").map(children).into_iter().flatten() {
                if let Some(s) = item.get("stmt") {
                    plain_assignments(s, out)?;
                }
            }
            every("defaultCase", out)
        }
        "ExpressionStatement" => {
            let e = n.get("expr").ok_or(NOT_PLAIN)?;
            if kind(e) != "Assignment" || e.get("op").is_some() || e.get("operator").is_some() {
                return Err(NOT_PLAIN);
            }
            if e.get("left").is_none() || e.get("right").is_none() {
                return Err(NOT_PLAIN);
            }
            out.push((n, e));
            Ok(())
        }
        _ => Err(NOT_PLAIN),
    }
}

/// The variables a branch reads to choose what it assigns: conditions, loop bounds, selects.
/// The value of an assignment is not one (the copy replaces it), nor is its target's base.
fn choices_read(n: &Value, out: &mut BTreeSet<u64>) {
    fn target(t: &Value, out: &mut BTreeSet<u64>) {
        let Value::Object(o) = t else {
            for c in children(t) {
                target(c, out);
            }
            return;
        };
        for (key, v) in o {
            if matches!(key.as_str(), "value" | "operand" | "operands") {
                target(v, out);
            } else {
                choices_read(v, out);
            }
        }
    }
    match kind(n) {
        "ExpressionStatement" => {
            if let Some(left) = n.get("expr").and_then(|e| e.get("left")) {
                target(left, out);
            }
        }
        "NamedValue" | "HierarchicalValue" => out.extend(symbol_address(n, "symbol")),
        _ => {
            for c in children(n) {
                choices_read(c, out);
            }
        }
    }
}

/// `text` with its comments taken out and on one line.
fn code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let skip = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |i| i + 2)
        } else if c == '"' {
            let end = rest[1..].find('"').map_or(rest.len(), |i| i + 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        } else {
            out.push(if c == '\n' || c == '\r' { ' ' } else { c });
            rest = &rest[c.len_utf8()..];
            continue;
        };
        out.push(' ');
        rest = &rest[skip..];
    }
    out
}

/// `text` with no name on a `begin` or an `end`: the copy stands in the scope of the reset
/// branch, where a second block of the same name is an error.
fn without_labels(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = if word(c) {
            rest.find(|c| !word(c)).unwrap_or(rest.len())
        } else if c == '"' {
            rest[1..].find('"').map_or(rest.len(), |i| i + 2)
        } else {
            c.len_utf8()
        };
        let (token, after) = rest.split_at(len);
        out.push_str(token);
        rest = after;
        if matches!(token, "begin" | "end")
            && let Some(label) = after.trim_start().strip_prefix(':')
        {
            let label = label.trim_start();
            rest = &label[label.find(|c| !word(c)).unwrap_or(label.len())..];
        }
    }
    out
}

/// A compiler directive needs its own line; a macro's use does not.
fn has_a_directive(text: &str) -> bool {
    text.split('`').skip(1).any(|after| {
        let word: String = after.chars().take_while(|c| c.is_alphabetic()).collect();
        matches!(
            word.as_str(),
            "ifdef"
                | "ifndef"
                | "elsif"
                | "else"
                | "endif"
                | "define"
                | "undef"
                | "include"
                | "line"
                | "pragma"
                | "timescale"
        )
    })
}

// ---------------------------------------------------------------------------------------------
// The snapshot: which of them have a register.
// ---------------------------------------------------------------------------------------------

fn port_bits<'a>(cell: &'a Value, port: &str) -> &'a [Value] {
    cell.get("connections")
        .and_then(|c| c.get(port))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The bits the storage cells of a module drive.
fn register_bits(module: &Value) -> HashSet<u64> {
    module
        .get("cells")
        .map(children)
        .into_iter()
        .flatten()
        .filter(|c| {
            let ty = c.get("type").and_then(Value::as_str).unwrap_or("");
            ty.contains("ff") || ty.contains("latch") || ty == "$sr"
        })
        .flat_map(|c| port_bits(c, "Q"))
        .filter_map(Value::as_u64)
        .collect()
}

/// The bits of a module that hold a constant (`x` too): a chain of `$buf` cells carries it.
fn constant_bits(module: &Value) -> HashSet<u64> {
    let bufs: Vec<(&[Value], &[Value])> = module
        .get("cells")
        .map(children)
        .into_iter()
        .flatten()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("$buf"))
        .map(|c| (port_bits(c, "A"), port_bits(c, "Y")))
        .collect();
    let mut constant = HashSet::new();
    loop {
        let before = constant.len();
        for (a, y) in &bufs {
            for (from, to) in a.iter().zip(*y) {
                if let Some(to) = to.as_u64()
                    && from.as_u64().is_none_or(|f| constant.contains(&f))
                {
                    constant.insert(to);
                }
            }
        }
        if constant.len() == before {
            return constant;
        }
    }
}

/// The bits of one module a storage cell drives, and those that hold a constant.
type Drivers = std::rc::Rc<(HashSet<u64>, HashSet<u64>)>;

/// The nets of a snapshot by their full name under the top: a flattened net carries its path,
/// and a module the lift kept (`<type>$<top>.<path>`) carries its own in its name.
fn nets(hier_json: &str) -> Vec<(String, Vec<Value>, Drivers)> {
    let Ok(modules) = snapshot_modules(hier_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (module_name, module) in &modules {
        let prefix = module_name
            .rsplit_once('$')
            .and_then(|(_, path)| path.split_once('.'))
            .map_or("", |(_, path)| path);
        let bits = std::rc::Rc::new((register_bits(module), constant_bits(module)));
        for (name, net) in module
            .get("netnames")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if net.get("hide_name").and_then(Value::as_u64) == Some(1) {
                continue;
            }
            let net_bits = net
                .get("bits")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            out.push((join(prefix, name), net_bits, std::rc::Rc::clone(&bits)));
        }
    }
    out
}

/// The nets of `targets` with a bit that holds a constant, or `x`, and no register: what the
/// plugin leaves of a bit only the reset writes. A target whose path the snapshot spells
/// another way is looked up by its own name.
fn lost(hier_json: &str, targets: &BTreeSet<String>) -> Vec<String> {
    let nets = nets(hier_json);
    let mut out = BTreeSet::new();
    for target in targets {
        let by_path: Vec<_> = nets
            .iter()
            .filter(|(name, ..)| without_indices(name) == *target)
            .collect();
        let leaf = |n: &str| n.rsplit('.').next().map(str::to_string);
        let chosen = if by_path.is_empty() {
            nets.iter()
                .filter(|(name, ..)| leaf(&without_indices(name)) == leaf(target))
                .collect()
        } else {
            by_path
        };
        for (name, bits, drivers) in chosen {
            let (_, constant) = &**drivers;
            if bits
                .iter()
                .any(|b| b.as_u64().is_none_or(|b| constant.contains(&b)))
            {
                out.insert(name.clone());
            }
        }
    }
    out.into_iter().collect()
}

/// Whether a storage cell drives a bit of the net `name`.
fn has_a_register(hier_json: &str, name: &str) -> bool {
    nets(hier_json).iter().any(|(n, bits, drivers)| {
        n == name
            && bits
                .iter()
                .filter_map(Value::as_u64)
                .any(|b| drivers.0.contains(&b))
    })
}

#[cfg(test)]
mod tests;

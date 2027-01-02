//! The one counterexample shape of 0.5 ([`Trace`]), shared by the CLI and the HTTP API and by
//! every verb that returns a path. Ungated (the CLI and the core diagnostics serialize it too);
//! `crate::api::models` re-exports it.

use serde::{Deserialize, Serialize};

/// A generated counterexample-replay testbench ([`crate::adapter::verilator::replay`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct TestbenchView {
    /// `tb.cpp`.
    pub tb_cpp: String,
    /// `Makefile`; it names the sources as the request named them.
    pub makefile: String,
    /// (cycle, register) comparisons the testbench makes.
    pub checks: usize,
    /// Cells left out of the comparison, with the reason.
    pub skipped: Vec<String>,
}

/// One register's concrete value in a counterexample state. mununu#723 — a cell wider than 64
/// bits was silently absent from the trace (OpenTitan edn's 109-bit `tl_i`, the bus write behind
/// the fatal alert). `value` is unchanged for every cell that fits 64 bits — exactly the cells
/// that were listed before — and `null` for a wider value; `hex` and `bits` are always present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct CexCellView {
    pub register: String,
    /// The value when it fits 64 bits, else `null` (read `hex`).
    pub value: Option<u64>,
    /// `0x` + the value zero-padded to the cell's width — the form that always holds it.
    pub hex: String,
    /// The cell's width in bits.
    pub bits: u32,
}

/// A cell the verifier added to the lifted model rather than one the design declares: the
/// property monitor's history latches (`mununu_wit_…`), `$past` shadows (`x__past`), fault-rewrite
/// state (`mununu_fault_…`), next-frame inputs (`x$next`) and the bit / popcount expansions of a
/// relational atom. A trace lists these under [`TraceStep::monitor`], not beside the design's
/// registers.
pub fn is_monitor_cell(name: &str) -> bool {
    name.starts_with("mununu_")
        || name.starts_with("__mununu")
        || name.contains("__past")
        || name.contains("__bits")
        || name.contains("__popcount")
        || name.ends_with("$next")
}

/// A monitor cell's name is its net plus a suffix (`start_a__past`, `x__bits7_0`): the net.
fn net_of_monitor_name(name: &str) -> String {
    let mut end = name.len();
    for marker in ["__past", "__bits", "__popcount"] {
        if let Some(i) = name.find(marker) {
            end = end.min(i);
        }
    }
    name[..end].to_string()
}

/// How the lift names what a counterexample shows: the top-level alias of a register yosys named
/// through a bound checker's port (`u_x_sva.state_q` for the design's `state_q`), and the clock
/// nets, which the model steps implicitly and which a trace therefore never lists as inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TraceNames {
    /// mununu#1551 — the top module the lift read the design from: the one the caller named, or
    /// the one yosys found. `None` when the model did not come from the SystemVerilog lift.
    pub top: Option<String>,
    /// Hierarchical register name → the top-level net on the same bits with the same leaf name.
    pub aliases: std::collections::BTreeMap<String, String>,
    pub clocks: Vec<String>,
    /// Under a fault posture: each site's enable / value inputs and the register it overwrites,
    /// in site order (`btor2::fault::InjectedFault`).
    pub fault_inputs: Vec<FaultInputs>,
    /// The posture's warm-up: no injection fires before this cycle.
    pub fault_warmup: u32,
    /// The posture's global budget; `None` when unbounded.
    pub fault_budget: Option<u32>,
    /// Where each design signal lives in the RTL (2026-10-29): the registers, inputs and outputs
    /// of the flattened netlist with their declaration and, for a register, the `always` block(s)
    /// driving it — from yosys's `src` attributes (yosys-slang and `read_verilog` both stamp
    /// them). Empty when unavailable.
    pub sources: Vec<CellSource>,
    /// Why the map is not complete: what is missing and why (a cell the AST did not declare;
    /// the dev-only oracle's sv2v path has no assignment lines). `None` when the map is available.
    pub source_map: Option<String>,
    /// The map places some cells but not everything (`source_map` says what is missing);
    /// `false` with `source_map = Some(…)` means nothing could be placed.
    pub source_map_partial: bool,
    /// The lift's front end rewrote the source before yosys read it (the dev-only oracle's
    /// sv2v), so the netlist's lines are the rewrite's: the map takes every line from slang's
    /// AST instead. Never set on a product lift.
    pub source_lines_rewritten: bool,
    /// The flattened netlist as a circuit of values (2026-10-30), for the trace-relative slice;
    /// `None` when the model did not come from the SystemVerilog lift.
    pub netlist: Option<std::sync::Arc<crate::adapter::yosys::netlist::Netlist>>,
    /// The staged sources' text by file basename, for the slice's line text.
    pub source_text: std::collections::BTreeMap<String, Vec<String>>,
    /// Inputs the run pinned to a constant (`--pin`, the gated reset, `--config-value`): the
    /// value the slice evaluates them at, since a trace does not list them.
    pub pinned: std::collections::BTreeMap<String, u128>,
    /// mununu#1369 — the model the run's paths are over (after preparation: pins, `$past`
    /// shadows, a fault posture), to evaluate on each step the signals a property reads;
    /// `None` when the run kept none (a signal is then not shown, and no gap is claimed).
    pub model: Option<TraceModel>,
    /// mununu#1487 — the clocks that tick on their own, when the model has one free tick per
    /// clock: [`Self::tidy`] turns their level at a step into [`TraceStep::ticks`].
    pub ticks: Vec<crate::adapter::btor2::tick_model::TickClock>,
    /// mununu#1487 — per row, the names its property reads as its author wrote it. On such a
    /// model the row's formula is one net of the verifier's, which names nothing of the design.
    /// Empty on every other model: the formula says it.
    pub reads: std::collections::BTreeMap<String, Vec<String>>,
}

/// The model of [`TraceNames::model`]. Two are equal when they are the same model, not when
/// two models read the same.
#[derive(Debug, Clone)]
pub struct TraceModel(pub std::sync::Arc<crate::adapter::btor2::ast::Btor2File>);

impl PartialEq for TraceModel {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for TraceModel {}

/// A place in the RTL: the file's basename and a line (yosys's `src` keeps the path and the
/// column; the report keeps what a reader opens).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct SourceLoc {
    pub file: String,
    pub line: u32,
}

impl SourceLoc {
    /// Yosys's `src` attribute (`path/file.sv:l1.c1-l2.c2`, several `|`-joined when cells were
    /// merged — the first is kept) as a location; `None` when it carries no line.
    pub fn parse_yosys_src(src: &str) -> Option<SourceLoc> {
        let first = src.split('|').next()?.trim();
        let (file, pos) = first.rsplit_once(':')?;
        let line: u32 = pos.split(['.', '-']).next()?.parse().ok()?;
        let file = file.rsplit('/').next().unwrap_or(file).to_string();
        Some(SourceLoc { file, line })
    }
}

impl std::fmt::Display for SourceLoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// Source lines as one short line of text (2026-10-30): grouped by file in sorted order, each
/// run of consecutive lines as a range — `pump_pair.sv:24-25, 31, 52; pump_pair_sva.sv:16`.
pub fn compact_lines(locs: &[SourceLoc]) -> String {
    let mut sorted: Vec<&SourceLoc> = locs.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let file = &sorted[i].file;
        let start = sorted[i].line;
        let mut end = start;
        while i + 1 < sorted.len()
            && sorted[i + 1].file == *file
            && sorted[i + 1].line == end.saturating_add(1)
        {
            i += 1;
            end = sorted[i].line;
        }
        let run = if end > start {
            format!("{start}-{end}")
        } else {
            start.to_string()
        };
        match files.last_mut() {
            Some((f, runs)) if f == file => runs.push(run),
            _ => files.push((file.clone(), vec![run])),
        }
        i += 1;
    }
    files
        .into_iter()
        .map(|(f, runs)| format!("{f}:{}", runs.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Where a trace cell lives in the RTL (2026-10-29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct CellSource {
    /// The cell as the trace names it (the net; a hierarchical name keeps its dots).
    pub cell: String,
    /// `"register"` | `"input"` | `"output"`.
    pub kind: String,
    /// The net's declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<SourceLoc>,
    /// The `always` block(s) of the flop(s) driving a register; empty for an input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assigned: Vec<SourceLoc>,
}

/// One fault site's inputs in the rewritten model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultInputs {
    pub enable: String,
    pub value: String,
    pub site: String,
}

impl TraceNames {
    /// One state's cells, split into the design's registers (under their top-level alias when the
    /// state does not already name it) and the [monitor cells](is_monitor_cell).
    pub fn split_state(&self, state: &[CexCellView]) -> (Vec<CexCellView>, Vec<CexCellView>) {
        let (monitor, design): (Vec<_>, Vec<_>) = state
            .iter()
            .cloned()
            .partition(|c| is_monitor_cell(&c.register));
        let named: std::collections::HashSet<&str> =
            design.iter().map(|c| c.register.as_str()).collect();
        let design = design
            .iter()
            .map(|c| match self.aliases.get(&c.register) {
                Some(alias) if !named.contains(alias.as_str()) => CexCellView {
                    register: alias.clone(),
                    ..c.clone()
                },
                _ => c.clone(),
            })
            .collect();
        (design, monitor)
    }

    /// One cycle's inputs without the clocks and the inputs the verifier added (the fault
    /// enables and values, next-frame copies).
    pub fn inputs(&self, inputs: &[CexCellView]) -> Vec<CexCellView> {
        inputs
            .iter()
            .filter(|c| !self.clocks.contains(&c.register) && !is_monitor_cell(&c.register))
            .cloned()
            .collect()
    }

    /// The injections that fire on each step, from the fault inputs of `trace` and the rewrite's
    /// own rule (`btor2::fault`): site `i` fires on cycle `c` when its enable is set, `c` is at or
    /// past the warm-up, and the injections so far plus this cycle's enables stay within the
    /// budget. An enable that does not fire injected nothing and is not reported.
    fn fired_faults(&self, trace: &Trace) -> Vec<Vec<TraceFault>> {
        let mut spent: u64 = 0;
        trace
            .steps
            .iter()
            .map(|step| {
                let by_name: std::collections::HashMap<&str, &CexCellView> = step
                    .inputs
                    .iter()
                    .map(|c| (c.register.as_str(), c))
                    .collect();
                let enabled: Vec<&FaultInputs> = self
                    .fault_inputs
                    .iter()
                    .filter(|f| {
                        by_name
                            .get(f.enable.as_str())
                            .and_then(|c| c.value)
                            .unwrap_or(0)
                            != 0
                    })
                    .collect();
                let fits = self
                    .fault_budget
                    .is_none_or(|k| spent + enabled.len() as u64 <= u64::from(k));
                if enabled.is_empty() || step.cycle < self.fault_warmup as usize || !fits {
                    return Vec::new();
                }
                spent += enabled.len() as u64;
                enabled
                    .iter()
                    .filter_map(|f| {
                        by_name.get(f.value.as_str()).map(|v| TraceFault {
                            site: f.site.clone(),
                            value: v.value,
                            hex: v.hex.clone(),
                        })
                    })
                    .collect()
            })
            .collect()
    }

    /// `trace` as the surfaces show it: every step's state split (see [`Self::split_state`]),
    /// the fired injections on `faults`, and the inputs without the clocks and the added inputs.
    pub fn tidy(&self, mut trace: Trace) -> Trace {
        let faults = self.fired_faults(&trace);
        for (step, faults) in trace.steps.iter_mut().zip(faults) {
            let (design, monitor) = self.split_state(&step.state);
            step.state = design;
            step.monitor = monitor;
            step.inputs = self.inputs(&step.inputs);
            self.name_the_ticks(step);
            if !faults.is_empty() {
                step.faults = faults;
            }
            // mununu#1460 — a signal attached under the model's name (the recoverability verbs)
            // is shown under the design's, like a register.
            for signal in &mut step.signals {
                if let Some(alias) = self.aliases.get(&signal.register) {
                    signal.register = alias.clone();
                }
            }
        }
        for gap in &mut trace.signal_gaps {
            if let Some(alias) = self.aliases.get(&gap.signal) {
                gap.signal = alias.clone();
            }
        }
        // 2026-10-29 — the legend: where each cell the trace shows lives in the RTL, in the order
        // the first step lists them (state, then inputs), only for cells the map knows.
        if !self.sources.is_empty() {
            let mut names: Vec<&str> = Vec::new();
            for step in &trace.steps {
                for c in step.state.iter().chain(step.inputs.iter()) {
                    if !names.contains(&c.register.as_str()) {
                        names.push(c.register.as_str());
                    }
                }
            }
            trace.sources = names
                .iter()
                .filter_map(|n| self.sources.iter().find(|s| s.cell == *n).cloned())
                .collect();
        }
        trace
    }

    /// mununu#1487 — the clocks that tick at `step`, by name, in place of their inputs' levels.
    /// A step that gives no clock a level (the last one, whose inputs an engine may leave out)
    /// says nothing about them.
    fn name_the_ticks(&self, step: &mut TraceStep) {
        if self.ticks.is_empty() {
            return;
        }
        let level = |net: &str| {
            let here = |cells: &[CexCellView]| {
                cells
                    .iter()
                    .find(|c| c.register == net)
                    .and_then(|c| c.value)
            };
            here(&step.state).or_else(|| here(&step.inputs))
        };
        let levels: Vec<Option<u64>> = self.ticks.iter().map(|t| level(&t.input)).collect();
        if levels.iter().any(Option::is_some) {
            let ticking = self.ticks.iter().zip(&levels).filter(|(t, l)| t.ticks(**l));
            step.ticks = Some(ticking.map(|(t, _)| t.input.clone()).collect());
        }
        let a_clock = |c: &CexCellView| self.ticks.iter().any(|t| t.input == c.register);
        step.state.retain(|c| !a_clock(c));
        step.inputs.retain(|c| !a_clock(c));
    }

    /// mununu#1369 — put on each step the signals `read` names (the property's atoms) that are
    /// a function of the registers and inputs, evaluated on the run's model along the path
    /// `states` / `inputs` — the path as the engine gave it, under the model's own names, which
    /// is what `trace` was built from before [`Self::tidy`]. A signal is listed under its
    /// top-level alias, like a register.
    pub fn attach_signals(
        &self,
        trace: &mut Trace,
        read: &[String],
        states: &[crate::adapter::btor2::trace_signals::Frame],
        inputs: &[crate::adapter::btor2::trace_signals::Frame],
    ) {
        let Some(model) = &self.model else {
            return;
        };
        if trace.steps.len() != states.len() {
            return;
        }
        let read: Vec<String> = read.iter().map(|s| net_of_monitor_name(s)).collect();
        let found =
            crate::adapter::btor2::trace_signals::signals_along(&model.0, &read, states, inputs);
        let shown = |name: &str| self.aliases.get(name).cloned().unwrap_or(name.to_string());
        for (step, signals) in trace.steps.iter_mut().zip(&found.steps) {
            step.signals = cex_cells(signals)
                .into_iter()
                .map(|c| CexCellView {
                    register: shown(&c.register),
                    ..c
                })
                .collect();
        }
        trace.signal_gaps = found
            .gaps
            .into_iter()
            .map(|g| SignalGap {
                signal: shown(&g.signal),
                from: g.from,
                through: g.through,
                reason: g.reason,
            })
            .collect();
    }

    /// Attach the trace-relative slice (2026-10-30) for the public nets `seeds` (the property's
    /// atoms, monitor suffixes stripped and aliases resolved): per cycle, the lines that decided
    /// their values, with the line text when the run holds the source. The status always says
    /// what happened — `exact`, `widened` (with the cell types kept whole) or `unavailable` (with
    /// why). A CTXDSL path (named states) gets none.
    pub fn attach_slice(&self, trace: &mut Trace, seeds: &[String]) {
        use std::collections::{BTreeSet, HashMap};
        let status = |status: &str, reason: Option<String>| SliceStatus {
            status: status.to_string(),
            reason,
        };
        if trace.steps.is_empty() || trace.steps.iter().any(|s| s.state_name.is_some()) {
            return;
        }
        let Some(netlist) = &self.netlist else {
            trace.slice_status = Some(status(
                "unavailable",
                Some("no netlist: the model did not come from the SystemVerilog lift".to_string()),
            ));
            return;
        };
        if self.source_lines_rewritten {
            trace.slice_status = Some(status(
                "unavailable",
                Some("the read_verilog oracle lift does not preserve source lines".to_string()),
            ));
            return;
        }
        let value = |c: &CexCellView| -> Option<u128> {
            c.value
                .map(u128::from)
                .or_else(|| u128::from_str_radix(c.hex.trim_start_matches("0x"), 16).ok())
        };
        let steps: Vec<(HashMap<String, u128>, HashMap<String, u128>)> = trace
            .steps
            .iter()
            .map(|s| {
                let mut state = HashMap::new();
                // A signal of the step (mununu#1369) is a net of the netlist too: the register
                // the RTL names, seen through its asynchronous reset.
                for c in s.state.iter().chain(s.monitor.iter()).chain(&s.signals) {
                    if let Some(v) = value(c) {
                        state.insert(c.register.clone(), v);
                    }
                }
                let mut inputs: HashMap<String, u128> =
                    self.pinned.iter().map(|(k, v)| (k.clone(), *v)).collect();
                for c in &s.inputs {
                    if let Some(v) = value(c) {
                        inputs.insert(c.register.clone(), v);
                    }
                }
                // mununu#1487 — a flop whose clock does not tick keeps its value, so the walk
                // needs each clock's level.
                for (clock, on) in self
                    .ticks
                    .iter()
                    .filter_map(|t| Some((t, s.ticks.as_ref()?.contains(&t.input))))
                {
                    inputs.insert(clock.input.clone(), u128::from(on == clock.rising));
                }
                (state, inputs)
            })
            .collect();
        let seeds: Vec<String> = seeds
            .iter()
            .map(|s| net_of_monitor_name(s))
            .map(|s| self.aliases.get(&s).cloned().unwrap_or(s))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let rep = if self.ticks.is_empty() {
            netlist.slice(&steps, &seeds)
        } else {
            netlist.slice_ticked(&steps, &seeds)
        };
        let text = |l: &SourceLoc| -> Option<String> {
            let line = self
                .source_text
                .get(&l.file)?
                .get((l.line as usize).checked_sub(1)?)?
                .trim();
            Some(if line.chars().count() > 72 {
                format!("{}\u{2026}", line.chars().take(71).collect::<String>())
            } else {
                line.to_string()
            })
        };
        trace.slice = rep
            .cycles
            .iter()
            .map(|c| SliceCycle {
                cycle: c.cycle,
                lines: c
                    .lines
                    .iter()
                    .map(|l| SliceLine {
                        file: l.file.clone(),
                        line: l.line,
                        text: text(l),
                    })
                    .collect(),
            })
            .collect();
        let join = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(", ");
        let mut limits: Vec<String> = Vec::new();
        if !rep.widened.is_empty() {
            limits.push(format!(
                "cell type(s) the evaluator does not know, their whole fan-in kept: {}",
                join(&rep.widened)
            ));
        }
        if !rep.too_wide.is_empty() {
            limits.push(format!(
                "net(s) or word operand(s) wider than the evaluator's {}-bit value, left unknown \
                 and every arm they fed kept: {}",
                crate::adapter::yosys::netlist::CARRIER_BITS,
                join(&rep.too_wide)
            ));
        }
        if !rep.no_value.is_empty() {
            limits.push(format!(
                "register(s) or input(s) with no value in the trace, left unknown and every arm \
                 they fed kept: {}",
                join(&rep.no_value)
            ));
        }
        trace.slice_status = Some(if !limits.is_empty() {
            status("widened", Some(limits.join("; ")))
        } else if trace.slice.is_empty() {
            status(
                "unavailable",
                Some(if rep.unknown_seeds.is_empty() {
                    "the property reads no public net of the netlist".to_string()
                } else {
                    format!(
                        "the property's atoms are not public nets of the netlist: {}",
                        rep.unknown_seeds.join(", ")
                    )
                }),
            )
        } else {
            status("exact", None)
        });
    }
}

/// What a [`Trace`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum TraceKind {
    /// Reset → the failing step (a safety violation).
    Finite,
    /// Reset → a prefix → a cycle repeated forever (`loop_start` marks it): a liveness stall.
    Lasso,
    /// Reset → a closed trap the target is never reached from again (a refuted `AG EF`).
    Trap,
    /// No path: the `unreachable_target` atoms are never reached from reset (a refuted `EF`).
    Unreachable,
    /// Reset → the injections of a fault attack that reaches its target (`steps[].faults`).
    Attack,
}

/// One fault injection on a [`TraceStep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct TraceFault {
    /// The register overwritten.
    pub site: String,
    /// The value written, when it fits 64 bits.
    pub value: Option<u64>,
    /// The value in hexadecimal, at any width.
    pub hex: String,
}

/// One step of a [`Trace`]: the state at `cycle` and what drives the step out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct TraceStep {
    pub cycle: usize,
    /// Register cells (RTL); empty for a CTXDSL step, which names its state in `state_name`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<CexCellView>,
    /// The CTXDSL state's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_name: Option<String>,
    /// The input assignment of this cycle (RTL), so the trace can be replayed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<CexCellView>,
    /// mununu#1487 — on a design with several independent clocks, the clocks that tick at this
    /// step; the registers of every other clock keep their value. An empty list is a step at
    /// which none ticks. Absent when the model has one clock, and at a step whose inputs the
    /// engine did not record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<Vec<String>>,
    /// Faults injected in this cycle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faults: Vec<TraceFault>,
    /// The labels of the transition out of this step (CTXDSL).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Cells the verifier added to the model (see [`is_monitor_cell`]): the property monitor's
    /// latches, `$past` shadows, fault-rewrite state. Kept for debugging, apart from `state`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitor: Vec<CexCellView>,
    /// mununu#1369 — the named signals the row's property reads that are neither a register
    /// nor an input but a function of them (a register seen through the asynchronous reset of
    /// an input the run did not declare, an output of combinational logic), with the value the
    /// model gives each at this step. A signal the property does not read is not listed; one
    /// with no value at this step is absent here and named in the trace's `signal_gaps`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<CexCellView>,
}

/// mununu#1369 — a signal the property reads that has no value over a run of steps, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct SignalGap {
    pub signal: String,
    /// The first step without a value.
    pub from: usize,
    /// The last one, inclusive.
    pub through: usize,
    pub reason: String,
}

/// Replay artefacts attached to a [`Trace`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct TraceReplay {
    /// The Verilator testbench (`--emit-testbench` / `emit_testbench`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub testbench: Option<TestbenchView>,
    /// `replay.gtkw` — a GTKWave save file listing the clock, the trace's inputs and the registers
    /// it names, so `gtkwave replay.vcd replay.gtkw` opens on the scene (2026-10-29).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtkw: Option<String>,
    /// Where the CLI wrote the files (`--emit-testbench DIR/<property>`); absent over HTTP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// The bench built and run (`--replay` / `replay: true`); absent when not requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ReplayResultView>,
    /// Why no testbench was generated although one was asked for and the row has a path to
    /// replay (mununu#1176): a source path, the top module's name, or the clock's or the
    /// reset's name is outside what the bench can write. `testbench` and `gtkw` are then
    /// absent; absent itself when the bench was generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_generated: Option<String>,
}

impl TraceReplay {
    /// The entry of a row whose bench was asked for and not generated, with the reason. When
    /// the run was asked for too (`replay_requested`), `result` says `unavailable` with the same
    /// reason, so a consumer that reads only `result.outcome` is not told nothing.
    pub fn without_bench(why: &str, replay_requested: bool) -> Self {
        TraceReplay {
            result: replay_requested.then(|| {
                ReplayResultView::from_run(
                    0,
                    None,
                    Err(format!("the testbench was not generated: {why}").into()),
                )
            }),
            not_generated: Some(why.to_string()),
            ..TraceReplay::default()
        }
    }
}

/// The replay's verdict: the bench ran under Verilator and compared the trace cycle by cycle, or
/// could not run and says why (2026-10-29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct ReplayResultView {
    /// What the comparison of the registers says: `"match"` (at least one comparison, none
    /// disagrees) | `"mismatch"` | `"nothing-compared"` (the bench ran and compared no
    /// register: every cell the trace names was left out, see `testbench.skipped` —
    /// mununu#1207, it used to read `match`) | `"unavailable"` | `"timed-out"` (the build or
    /// the run of the bench was stopped at the tool time limit, mununu#1223: nothing is known
    /// about the trace, and `reason` names the setting that waits longer).
    pub outcome: String,
    /// Why the replay gave no verdict: for `unavailable`, Verilator or `make` missing or a
    /// compile error; for `timed-out`, the limit that stopped it and the variable that moves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The (cycle, register) comparisons the bench makes.
    pub checks: usize,
    pub mismatches: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_mismatch: Option<ReplayMismatchView>,
    /// Verilator's `Assertion failed` lines: the design's own assertion firing on the final state.
    pub assertions: Vec<String>,
    /// mununu#1255 — on a row that is a violated `assert` of the design with a finite path,
    /// whether Verilator reported that assertion failing: `"fired"` | `"not-fired"` |
    /// `"another-fired"` (assertions failed, none at this row's source line). Absent on any
    /// other row (an annotation, a `cover`, a lasso), where no assertion is expected, and when
    /// the replay is `unavailable`. An empty `assertions` alone does not tell "did not fire"
    /// from "none expected".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertion: Option<String>,
    /// What a reader must not conclude from `outcome` alone: set when nothing was compared, and
    /// when the row's assertion did not fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `replay.vcd`'s size in bytes, when `make trace` wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcd_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verilator: Option<String>,
    /// The bench's own lines: verdict, mismatches, assertions, the VCD line.
    pub log: String,
}

/// The first comparison that disagreed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct ReplayMismatchView {
    pub cycle: u32,
    pub register: String,
    pub got: String,
    pub expected: String,
}

impl ReplayResultView {
    /// The view of a run, or of the reason it could not happen. `expected` is the row's own
    /// assertion when the replay should show it failing
    /// ([`crate::adapter::verilator::replay::ExpectedAssertion`]). The one place both surfaces
    /// build the view, so what a replay confirmed is said the same on each.
    pub fn from_run(
        checks: usize,
        expected: Option<&crate::adapter::verilator::replay::ExpectedAssertion>,
        run: Result<
            crate::adapter::verilator::replay::ReplayRun,
            crate::adapter::verilator::replay::ReplayStop,
        >,
    ) -> Self {
        use crate::adapter::verilator::replay::{AssertionSeen, assertion_seen};
        match run {
            Ok(r) => {
                let outcome = match r.parse.matched {
                    Some(true) if checks == 0 => "nothing-compared",
                    Some(true) => "match",
                    _ => "mismatch",
                };
                let seen = expected.map(|e| assertion_seen(e, &r.parse.assertions));
                let mut notes: Vec<String> = Vec::new();
                if outcome == "nothing-compared" {
                    notes.push(
                        "the testbench compared no register with the trace (each cell the trace \
                         names was left out, with its reason, in the testbench's `skipped`), so \
                         this replay does not show that the design follows the trace"
                            .to_string(),
                    );
                }
                let at = expected
                    .and_then(|e| e.at.as_ref())
                    .map(|l| format!(" ({}:{})", l.file, l.line))
                    .unwrap_or_default();
                match seen {
                    Some(AssertionSeen::NotFired) if outcome != "mismatch" => notes.push(format!(
                        "Verilator did not report this row's assertion{at} failing on the edge \
                         after the last state. The replay cannot tell which of two it is: the \
                         design does not violate the property on this run (the trace is then a \
                         run of the model the design does not have — a mununu defect, please \
                         report it with the testbench), or Verilator does not check this \
                         assertion as written"
                    )),
                    Some(AssertionSeen::AnotherFired) => notes.push(format!(
                        "an assertion of the design failed in the replay, but none at this \
                         row's source line{at}: the failure shown is not evidence for this row"
                    )),
                    _ => {}
                }
                ReplayResultView {
                    outcome: outcome.to_string(),
                    reason: None,
                    checks,
                    mismatches: r.parse.mismatches,
                    first_mismatch: r.parse.first_mismatch.map(|m| ReplayMismatchView {
                        cycle: m.cycle,
                        register: m.register,
                        got: m.got,
                        expected: m.expected,
                    }),
                    assertions: r.parse.assertions,
                    assertion: seen.map(|s| s.tag().to_string()),
                    note: (!notes.is_empty()).then(|| notes.join("; ")),
                    vcd_bytes: r.vcd_bytes,
                    verilator: Some(r.verilator_version),
                    log: r.log,
                }
            }
            Err(stop) => ReplayResultView {
                outcome: if stop.timed_out {
                    "timed-out"
                } else {
                    "unavailable"
                }
                .to_string(),
                reason: Some(stop.reason),
                checks,
                mismatches: 0,
                first_mismatch: None,
                assertions: Vec::new(),
                assertion: None,
                note: None,
                vcd_bytes: None,
                verilator: None,
                log: String::new(),
            },
        }
    }
}

/// The one counterexample shape of 0.5, shared by every verb that returns a path: RTL rows fill
/// `state` / `inputs` / `faults`, CTXDSL rows fill `state_name` / `labels`. A two-player
/// strategy stays its own object, and the counterstrategy graph stays a view.
///
/// In memory a trace always holds its steps. What is written (JSON, and the published schema)
/// is [`TraceWire`], built in the one place every report passes through, this type's
/// `Serialize`: a path longer than [`RUN_ENCODED_ABOVE`] steps ships its cells as runs
/// (mununu#1258). The fields are documented on the wire type, which is what a consumer reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    pub kind: TraceKind,
    pub steps: Vec<TraceStep>,
    pub loop_start: Option<usize>,
    pub unreachable_target: Vec<String>,
    pub replay: Option<TraceReplay>,
    pub sources: Vec<CellSource>,
    pub slice: Vec<SliceCycle>,
    pub slice_status: Option<SliceStatus>,
    pub repair_candidates: Vec<RepairCandidate>,
    pub localization: Option<RepairStatus>,
    /// mununu#1369 — the steps at which a signal of [`TraceStep::signals`] has no value.
    pub signal_gaps: Vec<SignalGap>,
}

/// mununu#1258 — a path of more steps than this is written run-length encoded. A step of an RTL
/// trace is a few hundred bytes (each cell as `{register, value, hex, bits}`), so a path of a
/// thousand steps is under a megabyte as it stands; the 419,201-step path of a video-timing
/// counter was 806 MB.
pub const RUN_ENCODED_ABOVE: usize = 1_000;

/// What a [`Trace`] is written as: the same fields, with `length` always, and on a long path
/// `encoding: "runs"`, `runs` in place of `steps`, and `slice` entries that span cycles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "api", schemars(rename = "Trace"))]
pub struct TraceWire<'a> {
    pub kind: &'a TraceKind,
    /// The number of steps of the path (mununu#1258), whichever way they are written: the
    /// length of `steps`, or the number of steps `runs` describe.
    pub length: usize,
    /// Absent: every step is in `steps`. `"runs"` (mununu#1258): the path has more than 1,000
    /// steps, `steps` is empty, and `runs` holds every cell's value at every step — nothing is
    /// left out. `slice` entries then carry `through`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<&'static str>,
    pub steps: &'a [TraceStep],
    /// Under `encoding: "runs"`: one entry per cell (a register, an input, a cell the verifier
    /// added), in the order of the first step that shows it, each with its values over the
    /// whole path as runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<CellRuns>,

    /// For a `lasso`: the index into `steps` the last step loops back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_start: Option<usize>,
    /// For `unreachable`: the target atoms no path reaches.
    #[serde(default, skip_serializing_if = "no_items")]
    pub unreachable_target: &'a [String],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<&'a TraceReplay>,
    /// Where each cell the trace shows lives in the RTL (2026-10-29): the legend, in the order
    /// of the first step's cells. Empty when the source map is unavailable (`diagnostics.source_map`).
    #[serde(default, skip_serializing_if = "no_items")]
    pub sources: &'a [CellSource],
    /// The trace-relative slice (2026-10-30): per cycle, the RTL lines that decided the values the
    /// property read — the branches taken and the operands that controlled them, nothing else
    /// ([`crate::adapter::yosys::netlist::Netlist::slice`]). Empty when unavailable; `slice_status`
    /// says why, and whether an unevaluated cell widened it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceCycleWire<'a>>,
    /// `exact` (every cell on the path was evaluated), `widened` (a cell type the evaluator does
    /// not know kept its whole fan-in — the slice is never smaller than the truth) or
    /// `unavailable` (no netlist, source lines rewritten by the oracle's sv2v, no public net among the
    /// property's atoms), with the reason. Absent on a trace no slice was attempted for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_status: Option<&'a SliceStatus>,
    /// Repair candidates (2026-10-30, `--localize`): with this trace's inputs fixed, the registers
    /// whose next-state function, if free at the named cycles, would let the property survive the
    /// whole trace — candidates, never causes ([`crate::adapter::btor2::repair`]). Empty when
    /// localisation was not requested or found none; `localization` says which.
    #[serde(default, skip_serializing_if = "no_items")]
    pub repair_candidates: &'a [RepairCandidate],
    /// `done` (every candidate register was queried), `partial` (a cap or budget cut the query
    /// short — `reason` says what), `none` (no single-register change avoids the violation within
    /// the trace's length) or `unavailable` (no trace to fix inputs from, the model could not be
    /// queried). Absent when `--localize` was not requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localization: Option<&'a RepairStatus>,
    /// mununu#1369 — the steps at which a signal the property reads (a step's `signals`) has
    /// no value, each with the reason. Empty when every such signal has a value at every step,
    /// and when the property reads no signal besides registers and inputs.
    #[serde(default, skip_serializing_if = "no_items")]
    pub signal_gaps: &'a [SignalGap],
}

fn no_items<T>(items: &&[T]) -> bool {
    items.is_empty()
}

/// One cell's values over a whole path, as runs (`encoding: "runs"`, mununu#1258).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct CellRuns {
    pub register: String,
    /// Where a step would list the cell: `"state"`, `"inputs"`, `"monitor"` or `"signals"`.
    pub role: &'static str,
    /// The cell's width in bits.
    pub bits: u32,
    /// In step order, without overlap. A step no run covers does not show the cell.
    pub runs: Vec<ValueRun>,
}

/// A run of consecutive steps of one cell: the value at `from`, and how it moves to `through`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct ValueRun {
    /// The first step of the run.
    pub from: usize,
    /// The last step of the run, inclusive.
    pub through: usize,
    /// The value at `from` when it fits 64 bits, else `null` (read `hex`).
    pub value: Option<u64>,
    /// The value at `from`: `0x` + the value zero-padded to the cell's width.
    pub hex: String,
    /// Absent: the cell holds the value over the whole run. Present: a counter — the value at
    /// step `from + k` is `value + k × stride`, modulo 2^`bits` (a down-counter's stride is
    /// 2^`bits` − 1). Only on a cell of at most 64 bits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stride: Option<u64>,
}

/// A slice entry as written: one cycle, or under `encoding: "runs"` a run of consecutive
/// cycles with the same lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "api", schemars(rename = "SliceCycle"))]
pub struct SliceCycleWire<'a> {
    /// The step of the trace whose values these lines decided (the transition out of it).
    pub cycle: usize,
    /// Under `encoding: "runs"`, when the same lines decided every cycle from `cycle` to this
    /// one, inclusive (mununu#1258). Absent on an entry for one cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<usize>,
    pub lines: &'a [SliceLine],
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// One cell's `(step, cell)` occurrences, in step order, as runs: a run extends while the steps
/// are consecutive, the width is the same, and the value holds or moves by the run's stride.
fn value_runs(occurrences: &[(usize, &CexCellView)]) -> Vec<ValueRun> {
    let mut runs: Vec<ValueRun> = Vec::new();
    // The value at the run's last step, and the run's width.
    let mut last: Option<(&CexCellView, u32)> = None;
    for &(step, cell) in occurrences {
        if let (Some(run), Some((prev, bits))) = (runs.last_mut(), last)
            && step == run.through + 1
            && cell.bits == bits
        {
            let len = run.through - run.from + 1;
            let step_from = |a: u64, stride: u64| a.wrapping_add(stride) & mask(bits);
            let fits = match run.stride {
                // A run of one step: it becomes a held run, or a counter with the stride seen.
                None if len == 1 => {
                    if cell.hex == prev.hex {
                        true
                    } else if let (Some(a), Some(b)) = (prev.value, cell.value) {
                        run.stride = Some(b.wrapping_sub(a) & mask(bits));
                        true
                    } else {
                        false
                    }
                }
                // A held run: the same text, which also covers a cell wider than 64 bits.
                None => cell.hex == prev.hex,
                Some(stride) => matches!(
                    (prev.value, cell.value),
                    (Some(a), Some(b)) if step_from(a, stride) == b
                ),
            };
            if fits {
                run.through = step;
                last = Some((cell, bits));
                continue;
            }
        }
        runs.push(ValueRun {
            from: step,
            through: step,
            value: cell.value,
            hex: cell.hex.clone(),
            stride: None,
        });
        last = Some((cell, cell.bits));
    }
    runs
}

impl Trace {
    /// The path's cells as runs, when the path is written that way: more than
    /// [`RUN_ENCODED_ABOVE`] steps, each numbered by its position, none with a CTXDSL state
    /// name, a label or a fault (those belong to a step and have no cell to run over; such a
    /// path, however long, ships its steps).
    fn cell_runs(&self) -> Option<Vec<CellRuns>> {
        if self.steps.len() <= RUN_ENCODED_ABOVE
            || self.steps.iter().enumerate().any(|(i, s)| {
                s.cycle != i
                    || s.state_name.is_some()
                    || !s.labels.is_empty()
                    || !s.faults.is_empty()
            })
        {
            return None;
        }
        // (role, register) → its occurrences, in the order of first appearance.
        let mut order: Vec<(&'static str, &str)> = Vec::new();
        let mut cells: std::collections::HashMap<(&'static str, &str), Vec<(usize, &CexCellView)>> =
            std::collections::HashMap::new();
        for (i, step) in self.steps.iter().enumerate() {
            for (role, list) in [
                ("state", &step.state),
                ("inputs", &step.inputs),
                ("monitor", &step.monitor),
                ("signals", &step.signals),
            ] {
                for cell in list {
                    let key = (role, cell.register.as_str());
                    let seen = cells.entry(key).or_insert_with(|| {
                        order.push(key);
                        Vec::new()
                    });
                    // A cell listed twice in one step has no run form: ship the steps.
                    if seen.last().is_some_and(|(at, _)| *at == i) {
                        return None;
                    }
                    seen.push((i, cell));
                }
            }
        }
        Some(
            order
                .into_iter()
                .map(|key| {
                    let occurrences = &cells[&key];
                    CellRuns {
                        register: key.1.to_string(),
                        role: key.0,
                        bits: occurrences.first().map_or(0, |(_, c)| c.bits),
                        runs: value_runs(occurrences),
                    }
                })
                .collect(),
        )
    }

    /// The trace as it is written. The one place a long path becomes runs: every report that
    /// carries a trace serializes it through here.
    pub fn wire(&self) -> TraceWire<'_> {
        let runs = self.cell_runs();
        let encoded = runs.is_some();
        let mut slice: Vec<SliceCycleWire<'_>> = Vec::new();
        for entry in &self.slice {
            if encoded
                && let Some(prev) = slice.last_mut()
                && prev.through.unwrap_or(prev.cycle) + 1 == entry.cycle
                && prev.lines == entry.lines.as_slice()
            {
                prev.through = Some(entry.cycle);
                continue;
            }
            slice.push(SliceCycleWire {
                cycle: entry.cycle,
                through: None,
                lines: &entry.lines,
            });
        }
        TraceWire {
            kind: &self.kind,
            length: self.steps.len(),
            encoding: encoded.then_some("runs"),
            steps: if encoded { &[] } else { &self.steps },
            runs: runs.unwrap_or_default(),
            loop_start: self.loop_start,
            unreachable_target: &self.unreachable_target,
            replay: self.replay.as_ref(),
            sources: &self.sources,
            slice,
            slice_status: self.slice_status.as_ref(),
            repair_candidates: &self.repair_candidates,
            localization: self.localization.as_ref(),
            signal_gaps: &self.signal_gaps,
        }
    }
}

impl Serialize for Trace {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.wire().serialize(serializer)
    }
}

#[cfg(feature = "api")]
impl schemars::JsonSchema for Trace {
    fn schema_name() -> String {
        "Trace".to_string()
    }
    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        TraceWire::json_schema(generator)
    }
}

/// One cycle of a counterexample's trace-relative slice (2026-10-30).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct SliceCycle {
    /// The step of the trace whose values these lines decided (the transition out of it).
    pub cycle: usize,
    pub lines: Vec<SliceLine>,
}

/// One RTL line of a slice, with its text when the run holds the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct SliceLine {
    pub file: String,
    pub line: u32,
    /// The line as written, trimmed, at most 72 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// What limited a slice: `exact` | `widened` | `unavailable`, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct SliceStatus {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One repair candidate (2026-10-30): a register whose next-state function, freed at `cycles`,
/// lets the property survive the trace with the trace's inputs fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct RepairCandidate {
    pub register: String,
    /// The steps at which the override acts (the transition out of each).
    pub cycles: Vec<usize>,
    /// The value the override gives the register at each of `cycles`, as hex.
    pub values: Vec<String>,
    /// The statements that write the register (the candidate lines to read).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<SourceLoc>,
    /// The property reads this register directly: a change here changes what is measured, not
    /// what happens — reported, in its own bucket.
    pub reads_property: bool,
}

/// What limited a localisation: `done` | `partial` | `none` | `unavailable`, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(schemars::JsonSchema))]
pub struct RepairStatus {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Register cells of one state, in the wire shape (`value` when it fits 64 bits, `hex` always).
pub fn cex_cells(
    state: &[(String, crate::adapter::btor2::cex_value::CexValue)],
) -> Vec<CexCellView> {
    state
        .iter()
        .map(|(register, value)| CexCellView {
            register: register.clone(),
            value: value.as_u64(),
            hex: value.to_hex(),
            bits: value.bits(),
        })
        .collect()
}

impl Trace {
    /// The finite path of a native BMC witness (states with their inputs).
    pub fn from_bmc(trace: &crate::adapter::btor2::native_bmc::BmcTrace) -> Trace {
        Trace::from_cells(
            trace.states.iter().map(|s| cex_cells(s)).collect(),
            Vec::new(),
            trace.inputs.iter().map(|s| cex_cells(s)).collect(),
            Vec::new(),
            false,
        )
    }

    /// The environment's starvation lasso of an unrealizable recurrence game. The lasso records
    /// values, not register widths, so each cell's `bits` is its value's bit length.
    pub fn from_stall_lasso(lasso: &crate::adapter::btor2::symbolic_bitblast::StallLasso) -> Trace {
        let states = |rows: &[std::collections::BTreeMap<String, u128>]| -> Vec<Vec<CexCellView>> {
            rows.iter()
                .map(|st| {
                    st.iter()
                        .map(|(register, v)| CexCellView {
                            register: register.clone(),
                            value: u64::try_from(*v).ok(),
                            hex: format!("0x{v:x}"),
                            bits: (128 - v.leading_zeros()).max(1),
                        })
                        .collect()
                })
                .collect()
        };
        Trace::from_cells(
            states(&lasso.prefix),
            states(&lasso.cycle),
            states(&lasso.inputs),
            Vec::new(),
            false,
        )
    }

    /// A CEGAR counter-trace over abstract cells: each step's state lists the predicates as
    /// 1-bit cells (the cell's valuation), `kind` is `trap` when the path ends in a trap.
    pub fn from_cegar(ct: &crate::adapter::btor2::cegar::CounterTrace) -> Trace {
        let steps = ct
            .steps
            .iter()
            .map(|c| {
                c.valuation
                    .iter()
                    .map(|(p, v)| CexCellView {
                        register: p.clone(),
                        value: Some(u64::from(*v)),
                        hex: format!("0x{}", u8::from(*v)),
                        bits: 1,
                    })
                    .collect()
            })
            .collect();
        Trace::from_cells(steps, Vec::new(), Vec::new(), Vec::new(), ct.ends_in_trap)
    }

    /// A fault attack: one step per cycle up to `depth` (or the last injection), each with the
    /// injections made in it. The adversary search records the injections, not the states.
    pub fn attack(
        depth: Option<usize>,
        events: &[crate::adapter::btor2::fault::FaultEvent],
    ) -> Trace {
        let last = depth
            .or_else(|| events.iter().map(|e| e.cycle).max())
            .unwrap_or(0);
        let steps = (0..=last)
            .map(|cycle| TraceStep {
                ticks: None,
                cycle,
                state: Vec::new(),
                state_name: None,
                inputs: Vec::new(),
                faults: events
                    .iter()
                    .filter(|e| e.cycle == cycle)
                    .map(|e| TraceFault {
                        site: e.site.clone(),
                        value: e.value.as_u64(),
                        hex: e.value.to_hex(),
                    })
                    .collect(),
                labels: Vec::new(),
                monitor: Vec::new(),
                signals: Vec::new(),
            })
            .collect();
        Trace {
            kind: TraceKind::Attack,
            steps,
            loop_start: None,
            unreachable_target: Vec::new(),
            replay: None,
            sources: Vec::new(),
            slice: Vec::new(),
            slice_status: None,
            repair_candidates: Vec::new(),
            localization: None,
            signal_gaps: Vec::new(),
        }
    }

    /// A trace from register-cell states: `prefix` then `cycle` (a lasso when `cycle` is
    /// non-empty), `inputs[i]` driving step `i`; `trap` marks a reset → trap path.
    pub fn from_cells(
        prefix: Vec<Vec<CexCellView>>,
        cycle: Vec<Vec<CexCellView>>,
        inputs: Vec<Vec<CexCellView>>,
        unreachable_target: Vec<String>,
        trap: bool,
    ) -> Trace {
        let loop_start = (!cycle.is_empty()).then_some(prefix.len());
        let mut inputs = inputs.into_iter();
        let steps: Vec<TraceStep> = prefix
            .into_iter()
            .chain(cycle)
            .enumerate()
            .map(|(i, state)| TraceStep {
                ticks: None,
                cycle: i,
                state,
                state_name: None,
                inputs: inputs.next().unwrap_or_default(),
                faults: Vec::new(),
                labels: Vec::new(),
                monitor: Vec::new(),
                signals: Vec::new(),
            })
            .collect();
        let kind = if !unreachable_target.is_empty() && steps.is_empty() {
            TraceKind::Unreachable
        } else if loop_start.is_some() {
            TraceKind::Lasso
        } else if trap {
            TraceKind::Trap
        } else {
            TraceKind::Finite
        };
        Trace {
            kind,
            steps,
            loop_start,
            unreachable_target,
            replay: None,
            sources: Vec::new(),
            slice: Vec::new(),
            slice_status: None,
            repair_candidates: Vec::new(),
            localization: None,
            signal_gaps: Vec::new(),
        }
    }
}

impl Trace {
    /// A CTXDSL path: `states` by name, `labels[i]` on the step out of `states[i]`, a lasso when
    /// `loop_start` names the state the last one steps back to.
    pub fn from_states(states: &[String], labels: &[String], loop_start: Option<usize>) -> Trace {
        let steps = states
            .iter()
            .enumerate()
            .map(|(i, name)| TraceStep {
                ticks: None,
                cycle: i,
                state: Vec::new(),
                state_name: Some(name.clone()),
                inputs: Vec::new(),
                faults: Vec::new(),
                labels: labels.get(i).into_iter().cloned().collect(),
                monitor: Vec::new(),
                signals: Vec::new(),
            })
            .collect();
        Trace {
            kind: if loop_start.is_some() {
                TraceKind::Lasso
            } else {
                TraceKind::Finite
            },
            steps,
            loop_start,
            unreachable_target: Vec::new(),
            replay: None,
            sources: Vec::new(),
            slice: Vec::new(),
            slice_status: None,
            repair_candidates: Vec::new(),
            localization: None,
            signal_gaps: Vec::new(),
        }
    }
}

/// `serialize_with` helpers that write the core CTXDSL diagnostics (paths kept as state-name
/// lists) in the [`Trace`] shape, so the CLI and the API emit one form.
pub mod ser {
    use super::Trace;
    use serde::Serializer;

    /// An optional state-name path as an optional finite trace.
    pub fn state_path_opt<S: Serializer>(
        path: &Option<Vec<String>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let t = path.as_ref().map(|p| Trace::from_states(p, &[], None));
        serde::Serialize::serialize(&t, s)
    }

    /// State-name paths as finite traces.
    pub fn state_paths<S: Serializer>(paths: &[Vec<String>], s: S) -> Result<S::Ok, S::Error> {
        let t: Vec<Trace> = paths
            .iter()
            .map(|p| Trace::from_states(p, &[], None))
            .collect();
        serde::Serialize::serialize(&t, s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mununu#1369 — a step's signals are written under `signals`, a gap under `signal_gaps`,
    /// both absent when empty; a signal is named by its top-level alias, as a register is; and
    /// a path written as runs carries the signals as cells of role `signals`.
    #[test]
    fn x1369_a_trace_writes_its_signals_and_their_gaps() {
        use crate::adapter::btor2::cex_value::CexValue;
        // `y = q + d`, the name `u.y` on the operator; `q` counts.
        let model = "\
1 sort bitvec 4
2 input 1 d
3 state 1 q
4 zero 1
5 init 1 3 4
6 one 1
7 add 1 3 6
8 next 1 3 7
9 add 1 3 2 u.y
";
        let file = crate::adapter::btor2::parser::parse(model).expect("parses");
        let names = TraceNames {
            aliases: [("u.y".to_string(), "y".to_string())].into_iter().collect(),
            model: Some(TraceModel(std::sync::Arc::new(file))),
            ..TraceNames::default()
        };
        let frames = |name: &str, values: &[u64]| -> Vec<Vec<(String, CexValue)>> {
            values
                .iter()
                .map(|v| vec![(name.to_string(), CexValue::from_u64(*v, 4))])
                .collect()
        };
        let build = |n: u64, inputs: Vec<Vec<(String, CexValue)>>| -> Trace {
            let states = frames("q", &(0..n).map(|i| i % 16).collect::<Vec<_>>());
            let mut trace = names.tidy(Trace::from_cells(
                states.iter().map(|s| cex_cells(s)).collect(),
                Vec::new(),
                inputs.iter().map(|s| cex_cells(s)).collect(),
                Vec::new(),
                false,
            ));
            names.attach_signals(&mut trace, &["u.y".to_string()], &states, &inputs);
            trace
        };

        // `d` is 5 at the first step and not given at the second.
        let mut inputs = frames("d", &[5]);
        inputs.push(Vec::new());
        let trace = build(2, inputs);
        let json = serde_json::to_value(&trace).expect("serializes");
        assert_eq!(
            json["steps"][0]["signals"],
            serde_json::json!([{"register": "y", "value": 5, "hex": "0x5", "bits": 4}])
        );
        assert!(json["steps"][1].get("signals").is_none(), "{json}");
        assert_eq!(json["signal_gaps"][0]["signal"], "y");
        assert_eq!(json["signal_gaps"][0]["from"], 1);
        assert_eq!(json["signal_gaps"][0]["through"], 1);

        // Nothing read besides cells: neither field is written.
        let mut plain = names.tidy(Trace::from_cells(
            frames("q", &[0]).iter().map(|s| cex_cells(s)).collect(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
        ));
        names.attach_signals(&mut plain, &["q".to_string()], &frames("q", &[0]), &[]);
        let json = serde_json::to_value(&plain).expect("serializes");
        assert!(json["steps"][0].get("signals").is_none(), "{json}");
        assert!(json.get("signal_gaps").is_none(), "{json}");

        // A path of more than 1,000 steps: `y` is a cell of role `signals`, with its runs.
        let n = RUN_ENCODED_ABOVE as u64 + 24;
        let trace = build(n, frames("d", &vec![3; n as usize]));
        let json = serde_json::to_value(&trace).expect("serializes");
        assert_eq!(json["encoding"], "runs");
        let y = json["runs"]
            .as_array()
            .expect("runs")
            .iter()
            .find(|c| c["register"] == "y")
            .expect("y among the runs");
        assert_eq!(y["role"], "signals");
        assert_eq!(y["runs"][0]["from"], 0);
        assert_eq!(y["runs"][0]["value"], 3);
        assert_eq!(y["runs"][0]["stride"], 1);
    }

    fn cell(register: &str, value: u64) -> CexCellView {
        CexCellView {
            register: register.into(),
            value: Some(value),
            hex: format!("0x{value:x}"),
            bits: 3,
        }
    }

    /// Every cell the lift, the property monitor or the fault rewrite adds is a monitor cell; a
    /// design register is not, including a for-generate name (`gen$1.q`) or a sampled input.
    #[test]
    fn monitor_cells_are_the_ones_the_verifier_adds() {
        for name in [
            "mununu_wit_3",
            "mununu_fault_cnt",
            "__mununu_oob__",
            "running__past",
            "x__bits_2",
            "req__popcount",
            "flow$next",
        ] {
            assert!(is_monitor_cell(name), "{name}");
        }
        for name in ["state_q", "u_core.cnt_q", "gen$1.q", "flow"] {
            assert!(!is_monitor_cell(name), "{name}");
        }
    }

    /// An injection is reported on the cycle it fires and nowhere else: not during the warm-up,
    /// not past the budget; the fault inputs and the clock leave `inputs` either way.
    #[test]
    fn faults_are_the_injections_that_fire() {
        let names = TraceNames {
            clocks: vec!["clk".into()],
            fault_inputs: vec![FaultInputs {
                enable: "mununu_fault_en_0".into(),
                value: "mununu_fault_val_0".into(),
                site: "q".into(),
            }],
            fault_warmup: 2,
            fault_budget: Some(1),
            sources: Vec::new(),
            source_map: None,
            source_map_partial: false,
            ..Default::default()
        };
        let step = |en: u64| {
            vec![
                cell("clk", 0),
                cell("go", 1),
                cell("mununu_fault_en_0", en),
                cell("mununu_fault_val_0", 5),
            ]
        };
        let trace = names.tidy(Trace::from_cells(
            vec![vec![cell("q", 0)]; 4],
            Vec::new(),
            vec![step(1), step(0), step(1), step(1)],
            Vec::new(),
            false,
        ));
        let fired: Vec<Vec<String>> = trace
            .steps
            .iter()
            .map(|s| {
                s.faults
                    .iter()
                    .map(|f| format!("{}:={:?}", f.site, f.value))
                    .collect()
            })
            .collect();
        assert_eq!(
            fired,
            vec![vec![], vec![], vec!["q:=Some(5)".to_string()], vec![]]
        );
        for s in &trace.steps {
            let inputs: Vec<_> = s.inputs.iter().map(|c| c.register.as_str()).collect();
            assert_eq!(inputs, ["go"]);
        }
    }

    /// An alias never collides with a register the state already names, and the clock leaves
    /// the inputs while every other input stays.
    #[test]
    fn an_alias_yields_to_a_register_already_named_and_clocks_leave_the_inputs() {
        let names = TraceNames {
            aliases: [
                ("u.a".to_string(), "a".to_string()),
                ("u.b".to_string(), "b".to_string()),
            ]
            .into(),
            clocks: vec!["clk".into()],
            ..Default::default()
        };
        let (design, monitor) = names.split_state(&[cell("u.a", 1), cell("a", 2), cell("u.b", 3)]);
        let regs: Vec<_> = design.iter().map(|c| c.register.as_str()).collect();
        assert_eq!(regs, ["u.a", "a", "b"]);
        assert!(monitor.is_empty());
        let inputs = names.inputs(&[cell("clk", 0), cell("go", 1)]);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].register, "go");
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    /// The `involves:` text line: files sorted, runs of consecutive lines collapsed, duplicates
    /// dropped, a file's lines never merged across a file boundary.
    #[test]
    fn source_lines_compact_into_ranges_per_file() {
        let at = |file: &str, line: u32| SourceLoc {
            file: file.into(),
            line,
        };
        assert_eq!(
            compact_lines(&[
                at("pump_pair_sva.sv", 16),
                at("pump_pair.sv", 52),
                at("pump_pair.sv", 24),
                at("pump_pair.sv", 25),
                at("pump_pair.sv", 31),
                at("pump_pair.sv", 25),
                at("pump_pair.sv", 53),
                at("pump_pair.sv", 54),
            ]),
            "pump_pair.sv:24-25, 31, 52-54; pump_pair_sva.sv:16"
        );
        assert_eq!(compact_lines(&[]), "");
        assert_eq!(
            compact_lines(&[at("a.sv", 9), at("b.sv", 10)]),
            "a.sv:9; b.sv:10"
        );
    }

    #[test]
    fn a_yosys_src_attribute_parses_to_its_file_and_first_line() {
        let loc = SourceLoc::parse_yosys_src("../../rtl/pump_pair.sv:32.24").unwrap();
        assert_eq!((loc.file.as_str(), loc.line), ("pump_pair.sv", 32));
        assert_eq!(
            SourceLoc::parse_yosys_src("a/b.sv:61.24-61.61|a/b.sv:62.1")
                .unwrap()
                .line,
            61
        );
        assert_eq!(SourceLoc::parse_yosys_src("standalone.sv"), None);
        assert_eq!(loc.to_string(), "pump_pair.sv:32");
    }

    /// The legend follows the trace: the first step's state cells then its inputs, in order, for
    /// the cells the map knows; the clock is not an input the trace lists, and a monitor cell has
    /// no RTL home.
    #[test]
    fn the_legend_lists_the_traces_cells_with_their_lines_in_trace_order() {
        use crate::adapter::btor2::cex_value::CexValue;
        let loc = |l: u32| SourceLoc {
            file: "pump_pair.sv".into(),
            line: l,
        };
        let names = TraceNames {
            clocks: vec!["clk".into()],
            sources: vec![
                CellSource {
                    cell: "flow".into(),
                    kind: "input".into(),
                    declared: Some(loc(25)),
                    assigned: vec![],
                },
                CellSource {
                    cell: "state_q".into(),
                    kind: "register".into(),
                    declared: Some(loc(32)),
                    assigned: vec![loc(52)],
                },
                CellSource {
                    cell: "lof_q".into(),
                    kind: "register".into(),
                    declared: Some(loc(36)),
                    assigned: vec![loc(52)],
                },
                CellSource {
                    cell: "clk".into(),
                    kind: "input".into(),
                    declared: Some(loc(21)),
                    assigned: vec![],
                },
            ],
            ..Default::default()
        };
        let cell = |n: &str, v: u64, b: u32| CexCellView {
            register: n.to_string(),
            value: Some(v),
            hex: CexValue::from_u64(v, b).to_hex(),
            bits: b,
        };
        let trace = Trace::from_cells(
            vec![vec![
                cell("state_q", 1, 2),
                cell("mununu_wit_0", 0, 1),
                cell("lof_q", 0, 3),
            ]],
            Vec::new(),
            vec![vec![cell("clk", 0, 1), cell("flow", 0, 1)]],
            Vec::new(),
            false,
        );
        let tidy = names.tidy(trace);
        let legend: Vec<(&str, &str, String)> = tidy
            .sources
            .iter()
            .map(|s| {
                (
                    s.cell.as_str(),
                    s.kind.as_str(),
                    format!(
                        "{:?}/{:?}",
                        s.declared.as_ref().map(|l| l.line),
                        s.assigned.iter().map(|l| l.line).collect::<Vec<_>>()
                    ),
                )
            })
            .collect();
        assert_eq!(
            legend,
            vec![
                ("state_q", "register", "Some(32)/[52]".to_string()),
                ("lof_q", "register", "Some(36)/[52]".to_string()),
                ("flow", "input", "Some(25)/[]".to_string()),
            ]
        );
        let empty = TraceNames::default().tidy(Trace::from_cells(
            vec![vec![cell("q", 0, 1)]],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
        ));
        assert!(empty.sources.is_empty(), "no map, no legend");
    }

    /// mununu#1487 — each step names the clocks that tick there and lists no clock among its
    /// cells. A falling-edge clock ticks at level 0, a clock the engine left out of a step is 0
    /// there, a step with no clock at all says nothing, and a one-clock trace has no `ticks`.
    #[test]
    fn x1487_a_step_names_the_clocks_that_tick() {
        use crate::adapter::btor2::tick_model::TickClock;
        let clock = |input: &str, rising| TickClock {
            input: input.into(),
            rising,
        };
        let cell = |register: &str, value: u64, bits: u32| CexCellView {
            register: register.into(),
            value: Some(value),
            hex: format!("{value:#x}"),
            bits,
        };
        let path = || {
            Trace::from_cells(
                vec![
                    vec![cell("q", 0, 1)],
                    vec![cell("q", 1, 1)],
                    vec![cell("q", 1, 1)],
                    vec![cell("q", 0, 1)],
                ],
                Vec::new(),
                vec![
                    vec![cell("up", 1, 1), cell("down", 1, 1), cell("d", 1, 1)],
                    vec![cell("up", 0, 1), cell("down", 1, 1)],
                    vec![cell("up", 1, 1)],
                    vec![cell("d", 0, 1)],
                ],
                Vec::new(),
                false,
            )
        };
        let names = TraceNames {
            ticks: vec![clock("up", true), clock("down", false)],
            ..TraceNames::default()
        };
        let t = names.tidy(path());
        let ticks: Vec<Option<Vec<&str>>> = t
            .steps
            .iter()
            .map(|s| Some(s.ticks.as_ref()?.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(
            ticks,
            [
                Some(vec!["up"]),
                Some(vec![]),
                Some(vec!["up", "down"]),
                None
            ]
        );
        let inputs: Vec<&str> = t
            .steps
            .iter()
            .flat_map(|s| s.inputs.iter().map(|c| c.register.as_str()))
            .collect();
        assert_eq!(inputs, ["d", "d"]);

        let one = TraceNames::default().tidy(path());
        assert!(one.steps.iter().all(|s| s.ticks.is_none()));
        assert_eq!(one.steps[0].inputs.len(), 3);
    }

    /// A register wider than the evaluator's carrier on the slice's path reaches `slice_status`
    /// as `widened`, named — never as `exact` over values it could not carry (mununu#848).
    #[test]
    fn a_too_wide_register_on_the_slice_path_reports_a_widened_slice() {
        use crate::adapter::yosys::netlist::Netlist;
        let r: Vec<u64> = (10..10 + 135).collect();
        let j = serde_json::json!({"modules": {"m": {
            "attributes": {"top": 1},
            "ports": {"y": {"direction": "output", "bits": [4]}},
            "cells": {
                "q": {"type": "$dff", "parameters": {}, "attributes": {"src": "m.sv:3.3-3.20"},
                      "port_directions": {"CLK": "input", "D": "input", "Q": "output"},
                      "connections": {"CLK": [2], "D": r.clone(), "Q": r.clone()}},
                "s": {"type": "$mux", "parameters": {}, "attributes": {"src": "m.sv:5.3-5.20"},
                      "port_directions": {"A": "input", "B": "input", "S": "input", "Y": "output"},
                      "connections": {"A": ["0"], "B": ["1"], "S": [10], "Y": [4]}}},
            "netnames": {"r": {"bits": r}, "y": {"bits": [4]}}}}});
        let names = TraceNames {
            netlist: Some(std::sync::Arc::new(
                Netlist::parse(&j.to_string()).expect("parses"),
            )),
            ..TraceNames::default()
        };
        let mut trace = Trace {
            kind: TraceKind::Attack,
            steps: vec![TraceStep {
                ticks: None,
                cycle: 0,
                state: vec![CexCellView {
                    register: "r".into(),
                    value: Some(1),
                    hex: "0x1".into(),
                    bits: 135,
                }],
                state_name: None,
                inputs: Vec::new(),
                faults: Vec::new(),
                labels: Vec::new(),
                monitor: Vec::new(),
                signals: Vec::new(),
            }],
            loop_start: None,
            unreachable_target: Vec::new(),
            replay: None,
            sources: Vec::new(),
            slice: Vec::new(),
            slice_status: None,
            repair_candidates: Vec::new(),
            localization: None,
            signal_gaps: Vec::new(),
        };
        names.attach_slice(&mut trace, &["y".to_string()]);
        let status = trace.slice_status.expect("a status is always attached");
        assert_eq!(status.status, "widened");
        let reason = status.reason.unwrap_or_default();
        assert!(
            reason.contains("128-bit") && reason.ends_with(": r"),
            "{reason}"
        );
    }
}

#[cfg(test)]
mod run_encoding_tests {
    use super::*;

    fn cell(register: &str, value: u128, bits: u32) -> CexCellView {
        CexCellView {
            register: register.to_string(),
            value: u64::try_from(value).ok(),
            hex: format!("0x{value:0width$x}", width = bits.div_ceil(4) as usize),
            bits,
        }
    }

    /// The reader's side of `encoding: "runs"`, written from the field documentation alone:
    /// the steps the runs describe.
    fn expand(wire: &serde_json::Value) -> Vec<TraceStep> {
        let length = wire["length"].as_u64().expect("length") as usize;
        let mut steps: Vec<TraceStep> = (0..length)
            .map(|cycle| TraceStep {
                ticks: None,
                cycle,
                state: Vec::new(),
                state_name: None,
                inputs: Vec::new(),
                faults: Vec::new(),
                labels: Vec::new(),
                monitor: Vec::new(),
                signals: Vec::new(),
            })
            .collect();
        for c in wire["runs"].as_array().expect("runs") {
            let bits = c["bits"].as_u64().expect("bits") as u32;
            let register = c["register"].as_str().expect("register");
            for run in c["runs"].as_array().expect("a cell's runs") {
                let from = run["from"].as_u64().expect("from") as usize;
                let through = run["through"].as_u64().expect("through") as usize;
                for (k, step) in steps[from..=through].iter_mut().enumerate() {
                    let k = k as u64;
                    let view = match (run["value"].as_u64(), run["stride"].as_u64()) {
                        (Some(v), Some(stride)) => cell(
                            register,
                            u128::from(v.wrapping_add(k.wrapping_mul(stride)) & mask(bits)),
                            bits,
                        ),
                        (value, None) => CexCellView {
                            register: register.to_string(),
                            value,
                            hex: run["hex"].as_str().expect("hex").to_string(),
                            bits,
                        },
                        (None, Some(_)) => panic!("a stride on a cell with no 64-bit value"),
                    };
                    match c["role"].as_str().expect("role") {
                        "state" => step.state.push(view),
                        "inputs" => step.inputs.push(view),
                        "monitor" => step.monitor.push(view),
                        other => panic!("role {other}"),
                    }
                }
            }
        }
        steps
    }

    /// A raster of `h_total` × `v_total` cycles, as the video-timing example of the issue: a
    /// column counter that wraps, a row counter that moves when it does, a flag held for
    /// stretches, an input that appears on some steps only, a 100-bit cell, a down-counter.
    fn raster(steps: usize) -> Trace {
        let (h_total, wide) = (800usize, 1u128 << 99);
        let prefix: Vec<Vec<CexCellView>> = (0..steps)
            .map(|i| {
                vec![
                    cell("h", (i % h_total) as u128, 10),
                    cell("v", (i / h_total) as u128, 10),
                    cell("hsync", u128::from(i % h_total >= 656), 1),
                    cell("bus", wide + (i / 5000) as u128, 100),
                    cell("down", (255 - (i % 256)) as u128, 8),
                ]
            })
            .collect();
        let inputs: Vec<Vec<CexCellView>> = (0..steps)
            .map(|i| {
                if i % 7 == 3 {
                    vec![cell("en", 1, 1)]
                } else {
                    Vec::new()
                }
            })
            .collect();
        let mut trace = Trace::from_cells(prefix, Vec::new(), inputs, Vec::new(), false);
        for (i, step) in trace.steps.iter_mut().enumerate() {
            step.monitor.push(cell("armed__past", u128::from(i > 0), 1));
        }
        let line = |n| SliceLine {
            file: "video_timing.sv".to_string(),
            line: n,
            text: Some("h <= h + 1;".to_string()),
        };
        trace.slice = (0..steps)
            .map(|cycle| SliceCycle {
                cycle,
                lines: if cycle % h_total == h_total - 1 {
                    vec![line(20), line(24)]
                } else {
                    vec![line(20)]
                },
            })
            .collect();
        trace
    }

    /// REPRODUCER (mununu#1258) — a long path is written as runs and nothing is lost: the steps
    /// a reader rebuilds from the runs are the steps of the trace, and the report is a small
    /// fraction of the step form. On the parent the 20,000-step trace is 20,000 steps of JSON.
    #[test]
    fn x1258_a_long_path_is_written_as_runs_and_reads_back_whole() {
        let trace = raster(20_000);
        let wire = serde_json::to_value(&trace).expect("serializes");
        assert_eq!(wire["length"], 20_000);
        assert_eq!(wire["encoding"], "runs");
        assert_eq!(wire["steps"], serde_json::json!([]));
        assert_eq!(expand(&wire), trace.steps, "the runs are the whole path");

        // The slice: runs of cycles with the same lines, covering every cycle once.
        let slice = wire["slice"].as_array().expect("slice");
        assert_eq!(slice.len(), 2 * (20_000 / 800), "{}", slice.len());
        let mut next = 0;
        for entry in slice {
            let from = entry["cycle"].as_u64().expect("cycle") as usize;
            assert_eq!(from, next, "no gap and no overlap");
            let through = entry["through"].as_u64().map_or(from, |t| t as usize);
            for cycle in from..=through {
                let want: Vec<u64> = trace.slice[cycle]
                    .lines
                    .iter()
                    .map(|l| u64::from(l.line))
                    .collect();
                let got: Vec<u64> = entry["lines"]
                    .as_array()
                    .expect("lines")
                    .iter()
                    .map(|l| l["line"].as_u64().expect("line"))
                    .collect();
                assert_eq!(got, want, "cycle {cycle}");
            }
            next = through + 1;
        }
        assert_eq!(next, 20_000);

        // The size: the step form of the same path, against the runs.
        let as_steps = serde_json::to_string(&trace.steps).expect("steps").len()
            + serde_json::to_string(&trace.slice).expect("slice").len();
        let as_runs = serde_json::to_string(&trace).expect("trace").len();
        assert!(
            as_runs * 20 < as_steps,
            "{as_runs} bytes as runs, {as_steps} as steps"
        );
    }

    /// What decides the form, case by case: the length, and whether a step carries something
    /// that is not a cell.
    #[test]
    fn x1258_every_kind_of_path_is_written_as_steps_or_as_runs() {
        let form = |t: &Trace| {
            let wire = serde_json::to_value(t).expect("serializes");
            assert_eq!(wire["length"], t.steps.len(), "length is always there");
            let runs = wire["encoding"] == "runs";
            assert_eq!(
                wire.get("runs").is_some(),
                runs,
                "`runs` and `encoding` go together"
            );
            assert_eq!(
                wire["steps"].as_array().expect("steps").len(),
                if runs { 0 } else { t.steps.len() }
            );
            if !runs {
                assert!(
                    wire["slice"]
                        .as_array()
                        .is_none_or(|s| s.iter().all(|e| e.get("through").is_none())),
                    "a path written as steps keeps one slice entry per cycle"
                );
            }
            runs
        };
        // At the limit: steps. One more: runs.
        assert!(!form(&raster(RUN_ENCODED_ABOVE)));
        assert!(form(&raster(RUN_ENCODED_ABOVE + 1)));
        // A short path is written exactly as before, plus `length`.
        let short = raster(3);
        let wire = serde_json::to_value(&short).expect("serializes");
        assert_eq!(
            wire["steps"],
            serde_json::to_value(&short.steps).expect("steps")
        );
        assert_eq!(
            wire["slice"],
            serde_json::to_value(&short.slice).expect("slice")
        );
        // A long lasso: runs, and `loop_start` still indexes the path.
        let mut lasso = raster(RUN_ENCODED_ABOVE + 10);
        lasso.kind = TraceKind::Lasso;
        lasso.loop_start = Some(5);
        assert!(form(&lasso));
        assert_eq!(
            serde_json::to_value(&lasso).expect("lasso")["loop_start"],
            5
        );
        // A long path with something on a step that is not a cell ships its steps: a fault, a
        // label, a CTXDSL state name, a step numbered other than by its position.
        let mut with_fault = raster(RUN_ENCODED_ABOVE + 10);
        with_fault.steps[7].faults.push(TraceFault {
            site: "h".to_string(),
            value: Some(1),
            hex: "0x001".to_string(),
        });
        assert!(!form(&with_fault));
        let mut with_label = raster(RUN_ENCODED_ABOVE + 10);
        with_label.steps[7].labels.push("tick".to_string());
        assert!(!form(&with_label));
        let names: Vec<String> = (0..RUN_ENCODED_ABOVE + 10)
            .map(|i| format!("s{i}"))
            .collect();
        assert!(!form(&Trace::from_states(&names, &[], None)));
        let mut renumbered = raster(RUN_ENCODED_ABOVE + 10);
        renumbered.steps[7].cycle = 70;
        assert!(!form(&renumbered));
        // No path at all.
        let none = Trace::from_cells(Vec::new(), Vec::new(), Vec::new(), vec!["t".into()], false);
        assert!(!form(&none));
    }

    /// The runs of one cell, shape by shape.
    #[test]
    fn x1258_a_cells_values_become_held_runs_and_counters() {
        let runs = |values: &[(usize, u128)],
                    bits: u32|
         -> Vec<(usize, usize, Option<u64>, Option<u64>)> {
            let cells: Vec<(usize, CexCellView)> = values
                .iter()
                .map(|&(i, v)| (i, cell("r", v, bits)))
                .collect();
            let refs: Vec<(usize, &CexCellView)> = cells.iter().map(|(i, c)| (*i, c)).collect();
            value_runs(&refs)
                .into_iter()
                .map(|r| (r.from, r.through, r.value, r.stride))
                .collect()
        };
        // Held.
        assert_eq!(runs(&[(0, 5), (1, 5), (2, 5)], 8), [(0, 2, Some(5), None)]);
        // A counter, and its wrap at the width.
        assert_eq!(
            runs(&[(0, 254), (1, 255), (2, 0), (3, 1)], 8),
            [(0, 3, Some(254), Some(1))]
        );
        // A counter that wraps below its width starts a new run.
        assert_eq!(
            runs(&[(0, 798), (1, 799), (2, 0), (3, 1)], 10),
            [(0, 1, Some(798), Some(1)), (2, 3, Some(0), Some(1))]
        );
        // Down: the stride is 2^bits − 1.
        assert_eq!(
            runs(&[(0, 3), (1, 2), (2, 1)], 8),
            [(0, 2, Some(3), Some(255))]
        );
        // Held, then counting: the held run ends where the value moves.
        assert_eq!(
            runs(&[(0, 5), (1, 5), (2, 6), (3, 7)], 8),
            [(0, 1, Some(5), None), (2, 3, Some(6), Some(1))]
        );
        // A gap in the steps ends a run.
        assert_eq!(
            runs(&[(0, 1), (1, 1), (3, 1)], 8),
            [(0, 1, Some(1), None), (3, 3, Some(1), None)]
        );
        // Wider than 64 bits: held runs only, never a stride.
        let wide = 1u128 << 99;
        assert_eq!(
            runs(&[(0, wide), (1, wide), (2, wide + 1)], 100),
            [(0, 1, None, None), (2, 2, None, None)]
        );
        // One step.
        assert_eq!(runs(&[(4, 9)], 8), [(4, 4, Some(9), None)]);
    }
}

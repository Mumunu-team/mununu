//! Counterexample replay under Verilator: a testbench generated from a verify-auto trace.
//!
//! > Source of truth: [`counterexample_testbench`] — surface: (CLI+API), `sv verify-auto
//! > --emit-testbench DIR` and `emit_testbench: true` on `POST /api/v1/sv/verify-auto`.
//!
//! The engines decide on the lifted model; this replays their trace on the RTL with an
//! independent simulator, compiled from the user's sources. The testbench holds the reset for one
//! cycle (the lift's reset state is the state after one held-reset cycle), checks that state,
//! then for each step drives the trace's inputs, compares the signals the property reads (once
//! the design has settled on those inputs), ticks the clock once and compares every register
//! the trace names with the next state. The last step's inputs are driven too, before the edge
//! at which the assertions sample it. Under `--assert` Verilator also evaluates the design's
//! own (and bound) assertions, so a safety counterexample shows the assertion firing at the
//! reported cycle. On a design with several independent clocks (mununu#1487) a step raises
//! together the clocks the trace says tick there, and no other.
//!
//! **Name mapping.** A register is read as the port `dut->NAME` when it is a top-level port, and
//! otherwise through `--public-flat-rw` as `dut->rootp->TOP__DOT__a__DOT__b` for the flat name
//! `a.b`. Under the inputs-in-the-state lift an input sampled at cycle `i` is a state cell named
//! after the port (`wr_en`) and the next choice is the input `wr_en$next`; the testbench drives
//! port `p` at cycle `i` from the sampled cell when the state carries it, else from `inputs[i]`.
//! Cells the RTL does not have — `$past` shadows, the assumption and fault monitors, slices — are
//! not compared, and a value wider than 64 bits is skipped (reported in the testbench header).
//!
//! **Names are written, never quoted.** Every name of the design that reaches `tb.cpp`,
//! the Makefile or `replay.gtkw` is first held to a grammar the reader of that file takes as one
//! token: the top module and the sources ([`bench_refusal`], a Makefile word), the clock and the
//! reset (the same refusal — a C++ member of the model), an input port ([`plain_name`]) and a
//! register ([`readable_register`]). A design-wide name outside its grammar means no bench, with
//! the reason; a single port or register outside it is left out and listed in `skipped`.

use crate::adapter::btor2::cex_value::CexValue;
use crate::adapter::btor2::tick_model::TickClock;
use crate::adapter::slang::verify_auto::ExactCounterexample;

/// The generated files and what they check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayBench {
    /// `tb.cpp` — the Verilator C++ testbench.
    pub tb_cpp: String,
    /// `Makefile` — `make` builds and runs it (`VERILATOR=… make` to override the binary).
    pub makefile: String,
    /// How many (cycle, register) comparisons the testbench makes.
    pub checks: usize,
    /// Cells left out of the comparison and why (synthetic, wider than 64 bits).
    pub skipped: Vec<String>,
}

/// mununu#1551 — the clock port the bench drives, read from the lift: the caller's own choice,
/// else the first of the clocks that tick on their own, else the one input of the top the model
/// is clocked on. Only a run whose lift names no single input clock (merged clocks, a derived
/// clock) falls back to the usual names, searched as words of the primary source. `None`: no
/// clock found, and the caller names the option that gives one.
pub fn bench_clock(
    given: Option<&str>,
    independent: &[String],
    names: &crate::trace::TraceNames,
    primary_source: &str,
) -> Option<String> {
    if let Some(c) = given.or(independent.first().map(String::as_str)) {
        return Some(c.to_string());
    }
    if let (Some(netlist), Some((first, rest))) = (&names.netlist, names.clocks.split_first())
        && rest.iter().all(|c| c == first)
        && netlist.inputs.contains(first)
    {
        return Some(first.clone());
    }
    ["clk", "clk_i", "clock", "i_clk", "aclk", "clk_sys"]
        .into_iter()
        .find(|c| {
            primary_source
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .any(|w| w == *c)
        })
        .map(str::to_string)
}

/// What the testbench needs about the design beyond the trace.
#[derive(Debug, Clone)]
pub struct ReplayDesign<'a> {
    pub top: &'a str,
    pub clock: &'a str,
    /// Every reset input the run held inactive, with its ACTIVE value (`rst_n` active 0), from
    /// [`held_resets`]. The bench asserts all of them for the reset cycle and releases all of
    /// them after it (mununu#1341: it drove the first and left the others undriven).
    pub resets: &'a [(String, u64)],
    /// The entries of the report's held resets that are not `name=value` (the second list of
    /// [`held_resets`]): not driven, and listed in the bench's `skipped`.
    pub unread_resets: &'a [String],
    /// mununu#1347 — the registers the model starts at any value (the report's
    /// `free-start-values`: the design does not initialise them and no held reset gives them a
    /// value). The simulator powers them up at a value of its own, so the bench WRITES the
    /// trace's start value into each before the first comparison; every other register's start
    /// value is still compared.
    pub free_start: &'a [String],
    /// The RTL sources, as the Makefile passes them to Verilator (bound SVA files included).
    pub sources: &'a [String],
    /// mununu#1323 — the directories Verilator searches for an `` `include `` ([`include_dirs`]:
    /// each source's own directory, then the ones the caller gave the lift). Without them a
    /// macro a design's assertion takes from a header in another directory is undefined, and
    /// the bench does not compile.
    pub include_dirs: &'a [String],
    /// mununu#1256 — the design has storage cells on both edges of the clock and the trace has
    /// one step per clock period ([`crate::adapter::btor2::both_edges`]): a state is the
    /// design at the instant before a rising edge, and an input named `name$fall` is the
    /// input's value when the clock falls. The bench then raises the clock, drives those
    /// inputs, lowers it, and compares with the clock low.
    pub both_edges: bool,
    /// mununu#1487 — the clocks that tick on their own, when the model has one free tick per
    /// clock (empty otherwise). A state is then the design with every clock at its idle level,
    /// and a step raises together exactly the clocks the trace says tick there; `clock` is not
    /// used.
    pub ticks: &'a [TickClock],
}

/// A cell the verifier added to the model ([`crate::trace::is_monitor_cell`]): a `$past`
/// shadow, an input sampled into the state, a monitor latch. The design has no such signal, so
/// the bench neither compares nor lists it as an input port.
fn added_cell(name: &str) -> bool {
    crate::trace::is_monitor_cell(name)
}

/// A name the bench leaves alone without calling it unreadable: a cell the verifier added, or
/// a name with a `$` that is not a scope index ([`member_path`]) — what the synthesis names its
/// own cells (`$auto$…`, `u.sv2v_cast_2$result`).
///
/// mununu#1459 — and a cell the design gives no name, which a path lists under the model's own
/// name (`state_<nid>`, `input_<nid>`): the design has no signal of that name.
fn synthetic(name: &str) -> bool {
    added_cell(name) || model_named(name) || (name.contains('$') && member_path(name).is_none())
}

fn model_named(name: &str) -> bool {
    crate::adapter::btor2::parser::is_generated_cell_name(name)
}

/// Why a cell [`synthetic`] names is not compared (the `skipped` entry after the name). A cell
/// the verifier added is not a signal of the design; any other name with a `$` may be one
/// (mununu#1207 said "not an RTL signal" of both, which was false for a register).
fn synthetic_reason(name: &str) -> &'static str {
    if added_cell(name) {
        "not an RTL signal"
    } else if model_named(name) {
        NO_DESIGN_NAME
    } else {
        UNREADABLE_REGISTER
    }
}

/// How the bench reads a design signal that is not a port: Verilator's member for it under
/// `--public-flat-rw`.
fn accessor(top: &str, name: &str, ports: &std::collections::BTreeSet<String>) -> String {
    if ports.contains(name) {
        format!("dut->{name}")
    } else {
        // `member_path` is `Some` for every name that reaches here (`readable_register`); the
        // fallback keeps the function total.
        let path = member_path(name).unwrap_or_else(|| name.replace('.', "__DOT__"));
        format!("dut->rootp->{top}__DOT__{path}")
    }
}

/// A name the bench writes as one member of the Verilated model (`dut->NAME`): a letter or `_`,
/// then letters, digits and `_`. The clock, the reset and every driven input port are held to
/// it; an escaped identifier (`\a-b `) is legal SystemVerilog and is outside it on purpose.
fn plain_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One scope of a hierarchical name: a [`plain_name`] and the constant indices after it, each
/// written `$N` (the lift's spelling, [`crate::adapter::btor2::parser::flat_name`]) or `[N]`.
fn indexed_segment(segment: &str) -> Option<(&str, Vec<&str>)> {
    let at = segment.find(['$', '[']).unwrap_or(segment.len());
    let (name, mut rest) = segment.split_at(at);
    if !plain_name(name) {
        return None;
    }
    let mut indices = Vec::new();
    while !rest.is_empty() {
        let (digits, after) = if let Some(r) = rest.strip_prefix('$') {
            let n = r.bytes().take_while(u8::is_ascii_digit).count();
            (&r[..n], &r[n..])
        } else {
            let r = rest.strip_prefix('[')?;
            let n = r.bytes().take_while(u8::is_ascii_digit).count();
            (&r[..n], r[n..].strip_prefix(']')?)
        };
        if digits.is_empty() {
            return None;
        }
        indices.push(digits);
        rest = after;
    }
    Some((name, indices))
}

/// The member of the Verilated model a register's flat name reads, below `<top>__DOT__`, or
/// `None` for a name the bench cannot read. The kinds of name a trace carries for a cell:
///
/// | name | member |
/// |---|---|
/// | `state_q` | `state_q` |
/// | `u_sub.cnt` (under an instance, or a named generate block) | `u_sub__DOT__cnt` |
/// | `mem[3]`, `u.mem[3][10]` (an element of an unpacked array) | `mem[3]`, C++ indexing |
/// | `g$0.r`, `g[0].r`, `g$0.h$1.r` (under a generate loop, mununu#1207) | `g__BRA__0__KET____DOT__r` |
/// | `u$1.cnt` (under an instance of an instance array) | `u__BRA__1__KET____DOT__cnt` |
/// | `arr$0` (a `$N` on the signal itself) | none: which array it indexes is not known here |
/// | anything else (an escaped identifier, a range, a `$` elsewhere) | none |
///
/// The name is written twice — inside a C string literal and as an expression — so nothing
/// outside this grammar reaches either. Verilator's spelling of a scope index was measured on
/// 5.055 (`gen__DOT__g__BRA__0__KET____DOT__r`); an identifier that itself contains `$digits`
/// reads the same here and is not that member, and the bench then fails to compile, which the
/// replay reports as unavailable with the compiler's line.
fn member_path(name: &str) -> Option<String> {
    let (scopes, leaf) = match name.rsplit_once('.') {
        Some((scopes, leaf)) => (Some(scopes), leaf),
        None => (None, name),
    };
    let mut out = String::new();
    for scope in scopes.into_iter().flat_map(|s| s.split('.')) {
        let (id, indices) = indexed_segment(scope)?;
        out.push_str(id);
        for k in indices {
            out.push_str("__BRA__");
            out.push_str(k);
            out.push_str("__KET__");
        }
        out.push_str("__DOT__");
    }
    // The signal itself: element indices in brackets only.
    if leaf.contains('$') {
        return None;
    }
    let (id, indices) = indexed_segment(leaf)?;
    out.push_str(id);
    for k in indices {
        out.push('[');
        out.push_str(k);
        out.push(']');
    }
    Some(out)
}

/// The same signal as `replay.vcd` names it below `TOP.<top>.`: scopes joined by `.`, a scope
/// index in brackets (`g[0].r` for the trace's `g$0.r`). A name outside [`member_path`] is
/// returned as it is; no caller passes one.
fn vcd_name(name: &str) -> String {
    let Some((scopes, leaf)) = name.rsplit_once('.') else {
        return name.to_string();
    };
    let mut out = String::new();
    for scope in scopes.split('.') {
        match indexed_segment(scope) {
            Some((id, indices)) => {
                out.push_str(id);
                for k in indices {
                    out.push('[');
                    out.push_str(k);
                    out.push(']');
                }
            }
            None => out.push_str(scope),
        }
        out.push('.');
    }
    out + leaf
}

/// A register's flat name the bench can read back and print ([`member_path`]).
fn readable_register(name: &str) -> bool {
    member_path(name).is_some()
}

/// Why no replay bench can be generated for a design, whatever the counterexample
/// ([`bench_refusal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BenchRefusal {
    /// The top module's name is outside what the Makefile takes. Nothing in the design to change.
    Top(String),
    /// These source paths are outside what the Makefile takes.
    Sources(Vec<String>),
    /// The clock's name is not a port name the bench can drive ([`plain_name`]). The caller
    /// named it, so the caller can name another.
    Clock(String),
    /// The pinned reset's name is not a port name the bench can drive. It comes from the lift,
    /// so there is nothing to pass instead.
    Reset(String),
}

/// mununu#1323 — the directories a replay bench gives Verilator for `` `include ``, from the
/// sources as the Makefile names them and the include directories the caller gave the lift:
/// each source's own directory first (`.` for a bare file name), in source order, then the
/// caller's, each once. The lift searches the same places, so a header the lift found the
/// bench finds too. One function for both surfaces: the CLI's sources are paths, the API's
/// are names staged beside the Makefile.
pub fn include_dirs(sources: &[String], given: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let own = sources.iter().map(|s| match s.rfind('/') {
        Some(0) => "/".to_string(),
        Some(at) => s[..at].to_string(),
        None => ".".to_string(),
    });
    for d in own.chain(given.iter().cloned()) {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// mununu#1323 — the files of a design that the bench compiles, as the Makefile names them,
/// from the listed sources `(name, text)` in the caller's order. Verilator reads every file it
/// is given as ONE compilation unit, top to bottom, where the lift reads each file as a unit of
/// its own; two things follow, and both stopped the bench of a design that lifts:
///
/// - **A file another listed file `` `include``s is not compiled by itself.** It is read where
///   it is included ([`include_dirs`] has its directory). Compiled as well, its macros replace
///   the ones the including file chose (OpenTitan lists the three `prim_assert_*_macros.svh`
///   beside `prim_assert.sv`: the last one listed won, and every `` `ASSERT `` became a form
///   Verilator does not parse).
/// - **A file that declares a package comes before the others**, which otherwise keep the
///   caller's order: a type is declared before a port uses it, and the caller's order has the
///   file of the top module first.
///
/// An include is matched by file name, the way the lift's flat staging resolves it; a line is an
/// include when it starts with the directive, so one in a comment is not.
pub fn compile_units(sources: &[(String, &str)]) -> Vec<String> {
    let file_name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    let included: std::collections::BTreeSet<String> = sources
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter_map(|line| line.trim_start().strip_prefix("`include"))
        .filter_map(|rest| {
            let rest = rest.trim_start();
            let close = match rest.chars().next()? {
                '"' => '"',
                '<' => '>',
                _ => return None,
            };
            let name = &rest[1..];
            name.find(close).map(|end| file_name(&name[..end]))
        })
        .collect();
    let declares_package = |text: &str| {
        text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("package")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        })
    };
    let units = || {
        sources
            .iter()
            .filter(|(name, _)| !included.contains(&file_name(name)))
    };
    units()
        .filter(|(_, text)| declares_package(text))
        .chain(units().filter(|(_, text)| !declares_package(text)))
        .map(|(name, _)| name.clone())
        .collect()
}

/// What the caller's surface offers for the refusals that have a remedy: the CLI's sources are
/// files and its clock a flag, the API's are names and a field of the request.
#[derive(Debug, Clone, Copy)]
pub struct BenchRemedies<'a> {
    /// For [`BenchRefusal::Sources`].
    pub sources: &'a str,
    /// For [`BenchRefusal::Clock`].
    pub clock: &'a str,
}

impl BenchRefusal {
    /// The reason, in the user's names. A source path and a clock name have a remedy and it
    /// differs per surface, so the caller gives its own in `remedies`; a top or reset name has
    /// none and says whose limit it is.
    pub fn message(&self, remedies: &BenchRemedies<'_>) -> String {
        let source_remedy = remedies.sources;
        match self {
            BenchRefusal::Top(top) => format!(
                "the top module name `{top}` cannot be written into the bench's Makefile (it \
                 takes letters, digits and `_`) — a mununu limitation; nothing to change in the \
                 design"
            ),
            BenchRefusal::Sources(bad) => format!(
                "the bench's Makefile takes a source path or include directory made of ASCII \
                 letters, digits and `_` `-` `.` `/` only, and {} not: {} — {source_remedy}",
                if bad.len() == 1 {
                    "this one is"
                } else {
                    "these are"
                },
                bad.iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            BenchRefusal::Clock(clock) => format!(
                "the clock `{clock}` is not a port name the bench can drive (a letter or `_`, \
                 then letters, digits and `_`) — {}",
                remedies.clock
            ),
            BenchRefusal::Reset(reset) => format!(
                "the reset `{reset}` is not a port name the bench can drive (a letter or `_`, \
                 then letters, digits and `_`) — a mununu limitation; nothing to change in the \
                 design"
            ),
        }
    }
}

/// Why no replay bench can be generated for `design`, whatever the counterexample — `None` when
/// one can. `top` and the source names are written into a Makefile that `make` runs, so both
/// stay inside a grammar `make` reads as one word (`$` is make syntax, so a `$` the module-name
/// grammar allows is refused here too). The clock and the reset are written into `tb.cpp` as
/// members of the model, so each is one [`plain_name`]: the clock is the caller's to name
/// (`--tb-clock`, `tb_clock`) and a bench that could not drive it would replay nothing.
///
/// This is a property of the design's names, not of a trace, so a caller asks it ONCE, before
/// the properties, and reports the answer where it would have reported the bench
/// (`trace.replay.not_generated`; the CLI's `replay testbench: not written — …`). The source
/// case is reachable: the lift stages its sources under names of its own, so a design under
/// `my project/` lifts and yields a counterexample, while the bench has to name the files where
/// they are (mununu#1176 — it used to end in a log line and a report that said there was no
/// counterexample with a path).
pub fn bench_refusal(design: &ReplayDesign<'_>) -> Option<BenchRefusal> {
    if !crate::adapter::yosys::is_valid_module_name(design.top) || design.top.contains('$') {
        return Some(BenchRefusal::Top(design.top.to_string()));
    }
    // An include directory is a Makefile word like a source path (mununu#1323).
    let bad: Vec<String> = design
        .sources
        .iter()
        .chain(design.include_dirs)
        .filter(|s| !crate::adapter::yosys::is_valid_source_name(s))
        .cloned()
        .collect();
    if !bad.is_empty() {
        return Some(BenchRefusal::Sources(bad));
    }
    let clocks = design.ticks.iter().map(|t| t.input.as_str());
    if let Some(c) = std::iter::once(design.clock)
        .chain(clocks)
        .find(|c| !plain_name(c))
    {
        return Some(BenchRefusal::Clock(c.to_string()));
    }
    design
        .resets
        .iter()
        .find(|(reset, _)| !plain_name(reset))
        .map(|(reset, _)| BenchRefusal::Reset(reset.clone()))
}

/// The resets a run held inactive, as the bench drives them: per entry of the report's
/// `diagnostics.gated_resets` (`rst_n=1` is the reset held INACTIVE at 1), the port and its
/// ACTIVE value. The second list is the entries that are not `name=<number>`: the bench cannot
/// drive those, and says so. The one conversion every surface that emits a bench passes through
/// (mununu#1341: the CLI and the two API paths each took the first entry and dropped the rest).
pub fn held_resets(gated: &[String]) -> (Vec<(String, u64)>, Vec<String>) {
    let mut resets = Vec::new();
    let mut unread = Vec::new();
    for entry in gated {
        let parsed = entry.split_once('=').and_then(|(name, inactive)| {
            let inactive: u64 = inactive.trim().parse().ok()?;
            Some((name.trim().to_string(), u64::from(inactive == 0)))
        });
        match parsed {
            Some(reset) if !resets.iter().any(|(name, _)| *name == reset.0) => resets.push(reset),
            Some(_) => {}
            None => unread.push(entry.clone()),
        }
    }
    (resets, unread)
}

/// Why an input the trace drives is left undriven (the `skipped` entry after the name).
const UNWRITABLE_INPUT: &str = "an input the testbench cannot drive (its name is not letters, \
     digits and `_`) — a mununu limitation";
/// Why a register the trace names is not compared (the `skipped` entry after the name).
const NO_DESIGN_NAME: &str = "a register with no name of its own in the design (this is the \
     model's name for it), so the testbench has nothing to read; a mismatch may come from its \
     start value when the design does not reset it — a mununu limitation";

const NO_DESIGN_INPUT: &str = "a free value with no name of its own in the design (this is the \
     model's name for it), so the testbench has no port to drive; a mismatch may come from it — \
     a mununu limitation";

const UNREADABLE_REGISTER: &str = "a register the testbench cannot read (its name is not \
     letters, digits, `_`, `.`, a scope index and a final `[N]`) — a mununu limitation";

/// Whether `cex` carries a path a bench could replay (an unreachable-target witness has none).
pub fn has_path(cex: &ExactCounterexample) -> bool {
    !(cex.prefix.is_empty() && cex.cycle.is_empty())
}

/// Generate the replay testbench for `cex` (see the module doc). `None` when the counterexample
/// carries no path (an unreachable-target witness has nothing to replay), and when
/// [`bench_refusal`] refuses the design — a caller that reports "nothing to replay" asks
/// `bench_refusal` first, so the two cases are never told as one.
pub fn counterexample_testbench(
    design: &ReplayDesign<'_>,
    cex: &ExactCounterexample,
) -> Option<ReplayBench> {
    counterexample_testbench_with_signals(design, cex, &[])
}

/// One step's signals ([`crate::trace::TraceStep::signals`]) as the bench reads them: the
/// design's name and the value, for those that fit 64 bits.
pub type StepSignals = Vec<(String, u64)>;

/// The signals a trace lists, each once with its width, for [`gtkwave_save_with_signals`].
pub fn signal_names(trace: &crate::trace::Trace) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for c in trace.steps.iter().flat_map(|s| &s.signals) {
        if !out.iter().any(|(n, _)| *n == c.register) {
            out.push((c.register.clone(), c.bits));
        }
    }
    out
}

/// The signals of each step of a row's trace, for [`counterexample_testbench_with_signals`].
pub fn step_signals(trace: &crate::trace::Trace) -> Vec<StepSignals> {
    trace
        .steps
        .iter()
        .map(|step| {
            step.signals
                .iter()
                .filter_map(|c| Some((c.register.clone(), c.value?)))
                .collect()
        })
        .collect()
}

/// [`counterexample_testbench`] that also compares the signals the property reads
/// (mununu#1460): `signals[i]` are the values the model gives them at step `i`, from that
/// step's registers and inputs, so the bench reads them after it has driven step `i`'s inputs
/// and before the clock edge. A signal that names a register the design leaves without a
/// start value (`free_start`: the register behind an asynchronous reset the run did not
/// declare) is first written from step 0, which is how that register's start value reaches
/// the simulator (mununu#1475). Not compared when the model takes one step per clock period
/// (`both_edges`); the bench says so.
pub fn counterexample_testbench_with_signals(
    design: &ReplayDesign<'_>,
    cex: &ExactCounterexample,
    signals: &[StepSignals],
) -> Option<ReplayBench> {
    let states: Vec<&Vec<(String, CexValue)>> = cex.prefix.iter().chain(cex.cycle.iter()).collect();
    if !has_path(cex) {
        return None;
    }
    // Security gate: the generator stays safe on its own. The reason reaches the report through
    // `bench_refusal`, which every caller asks before the first property.
    if bench_refusal(design).is_some() {
        return None;
    }
    let top = design.top;
    let mut skipped: Vec<String> = Vec::new();
    // Input ports: every input name the trace drives, with `$next` stripped. One the bench
    // cannot write as a member of the model is left undriven and said so.
    let mut ports: std::collections::BTreeSet<String> = cex
        .inputs
        .iter()
        .flatten()
        .map(|(n, _)| {
            n.trim_end_matches("$next")
                .trim_end_matches(crate::adapter::btor2::both_edges::FALL_SUFFIX)
                .to_string()
        })
        .filter(|n| !n.starts_with("mununu_") && !n.contains("__"))
        .collect();
    ports.retain(|n| {
        // mununu#1459 — an input the design gives no name (a net the lift cut free) is in the
        // path under the model's own name; the design has no port of that name to drive.
        if model_named(n) {
            skipped.push(format!("{n}: {NO_DESIGN_INPUT}"));
            return false;
        }
        let writable = plain_name(n);
        if !writable {
            skipped.push(format!("{n}: {UNWRITABLE_INPUT}"));
        }
        writable
    });
    let is_clock =
        |name: &str| name == design.clock || design.ticks.iter().any(|t| t.input == name);
    ports.retain(|p| !is_clock(p));
    if !design.ticks.is_empty() && !design.ticks.iter().any(|t| t.input == design.clock) {
        skipped.push(format!(
            "{}: the clock given to the bench is not one of the design's independent clocks; the \
             bench raises the clocks the trace names",
            design.clock
        ));
    }
    for (r, _) in design.resets {
        ports.remove(r);
    }
    for entry in design.unread_resets {
        skipped.push(format!(
            "{entry}: a reset the run held inactive, not written as `name=value`; the bench does not drive it"
        ));
    }
    let value = |v: &CexValue, what: &str, skipped: &mut Vec<String>| -> Option<u64> {
        let out = v.as_u64();
        if out.is_none() && !skipped.iter().any(|s| s.starts_with(what)) {
            skipped.push(format!("{what}: wider than 64 bits"));
        }
        out
    };

    let mut tb = String::new();
    tb.push_str(
        "// Generated by mununu `sv verify-auto --emit-testbench`: replays the counterexample\n",
    );
    tb.push_str(
        "// on the RTL under Verilator. `make` builds and runs it; the last line says MATCH or\n",
    );
    tb.push_str(
        "// MISMATCH, and a failing assertion of the design is reported by Verilator (--assert).\n",
    );
    tb.push_str(
        "// `make trace` builds it with --trace and -DMUNUNU_TRACE: the same run also writes\n",
    );
    tb.push_str("// replay.vcd (every signal, two time units per cycle) for GTKWave.\n");
    tb.push_str("#include \"verilated.h\"\n");
    tb.push_str("#ifdef MUNUNU_TRACE\n#include \"verilated_vcd_c.h\"\n#endif\n");
    tb.push_str(&format!(
        "#include \"V{top}.h\"\n#include \"V{top}___024root.h\"\n"
    ));
    tb.push_str("#include <cstdio>\n#include <cstdint>\n\n");
    tb.push_str(&format!(
        "static V{top}* dut;\nstatic int mismatches = 0;\n"
    ));
    tb.push_str("#ifdef MUNUNU_TRACE\nstatic VerilatedVcdC* tfp = nullptr;\nstatic vluint64_t sim_time = 0;\n");
    tb.push_str("static void dump() { if (tfp) tfp->dump(sim_time++); }\n#else\nstatic void dump() {}\n#endif\n");
    if !design.ticks.is_empty() {
        // The clocks that tick at a step rise (or fall) together, in one evaluation; then every
        // clock is back at its idle level.
        let all = |idle: bool| -> String {
            let set = |t: &TickClock| format!("dut->{} = {};", t.input, u8::from(t.rising != idle));
            design.ticks.iter().map(set).collect::<Vec<_>>().join(" ")
        };
        tb.push_str(&format!(
            "static void idle() {{ {} dut->eval(); dump(); }}\n\
             static void tick() {{ {} dut->eval(); dump(); }}\n",
            all(true),
            all(false)
        ));
    } else if design.both_edges {
        // One period from the instant before a rising edge: the rising edge, then — once the
        // inputs the falling-edge cells read are driven — the falling edge.
        tb.push_str(&format!(
            "static void rise() {{ dut->{c} = 1; dut->eval(); dump(); }}\n\
             static void fall() {{ dut->{c} = 0; dut->eval(); dump(); }}\n\
             static void tick() {{ rise(); fall(); }}\n",
            c = design.clock
        ));
    } else {
        tb.push_str(&format!(
            "static void tick() {{ dut->{c} = 0; dut->eval(); dump(); dut->{c} = 1; dut->eval(); dump(); }}\n",
            c = design.clock
        ));
    }
    tb.push_str("static void check(int cyc, const char* name, uint64_t got, uint64_t want) {\n");
    tb.push_str("    if (got != want) {\n");
    tb.push_str("        ++mismatches;\n");
    tb.push_str(
        "        std::printf(\"cycle %d: %s = 0x%llx, trace says 0x%llx\\n\", cyc, name,\n",
    );
    tb.push_str("                    (unsigned long long)got, (unsigned long long)want);\n");
    tb.push_str("    }\n}\n\n");
    tb.push_str("int main(int argc, char** argv) {\n");
    tb.push_str("    Verilated::commandArgs(argc, argv);\n");
    // mununu#1543 — Verilator stops at the first failing assertion, so a trace on which another
    // assertion of the design fails at an earlier step never reached the comparison. A `$fatal`
    // is not counted against the limit and still ends the run.
    tb.push_str("    // Another assertion may fail before the last step: report it and go on.\n");
    tb.push_str("    Verilated::errorLimit(0x7fffffff);\n");
    tb.push_str(&format!("    dut = new V{top}();\n"));
    tb.push_str(
        "#ifdef MUNUNU_TRACE\n    Verilated::traceEverOn(true);\n    tfp = new VerilatedVcdC;\n",
    );
    tb.push_str("    dut->trace(tfp, 99);\n    tfp->open(\"replay.vcd\");\n#endif\n");
    if design.ticks.is_empty() {
        tb.push_str(&format!("    dut->{} = 0;\n", design.clock));
    }
    let mut checks = 0usize;
    let drive = |tb: &mut String, i: usize, skipped: &mut Vec<String>| {
        for p in &ports {
            // The value at cycle `i`: the sampled cell of state `i` (inputs in the state), else the
            // plain input of step `i`. A `p$next` input is cycle `i + 1`'s value, which state
            // `i + 1` carries — never cycle `i`'s.
            let sampled = states.get(i).and_then(|s| s.iter().find(|(n, _)| n == p));
            let chosen = sampled.or_else(|| {
                cex.inputs
                    .get(i)
                    .and_then(|inp| inp.iter().find(|(n, _)| n == p))
            });
            if let Some((_, v)) = chosen
                && let Some(x) = value(v, p, skipped)
            {
                tb.push_str(&format!("    dut->{p} = {x}ull;\n"));
            }
        }
    };
    // mununu#1256 — the inputs' values when the clock falls in period `i`: the `p$fall` cell of
    // state `i` when the engine sampled it into the state, else the `p$fall` input of step `i`.
    let drive_fall = |tb: &mut String, i: usize, skipped: &mut Vec<String>| {
        for p in &ports {
            let fall = format!("{p}{}", crate::adapter::btor2::both_edges::FALL_SUFFIX);
            let sampled = states
                .get(i)
                .and_then(|s| s.iter().find(|(n, _)| *n == fall));
            let chosen = sampled.or_else(|| {
                cex.inputs
                    .get(i)
                    .and_then(|inp| inp.iter().find(|(n, _)| *n == fall))
            });
            if let Some((_, v)) = chosen
                && let Some(x) = value(v, p, skipped)
            {
                tb.push_str(&format!("    dut->{p} = {x}ull;\n"));
            }
        }
    };
    // mununu#1487 — the clocks that tick at step `i`, each to its active level; `None` when the
    // trace gives no clock a level there.
    let edges_of = |i: usize| -> Option<String> {
        let level = |net: &str| {
            let of = |cells: &Vec<(String, CexValue)>| {
                cells
                    .iter()
                    .find(|(n, _)| n == net)
                    .and_then(|(_, v)| v.as_u64())
            };
            states
                .get(i)
                .and_then(|s| of(s))
                .or_else(|| cex.inputs.get(i).and_then(of))
        };
        let levels: Vec<Option<u64>> = design.ticks.iter().map(|t| level(&t.input)).collect();
        levels.iter().any(Option::is_some).then(|| {
            design
                .ticks
                .iter()
                .zip(levels)
                .filter(|(t, l)| t.ticks(*l))
                .map(|(t, _)| format!("    dut->{} = {};\n", t.input, u8::from(t.rising)))
                .collect()
        })
    };
    // One trace step on the bench.
    let step = |tb: &mut String, i: usize, skipped: &mut Vec<String>| {
        drive(tb, i, skipped);
        if !design.ticks.is_empty() {
            // The inputs settle before the edges: a clock and a data input that change in one
            // evaluation race in a simulator.
            tb.push_str("    dut->eval();\n");
            tb.push_str(&edges_of(i).unwrap_or_default());
            tb.push_str("    dut->eval(); dump();\n    idle();\n");
        } else if design.both_edges {
            tb.push_str("    rise();\n");
            drive_fall(tb, i, skipped);
            tb.push_str("    fall();\n");
        } else {
            tb.push_str("    tick();\n");
        }
    };
    if !design.ticks.is_empty() {
        tb.push_str("    idle();\n");
    } else if design.both_edges {
        tb.push_str("    dut->eval();\n");
    }
    // The reset cycle: every held reset asserted, one tick, every one released. The model's
    // reset state is the state after one cycle with all of them active.
    if !design.resets.is_empty() {
        for (r, active) in design.resets {
            tb.push_str(&format!("    dut->{r} = {active};\n"));
        }
        drive(&mut tb, 0, &mut skipped);
        if design.ticks.is_empty() {
            tb.push_str("    tick();\n");
        } else {
            // Every clock ticks while the resets are held, as in the model's start state.
            tb.push_str("    dut->eval();\n    tick();\n    idle();\n");
        }
        for (r, active) in design.resets {
            tb.push_str(&format!("    dut->{r} = {};\n", u64::from(*active == 0)));
        }
    }
    let compare = |tb: &mut String,
                   cyc: usize,
                   state: &Vec<(String, CexValue)>,
                   skipped: &mut Vec<String>,
                   checks: &mut usize| {
        for (name, v) in state {
            if synthetic(name) || ports.contains(name) || is_clock(name) {
                if synthetic(name) && !skipped.iter().any(|s| s.starts_with(name.as_str())) {
                    skipped.push(format!("{name}: {}", synthetic_reason(name)));
                }
                continue;
            }
            if !readable_register(name) {
                skipped.push(format!("{name}: {UNREADABLE_REGISTER}"));
                continue;
            }
            if let Some(x) = value(v, name, skipped) {
                tb.push_str(&format!(
                    "    check({cyc}, \"{name}\", (uint64_t){}, {x}ull);\n",
                    accessor(top, name, &ports)
                ));
                *checks += 1;
            }
        }
    };
    // mununu#1347 — the start values the design leaves open: written from the trace, then the
    // design settled, then the rest of the start state compared as before.
    let mut written = 0usize;
    for (name, v) in states[0] {
        if !design.free_start.iter().any(|free| free == name)
            || synthetic(name)
            || ports.contains(name)
            || is_clock(name)
        {
            continue;
        }
        let cannot = if !readable_register(name) {
            Some(UNREADABLE_REGISTER)
        } else if v.as_u64().is_none() {
            Some("wider than 64 bits")
        } else {
            None
        };
        if let Some(why) = cannot {
            skipped.push(format!(
                "{name}: starts at any value in the model, and the bench cannot write the \
                 trace's start value ({why}): a mismatch may come from the simulator's own"
            ));
            continue;
        }
        if let Some(x) = v.as_u64() {
            tb.push_str(&format!(
                "    {} = {x}ull; // starts at any value: the trace's\n",
                accessor(top, name, &ports)
            ));
            written += 1;
        }
    }
    // mununu#1475 — a signal the property reads that is such a register in the design (the
    // model holds it as a mux over a cell with no name): its value at step 0 is the
    // register's start value while that reset is inactive, and what the reset gives while it
    // is active.
    for (name, x) in signals.first().into_iter().flatten() {
        if design.free_start.iter().any(|free| free == name)
            && !states[0].iter().any(|(n, _)| n == name)
            && !ports.contains(name)
            && readable_register(name)
            && !synthetic(name)
        {
            tb.push_str(&format!(
                "    {} = {x}ull; // starts at any value: the trace's\n",
                accessor(top, name, &ports)
            ));
            written += 1;
        }
    }
    if written > 0 {
        tb.push_str("    dut->eval();\n");
        tb.push_str(&format!(
            "    std::printf(\"start values written from the trace: {written} register(s) the design does not initialise\\n\");\n"
        ));
    }
    // mununu#1460 — the signals of step `i`, read once the step's inputs are on the ports.
    let compare_signals_here = !design.both_edges;
    if design.both_edges && signals.iter().any(|s| !s.is_empty()) {
        skipped.push(
            "the signals the property reads: not compared when the model takes one step per \
             clock period (a property clocked on both edges) — a mununu limitation"
                .to_string(),
        );
    }
    let compare_signals =
        |tb: &mut String, i: usize, skipped: &mut Vec<String>, checks: &mut usize| {
            if !compare_signals_here {
                return;
            }
            let Some(at) = signals.get(i).filter(|s| !s.is_empty()) else {
                return;
            };
            tb.push_str("    dut->eval();\n");
            for (name, x) in at {
                if synthetic(name) || !readable_register(name) {
                    if !skipped.iter().any(|s| s.starts_with(name.as_str())) {
                        skipped.push(format!("{name}: {UNREADABLE_REGISTER}"));
                    }
                    continue;
                }
                tb.push_str(&format!(
                    "    check({i}, \"{name}\", (uint64_t){}, {x}ull);\n",
                    accessor(top, name, &ports)
                ));
                *checks += 1;
            }
        };
    compare(&mut tb, 0, states[0], &mut skipped, &mut checks);
    let last = states.len().saturating_sub(1);
    let has_signals =
        |i: usize| compare_signals_here && signals.get(i).is_some_and(|s| !s.is_empty());
    for i in 0..last {
        if has_signals(i) {
            drive(&mut tb, i, &mut skipped);
            compare_signals(&mut tb, i, &mut skipped, &mut checks);
        }
        step(&mut tb, i, &mut skipped);
        compare(&mut tb, i + 1, states[i + 1], &mut skipped, &mut checks);
    }
    // mununu#1460 — the failing cycle's own inputs, before the edge at which the design's
    // assertions sample it: a property that reads an input there (`q == 2 |-> q + d != 9`)
    // was sampled with the inputs of the step before, and did not fire.
    drive(&mut tb, last, &mut skipped);
    compare_signals(&mut tb, last, &mut skipped, &mut checks);
    tb.push_str("    std::printf(mismatches ? \"MISMATCH (%d)\\n\" : \"MATCH\\n\", mismatches);\n");
    tb.push_str("    std::fflush(stdout);\n");
    tb.push_str(
        "    // One more edge so the design's assertions sample the final state: a safety\n",
    );
    tb.push_str(
        "    // violation is reported here by Verilator (--assert) as `Assertion failed`.\n",
    );
    if design.ticks.is_empty() {
        tb.push_str("    tick();\n");
    } else {
        // Only the clocks that tick at the last step: an assertion on another clock is not
        // sampled there.
        tb.push_str("    dut->eval();\n");
        match edges_of(last) {
            Some(edges) => tb.push_str(&format!("{edges}    dut->eval(); dump();\n")),
            None => tb.push_str("    tick();\n"),
        }
    }
    tb.push_str("#ifdef MUNUNU_TRACE\n    if (tfp) { tfp->close(); delete tfp; }\n#endif\n");
    tb.push_str("    delete dut;\n    return mismatches ? 1 : 0;\n}\n");
    skipped.sort();
    skipped.dedup();
    if !skipped.is_empty() {
        // One comment line per entry, whatever the name holds.
        let header: String = skipped
            .iter()
            .map(|s| {
                format!(
                    "// not compared: {}\n",
                    s.replace(|c: char| c.is_control(), "?")
                )
            })
            .collect();
        tb = header + &tb;
    }

    let makefile = format!(
        "# Generated by mununu `sv verify-auto --emit-testbench`.\n\
         VERILATOR ?= verilator\n\
         SOURCES = {srcs}\n\
         # Where an `include is looked up: each source's directory, then the lift's own.\n\
         INCDIRS = {incs}\n\n\
         run: obj_dir/V{top}\n\t./obj_dir/V{top}\n\n\
         obj_dir/V{top}: tb.cpp $(SOURCES)\n\
         \t\"$(VERILATOR)\" --cc --exe --build --assert --public-flat-rw -Wno-fatal \\\n\
         \t  --top-module {top} $(INCDIRS) $(SOURCES) tb.cpp -o V{top}\n\n\
         # The same replay, writing replay.vcd for GTKWave (gtkwave replay.vcd).\n\
         trace: obj_dir_trace/V{top}\n\t./obj_dir_trace/V{top}; test -s replay.vcd && echo \"wrote replay.vcd\"\n\n\
         obj_dir_trace/V{top}: tb.cpp $(SOURCES)\n\
         \t\"$(VERILATOR)\" --cc --exe --build --assert --public-flat-rw -Wno-fatal --trace \\\n\
         \t  -CFLAGS -DMUNUNU_TRACE --Mdir obj_dir_trace \\\n\
         \t  --top-module {top} $(INCDIRS) $(SOURCES) tb.cpp -o V{top}\n\n\
         clean:\n\trm -rf obj_dir obj_dir_trace replay.vcd\n\n.PHONY: run trace clean\n",
        srcs = design.sources.join(" "),
        incs = design
            .include_dirs
            .iter()
            .map(|d| format!("+incdir+{d}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    Some(ReplayBench {
        tb_cpp: tb,
        makefile,
        checks,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: u64, bits: u32) -> CexValue {
        CexValue::from_u128(x as u128, bits)
    }

    /// mununu#1487 — with a tick per clock a step raises exactly the clocks that tick there, in
    /// one evaluation after the inputs have settled; the reset cycle ticks all of them; the
    /// last step raises the ones that tick there and no other.
    #[test]
    fn x1487_the_bench_raises_the_clocks_that_tick_at_the_step() {
        let clock = |input: &str, rising| TickClock {
            input: input.into(),
            rising,
        };
        let ticks = [clock("clk_a", true), clock("clk_b", false)];
        let inputs = |a: u64, b: u64| {
            vec![
                ("clk_a".to_string(), v(a, 1)),
                ("clk_b".to_string(), v(b, 1)),
                ("d".to_string(), v(a, 1)),
            ]
        };
        let state = |q: u64| vec![("q".to_string(), v(q, 4))];
        let cex = ExactCounterexample {
            prefix: vec![state(0), state(1), state(1), state(2)],
            cycle: vec![],
            // a alone; b alone (it falls); both; neither... the last step: b alone.
            inputs: vec![inputs(1, 1), inputs(0, 0), inputs(1, 0), inputs(0, 0)],
            unreachable_target: vec![],
        };
        let resets = [("rst_n".to_string(), 0)];
        let sources = ["two.sv".to_string()];
        let design = |clock| ReplayDesign {
            top: "two",
            clock,
            resets: &resets,
            unread_resets: &[],
            free_start: &[],
            sources: &sources,
            include_dirs: &[],
            both_edges: false,
            ticks: &ticks,
        };
        let bench = counterexample_testbench(&design("clk_a"), &cex).expect("a bench");
        let tb = &bench.tb_cpp;
        assert!(
            tb.contains(
                "static void idle() { dut->clk_a = 0; dut->clk_b = 1; dut->eval(); dump(); }"
            ),
            "{tb}"
        );
        assert!(
            tb.contains(
                "static void tick() { dut->clk_a = 1; dut->clk_b = 0; dut->eval(); dump(); }"
            ),
            "{tb}"
        );
        let body = &tb[tb.find("int main").expect("main")..];
        let edges: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("dut->clk_") || *l == "idle();" || *l == "tick();")
            .collect();
        assert_eq!(
            edges,
            [
                "idle();",
                "tick();",
                "idle();", // the reset cycle
                "dut->clk_a = 1;",
                "idle();",
                "dut->clk_b = 0;",
                "idle();",
                "dut->clk_a = 1;",
                "dut->clk_b = 0;",
                "idle();",
                "dut->clk_b = 0;", // the last step
            ]
        );
        assert!(
            !bench.skipped.iter().any(|s| s.contains("clk")),
            "{:?}",
            bench.skipped
        );
        let save = gtkwave_save(&design("clk_a"), &cex);
        assert_eq!(save.matches("TOP.two.clk_a").count(), 1, "{save}");
        assert_eq!(save.matches("TOP.two.clk_b").count(), 1, "{save}");
        // A clock that is none of them is not used, and the bench says so.
        let other = counterexample_testbench(&design("sclk"), &cex).expect("a bench");
        assert!(
            other.skipped.iter().any(|s| s.starts_with("sclk: ")),
            "{:?}",
            other.skipped
        );
    }

    /// The testbench resets, checks the reset state, drives each step's inputs (a sampled input
    /// cell takes precedence over `$next`), compares every RTL register after each tick, and
    /// leaves the synthetic cells out.
    #[test]
    fn a_trace_becomes_a_reset_drive_compare_testbench() {
        let cex = ExactCounterexample {
            prefix: vec![
                vec![
                    ("state_q".into(), v(0, 3)),
                    ("go".into(), v(1, 1)),
                    ("state_q__past".into(), v(0, 3)),
                ],
                vec![("state_q".into(), v(1, 3)), ("go".into(), v(0, 1))],
                vec![("u_sub.cnt".into(), v(2, 4)), ("state_q".into(), v(2, 3))],
            ],
            cycle: vec![],
            inputs: vec![
                vec![("go$next".into(), v(0, 1))],
                vec![("go$next".into(), v(1, 1))],
            ],
            unreachable_target: vec![],
        };
        let sources = vec!["/abs/rod.sv".to_string(), "/abs/rod_sva.sv".to_string()];
        // mununu#1323 — the directories an `include is looked up in reach both builds.
        let dirs = include_dirs(&sources, &["/abs/inc".to_string()]);
        assert_eq!(dirs, ["/abs", "/abs/inc"]);
        let b = counterexample_testbench(
            &ReplayDesign {
                top: "rod",
                clock: "clk",
                resets: &[("rst_n".to_string(), 0)],
                unread_resets: &[],
                free_start: &[],
                sources: &sources,
                include_dirs: &dirs,
                both_edges: false,
                ticks: &[],
            },
            &cex,
        )
        .unwrap();
        assert!(
            b.makefile
                .contains("INCDIRS = +incdir+/abs +incdir+/abs/inc\n")
                && b.makefile.matches("$(INCDIRS) $(SOURCES) tb.cpp").count() == 2,
            "{}",
            b.makefile
        );
        assert!(b.tb_cpp.contains("dut->rst_n = 0;"), "{}", b.tb_cpp);
        assert!(
            b.tb_cpp.contains("dut->go = 1ull;"),
            "the sampled cell drives cycle 0"
        );
        assert!(b.tb_cpp.contains(
            "check(2, \"u_sub.cnt\", (uint64_t)dut->rootp->rod__DOT__u_sub__DOT__cnt, 2ull);"
        ));
        assert!(!b.tb_cpp.contains("state_q__past\", (uint64_t)"));
        assert_eq!(b.checks, 4, "state_q ×3 and u_sub.cnt");
        assert!(b.skipped.iter().any(|s| s.starts_with("state_q__past")));
        assert!(b.makefile.contains("--assert --public-flat-rw"));
        assert!(b.makefile.contains("/abs/rod.sv /abs/rod_sva.sv"));
    }

    /// mununu#1256 — on a design with cells on both edges of the clock a trace step is one
    /// clock period from the instant before a rising edge: the bench drives the inputs, raises
    /// the clock, drives the `$fall` values (from the step's inputs, or from the state when the
    /// engine sampled them into it), lowers the clock and compares. A single-edge bench is as
    /// it was.
    #[test]
    fn x1256_a_both_edges_bench_raises_then_drives_the_fall_inputs_then_lowers() {
        let cex = ExactCounterexample {
            prefix: vec![
                vec![("q".into(), v(0, 1)), ("r".into(), v(0, 1))],
                vec![
                    ("q".into(), v(0, 1)),
                    ("r".into(), v(1, 1)),
                    ("e$fall".into(), v(0, 1)),
                ],
                vec![("q".into(), v(1, 1)), ("r".into(), v(1, 1))],
            ],
            cycle: vec![],
            inputs: vec![
                vec![
                    ("d".into(), v(0, 1)),
                    ("e".into(), v(0, 1)),
                    ("e$fall".into(), v(1, 1)),
                ],
                vec![("d".into(), v(1, 1)), ("e$fall$next".into(), v(1, 1))],
            ],
            unreachable_target: vec![],
        };
        let sources = vec!["/abs/fall_in.sv".to_string()];
        let bench = |both_edges: bool| {
            counterexample_testbench(
                &ReplayDesign {
                    top: "fall_in",
                    clock: "clk",
                    resets: &[],
                    unread_resets: &[],
                    free_start: &[],
                    sources: &sources,
                    include_dirs: &[],
                    both_edges,
                    ticks: &[],
                },
                &cex,
            )
            .expect("a path to replay")
            .tb_cpp
        };
        let tb = bench(true);
        let body = &tb[tb.find("int main").expect("main")..];
        let squeezed: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            tb.contains("static void rise() { dut->clk = 1; dut->eval(); dump(); }"),
            "{tb}"
        );
        assert!(
            tb.contains("static void fall() { dut->clk = 0; dut->eval(); dump(); }"),
            "{tb}"
        );
        // Step 0: the step's own `e$fall`; step 1: the cell the engine sampled into state 1.
        assert!(
            squeezed.contains(
                "dut->d = 0ull; dut->e = 0ull; rise(); dut->e = 1ull; fall(); check(1, \"q\""
            ),
            "{squeezed}"
        );
        assert!(
            squeezed.contains("dut->d = 1ull; rise(); dut->e = 0ull; fall(); check(2, \"q\""),
            "{squeezed}"
        );
        assert!(!tb.contains("dut->e$fall"), "{tb}");
        assert!(!tb.contains("\"e$fall\", (uint64_t)"), "{tb}");
        let single = bench(false);
        assert!(single.contains("static void tick() { dut->clk = 0; dut->eval(); dump(); dut->clk = 1; dut->eval(); dump(); }"));
        assert!(!single.contains("rise()"), "{single}");
    }

    /// `make trace` is the same replay built with `--trace` and `-DMUNUNU_TRACE`, in its own
    /// `obj_dir_trace`, writing `replay.vcd`; the plain `make` neither needs the VCD library nor
    /// writes a file, so the two targets stay independent and the default replay stays fast.
    #[test]
    fn the_makefile_has_a_trace_target_and_the_testbench_dumps_a_vcd_under_it() {
        let cex = ExactCounterexample {
            prefix: vec![
                vec![("state_q".into(), v(0, 3))],
                vec![("state_q".into(), v(1, 3))],
            ],
            cycle: vec![],
            inputs: vec![vec![("go$next".into(), v(1, 1))]],
            unreachable_target: vec![],
        };
        let sources = vec!["/abs/rod.sv".to_string()];
        let b = counterexample_testbench(
            &ReplayDesign {
                top: "rod",
                clock: "clk",
                resets: &[],
                unread_resets: &[],
                free_start: &[],
                sources: &sources,
                include_dirs: &[],
                both_edges: false,
                ticks: &[],
            },
            &cex,
        )
        .unwrap();
        assert!(
            b.makefile.contains("trace: obj_dir_trace/Vrod"),
            "{}",
            b.makefile
        );
        assert!(
            b.makefile
                .contains("--trace \\\n\t  -CFLAGS -DMUNUNU_TRACE --Mdir obj_dir_trace")
        );
        assert!(b.makefile.contains(".PHONY: run trace clean"));
        assert!(
            b.tb_cpp
                .contains("#ifdef MUNUNU_TRACE\n#include \"verilated_vcd_c.h\"")
        );
        assert!(b.tb_cpp.contains("tfp->open(\"replay.vcd\")"));
        assert!(
            b.tb_cpp
                .contains("dut->eval(); dump(); dut->clk = 1; dut->eval(); dump();")
        );
        assert!(b.tb_cpp.contains("if (tfp) { tfp->close(); delete tfp; }"));
    }

    #[test]
    fn an_unreachable_target_has_nothing_to_replay() {
        let cex = ExactCounterexample {
            prefix: vec![],
            cycle: vec![],
            inputs: vec![],
            unreachable_target: vec!["state_q == 5".into()],
        };
        assert!(
            counterexample_testbench(
                &ReplayDesign {
                    top: "t",
                    clock: "clk",
                    resets: &[],
                    unread_resets: &[],
                    free_start: &[],
                    sources: &[],
                    include_dirs: &[],
                    both_edges: false,
                    ticks: &[],
                },
                &cex
            )
            .is_none()
        );
    }

    /// mununu#1459 — a path lists a register the design gives no name under the model's own
    /// name. The bench compares the named register and leaves that one out, saying why: the
    /// design has no signal `state_11` to read, and a `check` on it would not compile.
    #[test]
    fn x1459_a_register_under_the_models_own_name_is_not_compared_and_the_bench_says_so() {
        let sources = vec!["/abs/rod.sv".to_string()];
        let cex = ExactCounterexample {
            prefix: vec![
                vec![("state_q".into(), v(0, 3)), ("state_11".into(), v(5, 4))],
                vec![("state_q".into(), v(1, 3)), ("state_11".into(), v(3, 4))],
            ],
            cycle: vec![],
            inputs: vec![vec![("input_7".into(), v(1, 1))], vec![]],
            unreachable_target: vec![],
        };
        let b = counterexample_testbench(
            &ReplayDesign {
                top: "rod",
                clock: "clk",
                resets: &[],
                unread_resets: &[],
                free_start: &[],
                sources: &sources,
                include_dirs: &[],
                both_edges: false,
                ticks: &[],
            },
            &cex,
        )
        .expect("a bench");
        assert_eq!(b.checks, 2, "state_q at both cycles");
        // Named only in the bench's "not compared" comment: no statement reads or drives it.
        for line in b
            .tb_cpp
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
        {
            assert!(
                !line.contains("state_11") && !line.contains("input_7"),
                "{line}"
            );
        }
        let said: Vec<&String> = b
            .skipped
            .iter()
            .filter(|s| s.starts_with("state_11: "))
            .collect();
        assert_eq!(said.len(), 1, "{:?}", b.skipped);
        assert!(said[0].contains(NO_DESIGN_NAME));
        assert!(
            b.skipped
                .iter()
                .any(|s| s.starts_with("input_7: ") && s.contains(NO_DESIGN_INPUT)),
            "{:?}",
            b.skipped
        );
    }

    /// mununu#1460 — what varies is what the bench does with a step's signals, and when.
    /// One edge per step: the step's inputs go on the ports, the design settles, the signals
    /// are read, then the clock ticks; the last step's inputs are driven too, before the edge
    /// the assertions sample. A signal that names a register the design does not initialise
    /// is written from step 0 (mununu#1475). One step per clock period: not compared, and the
    /// bench says so. A name the bench cannot read is left out with the reason.
    #[test]
    fn x1460_the_bench_reads_a_steps_signals_after_its_inputs_and_before_the_edge() {
        let sources = vec!["/abs/rod.sv".to_string()];
        let cex = ExactCounterexample {
            prefix: vec![vec![("q".into(), v(1, 4))], vec![("q".into(), v(2, 4))]],
            cycle: vec![],
            inputs: vec![vec![("d".into(), v(0, 4))], vec![("d".into(), v(7, 4))]],
            unreachable_target: vec![],
        };
        let signals: Vec<StepSignals> = vec![
            vec![
                ("y".into(), 1),
                ("b".into(), 5),
                ("u.cast$result".into(), 0),
            ],
            vec![("y".into(), 9), ("b".into(), 3)],
        ];
        let free = vec!["b".to_string()];
        let bench = |both_edges: bool, signals: &[StepSignals]| {
            counterexample_testbench_with_signals(
                &ReplayDesign {
                    top: "rod",
                    clock: "clk",
                    resets: &[],
                    unread_resets: &[],
                    free_start: &free,
                    sources: &sources,
                    include_dirs: &[],
                    both_edges,
                    ticks: &[],
                },
                &cex,
                signals,
            )
            .expect("a bench")
        };
        let b = bench(false, &signals);
        let body: Vec<&str> = b
            .tb_cpp
            .lines()
            .map(str::trim)
            .skip_while(|l| !l.starts_with("dut->clk = 0;"))
            .filter(|l| {
                l.starts_with("dut->") || l.starts_with("check(") || l.starts_with("tick()")
            })
            .collect();
        assert_eq!(
            body,
            [
                "dut->clk = 0;",
                "dut->rootp->rod__DOT__b = 5ull; // starts at any value: the trace's",
                "dut->eval();",
                "check(0, \"q\", (uint64_t)dut->rootp->rod__DOT__q, 1ull);",
                "dut->d = 0ull;",
                "dut->eval();",
                "check(0, \"y\", (uint64_t)dut->rootp->rod__DOT__y, 1ull);",
                "check(0, \"b\", (uint64_t)dut->rootp->rod__DOT__b, 5ull);",
                "dut->d = 0ull;",
                "tick();",
                "check(1, \"q\", (uint64_t)dut->rootp->rod__DOT__q, 2ull);",
                "dut->d = 7ull;",
                "dut->eval();",
                "check(1, \"y\", (uint64_t)dut->rootp->rod__DOT__y, 9ull);",
                "check(1, \"b\", (uint64_t)dut->rootp->rod__DOT__b, 3ull);",
                "tick();",
            ],
            "{}",
            b.tb_cpp
        );
        assert_eq!(b.checks, 6);
        assert!(
            b.skipped
                .iter()
                .any(|s| s.starts_with("u.cast$result: ") && s.contains(UNREADABLE_REGISTER)),
            "{:?}",
            b.skipped
        );
        // No signals: the failing cycle's inputs are still driven before the last edge.
        let plain = bench(false, &[]);
        let tail: Vec<&str> = plain
            .tb_cpp
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("dut->d") || l.starts_with("tick()"))
            .collect();
        assert_eq!(
            tail,
            ["dut->d = 0ull;", "tick();", "dut->d = 7ull;", "tick();"]
        );
        assert_eq!(plain.checks, 2);
        // One step per clock period: the signals are not compared, and the bench says so.
        let two = bench(true, &signals);
        assert_eq!(two.checks, 2, "{}", two.tb_cpp);
        assert!(
            two.skipped
                .iter()
                .any(|s| s.starts_with("the signals the property reads: not compared")),
            "{:?}",
            two.skipped
        );
        // The wave file lists the signals it can name, after the registers.
        let d = ReplayDesign {
            top: "rod",
            clock: "clk",
            resets: &[],
            unread_resets: &[],
            free_start: &[],
            sources: &sources,
            include_dirs: &[],
            both_edges: false,
            ticks: &[],
        };
        let gtkw = gtkwave_save_with_signals(
            &d,
            &cex,
            &[
                ("y".to_string(), 4),
                ("u.cast$result".to_string(), 1),
                ("q".to_string(), 4),
            ],
        );
        assert!(
            gtkw.ends_with(
                "-signals the property reads\n@24\nTOP.rod.y[3:0]\n[pattern_trace] 1\n[pattern_trace] 0\n"
            ),
            "{gtkw}"
        );
        assert!(!gtkwave_save(&d, &cex).contains("signals the property reads"));
    }

    fn one_step() -> ExactCounterexample {
        ExactCounterexample {
            prefix: vec![
                vec![("state_q".into(), v(0, 3))],
                vec![("state_q".into(), v(1, 3))],
            ],
            cycle: vec![],
            inputs: vec![vec![("go$next".into(), v(1, 1))]],
            unreachable_target: vec![],
        }
    }

    /// mununu#1551 — where the bench's clock comes from, over what the lift knows: the caller's
    /// name, independent clocks, the one input the model is clocked on (on the usual list or
    /// not, whatever other word the source mentions), and the word search only without one.
    #[test]
    fn x1551_the_bench_clock_is_the_lift_s_before_it_is_a_usual_name() {
        let names = |clocks: &[&str], inputs: &[&str]| {
            let mut netlist = crate::adapter::yosys::netlist::Netlist::default();
            netlist.inputs = inputs.iter().map(|c| c.to_string()).collect();
            crate::trace::TraceNames {
                clocks: clocks.iter().map(|c| c.to_string()).collect(),
                netlist: Some(std::sync::Arc::new(netlist)),
                ..Default::default()
            }
        };
        let text = "// not clk\nmodule m(input logic clk_i);";
        let two = ["ca".to_string(), "cb".to_string()];
        let one = names(&["tick"], &["tick", "d"]);
        for (what, given, independent, names, source, expected) in [
            (
                "the caller's",
                Some("mine"),
                &two[..],
                &one,
                text,
                Some("mine"),
            ),
            ("independent clocks", None, &two[..], &one, text, Some("ca")),
            (
                "the model's one clock",
                None,
                &[][..],
                &one,
                text,
                Some("tick"),
            ),
            (
                "one clock on both edges",
                None,
                &[][..],
                &names(&["tick", "tick"], &["tick"]),
                text,
                Some("tick"),
            ),
            (
                "merged clocks: the usual names",
                None,
                &[][..],
                &names(&["ca", "cb"], &["ca", "cb"]),
                text,
                Some("clk"),
            ),
            (
                "a derived clock: the usual names",
                None,
                &[][..],
                &names(&["gated"], &["clk_i"]),
                "module m(input logic clk_i);",
                Some("clk_i"),
            ),
            (
                "none",
                None,
                &[][..],
                &crate::trace::TraceNames::default(),
                "module m(input logic t);",
                None,
            ),
        ] {
            assert_eq!(
                bench_clock(given, independent, names, source).as_deref(),
                expected,
                "{what}"
            );
        }
    }

    /// mununu#1543 — what stops the simulation before the trace's last step, over the actions
    /// another assertion can have when it fails first. Every one but `$fatal` lets the bench
    /// reach its verdict, with the row's own assertion failing on the final state.
    #[test]
    #[ignore = "requires the mununu-sva image (verilator + make); run by the e2e sweep"]
    fn e2e_x1543_another_assertion_failing_earlier_does_not_end_the_replay() {
        let root = crate::adapter::verilator::scratch_root().expect("a scratch root");
        let dir = tempfile::Builder::new()
            .prefix("x1543")
            .tempdir_in(root)
            .expect("tempdir");
        let cex = ExactCounterexample {
            prefix: (0..4).map(|n| vec![("a".to_string(), v(n, 2))]).collect(),
            cycle: vec![],
            inputs: vec![],
            unreachable_target: vec![],
        };
        let own = ExpectedAssertion {
            at: Some(crate::trace::SourceLoc {
                file: "one.sv".into(),
                line: 5,
            }),
        };
        for (what, action, reaches) in [
            ("default", "", true),
            ("error", "else $error(\"mine\")", true),
            ("stop", "else $stop", true),
            ("finish", "else $finish", true),
            ("fatal", "else $fatal(1, \"mine\")", false),
        ] {
            let at = dir.path().join(what);
            std::fs::create_dir_all(&at).expect("mkdir");
            let source = at.join("one.sv");
            std::fs::write(
                &source,
                format!(
                    "module one(input logic clk, input logic rst_n, output logic [1:0] a);\n\
                     always_ff @(posedge clk)\n\
                     if (!rst_n) a <= 0; else a <= a + 1;\n\
                     a_first: assert property (@(posedge clk) disable iff (!rst_n) a != 1) {action};\n\
                     a_later: assert property (@(posedge clk) disable iff (!rst_n) a != 3);\n\
                     endmodule\n"
                ),
            )
            .expect("write");
            let sources = vec![source.to_string_lossy().into_owned()];
            let bench = counterexample_testbench(
                &ReplayDesign {
                    top: "one",
                    clock: "clk",
                    resets: &[("rst_n".to_string(), 0)],
                    unread_resets: &[],
                    free_start: &[],
                    sources: &sources,
                    include_dirs: &[],
                    both_edges: false,
                    ticks: &[],
                },
                &cex,
            )
            .expect("a bench");
            std::fs::write(at.join("tb.cpp"), &bench.tb_cpp).expect("write");
            std::fs::write(at.join("Makefile"), &bench.makefile).expect("write");
            let run = run_replay(&at, false);
            if reaches {
                let run = run.unwrap_or_else(|e| panic!("{what}: {}", e.reason));
                assert_eq!(run.parse.matched, Some(true), "{what}: {}", run.output);
                assert_eq!(
                    assertion_seen(&own, &run.parse.assertions),
                    AssertionSeen::Fired,
                    "{what}: {}",
                    run.output
                );
            } else {
                let reason = run.expect_err("a $fatal ends the run").reason;
                assert!(reason.contains("one.sv:4"), "{what}: {reason}");
            }
        }
    }

    /// mununu#1323 — the bench of a design whose assertions come from macros in two headers,
    /// one beside the source and one in a directory the caller named: with the include
    /// directories the build finds both, the registers follow the trace and the assertion
    /// fails under Verilator. Without them (the Makefile as it was) Verilator, which does not
    /// search the including file's own directory, stops at the first header and the bench
    /// gives no verdict.
    #[test]
    #[ignore = "requires the mununu-sva image (verilator + make); run by the e2e sweep"]
    fn e2e_x1323_the_bench_finds_headers_beside_the_source_and_where_the_caller_said() {
        let root = crate::adapter::verilator::scratch_root().expect("a scratch root");
        let dir = tempfile::Builder::new()
            .prefix("x1323")
            .tempdir_in(root)
            .expect("tempdir");
        let at = |rel: &str| dir.path().join(rel);
        for d in ["rtl", "inc", "with", "without"] {
            std::fs::create_dir_all(at(d)).expect("mkdir");
        }
        std::fs::write(
            at("rtl/defs.svh"),
            "`define CHECK_BELOW(name, sig, lim) name: assert property (@(posedge clk) sig != lim);\n",
        )
        .expect("write");
        std::fs::write(
            at("rtl/w_pkg.sv"),
            "package w_pkg;\n  typedef logic [1:0] count_t;\nendpackage\n",
        )
        .expect("write");
        std::fs::write(
            at("inc/other.svh"),
            "`define CHECK_OTHER(name, sig, lim) name: assert property (@(posedge clk) sig <= lim);\n",
        )
        .expect("write");
        std::fs::write(
            at("rtl/top.sv"),
            "`include \"defs.svh\"\n`include \"other.svh\"\n\
             module top(input logic clk, input logic rst_n, output w_pkg::count_t c);\n\
             always_ff @(posedge clk or negedge rst_n) if (!rst_n) c <= 2'd0; else c <= c + 2'd1;\n\
             `CHECK_BELOW(a_c_below_three, c, 2'd3)\n\
             `CHECK_OTHER(a_c_at_most_three, c, 2'd3)\n\
             endmodule\n",
        )
        .expect("write");
        let cex = ExactCounterexample {
            prefix: (0..4).map(|n| vec![("c".into(), v(n, 2))]).collect(),
            cycle: vec![],
            inputs: vec![vec![]; 3],
            unreachable_target: vec![],
        };
        // Listed as the caller lists them: the top first, then the header it includes (which
        // must not be compiled by itself) and the package its port needs (which must come first).
        let listed: Vec<(String, String)> = ["rtl/top.sv", "rtl/defs.svh", "rtl/w_pkg.sv"]
            .iter()
            .map(|f| {
                (
                    at(f).display().to_string(),
                    std::fs::read_to_string(at(f)).expect("read"),
                )
            })
            .collect();
        let borrowed: Vec<(String, &str)> = listed
            .iter()
            .map(|(n, t)| (n.clone(), t.as_str()))
            .collect();
        let sources = compile_units(&borrowed);
        assert_eq!(
            sources,
            [
                at("rtl/w_pkg.sv").display().to_string(),
                at("rtl/top.sv").display().to_string()
            ]
        );
        let all: Vec<String> = listed.iter().map(|(n, _)| n.clone()).collect();
        let given = vec![at("inc").display().to_string()];
        let run = |name: &str, dirs: &[String]| {
            let bench = counterexample_testbench(
                &ReplayDesign {
                    top: "top",
                    clock: "clk",
                    resets: &[("rst_n".to_string(), 0)],
                    unread_resets: &[],
                    free_start: &[],
                    sources: &sources,
                    include_dirs: dirs,
                    both_edges: false,
                    ticks: &[],
                },
                &cex,
            )
            .expect("a bench");
            std::fs::write(at(name).join("tb.cpp"), &bench.tb_cpp).expect("write");
            std::fs::write(at(name).join("Makefile"), &bench.makefile).expect("write");
            run_replay(&at(name), false)
        };
        let with = run("with", &include_dirs(&all, &given)).expect("the bench ran");
        assert_eq!(with.parse.matched, Some(true), "{}", with.output);
        assert!(
            with.parse
                .assertions
                .iter()
                .any(|a| a.contains("a_c_below_three")),
            "the design's own assertion fails on the last state: {}",
            with.output
        );
        // The Makefile as it was before: no include directory.
        match run("without", &[]) {
            Ok(r) => {
                assert_eq!(r.parse.matched, None, "{}", r.output);
                assert!(
                    r.output.contains("Cannot find include file"),
                    "{}",
                    r.output
                );
            }
            Err(stop) => assert!(
                stop.reason.contains("Cannot find include file"),
                "{}",
                stop.reason
            ),
        }
    }

    /// mununu#1323 — the reason of a build with no verdict leads with the first error.
    #[test]
    fn x1323_a_failed_build_s_reason_leads_with_its_first_error() {
        let long = "%Error: top.sv:1:10: Cannot find include file: 'defs.svh'\na\nb\nc\n\
                    %Error: top.sv:6:1: Define or directive not defined\nd\ne\nf\ng\nmake: Error 1";
        assert_eq!(
            first_error_and_tail(long),
            "%Error: top.sv:1:10: Cannot find include file: 'defs.svh' | … | \
             %Error: top.sv:6:1: Define or directive not defined | d | e | f | g | make: Error 1"
        );
        // Short output is given whole, once.
        assert_eq!(
            first_error_and_tail("%Error: x\nmake: Error 1"),
            "%Error: x | make: Error 1"
        );
        assert_eq!(first_error_and_tail(""), "");
    }

    /// mununu#1323 — what varies: what a listed file is to the others. An included file is not
    /// compiled by itself (by name, whatever its directory or extension; not when the include
    /// is in a comment); a package file comes first; everything else keeps the caller's order.
    #[test]
    fn x1323_an_included_file_is_not_a_unit_and_a_package_comes_first() {
        let units = |files: &[(&str, &str)]| {
            let files: Vec<(String, &str)> =
                files.iter().map(|(n, t)| (n.to_string(), *t)).collect();
            compile_units(&files)
        };
        let top = "`include \"prim_assert.sv\"\n  `include <flop.sv>\nmodule top; endmodule\n";
        let got = units(&[
            ("/d/top.sv", top),
            ("/d/a_pkg.sv", "// types\npackage a_pkg;\nendpackage\n"),
            ("/d/prim_assert.sv", "`include \"std.svh\"\n"),
            ("/d/inc/std.svh", "`define ASSERT(x)\n"),
            ("/d/flop.sv", "`define FLOP\n"),
            (
                "/d/sub.sv",
                "// `include \"b_pkg.sv\"\nmodule sub; endmodule\n",
            ),
            ("/d/b_pkg.sv", "  package b_pkg;\nendpackage\n"),
            ("/d/lonely.svh", "`define X\n"),
            (
                "/d/packager.sv",
                "module packager; endmodule // not a package\n",
            ),
        ]);
        assert_eq!(
            got,
            [
                "/d/a_pkg.sv",
                "/d/b_pkg.sv",
                "/d/top.sv",
                "/d/sub.sv",
                "/d/lonely.svh",
                "/d/packager.sv"
            ]
        );
        assert_eq!(units(&[("top.sv", "module top; endmodule\n")]), ["top.sv"]);
        assert!(units(&[]).is_empty());
    }

    /// mununu#1323 — what varies: where a source sits. A bare name is searched beside the
    /// Makefile; a path gives its directory, once however many sources share it; the caller's
    /// directories follow, without repeating one already there. An include directory the
    /// Makefile cannot carry is refused with the sources.
    #[test]
    fn x1323_every_source_s_directory_and_the_callers_are_include_directories_once() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let rows: [(&[&str], &[&str], &[&str]); 6] = [
            (&["top.sv"], &[], &["."]),
            (&["top.sv", "sva.sv"], &[], &["."]),
            (
                &["rtl/top.sv", "rtl/sub/a.sv", "top_sva.sv"],
                &[],
                &["rtl", "rtl/sub", "."],
            ),
            (
                &["/d/rtl/top.sv", "/d/rtl/b.sv"],
                &["/d/inc", "/d/rtl"],
                &["/d/rtl", "/d/inc"],
            ),
            (&["/top.sv"], &[], &["/"]),
            (&[], &["inc"], &["inc"]),
        ];
        for (sources, given, want) in rows {
            assert_eq!(
                include_dirs(&s(sources), &s(given)),
                s(want),
                "{sources:?} {given:?}"
            );
        }
        let sources = s(&["/abs/top.sv"]);
        let dirs = include_dirs(&sources, &s(&["/abs/my headers"]));
        let design = ReplayDesign {
            top: "top",
            clock: "clk",
            resets: &[],
            unread_resets: &[],
            free_start: &[],
            sources: &sources,
            include_dirs: &dirs,
            both_edges: false,
            ticks: &[],
        };
        assert_eq!(
            bench_refusal(&design),
            Some(BenchRefusal::Sources(s(&["/abs/my headers"])))
        );
    }

    /// mununu#1176 — the cases of "no bench for this design", each with its reason: a source
    /// path the Makefile cannot name carries the path and the caller's own remedy; a top name it
    /// cannot write says whose limit it is; a design it can write is not refused. The generator
    /// refuses what `bench_refusal` refuses, and a caller tells "no path" from "refused" with
    /// `has_path`.
    #[test]
    fn x1176_a_design_the_makefile_cannot_name_is_refused_with_its_reason() {
        fn design<'a>(top: &'a str, sources: &'a [String]) -> ReplayDesign<'a> {
            ReplayDesign {
                top,
                clock: "clk",
                resets: &[],
                unread_resets: &[],
                free_start: &[],
                sources,
                include_dirs: &[],
                both_edges: false,
                ticks: &[],
            }
        }
        let spaced = &[
            "/abs/rod.sv".to_string(),
            "/abs/my project/rod_sva.sv".to_string(),
            "/abs/caf\u{e9}/pkg.sv".to_string(),
        ][..];
        let plain = &["/abs/rod.sv".to_string()][..];
        let remedies = BenchRemedies {
            sources: "copy them",
            clock: "name another",
        };

        let r = bench_refusal(&design("rod", spaced)).expect("a spaced source path");
        assert_eq!(
            r,
            BenchRefusal::Sources(vec![
                "/abs/my project/rod_sva.sv".to_string(),
                "/abs/caf\u{e9}/pkg.sv".to_string()
            ])
        );
        let line = r.message(&remedies);
        assert!(line.contains("`/abs/my project/rod_sva.sv`"), "{line}");
        assert!(line.contains("these are not"), "{line}");
        assert!(line.ends_with("— copy them"), "{line}");
        assert!(!line.contains("/abs/rod.sv`"), "only the paths at fault");

        let r = bench_refusal(&design("rod$1", plain)).expect("a `$` in the top name");
        assert_eq!(r, BenchRefusal::Top("rod$1".to_string()));
        let line = r.message(&remedies);
        assert!(line.contains("a mununu limitation"), "{line}");
        assert!(
            !line.contains("copy them"),
            "no remedy exists for a top name"
        );

        assert_eq!(bench_refusal(&design("rod", plain)), None);

        let cex = one_step();
        assert!(has_path(&cex));
        assert!(counterexample_testbench(&design("rod", spaced), &cex).is_none());
        assert!(counterexample_testbench(&design("rod$1", plain), &cex).is_none());
        assert!(counterexample_testbench(&design("rod", plain), &cex).is_some());
        assert!(!has_path(&ExactCounterexample {
            prefix: vec![],
            cycle: vec![],
            inputs: vec![],
            unreachable_target: vec!["state_q == 5".into()],
        }));
    }

    /// The bench drives the clock as a member of the Verilated model, so a clock name that is
    /// not a port name yields no bench at all (it used to be written into `tb.cpp` as given).
    #[test]
    fn a_clock_name_that_is_not_a_port_name_yields_no_bench() {
        let sources = vec!["/abs/rod.sv".to_string()];
        for clock in OUTSIDE_NAMES {
            let bench = counterexample_testbench(
                &ReplayDesign {
                    top: "rod",
                    clock,
                    resets: &[],
                    unread_resets: &[],
                    free_start: &[],
                    sources: &sources,
                    include_dirs: &[],
                    both_edges: false,
                    ticks: &[],
                },
                &one_step(),
            );
            assert!(bench.is_none(), "clock {clock:?} was written into a bench");
        }
    }

    /// Names no bench file may carry: each has a character that ends the token the name is
    /// written as — a C++ member, a C string literal, a line of the save file.
    const OUTSIDE_NAMES: [&str; 10] = [
        "",
        "1clk",
        "clk x",
        "clk;",
        "clk=0",
        "a\"b",
        "a\\",
        "a\nb",
        "a(0)",
        "caf\u{e9}",
    ];

    /// REPRODUCER of mununu#1341: a run that held two resets inactive. The bench asserts both
    /// for the reset cycle and releases both; it drove the first and never wrote the second.
    /// Fails on the parent (the design carried one reset). The conversion from the report's
    /// list is the one every surface uses:
    ///
    /// | entry of the held resets | the bench |
    /// |---|---|
    /// | `rst_n=1` (held at 1: active low) | asserted at 0, released to 1 |
    /// | `clr=0` (held at 0: active high) | asserted at 1, released to 0 |
    /// | the same reset twice | driven once |
    /// | not `name=<number>` | not driven, and listed in `skipped` |
    /// | none | no reset cycle |
    #[test]
    fn x1341_the_bench_drives_every_reset_the_run_held() {
        let gated: Vec<String> = ["rst_n=1", "clr=0", "rst_n=1", "por", "scan=x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (resets, unread) = held_resets(&gated);
        assert_eq!(
            resets,
            vec![("rst_n".to_string(), 0), ("clr".to_string(), 1)]
        );
        assert_eq!(unread, vec!["por".to_string(), "scan=x".to_string()]);

        let sources = vec!["/abs/rod.sv".to_string()];
        let bench = |resets: &[(String, u64)], unread: &[String]| {
            counterexample_testbench(
                &ReplayDesign {
                    top: "rod",
                    clock: "clk",
                    resets,
                    unread_resets: unread,
                    free_start: &[],
                    sources: &sources,
                    include_dirs: &[],
                    both_edges: false,
                    ticks: &[],
                },
                &one_step(),
            )
            .expect("a bench")
        };
        let b = bench(&resets, &unread);
        let at = |needle: &str| {
            b.tb_cpp
                .find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is not in the bench:\n{}", b.tb_cpp))
        };
        // Both asserted before the reset tick, both released after it.
        let tick = at("    tick();");
        assert!(at("dut->rst_n = 0;") < tick && at("dut->clr = 1;") < tick);
        assert!(at("dut->rst_n = 1;") > tick && at("dut->clr = 0;") > tick);
        assert_eq!(b.tb_cpp.matches("dut->rst_n = 0;").count(), 1);
        for entry in ["por", "scan=x"] {
            assert!(
                b.skipped
                    .iter()
                    .any(|s| s.starts_with(&format!("{entry}: a reset the run held inactive"))),
                "{:?}",
                b.skipped
            );
        }
        // A held reset is never driven as an ordinary input of a step.
        assert!(!b.tb_cpp.contains("dut->por"), "{}", b.tb_cpp);

        let none = bench(&[], &[]);
        assert!(!none.tb_cpp.contains("dut->rst_n"), "{}", none.tb_cpp);
    }

    /// mununu#1347 at the seam where the bench is written: a register the model starts at any
    /// value has the trace's start value WRITTEN into it before the first comparison, and is
    /// then compared like any other; a register the design does initialise is only compared.
    /// Fails on the parent, where the bench compared the simulator's power-up value of a free
    /// register with the trace's and printed MISMATCH with no reason.
    ///
    /// | a register of the trace's first state | the bench |
    /// |---|---|
    /// | starts at any value, readable, at most 64 bits | written, the design settled, then compared |
    /// | initialised by the design | compared only |
    /// | starts at any value, wider than 64 bits | not written; listed with the reason |
    /// | starts at any value, a name outside the grammar | not written; listed with the reason |
    /// | a synthetic cell (`x__past`) named free | neither written nor compared |
    #[test]
    fn x1347_a_register_that_starts_free_is_written_from_the_trace() {
        let wide = CexValue::from_u128(u128::MAX >> 58, 70);
        let cex = ExactCounterexample {
            prefix: vec![
                vec![
                    ("u_sub.cnt".into(), v(5, 4)),
                    ("armed".into(), v(1, 1)),
                    ("big".into(), wide),
                    ("a b".into(), v(1, 1)),
                    ("cnt__past".into(), v(0, 4)),
                ],
                vec![("u_sub.cnt".into(), v(6, 4)), ("armed".into(), v(1, 1))],
            ],
            cycle: vec![],
            inputs: vec![vec![]],
            unreachable_target: vec![],
        };
        let sources = vec!["/abs/rod.sv".to_string()];
        let free: Vec<String> = ["u_sub.cnt", "big", "a b", "cnt__past"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let bench = |free_start: &[String]| {
            counterexample_testbench(
                &ReplayDesign {
                    top: "rod",
                    clock: "clk",
                    resets: &[],
                    unread_resets: &[],
                    free_start,
                    sources: &sources,
                    include_dirs: &[],
                    both_edges: false,
                    ticks: &[],
                },
                &cex,
            )
            .expect("a bench")
        };
        let b = bench(&free);
        let write = "dut->rootp->rod__DOT__u_sub__DOT__cnt = 5ull;";
        let check =
            "check(0, \"u_sub.cnt\", (uint64_t)dut->rootp->rod__DOT__u_sub__DOT__cnt, 5ull);";
        let at = |needle: &str| {
            b.tb_cpp
                .find(needle)
                .unwrap_or_else(|| panic!("`{needle}` is not in the bench:\n{}", b.tb_cpp))
        };
        assert!(at(write) < at("dut->eval();\n    std::printf(\"start values written"));
        assert!(at(write) < at(check), "written, then compared");
        assert!(
            b.tb_cpp
                .contains("start values written from the trace: 1 register(s)"),
            "{}",
            b.tb_cpp
        );
        // The initialised register is compared and never written.
        assert!(b.tb_cpp.contains("check(0, \"armed\""), "{}", b.tb_cpp);
        assert!(!b.tb_cpp.contains("__DOT__armed = "), "{}", b.tb_cpp);
        for name in ["big", "a b"] {
            assert!(
                b.skipped.iter().any(|s| s.starts_with(&format!(
                    "{name}: starts at any value in the model, and the bench cannot write"
                ))),
                "{name}: {:?}",
                b.skipped
            );
        }
        assert!(!b.tb_cpp.contains("cnt__past = "), "{}", b.tb_cpp);

        // No register named free: the bench of before, with no write.
        let plain = bench(&[]);
        assert!(!plain.tb_cpp.contains(write), "{}", plain.tb_cpp);
        assert!(!plain.tb_cpp.contains("start values written"));
        assert!(plain.tb_cpp.contains(check));
    }

    /// Every name of the design that reaches a generated file, by where it comes from, with
    /// what happens to one outside its grammar: the top and a source (mununu#1176), the clock
    /// and the reset (no bench, with the reason — the clock's names the caller's own remedy,
    /// the reset's says whose limit it is), an input port and a register (left out, listed in
    /// `skipped`, the rest of the bench intact), and the same names in `replay.gtkw`. A new
    /// place a name is written adds its row here.
    #[test]
    fn every_name_the_bench_writes_is_held_to_its_grammar() {
        let sources = vec!["/abs/rod.sv".to_string()];
        let remedies = BenchRemedies {
            sources: "copy them",
            clock: "name another",
        };
        fn design<'a>(
            clock: &'a str,
            resets: &'a [(String, u64)],
            sources: &'a [String],
        ) -> ReplayDesign<'a> {
            ReplayDesign {
                top: "rod",
                clock,
                resets,
                unread_resets: &[],
                free_start: &[],
                sources,
                include_dirs: &[],
                both_edges: false,
                ticks: &[],
            }
        }
        let rst_n = vec![("rst_n".to_string(), 0)];
        // A name of that list appears in the `// not compared:` header (one comment line each, no
        // control character) and nowhere else in a generated file.
        let clean = |text: &str, outside: &str, what: &str| {
            if outside.is_empty() {
                return;
            }
            let body: Vec<&str> = text
                .lines()
                .filter(|l| !l.starts_with("// not compared: "))
                .collect();
            assert!(
                !body.join("\n").contains(outside),
                "{what} {outside:?} reached the generated text:\n{text}"
            );
            if outside.chars().any(char::is_control) {
                assert!(
                    !text.contains(outside),
                    "{what} {outside:?} is written with its control character:\n{text}"
                );
            }
        };
        for bad in OUTSIDE_NAMES {
            // The clock: refused, and the reason ends in the caller's remedy.
            let d = design(bad, &[], &sources);
            let r = bench_refusal(&d).expect("a clock outside the grammar");
            assert_eq!(r, BenchRefusal::Clock(bad.to_string()));
            assert!(r.message(&remedies).ends_with("— name another"));
            assert_eq!(gtkwave_save(&d, &one_step()), "");

            // The reset: refused, with no remedy offered.
            let bad_reset = vec![(bad.to_string(), 0)];
            let d = design("clk", &bad_reset, &sources);
            let r = bench_refusal(&d).expect("a reset outside the grammar");
            assert_eq!(r, BenchRefusal::Reset(bad.to_string()));
            let line = r.message(&remedies);
            assert!(line.contains("a mununu limitation"), "{line}");
            assert!(!line.contains("name another"), "{line}");
            assert!(counterexample_testbench(&d, &one_step()).is_none());

            // An input port and a register: the bench is written without them and says so.
            let cex = ExactCounterexample {
                prefix: vec![
                    vec![("state_q".into(), v(0, 3)), (bad.to_string(), v(1, 1))],
                    vec![("state_q".into(), v(1, 3)), (bad.to_string(), v(0, 1))],
                ],
                cycle: vec![],
                inputs: vec![vec![
                    ("go$next".into(), v(1, 1)),
                    (format!("{bad}$next"), v(1, 1)),
                    (bad.to_string(), v(1, 1)),
                ]],
                unreachable_target: vec![],
            };
            let d = design("clk", &rst_n, &sources);
            let b = counterexample_testbench(&d, &cex).expect("the rest of the bench");
            clean(&b.tb_cpp, bad, "a trace name");
            assert_eq!(b.checks, 2, "state_q at both cycles, nothing else");
            assert!(
                b.skipped.iter().any(|s| s.starts_with(&format!("{bad}: "))),
                "{bad:?} is listed: {:?}",
                b.skipped
            );
            assert_eq!(
                b.tb_cpp
                    .lines()
                    .filter(|l| l.starts_with("// not compared: "))
                    .count(),
                b.skipped.len(),
                "one comment line per skipped entry, whatever the name holds"
            );
            clean(&gtkwave_save(&d, &cex), bad, "a trace name");
        }

        // The grammar's own edges: what a register name may be, and what a port name may be.
        for (name, register, port) in [
            ("clk", true, true),
            ("_q0", true, true),
            ("u_sub.cnt", true, false),
            ("mem[3]", true, false),
            ("u.mem[3][10]", true, false),
            ("gen[0].q", true, false),
            ("gen$0.q", true, false),
            ("q$0", false, false),
            ("gen$.q", false, false),
            ("gen$x.q", false, false),
            ("$auto$1", false, false),
            ("mem[]", false, false),
            ("mem[1:0]", false, false),
            ("mem[i]", false, false),
            ("a..b", false, false),
            (".a", false, false),
            ("a]", false, false),
        ] {
            assert_eq!(readable_register(name), register, "register {name:?}");
            assert_eq!(plain_name(name), port, "port {name:?}");
        }

        // A design inside every grammar is not refused, and its save file is written.
        let d = design("clk", &rst_n, &sources);
        assert_eq!(bench_refusal(&d), None);
        assert!(gtkwave_save(&d, &one_step()).contains("TOP.rod.clk"));
    }

    /// mununu#1207 — what varies is the kind of name a trace carries for a cell. Each kind is
    /// read through Verilator's member for it, or left out with a reason that is true of it: a
    /// register under a generate loop was called "not an RTL signal" and never compared.
    #[test]
    fn x1207_every_kind_of_cell_name_is_read_or_left_out_with_a_true_reason() {
        // (the trace's name, Verilator's member below `<top>__DOT__`, the VCD's name)
        let read: [(&str, &str, &str); 9] = [
            ("state_q", "state_q", "state_q"),
            ("u_sub.cnt", "u_sub__DOT__cnt", "u_sub.cnt"),
            ("blk.s", "blk__DOT__s", "blk.s"),
            ("mem[3]", "mem[3]", "mem[3]"),
            ("u.mem[3][10]", "u__DOT__mem[3][10]", "u.mem[3][10]"),
            ("g$0.r", "g__BRA__0__KET____DOT__r", "g[0].r"),
            ("g[0].r", "g__BRA__0__KET____DOT__r", "g[0].r"),
            (
                "g$0.h$1.r",
                "g__BRA__0__KET____DOT__h__BRA__1__KET____DOT__r",
                "g[0].h[1].r",
            ),
            ("u$1.cnt", "u__BRA__1__KET____DOT__cnt", "u[1].cnt"),
        ];
        for (name, member, vcd) in read {
            assert_eq!(member_path(name).as_deref(), Some(member), "{name}");
            assert_eq!(vcd_name(name), vcd, "{name}");
            assert!(!synthetic(name), "{name} is a signal of the design");
        }
        // (the name, whether the verifier added it)
        let left_out: [(&str, bool); 7] = [
            ("armed__past", true),
            ("go$next", true),
            ("mununu_bad", true),
            ("$auto$proc$12", false),
            ("u_fsm.sv2v_cast_2$result", false),
            ("arr$0", false),
            ("\\a-b ", false),
        ];
        for (name, added) in left_out {
            // A cell the verifier added is left out whatever its name reads as; any other is
            // left out because no member is known for it.
            assert_eq!(added_cell(name), added, "{name}");
            assert!(added || member_path(name).is_none(), "{name}");
            assert_eq!(synthetic_reason(name) == "not an RTL signal", added);
        }

        // The bench over one state that has one of each.
        let sources = vec!["/abs/gen.sv".to_string()];
        let rst_n = vec![("rst_n".to_string(), 0)];
        let d = ReplayDesign {
            top: "gen",
            clock: "clk",
            resets: &rst_n,
            unread_resets: &[],
            free_start: &[],
            sources: &sources,
            include_dirs: &[],
            both_edges: false,
            ticks: &[],
        };
        let state = |x: u64| -> Vec<(String, CexValue)> {
            vec![
                ("g$0.r".into(), v(x, 3)),
                ("u$1.cnt".into(), v(x, 2)),
                ("armed__past".into(), v(0, 1)),
                ("$auto$proc$12".into(), v(0, 1)),
                ("arr$0".into(), v(0, 1)),
            ]
        };
        let cex = ExactCounterexample {
            prefix: vec![state(0), state(1)],
            cycle: vec![],
            inputs: vec![vec![("go".into(), v(1, 1))]],
            unreachable_target: vec![],
        };
        let b = counterexample_testbench(&d, &cex).expect("a bench");
        assert_eq!(b.checks, 4, "the two registers at both cycles: {:?}", b);
        assert!(
            b.tb_cpp.contains(
                "check(1, \"g$0.r\", (uint64_t)dut->rootp->gen__DOT__g__BRA__0__KET____DOT__r, 1ull);"
            ) && b.tb_cpp.contains(
                "check(0, \"u$1.cnt\", (uint64_t)dut->rootp->gen__DOT__u__BRA__1__KET____DOT__cnt, 0ull);"
            ),
            "{}",
            b.tb_cpp
        );
        assert_eq!(
            b.skipped,
            vec![
                format!("$auto$proc$12: {UNREADABLE_REGISTER}"),
                "armed__past: not an RTL signal".to_string(),
                format!("arr$0: {UNREADABLE_REGISTER}"),
            ],
            "only a cell the verifier added is called not an RTL signal"
        );
        let gtkw = gtkwave_save(&d, &cex);
        assert!(
            gtkw.contains("TOP.gen.g[0].r[2:0]\n") && gtkw.contains("TOP.gen.u[1].cnt[1:0]\n"),
            "{gtkw}"
        );
        assert!(!gtkw.contains('$'), "{gtkw}");
    }

    /// mununu#1176 — the Verilator binary is one shell word in both recipes, so a
    /// `MUNUNU_VERILATOR_PATH` under a directory with a space runs (it used to split at the
    /// space and the row said the bench did not reach its verdict).
    #[test]
    fn x1176_the_makefile_runs_the_verilator_binary_as_one_word() {
        let sources = vec!["/abs/rod.sv".to_string()];
        let b = counterexample_testbench(
            &ReplayDesign {
                top: "rod",
                clock: "clk",
                resets: &[],
                unread_resets: &[],
                free_start: &[],
                sources: &sources,
                include_dirs: &[],
                both_edges: false,
                ticks: &[],
            },
            &one_step(),
        )
        .expect("a bench");
        assert_eq!(
            b.makefile.matches("\t\"$(VERILATOR)\" --cc ").count(),
            2,
            "{}",
            b.makefile
        );
        assert_eq!(
            b.makefile.matches("$(VERILATOR)").count(),
            2,
            "no unquoted use is left: {}",
            b.makefile
        );
    }
}

// -------------------------------------------------------------------------------------------------
// Running the bench (2026-10-29). `--replay` / `replay: true` build and run what `--emit-testbench`
// wrote, so the report carries the simulator's verdict instead of leaving `make` to the reader;
// `replay.gtkw` opens the VCD on the trace's own signals.

/// One mismatching comparison the bench printed: `cycle N: NAME = 0xGOT, trace says 0xWANT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayMismatch {
    pub cycle: u32,
    pub register: String,
    pub got: String,
    pub expected: String,
}

/// What the bench's output says, read from `make` / `make trace` output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayParse {
    /// `Some(true)` on a `MATCH` line, `Some(false)` on `MISMATCH (n)`, `None` when the bench never
    /// reached its verdict (a compile error, a missing tool).
    pub matched: Option<bool>,
    pub mismatches: usize,
    pub first_mismatch: Option<ReplayMismatch>,
    /// Verilator's `Assertion failed` lines after the verdict line, without their severity: the
    /// assertions that failed on the final state. A failure printed before the verdict is at an
    /// earlier step (mununu#1543): it says nothing of this row, and stays in the run's log.
    pub assertions: Vec<String>,
    /// `make trace` printed `wrote replay.vcd`.
    pub vcd_written: bool,
}

/// Verilator's line for a failing assertion without its prefix: the simulation time and the
/// severity (`[0] %Error: gen.sv:14: Assertion failed in TOP.gen.p_small: …`; the time was
/// left in, so the `%Error: ` after it was too). The severity is the one of the assertion's
/// `else` action: `%Fatal: ` for `$fatal`. Any other line is returned as it is.
fn assertion_line(line: &str) -> &str {
    ["%Error: ", "%Fatal: ", "%Warning: ", "-Info: "]
        .iter()
        .find_map(|severity| match line.split_once(severity) {
            Some((before, rest)) if before.is_empty() || before.trim_end().ends_with(']') => {
                Some(rest)
            }
            _ => None,
        })
        .unwrap_or(line)
}

/// The assertion of the design a row's replay is expected to show failing: the row is a
/// `violated` `assert` written in the RTL, with a finite path (a lasso has no last state for
/// the simulator to check). Verilator checks it under `--assert`, on the edge the bench adds
/// after the last state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedAssertion {
    /// Where the assertion is written (`file.sv:14`, the file's basename), when the run knows.
    pub at: Option<crate::trace::SourceLoc>,
}

/// What Verilator said of the row's assertion (mununu#1255).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertionSeen {
    /// The row's assertion failed in the replay.
    Fired,
    /// Assertions failed, none of them at the row's source line.
    AnotherFired,
    /// No assertion failed.
    NotFired,
}

impl AssertionSeen {
    /// The wire tag: `"fired"` | `"another-fired"` | `"not-fired"`.
    pub fn tag(self) -> &'static str {
        match self {
            AssertionSeen::Fired => "fired",
            AssertionSeen::AnotherFired => "another-fired",
            AssertionSeen::NotFired => "not-fired",
        }
    }
}

/// Read Verilator's assertion lines against the row's assertion. A line names its assertion by
/// `file:line:` at its start; with no location for the row, any failing assertion counts as
/// the row's (the bench replays one row's trace).
pub fn assertion_seen(expected: &ExpectedAssertion, fired: &[String]) -> AssertionSeen {
    if fired.is_empty() {
        return AssertionSeen::NotFired;
    }
    let Some(at) = &expected.at else {
        return AssertionSeen::Fired;
    };
    let here = format!("{}:{}:", at.file, at.line);
    let names_it = |line: &str| {
        // The location as Verilator prints it: a path or a basename, then the line.
        line.split_whitespace()
            .next()
            .is_some_and(|loc| loc == here || loc.ends_with(&format!("/{here}")))
    };
    if fired.iter().any(|l| names_it(l)) {
        AssertionSeen::Fired
    } else {
        AssertionSeen::AnotherFired
    }
}

/// Parse the bench's output. Pure, so the lines the bench prints and the lines the report reads
/// are pinned against each other (the seam).
pub fn parse_replay_output(text: &str) -> ReplayParse {
    let mut p = ReplayParse::default();
    for raw in text.lines() {
        let line = raw.trim();
        if line == "MATCH" {
            p.matched = Some(true);
        } else if let Some(rest) = line.strip_prefix("MISMATCH (") {
            p.matched = Some(false);
            // A count this reader cannot parse is still a mismatch: never zero beside `MISMATCH`.
            p.mismatches = rest.trim_end_matches(')').trim().parse().unwrap_or(1);
        } else if let Some(rest) = line.strip_prefix("cycle ") {
            if p.first_mismatch.is_none()
                && let Some((cyc, tail)) = rest.split_once(": ")
                && let Some((reg, vals)) = tail.split_once(" = ")
                && let Some((got, want)) = vals.split_once(", trace says ")
                && let Ok(cycle) = cyc.trim().parse::<u32>()
            {
                p.first_mismatch = Some(ReplayMismatch {
                    cycle,
                    register: reg.trim().to_string(),
                    got: got.trim().to_string(),
                    expected: want.trim().to_string(),
                });
            }
        } else if line.contains("Assertion failed") {
            if p.matched.is_some() {
                p.assertions.push(assertion_line(line).to_string());
            }
        } else if line == "wrote replay.vcd" {
            p.vcd_written = true;
        }
    }
    p
}

/// The bench, built and run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayRun {
    pub parse: ReplayParse,
    /// `replay.vcd`'s size when `make trace` wrote it.
    pub vcd_bytes: Option<u64>,
    /// The bench's own lines — verdict, mismatches, assertions, the VCD line — for the report.
    pub log: String,
    /// Everything `make` printed, for `replay.log`.
    pub output: String,
    pub verilator_version: String,
}

/// Why a bench did not give a verdict (mununu#1223). `timed_out` is the build or the run stopped
/// at the tool time limit, which the result reports as `timed-out`: the bench may be fine, and
/// waiting longer is the remedy. Anything else — Verilator or `make` missing, a compile error, a
/// directory `make` cannot build in — is `unavailable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayStop {
    pub timed_out: bool,
    pub reason: String,
}

impl From<String> for ReplayStop {
    fn from(reason: String) -> Self {
        ReplayStop {
            timed_out: false,
            reason,
        }
    }
}

/// Build and run the bench in `dir`: `make`, then `make trace` when `with_trace`. `Err` names what
/// stopped it — Verilator or `make` missing, a compile error, the tool time limit — so the report
/// says `replay: unavailable — …` or `replay: timed out — …` rather than nothing. An explicit `MUNUNU_VERILATOR_PATH` reaches the
/// Makefile as `VERILATOR=`.
///
/// A `dir` whose path has whitespace is refused before `make` starts
/// ([`crate::adapter::verilator::build_dir_refusal`], mununu#1176): Verilator's own build refuses
/// it, and its message names a `make` variable, not anything the user passed. The caller that
/// chose the directory names the remedy (the CLI's `--emit-testbench`, the server's
/// `MUNUNU_LIFT_STAGING_ROOT`); this is the backstop for one that did not ask first.
pub fn run_replay(dir: &std::path::Path, with_trace: bool) -> Result<ReplayRun, ReplayStop> {
    run_replay_within(dir, with_trace, crate::adapter::tool_timeout())
}

/// What a build that gave no verdict printed, for the reason: the last lines, led by the first
/// error when the tail does not hold it. The first error is the cause (mununu#1323: "Cannot
/// find include file" came first and the tail showed only the undefined macro that followed).
fn first_error_and_tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let tail_from = lines.len().saturating_sub(6);
    let first = lines[..tail_from]
        .iter()
        .find(|l| l.trim_start().starts_with("%Error"));
    first
        .into_iter()
        .chain(first.map(|_| &"…"))
        .chain(&lines[tail_from..])
        .copied()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// [`run_replay`] with the tool wall given: the seam its test drives without the environment.
fn run_replay_within(
    dir: &std::path::Path,
    with_trace: bool,
    wall: Option<std::time::Duration>,
) -> Result<ReplayRun, ReplayStop> {
    if let Some(why) = crate::adapter::verilator::build_dir_refusal(dir) {
        return Err(why.into());
    }
    let verilator = crate::adapter::verilator::locate_verilator().map_err(|e| e.message)?;
    let run = |target: Option<&str>| -> Result<String, ReplayStop> {
        let mut cmd = std::process::Command::new("make");
        cmd.arg("-C").arg(dir);
        if let Some(t) = target {
            cmd.arg(t);
        }
        if verilator.path.is_absolute() {
            cmd.arg(format!("VERILATOR={}", verilator.path.display()));
        }
        // mununu#1196, mununu#1223 — through the adapter's one waiting helper, under the tool
        // wall: a cancelled run ends the build or the simulation `make` started, and one that
        // never returns is stopped and reported as its own outcome.
        let what = match target {
            Some("trace") => {
                "the build and run of the replay testbench with waveforms (`make trace`)"
            }
            _ => "the build and run of the replay testbench (`make`)",
        };
        let (_status, stdout, stderr) = crate::adapter::run_tool_within(&mut cmd, what, wall)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::TimedOut {
                    ReplayStop {
                        timed_out: true,
                        reason: e.to_string(),
                    }
                } else {
                    format!("make: {e} (is `make` installed?)").into()
                }
            })?;
        Ok(format!("{stdout}{stderr}"))
    };
    let mut output = run(None)?;
    let mut parse = parse_replay_output(&output);
    if parse.matched.is_none() {
        return Err(format!(
            "the bench did not reach its verdict (verilator {}): {}",
            verilator.version,
            first_error_and_tail(&output)
        )
        .into());
    }
    let mut vcd_bytes = None;
    if with_trace {
        let t = run(Some("trace"))?;
        let pt = parse_replay_output(&t);
        if pt.vcd_written {
            vcd_bytes = std::fs::metadata(dir.join("replay.vcd"))
                .ok()
                .map(|m| m.len());
        }
        parse.vcd_written = pt.vcd_written;
        output.push_str(&t);
    }
    let log = output
        .lines()
        .map(str::trim)
        .filter(|l| {
            *l == "MATCH"
                || l.starts_with("MISMATCH (")
                || l.starts_with("start values written from the trace")
                || l.starts_with("cycle ")
                || l.contains("Assertion failed")
                || *l == "wrote replay.vcd"
        })
        .map(|l| assertion_line(l).to_string())
        // `make trace` re-runs the bench, so its verdict line repeats: keep one.
        .fold(Vec::<String>::new(), |mut acc, l| {
            if acc.last() != Some(&l) {
                acc.push(l);
            }
            acc
        })
        .join("\n");
    Ok(ReplayRun {
        parse,
        vcd_bytes,
        log,
        output,
        verilator_version: verilator.version,
    })
}

/// A GTKWave save file for `replay.vcd`: the clock, the trace's inputs and the registers it names,
/// in trace order, under `TOP.<top>.` as Verilator dumps them (`--public-flat-rw` puts every design
/// signal there; a hierarchical name keeps its dots). Vectors show in decimal, as the report prints
/// them. Open with `gtkwave replay.vcd replay.gtkw` from the bench's directory.
///
/// It is written beside a bench, so it lists what the bench could name: a signal outside
/// [`readable_register`] is left out (each signal is one line of the file), and a design
/// [`bench_refusal`] refuses has no save file (the empty string).
pub fn gtkwave_save(design: &ReplayDesign<'_>, cex: &ExactCounterexample) -> String {
    gtkwave_save_with_signals(design, cex, &[])
}

/// [`gtkwave_save`] with a `signals` group: the names the property reads that are a function
/// of the registers and inputs (mununu#1460), each `(name, bits)`.
pub fn gtkwave_save_with_signals(
    design: &ReplayDesign<'_>,
    cex: &ExactCounterexample,
    signals: &[(String, u32)],
) -> String {
    if bench_refusal(design).is_some() {
        return String::new();
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut inputs: Vec<(String, u32)> = Vec::new();
    for (name, v) in cex.inputs.first().into_iter().flatten() {
        if name == design.clock
            || design.ticks.iter().any(|t| t.input == *name)
            || synthetic(name)
            || !readable_register(name)
            || !seen.insert(name.clone())
        {
            continue;
        }
        inputs.push((name.clone(), v.bits()));
    }
    let mut regs: Vec<(String, u32)> = Vec::new();
    for (name, v) in cex.prefix.first().into_iter().flatten() {
        if synthetic(name) || !readable_register(name) || !seen.insert(name.clone()) {
            continue;
        }
        regs.push((name.clone(), v.bits()));
    }
    let sig = |name: &str, bits: u32| -> String {
        let name = vcd_name(name);
        if bits <= 1 {
            format!("@28\nTOP.{}.{name}\n", design.top)
        } else {
            format!("@24\nTOP.{}.{name}[{}:0]\n", design.top, bits - 1)
        }
    };
    let mut s = String::new();
    s.push_str("[*]\n[*] GTKWave Analyzer save file, generated by mununu `sv verify-auto --emit-testbench`:\n");
    s.push_str("[*] the clock, the trace's inputs and the registers it names. Open: gtkwave replay.vcd replay.gtkw\n[*]\n");
    s.push_str("[dumpfile] \"replay.vcd\"\n[timestart] 0\n[size] 1400 800\n[pos] -1 -1\n");
    s.push_str(&format!(
        "[treeopen] TOP.\n[treeopen] TOP.{}.\n[sst_width] 240\n[signals_width] 280\n[sst_expanded] 1\n",
        design.top
    ));
    if design.ticks.is_empty() {
        s.push_str(&sig(design.clock, 1));
    }
    for t in design.ticks {
        s.push_str(&sig(&t.input, 1));
    }
    if !inputs.is_empty() {
        s.push_str("@200\n-inputs\n");
        for (n, b) in &inputs {
            s.push_str(&sig(n, *b));
        }
    }
    if !regs.is_empty() {
        s.push_str("@200\n-registers\n");
        for (n, b) in &regs {
            s.push_str(&sig(n, *b));
        }
    }
    let shown: Vec<&(String, u32)> = signals
        .iter()
        .filter(|(n, _)| !synthetic(n) && readable_register(n) && !seen.contains(n))
        .collect();
    if !shown.is_empty() {
        s.push_str("@200\n-signals the property reads\n");
        for (n, b) in shown {
            s.push_str(&sig(n, *b));
        }
    }
    s.push_str("[pattern_trace] 1\n[pattern_trace] 0\n");
    s
}

#[cfg(test)]
mod run_tests {
    use super::*;

    /// mununu#1176 — a build directory whose path has whitespace is refused before `make` (or
    /// the search for Verilator) starts, with Verilator's limit named instead of the tail of its
    /// `make` output.
    #[test]
    fn x1176_a_replay_in_a_directory_with_whitespace_is_refused_before_make_starts() {
        let dir = std::env::temp_dir().join("mununu x1176 replay");
        let err = run_replay(&dir, true).expect_err("refused");
        assert!(!err.timed_out, "{err:?}");
        let err = err.reason;
        assert!(err.contains("whitespace"), "{err}");
        assert!(err.contains("a limit of Verilator's build"), "{err}");
        assert!(!dir.exists(), "nothing was created");
    }

    /// The lines the bench prints are the lines the report reads: MATCH, MISMATCH with its first
    /// cycle line, Verilator's assertion line, the VCD line.
    #[test]
    fn the_bench_output_parses_into_verdict_mismatch_assertion_and_vcd() {
        let ok = parse_replay_output(
            "verilator: building\nMATCH\n%Error: p_sva.sv:14: Assertion failed in TOP.p.u_sva: a_one\nwrote replay.vcd\n",
        );
        assert_eq!(ok.matched, Some(true));
        assert_eq!(ok.mismatches, 0);
        assert_eq!(
            ok.assertions,
            vec!["p_sva.sv:14: Assertion failed in TOP.p.u_sva: a_one".to_string()]
        );
        assert!(ok.vcd_written);
        let bad = parse_replay_output(
            "cycle 3: state_q = 0x2, trace says 0x1\ncycle 4: lof_q = 0x0, trace says 0x1\nMISMATCH (2)\n",
        );
        assert_eq!(bad.matched, Some(false));
        assert_eq!(bad.mismatches, 2);
        assert_eq!(
            bad.first_mismatch,
            Some(ReplayMismatch {
                cycle: 3,
                register: "state_q".into(),
                got: "0x2".into(),
                expected: "0x1".into()
            })
        );
        assert!(!bad.vcd_written);
        // Verilator 5 writes the simulation time before `%Error:` (mununu#1207's transcript).
        let timed = parse_replay_output(
            "MATCH\n[0] %Error: gen.sv:14: Assertion failed in TOP.gen.p_small: 'assert' failed.\n",
        );
        assert_eq!(
            timed.assertions,
            vec!["gen.sv:14: Assertion failed in TOP.gen.p_small: 'assert' failed.".to_string()]
        );
        let none = parse_replay_output(
            "%Error: Cannot find file containing module: 'x'\nmake: *** [obj_dir/Vx] Error 1\n",
        );
        assert_eq!(
            none.matched, None,
            "no verdict line means the bench never ran"
        );
    }

    /// mununu#1223 — a bench stopped at the tool time limit is `timed-out`, with the limit and its
    /// variable as the reason; a bench that could not be built or run stays `unavailable`.
    #[test]
    fn x1223_a_replay_stopped_at_the_tool_wall_is_timed_out_not_unavailable() {
        use crate::trace::ReplayResultView;
        let reason = crate::adapter::tool_wall_message(
            "the build and run of the replay testbench (`make`)",
            std::time::Duration::from_secs(900),
        );
        let stopped = ReplayResultView::from_run(
            6,
            None,
            Err(ReplayStop {
                timed_out: true,
                reason: reason.clone(),
            }),
        );
        assert_eq!(stopped.outcome, "timed-out");
        assert_eq!(stopped.reason.as_deref(), Some(reason.as_str()));
        assert!(stopped.assertion.is_none() && stopped.note.is_none());
        let broken = ReplayResultView::from_run(6, None, Err("make: not found".to_string().into()));
        assert_eq!(broken.outcome, "unavailable");
    }

    /// mununu#1207 and mununu#1255 — what a replay's result says, over what varies: how many
    /// comparisons the bench made, what they said, whether the row has an assertion Verilator
    /// should show failing, and what Verilator showed. `match` was the answer to a run that
    /// compared nothing, and to a run in which the row's assertion did not fail.
    #[test]
    fn x1207_x1255_a_replay_says_what_it_compared_and_whether_the_assertion_fired() {
        use crate::trace::{ReplayResultView, SourceLoc};
        let run = |text: &str| ReplayRun {
            parse: parse_replay_output(text),
            vcd_bytes: None,
            log: String::new(),
            output: text.to_string(),
            verilator_version: "5.055".to_string(),
        };
        let here = ExpectedAssertion {
            at: Some(SourceLoc {
                file: "gen.sv".to_string(),
                line: 14,
            }),
        };
        let unplaced = ExpectedAssertion { at: None };
        let fired =
            "MATCH\n[0] %Error: gen.sv:14: Assertion failed in TOP.gen.p_small: 'assert' failed.\n";
        let fired_abs =
            "MATCH\n[0] %Error: /w/rtl/gen.sv:14: Assertion failed in TOP.gen.p_small: x\n";
        let other = "MATCH\n[0] %Error: gen.sv:9: Assertion failed in TOP.gen.p_other: x\n";
        let other_file = "MATCH\n[0] %Error: again.sv:14: Assertion failed in TOP.gen.u.p: x\n";
        let own = "[0] %Error: gen.sv:14: Assertion failed in TOP.gen.p_small: x\n";
        let another = "[0] %Error: gen.sv:9: Assertion failed in TOP.gen.p_other: x\n";
        let earlier = format!("{another}MATCH\n{own}");
        let too_soon = "[0] %Error: gen.sv:14: Assertion failed in TOP.gen.p_small: x\nMATCH\n";
        let both = format!("MATCH\n{another}{own}");
        let fatal = "MATCH\n[0] %Fatal: gen.sv:14: Assertion failed in TOP.gen.p_small: x\n";
        let quiet = "MATCH\n";
        let differs = "cycle 1: q = 0x1, trace says 0x0\nMISMATCH (1)\n";
        // (checks, expected, output) → (outcome, assertion, a note is present)
        #[allow(clippy::type_complexity)]
        let cases: [(
            usize,
            Option<&ExpectedAssertion>,
            &str,
            &str,
            Option<&str>,
            bool,
        ); 15] = [
            (4, Some(&here), fired, "match", Some("fired"), false),
            // mununu#1543 — another assertion at an earlier step, then the row's own.
            (4, Some(&here), &earlier, "match", Some("fired"), false),
            // The row's own only at an earlier step: not on the final state.
            (4, Some(&here), too_soon, "match", Some("not-fired"), true),
            // Two on the final state, the row's own second.
            (4, Some(&here), &both, "match", Some("fired"), false),
            // `else $fatal(…)` as the row's own action.
            (4, Some(&here), fatal, "match", Some("fired"), false),
            (4, Some(&here), fired_abs, "match", Some("fired"), false),
            (4, Some(&unplaced), fired, "match", Some("fired"), false),
            (4, Some(&here), quiet, "match", Some("not-fired"), true),
            (4, Some(&here), other, "match", Some("another-fired"), true),
            (
                4,
                Some(&here),
                other_file,
                "match",
                Some("another-fired"),
                true,
            ),
            (4, None, quiet, "match", None, false),
            (4, None, fired, "match", None, false),
            (
                0,
                Some(&here),
                fired,
                "nothing-compared",
                Some("fired"),
                true,
            ),
            (0, None, quiet, "nothing-compared", None, true),
            (
                4,
                Some(&here),
                differs,
                "mismatch",
                Some("not-fired"),
                false,
            ),
        ];
        for (checks, expected, text, outcome, assertion, noted) in cases {
            let view = ReplayResultView::from_run(checks, expected, Ok(run(text)));
            let what = format!("{checks} checks, {expected:?}, {text:?}: {view:?}");
            assert_eq!(view.outcome, outcome, "{what}");
            assert_eq!(view.assertion.as_deref(), assertion, "{what}");
            assert_eq!(view.note.is_some(), noted, "{what}");
        }
        // The two sentences say what they are about, in the reader's words.
        let quiet_row = ReplayResultView::from_run(4, Some(&here), Ok(run(quiet)));
        let note = quiet_row.note.expect("a note");
        assert!(
            note.contains("gen.sv:14") && note.contains("cannot tell which"),
            "{note}"
        );
        let empty = ReplayResultView::from_run(0, None, Ok(run(quiet)));
        assert!(
            empty
                .note
                .is_some_and(|n| n.contains("compared no register")),
            "a run of 0 checks is not a match"
        );
        // A replay that could not run has neither.
        let down =
            ReplayResultView::from_run(4, Some(&here), Err("no verilator".to_string().into()));
        assert_eq!(
            (down.outcome.as_str(), down.assertion, down.note),
            ("unavailable", None, None)
        );
    }

    /// The save file lists the clock, then the inputs, then the registers, under `TOP.<top>.`, with
    /// vectors ranged and in decimal and 1-bit signals in binary; synthetic cells and the clock
    /// among the inputs are left out.
    #[test]
    fn the_gtkwave_save_file_lists_the_traces_signals_in_order() {
        use crate::adapter::btor2::cex_value::CexValue;
        let cell = |n: &str, v: u64, b: u32| (n.to_string(), CexValue::from_u64(v, b));
        let cex = ExactCounterexample {
            prefix: vec![vec![
                cell("state_q", 1, 2),
                cell("start_a", 1, 1),
                cell("mununu_wit_0", 0, 1),
                cell("u_sva.seen", 0, 1),
            ]],
            cycle: Vec::new(),
            inputs: vec![vec![
                cell("clk", 0, 1),
                cell("flow", 0, 1),
                cell("start_cmd", 1, 1),
            ]],
            unreachable_target: Vec::new(),
        };
        let sources = vec!["pump_pair.sv".to_string()];
        let design = ReplayDesign {
            top: "pump_pair",
            clock: "clk",
            resets: &[],
            unread_resets: &[],
            free_start: &[],
            sources: &sources,
            include_dirs: &[],
            both_edges: false,
            ticks: &[],
        };
        let gtkw = gtkwave_save(&design, &cex);
        let signals: Vec<&str> = gtkw
            .lines()
            .filter(|l| l.starts_with("TOP.") || l.starts_with('-'))
            .collect();
        assert_eq!(
            signals,
            vec![
                "TOP.pump_pair.clk",
                "-inputs",
                "TOP.pump_pair.flow",
                "TOP.pump_pair.start_cmd",
                "-registers",
                "TOP.pump_pair.state_q[1:0]",
                "TOP.pump_pair.start_a",
                "TOP.pump_pair.u_sva.seen"
            ]
        );
        assert!(
            gtkw.contains("@24\nTOP.pump_pair.state_q[1:0]"),
            "a vector shows in decimal"
        );
        assert!(
            gtkw.contains("@28\nTOP.pump_pair.start_a"),
            "a bit shows in binary"
        );
        assert!(
            !gtkw.contains("mununu_wit_0"),
            "a monitor cell has no RTL signal"
        );
        assert!(gtkw.contains("[dumpfile] \"replay.vcd\""));
    }
}

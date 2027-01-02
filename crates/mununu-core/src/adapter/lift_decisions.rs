//! mununu#1189 — what an SV lift decided besides the model, as the notes a report owes its reader.
//!
//! The lift returns, with the model, the modules it cut because they have no body, whether it
//! re-ran its yosys script, and the clock domains; the request adds the nets it asked to cut and
//! the parameters it overrode; `sv verify-auto`'s lift, which `sv plan` and `sv mutate` share,
//! may add a behavioural stub for a known flop primitive. Each is a fact about the MODEL a
//! verb's result is read on.
//! `sv verify-auto` reports them in its `notes`; until this module every other verb kept the
//! model and dropped the rest (the clock domains excepted, since mununu#1181).
//!
//! The notes are not a copy of `sv verify-auto`'s. A cut module and a cut point both leave nets
//! free, an over-approximation of the design, and what an over-approximation means depends on
//! what the verb computes: it keeps a HOLDS of a response property, keeps neither verdict of
//! `AG EF`, and for a scan or a lint it changes what was looked at. [`LiftReader`] names the
//! reader and [`LiftReader::on_a_free_net`] is the one place that says what each may conclude.
//!
//! That holds while the clocks of the model are the design's. A lift with a clock note (merged
//! domains, a clock with no driver the model can follow) ticks every clock on every step, which
//! takes runs away from the model: with free nets on top it is neither an over- nor an
//! under-approximation, and [`LiftReader::on_a_free_net_under_a_clock_note`] says what is left.
//!
//! One builder, [`lift_decision_notes`], serves every verb that returns `lift_notes`;
//! [`cdc_lint_lift_lines`] is its peer for `sv cdc-lint`, whose notes are plain lines. The table
//! test `x1189_every_reader_reports_every_lift_decision` enumerates decision × reader.

use crate::adapter::btor2::dead_free_cells::{self, DeadFreeCells};
use crate::adapter::btor2::memory_range::{self, MemoryRangeGuards};
use crate::adapter::slang::verify_auto::{
    AutoVerifyReport, CLOCK_ROOT_NOTE_KINDS, NoteLevel, VerificationNote, clock_notes_of_report,
    lift_clock_notes,
};
use crate::adapter::yosys::{SvLiftResult, YosysOptions};

/// The note kind of a lift whose yosys script ran twice.
pub(crate) const LIFT_RETRY: &str = "lift-retry";
/// The note kind of the sources the lift read another text for (mununu#1214).
pub(crate) const LIFT_OVERRIDE: &str = "lift-override";
/// The note kind of a parameter set before elaboration.
pub(crate) const PARAMETER_OVERRIDE: &str = "parameter-override";
/// The note kind of a net the request cut to a free value.
pub(crate) const CONTROL_SLICE: &str = "control-slice";
/// The note kind of a known flop primitive the lift supplied a behavioural stub for.
pub(crate) const FLOP_STUB: &str = "flop-stub";
/// The note kind of a module with no body, cut to free outputs.
pub(crate) const BLACKBOX_CUT: &str = "blackbox-cut";

/// The note kind of the clock domains a lift merged onto the model's one clock (mununu#1181).
pub(crate) const CLOCK_DOMAINS_MERGED: &str = "clock-domains-merged";

/// The note kind that carries, for a program, what the `clock-domains-merged` caveat says in
/// prose: which verdict of the lockstep model is a statement about the design (mununu#1262).
/// Its one item is a value of [`MERGED_CLOCK_TRANSFERS`].
pub(crate) const MERGED_CLOCK_TRANSFER: &str = "merged-clock-transfer";

/// Every value the item of a [`MERGED_CLOCK_TRANSFER`] note takes, strongest claim first. A
/// HOLDS transfers under none of them.
pub(crate) const MERGED_CLOCK_TRANSFERS: [&str; 3] = [
    "violated-if-clocks-coincide",
    "violated-if-derived-clocks-pass",
    "neither",
];

/// The sentence a cut note says only when the lift has no clock note: with the design's own
/// clocks, a free net leaves the model an over-approximation. A constant, so a test asks whether
/// a note makes the claim without reading its prose.
pub(crate) const EVERY_RUN_AND_MORE: &str =
    "The model therefore has every run of the design and more.";

/// The note kind of the registers that start at any value (mununu#1283, mununu#1285).
pub(crate) const FREE_START_VALUES: &str = "free-start-values";

/// The note kind of the `x` constants of the design, read as free at every step (mununu#1216).
pub(crate) const X_READ_AS_FREE: &str = "x-read-as-free";

/// The most register names a start-value note lists; the rest are counted.
pub(crate) const FREE_START_NAMES_LISTED: usize = 32;

/// The kinds of the lift's decisions, in the order a report lists them.
#[cfg(test)]
pub(crate) const LIFT_DECISION_KINDS: [&str; 9] = [
    LIFT_RETRY,
    X_READ_AS_FREE,
    dead_free_cells::X_NOT_OBSERVABLE,
    memory_range::MEMORY_PAST_THE_END,
    LIFT_OVERRIDE,
    PARAMETER_OVERRIDE,
    CONTROL_SLICE,
    FLOP_STUB,
    BLACKBOX_CUT,
];

/// What reads the lifted model: the verb, by what it computes on it. A free net means something
/// different to each ([`Self::on_a_free_net`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiftReader {
    /// `sv verify-liveness`: `AG(request → AF grant)`, alone, as a conjunction, or under
    /// fairness. Universal over the runs of the model.
    ResponseLiveness,
    /// `sv verify-recoverability`: `AG EF target`, an alternating fixpoint.
    Recoverability,
    /// `sv check-fsm`: no illegal encoding of an FSM register is reachable.
    FsmEncoding,
    /// `sv check-fsm --liveness`: the encoding scan above (`registers`) beside the liveness
    /// inventory (`liveness`: encodings never reached, encodings never left, the return to the
    /// reset value). One report carries both, so its notes owe the rule of each.
    FsmLiveness,
    /// `sv lint`: structural checks on the lifted registers.
    Lint,
    /// `sv cegar`: a μ-calculus formula of the caller's on the predicate-cube abstraction.
    Cegar,
    /// `sv mutate --list`: the mutation targets of the lifted model.
    MutationTargets,
    /// `sv mutate`: two `sv verify-auto` runs on the lifted model, compared.
    Mutation,
    /// `sv plan`: the routing `sv verify-auto` would follow on the lifted model.
    Plan,
    /// The design loaded as a model (mununu#1215): `context …` and `synthesize` on a `.sv`
    /// path, `POST /api/v1/context/import`, `POST /api/v1/translate`, a SystemVerilog source of
    /// `verify project`. What is computed on it comes later and is the caller's.
    Model,
    /// `sv discover`: the registers of the lifted model, for a sidecar skeleton.
    StateCells,
}

impl LiftReader {
    /// Every reader, for the tests that enumerate them.
    #[cfg(test)]
    pub(crate) const ALL: [LiftReader; 11] = [
        LiftReader::ResponseLiveness,
        LiftReader::Recoverability,
        LiftReader::FsmEncoding,
        LiftReader::FsmLiveness,
        LiftReader::Lint,
        LiftReader::Cegar,
        LiftReader::MutationTargets,
        LiftReader::Mutation,
        LiftReader::Plan,
        LiftReader::Model,
        LiftReader::StateCells,
    ];

    /// mununu#1342 — whether the verb of this reader takes a reset declaration (`--reset`, API
    /// `resets`): the free-start note names it as the remedy only there.
    pub(crate) fn declares_resets(self) -> bool {
        matches!(
            self,
            LiftReader::FsmEncoding | LiftReader::FsmLiveness | LiftReader::Recoverability
        )
    }

    /// What this reader's result means when some registers start at any value
    /// ([`free_start_note`]). Unlike a free net, this is the design as written, so every result
    /// is one about the design; the sentence says how a start value can show in it. Exhaustive
    /// over the readers: a new one is a compile error here.
    pub(crate) fn on_a_free_start_value(self) -> &'static str {
        match self {
            LiftReader::ResponseLiveness | LiftReader::Cegar => {
                "A HOLDS is for every such value. A VIOLATED may be a run that starts from one \
                 of them."
            }
            LiftReader::Recoverability => {
                "A HOLDS says the target can be reached again from every state the design \
                 reaches from any of them. A VIOLATED may be a state reached only from one of \
                 them, or one of them itself."
            }
            LiftReader::FsmEncoding => {
                "An illegal encoding reported for one of these registers may be its own start \
                 value: nothing in the design keeps it from powering up there."
            }
            LiftReader::FsmLiveness => {
                "An illegal encoding reported for one of these registers may be its own start \
                 value: nothing in the design keeps it from powering up there. In the liveness \
                 inventory, an encoding is reached when some start value reaches it, and the \
                 return to the reset value is asked only of a register with a start value (a \
                 declared reset's or an initializer's): these registers have none, so it is \
                 `skipped` for them."
            }
            LiftReader::Lint
            | LiftReader::MutationTargets
            | LiftReader::Mutation
            | LiftReader::Plan => "A result computed on the model is for every such value.",
            LiftReader::Model => {
                "The model starts at every such value: a formula that speaks of every run is \
                 evaluated from each of them, and one that needs some run to exist may be met \
                 from one of them only."
            }
            LiftReader::StateCells => {
                "The cells listed are the registers of the design whatever value they start at."
            }
        }
    }

    /// What this reader's result means when the design leaves values open with `x` constants,
    /// which the model reads as free at every step ([`x_free_note`]).
    ///
    /// SOUNDNESS: the model has every run of every implementation of the source. A claim about
    /// every run is one about whatever is built. A claim that some run exists may need an `x`
    /// at a particular value, which the source allows and one implementation may not give.
    /// Exhaustive over the readers: a new one is a compile error here.
    pub(crate) fn on_an_x_value(self) -> &'static str {
        match self {
            LiftReader::ResponseLiveness => {
                "A HOLDS is for every value they take. A VIOLATED may be a run that needs one \
                 of them at a particular value: the source allows it, and what is built from \
                 it may not."
            }
            LiftReader::Recoverability => {
                "Neither verdict is for one implementation on its own: a HOLDS may get back to \
                 the target only through a value one of them takes, and a VIOLATED may be a \
                 state only such a value reaches."
            }
            LiftReader::FsmEncoding => {
                "A register reported as staying within its encodings does so for every value \
                 they take. A reachable illegal encoding may be reached only through one of \
                 them: the source allows it."
            }
            LiftReader::FsmLiveness => {
                "In `registers`, a register reported as staying within its encodings does so \
                 for every value they take, and a reachable illegal encoding may be reached \
                 only through one of them. In `liveness`, an encoding listed as never reached \
                 is never reached for any value, and every other entry may rest on one."
            }
            LiftReader::Lint => {
                "A finding on a signal that reads one of them describes the model with that \
                 value free."
            }
            LiftReader::Cegar => {
                "A verdict that speaks of every run is for every value they take. One that \
                 needs some run to exist may rest on a value one of them takes."
            }
            LiftReader::MutationTargets => {
                "They are not registers of the design, so none of them is a mutation target."
            }
            LiftReader::Mutation => {
                "The two verdicts compared for each property are `sv verify-auto`'s on this \
                 model, and that verb's note of the same kind says what such a value means for \
                 them."
            }
            LiftReader::Plan => {
                "`sv verify-auto` on the same request reports this note with what such a value \
                 means for each verdict."
            }
            LiftReader::Model => {
                "What is evaluated on this model reads each of them as an input: a result about \
                 every run of the model is for every value they take, and one that needs some \
                 run to exist (a formula with a `<…>` modality that holds, the trace of a \
                 violation) may need one of them at a particular value, which the source allows \
                 and what is built from it may not give."
            }
            LiftReader::StateCells => {
                "They are not registers of the design, so none of them is among the cells listed."
            }
        }
    }

    /// What this reader's result says about the DESIGN when the model has free nets the design
    /// drives (a cut module's outputs, a cut point) and the clocks of the model are the design's
    /// (the lift has no clock note; with one, [`Self::on_a_free_net_under_a_clock_note`]).
    ///
    /// SOUNDNESS: a free net takes any value on every step, so the model has every run of the
    /// design and more: an over-approximation. A claim about every run of the model (a HOLDS of
    /// a universal property, an encoding no run reaches) is a claim about every run of the
    /// design. A claim that some run exists may rest on a value the logic left out never
    /// produces. `AG EF` needs both, so neither of its verdicts transfers on its own. Exhaustive
    /// over the readers: a new one is a compile error here.
    pub(crate) fn on_a_free_net(self) -> &'static str {
        match self {
            LiftReader::ResponseLiveness => {
                "A response property speaks of every run, so a HOLDS here holds on the design. A \
                 VIOLATED may follow a run that only a free value allows: read its trace against \
                 the nets listed before taking it as a defect of the design."
            }
            LiftReader::Recoverability => {
                "`AG EF target` asks that from every reachable state some run gets back to the \
                 target, so neither verdict transfers to the design on its own: a HOLDS may get \
                 back through a value the logic left out never produces, and a VIOLATED may start \
                 from a state only such a value reaches."
            }
            LiftReader::FsmEncoding => {
                "The scan reads each register's legal encodings off the logic that is in the \
                 model and checks that no other value is reachable. A register it reports as \
                 staying within its encodings does so on the design too. A reachable illegal \
                 encoding may be reached only through a free value, and a register whose own \
                 logic was left out may be scanned against fewer encodings or not at all."
            }
            LiftReader::FsmLiveness => {
                "In `registers`, a register reported as staying within the encodings read off \
                 the logic that is in the model does so on the design too, and a reachable \
                 illegal encoding may be reached only through a free value. In `liveness`, an \
                 encoding listed as never reached is never reached on the design either, and \
                 every other entry may rest on a free value: an encoding the register cannot \
                 leave, the return to its reset value, and the absence of either. In both, a \
                 register whose own logic was left out may be scanned against fewer encodings \
                 or not at all."
            }
            LiftReader::Lint => {
                "The lint reads the registers of the lifted model. A finding on a signal that \
                 reads a free net describes the model with that net free, and a register that is \
                 not in the model is not checked."
            }
            LiftReader::Cegar => {
                "A verdict that speaks of every run transfers to the design: a HOLDS of a formula \
                 whose modalities are all universal (`[…]`, with negation only on the atoms), a \
                 VIOLATED of one whose modalities are all existential (`<…>`). The other two \
                 verdicts need some run to exist and may rest on a free value, and with both \
                 kinds of modality nested (`AG EF`) neither verdict transfers on its own."
            }
            LiftReader::MutationTargets => {
                "The targets listed are those of the lifted model: a register that is not in it \
                 is not among them."
            }
            LiftReader::Mutation => {
                "The two verdicts compared for each property are `sv verify-auto`'s on this \
                 model, and that verb's note of the same kind says what a free net means for \
                 them. A property counts as flipped when its two verdicts differ, and one the \
                 mutant run no longer has reads there as `skipped`."
            }
            LiftReader::Plan => {
                "The plan routes the properties on this model. `sv verify-auto` on the same \
                 request reports this note with what a free net means for each verdict."
            }
            LiftReader::Model => {
                "What is evaluated on this model reads those nets as inputs. A result about \
                 every run of the model (a formula whose modalities are all `[…]` and that \
                 holds, a state no run reaches) is one about every run of the design. A result \
                 that needs some run to exist (a formula with a `<…>` modality that holds, the \
                 trace of a violation, a state some run reaches) may rest on a value the logic \
                 left out never produces."
            }
            LiftReader::StateCells => {
                "The cells listed are the registers of the lifted model: a register inside a \
                 module that was left out is not among them, and a free net is not a register."
            }
        }
    }

    /// What this reader's result says about the DESIGN when the model has free nets AND the lift
    /// has a clock note: merged clock domains, or a clock with no driver the model can follow.
    ///
    /// SOUNDNESS: such a lift puts every clock on the model's one clock, which ticks on every
    /// step. Of the design's runs the model keeps those in which the clocks tick together, an
    /// UNDER-approximation of the interleavings (and for a divided clock or one with no driver
    /// not even that: the clock's own note says so). The free nets add runs the design lacks.
    /// The model is then neither an over- nor an under-approximation: a claim about every run of
    /// the model says nothing of the runs it lacks, and a claim that some run exists may rest on
    /// a free value. So the four readers whose rule in [`Self::on_a_free_net`] lets a result
    /// transfer lose it here. The other five make no transfer claim there and keep their text.
    /// Exhaustive over the readers: a new one is a compile error here.
    pub(crate) fn on_a_free_net_under_a_clock_note(self) -> &'static str {
        match self {
            LiftReader::ResponseLiveness => {
                "Neither verdict transfers to the design on its own: a HOLDS says nothing of the \
                 runs the model lacks, and a VIOLATED may follow a run that only a free value \
                 allows."
            }
            LiftReader::FsmEncoding => {
                "No answer of the scan transfers to the design on its own: a register reported \
                 as staying within its encodings may leave them on a run the model lacks, and a \
                 reachable illegal encoding may be reached only through a free value. A register \
                 whose own logic was left out may be scanned against fewer encodings or not at \
                 all."
            }
            LiftReader::FsmLiveness => {
                "Nothing in `registers` or in `liveness` transfers to the design on its own: a \
                 register reported as staying within its encodings may leave them, and an \
                 encoding listed as never reached may be reached, on a run the model lacks; a \
                 reachable illegal encoding and every other entry of `liveness` may rest on a \
                 free value. In both, a register whose own logic was left out may be scanned \
                 against fewer encodings or not at all."
            }
            LiftReader::Cegar => {
                "No verdict of any formula transfers to the design on its own: one that speaks \
                 of every run says nothing of the runs the model lacks, and one that needs some \
                 run to exist may rest on a free value."
            }
            LiftReader::Model => {
                "No result evaluated on this model transfers to the design on its own: one \
                 about every run of the model says nothing of the runs it lacks, and one that \
                 needs some run to exist may rest on a free value."
            }
            LiftReader::Recoverability
            | LiftReader::Lint
            | LiftReader::MutationTargets
            | LiftReader::Mutation
            | LiftReader::Plan
            | LiftReader::StateCells => self.on_a_free_net(),
        }
    }
}

/// What one lift decided, read off its result and the yosys options it ran with.
#[derive(Debug, Clone, Default)]
pub(crate) struct LiftDecisions<'a> {
    /// The clock notes of the same lift (`clock-domains-merged`, one note per clock with no
    /// driver the model can follow). They lead the report's list, and the cut notes read them.
    pub clock_notes: Vec<VerificationNote>,
    /// Modules instantiated with no body: their outputs are free.
    pub cut_modules: &'a [String],
    /// Nets the lift cut to a free value (`--cutpoint`, `lift.cutpoints`). Every one is a net
    /// of the design and was cut: the lift refuses a name that is none (mununu#1217).
    pub cut_points: &'a [String],
    /// mununu#1214 — the sources the lift read another text for (`--lift-override`,
    /// `lift.lift_overrides`), by name. Every one replaced a source: a name that matches none
    /// is a lift error.
    pub replaced_sources: &'a [String],
    /// Parameters the request set before elaboration, `(NAME | MODULE.NAME, VALUE)`.
    pub params: &'a [(String, String)],
    /// Why the yosys script ran a second time, when it did.
    pub retry: Option<&'a str>,
    /// Known flop primitives with no definition in the sources, lifted with a behavioural stub.
    /// Only `sv verify-auto`'s lift supplies one ([`Self::of_report`]).
    pub stubs: &'a [String],
    /// The `x` constants of the design, read as free at every step.
    pub x: Option<XConstants>,
    /// mununu#1315 — what the unobservable-cell pass did to the lift's free cells. Every lift
    /// runs it (`yosys::lift_model_passes`, mununu#1328), so every reader's [`Self::x`]
    /// counts the cells that stayed and this says why there are fewer than the design writes.
    pub dead_free_cells: Option<&'a DeadFreeCells>,
    /// mununu#1338 — what the memory range pass did to the lift's unpacked arrays.
    pub memory_range: Option<&'a MemoryRangeGuards>,
}

impl<'a> LiftDecisions<'a> {
    /// The decisions of a lift made here: `yopts` is what the lift ran with (after the lift
    /// overrides and any adjustment), so a cut or a parameter the verb added itself is reported.
    pub(crate) fn of_lift(lifted: &'a SvLiftResult, yopts: &'a YosysOptions) -> Self {
        LiftDecisions {
            clock_notes: lift_clock_notes(&lifted.clock_domains),
            cut_modules: &lifted.blackboxed_modules,
            cut_points: &yopts.cutpoint_signals,
            replaced_sources: &yopts.replaced_sources,
            params: &yopts.params,
            retry: lifted.backend_retry.as_deref(),
            // This lift supplies no stub: a primitive with no definition is a lift error here.
            stubs: &[],
            // The lift ran the pass before it returned: the count is of the cells that stayed,
            // the tally says what was removed (mununu#1328).
            x: x_constants(&lifted.btor2),
            dead_free_cells: lifted.dead_free_cells.as_ref(),
            memory_range: lifted.memory_range.as_ref(),
        }
    }

    /// The decisions of the lift behind a `sv verify-auto` report or its skeleton (`sv plan`,
    /// `sv mutate`): the diagnostics hold what the lift returned, `yopts` what was asked.
    pub(crate) fn of_report(report: &'a AutoVerifyReport, yopts: &'a YosysOptions) -> Self {
        LiftDecisions {
            clock_notes: clock_notes_of_report(report),
            cut_modules: &report.diagnostics.blackboxed_modules,
            cut_points: &yopts.cutpoint_signals,
            // The report's own: `sv verify-auto` applies the overrides inside its lift, so the
            // options a caller holds are the ones from before them.
            replaced_sources: &report.diagnostics.replaced_sources,
            params: &yopts.params,
            retry: report.diagnostics.lift_retry.as_deref(),
            stubs: &report.diagnostics.auto_provided_stubs,
            x: report.diagnostics.x_constants.clone(),
            dead_free_cells: report.diagnostics.dead_free_cells.as_ref(),
            memory_range: report.diagnostics.memory_range.as_ref(),
        }
    }
}

/// mununu#1216 — the `x` constants of a lifted design: how many the lift replaced, how wide
/// they are together, and the first named signals each one reaches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XConstants {
    /// How many constants (one per `x` the netlist held, whatever its width).
    pub count: usize,
    /// Their widths, summed.
    pub bits: u64,
    /// The named signals they drive, through unnamed logic only: where to look in the source.
    /// Sorted, each once, at most [`FREE_START_NAMES_LISTED`].
    pub reaches: Vec<String>,
}

/// Whether `name` is one the lift's script gives an `x` constant: the prefix and a number.
pub(crate) fn is_x_constant_name(name: &str) -> bool {
    name.strip_prefix(crate::adapter::yosys::X_STATE_PREFIX)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `name` is how a trace spells a value of an `x` constant: the cell's own name, or
/// that name with `$next`, which is how the predicate-cube engines name the input they read a
/// state with no `next` through (`btor2::parser::nextless_states_free`).
pub(crate) fn is_x_value_name(name: &str) -> bool {
    is_x_constant_name(name.strip_suffix("$next").unwrap_or(name))
}

/// The `x` constants in a lifted model, read off the names the lift's script gave them
/// (`yosys::X_STATE_PREFIX`). `None` when the model has none or does not parse.
pub(crate) fn x_constants(btor2: &str) -> Option<XConstants> {
    use crate::adapter::btor2::ast::{Nid, Node, Sort};
    let file = crate::adapter::btor2::parser::parse(btor2).ok()?;
    let is_x = |symbol: &Option<String>| symbol.as_deref().is_some_and(is_x_constant_name);
    let xs: Vec<(Nid, Nid)> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::State { sort, symbol } | Node::Input { sort, symbol } if is_x(symbol) => {
                Some((l.nid, *sort))
            }
            _ => None,
        })
        .collect();
    if xs.is_empty() {
        return None;
    }
    let bits = xs
        .iter()
        .map(|(_, sort)| match file.lookup(*sort).map(|l| &l.node) {
            Some(Node::Sort {
                sort: Sort::BitVec { width },
            }) => u64::from(*width),
            _ => 0,
        })
        .sum();
    // Who reads each node: an operator its arguments, a register its `next`, an output its net.
    let mut readers: std::collections::HashMap<Nid, Vec<Nid>> = std::collections::HashMap::new();
    for l in &file.lines {
        match &l.node {
            Node::Op { args, .. } => {
                for a in args {
                    readers.entry(a.nid()).or_default().push(l.nid);
                }
            }
            Node::Next { state, value, .. } => {
                readers.entry(value.nid()).or_default().push(*state);
            }
            Node::Output { signal, .. } => readers.entry(signal.nid()).or_default().push(l.nid),
            _ => {}
        }
    }
    // The name of a node that reads another and has one: a named operator (yosys writes a net's
    // name as `uext … 0 NAME` over its driver), a named register, a named output.
    let name_of = |nid: Nid| -> Option<&String> {
        match file.lookup(nid).map(|l| &l.node) {
            Some(
                Node::Op {
                    symbol: Some(name), ..
                }
                | Node::State {
                    symbol: Some(name), ..
                }
                | Node::Output {
                    symbol: Some(name), ..
                },
            ) if !is_x_constant_name(name) => Some(name),
            _ => None,
        }
    };
    let mut reaches = std::collections::BTreeSet::new();
    let mut seen: std::collections::HashSet<Nid> = xs.iter().map(|(nid, _)| *nid).collect();
    let mut stack: Vec<Nid> = xs.iter().map(|(nid, _)| *nid).collect();
    while let Some(nid) = stack.pop() {
        let read_by = readers.get(&nid).map(Vec::as_slice).unwrap_or_default();
        // The net's own names first (an alias, an output); a register it feeds is one step on,
        // and is named only when the net itself has no name.
        let (registers, nets): (Vec<Nid>, Vec<Nid>) = read_by
            .iter()
            .copied()
            .filter(|r| name_of(*r).is_some())
            .partition(|r| matches!(file.lookup(*r).map(|l| &l.node), Some(Node::State { .. })));
        let named = if nets.is_empty() { registers } else { nets };
        if !named.is_empty() {
            // The net has a name here: that is where to look, and the walk stops.
            reaches.extend(named.into_iter().filter_map(name_of).cloned());
            continue;
        }
        for reader in read_by {
            if seen.insert(*reader) {
                stack.push(*reader);
            }
        }
    }
    Some(XConstants {
        count: xs.len(),
        bits,
        reaches: reaches.into_iter().take(FREE_START_NAMES_LISTED).collect(),
    })
}

/// The `x-read-as-free` note (ScopeCaveat): the design leaves values open with `x` constants,
/// and the model reads each as any value, a fresh one at every step. `conclusion` is what the
/// reader may conclude ([`LiftReader::on_an_x_value`]; `sv verify-auto` words its own, with a
/// note per row).
///
/// SOUNDNESS: every run of every implementation of the source is in the model (see
/// `yosys::READ_X_AS_FREE`), so the note is a scope caveat, not a soundness one: no verdict is
/// wrong for the design as written.
pub(crate) fn x_free_note(x: &XConstants, conclusion: &str) -> VerificationNote {
    let reaches = if x.reaches.is_empty() {
        "No named signal reads them through unnamed logic alone.".to_string()
    } else {
        format!(
            "The first named signals they reach: {}.",
            x.reaches.join(", ")
        )
    };
    VerificationNote {
        kind: X_READ_AS_FREE.to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "{} `x` constant(s) of the design ({} bit(s)) are read as any value, a fresh one at \
             every step.",
            x.count, x.bits
        ),
        detail: format!(
            "The design assigns `x` there (an `'x` in an assignment, a `default:` branch or a \
             reset value), reads an array or a part-select with an index that can run past its \
             end, or leaves a net undriven, which leaves the value open: a tool that builds the \
             design may pick any, and a different one at each use. {reaches} {conclusion} To \
             close a value, assign it in the RTL; to say the environment keeps a signal at one, \
             add an `assume` on that signal."
        ),
        items: x.reaches.clone(),
        property: None,
    }
}

/// mununu#1285 — the registers a verb's model starts at any value, for a verb other than
/// `sv verify-auto` (which words its own, with a note per violated row).
///
/// `storage` are the registers and the memories with no start value in the model the verb
/// decided on, after the post-reset state was written into it: the design neither initialises them nor gives them a
/// value under the reset(s) in `resets` (`NAME=VALUE`, the inactive level each was held at;
/// empty when no reset was held). `None` when every register has a start value.
///
/// SOUNDNESS: with no reset held a free start value is not an approximation: the design as
/// written can start at any of them, so both verdicts are definite. Under a declared reset it
/// may be one (mununu#1448): the reset phase leaves a register at any value when it cannot
/// show one, which covers every post-reset state and may add some, so a HOLDS is for the
/// design after reset and a counterexample may start from a value the design never has there.
/// The note says which registers a result may depend on, and what each reader's result means
/// over them. Pinned by `x1448_the_free_start_note_says_what_a_declared_reset_left_open`.
pub(crate) fn free_start_note(
    reader: LiftReader,
    storage: &crate::adapter::btor2::reset_init::FreeStart,
    resets: &[String],
) -> Option<VerificationNote> {
    if storage.is_empty() {
        return None;
    }
    let free = storage.names();
    let shown = free
        .iter()
        .take(FREE_START_NAMES_LISTED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let listed = match free.len().saturating_sub(FREE_START_NAMES_LISTED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    };
    let reset = if resets.is_empty() {
        "no reset was declared, so none was held inactive".to_string()
    } else {
        format!(
            "the declared reset (held inactive during the run: {}), applied until the design \
             settles, does not leave them at one value",
            resets.join(", ")
        )
    };
    let remedy = if resets.is_empty() {
        "To start them from the design's reset, declare it: `--reset SIGNAL=low|high` (API \
         `resets`), the level at which the reset is active; nothing is inferred. A register no \
         reset reaches keeps any start value: reset it in the RTL or give it a declaration \
         initializer (`logic q = 1'b0;`)."
            .to_string()
    } else {
        format!(
            "The reset was applied with every {}input free, until the registers stopped \
             changing. A register is left at any value when no reset reaches it and it has no \
             declaration initializer, when an input may write it during reset (a reset branch \
             under an enable, a load from an input), or when it keeps changing during reset; \
             a counterexample may then start from a value the design never has after reset. \
             Reset the register in the RTL{}.",
            // The one reader here whose verbs take a pin.
            if reader == LiftReader::Recoverability {
                "pinned input tied and every other "
            } else {
                ""
            },
            if reader == LiftReader::Recoverability {
                ", or pin the input that gates its reset (`--pin`, API `pins`)"
            } else {
                ""
            }
        )
    };
    Some(VerificationNote {
        kind: FREE_START_VALUES.to_string(),
        level: NoteLevel::ScopeCaveat,
        // mununu#1466 — a memory is counted and named as one, not as a register.
        summary: format!(
            "{} start at any value: the design does not initialise them and {reset}",
            storage.counted()
        ),
        detail: format!(
            "Every value of these {} is a start state of the model: {listed}. {} {}",
            storage.noun(),
            reader.on_a_free_start_value(),
            if reader.declares_resets() {
                remedy.as_str()
            } else {
                "To fix a register's start value, give it a declaration initializer (`logic q = \
                 1'b0;`): this verb takes no reset declaration, so a reset of the design is an \
                 input like any other here and sets no start value."
            }
        ),
        items: free.iter().take(FREE_START_NAMES_LISTED).cloned().collect(),
        property: None,
    })
}

/// The `lift-retry` note (Info): the lift ran its yosys script a second time. Two reasons, and
/// one wording for every verb, `sv verify-auto` included:
///
/// - the BTOR backend reported a topological loop, and the script ran again with `opt_clean`
///   (2026-10-22, OpenTitan csrng through yosys-slang's `$buf` cells). The model is the same
///   design (the retry keeps every named net first, mununu#1229), and a reader comparing two
///   runs wants to know the script moved;
/// - the plugin dropped a register that only its asynchronous reset writes, and the lift ran
///   again with the hold written out (mununu#1553, `yosys::reset_only`).
pub(crate) fn lift_retry_note(reason: &str) -> VerificationNote {
    const LOOP: &str = "The yosys BTOR backend walks the netlist cell by cell and can report a \
         topological loop where `check` finds none (wide `$buf` cells from yosys-slang chained \
         bit-wise through other cells). The retry marks every net that has a name in the design \
         as kept and runs `opt_clean`, which folds the buffers into connections and drops only \
         cells that reach no named net and no output port. The backend writes none of those, so \
         the model has the same registers and is of the same design. The retry runs only on \
         that error.";
    const HOLD: &str = "In this elaboration the synchronous branch never writes these \
         registers, and this yosys-slang plugin then gives them no storage and loses their \
         reset value (fixed in yosys-slang 2026-10-29). The lift read the \
         design again with the synchronous branch assigning each of them to itself first, which \
         is what the branch does to a register it does not assign. The model is of the design \
         as written: each keeps its reset value after reset. A newer plugin needs no second \
         lift.";
    let hold = crate::adapter::yosys::reset_only::HOLD_WRITTEN;
    let detail = match (reason.contains(hold), reason.contains("topological loop")) {
        (true, true) => format!("{HOLD} {LOOP}"),
        (true, false) => HOLD.to_string(),
        _ => LOOP.to_string(),
    };
    VerificationNote {
        kind: LIFT_RETRY.into(),
        level: NoteLevel::Info,
        summary: format!("lift: retried — {reason}."),
        detail,
        items: Vec::new(),
        property: None,
    }
}

/// The `parameter-override` note (ScopeCaveat): the design was elaborated with these module
/// parameters, so everything the report says is about the design they size. One wording for
/// every verb, `sv verify-auto` included.
pub(crate) fn parameter_override_note(params: &[(String, String)]) -> VerificationNote {
    VerificationNote {
        kind: PARAMETER_OVERRIDE.into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "{} module parameter(s) overridden before the lift (yosys chparam / slang -G) — \
             every result here is for THESE parameter values.",
            params.len()
        ),
        detail: "A module parameter was set before elaboration (e.g. to shrink a timing interval \
                 so its counters fit the exact engine), so the design lifted here is the one \
                 sized by these parameters. A different parameter value would size a different \
                 design; re-run to cover other values."
            .into(),
        items: params.iter().map(|(lhs, v)| format!("{lhs}={v}")).collect(),
        property: None,
    }
}

/// mununu#1214 — the `lift-override` note (ScopeCaveat): the lift read another text for these
/// sources, so the model is of the design with those texts in place. One wording for every
/// verb, `sv verify-auto` included. Nothing holds a replacement to the use it is meant for (a
/// synthesis shim for an assertion-macro file), so the note makes no claim that the design is
/// the same.
pub(crate) fn lift_override_note(replaced: &[String]) -> VerificationNote {
    VerificationNote {
        kind: LIFT_OVERRIDE.into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "{} source(s) replaced for the lift — every result here is for the design with \
             the replacement texts in place.",
            replaced.len()
        ),
        detail: "The request gave another text for each listed source, and the lift read that \
                 text and not the source's own, so the model is of the design as the \
                 replacements describe it. Properties written in the sources (embedded \
                 assertions) are still read from the sources' own text. A replacement that \
                 changes only what the lift cannot read (an assertion-macro file) leaves the \
                 design the same; one that changes RTL does not, and this report cannot tell \
                 the two apart."
            .into(),
        items: replaced.to_vec(),
        property: None,
    }
}

/// The `flop-stub` note (Info): a flop primitive the sources do not define was lifted with a
/// behavioural model of the same primitive, so the register it holds is in the model. One wording
/// for every verb, `sv verify-auto` included.
pub(crate) fn flop_stub_note(stubs: &[String]) -> VerificationNote {
    VerificationNote {
        kind: FLOP_STUB.into(),
        level: NoteLevel::Info,
        summary: format!("{} flop primitive(s) behaviorally stubbed.", stubs.len()),
        detail: "A cut flop primitive (no body in the source set) was auto-replaced with an \
                 EXACT behavioral model of its datapath, so the register it drives survives \
                 the lift (no soundness loss — the stub is functionally identical)."
            .into(),
        items: stubs.to_vec(),
        property: None,
    }
}

/// Whether `kind` is one of the clock notes of a lift: the merged-domains caveat, or a clock with
/// no driver the model can follow.
pub(crate) fn is_clock_note(kind: &str) -> bool {
    kind == CLOCK_DOMAINS_MERGED || CLOCK_ROOT_NOTE_KINDS.contains(&kind)
}

/// The clock notes among `notes`, as a cut note names them: a clock with no driver by its net
/// and its kind, the merged-domains caveat by its kind. Each once, in the order given. Empty when
/// the lift has no clock note. The one place the two cut-note builders (this module's and
/// `sv verify-auto`'s) get the names from.
pub(crate) fn clock_note_names(notes: &[VerificationNote]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for note in notes.iter().filter(|n| is_clock_note(&n.kind)) {
        let net = note
            .items
            .first()
            .filter(|net| note.kind != CLOCK_DOMAINS_MERGED && !net.is_empty());
        let name = match net {
            Some(net) => format!("`{net}` (note `{}`)", note.kind),
            // The merged caveat lists every domain, and a root note with no net has no name to
            // give: the kind is what the reader looks up.
            None => format!("note `{}`", note.kind),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// What a cut note says after "the net is free": what the model is with respect to the design,
/// what `reader` may conclude, and what undoing the cut (`undo`) gives.
///
/// SOUNDNESS: free nets alone leave an over-approximation ([`LiftReader::on_a_free_net`]). With a
/// clock note the model also lacks runs of the design, so the over-approximation claim is not
/// made and the reader's rule is the one of
/// [`LiftReader::on_a_free_net_under_a_clock_note`]. Any clock note withdraws the claim, a kind
/// added later included: the test is "the lift has a clock note", not a list of kinds that limit.
fn cut_conclusion(reader: LiftReader, clock_notes: &[VerificationNote], undo: &str) -> String {
    let clocks = clock_note_names(clock_notes);
    if clocks.is_empty() {
        return format!(
            "{EVERY_RUN_AND_MORE} {} {undo} for a result on the design itself.",
            reader.on_a_free_net()
        );
    }
    format!(
        "On its own that would leave the model with every run of the design and more. But the \
         clocks of this model are not the design's ({}): it ticks every clock on every step, so \
         it lacks the runs of the design in which they do not tick together. The model has runs \
         the design lacks and lacks runs the design has. {} {undo} to take this note out of the \
         report; the clock notes say what the clocks alone allow.",
        clocks.join(", "),
        reader.on_a_free_net_under_a_clock_note()
    )
}

/// Every note the report of `reader` owes about the lift: the clock notes first, then one note
/// per decision the lift made, in `sv verify-auto`'s order. Empty when the lift made none.
pub(crate) fn lift_decision_notes(
    reader: LiftReader,
    decisions: LiftDecisions<'_>,
) -> Vec<VerificationNote> {
    let cut_points = cut_conclusion(
        reader,
        &decisions.clock_notes,
        "Lift without the cut points",
    );
    let cut_modules = cut_conclusion(
        reader,
        &decisions.clock_notes,
        "Give the lift the modules' sources",
    );
    let clocked = decisions.clock_notes.iter().any(|n| is_clock_note(&n.kind));
    let mut notes = decisions.clock_notes;
    notes.extend(decisions.retry.map(lift_retry_note));
    notes.extend(
        decisions
            .x
            .as_ref()
            .map(|x| x_free_note(x, reader.on_an_x_value())),
    );
    // mununu#1315 — why the count above is smaller than the `x`s the design writes, and what
    // to set when a cell stayed undecided. The pass's fact, so one wording for every reader.
    notes.extend(decisions.dead_free_cells.and_then(dead_free_cells::note));
    // mununu#1338 — the unpacked arrays whose accesses past the end are a free read or a
    // dropped write in the model. The pass's fact, so one wording for every reader.
    notes.extend(decisions.memory_range.and_then(memory_range::note));
    if !decisions.replaced_sources.is_empty() {
        notes.push(lift_override_note(decisions.replaced_sources));
    }
    if !decisions.params.is_empty() {
        notes.push(parameter_override_note(decisions.params));
    }
    if !decisions.cut_points.is_empty() {
        notes.push(VerificationNote {
            kind: CONTROL_SLICE.into(),
            // mununu#1219 — a soundness caveat on every reader, like `blackbox-cut`: what a
            // result under a cut says of the design is in the detail, and for some readers it
            // is nothing.
            level: NoteLevel::SoundnessCaveat,
            summary: if clocked {
                format!(
                    "{} net(s) cut to a free value in the model, and the clocks of the model \
                     are not the design's (the clock notes): not an over-approximation of the \
                     design.",
                    decisions.cut_points.len()
                )
            } else {
                format!(
                    "{} net(s) cut to a free value in the model, an over-approximation of the \
                     design.",
                    decisions.cut_points.len()
                )
            },
            detail: format!(
                "The lift cut the listed nets, as the request asked. Each takes any value on \
                 every step of the model, and the logic that drove it is left out. {cut_points}"
            ),
            items: decisions.cut_points.to_vec(),
            property: None,
        });
    }
    if !decisions.stubs.is_empty() {
        notes.push(flop_stub_note(decisions.stubs));
    }
    if !decisions.cut_modules.is_empty() {
        notes.push(VerificationNote {
            kind: BLACKBOX_CUT.into(),
            level: NoteLevel::SoundnessCaveat,
            summary: format!(
                "{} module(s) cut (no body) — their outputs are free values and the state \
                 inside them is not modelled.",
                decisions.cut_modules.len()
            ),
            detail: format!(
                "The sources hold no body for the listed modules, so the lift left every output \
                 of their instances free: it takes any value on every step of the model, and a \
                 register inside such a module is not in the model. {cut_modules}"
            ),
            items: decisions.cut_modules.to_vec(),
            property: None,
        });
    }
    notes
}

/// mununu#1215 — a lift note as one line of text, for the outputs that carry lines and not
/// notes: the warnings of a model load (`AdapterOutput::warnings`, which the CLI prints, `POST
/// /api/v1/translate` returns and `verify project` puts beside the source) and the summary
/// `sv discover` writes beside its skeleton. Kind, summary, detail, then the operands.
pub(crate) fn note_line(note: &VerificationNote) -> String {
    let items = if note.items.is_empty() {
        String::new()
    } else {
        format!(" [{}]", note.items.join(", "))
    };
    format!("{}: {} {}{items}", note.kind, note.summary, note.detail)
}

/// The lines `sv cdc-lint` adds to its `notes` for the same decisions. The lint reads the
/// flattened netlist, where a free net has no storage cell behind it: the walk from a storage
/// cell's data input ends there, so a crossing that runs through one is not seen. Its clock notes
/// are its own (`cdc_lint::clock_root_notes`), so `clock_notes` is not read here, and its lift
/// supplies no flop stub.
pub(crate) fn cdc_lint_lift_lines(decisions: &LiftDecisions<'_>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(reason) = decisions.retry {
        lines.push(format!(
            "lift: retried — {reason}. The netlist the lint walks is written before the retried \
             step, by the same commands in both runs; the retry changes only the model of the \
             gray-step check"
        ));
    }
    if let Some(x) = &decisions.x {
        let reaches = if x.reaches.is_empty() {
            String::new()
        } else {
            format!(
                " (the first named signals they reach: {})",
                x.reaches.join(", ")
            )
        };
        lines.push(format!(
            "{} `x` constant(s) of the design ({} bit(s)) are read as any value at every \
             step{reaches}: the walk of the netlist reads no value, and a gray-step violation \
             may need one of them at a particular value",
            x.count, x.bits
        ));
    }
    if let Some(line) = decisions.dead_free_cells.and_then(dead_free_cells::note) {
        // mununu#1315 — the lint reads the netlist, which the pass does not touch; the line
        // says why the count above is smaller than the `x`s the design writes.
        lines.push(format!(
            "{} The netlist the lint walks is unchanged: the pass rewrites the model of the \
             gray-step check alone.",
            line.summary
        ));
    }
    if let Some(line) = decisions.memory_range.and_then(memory_range::note) {
        // mununu#1338 — the same: the lint reads the netlist, the pass rewrites the model.
        lines.push(format!(
            "{} The netlist the lint walks is unchanged: the pass rewrites the model of the \
             gray-step check alone.",
            line.summary
        ));
    }
    if !decisions.replaced_sources.is_empty() {
        lines.push(format!(
            "sources replaced for the lift ({}): the netlist the lint walks, and the crossings \
             listed, are those of the design with the replacement texts in place",
            decisions.replaced_sources.join(", ")
        ));
    }
    if !decisions.params.is_empty() {
        let params: Vec<String> = decisions
            .params
            .iter()
            .map(|(lhs, v)| format!("{lhs}={v}"))
            .collect();
        lines.push(format!(
            "parameters overridden before the lift ({}): the crossings listed are those of the \
             design these values size",
            params.join(", ")
        ));
    }
    if !decisions.cut_points.is_empty() {
        lines.push(format!(
            "nets cut to a free value ({}): a cut net is unclocked, so crossings through it \
             are not seen",
            decisions.cut_points.join(", ")
        ));
    }
    if !decisions.cut_modules.is_empty() {
        lines.push(format!(
            "black-boxed modules ({}): their outputs are unclocked, so crossings inside or through \
             them are not seen",
            decisions.cut_modules.join(", ")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(of: &[&str]) -> Vec<String> {
        of.iter().map(|s| (*s).to_string()).collect()
    }

    /// One lift decision, as the only one its lift made.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Decision {
        Retry,
        XConstant,
        UnobservableCell,
        MemoryPastTheEnd,
        SourceReplaced,
        Parameter,
        CutPoint,
        FlopStub,
        CutModule,
    }

    const DECISIONS: [Decision; 9] = [
        Decision::Retry,
        Decision::XConstant,
        Decision::UnobservableCell,
        Decision::MemoryPastTheEnd,
        Decision::SourceReplaced,
        Decision::Parameter,
        Decision::CutPoint,
        Decision::FlopStub,
        Decision::CutModule,
    ];

    impl Decision {
        fn kind(self) -> &'static str {
            match self {
                Decision::Retry => LIFT_RETRY,
                Decision::XConstant => X_READ_AS_FREE,
                Decision::UnobservableCell => dead_free_cells::X_NOT_OBSERVABLE,
                Decision::MemoryPastTheEnd => memory_range::MEMORY_PAST_THE_END,
                Decision::SourceReplaced => LIFT_OVERRIDE,
                Decision::Parameter => PARAMETER_OVERRIDE,
                Decision::CutPoint => CONTROL_SLICE,
                Decision::FlopStub => FLOP_STUB,
                Decision::CutModule => BLACKBOX_CUT,
            }
        }

        /// A module nobody asked to cut is a soundness caveat; what the request asked for
        /// narrows the scope; the retry and the stub change nothing the design reads.
        fn level(self) -> NoteLevel {
            match self {
                Decision::Retry
                | Decision::FlopStub
                | Decision::UnobservableCell
                | Decision::MemoryPastTheEnd => NoteLevel::Info,
                // The source leaves the value open: every verdict is one about the source.
                // mununu#1214 — so is a replaced source: the model is of the design it gives.
                Decision::Parameter | Decision::XConstant | Decision::SourceReplaced => {
                    NoteLevel::ScopeCaveat
                }
                // mununu#1219 — both cuts leave nets free: one level for both.
                Decision::CutPoint | Decision::CutModule => NoteLevel::SoundnessCaveat,
            }
        }

        /// The operands the note lists (the retry has none: its reason is the summary).
        fn items(self) -> Vec<String> {
            match self {
                Decision::MemoryPastTheEnd => names(&["mem"]),
                Decision::Retry | Decision::UnobservableCell => Vec::new(),
                Decision::XConstant => names(&["u_fsm.state_d"]),
                Decision::SourceReplaced => names(&["prim_assert.sv"]),
                Decision::Parameter => names(&["top.DEPTH=4"]),
                Decision::CutPoint => names(&["u_dp.sum"]),
                Decision::FlopStub => names(&["prim_flop"]),
                Decision::CutModule => names(&["vendor_pll"]),
            }
        }

        /// Whether `sv cdc-lint`'s lift can make this decision: it supplies no flop stub.
        fn in_the_lint_lift(self) -> bool {
            self != Decision::FlopStub
        }
    }

    struct Fixture {
        modules: Vec<String>,
        points: Vec<String>,
        replaced: Vec<String>,
        params: Vec<(String, String)>,
        retry: Option<String>,
        stubs: Vec<String>,
        x: Option<XConstants>,
        dead: Option<DeadFreeCells>,
        memory: Option<MemoryRangeGuards>,
    }

    impl Fixture {
        fn none() -> Self {
            Fixture {
                modules: Vec::new(),
                points: Vec::new(),
                replaced: Vec::new(),
                params: Vec::new(),
                retry: None,
                stubs: Vec::new(),
                x: None,
                dead: None,
                memory: None,
            }
        }

        fn only(decision: Decision) -> Self {
            let mut f = Fixture::none();
            match decision {
                Decision::Retry => f.retry = Some("the backend reported a loop".into()),
                Decision::XConstant => {
                    f.x = Some(XConstants {
                        count: 2,
                        bits: 5,
                        reaches: names(&["u_fsm.state_d"]),
                    })
                }
                Decision::UnobservableCell => {
                    f.dead = Some(DeadFreeCells {
                        checked: 3,
                        removed: 2,
                        removed_bits: 9,
                        kept: 1,
                        ..Default::default()
                    })
                }
                Decision::MemoryPastTheEnd => {
                    f.memory = Some(MemoryRangeGuards {
                        memories: 1,
                        guarded: 1,
                        guarded_names: vec!["mem".into()],
                        reads: 2,
                        writes: 1,
                        free_bits: 16,
                        ..Default::default()
                    })
                }
                Decision::SourceReplaced => f.replaced = names(&["prim_assert.sv"]),
                Decision::Parameter => f.params = vec![("top.DEPTH".into(), "4".into())],
                Decision::CutPoint => f.points = names(&["u_dp.sum"]),
                Decision::FlopStub => f.stubs = names(&["prim_flop"]),
                Decision::CutModule => f.modules = names(&["vendor_pll"]),
            }
            f
        }

        fn all() -> Self {
            let mut f = Fixture::none();
            for d in DECISIONS {
                let one = Fixture::only(d);
                f.modules.extend(one.modules);
                f.points.extend(one.points);
                f.replaced.extend(one.replaced);
                f.params.extend(one.params);
                f.stubs.extend(one.stubs);
                f.retry = f.retry.or(one.retry);
                f.x = f.x.or(one.x);
                f.dead = f.dead.or(one.dead);
                f.memory = f.memory.or(one.memory);
            }
            f
        }

        fn decisions(&self, clock_notes: Vec<VerificationNote>) -> LiftDecisions<'_> {
            LiftDecisions {
                clock_notes,
                cut_modules: &self.modules,
                cut_points: &self.points,
                replaced_sources: &self.replaced,
                params: &self.params,
                retry: self.retry.as_deref(),
                stubs: &self.stubs,
                x: self.x.clone(),
                dead_free_cells: self.dead.as_ref(),
                memory_range: self.memory.as_ref(),
            }
        }
    }

    /// The class's enumerating test (mununu#1189): every reader × every lift decision. A lift
    /// that made one decision yields exactly one note, of that decision's kind and level, with
    /// its operands in `items`; a lift that made none yields none. The rows of `sv verify-auto`
    /// (`x1189_verify_auto_reports_the_lift_decisions_under_the_shared_kinds`) and of
    /// `sv cdc-lint` (below) complete the verb dimension.
    #[test]
    fn x1189_every_reader_reports_every_lift_decision() {
        for reader in LiftReader::ALL {
            assert!(
                lift_decision_notes(reader, Fixture::none().decisions(Vec::new())).is_empty(),
                "{reader:?}: a lift that decided nothing has nothing to say"
            );
            for decision in DECISIONS {
                let fixture = Fixture::only(decision);
                let notes = lift_decision_notes(reader, fixture.decisions(Vec::new()));
                assert_eq!(notes.len(), 1, "{reader:?} × {decision:?}: {notes:#?}");
                let note = &notes[0];
                assert_eq!(note.kind, decision.kind(), "{reader:?} × {decision:?}");
                assert_eq!(note.level, decision.level(), "{reader:?} × {decision:?}");
                assert_eq!(note.items, decision.items(), "{reader:?} × {decision:?}");
                assert_eq!(
                    note.property, None,
                    "a note about the lift is about no property"
                );
                assert!(
                    !note.summary.is_empty() && !note.detail.is_empty(),
                    "{reader:?} × {decision:?}: {note:#?}"
                );
            }
            let every = Fixture::all();
            let kinds: Vec<String> = lift_decision_notes(reader, every.decisions(Vec::new()))
                .into_iter()
                .map(|n| n.kind)
                .collect();
            assert_eq!(
                kinds, LIFT_DECISION_KINDS,
                "{reader:?}: one note per decision"
            );
        }
    }

    /// The cut notes say what the reader may conclude, and that differs by reader: the two
    /// property verbs (a HOLDS of a response property transfers, no verdict of `AG EF` does)
    /// must not share a detail, and no two readers do. The parameter, retry and stub notes are
    /// about the lift alone and are the same for all.
    #[test]
    fn x1189_a_free_net_is_worded_for_what_the_reader_computes() {
        for decision in [Decision::CutPoint, Decision::CutModule] {
            let fixture = Fixture::only(decision);
            let details: std::collections::BTreeSet<String> = LiftReader::ALL
                .into_iter()
                .map(|reader| {
                    let mut notes = lift_decision_notes(reader, fixture.decisions(Vec::new()));
                    let note = notes.pop().expect("one note");
                    assert!(
                        note.detail.contains(reader.on_a_free_net()),
                        "{reader:?} × {decision:?}: the note carries the reader's own rule"
                    );
                    note.detail
                })
                .collect();
            assert_eq!(
                details.len(),
                LiftReader::ALL.len(),
                "{decision:?}: every reader has its own wording"
            );
        }
        for decision in [
            Decision::SourceReplaced,
            Decision::Parameter,
            Decision::Retry,
            Decision::FlopStub,
            Decision::UnobservableCell,
        ] {
            let fixture = Fixture::only(decision);
            let distinct: std::collections::BTreeSet<String> = LiftReader::ALL
                .into_iter()
                .flat_map(|reader| lift_decision_notes(reader, fixture.decisions(Vec::new())))
                .map(|n| format!("{}\n{}", n.summary, n.detail))
                .collect();
            assert_eq!(
                distinct.len(),
                1,
                "{decision:?}: one wording for every reader"
            );
        }
    }

    /// mununu#1216 — the `x` constants of a model are read off the names the lift gave them:
    /// how many, how wide, and the first named signals each reaches (through unnamed logic, and
    /// through a register's `next`). A cut point, also a state nothing drives, is not one, and
    /// neither is a net of the design whose name only starts like theirs.
    #[test]
    fn x1216_the_x_constants_of_a_model_are_counted_and_located() {
        // `o` reads a 4-bit `x` in a `default:` branch; `q` takes a 4-bit `x` under reset.
        let model = "1 sort bitvec 2\n2 input 1 sel\n3 sort bitvec 1\n4 input 3 rst_n\n\
                     6 sort bitvec 4\n7 state 6 mununu_x_2\n8 state 6\n9 ite 6 4 8 7\n\
                     10 output 9 r\n11 state 6 mununu_x_1\n12 const 6 0010\n13 const 1 01\n\
                     14 eq 3 2 13\n15 ite 6 14 12 11\n20 output 15 o\n21 uext 6 9 0 q\n\
                     22 state 6 mununu_x_0\n23 const 6 0001\n24 add 6 9 23\n\
                     25 ite 6 4 24 22\n26 next 6 8 25\n27 state 6 cut\n\
                     28 state 3 mununu_x_ray\n";
        let x = x_constants(model).expect("three `x` constants");
        assert_eq!((x.count, x.bits), (3, 12));
        assert_eq!(x.reaches, names(&["o", "q", "r"]));
        // The walk stops where the net first has a name: `d` is named, so the register it
        // feeds (`reg`) and what reads the register (`far`) are not listed.
        let stops = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 input 1 a\n4 and 1 2 3\n\
                     5 uext 1 4 0 d\n6 state 1 reg\n7 next 1 6 4\n8 output 6 far\n";
        assert_eq!(x_constants(stops).expect("one").reaches, names(&["d"]));
        let none = "1 sort bitvec 1\n2 state 1 cut\n3 state 1 mununu_x_ray\n";
        assert_eq!(x_constants(none), None);
        assert_eq!(x_constants("not btor2"), None);
    }

    /// mununu#1216 — every reader says what an `x` value means for what it computes, in its
    /// own words, and the note names the remedy on the design and on the environment.
    #[test]
    fn x1216_an_x_value_is_worded_for_what_the_reader_computes() {
        let fixture = Fixture::only(Decision::XConstant);
        let details: std::collections::BTreeSet<String> = LiftReader::ALL
            .into_iter()
            .map(|reader| {
                let mut notes = lift_decision_notes(reader, fixture.decisions(Vec::new()));
                let note = notes.pop().expect("one note");
                assert!(
                    note.summary.starts_with("2 `x` constant(s)"),
                    "{}",
                    note.summary
                );
                assert!(note.detail.contains(reader.on_an_x_value()), "{reader:?}");
                assert!(note.detail.contains("u_fsm.state_d"), "{reader:?}");
                assert!(note.detail.contains("assign it in the RTL"), "{reader:?}");
                assert!(note.detail.contains("`assume`"), "{reader:?}");
                note.detail
            })
            .collect();
        assert_eq!(details.len(), LiftReader::ALL.len());
        let lines = cdc_lint_lift_lines(&fixture.decisions(Vec::new()));
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("2 `x` constant(s)") && lines[0].contains("u_fsm.state_d"));
    }

    /// The readers whose rule lets a result transfer from a model with free nets. Under a clock
    /// note each of them has another rule, and the other five keep theirs.
    const TRANSFERRING: [LiftReader; 5] = [
        LiftReader::ResponseLiveness,
        LiftReader::FsmEncoding,
        LiftReader::FsmLiveness,
        LiftReader::Cegar,
        LiftReader::Model,
    ];

    /// The clock notes of the lift lead the list unchanged, and under any of them a cut note
    /// withdraws the over-approximation claim (mununu#1189 review): merged domains take runs
    /// away from the model, and so does a clock the model cannot follow (mununu#1180). The rows
    /// are the clock notes a lift can return: the merge alone, the merge with each kind of
    /// driverless clock (what a real lift returns for one), and each kind alone. The cut note
    /// names every clock note it rests on, and the reader's rule is the one for that model.
    #[test]
    fn x1189_a_clock_note_withdraws_the_cut_notes_claim() {
        let clock = |kind: &str, net: &str| VerificationNote {
            kind: kind.into(),
            level: NoteLevel::SoundnessCaveat,
            summary: "a clock note".into(),
            detail: String::new(),
            items: vec![net.to_string()],
            property: None,
        };
        let merged = || clock(CLOCK_DOMAINS_MERGED, "clk_a (posedge, 2 cells)");
        let mut rows: Vec<Vec<VerificationNote>> = vec![vec![merged()]];
        for root_kind in CLOCK_ROOT_NOTE_KINDS {
            rows.push(vec![merged(), clock(root_kind, "gated_clk")]);
            rows.push(vec![clock(root_kind, "gated_clk")]);
        }
        for clock_notes in rows {
            let kinds: Vec<&str> = clock_notes.iter().map(|n| n.kind.as_str()).collect();
            for reader in LiftReader::ALL {
                let fixture = Fixture::all();
                let notes = lift_decision_notes(reader, fixture.decisions(clock_notes.clone()));
                assert_eq!(
                    &notes[..clock_notes.len()],
                    &clock_notes[..],
                    "{reader:?} × {kinds:?}: clock notes first"
                );
                for cut in [CONTROL_SLICE, BLACKBOX_CUT] {
                    let note = notes.iter().find(|n| n.kind == cut).expect("the cut note");
                    let at = format!("{reader:?} × {cut} × {kinds:?}: {}", note.detail);
                    assert!(!note.detail.contains(EVERY_RUN_AND_MORE), "{at}");
                    assert!(
                        note.detail
                            .contains(reader.on_a_free_net_under_a_clock_note()),
                        "{at}"
                    );
                    if TRANSFERRING.contains(&reader) {
                        assert!(!note.detail.contains(reader.on_a_free_net()), "{at}");
                    }
                    for kind in &kinds {
                        assert!(note.detail.contains(&format!("note `{kind}`")), "{at}");
                    }
                    assert_eq!(
                        note.detail.contains("`gated_clk`"),
                        kinds.iter().any(|k| CLOCK_ROOT_NOTE_KINDS.contains(k)),
                        "a clock with no driver is named by its net: {at}"
                    );
                }
            }
        }
        // The control: with no clock note the claim is made, under the reader's first rule.
        for reader in LiftReader::ALL {
            let fixture = Fixture::all();
            for note in lift_decision_notes(reader, fixture.decisions(Vec::new())) {
                if [CONTROL_SLICE, BLACKBOX_CUT].contains(&note.kind.as_str()) {
                    assert!(note.detail.contains(EVERY_RUN_AND_MORE), "{reader:?}");
                    assert!(note.detail.contains(reader.on_a_free_net()), "{reader:?}");
                }
            }
        }
    }

    /// Which readers a clock note changes the rule of: exactly those whose first rule lets a
    /// result transfer. A reader moved from one side to the other is a soundness decision, and
    /// this is where it shows.
    #[test]
    fn x1189_a_clock_note_changes_the_rule_of_the_readers_that_transfer() {
        let changed: Vec<LiftReader> = LiftReader::ALL
            .into_iter()
            .filter(|r| r.on_a_free_net() != r.on_a_free_net_under_a_clock_note())
            .collect();
        assert_eq!(changed, TRANSFERRING);
    }

    /// A clock note is named once, by its net when it has one: the merged caveat lists every
    /// domain and is named by its kind, and a root note with no net gives its kind, not an empty
    /// name. A note that is not a clock note is not named.
    #[test]
    fn x1189_a_cut_note_names_each_clock_note_once() {
        let note = |kind: &str, items: &[&str]| VerificationNote {
            kind: kind.into(),
            level: NoteLevel::SoundnessCaveat,
            summary: String::new(),
            detail: String::new(),
            items: names(items),
            property: None,
        };
        let root = CLOCK_ROOT_NOTE_KINDS[0];
        let notes = [
            note(CLOCK_DOMAINS_MERGED, &["clk_a (posedge, 2 cells)"]),
            note(root, &["gclk", "u_pll", "3"]),
            note(root, &["gclk", "u_pll", "3"]),
            note(root, &[]),
            note(root, &[""]),
            note(PARAMETER_OVERRIDE, &["top.DEPTH=4"]),
        ];
        assert_eq!(
            clock_note_names(&notes),
            vec![
                format!("note `{CLOCK_DOMAINS_MERGED}`"),
                format!("`gclk` (note `{root}`)"),
                format!("note `{root}`"),
            ]
        );
        assert!(clock_note_names(&notes[5..]).is_empty());
    }

    /// Where the decisions are read from: the diagnostics of a `sv verify-auto` report (the
    /// lift's own answers) and the yosys options the lift ran with (what the request asked).
    #[test]
    fn x1189_the_decisions_of_a_report_are_its_diagnostics_and_the_request() {
        let mut report = AutoVerifyReport::default();
        report.diagnostics.blackboxed_modules = names(&["vendor_pll"]);
        report.diagnostics.auto_provided_stubs = names(&["prim_flop"]);
        report.diagnostics.lift_retry = Some("the backend reported a loop".into());
        report.diagnostics.replaced_sources = names(&["prim_assert.sv"]);
        report.diagnostics.x_constants = Some(XConstants {
            count: 1,
            bits: 4,
            reaches: names(&["u_dec.o"]),
        });
        report.diagnostics.dead_free_cells = Some(DeadFreeCells {
            checked: 4,
            removed: 3,
            removed_bits: 12,
            kept: 1,
            ..Default::default()
        });
        report.diagnostics.memory_range = Some(MemoryRangeGuards {
            memories: 1,
            guarded: 1,
            guarded_names: vec!["mem".into()],
            exact: 0,
            reads: 2,
            writes: 1,
            free_bits: 16,
            unmatched: Vec::new(),
            unread: Vec::new(),
        });
        let yopts = YosysOptions {
            cutpoint_signals: names(&["u_dp.sum"]),
            params: vec![("top.DEPTH".into(), "4".into())],
            ..Default::default()
        };
        let kinds: Vec<String> =
            lift_decision_notes(LiftReader::Plan, LiftDecisions::of_report(&report, &yopts))
                .into_iter()
                .map(|n| n.kind)
                .collect();
        assert_eq!(kinds, LIFT_DECISION_KINDS);
        let nothing = AutoVerifyReport::default();
        let plain = YosysOptions::default();
        assert!(
            lift_decision_notes(LiftReader::Plan, LiftDecisions::of_report(&nothing, &plain))
                .is_empty()
        );
    }

    /// `sv cdc-lint`'s row of the table: one line per decision its lift can make, naming its
    /// operands.
    #[test]
    fn x1189_cdc_lint_has_a_line_for_every_lift_decision() {
        assert!(cdc_lint_lift_lines(&Fixture::none().decisions(Vec::new())).is_empty());
        let in_the_lint_lift = DECISIONS.into_iter().filter(|d| d.in_the_lint_lift());
        for decision in in_the_lint_lift.clone() {
            let fixture = Fixture::only(decision);
            let lines = cdc_lint_lift_lines(&fixture.decisions(Vec::new()));
            assert_eq!(lines.len(), 1, "{decision:?}: {lines:#?}");
            let operands = match decision {
                Decision::Retry => names(&["the backend reported a loop"]),
                other => other.items(),
            };
            for operand in operands {
                assert!(lines[0].contains(&operand), "{decision:?}: {}", lines[0]);
            }
        }
        assert_eq!(
            cdc_lint_lift_lines(&Fixture::all().decisions(Vec::new())).len(),
            in_the_lint_lift.count()
        );
    }

    /// mununu#1202 — what varies is the shape that was merged. Every root the lift can describe
    /// has a shape (exhaustive: a new `ClockRoot` is a compile error in `root_of`), both edges
    /// of one net is a shape no root distinguishes, and the caveat says "neither verdict
    /// transfers" exactly for the shapes under which lockstep is not a run of the design.
    #[test]
    fn x1202_every_clock_root_has_a_merged_shape() {
        use crate::adapter::slang::verify_auto_text::{
            MergedClockShape as Shape, merged_clock_domains_note,
        };
        use crate::adapter::yosys::{ClockDomain, ClockRoot, describe_clock_domains};
        fn expected(root: &ClockRoot) -> Shape {
            match root {
                ClockRoot::Input => Shape::IndependentInputs,
                // mununu#1256 — the one domain of a lift with one step per clock period:
                // never in a merged list (the opt-in lifts the two edges in lockstep
                // instead), so it has no row below.
                ClockRoot::InputBothEdges { .. } => Shape::IndependentInputs,
                // mununu#1487 — likewise: under the opt-in no clock has a tick of its own.
                ClockRoot::InputTicked => Shape::IndependentInputs,
                ClockRoot::Derived(_) => Shape::Derived,
                ClockRoot::Undriven
                | ClockRoot::Constant { .. }
                | ClockRoot::BlackBox(_)
                | ClockRoot::BlackBoxPort(_)
                | ClockRoot::MultiDriven(_)
                | ClockRoot::Cut => Shape::NotARunOfTheDesign,
            }
        }
        let domain = |net: &str, posedge: bool, root: ClockRoot| ClockDomain {
            net: net.to_string(),
            posedge,
            cells: 2,
            root,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        };
        let describe = |domains: &[ClockDomain]| -> Vec<String> {
            domains
                .iter()
                .map(|d| describe_clock_domains(std::slice::from_ref(d)))
                .collect()
        };
        let roots = [
            ClockRoot::Input,
            ClockRoot::Derived("$and".into()),
            ClockRoot::Undriven,
            ClockRoot::Constant {
                value: "0".into(),
                register: "q".into(),
            },
            ClockRoot::BlackBox("pll".into()),
            ClockRoot::BlackBoxPort(names(&["pad"])),
            ClockRoot::MultiDriven(names(&["$and", "osc"])),
            ClockRoot::Cut,
        ];
        for root in roots {
            // Beside a plain input clock on another net, the root decides the shape.
            let merged = describe(&[
                domain("clk_a", true, ClockRoot::Input),
                domain("clk_b", true, root.clone()),
            ]);
            let want = expected(&root);
            assert_eq!(Shape::of(&merged), want, "{root:?}: {merged:?}");
            let note = merged_clock_domains_note(&merged).expect("two domains");
            assert_eq!(note.level, NoteLevel::SoundnessCaveat);
            for text in [&note.summary, &note.detail] {
                assert_eq!(
                    text.to_lowercase().contains("neither verdict transfers"),
                    want == Shape::NotARunOfTheDesign,
                    "{root:?}: {text}"
                );
            }
            assert_eq!(
                note.detail
                    .contains("A VIOLATED is a run of the design in which"),
                want == Shape::IndependentInputs,
                "{root:?}: {}",
                note.detail
            );
        }
        // Both edges of ONE input clock: two plain-input domains that never tick together.
        let both = describe(&[
            domain("clk", true, ClockRoot::Input),
            domain("clk", false, ClockRoot::Input),
        ]);
        assert_eq!(Shape::of(&both), Shape::NotARunOfTheDesign, "{both:?}");
        // Opposite edges of two different clocks can coincide.
        let two = describe(&[
            domain("clk_a", true, ClockRoot::Input),
            domain("clk_b", false, ClockRoot::Input),
        ]);
        assert_eq!(Shape::of(&two), Shape::IndependentInputs, "{two:?}");
    }

    /// mununu#1262 — the class of a merge is an item a program reads, on every verb: the clock
    /// notes of a lift (the one list every verb reports) carry `merged-clock-transfer` right
    /// after the caveat, its one item is a value of [`MERGED_CLOCK_TRANSFERS`], the value says
    /// what the caveat's prose says for the same domains, every value is reached, and a lift
    /// that merged nothing has neither note. What varies is the root of the merged clock.
    #[test]
    fn x1262_the_transfer_class_of_a_merge_is_an_item_a_program_reads() {
        use crate::adapter::slang::verify_auto_text::lift_clock_notes;
        use crate::adapter::yosys::{ClockDomain, ClockRoot};
        let domain = |net: &str, posedge: bool, root: ClockRoot| ClockDomain {
            net: net.to_string(),
            posedge,
            cells: 2,
            root,
            through: Vec::new(),
            passes: Vec::new(),
            names: Vec::new(),
        };
        let roots = [
            ClockRoot::Input,
            ClockRoot::Derived("$and".into()),
            ClockRoot::Undriven,
            ClockRoot::Constant {
                value: "0".into(),
                register: "q".into(),
            },
            ClockRoot::BlackBox("pll".into()),
            ClockRoot::BlackBoxPort(names(&["pad"])),
            ClockRoot::MultiDriven(names(&["$and", "osc"])),
            ClockRoot::Cut,
        ];
        let mut seen: Vec<String> = Vec::new();
        let mut check = |label: &str, domains: &[ClockDomain]| {
            let notes = lift_clock_notes(domains);
            let at = notes
                .iter()
                .position(|n| n.kind == CLOCK_DOMAINS_MERGED)
                .unwrap_or_else(|| panic!("{label}: no caveat in {notes:#?}"));
            let caveat = &notes[at];
            let class = notes
                .get(at + 1)
                .filter(|n| n.kind == MERGED_CLOCK_TRANSFER)
                .unwrap_or_else(|| panic!("{label}: the class does not follow the caveat"));
            assert_eq!(
                notes
                    .iter()
                    .filter(|n| n.kind == MERGED_CLOCK_TRANSFER)
                    .count(),
                1,
                "{label}"
            );
            assert_eq!(class.level, NoteLevel::Info, "{label}");
            assert!(!is_clock_note(&class.kind), "{label}");
            let [value] = class.items.as_slice() else {
                panic!("{label}: one item, got {:?}", class.items)
            };
            assert!(MERGED_CLOCK_TRANSFERS.contains(&value.as_str()), "{label}");
            assert!(class.summary.contains(&format!("`{value}`")), "{label}");
            // The value and the caveat's prose are one statement.
            assert_eq!(
                value == "neither",
                caveat
                    .summary
                    .to_lowercase()
                    .contains("neither verdict transfers"),
                "{label}: {value} beside {}",
                caveat.summary
            );
            assert_eq!(
                value == "violated-if-clocks-coincide",
                caveat
                    .detail
                    .contains("A VIOLATED is a run of the design in which"),
                "{label}: {value} beside {}",
                caveat.detail
            );
            // The detail explains every value a reader can meet.
            for v in MERGED_CLOCK_TRANSFERS {
                assert!(class.detail.contains(&format!("`{v}`")), "{label}: {v}");
            }
            if !seen.contains(value) {
                seen.push(value.clone());
            }
        };
        for root in roots {
            check(
                &format!("{root:?}"),
                &[
                    domain("clk_a", true, ClockRoot::Input),
                    domain("clk_b", true, root.clone()),
                ],
            );
        }
        check(
            "both edges of one clock",
            &[
                domain("clk", true, ClockRoot::Input),
                domain("clk", false, ClockRoot::Input),
            ],
        );
        seen.sort();
        let mut all: Vec<String> = MERGED_CLOCK_TRANSFERS
            .iter()
            .map(|s| s.to_string())
            .collect();
        all.sort();
        assert_eq!(
            seen, all,
            "a value no shape reaches, or a shape with no value"
        );
        // Nothing merged: neither note.
        let one = lift_clock_notes(&[domain("clk", true, ClockRoot::Input)]);
        assert!(
            !one.iter()
                .any(|n| n.kind == CLOCK_DOMAINS_MERGED || n.kind == MERGED_CLOCK_TRANSFER),
            "{one:#?}"
        );
    }

    /// mununu#1285 — every reader has a sentence for a register that starts at any value, the
    /// note lists at most [`FREE_START_NAMES_LISTED`] names and counts the rest, and a model
    /// with no such register has no note.
    #[test]
    fn x1285_every_reader_says_what_a_free_start_value_means() {
        let many = crate::adapter::btor2::reset_init::FreeStart::of_registers(
            (0..FREE_START_NAMES_LISTED + 3)
                .map(|i| format!("r{i:02}_q"))
                .collect(),
        );
        for reader in LiftReader::ALL {
            let none = crate::adapter::btor2::reset_init::FreeStart::default();
            assert!(free_start_note(reader, &none, &[]).is_none(), "{reader:?}");
            let note = free_start_note(reader, &many, &["rst_ni=1".to_string()])
                .unwrap_or_else(|| panic!("{reader:?}: free registers have a note"));
            assert_eq!(note.kind, FREE_START_VALUES);
            assert_eq!(note.level, NoteLevel::ScopeCaveat);
            assert_eq!(note.items.len(), FREE_START_NAMES_LISTED, "{reader:?}");
            assert!(
                note.detail.contains("and 3 more"),
                "{reader:?}: {}",
                note.detail
            );
            assert!(
                note.detail.contains(reader.on_a_free_start_value()),
                "{reader:?}: {}",
                note.detail
            );
            assert!(
                note.summary.contains("rst_ni=1"),
                "{reader:?}: {}",
                note.summary
            );
            // mununu#1342 — with no reset held, a verb that takes a reset declaration names
            // it; any other names only the RTL change, never a flag it does not have.
            let undeclared = free_start_note(reader, &many, &[]).expect("a note");
            assert!(
                undeclared.detail.contains("declaration initializer")
                    && undeclared.detail.contains("`--reset SIGNAL=low|high`")
                        == reader.declares_resets()
                    && (reader.declares_resets() || !undeclared.detail.contains("--")),
                "{reader:?}: the remedy is one the verb's surface has: {}",
                undeclared.detail
            );
        }
    }

    /// mununu#1448 — under a declared reset the note says what the reset phase did (applied
    /// until the design settles) and why a register is left at any value, does not tell the
    /// reader to declare the reset again, and names `--pin` only for the reader whose verbs
    /// take one.
    #[test]
    fn x1448_the_free_start_note_says_what_a_declared_reset_left_open() {
        let free =
            crate::adapter::btor2::reset_init::FreeStart::of_registers(vec!["q".to_string()]);
        for reader in LiftReader::ALL {
            let note = free_start_note(reader, &free, &["rst_ni=1".to_string()]).expect("a note");
            assert!(
                note.summary
                    .contains("applied until the design settles, does not leave them at one value"),
                "{reader:?}: {}",
                note.summary
            );
            assert!(!note.detail.contains("`--reset SIGNAL"), "{reader:?}");
            if reader.declares_resets() {
                assert!(
                    note.detail
                        .contains("may then start from a value the design never has after reset"),
                    "{reader:?}: {}",
                    note.detail
                );
                assert_eq!(
                    note.detail.contains("`--pin`"),
                    reader == LiftReader::Recoverability,
                    "{reader:?}: {}",
                    note.detail
                );
            } else {
                assert!(!note.detail.contains("--"), "{reader:?}: {}", note.detail);
            }
        }
    }
}

//! The user-facing text of `sv verify-auto`: the report notes, the reasons a row was not run or
//! not decided, and the remedies they carry, moved out of [`super::verify_auto`] unchanged so a
//! wording change and a logic change land in different files. A function is here when it
//! returns a note or a reason (`VerificationNote`, its `Option` or `Vec`, or a `*_reason`
//! string) and changes nothing else; the text inside the logic of `verify_auto.rs` stays there.

use super::translate::SvaKind;
use super::verify_auto::*;

/// One per-property `two-state-fold` scope note per construct the translator folded because the
/// model is 2-state (today `$isunknown(x)` → `false`). A property that guards against X then holds
/// trivially; the note keeps that verdict from reading as an X-propagation check.
pub(super) fn two_state_fold_notes(
    folds: &[crate::adapter::slang::translate::TranslationCaveat],
) -> Vec<VerificationNote> {
    folds
        .iter()
        .map(|f| VerificationNote {
            kind: "two-state-fold".into(),
            level: NoteLevel::ScopeCaveat,
            summary: format!(
                "{}: `{}(…)` folded to `false` — the lifted model is 2-state",
                f.assertion, f.construct
            ),
            detail:
                "The design is lifted to a 2-state model (BTOR2 has no X or Z), so no value is \
                     ever unknown and `$isunknown(x)` is `false` on every path. A property such as \
                     `!$isunknown(x)` therefore holds trivially here: the verdict is exact for the \
                     model but says nothing about X-propagation in the RTL, which needs a 4-state \
                     simulator or an X-aware formal tool."
                    .into(),
            items: vec![f.construct.clone()],
            property: Some(f.assertion.clone()),
        })
        .collect()
}

/// mununu#988 / mununu#1001 — the immediate assertions the run did not check, as at most two
/// model-level notes: `dropped-immediate-assertion` for `assert` / `cover` (properties nobody
/// checked) and `dropped-immediate-assume` for `assume` (constraints the model does not apply).
pub(super) fn dropped_immediate_notes(
    sites: &[crate::adapter::slang::translate::ImmediateAssertionSite],
) -> Vec<VerificationNote> {
    let (assumes, checks): (Vec<_>, Vec<_>) = sites.iter().partition(|s| s.kind == SvaKind::Assume);
    let mut notes = Vec::new();
    if !checks.is_empty() {
        notes.push(VerificationNote {
            kind: "dropped-immediate-assertion".into(),
            level: NoteLevel::ScopeCaveat,
            summary: format!(
                "{} immediate assert / cover statement(s) in procedural code were not checked",
                checks.len()
            ),
            detail: "The lift reads the design with `read_slang --ignore-assertions`, which \
                     drops every immediate assertion, and verify-auto extracts only concurrent \
                     ones. These statements are not in the property set: rewrite each as a \
                     concurrent `assert property` / `cover property` (or an `@mununu_guarantee`) \
                     to have it checked."
                .into(),
            items: checks.iter().map(|s| s.describe()).collect(),
            property: None,
        });
    }
    if !assumes.is_empty() {
        notes.push(VerificationNote {
            kind: "dropped-immediate-assume".into(),
            level: NoteLevel::SoundnessCaveat,
            summary: format!(
                "{} immediate assume statement(s) in procedural code were not applied",
                assumes.len()
            ),
            detail: "The model allows the behaviour these assumptions exclude, so it \
                     over-approximates the assumed environment. A universal HOLDS (assert \
                     property, AG, nu) still holds under them. A VIOLATED may be a \
                     counterexample that breaks one of them. An existential or branching HOLDS \
                     (cover, EF, AG EF) does not transfer. Rewrite each as a concurrent `assume \
                     property` to have it applied as a precondition."
                .into(),
            items: assumes.iter().map(|s| s.describe()).collect(),
            property: None,
        });
    }
    notes
}

/// One per-property `strong-sequence-reading` scope note per unbounded `##[m:$]` the translator
/// read as an eventuality. IEEE 1800-2017 makes a sequence in an `assert` weak by default, and a
/// weak unbounded sequence is satisfied by every infinite trace; reading it strongly is what its
/// author almost always means, but it is a choice, so the verdict says so.
pub(super) fn strong_reading_notes(
    readings: &[crate::adapter::slang::translate::TranslationCaveat],
) -> Vec<VerificationNote> {
    readings
        .iter()
        .map(|r| VerificationNote {
            kind: "strong-sequence-reading".into(),
            level: NoteLevel::ScopeCaveat,
            summary: format!(
                "{}: `{}` read as an eventuality (strong), not with the standard's weak default",
                r.assertion, r.construct
            ),
            detail: "IEEE 1800-2017 §16.12.2 makes a sequence in an `assert` weak by default, and a \
                     weak unbounded sequence such as `a |-> ##[1:$] b` is satisfied by every infinite \
                     trace — it can never fail. mununu reads it strongly, as `a |-> s_eventually b` \
                     (AG(a → AF b)), which is what such an assertion is almost always written to \
                     mean. A VIOLATED here is a path on which `b` never arrives; under the weak \
                     reading the same assertion would pass vacuously. Write `s_eventually` or \
                     `strong(…)` to make the intent explicit and remove this note."
                .into(),
            items: vec![r.construct.clone()],
            property: Some(r.assertion.clone()),
        })
        .collect()
}

/// Why an immediate `assume` is in [`AssumptionReport::unapplied`] (mununu#1001).
pub(super) const IMMEDIATE_ASSUME_REASON: &str =
    "an immediate assume in procedural code is not extracted; only `assume property` is applied";

pub(super) fn unseedable_skip_reason(unseedable: &[String], diag: &ModelDiagnostics) -> String {
    let base = format!(
        "atom(s) over non-state signals (combinational/IO — not cube-bindable): {}",
        unseedable.join(", ")
    );
    if !diag.blackboxed_modules.is_empty() {
        format!(
            "{base}. Root cause: {} module(s) instantiated with no body ({}) — \
             registers they drive are not modeled as state. Provide the missing \
             module source(s) to model them.",
            diag.blackboxed_modules.len(),
            diag.blackboxed_modules.join(", ")
        )
    } else if diag.state_register_count == 0 {
        format!(
            "{base}. Root cause: the lifted model has no state registers — the design's \
             state may have been optimized away or cut."
        )
    } else {
        base
    }
}

/// mununu#536 — the `coverage-summary` note, computed from a report's CURRENT verdicts.
///
/// Extracted so it can be recomputed AFTER the portfolio merge. It is the one note whose
/// content is a function of the verdicts, which is exactly why it could go stale while every
/// other note stayed true.
pub(super) fn coverage_summary_note(report: &AutoVerifyReport) -> VerificationNote {
    let (mut holds, mut violated, mut unknown, mut skipped) = (0usize, 0usize, 0usize, 0usize);
    for p in &report.properties {
        match p.outcome {
            VerifyOutcome::Holds => holds += 1,
            VerifyOutcome::Violated { .. } => violated += 1,
            VerifyOutcome::Unknown { .. } => unknown += 1,
            VerifyOutcome::Skipped { .. } => skipped += 1,
        }
    }
    VerificationNote {
        kind: "coverage-summary".into(),
        level: NoteLevel::Info,
        summary: format!(
            "{} assertion(s): {holds} definite (HOLDS), {violated} violated, {unknown} unknown (⊥), {skipped} skipped; {} untranslatable",
            report.properties.len(),
            report.unsupported.len(),
        ),
        // mununu#1202, mununu#1332 — under a soundness caveat the sentence is about the lifted
        // model; `defer_transfer_claims_to_the_caveats` appends the pointer wherever this note
        // is (re)built, so it is not written here.
        // mununu#1235 — with no model there is no verdict and no posture to point at.
        detail: if report.diagnostics.not_lifted.is_some() {
            "No property was checked and no model was built (see design-not-lifted)."
        } else {
            "A definite verdict transfers to the RTL (see abstraction-posture); ⊥ means the \
             abstraction is too coarse to decide — an honest 'don't know', not a violation."
        }
        .into(),
        items: Vec::new(),
        property: None,
    }
}

/// mununu#803 — a VIOLATED row that ships no path says why: the stage of the path finder that
/// declined and its reason. The verdict stands; the path is the explanation, not the evidence.
pub(super) fn witness_miss_note(
    name: &str,
    decided_by: Option<&str>,
    miss: &crate::adapter::reach_rescue::WitnessMiss,
) -> VerificationNote {
    // mununu#1259 — on this verb the depth of the search is a constant of mununu's, so a miss
    // at the bound says no setting moves it (the search's own text named a flag of another
    // verb).
    let at_bound = if miss.stage == "bound" {
        format!(
            "; {}",
            crate::adapter::btor2::witness::bound_miss_close(None)
        )
    } else {
        String::new()
    };
    VerificationNote {
        kind: "witness-unavailable".to_string(),
        level: NoteLevel::Info,
        summary: format!("{name}: no counterexample path shipped — {miss}{at_bound}"),
        detail: format!(
            "the verdict stands (decided by {}); the path finders declined at stage `{}`: \
             {}{at_bound}. A VIOLATED without a path is still a VIOLATED; the path is the \
             explanation, not the evidence.",
            decided_by.unwrap_or("unknown"),
            miss.stage,
            miss.reason
        ),
        items: vec![miss.stage.to_string()],
        property: Some(name.to_string()),
    }
}

/// mununu#1257 — a VIOLATED row whose path is a counterexample but not established the first
/// one: the member `by` found it at `depth` cycles, and the search for the shallowest one did
/// not finish (`why`: its stop, and the setting of the limit when there is one). The verdict
/// and the path stand; a reader that takes the path cycle by cycle knows a shorter one may
/// exist. This was a log line.
pub(super) fn witness_not_shortest_note(
    name: &str,
    by: &str,
    depth: usize,
    why: &str,
) -> VerificationNote {
    VerificationNote {
        kind: "witness-not-shortest".to_string(),
        level: NoteLevel::Info,
        summary: format!(
            "{name}: the counterexample path ({by}, {depth} cycles) is not established the \
             shortest — {why}"
        ),
        detail: format!(
            "the verdict stands, and so does the path: it is `{by}`'s own counterexample, {depth} \
             cycles long, confirmed on the concrete simulator before it shipped. `{by}` does not \
             establish that no shorter path reaches the violation, and the search for the first \
             one (native BMC, one query per depth up to {depth}) did not finish: {why}. A shorter \
             path may exist."
        ),
        items: vec![by.to_string()],
        property: Some(name.to_string()),
    }
}

/// mununu#1339 — the note of a request that carried the older reset-gating switch
/// (`--no-gate-reset`, API `gate_reset`). The switch chose between holding the resets the tool
/// inferred and leaving them free; nothing is inferred any more, so it changes nothing, and a
/// caller that relied on its old default is told that no reset was held on its account.
pub(crate) fn gate_reset_ignored_note() -> VerificationNote {
    VerificationNote {
        kind: super::verify_auto::GATE_RESET_IGNORED.into(),
        level: NoteLevel::Info,
        summary: "`--no-gate-reset` / API `gate_reset` has no effect: a run holds only the \
                  resets it declares"
            .into(),
        detail: "The switch used to choose between holding the resets the tool found in the \
                 design and leaving them free. The tool no longer looks for resets: declare \
                 each one with `--reset SIGNAL=low|high` (API `resets`), the level being the \
                 one at which the reset is active, and the run starts from the state it \
                 leaves and holds it inactive. With no declaration every input is free. Drop \
                 the switch from the command or the request."
            .into(),
        items: Vec::new(),
        property: None,
    }
}

/// mununu#1281 / mununu#1339 — the note for a `disable iff` that is true at every cycle of
/// the run.
///
/// `conditions` are the `disable iff` conditions that fold to true once the pinned resets
/// have their values (`disables_true_under`): a wrong polarity, `disable iff (rst_ni)` on an
/// active-low reset, alone or in a compound (`rst_ni || flush_i`). The property is never
/// checked: an assert under it is answered HOLDS with nothing examined and a cover under it
/// is unreachable. SOUNDNESS: such a HOLDS is no statement about the design, so it is not
/// reported (mununu#1426: the row is `unknown`, `never-checked-disable-iff`,
/// `flag_never_enabled_disables`), the note is a
/// soundness caveat and the notes that say a verdict transfers to the RTL defer to it
/// (`defer_transfer_claims_to_the_caveats`). Cases: single and compound wrong polarity on
/// either reset polarity (noted); right polarity, a signal that is not pinned, no pin at all
/// (no note) — `x1339_a_disable_true_under_the_pinned_reset_is_noted`. Pure: the seam
/// `sv verify-auto` consumes.
pub(crate) fn disable_never_enabled_note(conditions: &[String]) -> Option<VerificationNote> {
    if conditions.is_empty() {
        return None;
    }
    Some(VerificationNote {
        kind: super::verify_auto::DISABLE_IFF_NEVER_ENABLED.into(),
        level: NoteLevel::SoundnessCaveat,
        summary: format!(
            "{} `disable iff` condition(s) are true at every cycle of this run: the properties \
             under them are never checked",
            conditions.len()
        ),
        detail: "The run holds each declared reset at its inactive value and each pinned input \
                 at its pin, and with those values the listed conditions are true. Every \
                 property under one of them is disabled for the whole run: an assert that \
                 would hold with nothing examined is reported unknown \
                 (`never-checked-disable-iff`) and a cover is unreachable. If a condition's polarity \
                 is a mistake, invert it in the `disable iff` (or in the `default disable \
                 iff`) and run again. To check the property while the signal is active, as \
                 written, do not hold it: drop its `--reset` (API `resets`) or its `--pin` \
                 (API `pins`), and it is a free input."
            .into(),
        items: conditions.to_vec(),
        property: None,
    })
}

/// mununu#1148 — one note per clock domain whose root the model ticks every step without a
/// driver it can read. SOUNDNESS: right for an independent source (a PLL behind a black box or
/// a cut); for a black-boxed or stubbed clock gate or divider, a net nothing drives, a clock
/// tied to a constant or a net with several drivers (mununu#1180), the lockstep model is
/// neither an over- nor an under-approximation of the real design, so no verdict on the flops
/// it clocks transfers on its own — a soundness caveat, like `blackbox-cut`. Pure over the
/// domains: the seam `sv verify-auto` consumes.
pub(crate) fn clock_root_notes(
    domains: &[crate::adapter::yosys::ClockDomain],
) -> Vec<VerificationNote> {
    use crate::adapter::yosys::{ClockRoot, quoted_list};
    // Why no verdict transfers, per way the source is missing.
    const SOURCE_UNKNOWN: &str = "The clock's real source is not in the lifted design, so the \
        scan cannot tell an independent clock (a PLL — the lockstep model is right) from a cell \
        that gates or divides its input, or from a net nothing drives (the flops never tick). \
        In the last two cases the model is neither an over- nor an under-approximation of the \
        design, and no verdict on the flops this clock drives transfers on its own";
    const NO_EDGE: &str = "A constant has no edge, so the storage cells on it never update on \
        a clock edge in the design (an asynchronous set or reset still changes one that has \
        it), while the model updates them on every step: that is neither an over- nor an \
        under-approximation of the design, and no verdict on those cells transfers on its own";
    const SEVERAL_DRIVERS: &str = "The lifted netlist has more than one driver on this net and \
        does not say which the design resolves to, so the scan cannot tell an independent \
        clock (the lockstep model is right) from a gated or divided one, or from a conflict. \
        The model is then neither an over- nor an under-approximation of the design, and no \
        verdict on the flops this clock drives transfers on its own";
    domains
        .iter()
        .filter_map(|d| {
            // One exhaustive match: a new root kind is a compile error here, not a note with
            // another kind's remedy. `(kind, what the clock is, why, items[1], remedy)`.
            let (kind, what, why, cell, remedy) = match &d.root {
                // (`InputTicked`: one note per design, `tick_per_clock_note`)
                ClockRoot::Input | ClockRoot::InputTicked | ClockRoot::Derived(_) => return None,
                ClockRoot::InputBothEdges {
                    falling_cells,
                    fall_inputs,
                } => {
                    return Some(both_edges_note(
                        &d.net,
                        d.cells,
                        *falling_cells,
                        fall_inputs,
                    ));
                }
                ClockRoot::BlackBox(t) => (
                    "clock-rooted-at-black-box",
                    format!(
                        "clock `{}` is driven by the output of black box `{t}`",
                        d.net
                    ),
                    SOURCE_UNKNOWN,
                    t.clone(),
                    "Provide the source of the cell that drives the clock, or model its gating \
                     as a clock enable on the root clock.",
                ),
                ClockRoot::BlackBoxPort(types) => (
                    "clock-rooted-at-black-box",
                    format!(
                        "clock `{}` is on a port of black box {} (an `inout` port, or a module \
                         with no declaration: it may drive the clock)",
                        d.net,
                        quoted_list(types)
                    ),
                    SOURCE_UNKNOWN,
                    types.join(", "),
                    "Provide the source of the cell that drives the clock, or connect the \
                     clock in the RTL.",
                ),
                ClockRoot::Cut => (
                    "clock-rooted-at-black-box",
                    format!(
                        "clock `{}` is driven by a cut net (the output of a declared or empty \
                         black box, or a cut point)",
                        d.net
                    ),
                    SOURCE_UNKNOWN,
                    "cut net".to_string(),
                    "Provide the black box's source, or remove the cut point from the clock net.",
                ),
                ClockRoot::Undriven => (
                    "clock-undriven",
                    format!(
                        "clock `{}` is driven by nothing: the net has no driver",
                        d.net
                    ),
                    SOURCE_UNKNOWN,
                    String::new(),
                    "Connect the clock in the RTL.",
                ),
                ClockRoot::Constant { value, register } => (
                    "clock-constant",
                    format!("the clock of `{register}` is tied to constant {value}"),
                    NO_EDGE,
                    register.clone(),
                    "Connect the clock in the RTL.",
                ),
                ClockRoot::MultiDriven(types) => (
                    "clock-multi-driven",
                    format!(
                        "clock `{}` is driven by more than one cell ({})",
                        d.net,
                        quoted_list(types)
                    ),
                    SEVERAL_DRIVERS,
                    types.join(", "),
                    "Leave one driver on the clock net in the RTL.",
                ),
            };
            Some(VerificationNote {
                kind: kind.into(),
                level: NoteLevel::SoundnessCaveat,
                summary: format!(
                    "{what} and clocks {} storage cell(s); the model ticks it on every step",
                    d.cells
                ),
                detail: format!(
                    "{why}; the lift accepted it because `--merge-clock-domains` was given. \
                     {remedy}"
                ),
                items: vec![d.net.clone(), cell, d.cells.to_string()],
                property: None,
            })
        })
        .collect()
}

/// The `kind` of [`tick_per_clock_note`].
pub(crate) const CLOCKS_TICK_INDEPENDENTLY: &str = "clocks-tick-independently";

/// mununu#1487 — the note of a lift with one free tick per clock; `None` for every other one.
/// What a step is, when a property samples, what each verdict means for clocks the design
/// relates to each other, and what the model does not show. `items`: one line per clock. Not a
/// caveat: nothing is merged, and a model in which any set of the clocks may tick at a step
/// has every interleaving of them.
pub(crate) fn tick_per_clock_note(
    domains: &[crate::adapter::yosys::ClockDomain],
) -> Option<VerificationNote> {
    if domains.is_empty() || !domains.iter().all(|d| d.has_its_own_tick()) {
        return None;
    }
    let names: Vec<String> = domains.iter().map(|d| d.net.clone()).collect();
    Some(VerificationNote {
        kind: CLOCKS_TICK_INDEPENDENTLY.into(),
        level: NoteLevel::Info,
        summary: format!(
            "the design has {} independent clocks ({}); at every model step any set of them may \
             tick",
            domains.len(),
            crate::adapter::yosys::quoted_list(&names)
        ),
        detail: "No frequency or phase relation between the clocks is assumed: a storage cell \
                 steps only when its own clock ticks, and a property samples only when the \
                 clock it is written on ticks, so its next cycle is that clock's next tick. A \
                 HOLDS is therefore for every relation the clocks can have, and a VIOLATED is a \
                 run of two clocks with no declared relation: if the real clocks are related \
                 (one divided from the other, a fixed phase), check that the ticks of the \
                 counterexample can happen: each of its steps names the clocks that tick there. \
                 The model has no metastability: run `mununu sv cdc-lint` for crossings with no \
                 synchronizer."
            .into(),
        items: domains
            .iter()
            .map(|d| crate::adapter::yosys::describe_clock_domains(std::slice::from_ref(d)))
            .collect(),
        property: None,
    })
}

/// The `kind` of [`both_edges_note`].
pub(crate) const CLOCK_BOTH_EDGES: &str = "clock-both-edges";

/// mununu#1256 — the note of a lift with one step per clock period: what a step is, where the
/// model is sampled, and the second copy of the inputs the falling-edge cells read. `items`:
/// the clock, the cells on the rising edge, the cells on the falling edge, then each
/// `name$fall` input. Not a caveat: nothing is abstracted
/// ([`crate::adapter::btor2::both_edges`]); a property sampled on the falling edge is withheld
/// on its own row.
pub(crate) fn both_edges_note(
    clock: &str,
    rising_cells: usize,
    falling_cells: usize,
    fall_inputs: &[String],
) -> VerificationNote {
    use crate::adapter::btor2::both_edges::FALL_SUFFIX;
    let copies: Vec<String> = fall_inputs
        .iter()
        .map(|i| format!("{i}{FALL_SUFFIX}"))
        .collect();
    VerificationNote {
        kind: CLOCK_BOTH_EDGES.into(),
        level: NoteLevel::Info,
        summary: format!(
            "the design clocks {rising_cells} storage cell(s) on the rising edge of `{clock}` \
             and {falling_cells} on its falling edge; one model step is one period of the clock"
        ),
        detail: format!(
            "Each step is the rising edge followed by the falling edge, and the model is read \
             at the instant before each rising edge, where a property clocked on the rising \
             edge samples; `{clock}` starts low and rises first. A cycle of a trace or of a \
             bound is one period.{} A property clocked on the falling edge is not sampled at \
             those instants and its row says so.",
            if copies.is_empty() {
                " No input is read by a falling-edge cell.".to_string()
            } else {
                format!(
                    " An input a falling-edge cell reads has a second, free copy for its value \
                     when the clock falls: {}. A declared reset (`--reset`, API `resets`) and \
                     a pin (`--pin`, API `pins`) hold the input and its copy.",
                    copies
                        .iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        ),
        items: [
            clock.to_string(),
            rising_cells.to_string(),
            falling_cells.to_string(),
        ]
        .into_iter()
        .chain(copies)
        .collect(),
        property: None,
    }
}

/// mununu#1202 — what a verdict on a lockstep model is worth, by the shapes that were merged.
///
/// SOUNDNESS: the model ticks every clock on every step. Whether that is a run of the design
/// depends on what was merged, and so does what a verdict says about the design. A HOLDS
/// transfers in no case (the model lacks the runs in which the clocks do not tick together).
/// A VIOLATED transfers only when ticking together is something the design can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergedClockShape {
    /// Several input clocks on different nets: they can tick together, so the model's runs are
    /// runs of the design. A VIOLATED transfers.
    IndependentInputs,
    /// A derived clock (gated, divided or muxed; the lift does not tell which) and nothing
    /// worse. A VIOLATED is a run of the design only under two conditions the reader checks:
    /// the driver passes a clock of the list onto the edge the entry names (mununu#1324: for
    /// one `$and` / `$or` the lift read it off the netlist — `on `posedge clk` while the gate
    /// passes` — and found it consistent with that clock's own cells; consistent, never
    /// established; for a `$mux`, a `$xor`, a divider or a gate whose clock input is not a
    /// clock of the list it read nothing), and the gating can stay passing (never checked). A
    /// divided clock cannot tick every step, so with one among them a VIOLATED does not
    /// transfer.
    Derived,
    /// A shape under which lockstep is not a run of the design, or is not known to be one: a
    /// clock tied to a constant, a clock with no driver in the lifted design (undriven, a
    /// black box, a cut net, several drivers), both edges of one net, which never tick
    /// together, or — mununu#1324 — a gate whose cells fire, while it passes a clock of the
    /// list, on the other edge of that clock than its own cells do (`on `negedge clk` while the
    /// gate passes` beside `clk (posedge, …)`): for one `$and` / `$or` cell the output cannot
    /// make that edge at the instant the clock makes its listed one, whatever the other inputs
    /// do. Neither verdict transfers.
    NotARunOfTheDesign,
}

impl MergedClockShape {
    /// The shape of a merge from its domain descriptions
    /// ([`crate::adapter::yosys::describe_clock_domains`], one per entry: `net (edge, N
    /// cells[, root])`). The descriptions are what a report keeps
    /// (`diagnostics.merged_clock_domains`), so the shape is read from them; the test
    /// `x1202_every_clock_root_has_a_merged_shape` holds this reader to every root the lift
    /// can describe.
    pub(crate) fn of(merged: &[String]) -> Self {
        const NO_RUN: [&str; 6] = [
            ", undriven",
            ", tied to constant",
            ", rooted at black box",
            ", on a port of black box",
            ", driven by more than one cell",
            ", rooted at a cut net",
        ];
        let net_and_edge = |d: &str| -> Option<(String, bool)> {
            let (net, rest) = d.split_once(" (")?;
            Some((net.to_string(), rest.starts_with("posedge")))
        };
        let edges: Vec<(String, bool)> = merged.iter().filter_map(|d| net_and_edge(d)).collect();
        let both_edges_of_one_net = edges
            .iter()
            .any(|(net, pos)| edges.iter().any(|(n, p)| n == net && p != pos));
        // mununu#1324 — a derived entry names, for each listed clock one input of its gate is
        // a copy of, the edge of that clock its cells fire on while the gate passes it (`on
        // `negedge clk` while the gate passes`; `ClockDomain::passes`, read off ONE `$and` /
        // `$or` cell — `CLOCK_GATES` in `adapter/yosys/mod.rs` has the argument). Against that
        // clock's own listed edge the claim is definite: a different edge is a lockstep the
        // design cannot run (`pre_inv_gate`, `inv_derived`, `neg_gate`: the assertion never
        // fails under Verilator with the gate passing, the merged model says VIOLATED); the
        // same edge is consistent, not established, and keeps the conditional caveat. Two
        // rules of the previous head are retired here: "derived and input domains on different
        // edges claim no transfer" — `pre_inv_neg_q` (`negedge clk` beside `~clk & en`) fails
        // under Verilator at t = 40, so it IS a run of the design — and "a `negedge` derived
        // entry beside another domain claims no transfer": for a gate it is this check; for a
        // `$mux` of two clocks it was an over-claim (a `negedge` cell on the mux output ticks
        // with `posedge clk_a` when the mux selects `clk_b` — argued, not measured). A lone
        // derived domain is in lockstep with itself whatever its edge.
        let passes_of = |d: &str| -> Vec<(String, bool)> {
            let Some((_, rest)) = d.split_once(", on `") else {
                return Vec::new();
            };
            let Some((list, _)) = rest.split_once(" while the gate passes") else {
                return Vec::new();
            };
            list.split(" and ")
                .filter_map(|p| {
                    let (edge, net) = p.trim_matches('`').split_once(' ')?;
                    Some((net.to_string(), edge == "posedge"))
                })
                .collect()
        };
        let gate_on_the_other_edge = merged.iter().filter(|d| d.contains(", derived")).any(|d| {
            passes_of(d)
                .iter()
                .any(|(net, pos)| edges.iter().any(|(n, p)| n == net && p != pos))
        });
        if both_edges_of_one_net
            || gate_on_the_other_edge
            || merged.iter().any(|d| NO_RUN.iter().any(|m| d.contains(m)))
        {
            MergedClockShape::NotARunOfTheDesign
        } else if merged.iter().any(|d| d.contains(", derived")) {
            MergedClockShape::Derived
        } else {
            MergedClockShape::IndependentInputs
        }
    }

    /// What the caveat says a verdict is worth.
    fn worth(self) -> &'static str {
        match self {
            MergedClockShape::IndependentInputs => {
                "A HOLDS does not transfer to the design: a crossing defect that needs one \
                 domain to tick while another does not (a lost pulse, an incoherent multi-bit \
                 bus) cannot occur in this model. A VIOLATED is a run of the design in which \
                 the domains happen to tick together."
            }
            MergedClockShape::Derived => {
                "A HOLDS does not transfer to the design. A domain marked `derived` (a gated, \
                 divided or muxed clock) ticks here on every step. A VIOLATED is a run of the \
                 design only under two conditions, which the reader checks: the driver passes \
                 a clock of the list onto the edge the entry names — where the entry says `on \
                 `posedge clk` while the gate passes`, the lift read that edge off the one \
                 `$and` / `$or` cell and found it consistent with the cells of `clk`; \
                 consistent, not established — and the gating can stay passing (an enable held \
                 high), which the lift never checks. Where the entry says nothing of an edge — \
                 a `$mux`, a `$xor`, a divider, a gate whose clock input is not a clock of the \
                 list — the lift checked neither. A divided clock cannot tick on every step: \
                 with one among them the model is not a run of the design and a VIOLATED does \
                 not transfer either. The lift does not tell a gate from a divider; read the \
                 driver named in the list."
            }
            MergedClockShape::NotARunOfTheDesign => {
                "NEITHER verdict transfers to the design. The list holds a clock the design \
                 never ticks on every step, or one whose source is not in the model: a clock \
                 tied to a constant, a clock with no driver the model can follow (undriven, a \
                 black box, a cut net, several drivers), both edges of one clock, which never \
                 tick together, or a gate that passes a clock of the list onto the other edge \
                 of it than that clock's own cells fire on (`on `negedge clk` while the gate \
                 passes` beside `clk (posedge, …)`: `posedge g` with `g = ~clk & en`, `negedge \
                 g` with `g = clk & en`, `posedge gn` with `gn = ~g`) — for one `$and` / `$or` \
                 cell the output cannot make that edge at the instant the clock makes its \
                 listed one, whatever the other inputs do. The lockstep model then has runs the \
                 design does not have, so a VIOLATED may be one of those, and it lacks runs the \
                 design has, so a HOLDS says nothing of them. For a clock with no driver in the \
                 model, lift the body that drives it; for a constant clock, drive it; for both \
                 edges of one clock with no other clock beside it, leave \
                 `--merge-clock-domains` out: the design is then lifted with one step per clock \
                 period, the two edges in order, and its verdicts are about the design; for a \
                 gate on the other edge of its clock there is no flag of this verb that helps — \
                 a limit of the technique (one step cannot carry two edges that never \
                 coincide) — so move the gate's cells onto the clock with the gating as a clock \
                 enable (`if (en) q <= d;` on the root clock)."
            }
        }
    }

    /// The class as a program reads it: the item of the `merged-clock-transfer` note, a value
    /// of [`crate::adapter::lift_decisions::MERGED_CLOCK_TRANSFERS`] (mununu#1262).
    ///
    /// SOUNDNESS: the slug claims no more than [`Self::worth`] does for the same shape — a
    /// HOLDS transfers under none, a VIOLATED unconditionally under none. Held to the prose by
    /// `x1262_the_transfer_class_of_a_merge_is_an_item_a_program_reads`.
    pub(crate) fn transfers(self) -> &'static str {
        let [coincide, derived_pass, neither] =
            crate::adapter::lift_decisions::MERGED_CLOCK_TRANSFERS;
        match self {
            MergedClockShape::IndependentInputs => coincide,
            MergedClockShape::Derived => derived_pass,
            MergedClockShape::NotARunOfTheDesign => neither,
        }
    }

    /// The clause the caveat's summary ends with.
    fn in_short(self) -> &'static str {
        match self {
            MergedClockShape::IndependentInputs => {
                "a HOLDS does not transfer; a VIOLATED is a run where they tick together"
            }
            MergedClockShape::Derived => {
                "a HOLDS does not transfer; a VIOLATED does only if every derived clock is a gate \
                 that passes its clock onto the listed edge and can stay passing, which the lift \
                 does not check"
            }
            MergedClockShape::NotARunOfTheDesign => "neither verdict transfers to the design",
        }
    }
}

/// The `clock-domains-merged` caveat over [`merged_clock_domain_descriptions`]; `None` when
/// nothing was merged. SOUNDNESS: the lockstep model lacks the runs in which the clocks do not
/// tick together, so a HOLDS never transfers; whether a VIOLATED does is
/// [`MergedClockShape`]'s (mununu#1202). A soundness caveat on every verb's report, not only on
/// `sv verify-auto`'s (mununu#1181).
pub(crate) fn merged_clock_domains_note(merged: &[String]) -> Option<VerificationNote> {
    let first = merged.first()?;
    let shape = MergedClockShape::of(merged);
    let what = if merged.len() > 1 {
        format!("{} clock domains merged onto one clock", merged.len())
    } else if first.contains(", derived") {
        // Roadmap B2 — one domain, on a derived clock.
        "a derived clock merged onto the model's clock".to_string()
    } else {
        // mununu#1148 — one domain, on a clock the design holds no driver for; the
        // `clock-rooted-at-black-box` / `clock-undriven` note beside this one names it.
        "a clock with no driver in the lifted design merged onto the model's clock".to_string()
    };
    Some(VerificationNote {
        kind: crate::adapter::lift_decisions::CLOCK_DOMAINS_MERGED.into(),
        level: NoteLevel::SoundnessCaveat,
        summary: format!(
            "lift: {what} — the model ticks every clock on every step: {}.",
            shape.in_short()
        ),
        detail: format!(
            "`--merge-clock-domains` lifted the design onto the model's one implicit clock, \
             so every clock in the list ticks on every step. {}",
            shape.worth()
        ),
        items: merged.to_vec(),
        property: None,
    })
}

/// mununu#1262 — the `merged-clock-transfer` note beside the caveat: the class of the merge as
/// one item, so a program branches on a value and not on the caveat's prose. `None` when nothing
/// was merged. Info, not a second caveat: it withdraws nothing the caveat does not, and the notes
/// that defer to the caveats of a report name the caveat once. Its text names the value and says
/// nothing of its own about what a verdict is worth: that sentence has one home, the caveat
/// (`x1332_every_transfer_sentence_is_in_a_note_that_defers_to_the_caveats`).
pub(crate) fn merged_clock_transfer_note(merged: &[String]) -> Option<VerificationNote> {
    if merged.is_empty() {
        return None;
    }
    let transfers = MergedClockShape::of(merged).transfers();
    Some(VerificationNote {
        kind: crate::adapter::lift_decisions::MERGED_CLOCK_TRANSFER.into(),
        level: NoteLevel::Info,
        summary: format!(
            "lift: what a verdict on the merged clocks says of the design: `{transfers}`."
        ),
        detail: format!(
            "The class of the `clock-domains-merged` caveat of this report as one value, the \
             entry of `items`: {}. The caveat says in words what the value means for the \
             verdicts of this report; a program branches on the value.",
            crate::adapter::lift_decisions::MERGED_CLOCK_TRANSFERS
                .map(|v| format!("`{v}`"))
                .join(", ")
        ),
        items: vec![transfers.to_string()],
        property: None,
    })
}

/// The caveat of a merge and its class, in that order: the two notes every report carries for
/// `--merge-clock-domains`, from the domain descriptions a report keeps. Empty when nothing was
/// merged. The one place the pair is built (mununu#1262), so no verb carries one without the
/// other.
pub(crate) fn merged_clock_notes(merged: &[String]) -> Vec<VerificationNote> {
    merged_clock_domains_note(merged)
        .into_iter()
        .chain(merged_clock_transfer_note(merged))
        .collect()
}

/// mununu#1181 — everything a report must say about the clocks of a lift that went through:
/// the `clock-domains-merged` caveat, then one note per clock the lifted design holds no driver
/// for ([`clock_root_notes`]). Empty for a design with one domain on a clock the model can
/// follow. Every verb that can lift under `--merge-clock-domains` puts these in its report:
/// `sv verify-auto` in `notes` (the caveat through `diagnostics.merged_clock_domains`), the
/// other verbs in `lift_notes`. The policy test
/// `every_lift_that_can_merge_clock_domains_reports_them` lists the callers.
pub(crate) fn lift_clock_notes(
    domains: &[crate::adapter::yosys::ClockDomain],
) -> Vec<VerificationNote> {
    merged_clock_notes(&merged_clock_domain_descriptions(domains))
        .into_iter()
        .chain(clock_root_notes(domains))
        .collect()
}

/// What `sv verify-auto`'s `control-slice` note claims for a cut when the lift has no clock
/// note. `build_notes` leaves it out under one, and a test asks which by this constant.
pub(crate) const CUT_HOLDS_TRANSFERS: &str = "Because freeing a net only ADDS transitions, for a \
    SAFETY / universal property a definite HOLDS transfers to the concrete RTL (safety + \
    over-approx = sound).";

/// The notes of `sv verify-auto` whose text says what a definite verdict, or a counterexample,
/// is worth for the design: "a definite verdict transfers to the RTL", "a definite HOLDS or
/// VIOLATED transfers to the concrete RTL", "it is a run of the design as written". Each is true
/// of the lifted model. Under a soundness caveat (a merged clock, a cut point, a black-boxed
/// module, a dropped assume, a contradiction between engines) the model is not the design, and
/// [`defer_transfer_claims_to_the_caveats`] ends each with a pointer at the caveats. A new note
/// that carries such a sentence is added here; `x1332_every_transfer_sentence_is_in_a_note_that_defers_to_the_caveats`
/// reads the source and fails on one that is not (mununu#1202, mununu#1332).
pub(crate) const TRANSFER_CLAIMING_NOTES: &[&str] = &[
    "coverage-summary",
    "abstraction-posture",
    "exact-skip-rescue",
    "violated-from-free-start",
    "verdict-over-x",
];

/// How the pointer starts; [`defer_transfer_claims_to_the_caveats`] strips an earlier one at it
/// before writing the current one, so a note re-built or re-pointed carries exactly one.
pub(crate) const TRANSFER_CLAIM_DEFERRED: &str =
    " That is a statement about the lifted model: what a verdict says of the design is in the ";

/// mununu#1202, mununu#1332 — every note of [`TRANSFER_CLAIMING_NOTES`] in `notes` ends by
/// naming the notes at [`NoteLevel::SoundnessCaveat`] beside it, in their order, and carries no
/// pointer when there is none. Pure over the list; idempotent, and a later call with more
/// caveats replaces the pointer. Called as the last step of every path that assembles the notes
/// of a report: [`build_notes`], the coverage and posture refreshes of a merged report, the end
/// of the portfolio merge and of the single-engine run — the rescue notes, the dropped-assume
/// caveat and the portfolio alarm join the list after `build_notes`, which is why #1202's
/// pointer, written inside it, never reached the `exact-skip-rescue` note.
pub(crate) fn defer_transfer_claims_to_the_caveats(notes: &mut [VerificationNote]) {
    let mut caveats: Vec<&str> = Vec::new();
    for n in notes.iter() {
        if n.level == NoteLevel::SoundnessCaveat && !caveats.contains(&n.kind.as_str()) {
            caveats.push(n.kind.as_str());
        }
    }
    let pointer = match caveats.as_slice() {
        [] => String::new(),
        [one] => format!("{TRANSFER_CLAIM_DEFERRED}`{one}` caveat of this report."),
        [init @ .., last] => {
            let named: Vec<String> = init.iter().map(|k| format!("`{k}`")).collect();
            format!(
                "{TRANSFER_CLAIM_DEFERRED}{} and `{last}` caveats of this report.",
                named.join(", ")
            )
        }
    };
    for note in notes
        .iter_mut()
        .filter(|n| TRANSFER_CLAIMING_NOTES.contains(&n.kind.as_str()))
    {
        if let Some(at) = note.detail.find(TRANSFER_CLAIM_DEFERRED) {
            note.detail.truncate(at);
        }
        note.detail.push_str(&pointer);
    }
}

/// What `sv verify-auto` may conclude over the `x` constants of a design (the detail of its
/// `x-read-as-free` note; the other verbs have `LiftReader::on_an_x_value`).
const ON_AN_X_VALUE: &str = "A HOLDS of an assertion is for every value they take. A VIOLATED of \
     one, or a cover that is reached, may need one of them at a particular value: each such row \
     has a `verdict-over-x` note.";

pub(super) fn build_notes(
    report: &AutoVerifyReport,
    must_edge_posture: &str,
    applied_config_values: &[(String, u64)],
    applied_params: &[(String, String)],
    counter_bounds: &[String],
    cutpoint_signals: &[String],
    posture: &NotePosture,
) -> Vec<VerificationNote> {
    let d = &report.diagnostics;
    let mut notes = Vec::new();

    // Coverage summary (Info) — the honest at-a-glance tally.
    notes.push(coverage_summary_note(report));

    notes.extend(merged_clock_notes(&d.merged_clock_domains));
    // The lift re-ran its yosys script (Info). The note is the one every other `sv` verb puts in
    // its `lift_notes` (mununu#1189).
    notes.extend(
        d.lift_retry
            .as_deref()
            .map(crate::adapter::lift_decisions::lift_retry_note),
    );
    // The `x` constants of the design (ScopeCaveat, mununu#1216): the note every other `sv`
    // verb puts in its `lift_notes`, with this verb's own conclusion.
    notes.extend(
        d.x_constants
            .as_ref()
            .map(|x| crate::adapter::lift_decisions::x_free_note(x, ON_AN_X_VALUE)),
    );
    // mununu#1315 — the free cells the pass removed or could not settle (Info): a reader who
    // sees fewer `x` constants than the design writes learns why, and what to set.
    notes.extend(
        d.dead_free_cells
            .as_ref()
            .and_then(crate::adapter::btor2::dead_free_cells::note),
    );
    // mununu#1338 — the unpacked arrays whose accesses past the end are now a free read or a
    // dropped write (Info): why the `x` count has a cell per such read, and what a write past
    // the end does in the model.
    notes.extend(
        d.memory_range
            .as_ref()
            .and_then(crate::adapter::btor2::memory_range::note),
    );

    // Config concretization (ScopeCaveat) — H.J.b; present only when the user
    // pinned config inputs to constants.
    if !applied_config_values.is_empty() {
        notes.push(VerificationNote {
            kind: "config-concretization".into(),
            level: NoteLevel::ScopeCaveat,
            summary: format!(
                "{} config input(s) pinned to constants — verdicts hold for THESE values, not all configurations.",
                applied_config_values.len()
            ),
            detail: "A wide config input (e.g. a timer threshold) was fixed to a representative \
                     constant so comparisons against it become decidable. The verdicts below are \
                     therefore scoped to this configuration; a different config value could change \
                     them. Re-run with other values to cover more of the configuration space."
                .into(),
            items: applied_config_values
                .iter()
                .map(|(sig, v)| format!("{sig}={v}"))
                .collect(),
            property: None,
        });
    }

    // mununu#1214 — the sources the lift read another text for (ScopeCaveat). The note is the
    // one every other `sv` verb puts in its `lift_notes`.
    if !d.replaced_sources.is_empty() {
        notes.push(crate::adapter::lift_decisions::lift_override_note(
            &d.replaced_sources,
        ));
    }

    // Parameter overrides (ScopeCaveat) — present only when the user passed `--param` /
    // `params`. The note is the one every other `sv` verb puts in its `lift_notes`
    // (mununu#1189).
    if !applied_params.is_empty() {
        notes.push(crate::adapter::lift_decisions::parameter_override_note(
            applied_params,
        ));
    }

    // Control-slice cut points (ScopeCaveat) — present only when the user cut nets
    // to free `$anyseq` inputs in the lift. This is an OVER-APPROXIMATION: it adds
    // transitions, so a definite HOLDS is sound but a definite VIOLATED may be
    // spurious unless it is guard-independent (the orphaned-FSM-state case).
    if !cutpoint_signals.is_empty() {
        // T3 (property-class honesty, 2026-07-23) — a cutpoint is a PLAIN over-approximation
        // (it adds transitions). That is sound-transferring for a definite HOLDS on a SAFETY /
        // universal property, but NOT for an ALTERNATING fixpoint (νμ recoverability `AG EF`),
        // which collapses under a plain over- or under-approximation (CLAUDE.md soundness table;
        // Bruns–Godefroid): a HOLDS on the cutpointed model does not automatically transfer to
        // the concrete RTL. Only append the νμ caveat when the report actually carries an
        // alternating property (a parse failure ⇒ conservatively omit — the base claim stays
        // accurate for the safety case).
        let has_alternating = report.properties.iter().any(|p| {
            crate::mu_calculus::parser::parse(&p.formula)
                .map(|f| f.alternation_depth() >= 2)
                .unwrap_or(false)
        });
        // mununu#1180, mununu#1189 — the claims below hold while the clocks of the model are
        // the design's. SOUNDNESS: a lift with a clock note (merged domains, or a clock the
        // lifted design holds no driver for, which a `--cutpoint` on a clock net is one way to
        // get) ticks every clock on every step, so the model lacks the runs of the design in
        // which they do not tick together. With freed nets on top it is neither an over- nor an
        // under-approximation, and the note then makes no transfer claim and names the clock
        // notes. Any clock note withdraws the claim: the rule and the names are
        // `lift_decisions`', shared with the other verbs' `control-slice` note.
        let clocks =
            crate::adapter::lift_decisions::clock_note_names(&clock_notes_of_report(report));
        let numu_caveat = if has_alternating {
            " ⚠ But for an ALTERNATING recoverability property (`AG EF good`, νμ) a HOLDS under this \
              cut is sound for the abstract (cutpointed) model ONLY — it does NOT automatically transfer \
              to the concrete RTL, because alternating fixpoints collapse under a plain over-approximation. \
              Decide those on the un-cutpointed cone (raise the bit cap or pin the freed inputs) rather \
              than trusting the cut."
        } else {
            ""
        };
        let conclusion = if clocks.is_empty() {
            format!(
                "{CUT_HOLDS_TRANSFERS}{numu_caveat} A definite VIOLATED is sound only when the \
                 counterexample is guard-independent — the canonical case being an ORPHANED FSM \
                 state (in-degree 0), which no freed guard can make reachable, so `AG EF \
                 <orphaned-state>` stays soundly VIOLATED. Treat any other VIOLATED under cut \
                 points as possibly spurious and re-check without the cut."
            )
        } else {
            format!(
                "On its own, freeing a net only ADDS transitions. But the clocks of this model \
                 are not the design's ({}): it ticks every clock on every step, so it lacks the \
                 runs of the design in which they do not tick together. The model has runs the \
                 design lacks and lacks runs the design has, and no verdict under these cut \
                 points transfers to the concrete RTL on its own. Re-check without the cut \
                 points to take this note out of the report; the clock notes say what the \
                 clocks alone allow.",
                clocks.join(", ")
            )
        };
        notes.push(VerificationNote {
            kind: crate::adapter::lift_decisions::CONTROL_SLICE.into(),
            // mununu#1219 — a soundness caveat like `blackbox-cut`: both leave nets free, and
            // a consumer that gates on the level must not read a verdict under a cut as one
            // about the design.
            level: NoteLevel::SoundnessCaveat,
            summary: if clocks.is_empty() {
                format!(
                    "{} net(s) cut to free inputs (control-slice) — an over-approximation of \
                     the design.",
                    cutpoint_signals.len()
                )
            } else {
                format!(
                    "{} net(s) cut to free inputs (control-slice) — with the clock notes of \
                     this lift, not an over-approximation of the design.",
                    cutpoint_signals.len()
                )
            },
            detail: format!(
                "Each listed net was replaced by a free `$anyseq` input (Yosys `cutpoint`), so \
                 its datapath fanin drops out of the cone (this is what lets `exact-symbolic` \
                 fit a wide control FSM). {conclusion}"
            ),
            items: cutpoint_signals.to_vec(),
            property: None,
        });
    }

    // Counter-bound seeding (Info) — H.H; present only when a bound `X <= K` was
    // seeded (user-supplied or config-inferred). A HOLDS it unlocks is PROVEN (the
    // bound is a sound partition the SMT must-edges verify), so no scope caveat
    // beyond the config-concretization one above.
    if !counter_bounds.is_empty() {
        notes.push(VerificationNote {
            kind: "counter-bound".into(),
            level: NoteLevel::Info,
            summary: format!(
                "{} counter-bound predicate(s) seeded to refine monotonicity properties.",
                counter_bounds.len()
            ),
            detail: "A monotonicity/increment property over a counter (`cnt_q >= $past(cnt_q)`) is \
                     ⊥ only because the abstraction admits the 32-bit wraparound. Seeding an upper \
                     bound `X <= K` PARTITIONS the state space (it does not assume the bound — the \
                     must-edges verify the reachable cubes stay bounded), excluding the wraparound \
                     state so the verdict can become definite. Sound regardless of K: a wrong bound \
                     only leaves the property at ⊥, never mis-verdicts. (config-inferred) bounds come \
                     from a counter's comparison against a pinned config threshold; (user-supplied) \
                     from --counter-bound on `sv verify-auto` or the request's \
                     `counter_bounds`."
                .into(),
            items: counter_bounds.to_vec(),
            property: None,
        });
    }

    // Abstraction posture — A.3: honest about the may-relation actually used.
    let by_the_portfolio = report
        .properties
        .iter()
        .filter(|p| p.decided_by.as_deref() == Some("reach-rescue"))
        .count();
    match posture {
        // mununu#1235 — no model, so no posture: say the design was not lifted, and what a
        // reader must not conclude from this report.
        NotePosture::NotLifted => notes.push(VerificationNote {
            kind: "design-not-lifted".into(),
            level: NoteLevel::ScopeCaveat,
            summary: "The design was not lifted: there is no property to check.".into(),
            detail: "The run found no assertion it could turn into a property and stopped \
                     before building a model. Nothing here says the design lifts: its clock \
                     domains, the modules with no body, the parameters and every refusal of \
                     the lift were not reached, and there is no register count. To see what \
                     the lift says about this design, run `sv lint` on it, or add an assertion."
                .into(),
            items: Vec::new(),
            property: None,
        }),
        // mununu#1487 — a row the reachability portfolio decided before the exact engine ran is
        // not that engine's: the posture is the same (the whole state, no abstraction), the
        // engine is not.
        NotePosture::Exact if by_the_portfolio > 0 => notes.push(VerificationNote {
            kind: "abstraction-posture".into(),
            level: NoteLevel::Info,
            summary: format!(
                "No abstraction: every verdict is over the whole state of the model. The \
                 reachability portfolio decided {by_the_portfolio} of {} properties; the \
                 exact-symbolic engine is asked for the rest.",
                report.properties.len()
            ),
            detail: "The reachability portfolio (IC3, bounded model checking and the other \
                     engines each row names) and the exact-symbolic engine both decide on the \
                     bit-exact model, so a definite HOLDS or VIOLATED transfers to the concrete \
                     RTL. A property left ⊥ is one that no engine decided within its budget, \
                     never an effect of an abstraction."
                .into(),
            items: Vec::new(),
            property: None,
        }),
        NotePosture::Exact => notes.push(VerificationNote {
            kind: "abstraction-posture".into(),
            level: NoteLevel::Info,
            summary: "Exact-symbolic model checking — no abstraction, so a definite verdict is sound and there is no ⊥."
                .into(),
            detail: "Each property is decided over the full bit-blasted state space by ROBDD \
                     fixpoint; a definite HOLDS or VIOLATED transfers to the concrete RTL, and no \
                     property is left ⊥ (the predicate abstraction that would produce ⊥ is not used)."
                .into(),
            items: Vec::new(),
            property: None,
        }),
        NotePosture::Cube => {
            notes.push(VerificationNote {
                kind: "abstraction-posture".into(),
                level: NoteLevel::Info,
                summary: "KMTS may-over-approximation — a definite HOLDS on a safety property is sound."
                    .into(),
                detail: format!(
                    "The may-relation over-approximates the concrete transitions (SMT all-pairs), so \
                     a definite HOLDS transfers to the concrete RTL (safety + over-approximation = \
                     sound); a definite VIOLATED is a real reachable counterexample class. Must-edge \
                     inference: {}.",
                    must_edge_posture,
                ),
                items: Vec::new(),
                property: None,
            });
        }
    }

    // Reset gating (Info).
    if !d.gated_resets.is_empty() {
        // mununu#1339 — the pins are the declared resets, never read off the design or a
        // `disable iff`; a disable stays in its formula.
        notes.push(VerificationNote {
            kind: "reset-gating".into(),
            level: NoteLevel::Info,
            summary: format!("{} reset(s) pinned inactive.", d.gated_resets.len()),
            detail: "Each declared reset (`--reset`, API `resets`) is pinned to its inactive \
                     value, so the design is verified while out of reset, from the state \
                     the reset leaves (the standard formal reset discipline). Only the \
                     declared resets are held: nothing is inferred from the design, and no \
                     signal is pinned because a `disable iff` names it. A `disable iff` \
                     stays in its property as a guard at every cycle; where it reads a \
                     pinned reset the formula shows that reset's value (`true` / `false`). \
                     A run that declares no reset leaves every input free."
                .into(),
            items: d.gated_resets.clone(),
            property: None,
        });
    }

    // Flop stubs (Info). The note is the one `sv plan` and `sv mutate` put in their
    // `lift_notes` (mununu#1189).
    if !d.auto_provided_stubs.is_empty() {
        notes.push(crate::adapter::lift_decisions::flop_stub_note(
            &d.auto_provided_stubs,
        ));
    }

    // Black-boxed / cut modules (SoundnessCaveat).
    if !d.blackboxed_modules.is_empty() {
        notes.push(VerificationNote {
            kind: crate::adapter::lift_decisions::BLACKBOX_CUT.into(),
            level: NoteLevel::SoundnessCaveat,
            summary: format!(
                "{} module(s) cut (no body) — state behind them is not modeled.",
                d.blackboxed_modules.len()
            ),
            detail: "Registers driven by a cut module become free inputs, so properties over them \
                     are SKIPPED (never given a verdict), not verified. Provide the missing module \
                     source(s) to model that state."
                .into(),
            items: d.blackboxed_modules.clone(),
            property: None,
        });
    }

    // mununu#599 — the note form of each `vacuity` field, derived from the field.
    {
        let mut carrier = AutoVerifyReport {
            properties: report.properties.clone(),
            ..Default::default()
        };
        refresh_vacuity_notes(&mut carrier);
        notes.extend(carrier.notes);
    }

    // mununu#821 — this rebuild regenerates the MODEL-level notes from the diagnostics and the
    // `vacuity` fields; a note a verdict pass pushed on the way here is KEPT: `witness-unavailable`
    // (mununu#803 — the main loop's exact-witness miss and the safety-witness post-pass),
    // `expression-leaf-unresolved` (mununu#717), `engine-isolation` (mununu#543),
    // `array-atom-unsupported` (mununu#518), the `antecedent-*` notes of the fault posture. Only a
    // stale copy of a kind regenerated above is dropped (`vacuous-guarantee` belongs to the carrier).
    // Before this the assignment `report.notes = build_notes(..)` discarded every one of them, so
    // a VIOLATED annotation whose witness monitor declined shipped with no path and no reason.
    let kept: Vec<VerificationNote> = {
        let regenerated: std::collections::HashSet<&str> =
            notes.iter().map(|n| n.kind.as_str()).collect();
        report
            .notes
            .iter()
            .filter(|n| n.kind != "vacuous-guarantee" && !regenerated.contains(n.kind.as_str()))
            .cloned()
            .collect()
    };
    notes.extend(kept);

    // mununu#1202, mununu#1332 — the notes that say what a verdict is worth defer to the
    // soundness caveats beside them (the merged clocks, a cut point, a black box, …). The
    // single-engine run and the portfolio merge call this again once the late notes are in.
    defer_transfer_claims_to_the_caveats(&mut notes);
    notes
}

/// H.5-GR1 — the provenance note for an [`AnnotationScan`]: how many
/// `@mununu_guarantee` properties were merged, which `@mununu_assume` bodies were
/// seen, and the lines that were not read. Each property among them is also a `skipped` row of
/// the report, and each assumption is in `assumptions.unapplied` (mununu#1525).
/// `None` when the source carried no `@mununu` property annotations.
pub(super) fn annotation_note(scan: &AnnotationScan) -> Option<VerificationNote> {
    if scan.guarantees.is_empty()
        && scan.assumes.is_empty()
        && scan.fairness_assumes.is_empty()
        && scan.unapplied_assumes.is_empty()
        && scan.skipped.is_empty()
    {
        return None;
    }
    let mut items = Vec::new();
    for g in &scan.guarantees {
        match scan.template_forms.iter().find(|(n, _)| *n == g.name) {
            Some((_, form)) => items.push(format!("template {}: {form}", g.name)),
            None => items.push(format!("guarantee {}: {}", g.name, g.formula)),
        }
    }
    for a in &scan.assumes {
        items.push(format!("assume: {a}"));
    }
    for a in &scan.fairness_assumes {
        // mununu#1073 — written at scan time, before any member runs: it states what the
        // assumption binds, not that it was applied. The row's `fair-cycle-rescue` note (or its
        // `violation-without-fairness` reason) says what happened.
        items.push(format!(
            "assume: {} — binds response-shape rows `AG(a → AF b)`, decided under it by the \
             fair-cycle l2s (mununu#477)",
            render_fairness_atom(a)
        ));
    }
    for s in &scan.skipped {
        items.push(format!("skipped: {s}"));
    }
    Some(VerificationNote {
        kind: "annotation-properties".into(),
        level: if scan.skipped.is_empty() {
            NoteLevel::Info
        } else {
            NoteLevel::ScopeCaveat
        },
        summary: format!(
            "{} `@mununu_guarantee` propert{} verified alongside the design's SVA{}.",
            scan.guarantees.len(),
            if scan.guarantees.len() == 1 {
                "y"
            } else {
                "ies"
            },
            if scan.skipped.is_empty() {
                String::new()
            } else {
                format!("; {} unparsable, skipped", scan.skipped.len())
            }
        ),
        detail:
            "`@mununu_guarantee <mu-calculus>` / `@mununu_assume <body>` annotations carry the \
                 mununu-exclusive properties an author adds beyond the design's own SVA (e.g. \
                 assume-guarantee liveness the SVA fragment cannot express). Guarantee bodies \
                 are mu-calculus formulas parsed by the same parser as the translated SVA and \
                 verified through the same pipeline. `@mununu_assume <signal> = <value>` \
                 ties nothing by itself: `--pin <signal>=<value>` on `sv verify-auto` does. A \
                 temporal `GF <REG op VALUE>` fairness assume is auto-applied for \
                 response-shape guarantees (`AG(a → AF b)`) via the Emerson–Lei fair-cycle l2s \
                 (mununu#477 Option B) — each `GF` assume adds a `fair_seen` monitor latch, \
                 and a `holds` verdict under fairness means the guarantee holds against every \
                 environment schedule satisfying the assumption infinitely often. For \
                 assumptions that do not fit `GF <REG op VALUE>` — a state predicate, a \
                 non-response guarantee shape, or a multi-guarantee-coupled fairness — the \
                 assume is not applied and is listed in the run's assumptions; use `--fairness` on `btor2 verify-liveness` over \
                 the emitted BTOR2, or model in CTXDSL where the GR(1) game engine \
                 `(⋀ GF envᵢ) → (⋀ GF sysⱼ)` discharges multi-pair assume-guarantee liveness \
                 directly."
                .into(),
        items,
        property: None,
    })
}

/// mununu#939 — why the run would not execute this row, or `None` when it would: resumed from the
/// breadcrumb (the run skips it), in the skip set, or not selected by `only_rows` — the run's own
/// predicates, in its order.
pub(crate) fn row_not_run_reason(
    name: &str,
    label: Option<&String>,
    only_rows: Option<&std::collections::HashSet<String>>,
    skip_rows: &std::collections::HashSet<String>,
    resumed: &std::collections::BTreeMap<String, crate::adapter::resume::ResumedVerdict>,
) -> Option<String> {
    if let Some(rv) = resumed.get(name) {
        return Some(format!(
            "resumed from the breadcrumb ({}); not re-run",
            rv.outcome.label()
        ));
    }
    if skip_rows.contains(name) {
        return Some("in the run's skip set; not attempted".to_string());
    }
    (!row_selected(only_rows, name, label))
        .then(|| "not selected by MUNUNU_VERIFY_AUTO_ONLY_ROWS; not attempted".to_string())
}

/// Why a property's residual outcome is `⊥`. mununu#492 Part B, extended by mununu#553.
///
/// **Carried as a FIELD on [`PropertyVerdict`], not only as a note** — and the distinction is the
/// whole point. A consumer that does not know about a field cannot silently filter it out; a
/// consumer that does not know about a note routinely does. This has existed as a
/// `bottom-reason` NOTE since mununu#492, and the consumer's formal lane discarded notes wholesale, so
/// it never reached the one reader it was written for — while the engine's own abstention string
/// was being dropped in [`merge_portfolio_reports`] under *"Errors contribute nothing."*
///
/// Measured cost of that pair: a consumer's red lane, an hour spent trying budget knobs blind in
/// the wrong order, and two hypotheses refuted — neither of them from the `⊥` itself.
///
/// No longer `Copy`: [`Self::EngineDidNotComplete`] carries the engine's verbatim message.
/// mununu#1121 — the one remedy for an init-less register that exists on `sv verify-auto`
/// (`docs/policies/failure-paths.md` Rule 5). The verb takes no sidecar and no `init` key; the
/// value has to come from the RTL, and the values a reset branch gives are the ones a declared
/// reset recovers (mununu#578).
pub(super) const INIT_REMEDY: &str = "To decide this property, give those registers a reset value in the \
     RTL (a reset branch, or a declaration initializer) and declare the reset that gives it \
     (`--reset SIGNAL=low|high`, API `resets`). `sv verify-auto` cannot \
     take an initial value from the command line or the request today: a mununu limitation.";

impl super::verify_auto::TrapStep {
    /// What the trap-certificate step did, for the row's reason.
    fn one_line(&self) -> String {
        match self {
            Self::Withheld { leaves } => format!(
                "the search was not run, because the target register's cone reads {} free \
                 leaf(s) ({}) — an undriven net, a cut point or a black-boxed output — and a \
                 path into a trap could be one the real driver never takes. Vendor the module, \
                 drop the cut point or provide the driver, and the search runs",
                leaves.len(),
                named_registers(leaves)
            ),
            Self::NoneCertified { tried } => format!(
                "the search tried {tried} candidate value(s) of the target's register and none \
                 is a reachable set closed under every transition (the \
                 `trap-certificate-search` note lists each)"
            ),
            Self::NoCandidate => {
                "the search found no candidate value of the target's register to try".to_string()
            }
        }
    }
}

impl super::verify_auto::LadderStep {
    /// What the recoverability ladder returned, for the row's reason.
    fn one_line(&self) -> String {
        match self {
            Self::Abstained { rung, obstacle } => {
                format!("returned no verdict (`{rung}`): {obstacle}.")
            }
            Self::Failed { error } => format!("stopped on an error: {error}."),
        }
    }
}

impl super::verify_auto::NoRescue {
    /// Why no step of the re-plan searched on the row, for the row's reason.
    fn one_line(&self) -> String {
        match self {
            Self::SwitchedOff => "the run switched the re-plan off (`--no-rescue` on `sv verify-auto`, API \
                                  `rescue: false`), so the row stands as the first pass left it. Run \
                                  without that option and the step for this property's class runs"
                .to_string(),
            Self::ShapeNotTaken { takes } => format!(
                "no step of the re-plan takes a property of this shape: {takes}. More time will \
                 not help. Write the property in a form a step takes if it can be; otherwise \
                 this is a mununu limitation and nothing in the design changes it"
            ),
            Self::Declined { step, why } => format!(
                "the {step} takes this property's shape and could not be set up on this design: \
                 {why}. More time will not help. An atom has to compare a register, a port or \
                 an input the model has; one already so that still declines is a mununu \
                 limitation — please report the property"
            ),
        }
    }
}

impl BottomReason {
    /// One-line rendering for the CLI, carrying the budget name where there is one.
    pub fn one_line(&self) -> String {
        match self {
            Self::SafetyShapeNotReducible => format!(
                "safety-shape-not-reducible — the property's shape is outside the forms the \
                 rescue lane decides ({}). {}",
                crate::adapter::reach_rescue::accepted_safety_shapes(),
                crate::adapter::reach_rescue::SHAPE_REMEDY
            ),
            Self::NoStateModelNonSafety => "no-state-model-non-safety — the design has zero \
                                            state registers; a modelling issue, not an engine cap"
                .to_string(),
            Self::UnclassifiedBottom => "unclassified — cause not established; do NOT read as \
                                         distinct-from-abstain"
                .to_string(),
            Self::EngineDidNotComplete { engine, detail } => {
                format!("engine `{engine}` did not complete on this design: {detail}")
            }
            Self::EngineContradiction { detail } => format!(
                "SOUNDNESS ALARM — portfolio engines returned CONTRADICTING definite verdicts \
                 ({detail}); one engine is unsound on this design. A bigger budget cannot help \
                 and retrying is the wrong response."
            ),
            Self::EngineCrashed { detail } => {
                format!("the engine process CRASHED (not an abstention): {detail}")
            }
            Self::BudgetExpired => "a WALL-CLOCK budget expired — retrying with more time is the \
                 right response here (MUNUNU_PROPERTY_BUDGET_MS for the property as a whole, \
                 MUNUNU_RESCUE_SLICE_MS for the ⊥ re-plan's per-step slice, \
                 MUNUNU_VERIFY_BUDGET_MS for the whole run). HOST-DEPENDENT: the same command on \
                 a quieter or faster machine may DECIDE this property, so treat a gate failure \
                 here as a configuration result, not a verdict about the design"
                .to_string(),
            Self::MemoryCeilingExceeded => "the process-RSS ceiling was exceeded \
                 (MUNUNU_MAX_PROCESS_MEMORY_BYTES) — retrying with more TIME cannot help; more \
                 memory, a smaller cone, or a lower engine tier can. Host-dependent without a \
                 clock: RSS varies with allocator state and neighbouring processes"
                .to_string(),
            Self::ViolationOverFreeLeaves { leaves } => format!(
                "the violation was found on a model FREER than the RTL: the property's cone reads \
                 {} undriven net(s) ({}) — an unconnected wire or the output of a module \
                 missing from the source set, free at every cycle. The trace is kept as a MAY-trace: the real \
                 driver may never produce the values it needs, so the violation is withheld \
                 rather than reported. Vendor the missing module or provide the driver to decide \
                 this property; a HOLDS over the same model would have transferred.",
                leaves.len(),
                leaves.join(", ")
            ),
            Self::ViolationOverClockAsData { clocks } => format!(
                "the violation was found on a model that reads {} clock net(s) ({}) as DATA — a \
                 latch enabled by a clock level, or other logic on the clock: the model treats \
                 that read as a free input, not as the clock the flops fire on, so the trace may \
                 need a clock value between edges the hardware never shows. The trace is kept as \
                 a MAY-trace and the violation is withheld rather than reported. A HOLDS over the \
                 same model would have transferred (mununu#1030).",
                clocks.len(),
                clocks.join(", ")
            ),
            Self::ExistentialHoldsOverFreeLeaves { leaves } => format!(
                "the target was reached on a model FREER than the RTL: the property's cone reads \
                 {} undriven net(s) ({}) — an unconnected wire or the output of a module missing \
                 from the source set, free at every cycle — so the run that reaches it may be one \
                 the real driver never produces, and the existential or branching HOLDS (a cover, \
                 an EF, an AG EF) is withheld rather than reported. Vendor the missing module or \
                 provide the driver to decide this property; a universal HOLDS or an existential \
                 refutation over the same model would have transferred.",
                leaves.len(),
                leaves.join(", ")
            ),
            Self::ExistentialHoldsOverClockAsData { clocks } => format!(
                "the target was reached on a model that reads {} clock net(s) ({}) as DATA — a \
                 latch enabled by a clock level, or other logic on the clock: the model treats \
                 that read as a free input, so the run that reaches the target may need a clock \
                 value between edges the hardware never shows, and the existential or branching \
                 HOLDS (a cover, an EF, an AG EF) is withheld rather than reported. Write the \
                 target over registers the clock-level logic does not feed, or model the latch \
                 as a clock enable; a universal HOLDS or an existential refutation over the same \
                 model would have transferred.",
                clocks.len(),
                clocks.join(", ")
            ),
            Self::ViolationWithoutFairness { assumptions } => format!(
                "the violation was found by a member that does not carry the run's fairness \
                 assumption(s) ({}), and the fair-cycle route did not decide the row under them \
                 — its monitor could not bind an atom, or it returned no verdict in its slice. \
                 The counterexample may be a schedule the assumption forbids, so the violation \
                 is withheld rather than reported. Fairness atoms must be single register \
                 comparisons; `--fairness` on `sv verify-liveness` decides one response \
                 directly (mununu#1073).",
                assumptions.join(" && ")
            ),
            Self::RecoverabilityNotDecided { trap, ladder } => format!(
                "the recoverability property (`AG EF`) was not decided. No trap certificate \
                 refuted it: {}. The recoverability check then {}",
                trap.one_line(),
                ladder.one_line()
            ),
            Self::RescueNotRun { cause } => {
                format!(
                    "no step of the re-plan searched on this row — {}",
                    cause.one_line()
                )
            }
            Self::UnestablishedInitialCubes {
                free_dimensions,
                cap,
                registers,
            } => format!(
                "the property's predicates have {free_dimensions} FREE initial dimensions (free \
                 inputs, and predicates over {} register(s) with no `init` line: {}), past \
                 the {cap} the cube path enumerates — so its initial cube set was not read and \
                 nothing was decided. An init-less register is FREE at cycle 0 on every engine \
                 (mununu#579). {}",
                registers.len(),
                named_registers(registers),
                INIT_REMEDY
            ),
            Self::ViolationAtUnestablishedInitialCubes {
                cubes,
                host_dependent,
            } => format!(
                "the violation was read ONLY at {} initial cube(s) the cycle-0 filter kept \
                 without a cycle-0 state proved to inhabit them ({}). A cube is dropped on a \
                 proven `Unsat` only — the right direction for a HOLDS, the wrong one for a \
                 VIOLATED: the design may never occupy such a cube at cycle 0 — so the \
                 violation is withheld rather than reported (mununu#1085). {}",
                cubes.len(),
                cubes.join("; "),
                if *host_dependent {
                    "At least one doubt is a clock or a resource bound: a re-run with more of it \
                     may decide this property (each cube above names its own remedy)."
                } else {
                    "No doubt is a clock: a re-run cannot help; each cube above names its own \
                     remedy, or decide the row with another engine."
                }
            ),
            Self::ReportSelfContradiction { detail } => format!(
                "🔴 SOUNDNESS ALARM — this report contradicts ITSELF: {detail}. The two verdicts \
                 cannot both be right, so BOTH are withheld. Retrying is actively wrong, and so is \
                 believing whichever one looks more plausible: mununu#577 taught that expensively, \
                 where the half that looked broken was the correct one. Escalate this rather than \
                 re-running it."
            ),
            Self::VacuousAntecedent { detail }
            | Self::NeverCheckedDisableIff { detail }
            | Self::HeldInReset { detail } => {
                format!(
                    "the engines answered HOLDS, and it is withheld: {detail} Re-running \
                     cannot change it."
                )
            }
            // The detail says which answer: a VIOLATED that rests on the excluded part of
            // the runs is withheld too (mununu#1449, the second ruling of 2026-12-30).
            Self::ContradictoryAssumptions { detail } => {
                format!("the engines' answer is withheld: {detail} Re-running cannot change it.")
            }
            Self::NotAttempted => {
                "never attempted — filtered out before any engine ran".to_string()
            }
        }
    }
}

/// mununu#492 Part B — the per-property provenance note that names a residual
/// ⊥'s classification so a consumer's gate can act on the distinction.
pub(super) fn bottom_reason_note(name: &str, reason: BottomReason) -> VerificationNote {
    let (summary, detail) = match reason {
        BottomReason::SafetyShapeNotReducible => (
            format!(
                "`{name}`: residual ⊥ classified as `safety-shape-not-reducible` — the \
                 rescue lane decides only the forms its detail lists, and this AG-safety \
                 property is in none of them (a register compared with another register, a \
                 leaf the monitor compiler rejects, or an outer shape that is not an `AG`). \
                 NOT the same as an engine resource abstain — a property-shape gap."
            ),
            format!(
                "The safety-rescue lane (mununu#492) decides {}. {} A downstream gate should \
                 NOT treat this ⊥ as interchangeable with an engine's resource abstain.",
                crate::adapter::reach_rescue::accepted_safety_shapes(),
                crate::adapter::reach_rescue::SHAPE_REMEDY
            ),
        ),
        BottomReason::NoStateModelNonSafety => (
            format!(
                "`{name}`: residual ⊥ classified as `no-state-model-non-safety` — the design \
                 has zero state registers AND this property is non-Safety (liveness / \
                 recoverability). On a stateless model, `AG EF good` is vacuously true (rule \
                 4) and `AG(a → AF b)` has no lasso to reduce; the ⊥ is a modelling issue, \
                 not an engine cap."
            ),
            "A purely combinational block has no reachable state trajectory beyond the \
             initial (empty-state) point, so non-Safety property classes are either \
             vacuously true (recoverability) or unfulfillable-by-shape (response-liveness's \
             l2s needs state to close a lasso). Either compose the block with an enclosing \
             stateful context (its scheduler / driver), or restrict the property set to \
             tier-1 safety invariants — which the compound-safety rescue (mununu#492) does \
             decide on stateless models."
                .into(),
        ),
        BottomReason::UnclassifiedBottom => (
            format!(
                "`{name}`: residual ⊥ was not classified by the mununu#492 diagnostic. Most \
                 commonly this is a resource abstain (bit-cap / node-budget / iteration / \
                 wall-clock) on the exact-symbolic or cube engine — check for a sibling \
                 `bit-cap` / `abstained on the …` note on the same property."
            ),
            "The bottom-reason classifier recognises three shapes (safety-shape-not-reducible, \
             no-state-model-non-safety, unclassified). Anything outside those falls back to \
             this note. It is NOT a claim about resource vs shape — just an honest 'this \
             classifier did not narrow it further', so the consumer looks at the engine-side \
             notes for the actionable answer."
                .into(),
        ),
        // mununu#553 — the case the sentence just above used to send readers hunting for.
        // That advice ("check for a sibling `abstained on the …` note") was unactionable: the
        // engine's abstention string was being DROPPED at the portfolio merge, so the sibling
        // note it pointed at did not exist. Now the reason arrives here verbatim.
        BottomReason::EngineDidNotComplete { engine, detail } => (
            format!(
                "`{name}`: ⊥ because engine `{engine}` did not complete on this design — \
                 {detail}"
            ),
            format!(
                "The abstention message above is the ENGINE'S OWN and names the budget it hit \
                 plus the numbers, so it is directly actionable — raise the named knob, or route \
                 the property elsewhere.\n\nRead the attribution precisely: `{engine}` failed \
                 over the WHOLE DESIGN, which is not a claim that THIS property caused the \
                 failure. What is claimed is that this property is ⊥ and the engine most likely \
                 to have decided it stopped for the stated reason. (Conflating those is the \
                 mununu#548 defect — a note describing one engine inherited by properties \
                 another engine decided.)\n\nAlso carried as the structured \
                 `bottom_reason` FIELD on the property, which a consumer cannot filter out by \
                 not knowing about it — a note can be, and was, for the reader this was written \
                 for."
            ),
        ),
        // Every variant added after mununu#553 renders from `one_line()`, which the compiler
        // forces to stay exhaustive. So a new variant cannot silently acquire an empty or
        // misleading note — the failure mode that let `unclassified-bottom` point readers at a
        // sibling note the merge had already discarded.
        other => (
            format!("`{name}`: ⊥ — {}", other.one_line()),
            format!(
                "Machine-readable as the `bottom_reason` FIELD on this property (tag `{}`), which \
                 a consumer cannot filter out by not knowing about it. Branch a gate on the TAG: \
                 `budget-expired` is the one case where retrying with more budget is right; \
                 `engine-contradiction` is a SOUNDNESS ALARM where retrying is actively wrong; \
                 `safety-shape-not-reducible` needs the property in one of the forms its note \
                 lists, not a bigger budget.",
                other.tag()
            ),
        ),
    };
    VerificationNote {
        kind: "bottom-reason".into(),
        level: NoteLevel::ScopeCaveat,
        summary,
        detail,
        items: Vec::new(),
        // mununu#548 O-2 — `bottom-reason` is THE per-property note, and the one whose join
        // matters: `drop_stale_bottom_reasons` removes it when another engine went on to decide the
        // property, and a missed match leaves a report saying `p` is ⊥ while also reporting it
        // HOLDS. That is the mununu#548 defect, so this is the site that must not rely on prose.
        property: Some(name.to_string()),
    }
}

/// P2.2a/b — **residual-register-aware** actionable Skip diagnostic (the `ModelFacts`
/// consumer). For each property STILL Skipped after the exact attempt, use `ModelFacts` to
/// check whether the exact engine bailed because the property's cone exceeds the bit cap
/// (`cone_bits > cap`); if so, attach a note naming the cone width and the cap.
///
/// The **key fact** (P2.2b, measure-first 2026-07-26) is the *residual* — the register bits
/// that remain even after pinning **every** in-cone free input
/// (`residual = cone_bits − Σ pinnable_input_widths`). This is what decides whether
/// `--pin` pinning can actually help:
///
/// - `residual ≤ cap` — **input-inflated** cone: pinning the in-cone inputs drops the cone to
///   ~`residual` bits ≤ cap, so `--pin SIGNAL=VALUE` (a scoped verdict) decides it.
///   The note lists the pinnable inputs and how far pinning gets.
/// - `residual > cap` — **register-dominated** cone: even pinning ALL in-cone inputs leaves
///   `residual` register bits over the cap, so `--pin` **cannot** decide it. The note
///   says so and points at the real levers (structural compression: one-hot re-encode /
///   counter abstraction; or cutpoint, posture-permitting).
///
/// A measure-first sweep (i2c 122 / gost 360 / present_cipher 144 residual register bits, all
/// above the 64-bit cap) showed the corpus's over-cap cones are register-dominated — so the
/// earlier "just pin the wide inputs" advice over-promised. This diagnostic tells the truth
/// per property instead of assuming input-inflation. Verdict-equivalent — a diagnostic, never
/// a verdict change.
pub(crate) fn skip_over_cap_notes(
    report: &AutoVerifyReport,
    design_btor2: &str,
) -> Vec<VerificationNote> {
    use crate::adapter::btor2::model_facts::ModelFacts;
    use crate::adapter::btor2::symbolic_bitblast::formula_seed_atoms;

    let Ok(file) = crate::adapter::btor2::parser::parse(design_btor2) else {
        return Vec::new();
    };
    let facts = ModelFacts::new(&file);
    let mut notes = Vec::new();
    for prop in &report.properties {
        let VerifyOutcome::Skipped { reason } = &prop.outcome else {
            continue;
        };
        // mununu#462 — a bit-blast that ABSTAINED (BDD arena exhausted) mid-evaluation, rather
        // than at admission: name the cone's state-bit width and the width lever (`--param`).
        // This is the state-bit-count analogue of the skip-diameter-bound note. Matches both the
        // cube-path oom() string and the exact-build string (both contain "arena exhausted").
        // mununu#1162 — the note follows the abstention the row HAS (its reason, read by the
        // engine's own classifier), not what the cone's structure suggests: a row that stopped
        // on the arena-safety bound at fixpoint step 11 was told its 5-bit counter had run it
        // out of iterations.
        let kind = crate::adapter::btor2::symbolic_bitblast::abstention_kind(reason);
        if skip_note_for(kind) == SkipNote::ArenaBound {
            notes.push(arena_bound_skip_note(&prop.name));
            continue;
        }
        if reason.contains("arena exhausted") {
            // mununu#577 — `0` here used to mean two different things: "the cone really is
            // zero bits" and "the width could not be established". The note now only claims a
            // width it actually has.
            let cone_bits = crate::mu_calculus::parser::parse(&prop.formula)
                .ok()
                .and_then(|f| facts.cone_vs_cap(&formula_seed_atoms(&f)))
                .map(|(cb, _)| cb);
            notes.push(bitblast_oom_skip_note(&prop.name, cone_bits));
            continue;
        }
        let Ok(formula) = crate::mu_calculus::parser::parse(&prop.formula) else {
            continue;
        };
        let atoms = formula_seed_atoms(&formula);
        // mununu#577 — an UNKNOWN cone width must not read as "fits the cap". Previously
        // `leaf_cells()` swallowed its error into an empty vec, so an array-bearing design
        // measured 0 bits and `cone_bits <= cap` was trivially true — on a nine-register design.
        // With the width unknown there is nothing to say about the cap, so say nothing.
        let Some((cone_bits, cap)) = facts.cone_vs_cap(&atoms) else {
            continue;
        };
        if cone_bits <= cap {
            // Not a bit-CAP issue (the cone fits). Consult the DIAMETER proxy (P2.2c): an in-cone
            // down-counter of width W means the fixpoint may need ~2^W iterations, so exact
            // abstains on the ITERATION budget rather than the bit cap — a different, and more
            // actionable, Skip reason than "cone too wide". Emit a diameter-bound note when the
            // proxy can tell (it covers registers that step themselves, up or down, by any step,
            // mununu#929 — a non-counter diameter is honestly out of its reach); otherwise leave
            // it to the existing Skip provenance (atom-less cube, unsupported op).
            if skip_note_for(kind) == SkipNote::Diameter
                && let Some(w) = facts.cone_counter_diameter_log2(&atoms)
            {
                notes.push(diameter_bound_skip_note(&prop.name, w));
            }
            continue;
        }
        let inputs = facts.pinnable_cone_inputs(&atoms);
        let input_bits: u32 = inputs.iter().map(|i| i.width).sum();
        // The register bits that remain even after pinning EVERY in-cone input — the true test
        // of whether config-value pinning can bring the cone under the cap.
        let residual = cone_bits.saturating_sub(input_bits);
        let items: Vec<String> = inputs
            .iter()
            .take(8)
            .map(|i| format!("{}({} bits)", i.name, i.width))
            .collect();
        let detail = if residual <= cap {
            // Input-inflated: pinning these inputs fits the cap → config-value decides.
            format!(
                "The exact engine bit-blasts a property's cone-of-influence; this cone exceeds \
                 the bit cap, so it bailed to Skipped. The cone is INPUT-inflated: pinning the \
                 {} in-cone free input(s) below ({input_bits} bits) to representative constants \
                 (`--pin SIGNAL=VALUE`) drops the cone to ~{residual} register bits (≤ \
                 the {cap}-bit cap), so exact decides — a verdict scoped to the pinned \
                 configuration.",
                inputs.len()
            )
        } else {
            // Register-dominated: even pinning all inputs leaves > cap register bits.
            format!(
                "The exact engine bit-blasts a property's cone-of-influence; this cone exceeds \
                 the bit cap, so it bailed to Skipped. This cone is REGISTER-dominated: even \
                 pinning ALL {} in-cone free input(s) ({input_bits} bits) leaves ~{residual} \
                 register bits (still > the {cap}-bit cap), so `--pin` CANNOT bring it \
                 under the cap. The decidable lever here is sound register reduction — \
                 structural compression (one-hot re-encode, counter abstraction) or a cutpoint \
                 (safety-posture only; unsound for νμ) — not input concretization.",
                inputs.len()
            )
        };
        notes.push(VerificationNote {
            kind: "skip-over-cap-reason".into(),
            level: NoteLevel::ScopeCaveat,
            summary: format!(
                "`{}`: Skipped — the exact cone is {cone_bits} register+input bits (> the \
                 {cap}-bit cap); {} even fully input-pinned ({residual} residual register \
                 bits {} {cap}).",
                prop.name,
                if residual <= cap {
                    "config-value decidable"
                } else {
                    "register-dominated"
                },
                if residual <= cap { "≤" } else { ">" },
            ),
            detail,
            items,
            property: None,
        });
    }
    notes
}

/// Which of the notes that EXPLAIN an abstention a skipped row's own abstention allows
/// (mununu#1162). The other skip notes describe the cone and are chosen from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkipNote {
    /// `skip-diameter-bound`: the row stopped on the iteration budget.
    Diameter,
    /// `skip-arena-bound`: the row stopped on the arena-safety bound.
    ArenaBound,
    /// Neither: the row's reason is another one, and neither note may explain it.
    Neither,
}

/// One exhaustive `match`, so a new kind of abstention cannot be added without saying which
/// explanation, if any, it may be given.
pub(super) fn skip_note_for(
    kind: crate::adapter::btor2::symbolic_bitblast::AbstentionKind,
) -> SkipNote {
    use crate::adapter::btor2::symbolic_bitblast::AbstentionKind as K;
    match kind {
        K::IterationBudget => SkipNote::Diameter,
        K::ArenaSafety => SkipNote::ArenaBound,
        K::BitCap
        | K::Latency
        | K::Deadline
        | K::Cancelled
        | K::RefusedInputAtom
        | K::ReachDeclined
        | K::ArenaOverflow
        | K::Other => SkipNote::Neither,
    }
}

/// mununu#1162 — the row stopped on the exact engine's arena-safety bound: say so, with the
/// setting that moves it. The row's own reason carries the node counts.
pub(super) fn arena_bound_skip_note(name: &str) -> VerificationNote {
    VerificationNote {
        kind: "skip-arena-bound".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: Skipped — the exact engine stopped on its BDD arena-safety bound (the \
             diagram came near the node arena), not on the bit cap or the iteration budget."
        ),
        detail: format!(
            "The exact engine stops before a fixpoint step that could exhaust its BDD node \
             arena. This is a limit of the run's resources, not a statement about the \
             property: the row's reason gives the node counts and the step. `{}` raises the \
             arena; `--param NAME=VALUE` re-elaborates the design with a smaller width so the \
             diagram is smaller (the verdict is then for that value); `--engine explicit` \
             skips the exact engine.",
            "MUNUNU_BDD_ARENA_NODES"
        ),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// P2.2c — the diameter-proxy Skip note: a property Skipped with its cone UNDER the bit cap, whose
/// cone carries a `W`-bit down-counter (⟹ up to 2^W fixpoint iterations). It tells the user the
/// abstention was the ITERATION budget (the reachable DIAMETER), not the bit cap — the sound lever
/// here is a well-founded RANKING certificate (a `verify-recoverability` escalation / the
/// recoverability rescue), not register reduction. Advisory only (a note, never a verdict change).
/// Test-only re-exports so the note-invariant test in `adapter::slang::verify_auto` can assert
/// across BOTH modules that emit per-property notes (mununu#548 O-2). Keeping the builders private
/// otherwise is deliberate — they are planner internals.
pub(super) fn diameter_bound_skip_note(name: &str, counter_log2: u32) -> VerificationNote {
    VerificationNote {
        kind: "skip-diameter-bound".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: Skipped — the cone fits the bit cap, but an in-cone {counter_log2}-bit \
             counter gives a ~2^{counter_log2} state-space DIAMETER, so the exact fixpoint \
             abstains on the iteration budget (not the bit cap)."
        ),
        detail: "The exact μ-engine decides by fixpoint iteration; its cost is the reachable \
                 DIAMETER, which bit-count cannot see (`bit-count ≠ tractability`). A wide in-cone \
                 down-counter bounds a descent of up to 2^W steps past the iteration budget, so the \
                 engine abstains after grinding rather than on admission. The decidable lever for a \
                 well-founded descent is a RANKING certificate (a `verify-recoverability` \
                 escalation / the recoverability rescue), not register reduction or input \
                 concretization — and if the descent is not well-founded toward the target, the \
                 property is a genuine diameter wall (an honest ⊥)."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// mununu#462 — the bit-blast OOM Skip note: a property whose BDD bit-blast exhausted its node
/// arena mid-evaluation (not at admission), so the engine ABSTAINED (Skipped) rather than
/// `.unwrap()`-panicking / SIGABRT-ing and taking the WHOLE run — and every OTHER property still
/// reports. Names the cone's state-bit width and points at the width lever (`--param`, which
/// re-elaborates with a smaller parameterised counter/register so its bits fit) and the fallback
/// (`--engine explicit`). The state-bit-count analogue of `diameter_bound_skip_note`. Advisory
/// only (a note, never a verdict change).
pub(super) fn bitblast_oom_skip_note(name: &str, cone_bits: Option<u32>) -> VerificationNote {
    // mununu#577 — `None` is "the width was never established", which is NOT the same claim as
    // "the cone is wide". The old signature took a `u32` and read `0` as the latter, so a model
    // whose leaves could not be computed was described as wide on no evidence.
    let cone = match cone_bits {
        Some(b) if b > 0 => format!("~{b}-bit state cone"),
        _ => "state cone of unestablished width".to_string(),
    };
    VerificationNote {
        kind: "skip-bitblast-oom".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: Skipped — the BDD bit-blast exhausted its node arena on a {cone} (a SIZE \
             threshold; the input is structurally fine); the engine abstained on this property so every \
             other property in the run still reports."
        ),
        detail: "The symbolic engine bit-blasts a property's cone-of-influence into a BDD; a wide \
                 counter/register cone (e.g. several 32-bit counters, each doubled by its `$past` \
                 shadow) can outgrow the node budget mid-fixpoint. This is a size threshold — \
                 shrink the state and it decides. The direct lever is `--param NAME=VALUE`, which \
                 re-elaborates the design with a smaller width parameter (e.g. `--param \
                 BW_WIDTH=4`) so the counter bits fit the arena; the verdict is then scoped to that \
                 parameter value. The engine-level fallback is `--engine explicit`. Only this \
                 property abstained — the rest of the run is unaffected."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// Provenance note for a Skipped property the exact engine rescued (lever b). `skip_reason`
/// is the reason the row carried when the rescue took it (mununu#1333: the summary used to
/// say "(no atoms)" for every row, and an atom-less formula does not reach the rescue at all
/// since mununu#722).
pub(super) fn exact_skip_rescue_note(
    name: &str,
    skip_reason: &str,
    verdict: &str,
) -> VerificationNote {
    VerificationNote {
        kind: "exact-skip-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the property was skipped ({skip_reason}); the full-state \
             exact-symbolic engine decided it {verdict}"
        ),
        detail: "A property is skipped when the engine that ran on it could not take it: \
                 the reason in the summary is that engine's own. The exact engine bit-blasts \
                 the design and decides the property directly. Sound: the exact engine is the \
                 differential oracle — under reset-gating a definite verdict \
                 transfers to the RTL; the property is upgraded only on a definite \
                 Holds/Violated."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// mununu#1063 — the exact engine was left behind on the row's budget: which pass, and the
/// engine's own words. Kind `time-budget-exceeded`, the kind the other budget stops use.
pub(super) fn exact_abandoned_note(name: &str, pass: &str, why: &str) -> VerificationNote {
    VerificationNote {
        kind: "time-budget-exceeded".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!("`{name}`: `exact-symbolic` ({pass}) {why}"),
        detail: format!(
            "mununu#1063 — the per-property budget (`{}`) bounds the exact engine from outside: \
             a single BDD apply cannot be interrupted, so the driver stops waiting for it at \
             the deadline and the row goes to the next member and the re-plan. The stop is a \
             wall clock, so this abstention is host-dependent. A larger budget may let the \
             exact engine finish; `--engine explicit` skips it.",
            crate::adapter::run_budget::PROPERTY_BUDGET_ENV
        ),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// Plan 2 / B2 — provenance for a plain `EF p` decided on its dual by the reach portfolio.
pub(super) fn reachability_rescue_note(
    name: &str,
    verdict: &str,
    engines: &[&str],
) -> VerificationNote {
    VerificationNote {
        kind: "reachability-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the cube abstraction left ⊥; the reachability portfolio decided it {verdict} \
             on the dual `AG !p` (engine(s): {})",
            if engines.is_empty() {
                "—".to_string()
            } else {
                engines.join(", ")
            }
        ),
        detail: "`EF p` holds iff some initial state reaches `p` under some input sequence — exactly \
                 the `bad := p` reachability the portfolio decides. A reachable `bad` is a concrete \
                 path to `p` (HOLDS); a proof that `bad` is unreachable is a proof that `p` is never \
                 reached from reset (VIOLATED, with the target atoms as the witness). Sound in both \
                 directions: every portfolio member is sound and a disagreement raises a \
                 contradiction alarm rather than a verdict."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

pub(super) fn rescue_note(name: &str, verdict: &str, engines: &[&str]) -> VerificationNote {
    VerificationNote {
        kind: "portfolio-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the cube abstraction left ⊥; the reachability portfolio decided it \
             {verdict} (engine(s): {})",
            if engines.is_empty() {
                "—".to_string()
            } else {
                engines.join(", ")
            }
        ),
        detail: "The safety ⊥ was reduced to a `bad`-monitor and decided symbolically by the \
                 multi-engine reachability portfolio (exact ⊕ native ⊕ interpolation ⊕ btormc ⊕ Pono ⊕ rIC3). \
                 Sound: every portfolio member is sound, and a disagreement would surface a \
                 contradiction alarm rather than a verdict."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// A provenance note for a νμ recoverability property rescued from `⊥` — by the exact+COI
/// engine (reset-gated) if its cone fits the bit cap, else the scalable cube + smt-hyper-must
/// path.
pub(super) fn recoverability_rescue_note(
    name: &str,
    verdict: &str,
    engine: crate::adapter::recoverability::RecoverabilityEngine,
) -> VerificationNote {
    use crate::adapter::recoverability::RecoverabilityEngine;
    let rung = match engine {
        RecoverabilityEngine::Exact => "exact+COI",
        RecoverabilityEngine::ExactReachRestricted => "exact+COI, reach-restricted",
        RecoverabilityEngine::CubeLadder => "the cube + smt-hyper-must ladder",
    };
    VerificationNote {
        kind: "recoverability-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the cube abstraction left ⊥; the νμ recoverability path (exact+COI \
             first, then cube + smt-hyper-must) decided it {verdict} — by {rung}"
        ),
        detail: "The AG EF (recoverability) ⊥ was escalated: exact+COI decides it directly when \
                 the property's cone fits the bit cap (a wishbone/status control signal whose \
                 cone excludes the datapath), else the sound predicate-cube + smt-hyper-must \
                 path. Definite νμ verdicts transfer (exact = oracle; cube per Bruns–Godefroid / \
                 Shoham–Grumberg); box-AF liveness and safety take their own reductions."
            .into(),
        items: Vec::new(),
        property: None,
    }
}

/// The trap search ran and certified nothing: what each candidate turned out to be, so the ladder's
/// own ⊥ explanation is not the only trail.
pub(super) fn trap_certificate_search_note(
    name: &str,
    good: &crate::adapter::liveness_rescue::Atom,
    search: &crate::adapter::trap_certificate::TrapSearch,
    slice_expired: bool,
) -> VerificationNote {
    VerificationNote {
        kind: "trap-certificate-search".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: no trap certified for `{} == {}` ({} candidate(s) tried{})",
            good.signal,
            good.value,
            search.tried.len(),
            if slice_expired {
                "; the rescue slice ran out"
            } else {
                ""
            }
        ),
        detail: "A trap is a value of the target's register that is reachable and closed under \
                 every transition. A candidate that is reachable but open, or closed but never \
                 entered, refutes nothing; an undecided one may still be a trap the budget did not \
                 reach. The recoverability ladder ran afterwards, unchanged."
            .into(),
        items: search
            .tried
            .iter()
            .map(|(c, o)| {
                format!(
                    "{} == {} ({}): {}",
                    good.signal,
                    c.value,
                    c.source.label(),
                    o.tag()
                )
            })
            .collect(),
        property: Some(name.to_string()),
    }
}

/// The trap search was not run: the target register's sequential cone holds a free leaf, so a path
/// into a trap could be one the real driver never takes.
pub(super) fn trap_certificate_withheld_note(
    name: &str,
    good: &crate::adapter::liveness_rescue::Atom,
    search: &crate::adapter::trap_certificate::TrapSearch,
) -> VerificationNote {
    VerificationNote {
        kind: "trap-certificate-withheld".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: no trap certificate attempted — `{}`'s cone reads {} free leaf(s) (an \
             undriven net, a cut point or a black-boxed output)",
            good.signal,
            search.withheld_by.len()
        ),
        detail: "A trap certificate refutes `AG EF p` by a path into a closed set. On a cone with a \
                 free leaf the model over-approximates the RTL: the closure would transfer, but the \
                 path could be one the real driver never takes. Vendor the module, drop the cut \
                 point, or provide the driver, and the search runs."
            .into(),
        items: search.withheld_by.clone(),
        property: Some(name.to_string()),
    }
}

/// Actionable-⊥: an explanation of WHY a νμ recoverability property stayed ⊥ — the structural
/// obstacles in its recovery cone the predicate abstraction cannot cross (uncertified gating
/// counters; wide data/config state the recovery value rides). Purely diagnostic: it never changes
/// the ⊥ verdict, only makes it actionable. The `items` carry the machine-readable obstacle list.
pub(super) fn recoverability_bot_reason_note(
    name: &str,
    diag: &crate::adapter::recoverability::RecoverabilityBotDiagnosis,
) -> VerificationNote {
    let mut items: Vec<String> = Vec::new();
    for (n, w) in &diag.uncertified_counters {
        items.push(format!("uncertified-counter: {n} ({w}-bit)"));
    }
    for (n, w) in &diag.wide_influences {
        items.push(format!("wide-influence: {n} ({w}-bit)"));
    }
    VerificationNote {
        kind: "recoverability-bot-reason".into(),
        // A localized obstacle narrows the verdict's scope (input-scoped / needs an assumption);
        // an empty diagnosis is purely informational.
        level: if diag.is_empty() {
            NoteLevel::Info
        } else {
            NoteLevel::ScopeCaveat
        },
        summary: format!("`{name}`: ⊥ because — {}", diag.hint()),
        detail: "This is a best-effort, sound explanation of the abstain (never a verdict): the \
                 structural obstacles in the recovery cone the predicate cube cannot cross. An \
                 un-certified counter needs a ranking certificate or a fairness assumption; a wide \
                 data/config influence means the recovery value is input-scoped (constrain those \
                 inputs to decide). No obstacle localized ⇒ the abstraction may be closable with \
                 additional predicates."
            .into(),
        items,
        property: None,
    }
}

/// A pass that stopped on a budget names the row it stopped at, under the run-level note's kind
/// (`memory-budget-exceeded` / `time-budget-exceeded`), so a consumer keying on the kind sees it.
pub(super) fn escalation_stopped_note(
    name: &str,
    pass: &str,
    why: EscalationStop,
) -> VerificationNote {
    // mununu#1197 — the closing clause names the setting of the budget that stopped the pass:
    // "raise or disable the budget" named none.
    let (kind, cause, remedy) = match why {
        EscalationStop::Memory(hit) => (
            "memory-budget-exceeded",
            format!(
                "the process memory ceiling was reached ({} B in use, ceiling {} B, {})",
                hit.current_rss_bytes,
                hit.limit_bytes,
                crate::adapter::memory_budget::ceiling_provenance(),
            ),
            format!(
                "the ceiling follows `{}`: raise it, or set it to `0` for no ceiling, to attempt \
                 them",
                crate::adapter::memory_budget::MEMORY_BUDGET_ENV
            ),
        ),
        EscalationStop::Time(set_by) => (
            "time-budget-exceeded",
            "the run's wall-clock budget was reached".to_string(),
            match set_by.setting() {
                Some(setting) => {
                    format!("the budget follows {setting}: raise it to attempt them")
                }
                None => crate::adapter::run_budget::NO_SETTING.to_string(),
            },
        ),
    };
    VerificationNote {
        kind: kind.into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: the {pass} stopped here because {cause}; this row and every later one it \
             would have attempted keep their earlier verdict"
        ),
        detail: format!(
            "mununu#871 — the stop is a budget, not an engine: the rows it skipped were never \
             attempted by this pass, so their `unknown` / `skipped` says nothing about what the \
             engines can decide; {remedy}."
        ),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// mununu#477 Option B — provenance note for a box-AF liveness property the
/// fair-cycle l2s (Emerson–Lei extension) decided under a conjunctive `GF` fairness
/// assumption on primary-input atoms. Names the assumption(s) applied.
pub(super) fn fair_cycle_rescue_note(
    name: &str,
    verdict: &str,
    engines: &[&str],
    fairness_atoms: &[crate::adapter::liveness_rescue::Atom],
) -> VerificationNote {
    use crate::adapter::btor2::predicate_expr::CmpOp;
    let fair_render: Vec<String> = fairness_atoms
        .iter()
        .map(|a| {
            let op = match a.op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
            };
            format!("GF ({} {} {})", a.signal, op, a.value)
        })
        .collect();
    let fair_conj = fair_render.join(" && ");
    VerificationNote {
        kind: "fair-cycle-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the cube abstraction left ⊥; the fair-cycle l2s (Emerson–Lei) \
             decided it {verdict} under {fair_conj} (engine(s): {})",
            if engines.is_empty() {
                "—".to_string()
            } else {
                engines.join(", ")
            }
        ),
        detail: "The box-response liveness ⊥ (`AG(a → AF b)`) was decided under the \
                 conjunctive fairness assumption (mununu#477 Option B) via the Emerson–Lei \
                 fair-cycle l2s: the standard l2s pending / snapshot construction plus one \
                 `fair_seen` monitor latch per `GF` atom, all conjuncted into `bad`. A `holds` \
                 verdict means the guarantee holds against every environment schedule \
                 satisfying every fairness assume infinitely often; a `violated` verdict is \
                 a reachable lasso satisfying every fairness constraint that leaves the \
                 request forever ungranted."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// A provenance note for a box-AF liveness property the l2s reduction + reachability
/// portfolio rescued from `⊥`.
pub(super) fn liveness_rescue_note(
    name: &str,
    verdict: &str,
    engines: &[&str],
) -> VerificationNote {
    VerificationNote {
        kind: "liveness-rescue".into(),
        level: NoteLevel::Info,
        summary: format!(
            "`{name}`: the cube abstraction left ⊥; the liveness-to-safety reduction + \
             reachability portfolio decided it {verdict} (engine(s): {})",
            if engines.is_empty() {
                "—".to_string()
            } else {
                engines.join(", ")
            }
        ),
        detail: "The box-response liveness ⊥ (`AG(a → AF b)`) was reduced to a reachable \
                 `b`-free-lasso `bad`-monitor (Biere–Artho–Schuppan liveness-to-safety) and \
                 decided symbolically by the reachability portfolio. Sound + complete for the \
                 box-AF shape; the diamond-EF recoverability response is not reduced here."
            .into(),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// mununu#543 W3 — the exact engine died in its isolated child. The text is the one the engine
/// loop held; it moved here when the row's mapping became a function (mununu#1196).
pub(super) fn isolated_engine_died_note(name: &str, why: &str) -> VerificationNote {
    VerificationNote {
        kind: "engine-isolation".to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{}`: the exact-symbolic engine DIED in its isolated child — {why}. \
             The property is `unknown`; every other property in this run is \
             unaffected, which is what isolation buys (mununu#543).",
            name
        ),
        detail: "The engine ran in a child process because \
                 MUNUNU_ISOLATE_ENGINES is set. Without isolation this death \
                 would have ended the whole run with no report at all. The \
                 underlying defect is an unbounded recursion in OxiDD's \
                 `apply_bin` on a malformed diagram; it is not a defect in the \
                 design under verification, and this property's verdict is \
                 absent rather than negative."
            .to_string(),
        items: vec![format!("property:{name}")],
        // mununu#548 O-2 — the property is a FIELD now. `items` keeps its `property:<name>`
        // entry for one release so a consumer already reading it does not break on the same
        // commit that gives them the better route.
        property: Some(name.to_string()),
    }
}

/// mununu#1222 — isolation was asked for and could not be attempted, so the engine runs in
/// this process with no containment. Written BEFORE the in-process engine starts: if that
/// engine then ends the process, this is the only trace of why the run had no containment.
pub(super) fn isolation_unavailable_note(
    name: &str,
    why: &crate::adapter::engine_isolate::Unavailable,
) -> VerificationNote {
    VerificationNote {
        kind: "engine-isolation".to_string(),
        level: NoteLevel::ScopeCaveat,
        summary: format!(
            "`{name}`: `exact-symbolic` could not be run in a child process — {}. It ran in \
             this process instead, without containment.",
            why.reason()
        ),
        detail: format!(
            "`{}` is set, which asks for the engine to run in a child process so that an \
             engine crash costs one property and not the run. The child could not be set up \
             for this property, so the engine ran in process: its verdict is as good as any \
             other, but had it crashed the whole run would have ended with no report. This is \
             a condition of the machine and not of the design: the temporary directory \
             (`TMPDIR`) must be writable and the process must be allowed to start a child.",
            crate::adapter::engine_isolate::ISOLATE_ENV
        ),
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

/// mununu#1196 — the parent ended the isolated child before it answered: on the time the
/// property had left, or because the run was cancelled. Kind `time-budget-exceeded`, the kind
/// the in-process engine's budget stop has ([`exact_abandoned_note`]); the engine did not
/// crash, so this is not an `engine-isolation` note.
pub(super) fn isolated_engine_stopped_note(
    name: &str,
    stop: crate::adapter::engine_isolate::IsolatedStop,
) -> VerificationNote {
    use crate::adapter::engine_isolate::IsolatedStop;
    let what = match stop {
        IsolatedStop::BudgetSpent { given_ms: 0, .. } => {
            "was not started: the property's budget was already spent".to_string()
        }
        IsolatedStop::BudgetSpent { given_ms, .. } => {
            format!("was ended after the {given_ms} ms the property's budget had left")
        }
        IsolatedStop::RunCancelled => {
            "was ended because the run that asked for it was cancelled".to_string()
        }
    };
    VerificationNote {
        kind: "time-budget-exceeded".into(),
        level: NoteLevel::ScopeCaveat,
        summary: format!("`{name}`: `exact-symbolic` (first pass, in a child process) {what}"),
        // mununu#1243 — one text per stop: a cancelled run did not run out of time, and a
        // spent budget names the one setting that set the deadline that bound.
        detail: match stop {
            IsolatedStop::BudgetSpent { set_by, .. } => format!(
                "The engine ran in a child process because `{}` is set. The child has the time \
                 the property has left and is ended at that deadline. The engine did not crash: \
                 the property is `unknown` because its time ran out. The stop is a wall clock, \
                 so this abstention is host-dependent; {}. `--engine explicit` skips this engine.",
                crate::adapter::engine_isolate::ISOLATE_ENV,
                set_by.remedy()
            ),
            IsolatedStop::RunCancelled => format!(
                "The engine ran in a child process because `{}` is set. The child is ended when \
                 the run that asked for the verdict is cancelled, which happens when the request \
                 that started the run is gone. The engine did not crash and no time limit was \
                 reached: the property is `unknown` because nothing was waiting for its verdict.",
                crate::adapter::engine_isolate::ISOLATE_ENV
            ),
        },
        items: Vec::new(),
        property: Some(name.to_string()),
    }
}

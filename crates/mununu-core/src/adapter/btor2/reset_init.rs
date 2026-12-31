//! Reset-gated initial state — inject BTOR2 `init` lines at the post-reset state.
//!
//! An async-reset flop (`always_ff @(posedge clk or negedge rst_ni)
//! if (!rst_ni) q <= ResetValue; else q <= d;`) lifts — via Yosys `async2sync` —
//! to a next-state mux `next(q) = ite(rst, ResetValue, d)` with **no `init`
//! line**: the *reset*, not a power-on value, establishes the start state.
//! verify-auto then PINS the reset input to its inactive level (the "verified
//! out of reset" discipline), so the mux never selects `ResetValue`.
//!
//! **What the engines then assume about that register is ONE thing — FREE at cycle 0.** Audited
//! for mununu#579 and converged there; the table is asserted by
//! `verify_auto::tests::an_initless_cell_is_free_at_cycle_zero_on_the_cube_path_like_the_other_paths`
//! and `kmts_lift::tests::x609_initial_cubes_come_from_the_init_lines_not_cube_0`:
//!
//! | path | init-less state cell | direction |
//! |---|---|---|
//! | predicate cube — `state_cell_init_values` + the free initial dimensions | **free**, since mununu#579 (was 0) | more start states ⇒ over-approx |
//! | explicit lift — `kmts_lift::initial_cube_indices` | **free**: every cube consistent with the `init` lines, since mununu#609 (was cube_0) | over-approx |
//! | exact — `symbolic_bitblast::initial_state_bdd` | **free**, since mununu#498 | over-approx |
//! | reachability portfolio (native BMC / interpolation / btormc / Pono / rIC3) | **free** (BTOR2 semantics) | over-approx |
//!
//! Before mununu#579 the cube's 0 stood against the other two — opposite soundness postures on
//! cycle 0 within one portfolio run, the cube's being unsound for `HOLDS` — and that split is the
//! leading mechanism for mununu#577's pair of mutually-wrong verdicts. A free start set is sound
//! for `HOLDS`, and a `VIOLATED` from it is a run of the design as written: the registers are
//! named by `verify_auto::note_free_start_values` (mununu#1283). What this pass does is
//! shrink the free set: a register whose reset value is recoverable reaches every path WITH an
//! `init`.
//!
//! For a design whose valid initial state is established BY reset — e.g. an
//! OpenTitan sparse-FSM whose `ResetValue` is a non-zero sparse encoding
//! (`MainSmIdle = 6'b110111`) — starting at 0 lands on an **illegal encoding**,
//! which the FSM's `default` arm traps into its error state. Every
//! reset-dependent verdict (recoverability `AG EF idle`, liveness-from-reset) is
//! then computed from a state the real design never occupies.
//!
//! This transformation restores the intended semantics. BEFORE the reset is
//! pinned inactive, it derives the post-reset state by simulating the design with
//! the reset ASSERTED and the pins tied until it settles (mununu#1448; one cycle
//! read by pattern until then; the explicit lift,
//! [`crate::adapter::btor2::bit_blast`], reads its start values through this module
//! too, mununu#1297) and appends an `init` line per state
//! cell the reset phase determines. Working at the BTOR2 **text** level means both
//! verify-auto engines — which each re-parse the text and read `init` lines —
//! pick up the reset state with no per-engine change.
//!
//! Scope guard: only fires when a reset is held (`resets` non-empty — empty
//! when the run declares none, where the design chooses its own power-up, including
//! the undefined-encoding scenarios CWE-1245 detection relies on). Eligibility is
//! then decided **per state cell** (mununu#578): an array-sorted cell is skipped (a
//! `constd` init is ill-typed for one), and a cell with no `next` is skipped
//! because it is free by construction rather than by reset. A cell that already
//! carries an `init` line (a declaration initializer, an `initial` block) starts
//! the reset phase at it, and starts the run at what that phase leaves: the reset
//! value when the reset loads one, its `init` when nothing writes it during reset,
//! any value otherwise (mununu#1431, mununu#1448, the table at
//! [`inject_reset_init`]); until mununu#1431 such a cell was untouched, and a run
//! under a declared reset started at the initializer of a register the reset loads
//! with another value. The guard used to be
//! per-DESIGN — one `init` anywhere disabled the pass — which meant a single
//! yosys-emitted **memory** init left every async-reset flop in the design free at
//! cycle 0. That is mununu#577: a free cycle-0 state over-approximates
//! reachability, which licenses a definite HOLDS but never a definite VIOLATED,
//! and it produced confident violations of properties the hardware satisfies.

use crate::adapter::AdapterError;
use crate::adapter::btor2::ast::{Btor2File, Nid, Node};
use crate::adapter::btor2::bv::Bv;
use crate::adapter::btor2::parser;
use crate::adapter::btor2::ternary::{Sim, Word, known, word_of};
use num_bigint::BigUint;
use std::collections::HashMap;

/// Write the post-reset state into the model as `init` lines. `resets` is the set of
/// `(name, inactive_value)` reset pins of the run (the declared resets); `pins` the inputs the
/// run ties to a constant (`--pin`, API `pins`), which are tied during the reset too.
///
/// No-op (returns `content` unchanged) when `resets` is empty or no state cell changes.
///
/// **The rule** (mununu#1448, the maintainer's ruling of 2026-12-30, after the established
/// formal tools: a reset sequence simulated until the design is stable, with the declared
/// constants applied): the declared reset is applied until the design settles, with the pins
/// folded in first, and the run starts from the state that leaves, with the reset released.
///
/// The reset phase is a three-valued simulation ([`Sim::settle`]): it starts from the
/// design's own start values (an `init` line where there is one, unknown otherwise), holds
/// each declared reset at its ASSERTED level (the complement of its inactive level) and each
/// pin at its value, leaves every other input unknown, and steps until the registers repeat,
/// at most [`crate::adapter::btor2::ternary::SETTLE_CYCLES`] cycles; a bit still changing
/// then is unknown. A register whose bits are all known at the end starts there; any other
/// starts at any value.
///
/// Per cell, by what the reset phase leaves in it:
///
/// | the cell | at the end of the reset phase | start |
/// |---|---|---|
/// | any | one known value, the same as its `init` | the `init`, untouched |
/// | no `init` | one known value | that value (mununu#578) |
/// | an `init` | one known value, another one | that value: the `init` line is replaced (mununu#1431) |
/// | no `init` | some bit unknown | free (mununu#1280) |
/// | an `init` | some bit unknown | free: the `init` line is removed (mununu#1431, mununu#1448) |
/// | an array-sorted cell | not simulated | untouched (a `constd` init is ill-typed, and a memory's power-up is not a scalar reset value) |
/// | no `next` (a `--cutpoint`, a black-boxed output) | not simulated | untouched: free at every cycle by construction, and a start value would narrow that |
///
/// What gives a register one known value: the reset loading a constant, directly or through
/// the registers that carry it (a synchroniser of separate flops or a shift vector, a filter,
/// a reset the design computes from them), in as many cycles as that takes; a reset value
/// selected by a pinned input; a register no reset writes that holds its initializer. What
/// leaves it unknown: no reset and no initializer; a reset branch under an enable or a mux
/// select that is a free input; a register that loads an input or a memory word, or that an
/// input may write, during reset; a register that keeps counting or toggling through the reset
/// phase; a register the reset loads in part.
///
/// Whether the reset is synchronous or asynchronous, active low or high, makes no row: after
/// yosys' `async2sync` both are a mux of the reset input on the cell's `next`, and the level is
/// in `resets`.
// SOUNDNESS: over-approximate. The start states are every state that agrees with the settled
// reset phase on the registers it fully determines, and that phase covers every state the
// design is in after the reset has been applied for the cycles simulated or longer, from any
// power-up the `init` lines allow and under any other input (the argument at `Sim::settle`).
// So a HOLDS is for every post-reset state. A VIOLATED may start from a value an unknown bit
// stands for and the design never has after reset (two registers that are equal after reset,
// each unknown; the values a widened counter skips): the row is noted
// `violated-from-free-start` and its strict reading is `unknown`
// (`run_verdict::strict_reading`). It is exact where every register a property reads is
// determined. A reset shorter than the settling time is not modelled: the rule is "until the
// design settles". Cases and the tests that pin them:
// `x1448_the_reset_is_applied_until_the_design_settles` (the rows of the rule: reset under
// an enable and with the enable pinned, a scan mux and its pin, a strap and its pin, two
// reset cycles, a synchroniser of flops and a shift vector, a counter in reset, a partial
// load, an input-written register with an initializer),
// `x1431_under_a_declared_reset_a_register_starts_at_what_the_reset_gives_it` (initializer
// against reset value, both levels, the `async2sync` shape) and
// `every_source_of_a_post_reset_value_is_an_init_or_left_free` (no initializer).
pub fn inject_reset_init(
    content: &str,
    resets: &[(String, u64)],
    pins: &[(String, u64)],
) -> Result<String, AdapterError> {
    reset_start(content, resets, pins).map(|start| start.btor2)
}

/// What [`reset_start`] built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetStart {
    /// The model with the post-reset state written in ([`inject_reset_init`]).
    pub btor2: String,
    /// The reset cycles simulated before the registers repeated, or the bound.
    pub cycles: usize,
    /// Whether the registers repeated within the bound. When they did not, the registers
    /// still changing start at any value.
    pub settled: bool,
}

/// [`inject_reset_init`], with how the reset phase ended: a caller that reports to a user
/// says when the design did not settle within the bound.
pub fn reset_start(
    content: &str,
    resets: &[(String, u64)],
    pins: &[(String, u64)],
) -> Result<ResetStart, AdapterError> {
    let unchanged = |cycles: usize, settled: bool| ResetStart {
        btor2: content.to_string(),
        cycles,
        settled,
    };
    if resets.is_empty() {
        return Ok(unchanged(0, true));
    }

    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/reset_init: {}", e.message);
        e
    })?;
    let sim = Sim::new(&file);
    // A state with NO `next` is free at EVERY cycle by construction — a `--cutpoint`, or a
    // blackboxed submodule output. Nothing about a reset applies to it, and pinning its cycle-0
    // value would silently narrow an abstraction the user asked for. Narrowing removes start
    // states, so it would be unsound for HOLDS. An array-sorted state is no cell of the
    // simulation (mununu#578: yosys emits an `init` for every memory, and one such line once
    // switched the whole pass off, mununu#577).
    if !sim.cells.iter().any(|c| c.next.is_some()) {
        return Ok(unchanged(0, true));
    }

    let held = held_inputs(&file, resets, pins);
    let settled = sim.settle(sim.initial_state(), &held);
    let before = sim.initial_state();

    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    // The `init` lines the reset overrides, by the line's node id.
    let mut removed: std::collections::HashSet<Nid> = std::collections::HashSet::new();
    for cell in sim.cells.iter().filter(|c| c.next.is_some()) {
        let Some(after) = settled.state.get(&cell.nid) else {
            continue;
        };
        let Some(value) = known(after) else {
            // SOUNDNESS: some bit of the cell is not the same in every post-reset state, so
            // there is no one value to write: every value is a start state (mununu#1280), and
            // an initializer the reset phase does not preserve is gone (mununu#1431).
            if let Some((init_line, _)) = cell.init {
                removed.insert(init_line);
            }
            continue;
        };
        if let Some((init_line, _)) = cell.init {
            if before.get(&cell.nid).and_then(|w| known(w)).as_ref() == Some(&value) {
                continue;
            }
            removed.insert(init_line);
        }
        let const_nid = next_nid;
        next_nid += 1;
        let init_nid = next_nid;
        next_nid += 1;
        // In full at the cell's width (mununu#1284).
        appended.push(const_line(const_nid, cell.sort, &value.to_biguint()));
        appended.push(format!(
            "{init_nid} init {} {} {const_nid}",
            cell.sort, cell.nid
        ));
    }
    if appended.is_empty() && removed.is_empty() {
        return Ok(unchanged(settled.cycles, settled.stable));
    }

    // The model without the `init` lines the reset overrides. A BTOR2 line starts with its
    // node id; no other line refers to an `init` line.
    let kept: Vec<&str> = content
        .trim_end()
        .lines()
        .filter(|line| {
            let mut tokens = line.split_whitespace();
            let nid = tokens.next().and_then(|t| t.parse::<Nid>().ok());
            !(tokens.next() == Some("init") && nid.is_some_and(|n| removed.contains(&n)))
        })
        .collect();
    let mut out = kept.join("\n");
    out.push('\n');
    if !appended.is_empty() {
        out.push_str(&appended.join("\n"));
        out.push('\n');
    }
    Ok(ResetStart {
        btor2: out,
        cycles: settled.cycles,
        settled: settled.stable,
    })
}

/// The inputs the reset phase holds, by node id: each declared reset at its ASSERTED level
/// (the complement of the inactive level in `resets`; resets are 1-bit) and each pin at its
/// value. A name that is no input of the model holds nothing here; the verb refuses it.
fn held_inputs(
    file: &Btor2File,
    resets: &[(String, u64)],
    pins: &[(String, u64)],
) -> HashMap<Nid, Word> {
    let symbols = parser::collect_symbols(file);
    let value_of = |name: &str| -> Option<u128> {
        resets
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, inactive)| u128::from(*inactive == 0))
            .or_else(|| {
                pins.iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| u128::from(*v))
            })
    };
    file.lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Input { sort, .. } => {
                let value = value_of(symbols.get(&l.nid)?.as_str())?;
                let width = parser::bv_width(file, *sort)?;
                Some((l.nid, word_of(&Bv::from_u128_width(value, width))))
            }
            _ => None,
        })
        .collect()
}

/// The constant line of an injected `init`. A value that fits the parser's decimal literal is
/// written as `constd`; a larger one as `consth`, which has no width limit.
fn const_line(nid: Nid, sort: Nid, value: &BigUint) -> String {
    if value.bits() <= 126 {
        format!("{nid} constd {sort} {value}")
    } else {
        format!("{nid} consth {sort} {value:x}")
    }
}

/// The state cells of `file` that start at any value: a cell with a `next` and no `init`.
///
/// A cell with no `next` (a `--cutpoint`, a black-boxed output, an `'x`) is free at every cycle
/// and is not a start value (mununu#578). In file order.
pub(crate) fn free_start_cells(file: &Btor2File) -> Vec<Nid> {
    let mut has_init = std::collections::HashSet::new();
    let mut has_next = std::collections::HashSet::new();
    for l in &file.lines {
        match &l.node {
            Node::Init { state, .. } => {
                has_init.insert(*state);
            }
            Node::Next { state, .. } => {
                has_next.insert(*state);
            }
            _ => {}
        }
    }
    file.lines
        .iter()
        .filter(|l| {
            matches!(l.node, Node::State { .. })
                && !has_init.contains(&l.nid)
                && has_next.contains(&l.nid)
        })
        .map(|l| l.nid)
        .collect()
}

/// mununu#1339 / mununu#1342 — the declared resets of a run checked against the model, as the
/// pins that hold them: each must be a primary input of `file`, and one signal declared at both
/// levels is refused. The one reader of a declaration for every verb that holds a reset
/// (`sv verify-auto`, `sv mutate`, `check-fsm`, the CDC lint, the recoverability verbs, the
/// game posture model): with none declared nothing is held, and nothing is inferred.
pub(crate) fn declared_reset_pins(
    file: &Btor2File,
    declared: &[(String, u64)],
) -> Result<Vec<(String, u64)>, String> {
    let is_input =
        |name: &str| crate::adapter::btor2::pin::input_behind(file, name).as_deref() == Some(name);
    let inputs = primary_inputs(file);
    let inputs: Vec<&str> = inputs.iter().map(String::as_str).collect();
    crate::adapter::slang::verify_auto::declared_reset_pins(declared, is_input, &inputs)
}

/// The primary inputs of `file` by name, sorted: the names a `--reset`, a `--pin` or a
/// `--partition` may take, and the candidates a refusal of an unknown one lists.
pub(crate) fn primary_inputs(file: &Btor2File) -> Vec<String> {
    let symbols = parser::collect_symbols(file);
    let mut inputs: Vec<String> = symbols
        .values()
        .filter(|name| {
            crate::adapter::btor2::pin::input_behind(file, name).as_deref() == Some(name.as_str())
        })
        .cloned()
        .collect();
    inputs.sort_unstable();
    inputs.dedup();
    inputs
}

/// [`primary_inputs`] of a BTOR2 text, as a list for a message: "`a`, `b`", or "none" when the
/// text has none or does not parse.
pub(crate) fn primary_inputs_listed(btor2: &str) -> String {
    let inputs = parser::parse(btor2)
        .map(|file| primary_inputs(&file))
        .unwrap_or_default();
    if inputs.is_empty() {
        "none".to_string()
    } else {
        inputs
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// mununu#1342 — the model a verb runs with its declared resets held: the post-reset start state
/// written in ([`inject_reset_init`], the reset applied until the design settles with `pins`,
/// the inputs the run ties, tied during it too), then each declared reset tied to its inactive
/// value. The caller ties the pins for the run. With
/// none declared the model is returned unchanged: every input is free, the reset included, and a
/// register the design does not initialise starts at any value — as the established formal tools
/// have it. A model that does not parse cannot be checked against the declaration and is an
/// error rather than a run with the declaration dropped.
// SOUNDNESS: exact for what is declared — each declared reset is tied to its inactive value and
// the start state is the one it leaves; nothing else changes. With nothing declared the model is
// unchanged: every input free, a reset among them, registers the design does not initialise at
// any start value. What transfers then depends on the reader:
// - `check-fsm`'s encoding scan, the liveness inventory's `unreachable` and the CDC lint ask
//   universal (or reachability) questions, so a clean answer (no illegal encoding, an encoding
//   no path reaches, no bad gray step) transfers and a finding may rest on a reset the
//   environment would not drive;
// - recoverability (`AG EF`) and the liveness inventory's `absorbing` and `returns_to_reset` are
//   the reverse: a violation transfers, and a clean answer may rest on the environment pulsing
//   the reset (recoverability's `no-reset-declared` note and the free-start note say so);
// - the game (`btor2 game --assume-clock-reset`): a `realizable` transfers, and an
//   `unrealizable` may be the environment holding the design in reset.
// Pinned by `x1342_an_input_named_like_a_reset_is_free_on_every_reader_until_it_is_declared`
// (api/handlers.rs: `btor2 check-fsm`'s encoding scan, the recoverability verb, the game
// posture) and the CDC lint's e2e gray-step test with and without the declaration
// (cdc_lint.rs). The liveness inventory has no row there yet.
pub fn hold_declared_resets(
    btor2: &str,
    declared: &[(String, u64)],
    pins: &[(String, u64)],
) -> Result<String, String> {
    if declared.is_empty() {
        return Ok(btor2.to_string());
    }
    let file = parser::parse(btor2).map_err(|e| {
        format!(
            "`--reset` (API `resets`): the model could not be read to hold the declared \
             reset(s), so the run would not be the one asked for. A mununu defect, please \
             report it: {}",
            e.message
        )
    })?;
    let reset_pins = declared_reset_pins(&file, declared)?;
    let seeded = inject_reset_init(btor2, &reset_pins, pins).map_err(|e| {
        format!(
            "`--reset` (API `resets`): the post-reset state could not be computed. A mununu \
             defect, please report it: {}",
            e.message
        )
    })?;
    Ok(crate::adapter::btor2::pin::pin_inputs_to_constants(&seeded, &reset_pins).0)
}

/// The declared resets as the report names them, `NAME=VALUE` (the inactive value held).
pub fn held_reset_labels(declared: &[(String, u64)]) -> Vec<String> {
    declared.iter().map(|(n, v)| format!("{n}={v}")).collect()
}

/// [`free_start_cells`] by the names the design gives them, sorted. Empty when `btor2` does not parse: the verb that reads it reports that.
pub(crate) fn free_start_registers(btor2: &str) -> Vec<String> {
    let Ok(file) = crate::adapter::btor2::parser::parse(btor2) else {
        return Vec::new();
    };
    // The name `check-fsm` reports a register under (its own symbol, or the alias yosys gives
    // its current value); an unnamed cell by its node id.
    let names_of = crate::adapter::btor2::parser::canonical_register_names(&file);
    let cells = free_start_cells(&file);
    let unnamed = storage_read_by(
        &file,
        cells.iter().copied().filter(|n| !names_of.contains_key(n)),
    );
    let mut names: Vec<String> = cells
        .into_iter()
        .filter_map(|n| names_of.get(&n).or_else(|| unnamed.get(&n)).cloned())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// mununu#1320 — how a report names a storage cell the lift gave no name: by the named signals
/// that read it. yosys writes a flop's register name on its `state` line, and a latch's state
/// with none: the latch's name is on the net its mux drives (an `output`, or a `uext … 0 NAME`
/// over the mux). Such a cell was listed as `n6`, its BTOR2 node id, which names nothing in the
/// design, in notes whose remedy is "reset the register".
///
/// For each of `cells`: the first named nets that read it through unnamed logic (a named
/// operator, a named output, or the named register the net feeds when the net has no name), as
/// `unnamed storage read by q`; a cell no named signal reads is `unnamed storage that no named
/// signal reads`. Never a node id. The walk is `lift_decisions::x_constants`' for an `x` cell.
pub(crate) fn storage_read_by(
    file: &Btor2File,
    cells: impl IntoIterator<Item = Nid>,
) -> HashMap<Nid, String> {
    /// The most reading signals a cell is described by.
    const READERS_NAMED: usize = 2;
    let cells: Vec<Nid> = cells.into_iter().collect();
    if cells.is_empty() {
        return HashMap::new();
    }
    // Who reads each node: an operator its arguments, a register its `next`, an output its net.
    let mut readers: HashMap<Nid, Vec<Nid>> = HashMap::new();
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
            ) if !name.starts_with('$') => Some(name),
            _ => None,
        }
    };
    cells
        .into_iter()
        .map(|cell| {
            let mut found = std::collections::BTreeSet::new();
            let mut seen = std::collections::HashSet::from([cell]);
            let mut stack = vec![cell];
            while let Some(nid) = stack.pop() {
                let read_by = readers.get(&nid).map(Vec::as_slice).unwrap_or_default();
                let named: Vec<&String> = read_by.iter().filter_map(|r| name_of(*r)).collect();
                if !named.is_empty() {
                    // The net has a name here: that is where to look, and the walk stops.
                    found.extend(named.into_iter().cloned());
                    continue;
                }
                for reader in read_by {
                    if seen.insert(*reader) {
                        stack.push(*reader);
                    }
                }
            }
            let text = if found.is_empty() {
                "unnamed storage that no named signal reads".to_string()
            } else {
                let more = found.len().saturating_sub(READERS_NAMED);
                let shown: Vec<String> = found.into_iter().take(READERS_NAMED).collect();
                let more = if more == 0 {
                    String::new()
                } else {
                    format!(" and {more} more")
                };
                format!("unnamed storage read by {}{more}", shown.join(", "))
            };
            (cell, text)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// mununu#578 — a MEMORY's `init` must not switch reset-init off for the scalar flops.
    ///
    /// This is the shape that produced mununu#577, reduced from the real dump: an array state
    /// carrying the `init` yosys emits for every memory, beside an async-reset register carrying
    /// none. The old guard was per-design (`if any Init exists { return unchanged }`), so that one
    /// array line left `q` free at cycle 0 — and a free cycle-0 state over-approximates
    /// reachability, which makes a `VIOLATED` unsound.
    ///
    /// The assertion is that `q` gets its RESET value (5), not merely that some init appeared: an
    /// implementation that injected 0 would be equally "fixed" and equally wrong, since 0 is the
    /// value the engines already defaulted to. And the array's own init must survive untouched —
    /// injecting a `constd` at an array sort emits ill-typed BTOR2.
    #[test]
    fn a_memory_init_no_longer_suppresses_reset_init_for_the_scalar_flops() {
        // `q` is async-reset to 5; `mem` is a memory with the init yosys always emits.
        let btor2 = "1 sort bitvec 1\n\
                     2 input 1 rst_n\n\
                     3 sort bitvec 4\n\
                     4 state 3 q\n\
                     5 const 3 0101\n\
                     6 input 3 d\n\
                     7 ite 3 2 6 5\n\
                     8 next 3 4 7\n\
                     9 sort bitvec 8\n\
                     10 sort array 3 9\n\
                     11 state 10 mem\n\
                     12 const 9 00000000\n\
                     13 init 10 11 12\n";

        let out =
            inject_reset_init(btor2, &[("rst_n".into(), 1)], &[]).expect("array-bearing model");

        assert!(
            out.contains("init 3 4 "),
            "the scalar flop must get an init — one array init used to suppress all of them:\n{out}"
        );
        assert!(
            out.contains("constd 3 5"),
            "and it must be the RESET value 5, not the 0 the engines already default to:\n{out}"
        );
        assert_eq!(
            out.matches("init 10 11").count(),
            1,
            "the memory's own init is authoritative and must survive exactly once:\n{out}"
        );
        assert!(
            !out.contains("constd 10 "),
            "a constd at an ARRAY sort is ill-typed BTOR2 and must never be emitted:\n{out}"
        );
    }

    /// A cutpoint is free at EVERY cycle, not merely at cycle 0 — reset-init must leave it alone.
    ///
    /// `--cutpoint` and submodule blackboxing both produce a state cell with no `next`. Pinning its
    /// cycle-0 value removes start states, so — unlike the mununu#577 defect, which was unsound for
    /// VIOLATED — this direction would be unsound for **HOLDS**. Fixing one must not introduce the
    /// other, which is why the exclusion is asserted rather than left to the array filter.
    #[test]
    fn a_cutpoint_state_is_left_free_because_no_reset_reaches_it() {
        let btor2 = "1 sort bitvec 1\n\
                     2 input 1 rst_n\n\
                     3 sort bitvec 4\n\
                     4 state 3 q\n\
                     5 const 3 0101\n\
                     6 input 3 d\n\
                     7 ite 3 2 6 5\n\
                     8 next 3 4 7\n\
                     9 state 3 cutpoint_net\n";

        let out = inject_reset_init(btor2, &[("rst_n".into(), 1)], &[]).expect("cutpoint model");

        assert!(
            out.contains("constd 3 5"),
            "the reset register is still established:\n{out}"
        );
        assert!(
            !out.contains("init 3 9 "),
            "the cutpoint has no `next`, so it is free by construction and must stay free:\n{out}"
        );
    }

    use super::*;
    use crate::adapter::btor2::bit_blast::eval_const_value;

    /// Resolve a state cell's init value (mirrors how the exact engine's
    /// `initial_state_bdd` reads the BTOR2 init), for assertions.
    fn init_value(content: &str, state_symbol: &str) -> Option<u128> {
        let file = parser::parse(content).ok()?;
        let symbols = parser::collect_symbols(&file);
        let state_nid = file.lines.iter().find_map(|l| match &l.node {
            Node::State { .. } if symbols.get(&l.nid).map(String::as_str) == Some(state_symbol) => {
                Some(l.nid)
            }
            _ => None,
        })?;
        let value_op = file.lines.iter().find_map(|l| match &l.node {
            Node::Init { state, value, .. } if *state == state_nid => Some(*value),
            _ => None,
        })?;
        // The init value operand references a const line; resolve its value.
        file.lines.iter().find_map(|l| {
            if l.nid != value_op.nid() {
                return None;
            }
            match &l.node {
                Node::Const {
                    value: crate::adapter::btor2::ast::ConstValue::Dec(d),
                    ..
                } => Some(*d as u128),
                _ => None,
            }
        })
    }

    /// The value the injected `init` of `state_symbol` gives it, in full, at the cell's width.
    fn init_value_wide(content: &str, state_symbol: &str) -> Option<BigUint> {
        let file = parser::parse(content).ok()?;
        let symbols = parser::collect_symbols(&file);
        let (state_nid, sort) = file.lines.iter().find_map(|l| match &l.node {
            Node::State { sort, .. }
                if symbols.get(&l.nid).map(String::as_str) == Some(state_symbol) =>
            {
                Some((l.nid, *sort))
            }
            _ => None,
        })?;
        let value_op = file.lines.iter().find_map(|l| match &l.node {
            Node::Init { state, value, .. } if *state == state_nid => Some(*value),
            _ => None,
        })?;
        let width = parser::bv_width(&file, sort)?;
        match &file.lookup(value_op.nid())?.node {
            Node::Const { value, .. } => Some(eval_const_value(value, width).ok()?.to_biguint()),
            _ => None,
        }
    }

    /// mununu#1284 — what varies: the width of the register, the spelling of its reset literal,
    /// and whether the model reads a memory (the pass once had a second reader for that case;
    /// it has one now). Every case starts the register at the literal's full value.
    #[test]
    fn x1284_a_reset_value_is_written_at_the_registers_full_width_with_or_without_a_memory() {
        let top_bit_200 = BigUint::from(1u8) << 199u32;
        let ones = |w: u32| (BigUint::from(1u8) << w) - BigUint::from(1u8);
        let cases: Vec<(&str, u32, String, BigUint)> = vec![
            (
                "small decimal",
                200,
                "constd 2 5".to_string(),
                BigUint::from(5u8),
            ),
            (
                "hex, bit 199 set",
                200,
                format!("consth 2 8{}", "0".repeat(49)),
                top_bit_200.clone(),
            ),
            (
                "binary, bit 199 set",
                200,
                format!("const 2 1{}", "0".repeat(199)),
                top_bit_200.clone(),
            ),
            ("ones, 200 bits", 200, "ones 2".to_string(), ones(200)),
            ("ones, 128 bits", 128, "ones 2".to_string(), ones(128)),
            ("ones, 129 bits", 129, "ones 2".to_string(), ones(129)),
            ("ones, 8 bits", 8, "ones 2".to_string(), ones(8)),
        ];
        for (label, width, literal, want) in &cases {
            let design = format!(
                "1 sort bitvec 1\n2 sort bitvec {width}\n3 input 1 rst\n4 state 2 q\n\
                 5 {literal}\n6 ite 2 3 5 4\n7 next 2 4 6\n"
            );
            // The same design reading a memory: a `read` has no known value, and the reset
            // value does not depend on it.
            let with_memory =
                format!("{design}8 sort array 1 1\n9 state 8 mem\n10 read 1 9 3\n11 output 10 o\n");
            for (reader, content) in [("no memory", &design), ("memory", &with_memory)] {
                let out = inject_reset_init(content, &[("rst".to_string(), 0)], &[])
                    .unwrap_or_else(|e| panic!("{label} / {reader}: {}", e.message));
                assert_eq!(
                    init_value_wide(&out, "q").as_ref(),
                    Some(want),
                    "{label} / {reader}: the register starts at its reset value in full\n{out}"
                );
            }
        }
    }

    /// mununu#1283 — a design that reads a memory and whose reset value is COMPUTED (not a
    /// literal on the reset mux's arm) gets that value. The reader this replaced only took a
    /// literal arm there and left such a register free; the withheld `VIOLATED` of mununu#577
    /// covered for it, and that withholding is gone.
    ///
    /// Also here: a register whose reset arm reads the memory has no known value and stays free.
    #[test]
    fn x1283_a_computed_reset_value_is_read_in_a_design_with_a_memory() {
        const SRC: &str = "\
1 sort bitvec 1
2 sort bitvec 8
3 input 1 rst
4 state 2 q
5 constd 2 5
6 constd 2 3
7 add 2 5 6
8 ite 2 3 7 4
9 next 2 4 8
10 sort array 1 2
11 state 10 mem
12 read 2 11 3
13 state 2 from_mem
14 ite 2 3 12 13
15 next 2 13 14
";
        let out = inject_reset_init(SRC, &[("rst".to_string(), 0)], &[]).expect("readable");
        assert_eq!(
            init_value_wide(&out, "q"),
            Some(BigUint::from(8u8)),
            "`q` resets to 5 + 3:\n{out}"
        );
        assert_eq!(
            init_value_wide(&out, "from_mem"),
            None,
            "a reset value read from a memory word is not known, so the register stays free:\n{out}"
        );
    }

    // Async-reset FSM, active-HIGH reset: `next(fsm) = ite(rst, 1, 2)` — asserting
    // rst forces the reset value 1. No `init` line (the async-reset shape). The
    // injection must init fsm at its reset value 1, NOT the power-on default 0.
    const ASYNC_RESET_HIGH: &str = r#"1 sort bitvec 1
2 sort bitvec 2
3 state 2 fsm
4 constd 2 1
5 constd 2 2
6 input 1 rst
7 ite 2 6 4 5
8 next 2 3 7
"#;

    #[test]
    fn injects_reset_value_as_init_active_high() {
        // Active-high reset ⇒ inactive level 0 ⇒ asserted level 1.
        let out = inject_reset_init(ASYNC_RESET_HIGH, &[("rst".to_string(), 0)], &[]).unwrap();
        assert_eq!(
            init_value(&out, "fsm"),
            Some(1),
            "fsm must init at the reset value 1, not the power-on default 0; got:\n{out}"
        );
    }

    #[test]
    fn injects_reset_value_as_init_active_low() {
        // Active-low reset shape: `next(fsm) = ite(rst_ni, 2, 1)` — rst_ni LOW
        // (asserted) selects the reset value 1. Inactive level 1 ⇒ asserted 0.
        let src = r#"1 sort bitvec 1
2 sort bitvec 2
3 state 2 fsm
4 constd 2 1
5 constd 2 2
6 input 1 rst_ni
7 ite 2 6 5 4
8 next 2 3 7
"#;
        let out = inject_reset_init(src, &[("rst_ni".to_string(), 1)], &[]).unwrap();
        assert_eq!(
            init_value(&out, "fsm"),
            Some(1),
            "fsm must init at the reset value 1 for an active-low reset; got:\n{out}"
        );
    }

    /// mununu#1280 — the lift of the issue's `tog` (`MUNUNU_SHADOW_BTOR2_DUMP`, the reset still an
    /// input): `a_q` toggles under an enable in an `always_ff @(posedge clk_i)` with no reset,
    /// the unnamed cell 8 is `b_q`, reset to 0.
    const TOG_1280: &str = "1 sort bitvec 1\n2 input 1 clk_i\n3 input 1 en_i\n4 input 1 rst_ni\n\
                            5 state 1 a_q\n6 output 5 a_o\n7 const 1 0\n8 state 1\n9 ite 1 4 8 7\n\
                            10 output 9 b_o\n11 uext 1 9 0 b_q\n17 not 1 5\n18 ite 1 3 17 5\n\
                            19 next 1 5 18\n20 not 1 9\n21 ite 1 3 20 9\n22 ite 1 4 21 7\n\
                            23 next 1 8 22\n";

    /// The state cells of `out` that carry an `init`, by node id.
    fn inited(out: &str) -> Vec<Nid> {
        let file = parser::parse(out).expect("output parses");
        let mut v: Vec<Nid> = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Init { state, .. } => Some(*state),
                _ => None,
            })
            .collect();
        v.sort_unstable();
        v
    }

    /// mununu#1280 — a register no reset reaches gets no `init`.
    ///
    /// The pass simulated one reset cycle from zero in every cell and wrote what came out, so
    /// `a_q` was given `init 0`: a power-up the design does not promise. `a_o == b_o` then held
    /// on a model that could only start with the two equal, and SymbiYosys refutes it at step 2.
    #[test]
    fn x1280_a_register_no_reset_reaches_is_left_free() {
        let out = inject_reset_init(TOG_1280, &[("rst_ni".into(), 1)], &[]).expect("simulable");
        assert_eq!(
            inited(&out),
            vec![8],
            "`b_q` (cell 8) starts at its reset value; `a_q` (cell 5) has none and stays free:\n{out}"
        );
    }

    /// The class of mununu#1280: what the next-value of an init-less cell reads during the reset
    /// cycle. Only a value the resets and constants fix becomes an `init`; every other cell stays
    /// free, with or without a memory in the model.
    #[test]
    fn every_source_of_a_post_reset_value_is_an_init_or_left_free() {
        /// A case, its model, the cells expected to carry an init, and one of them with its value.
        type Case = (
            &'static str,
            &'static str,
            &'static [Nid],
            Option<(&'static str, u128)>,
        );
        let cases: &[Case] = &[
            (
                "the reset arm is a literal",
                "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst\n4 input 2 d\n5 state 2 q\n\
                 6 constd 2 2\n7 ite 2 3 6 4\n8 next 2 5 7\n",
                &[5],
                Some(("q", 2)),
            ),
            (
                "the reset arm is computed from constants",
                "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst\n4 input 2 d\n5 state 2 q\n\
                 6 constd 2 2\n7 constd 2 1\n8 add 2 6 7\n9 ite 2 3 8 4\n10 next 2 5 9\n",
                &[5],
                Some(("q", 3)),
            ),
            (
                "the reset is read through a negated operand",
                "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 rst\n4 input 2 d\n5 state 2 q\n\
                 6 constd 2 2\n7 ite 2 -3 4 6\n8 next 2 5 7\n",
                &[5],
                Some(("q", 2)),
            ),
            (
                "no reset: the cell holds or toggles its own value",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 en\n5 state 1 q\n6 not 1 5\n\
                 7 ite 1 4 6 5\n8 next 1 5 7\n",
                &[],
                None,
            ),
            (
                "no reset: the cell loads a data input",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q\n6 next 1 5 4\n",
                &[],
                None,
            ),
            (
                "the reset arm is the cell itself (it holds through reset)",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q\n6 ite 1 3 5 4\n\
                 7 next 1 5 6\n",
                &[],
                None,
            ),
            (
                "no reset: the cell copies a register that has one, and has its value one \
                 reset cycle later (mununu#1448; free while one reset cycle was read)",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q1\n6 zero 1\n\
                 7 ite 1 3 6 4\n8 next 1 5 7\n9 state 1 q2\n10 next 1 9 5\n",
                &[5, 9],
                Some(("q2", 0)),
            ),
            (
                "the reset mux is chosen by a cell with no reset",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 sel\n6 next 1 5 5\n\
                 7 state 1 q\n8 zero 1\n9 ite 1 5 8 4\n10 next 1 7 9\n",
                &[],
                None,
            ),
            (
                "the reset fixes the value through an absorbing operand",
                "1 sort bitvec 1\n3 input 1 rst\n5 state 1 q\n6 and 1 -3 5\n7 next 1 5 6\n",
                &[5],
                Some(("q", 0)),
            ),
            (
                "an ite on an unknown condition whose arms agree: the value the arms share \
                 (mununu#1448; left free while values were read a word at a time)",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q\n6 zero 1\n\
                 7 ite 1 4 6 6\n8 next 1 5 7\n",
                &[5],
                Some(("q", 0)),
            ),
        ];
        for (case, model, want, value) in cases {
            let out = inject_reset_init(model, &[("rst".into(), 0)], &[]).expect(case);
            assert_eq!(&inited(&out), want, "{case}:\n{out}");
            if let Some((name, v)) = value {
                assert_eq!(init_value(&out, name), Some(*v), "{case}:\n{out}");
            }
        }
    }

    #[test]
    fn no_op_without_resets() {
        let out = inject_reset_init(ASYNC_RESET_HIGH, &[], &[]).unwrap();
        assert_eq!(out, ASYNC_RESET_HIGH, "empty resets ⇒ unchanged");
    }

    /// mununu#1431 — the class: where a register's start value comes from under a declared
    /// reset. The rule: a register the reset assigns starts at its reset value, whatever its
    /// declaration initializer; a register the reset does not assign keeps the start value it
    /// has. Each case is the lift of the RTL in its name; `rst` is declared at the level given.
    #[test]
    fn x1431_under_a_declared_reset_a_register_starts_at_what_the_reset_gives_it() {
        /// What a cell starts at after the pass.
        #[derive(Debug, PartialEq)]
        enum Start {
            At(u128),
            Free,
        }
        use Start::{At, Free};
        struct Case {
            what: &'static str,
            model: &'static str,
            /// The declared reset as the pin that holds it: `(name, inactive value)`.
            reset: (&'static str, u64),
            /// Each register and where it starts.
            starts: &'static [(&'static str, Start)],
            /// Whether the pass leaves the text as it was.
            unchanged: bool,
        }
        // `logic [1:0] q = 0; always_ff @(posedge clk) if (!rst_n) q <= 3; else if (step && q
        // < 2) q <= q + 1;` — the issue's design, as yosys lifts it.
        const INIT_0_RESET_3_ACTIVE_LOW: &str = "\
1 sort bitvec 1
2 input 1 clk
3 input 1 rst_n
4 input 1 step
5 sort bitvec 2
6 const 5 00
7 state 5 q
8 init 5 7 6
10 const 5 11
11 const 5 01
12 add 5 7 11
13 const 5 10
14 ult 1 7 13
15 and 1 4 14
16 ite 5 15 12 7
17 ite 5 3 16 10
18 next 5 7 17
";
        // The same register behind `always_ff @(posedge clk or negedge rst_n)`: after
        // `async2sync` the cell is unnamed and the register's name is on the mux of the reset.
        const INIT_0_RESET_3_ASYNC: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 step
5 sort bitvec 2
6 const 5 11
7 const 5 00
8 state 5 q
9 init 5 8 7
10 ite 5 3 8 6
12 uext 5 10 0 q_r
13 const 5 01
14 add 5 10 13
19 ite 5 3 14 6
20 next 5 8 19
";
        // `logic [1:0] q = 2; if (rst) q <= 1; else q <= 2;`, active high.
        const INIT_2_RESET_1_ACTIVE_HIGH: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 state 2 q
4 constd 2 1
5 constd 2 2
6 input 1 rst
7 ite 2 6 4 5
8 next 2 3 7
9 init 2 3 5
";
        // The initializer and the reset value agree.
        const INIT_1_RESET_1: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 state 2 q
4 constd 2 1
5 constd 2 2
6 input 1 rst
7 ite 2 6 4 5
8 next 2 3 7
9 init 2 3 4
";
        // `logic q = 1; always_ff @(posedge clk) if (en) q <= !q;` — no reset reaches it, and
        // `en` is a free input during the reset.
        const INIT_NO_RESET: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 en
5 state 1 q
6 not 1 5
7 ite 1 4 6 5
8 next 1 5 7
9 one 1
10 init 1 5 9
";
        // `logic q = 1; always_ff @(posedge clk) q <= d;` — it loads an input, no reset.
        const INIT_NO_RESET_LOADS_INPUT: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 q
6 next 1 5 4
9 one 1
10 init 1 5 9
";
        // `logic q = 1; if (rst) q <= q; else q <= d;` — it holds through reset.
        const INIT_HOLDS_THROUGH_RESET: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 q
6 ite 1 3 5 4
7 next 1 5 6
9 one 1
10 init 1 5 9
";
        // `logic q = 1; if (rst) q <= d; else q <= q;` — in reset it loads an input.
        const INIT_RESET_LOADS_INPUT: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 q
6 ite 1 3 4 5
7 next 1 5 6
9 one 1
10 init 1 5 9
";
        // `logic q2 = 1; if (rst) begin q1 <= 0; q2 <= q1; end else …` — in reset `q2` loads
        // another register, which the reset assigns.
        const INIT_RESET_LOADS_REGISTER: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 q1
6 zero 1
7 ite 1 3 6 4
8 next 1 5 7
9 state 1 q2
10 ite 1 3 5 9
11 next 1 9 10
12 one 1
13 init 1 9 12
";
        // Two initialised registers; the reset assigns `a` (to 0) and not `b`.
        const PARTIAL_RESET: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 a
6 zero 1
7 ite 1 3 6 4
8 next 1 5 7
9 state 1 b
10 next 1 9 4
12 one 1
13 init 1 5 12
14 init 1 9 12
";
        // No initializer, no reset: free, as before.
        const NEITHER: &str = "\
1 sort bitvec 1
3 input 1 rst
4 input 1 d
5 state 1 q
6 next 1 5 4
";
        // A memory with the `init` yosys writes, and a cutpoint with one: neither is a
        // register the reset assigns.
        const MEMORY_AND_CUTPOINT: &str = "\
1 sort bitvec 1
3 input 1 rst
4 sort bitvec 2
5 sort array 1 4
6 state 5 mem
7 const 4 00
8 init 5 6 7
9 state 4 cut
10 init 4 9 7
";
        let cases = [
            Case {
                what: "initializer 0, synchronous active-low reset to 3 (the issue)",
                model: INIT_0_RESET_3_ACTIVE_LOW,
                reset: ("rst_n", 1),
                starts: &[("q", At(3))],
                unchanged: false,
            },
            Case {
                what: "initializer 0, asynchronous active-low reset to 3 (`async2sync`)",
                model: INIT_0_RESET_3_ASYNC,
                reset: ("rst_n", 1),
                starts: &[("q", At(3))],
                unchanged: false,
            },
            Case {
                what: "initializer 2, active-high reset to 1",
                model: INIT_2_RESET_1_ACTIVE_HIGH,
                reset: ("rst", 0),
                starts: &[("q", At(1))],
                unchanged: false,
            },
            Case {
                what: "the same register, the reset declared at the other level: the cycle \
                       with `rst = 0` gives it 2, which is its initializer",
                model: INIT_2_RESET_1_ACTIVE_HIGH,
                reset: ("rst", 1),
                starts: &[("q", At(2))],
                unchanged: true,
            },
            Case {
                what: "initializer and reset value equal",
                model: INIT_1_RESET_1,
                reset: ("rst", 0),
                starts: &[("q", At(1))],
                unchanged: true,
            },
            Case {
                what: "initializer only, and an input may toggle the register during reset \
                       (mununu#1448: any value; the initializer while one cycle was read)",
                model: INIT_NO_RESET,
                reset: ("rst", 0),
                starts: &[("q", Free)],
                unchanged: false,
            },
            Case {
                what: "initializer only, and the register loads an input at every cycle \
                       (mununu#1448: any value)",
                model: INIT_NO_RESET_LOADS_INPUT,
                reset: ("rst", 0),
                starts: &[("q", Free)],
                unchanged: false,
            },
            Case {
                what: "initializer, and the register holds its value through reset",
                model: INIT_HOLDS_THROUGH_RESET,
                reset: ("rst", 0),
                starts: &[("q", At(1))],
                unchanged: true,
            },
            Case {
                what: "initializer, and in reset the register loads an input",
                model: INIT_RESET_LOADS_INPUT,
                reset: ("rst", 0),
                starts: &[("q", Free)],
                unchanged: false,
            },
            Case {
                what: "initializer, and in reset the register loads another register, which \
                       the reset assigns: that register's reset value, one cycle later \
                       (mununu#1448; any value while one cycle was read)",
                model: INIT_RESET_LOADS_REGISTER,
                reset: ("rst", 0),
                starts: &[("q1", At(0)), ("q2", At(0))],
                unchanged: false,
            },
            Case {
                what: "two initialised registers: the reset assigns one, the other loads an \
                       input at every cycle",
                model: PARTIAL_RESET,
                reset: ("rst", 0),
                starts: &[("a", At(0)), ("b", Free)],
                unchanged: false,
            },
            Case {
                what: "no initializer, no reset",
                model: NEITHER,
                reset: ("rst", 0),
                starts: &[("q", Free)],
                unchanged: true,
            },
            Case {
                what: "a memory's `init` and a cutpoint's",
                model: MEMORY_AND_CUTPOINT,
                reset: ("rst", 0),
                starts: &[],
                unchanged: true,
            },
        ];
        for case in &cases {
            let (name, inactive) = case.reset;
            let out = inject_reset_init(case.model, &[(name.to_string(), inactive)], &[])
                .unwrap_or_else(|e| panic!("{}: {}", case.what, e.message));
            assert_eq!(out == case.model, case.unchanged, "{}:\n{out}", case.what);
            let file = parser::parse(&out)
                .unwrap_or_else(|e| panic!("{}: the output parses: {}", case.what, e.message));
            for (register, want) in case.starts {
                let inits = file
                    .lines
                    .iter()
                    .filter(|l| {
                        matches!(&l.node, Node::Init { state, .. }
                            if matches!(file.lookup(*state).map(|s| &s.node),
                                Some(Node::State { symbol: Some(s), .. }) if s == register))
                    })
                    .count();
                let got = match init_value_wide(&out, register) {
                    Some(v) => At(u128::try_from(v).expect("a small value")),
                    None => Free,
                };
                assert_eq!(&got, want, "{}: `{register}`\n{out}", case.what);
                assert_eq!(
                    inits,
                    usize::from(*want != Free),
                    "{}: `{register}` has one `init` line or none\n{out}",
                    case.what
                );
            }
            // With no reset declared the model is the design's own, initializers included.
            assert_eq!(
                inject_reset_init(case.model, &[], &[]).expect("no reset"),
                case.model,
                "{}",
                case.what
            );
        }
    }

    /// The cells of `out` and where each starts: its `init` value, or `None` for any value.
    fn starts(out: &str) -> Vec<(String, Option<u128>)> {
        let file = parser::parse(out).expect("the output parses");
        let names = parser::canonical_register_names(&file);
        let sim = Sim::new(&file);
        let at = sim.initial_state();
        let mut v: Vec<(String, Option<u128>)> = sim
            .cells
            .iter()
            .map(|c| {
                (
                    names
                        .get(&c.nid)
                        .cloned()
                        .unwrap_or_else(|| format!("n{}", c.nid)),
                    c.init
                        .and_then(|_| known(&at[&c.nid]))
                        .and_then(|v| v.to_u128()),
                )
            })
            .collect();
        v.sort();
        v
    }

    /// mununu#1448 — the class: what the reset has to pass through, or wait for, before it
    /// reaches a register. The rule: the declared reset is applied until the design settles,
    /// with the pins tied first. Each model is the lift of the RTL in its comment
    /// (`MUNUNU_SHADOW_BTOR2_DUMP` on the design with nothing declared, trimmed to the
    /// registers); the reset is `rst_n`, active low, unless the case says otherwise.
    #[test]
    fn x1448_the_reset_is_applied_until_the_design_settles() {
        // `logic [1:0] q_r = 0; if (en) begin if (!rst_n) q_r <= 3; else if (step && q_r < 2)
        // q_r <= q_r + 1; end` — the reset branch under an enable.
        const UNDER_ENABLE: &str = "\
1 sort bitvec 1
3 input 1 en
4 input 1 rst_n
5 input 1 step
6 sort bitvec 2
7 const 6 00
8 state 6 q_r
9 init 6 8 7
11 const 6 11
12 const 6 01
13 add 6 8 12
14 const 6 10
15 ult 1 8 14
16 and 1 5 15
17 ite 6 16 13 8
18 ite 6 4 17 11
19 ite 6 3 18 8
20 next 6 8 19
";
        // `wire rst_i_n = test_mode ? scan_rst_n : rst_n;` and an asynchronous reset to 3 on
        // it, initializer 0 (`async2sync`: the unnamed cell 10 under the mux 13, named `q_r`).
        const SCAN_MUX: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 scan_rst_n
5 input 1 step
6 input 1 test_mode
7 sort bitvec 2
8 const 7 11
9 const 7 00
10 state 7
11 init 7 10 9
12 ite 1 6 4 3
13 ite 7 12 10 8
15 uext 7 13 0 q_r
17 const 7 01
18 add 7 13 17
19 const 7 10
20 ult 1 13 19
21 and 1 5 20
22 ite 7 21 18 13
23 ite 7 12 22 8
24 next 7 10 23
";
        // `if (!rst_n) q_r <= strap ? 3 : 0; else …`, initializer 0.
        const STRAP: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 step
5 input 1 strap
6 sort bitvec 2
7 const 6 00
8 state 6 q_r
9 init 6 8 7
11 const 6 11
12 ite 6 5 11 7
13 const 6 01
14 add 6 8 13
15 const 6 10
16 ult 1 8 15
17 and 1 4 16
18 ite 6 17 14 8
19 ite 6 3 18 12
20 next 6 8 19
";
        // `logic a = 0; logic [1:0] b = 0; if (!rst_n) begin a <= 1; if (a) b <= 3; end` — the
        // reset branch reads a register: two reset clocks give `b == 3`.
        const TWO_CYCLES: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 sort bitvec 2
5 const 4 00
6 state 4 b
7 init 4 6 5
9 const 1 0
10 state 1 a
11 init 1 10 9
12 const 4 11
13 ite 4 10 12 6
14 ite 4 3 6 13
15 next 4 6 14
16 const 1 1
17 ite 1 3 10 16
18 next 1 10 17
";
        // `logic r1 = 1; r1 <= rst_n; if (!rst_n && !r1) b <= 3;` — the reset through a
        // registered copy of itself.
        const REGISTERED_COPY: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 sort bitvec 2
5 const 4 00
6 state 4 b
7 init 4 6 5
9 const 1 1
10 state 1 r1
11 init 1 10 9
14 const 4 11
15 not 1 3
16 not 1 10
17 and 1 15 16
18 ite 4 17 14 6
19 next 4 6 18
20 next 1 10 3
";
        // `s1 <= rst_n; s2 <= s1; if (!s2) st_q <= 0; else …` — a synchroniser of two flops,
        // no initializer anywhere (the wrong negative of the issue).
        const TWO_FLOPS: &str = "\
1 sort bitvec 1
3 input 1 done
4 input 1 go
5 input 1 rst_n
6 sort bitvec 2
7 state 6 st_q
10 state 1 s2
11 not 1 10
13 state 1 s1
14 const 6 00
19 const 6 01
22 ite 6 4 19 7
26 ite 6 11 14 22
27 next 6 7 26
28 next 1 10 13
29 next 1 13 5
";
        // `s <= {s[0], rst_n}; if (!s[1]) st_q <= 0; else …` — the same as a shift vector.
        const SHIFT_VECTOR: &str = "\
1 sort bitvec 1
4 input 1 go
5 input 1 rst_n
6 sort bitvec 2
7 state 6 st_q
10 state 6 s
11 slice 1 10 1 1
12 not 1 11
14 const 6 00
19 const 6 01
22 ite 6 4 19 7
26 ite 6 12 14 22
27 next 6 7 26
28 slice 1 10 0 0
29 concat 6 28 5
30 next 6 10 29
";
        // The two flops, and `logic [2:0] tick = 0; if (!s2) tick <= tick + 1;` — a register
        // that counts while the design is in reset.
        const COUNTS_IN_RESET: &str = "\
1 sort bitvec 1
4 input 1 go
5 input 1 rst_n
6 sort bitvec 2
7 state 6 st_q
10 state 1 s2
11 not 1 10
13 state 1 s1
14 const 6 00
19 const 6 01
22 ite 6 4 19 7
26 ite 6 11 14 22
27 next 6 7 26
28 next 1 10 13
29 next 1 13 5
30 sort bitvec 3
31 state 30 tick
32 zero 30
33 init 30 31 32
34 inc 30 31
35 ite 30 10 31 34
36 next 30 31 35
";
        // `logic [1:0] st_q = 0; if (!rst_n) st_q[1] <= 1; else …; st_q[0] <= nx[0];` — the
        // reset loads one bit; yosys lifts the two bits as two cells (6 and 9).
        const ONE_BIT: &str = "\
1 sort bitvec 1
3 input 1 go
4 input 1 rst_n
5 const 1 0
6 state 1
7 init 1 6 5
8 const 1 1
9 state 1
10 init 1 9 5
11 ite 1 4 9 8
12 sort bitvec 2
13 concat 12 11 6
15 const 12 11
16 const 12 00
17 const 12 01
18 eq 1 13 17
19 ite 12 18 16 15
20 ite 12 3 17 16
21 redor 1 13
22 not 1 21
23 ite 12 22 20 19
26 slice 1 23 0 0
27 next 1 6 26
28 slice 1 23 1 1
29 ite 1 4 28 8
30 next 1 9 29
";
        // One 2-bit cell of which the reset loads the top bit: `q <= {1'b1, q[0]}` in reset.
        const PART_OF_A_CELL: &str = "\
1 sort bitvec 1
3 input 1 rst_n
4 input 1 d
6 sort bitvec 2
7 state 6 q
8 const 6 00
9 init 6 7 8
10 slice 1 7 0 0
11 xor 1 10 4
12 const 1 1
13 concat 6 12 11
14 concat 6 4 11
15 ite 6 3 14 13
16 next 6 7 15
";
        struct Case {
            what: &'static str,
            model: &'static str,
            pins: &'static [(&'static str, u64)],
            /// Each register and where it starts: `Some(value)`, or `None` for any value.
            starts: &'static [(&'static str, Option<u128>)],
        }
        let cases = [
            Case {
                what: "reset branch under an enable, the enable free: 3 or the initializer",
                model: UNDER_ENABLE,
                pins: &[],
                starts: &[("q_r", None)],
            },
            Case {
                what: "the same, the enable pinned high: the reset value",
                model: UNDER_ENABLE,
                pins: &[("en", 1)],
                starts: &[("q_r", Some(3))],
            },
            Case {
                what: "the same, the enable pinned low: the reset never acts, the initializer",
                model: UNDER_ENABLE,
                pins: &[("en", 0)],
                starts: &[("q_r", Some(0))],
            },
            Case {
                what: "scan-reset mux, the select free",
                model: SCAN_MUX,
                pins: &[],
                starts: &[("n10", None)],
            },
            Case {
                what: "scan-reset mux, `--pin test_mode=0`: the declared reset is the one",
                model: SCAN_MUX,
                pins: &[("test_mode", 0)],
                starts: &[("n10", Some(3))],
            },
            Case {
                what: "reset value selected by a strap, the strap free",
                model: STRAP,
                pins: &[],
                starts: &[("q_r", None)],
            },
            Case {
                what: "the strap pinned to 0",
                model: STRAP,
                pins: &[("strap", 0)],
                starts: &[("q_r", Some(0))],
            },
            Case {
                what: "the strap pinned to 1",
                model: STRAP,
                pins: &[("strap", 1)],
                starts: &[("q_r", Some(3))],
            },
            Case {
                what: "the reset branch reads a register the reset sets: two cycles",
                model: TWO_CYCLES,
                pins: &[],
                starts: &[("a", Some(1)), ("b", Some(3))],
            },
            Case {
                what: "the reset through a registered copy of itself: two cycles",
                model: REGISTERED_COPY,
                pins: &[],
                starts: &[("b", Some(3)), ("r1", Some(0))],
            },
            Case {
                what: "behind a synchroniser of two flops, no initializer: three cycles",
                model: TWO_FLOPS,
                pins: &[],
                starts: &[("s1", Some(0)), ("s2", Some(0)), ("st_q", Some(0))],
            },
            Case {
                what: "behind a shift-vector synchroniser",
                model: SHIFT_VECTOR,
                pins: &[],
                starts: &[("s", Some(0)), ("st_q", Some(0))],
            },
            Case {
                what: "a register that counts while in reset is at any value; the rest settles",
                model: COUNTS_IN_RESET,
                pins: &[],
                starts: &[
                    ("s1", Some(0)),
                    ("s2", Some(0)),
                    ("st_q", Some(0)),
                    ("tick", None),
                ],
            },
            Case {
                what: "the reset loads one bit, lifted as its own cell: that bit is set, and \
                       the other, which keeps running while the reset is held, follows the \
                       design to the value it stops at (from 2 or 3 the next state is 3)",
                model: ONE_BIT,
                pins: &[],
                starts: &[("n6", Some(1)), ("n9", Some(1))],
            },
            Case {
                what: "the reset loads part of one cell: the cell is at any value (the known \
                       bit is not written, an over-approximation)",
                model: PART_OF_A_CELL,
                pins: &[],
                starts: &[("q", None)],
            },
        ];
        for case in &cases {
            let pins: Vec<(String, u64)> =
                case.pins.iter().map(|(n, v)| (n.to_string(), *v)).collect();
            let out = inject_reset_init(case.model, &[("rst_n".to_string(), 1)], &pins)
                .unwrap_or_else(|e| panic!("{}: {}", case.what, e.message));
            let want: Vec<(String, Option<u128>)> = case
                .starts
                .iter()
                .map(|(n, v)| (n.to_string(), *v))
                .collect();
            assert_eq!(starts(&out), want, "{}:\n{out}", case.what);
            // Every cell has at most one `init` line.
            let file = parser::parse(&out).expect("parses");
            let mut seen = std::collections::HashSet::new();
            for l in &file.lines {
                if let Node::Init { state, .. } = &l.node {
                    assert!(seen.insert(*state), "{}: two inits\n{out}", case.what);
                }
            }
        }
        // The wrong level declared on the synchroniser: the "reset phase" is the design
        // running, and nothing settles behind it.
        let wrong = inject_reset_init(TWO_FLOPS, &[("rst_n".to_string(), 0)], &[]).expect("ok");
        assert_eq!(
            starts(&wrong),
            vec![
                ("s1".to_string(), Some(1)),
                ("s2".to_string(), Some(1)),
                ("st_q".to_string(), None)
            ]
        );
    }
}

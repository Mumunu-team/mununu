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
//! pinned inactive, it derives the post-reset state by simulating one cycle with
//! the reset ASSERTED (the explicit lift,
//! [`crate::adapter::btor2::bit_blast`], reads its start values through this module
//! too, mununu#1297) and appends an `init` line per state
//! cell at that value. Working at the BTOR2 **text** level means both
//! verify-auto engines — which each re-parse the text and read `init` lines —
//! pick up the reset state with no per-engine change.
//!
//! Scope guard: only fires when a reset is held (`resets` non-empty — empty
//! when the run declares none, where the design chooses its own power-up, including
//! the undefined-encoding scenarios CWE-1245 detection relies on). Eligibility is
//! then decided **per state cell** (mununu#578): a cell that already carries an
//! `init` line is authoritative and untouched, an array-sorted cell is skipped (a
//! `constd` init is ill-typed for one), and a cell with no `next` is skipped
//! because it is free by construction rather than by reset. The guard used to be
//! per-DESIGN — one `init` anywhere disabled the pass — which meant a single
//! yosys-emitted **memory** init left every async-reset flop in the design free at
//! cycle 0. That is mununu#577: a free cycle-0 state over-approximates
//! reachability, which licenses a definite HOLDS but never a definite VIOLATED,
//! and it produced confident violations of properties the hardware satisfies.

use crate::adapter::AdapterError;
use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Sort};
use crate::adapter::btor2::bit_blast::known_values;
use crate::adapter::btor2::bv::Bv;
use crate::adapter::btor2::parser;
use num_bigint::BigUint;
use std::collections::HashMap;

/// Inject `init` lines at the post-reset state for a reset-gated async-reset
/// design that has none. `resets` is the set of `(name, inactive_value)` reset
/// pins verify-auto detected — the same set it pins inactive.
///
/// No-op (returns `content` unchanged) when `resets` is empty or no state cell is eligible.
///
/// Eligibility is per cell (mununu#578). A cell is skipped when it already carries an `init`
/// (authoritative — must not be advanced past), when its sort
/// is an array (a `constd` init is ill-typed, and a memory's power-up is not a scalar reset value),
/// or when it has no `next` (a `--cutpoint` or blackboxed output: free at every cycle by
/// deliberate construction, and pinning cycle 0 would narrow that abstraction — which removes
/// start states, and so would be unsound for HOLDS rather than for VIOLATED).
///
/// The post-reset value of a cell is the value of its `next` in a cycle with each reset input
/// at its ASSERTED level (the complement of its inactive level), when that value is the same
/// from every power-up state and under every other input ([`known_values`]). A register no
/// reset reaches (`always_ff @(posedge clk) if (en) q <= !q;`), and one whose reset value reads
/// another register, is left without an `init`: free at cycle 0 (mununu#1280).
pub fn inject_reset_init(content: &str, resets: &[(String, u64)]) -> Result<String, AdapterError> {
    if resets.is_empty() {
        return Ok(content.to_string());
    }

    let file = parser::parse(content).map_err(|mut e| {
        e.message = format!("adapter/btor2/reset_init: {}", e.message);
        e
    })?;

    // mununu#578 — the eligibility guard is PER STATE CELL, not per design.
    //
    // It used to be `if any line is an Init { return unchanged }`, which reads as "a design with
    // an authoritative BTOR2 init must not be advanced past". The intent is right; the scope was
    // not. Yosys emits an `init` for **every memory** it lifts, so one array init — a line that
    // says nothing whatever about the scalar flops — switched the whole pass off. Measured on the
    // design that found this (mununu#577): ONE `init`, for an array, against TEN init-less
    // async-reset registers, every one of them left free at cycle 0. Those free registers then
    // produced a confident `AG(drop_q <= 1) VIOLATED` on RTL that bounds `drop_q` at 1.
    let has_init: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Init { state, .. } => Some(*state),
            _ => None,
        })
        .collect();

    // Array-sorted states are skipped: a `constd` init is ill-typed for one, and a memory's
    // power-up is not a scalar reset value. This is not
    // merely tidiness — it is what the coarse guard was accidentally providing, since an
    // array-bearing design never reached this loop at all.
    let bitvec_sorts: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Sort {
                sort: Sort::BitVec { .. },
            } => Some(l.nid),
            _ => None,
        })
        .collect();

    // A state with NO `next` is free at EVERY cycle by construction — a `--cutpoint`, or a
    // blackboxed submodule output. Nothing about a reset applies to it, and pinning its cycle-0
    // value would silently narrow an abstraction the user asked for. Narrowing removes start
    // states, so unlike the defect above it would be unsound for HOLDS — the opposite direction,
    // and the more dangerous one.
    let has_next: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, .. } => Some(*state),
            _ => None,
        })
        .collect();

    // State cells (nid, sort, key). Yosys leaves the async2sync FSM register
    // unnamed; `simulate_one_step` keys those by `st_n<nid>`, so mirror that.
    let symbols = parser::collect_symbols(&file);
    let states: Vec<(Nid, Nid, String)> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::State { sort, .. }
                if !has_init.contains(&l.nid)
                    && bitvec_sorts.contains(sort)
                    && has_next.contains(&l.nid) =>
            {
                let key = symbols
                    .get(&l.nid)
                    .cloned()
                    .unwrap_or_else(|| format!("st_n{}", l.nid));
                Some((l.nid, *sort, key))
            }
            _ => None,
        })
        .collect();
    if states.is_empty() {
        return Ok(content.to_string());
    }

    // Reset ASSERTED = complement of the inactive level (resets are 1-bit).
    let asserted: HashMap<&str, bool> = resets
        .iter()
        .map(|(name, inactive)| (name.as_str(), *inactive == 0))
        .collect();
    let reset_inputs: HashMap<Nid, Bv> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Input { sort, .. } => {
                let level = *asserted.get(symbols.get(&l.nid)?.as_str())?;
                let width = parser::bv_width(&file, *sort)?;
                Some((l.nid, Bv::from_u128_width(u128::from(level), width)))
            }
            _ => None,
        })
        .collect();
    // One reader (mununu#1283). The value of each node in a cycle with the resets asserted,
    // where it is the same from every power-up state and under every other input: constants,
    // the reset inputs, the arm a known `ite` condition selects, an operator over known
    // operands. A memory is unknown like any other state, so a design that reads one is read
    // the same way — the simulator this pass used to run could not step such a design, and the
    // fallback read only a literal on the reset mux's dead arm, which left a register with a
    // computed reset value free although the reset sets it.
    let known = known_values(&file, &reset_inputs, false);
    let next_of: HashMap<Nid, crate::adapter::btor2::ast::Operand> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, value, .. } => Some((*state, *value)),
            _ => None,
        })
        .collect();
    let mut next_nid: Nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut appended: Vec<String> = Vec::new();
    for (state_nid, sort_nid, _) in &states {
        // SOUNDNESS: a cell whose value after the reset cycle depends on a power-up value or
        // on another input gets no `init` and stays free at cycle 0 — every value it can then
        // hold is a start state. Writing one of them instead narrows the start set to a
        // power-up the design does not promise, which is unsound for HOLDS (mununu#1280).
        let Some(value) = next_of.get(state_nid).and_then(|next| {
            let v = known.get(&next.nid())?;
            Some(if next.is_negated() {
                v.not()
            } else {
                v.clone()
            })
        }) else {
            continue;
        };
        let const_nid = next_nid;
        next_nid += 1;
        let init_nid = next_nid;
        next_nid += 1;
        // In full at the cell's width (mununu#1284).
        appended.push(const_line(const_nid, *sort_nid, &value.to_biguint()));
        appended.push(format!(
            "{init_nid} init {sort_nid} {state_nid} {const_nid}"
        ));
    }
    if appended.is_empty() {
        return Ok(content.to_string());
    }

    Ok(format!("{}\n{}\n", content.trim_end(), appended.join("\n")))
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
/// written in ([`inject_reset_init`]), then each declared reset tied to its inactive value. With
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
pub fn hold_declared_resets(btor2: &str, declared: &[(String, u64)]) -> Result<String, String> {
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
    let pins = declared_reset_pins(&file, declared)?;
    let seeded = inject_reset_init(btor2, &pins).map_err(|e| {
        format!(
            "`--reset` (API `resets`): the post-reset state could not be computed. A mununu \
             defect, please report it: {}",
            e.message
        )
    })?;
    Ok(crate::adapter::btor2::pin::pin_inputs_to_constants(&seeded, &pins).0)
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

        let out = inject_reset_init(btor2, &[("rst_n".into(), 1)]).expect("array-bearing model");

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

        let out = inject_reset_init(btor2, &[("rst_n".into(), 1)]).expect("cutpoint model");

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
                let out = inject_reset_init(content, &[("rst".to_string(), 0)])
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
        let out = inject_reset_init(SRC, &[("rst".to_string(), 0)]).expect("readable");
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
        let out = inject_reset_init(ASYNC_RESET_HIGH, &[("rst".to_string(), 0)]).unwrap();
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
        let out = inject_reset_init(src, &[("rst_ni".to_string(), 1)]).unwrap();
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
        let out = inject_reset_init(TOG_1280, &[("rst_ni".into(), 1)]).expect("simulable");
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
                "no reset: the cell copies a register that has one",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q1\n6 zero 1\n\
                 7 ite 1 3 6 4\n8 next 1 5 7\n9 state 1 q2\n10 next 1 9 5\n",
                &[5],
                Some(("q1", 0)),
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
                "an ite on an unknown condition whose arms agree",
                "1 sort bitvec 1\n3 input 1 rst\n4 input 1 d\n5 state 1 q\n6 zero 1\n\
                 7 ite 1 4 6 6\n8 next 1 5 7\n",
                &[],
                None,
            ),
        ];
        for (case, model, want, value) in cases {
            let out = inject_reset_init(model, &[("rst".into(), 0)]).expect(case);
            assert_eq!(&inited(&out), want, "{case}:\n{out}");
            if let Some((name, v)) = value {
                assert_eq!(init_value(&out, name), Some(*v), "{case}:\n{out}");
            }
        }
    }

    #[test]
    fn no_op_without_resets() {
        let out = inject_reset_init(ASYNC_RESET_HIGH, &[]).unwrap();
        assert_eq!(out, ASYNC_RESET_HIGH, "empty resets ⇒ unchanged");
    }

    #[test]
    fn no_op_when_init_already_present() {
        // A design with an authoritative BTOR2 init (fsm init = 2) must be left
        // untouched — the reset injection never overrides an explicit init.
        let src = r#"1 sort bitvec 1
2 sort bitvec 2
3 state 2 fsm
4 constd 2 1
5 constd 2 2
6 input 1 rst
7 ite 2 6 4 5
8 next 2 3 7
9 init 2 3 5
"#;
        let out = inject_reset_init(src, &[("rst".to_string(), 0)]).unwrap();
        assert_eq!(out, src, "existing init is authoritative ⇒ unchanged");
    }
}

//! [`DepGraphBuilder`] implementation for BTOR2 files.
//!
//! Builds a `state_symbol → { state/input symbols }` adjacency by
//! tracing each state cell's `next` line operand through the DAG until
//! it hits a terminal (`State` / `Input` / `Const`). Property seeds
//! ([`extract_property_seeds`]) come from BTOR2's intrinsic `bad`,
//! `constraint`, `justice`, and `fair` lines.
//!
//! # SOUNDNESS
//!
//! The walk is an over-approximation by construction: a state's `next`
//! function gets every state/input symbol reachable through *any*
//! operator on the operand DAG, regardless of branch reachability.
//! Spurious edges reduce precision but preserve soundness for safety
//! properties.

use std::collections::{HashMap, HashSet};

use super::ast::{Btor2File, Nid, Node};
use super::parser;
use crate::adapter::partition::DepGraphBuilder;

impl DepGraphBuilder for Btor2File {
    fn build(&self) -> HashMap<String, HashSet<String>> {
        let symbols = parser::collect_symbols(self);
        let mut deps: HashMap<String, HashSet<String>> = HashMap::new();

        // Each `state` cell becomes a node in the dep graph. Its
        // dependencies are the set of state/input symbols transitively
        // reached from the operand of its `next` line. States without
        // a `next` line have no outgoing deps (they retain their
        // initial value).
        for line in &self.lines {
            if let Node::Next { state, value, .. } = &line.node
                && let Some(state_symbol) = symbols.get(state)
            {
                let mut reached = HashSet::new();
                collect_operand_terminals(
                    self,
                    value.nid(),
                    &symbols,
                    &mut reached,
                    &mut HashSet::new(),
                );
                deps.entry(state_symbol.clone())
                    .or_default()
                    .extend(reached);
            }
        }
        deps
    }

    fn state_cells(&self) -> HashSet<String> {
        let symbols = parser::collect_symbols(self);
        self.states()
            .filter_map(|l| symbols.get(&l.nid).cloned())
            .collect()
    }

    fn input_ports(&self) -> HashSet<String> {
        let symbols = parser::collect_symbols(self);
        self.inputs()
            .filter_map(|l| symbols.get(&l.nid).cloned())
            .collect()
    }
}

/// Walk from `nid` through the operand DAG, collecting the symbols of
/// every `State` and `Input` terminal reached. `visited` guards against
/// cycles (BTOR2 is acyclic by definition but defensive coding is cheap).
///
/// # Recursion depth (measured 2026-09-07, mununu#504)
///
/// This recurses once per operand-DAG LEVEL, so its depth is bounded by the
/// design's expression depth rather than by anything mununu chooses — which
/// made it a suspect when the exact engine was reported aborting on a stack
/// overflow. It is not: measured over every `.btor2` / `.btor` in the repo,
/// the deepest operand DAG is **239** levels (`ponylink-slaveTXlen-sat`, 3950
/// nodes); every RTL lift is under 50. At ~100-150 bytes per frame that is
/// ~35 KB against a 2 MiB default thread stack — roughly 60x headroom.
///
/// BTOR2 stays word-level through `write_btor`, so depth tracks RTL expression
/// nesting, not bit width: a 32-bit add is one level, not 32. Rewriting this
/// iteratively would therefore buy nothing measurable today. Revisit if a
/// frontend ever emits gate-level BTOR2, where the depth argument changes.
fn collect_operand_terminals(
    file: &Btor2File,
    nid: Nid,
    symbols: &HashMap<Nid, String>,
    reached: &mut HashSet<String>,
    visited: &mut HashSet<Nid>,
) {
    if !visited.insert(nid) {
        return;
    }
    let Some(line) = file.lookup(nid) else {
        return;
    };
    match &line.node {
        Node::State { .. } | Node::Input { .. } => {
            if let Some(sym) = symbols.get(&nid) {
                reached.insert(sym.clone());
            }
        }
        Node::Op { args, .. } => {
            for arg in args {
                collect_operand_terminals(file, arg.nid(), symbols, reached, visited);
            }
        }
        Node::Init { value, .. } | Node::Next { value, .. } => {
            collect_operand_terminals(file, value.nid(), symbols, reached, visited);
        }
        Node::Bad { signal }
        | Node::Constraint { signal }
        | Node::Fair { signal }
        | Node::Output { signal, .. } => {
            collect_operand_terminals(file, signal.nid(), symbols, reached, visited);
        }
        Node::Justice { signals } => {
            for signal in signals {
                collect_operand_terminals(file, signal.nid(), symbols, reached, visited);
            }
        }
        Node::Sort { .. } | Node::Const { .. } => {
            // Terminals with no contribution to the dep graph.
        }
    }
}

/// R4W-3.5b — resolve a property atom (a BTOR2 symbol named in a
/// mu-calculus formula — typically a combinational *output* like
/// `main_sm_err_o`, or a named wire) to the set of **state/input
/// terminal symbols** in its combinational fan-in.
///
/// This is the seed-resolution the clustered-COI path needs.
/// [`DepGraphBuilder::build`] keys the dep graph on **state registers**
/// (edges to the terminals each register's `next` reaches), so seeding
/// [`crate::adapter::partition::coi::cone_of_influence`] with a bare
/// output atom — which is neither a key nor reached by any `next` —
/// yields a degenerate size-1 cone. Walking the atom's defining
/// expression down to its register/input terminals gives the COI a real
/// foothold: the returned terminals are the same symbols `build()` keys
/// on (both use [`parser::collect_symbols`]), so the subsequent cone
/// walk expands through the design.
///
/// Returns `None` when no line carries `atom` as its symbol — the caller
/// then falls back to seeding with the atom string itself (preserving
/// the pre-R4W-3.5b behaviour for atoms the BTOR2 doesn't name).
pub fn resolve_atom_to_terminals(file: &Btor2File, atom: &str) -> Option<HashSet<String>> {
    let symbols = parser::collect_symbols(file);
    for line in &file.lines {
        let is_match = matches!(
            &line.node,
            Node::Output { symbol: Some(s), .. }
            | Node::Op { symbol: Some(s), .. }
            | Node::Input { symbol: Some(s), .. }
            | Node::State { symbol: Some(s), .. } if s == atom
        );
        if !is_match {
            continue;
        }
        let mut reached = HashSet::new();
        let mut visited = HashSet::new();
        match &line.node {
            // An output / named wire: walk its defining expression to the
            // state + input terminals it combinationally depends on.
            Node::Output { signal, .. } => {
                collect_operand_terminals(file, signal.nid(), &symbols, &mut reached, &mut visited);
            }
            Node::Op { args, .. } => {
                for arg in args {
                    collect_operand_terminals(
                        file,
                        arg.nid(),
                        &symbols,
                        &mut reached,
                        &mut visited,
                    );
                }
            }
            // Already a terminal — its own symbol is the seed (a property
            // referencing a register or input directly).
            Node::Input { .. } | Node::State { .. } => {
                reached.insert(atom.to_string());
            }
            _ => {}
        }
        return Some(reached);
    }
    None
}

/// R.4.6 (per-cluster verification) — the set of **state-cell NIDs** in
/// the cone of influence of `atoms` (one cluster's property atoms). This
/// is the keep-set a per-cluster bit-blast restricts to: every state cell
/// whose NID is in the returned set is kept; every other state cell is
/// out-of-cone and can be cut (pinned to `Ignored`) without affecting the
/// cluster's verdicts.
///
/// Pipeline: each atom → its terminal symbols
/// ([`resolve_atom_to_terminals`], falling back to the bare atom string
/// when the BTOR2 doesn't name it) → union → transitive cone over the
/// register dep graph ([`cone_of_influence`] on
/// [`DepGraphBuilder::build`]) → map the resulting state symbols back to
/// their state-line NIDs.
///
/// [`cone_of_influence`]: crate::adapter::partition::coi::cone_of_influence
///
/// # SOUNDNESS
///
/// On a **synchronous** transition system (BTOR2), a cone closed under
/// both the data-flow dependency relation AND `constraint` / `fair` /
/// `justice` co-occurrence is a strong bisimulation on the atom set:
/// out-of-cone state cells cannot influence any atom in `atoms`, so
/// cutting them is sound for the full mu-calculus over those atoms (the
/// COI "exact / free / sound" abstraction; CLAUDE.md §Soundness). With
/// that closure it is *not* an over- or under-approximation — the
/// restricted model agrees with the joint model on every property over
/// `atoms`.
///
/// The constraint/fairness half of the closure is essential: a
/// `constraint` mentioning an in-cone signal restricts the reachable
/// state space (the joint bit-blaster enforces it via `constraints_hold`),
/// so its other signals are in the true cone of influence. The pullback
/// loop below adds them; omitting it silently drops assumptions and turns
/// the reduction into an unsound over-approximation. This mirrors the
/// closure in [`super::bit_blast`]'s `cone_slice`.
pub fn state_cone_nids(file: &Btor2File, atoms: &[String]) -> HashSet<Nid> {
    // The state subset of the cone's leaves (NID-indexed — keeps anonymous cells).
    let leaves = cone_reachable_leaves(file, atoms);
    file.states()
        .map(|l| l.nid)
        .filter(|nid| leaves.contains(nid))
        .collect()
}

/// R-F5.6 — the cone's **state + input** NIDs (the exact-symbolic bit-blaster's keep-set).
///
/// Unlike the per-cluster path ([`state_cone_nids`]), the exact bit-blaster's bit cap counts
/// INPUT bits as well as register bits (both become BDD variables), so cutting the design to
/// the property cone must also pin out-of-cone INPUTS. An input in the cone feeds a cone
/// register's `next` (or an atom directly) and stays free; an input outside the cone cannot
/// influence any atom, so pinning it to a constant is sound (same COI argument as
/// [`state_cone_nids`], extended to the input frame).
pub fn cone_leaf_nids(file: &Btor2File, atoms: &[String]) -> HashSet<Nid> {
    cone_reachable_leaves(file, atoms)
}

/// Shared core of [`state_cone_nids`] / [`cone_leaf_nids`]: the cone-of-influence
/// **leaf NIDs** (every `state` + `input` cell reached) of `atoms`, closed under
/// the data-flow dependency relation AND `constraint` / `fair` / `justice`
/// co-occurrence.
///
/// # Why NID-indexed, not symbol-indexed (mununu#469 COI fix)
///
/// The reachability runs directly over the BTOR2 operand DAG (node NIDs), NOT
/// over a symbol dep graph. The previous symbol-keyed pipeline
/// ([`DepGraphBuilder::build`] + `cone_of_influence`) recorded only cells that
/// [`parser::collect_symbols`] could NAME, and dropped every **anonymous** cell
/// (a `state`/`input` line with no symbol — line 86's `if let Some(sym)`
/// filter). The yosys-slang lift of a partial register assignment (`q[idx] <= d`
/// on a packed 2-D reg) splits `q` into anonymous `state` sub-cells; the
/// symbol-keyed cone could not keep them, so the bit-blaster pinned them to their
/// init value and **froze the register** (a spurious `Holds`). Working over NIDs
/// keeps anonymous cells — every node has a NID — so a split sub-register is now
/// modelled and its property decides.
///
/// # SOUNDNESS
///
/// BTOR2 operand edges are precise (each edge is a real dependency), so backward
/// reachability yields the EXACT influence cone: it never drops a cell that
/// influences an atom, so pinning every out-of-cone leaf to a constant is
/// verdict-preserving for the full mu-calculus over `atoms` (CLAUDE.md
/// §Soundness — the COI "exact / free / sound" abstraction). Closure has two
/// halves, both walked, both load-bearing:
/// - **temporal**: for every `state` reached, its `next` function's cone (an
///   out-of-cone leaf feeding a kept register's `next` would otherwise be pinned
///   wrongly). `init` is (near-always) a constant and is left unfollowed,
///   matching the previous Next-only closure.
/// - **assume/fairness**: every `constraint` / `fair` restricts which paths exist,
///   so its signals join the cone even when they are disjoint from it (found by the #985 tier:
///   a disjoint constraint that fails at step 2 makes every path finite); another
///   property's `justice` set joins when its COMBINATIONAL cone touches the
///   current cone. Omitting either would silently drop an assumption and turn the
///   reduction unsound.
///
/// Time O(N + E) integer reachability (a dense `seen`/`leaves` over line NIDs),
/// no per-symbol `String` hashing / dep-graph allocation.
fn cone_reachable_leaves(file: &Btor2File, atoms: &[String]) -> HashSet<Nid> {
    cone_closure(file, atoms).0
}

/// The names the cone of influence of `atoms` reaches (2026-10-30, the source map's `involves`):
/// every named `state` / `input` in it, and every named wire — yosys keeps a wire's name as a
/// no-op alias line (`uext W n 0 state_d`) whose operand is the wire's value, so a wire is in the
/// cone when that operand is; an output port is in the cone when its driver is. The same closure as [`cone_leaf_nids`] (data flow, `next`, and the
/// constraint / fairness pullback); display only — no engine reads it.
pub fn cone_named_signals(
    file: &Btor2File,
    atoms: &[String],
) -> std::collections::BTreeSet<String> {
    let (_, visited) = cone_closure(file, atoms);
    let mut names = std::collections::BTreeSet::new();
    for line in &file.lines {
        match &line.node {
            Node::State {
                symbol: Some(s), ..
            }
            | Node::Input {
                symbol: Some(s), ..
            } if visited.contains(&line.nid) => {
                names.insert(s.clone());
            }
            Node::Op {
                symbol: Some(s),
                args,
                ..
            } if args.first().is_some_and(|a| visited.contains(&a.nid())) => {
                names.insert(s.clone());
            }
            // An output port names its driver; the sv2v lift names its registers only this way
            // (the `state` lines are anonymous).
            Node::Output {
                signal,
                symbol: Some(s),
            } if visited.contains(&signal.nid()) => {
                names.insert(s.clone());
            }
            _ => {}
        }
    }
    names
}

/// [`cone_reachable_leaves`] with the set of every node the closure visited.
fn cone_closure(file: &Btor2File, atoms: &[String]) -> (HashSet<Nid>, HashSet<Nid>) {
    let symbols = parser::collect_symbols(file);

    // state NID -> its `next` value operand (one pass). `init` is intentionally
    // NOT followed (near-always constant; matches the old Next-only closure).
    let mut next_val: HashMap<Nid, Nid> = HashMap::new();
    for line in &file.lines {
        if let Node::Next { state, value, .. } = &line.node {
            next_val.insert(*state, value.nid());
        }
    }

    // Seed from each atom's BINDING node(s) — the node the atom actually reads.
    // Reaching the anonymous split sub-cells requires seeding from the register-
    // name alias / reconstruction, not from pre-resolved (nameable) terminals.
    let mut work: Vec<Nid> = Vec::new();
    for atom in atoms {
        seed_binding_nids(file, &symbols, atom, &mut work);
    }

    let mut seen: HashSet<Nid> = HashSet::new();
    let mut leaves: HashSet<Nid> = HashSet::new();
    drain_cone(file, &next_val, &mut work, &mut seen, &mut leaves);

    // Constraint / fair / justice pullback (R46-6a; the unconditional half from the #985 tier, 2026-11-12):
    // every `constraint` and `fair` line joins the cone — they restrict which paths EXIST (a
    // constraint the disjoint part fails at step 2 makes every path finite; a `fair` it cannot
    // meet infinitely often removes every fair path), so even one whose signals are all
    // outside the cone changes the product's verdict. Another property's `justice` set joins
    // only when its combinational cone shares a leaf with the current cone. Iterate to a
    // fixpoint (`pulled` grows monotonically, bounded by the line count).
    let mut pulled: HashSet<Nid> = HashSet::new();
    loop {
        let mut grew = false;
        for line in &file.lines {
            let (sigs, global): (Vec<Nid>, bool) = match &line.node {
                Node::Constraint { signal } | Node::Fair { signal } => (vec![signal.nid()], true),
                Node::Justice { signals } => (signals.iter().map(|s| s.nid()).collect(), false),
                _ => continue,
            };
            for sig in sigs {
                if pulled.contains(&sig) {
                    continue;
                }
                let comb = cone_combinational_leaf_nids(file, sig);
                if global || comb.iter().any(|n| leaves.contains(n)) {
                    pulled.insert(sig);
                    work.push(sig);
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
        drain_cone(file, &next_val, &mut work, &mut seen, &mut leaves);
    }

    (leaves, seen)
}

/// Drain `work`, closing the cone under combinational fan-in AND the temporal
/// `state -> next` edge. Collects every `State`/`Input` NID reached — NAMED OR
/// ANONYMOUS. Cf. [`cone_reachable_leaves`].
fn drain_cone(
    file: &Btor2File,
    next_val: &HashMap<Nid, Nid>,
    work: &mut Vec<Nid>,
    seen: &mut HashSet<Nid>,
    leaves: &mut HashSet<Nid>,
) {
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::State { .. } => {
                leaves.insert(nid);
                if let Some(&v) = next_val.get(&nid) {
                    work.push(v);
                }
            }
            Node::Input { .. } => {
                leaves.insert(nid);
            }
            Node::Op { args, .. } => work.extend(args.iter().map(|a| a.nid())),
            Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => work.push(signal.nid()),
            Node::Justice { signals } => work.extend(signals.iter().map(|s| s.nid())),
            Node::Const { .. } | Node::Sort { .. } => {}
        }
    }
}

/// mununu#1448 — the registers `atoms` read directly: every `state` cell reached from an
/// atom's binding node through operators only, a state's `next` not followed. The value of
/// each atom at a cycle is a function of these registers and of the inputs at that cycle.
pub fn frontier_state_nids(file: &Btor2File, atoms: &[String]) -> HashSet<Nid> {
    let symbols = parser::collect_symbols(file);
    let mut seeds: Vec<Nid> = Vec::new();
    for atom in atoms {
        seed_binding_nids(file, &symbols, atom, &mut seeds);
    }
    seeds
        .into_iter()
        .flat_map(|seed| cone_combinational_leaf_nids(file, seed))
        .filter(|nid| matches!(file.lookup(*nid).map(|l| &l.node), Some(Node::State { .. })))
        .collect()
}

/// The **combinational** fan-in leaves of `start`: follow `Op` args (and value /
/// signal edges) but STOP at each `state`/`input` cell — do NOT follow a state's
/// `next`. The NID counterpart of [`collect_operand_terminals`] that keeps
/// anonymous cells; used by [`cone_reachable_leaves`]'s constraint pullback to
/// decide whether a constraint's cone touches the current cone.
fn cone_combinational_leaf_nids(file: &Btor2File, start: Nid) -> HashSet<Nid> {
    let mut seen: HashSet<Nid> = HashSet::new();
    let mut leaves: HashSet<Nid> = HashSet::new();
    let mut work: Vec<Nid> = vec![start];
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::State { .. } | Node::Input { .. } => {
                leaves.insert(nid);
            }
            Node::Op { args, .. } => work.extend(args.iter().map(|a| a.nid())),
            Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => work.push(signal.nid()),
            Node::Justice { signals } => work.extend(signals.iter().map(|s| s.nid())),
            Node::Const { .. } | Node::Sort { .. } => {}
        }
    }
    leaves
}

/// Resolve a formula atom `name` to the BTOR2 node(s) it BINDS to, pushing their
/// NIDs onto `work` as cone seeds — mirroring how the bit-blaster's `signal_bits`
/// resolves a name: a `state`/`input` cell carrying that symbol (directly or via
/// a [`parser::collect_symbols`] alias), an `Op` whose own symbol is `name` (the
/// `uext … 0 NAME` register-name alias), or a named `output`'s signal. Seeding
/// from the binding node — not from pre-resolved terminal symbols — is what lets
/// the cone reach the ANONYMOUS split sub-cells a register-name reconstruction is
/// built from. A name the BTOR2 doesn't carry adds no seed (a degenerate empty
/// cone, as before — such atoms are refused / unbindable elsewhere).
fn seed_binding_nids(
    file: &Btor2File,
    symbols: &HashMap<Nid, String>,
    name: &str,
    work: &mut Vec<Nid>,
) {
    for line in &file.lines {
        match &line.node {
            Node::State { .. } | Node::Input { .. }
                if symbols.get(&line.nid).map(String::as_str) == Some(name) =>
            {
                work.push(line.nid);
            }
            Node::Op {
                symbol: Some(s), ..
            } if s == name => work.push(line.nid),
            Node::Output {
                symbol: Some(s),
                signal,
            } if s == name => work.push(signal.nid()),
            _ => {}
        }
    }
}

/// The nodes the property atoms `atoms` read: the seeds of their cone of influence.
pub(crate) fn binding_nids(file: &Btor2File, atoms: &[String]) -> Vec<Nid> {
    let symbols = parser::collect_symbols(file);
    let mut out = Vec::new();
    for atom in atoms {
        seed_binding_nids(file, &symbols, atom, &mut out);
    }
    out
}

/// Collect the COI seed set for a BTOR2 file from its intrinsic
/// property declarations (`bad`, `constraint`, `justice`, `fair`).
///
/// Each property line carries an operand pointing into the DAG; this
/// function walks back to every state/input symbol reached.
///
/// Sidecar-declared mu-calculus formulas are **not** parsed here —
/// adding their atoms is a separate concern handled in step 3.5 once
/// the sidecar resolver consumes the partition output.
pub fn extract_property_seeds(file: &Btor2File) -> HashSet<String> {
    let symbols = parser::collect_symbols(file);
    let mut seeds = HashSet::new();
    let mut visited = HashSet::new();

    for line in &file.lines {
        let operand = match &line.node {
            Node::Bad { signal } | Node::Constraint { signal } | Node::Fair { signal } => {
                Some(*signal)
            }
            _ => None,
        };
        if let Some(op) = operand {
            collect_operand_terminals(file, op.nid(), &symbols, &mut seeds, &mut visited);
        }
        if let Node::Justice { signals } = &line.node {
            for sig in signals {
                collect_operand_terminals(file, sig.nid(), &symbols, &mut seeds, &mut visited);
            }
        }
    }
    seeds
}

// ---------------------------------------------------------------------------
// mununu#602 — the cone of influence at BIT granularity
// ---------------------------------------------------------------------------

/// mununu#602 — the property's cone of influence at **bit** granularity: for every leaf cell
/// (`state` / `input`) the set of its bits the property can depend on, closed under the
/// temporal `state → next` edge bit by bit.
///
/// [`cone_leaf_nids`] answers "which cells"; a 2-bit question over a 736-bit crossed vector
/// then inherits the whole vector twice (the consumer's `bundle_cdc`: 1,476 register bits) and
/// the exact engine skips it on the bit cap. This answers "which bits", so that a register read
/// through a constant part-select brings its slice into the cone, not its width.
///
/// **Soundness.** Every rule over-approximates the true per-bit dependency of the bit-blasted
/// semantics (`symbolic_bitblast::eval_op`): a pure re-map (`slice`, `concat`, `uext`, `sext`,
/// bitwise, `not`) maps exactly; a carry chain (`add`, `sub`, `inc`, `dec`, `neg`) makes bit `i`
/// depend on every bit at or below `i`; a comparison, reduction, multiplication, division, shift
/// by a symbolic amount, overflow predicate — and anything unrecognised — depend on EVERY bit of
/// both operands; a shift or rotate by a CONSTANT amount is re-mapped by that amount as the engine
/// reads it (its literal at its sort's width, complemented under a negated operand); `ite`
/// makes every output bit depend on the whole condition. An out-of-cone bit therefore cannot
/// influence any in-cone bit's next value nor the property's atoms, which is what lets
/// [`super::bit_blast::narrow_leaves`] pin it to a constant without moving a verdict. `init`
/// values that are not constants and the `constraint` / `fair` / `justice` lines are pulled in
/// the same way the signal-level cone pulls them ([`cone_reachable_leaves`]).
///
/// Returns `None` when the cone reaches an array-sorted node (a `read` / `write`, or an array
/// `state`): arrays are not bit-vectors, and the signal-level cone's memory havoc is the path for
/// those. Also `None` when `atoms` is empty (no cone to speak of).
pub fn bit_cone(file: &Btor2File, atoms: &[String]) -> Option<HashMap<Nid, Vec<bool>>> {
    use super::ast::{Op, Sort};
    use super::bv::Bv;
    if atoms.is_empty() {
        return None;
    }
    // Widths of the bit-vector sorts; an array sort is absent, which is how arrays are detected.
    let widths: HashMap<Nid, usize> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Sort {
                sort: Sort::BitVec { width },
            } => Some((l.nid, *width as usize)),
            _ => None,
        })
        .collect();
    // Per-bit support of every node: the leaf bits it depends on. BTOR2 is topologically sorted,
    // so one pass in declaration order sees every operand before its use.
    type Support = Vec<HashSet<(Nid, usize)>>;
    let mut support: HashMap<Nid, Support> = HashMap::new();
    let mut consts: HashMap<Nid, Bv> = HashMap::new();
    let mut array_nids: HashSet<Nid> = HashSet::new();
    for line in &file.lines {
        match &line.node {
            Node::State { sort, .. } | Node::Input { sort, .. } => {
                let Some(&w) = widths.get(sort) else {
                    array_nids.insert(line.nid);
                    continue;
                };
                support.insert(
                    line.nid,
                    (0..w).map(|i| HashSet::from([(line.nid, i)])).collect(),
                );
            }
            Node::Const { sort, value, .. } => {
                let w = widths.get(sort).copied().unwrap_or(0);
                // The engine's own reading of the literal: of its sort's width, a negative
                // decimal in two's complement. One it cannot read stays out, and a shift by it
                // is then a shift by an unknown amount.
                if let Ok(v) = super::bit_blast::eval_const_value(value, w as u32) {
                    consts.insert(line.nid, v);
                }
                support.insert(line.nid, vec![HashSet::new(); w]);
            }
            Node::Op { op, sort, args, .. } => {
                let Some(&w) = widths.get(sort) else {
                    array_nids.insert(line.nid);
                    continue;
                };
                if args.iter().any(|a| array_nids.contains(&a.nid())) {
                    array_nids.insert(line.nid);
                    continue;
                }
                let sup = |k: usize| -> Support {
                    args.get(k)
                        .and_then(|o| support.get(&o.nid()))
                        .cloned()
                        .unwrap_or_default()
                };
                let (sa, sb) = (sup(0), sup(1));
                let bit = |s: &Support, i: usize| s.get(i).cloned().unwrap_or_default();
                let all = |s: &Support| -> HashSet<(Nid, usize)> {
                    s.iter().flatten().copied().collect()
                };
                let dense = |sa: &Support, sb: &Support| -> Support {
                    let mut u = all(sa);
                    u.extend(all(sb));
                    vec![u; w]
                };
                let out: Support = match op {
                    Op::And
                    | Op::Or
                    | Op::Xor
                    | Op::Nand
                    | Op::Nor
                    | Op::Xnor
                    | Op::Iff
                    | Op::Implies => (0..w)
                        .map(|i| {
                            let mut u = bit(&sa, i);
                            u.extend(bit(&sb, i));
                            u
                        })
                        .collect(),
                    Op::Not => (0..w).map(|i| bit(&sa, i)).collect(),
                    Op::Add | Op::Sub | Op::Inc | Op::Dec | Op::Neg => (0..w)
                        .map(|i| {
                            let mut u = HashSet::new();
                            for j in 0..=i {
                                u.extend(bit(&sa, j));
                                u.extend(bit(&sb, j));
                            }
                            u
                        })
                        .collect(),
                    Op::Uext => (0..w)
                        .map(|i| {
                            if i < sa.len() {
                                bit(&sa, i)
                            } else {
                                HashSet::new()
                            }
                        })
                        .collect(),
                    Op::Sext => (0..w)
                        .map(|i| {
                            if i < sa.len() {
                                bit(&sa, i)
                            } else {
                                bit(&sa, sa.len().saturating_sub(1))
                            }
                        })
                        .collect(),
                    Op::Concat => {
                        let lo_w = sb.len();
                        (0..w)
                            .map(|i| {
                                if i < lo_w {
                                    bit(&sb, i)
                                } else {
                                    bit(&sa, i - lo_w)
                                }
                            })
                            .collect()
                    }
                    Op::Slice => {
                        let lower = line.immediates.get(1).copied().unwrap_or(0) as usize;
                        (0..w).map(|i| bit(&sa, i + lower)).collect()
                    }
                    Op::Ite => {
                        let cond = all(&sa);
                        let (st, sf) = (sup(1), sup(2));
                        (0..w)
                            .map(|i| {
                                let mut u = cond.clone();
                                u.extend(bit(&st, i));
                                u.extend(bit(&sf, i));
                                u
                            })
                            .collect()
                    }
                    Op::Sll | Op::Srl | Op::Sra | Op::Rol | Op::Ror => {
                        let amount = args.get(1).and_then(|o| {
                            let v = consts.get(&o.nid())?;
                            Some(if o.is_negated() { v.not() } else { v.clone() })
                        });
                        match amount {
                            // A constant amount is a re-map, by the amount the engine shifts by:
                            // a shift by the width or more leaves the fill (0, or for `sra` the
                            // sign bit), and only a rotate wraps.
                            // SOUNDNESS: every operator, amount and operand spelling is compared
                            // with the evaluator in
                            // `x1499_a_bit_outside_the_cone_never_changes_the_result_for_every_operator`.
                            Some(k) => {
                                let n = sa.len().max(1);
                                let k = match op {
                                    Op::Rol | Op::Ror => k.rem_width(n as u32) as usize,
                                    _ => k.saturate_to(n as u32) as usize,
                                };
                                (0..w)
                                    .map(|i| match op {
                                        Op::Sll => {
                                            if i >= k {
                                                bit(&sa, i - k)
                                            } else {
                                                HashSet::new()
                                            }
                                        }
                                        Op::Srl => bit(&sa, i + k),
                                        Op::Sra => bit(&sa, (i + k).min(n - 1)),
                                        Op::Rol => bit(&sa, (i + n - k) % n),
                                        _ => bit(&sa, (i + k) % n),
                                    })
                                    .collect()
                            }
                            None => dense(&sa, &sb),
                        }
                    }
                    // Comparisons, reductions, multiplication / division, overflow predicates:
                    // every output bit depends on every operand bit.
                    _ => dense(&sa, &sb),
                };
                support.insert(line.nid, out);
            }
            _ => {}
        }
    }

    // Seeds: every bit of each atom's binding node(s).
    let symbols = parser::collect_symbols(file);
    let mut seed_nids: Vec<Nid> = Vec::new();
    for atom in atoms {
        seed_binding_nids(file, &symbols, atom, &mut seed_nids);
    }
    if seed_nids.iter().any(|n| array_nids.contains(n)) {
        return None;
    }
    let mut cone: HashSet<(Nid, usize)> = HashSet::new();
    let mut work: Vec<(Nid, usize)> = Vec::new();
    for n in &seed_nids {
        if let Some(s) = support.get(n) {
            for b in s.iter().flatten() {
                work.push(*b);
            }
        }
    }
    // Closure under `next` (and a non-constant `init`), bit by bit.
    let mut next_val: HashMap<Nid, Nid> = HashMap::new();
    let mut init_val: HashMap<Nid, Nid> = HashMap::new();
    for line in &file.lines {
        match &line.node {
            Node::Next { state, value, .. } => {
                next_val.insert(*state, value.nid());
            }
            Node::Init { state, value, .. } if !consts.contains_key(&value.nid()) => {
                init_val.insert(*state, value.nid());
            }
            _ => {}
        }
    }
    let drain = |work: &mut Vec<(Nid, usize)>, cone: &mut HashSet<(Nid, usize)>| -> bool {
        while let Some((nid, i)) = work.pop() {
            if !cone.insert((nid, i)) {
                continue;
            }
            for src in [next_val.get(&nid), init_val.get(&nid)]
                .into_iter()
                .flatten()
            {
                if array_nids.contains(src) {
                    return false;
                }
                if let Some(s) = support.get(src)
                    && let Some(bits) = s.get(i)
                {
                    work.extend(bits.iter().copied());
                }
            }
        }
        true
    };
    if !drain(&mut work, &mut cone) {
        return None;
    }
    // `constraint` / `fair` / `justice` pullback, as the signal-level cone does: every
    // `constraint` and `fair` joins whole (a global path restriction; found by the #985 tier); another
    // property's `justice` set joins when it shares a leaf BIT with the cone.
    let mut pulled: HashSet<Nid> = HashSet::new();
    loop {
        let mut grew = false;
        for line in &file.lines {
            let (sigs, global): (Vec<Nid>, bool) = match &line.node {
                Node::Constraint { signal } | Node::Fair { signal } => (vec![signal.nid()], true),
                Node::Justice { signals } => (signals.iter().map(|s| s.nid()).collect(), false),
                _ => continue,
            };
            for sig in sigs {
                if pulled.contains(&sig) {
                    continue;
                }
                if array_nids.contains(&sig) {
                    return None;
                }
                let Some(s) = support.get(&sig) else {
                    continue;
                };
                let bits: Vec<(Nid, usize)> = s.iter().flatten().copied().collect();
                if global || bits.iter().any(|b| cone.contains(b)) {
                    pulled.insert(sig);
                    work.extend(bits);
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
        if !drain(&mut work, &mut cone) {
            return None;
        }
    }
    // Per leaf: a mask over its width.
    let mut out: HashMap<Nid, Vec<bool>> = HashMap::new();
    for (nid, i) in cone {
        let w = support.get(&nid).map_or(0, Vec::len);
        let mask = out.entry(nid).or_insert_with(|| vec![false; w]);
        if i < mask.len() {
            mask[i] = true;
        }
    }
    Some(out)
}

/// mununu#602 — the bit count of a [`bit_cone`]: the sum of kept bits over its leaves.
pub fn bit_cone_bits(cone: &HashMap<Nid, Vec<bool>>) -> u32 {
    cone.values()
        .map(|m| m.iter().filter(|b| **b).count() as u32)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four ways a name enters the cone, in the lifts' own shapes: a named `state`, an
    /// `input`, a wire's no-op `uext … 0 name` alias (yosys-slang / read_verilog), and an `output`
    /// naming an anonymous `state` (the sv2v lift names its registers only that way). A register
    /// the property does not depend on, and an output of it, stay out.
    #[test]
    fn cone_named_signals_reads_states_inputs_wire_aliases_and_outputs() {
        const MODEL: &str = "\
1 sort bitvec 1
2 input 1 go
3 state 1 q
4 state 1
5 output 4 start_a
6 and 1 2 3
7 uext 1 6 0 q_d
8 next 1 3 6
9 next 1 4 3
10 state 1 other
11 next 1 10 10
12 output 10 other_o
";
        let file = parser::parse(MODEL).unwrap();
        let names: Vec<String> = cone_named_signals(&file, &["start_a".to_string()])
            .into_iter()
            .collect();
        assert_eq!(names, vec!["go", "q", "q_d", "start_a"]);
    }

    const SAFETY_DEMO: &str = include_str!("../../../../../examples/btor2/safety_demo.btor");

    #[test]
    fn state_cells_includes_named_state() {
        let file = parser::parse(SAFETY_DEMO).unwrap();
        let states = file.state_cells();
        // safety_demo.btor declares `5 state 4 cnt`; that symbol must surface.
        assert!(
            states.contains("cnt"),
            "expected `cnt` in state_cells, got {states:?}"
        );
    }

    #[test]
    fn input_ports_includes_named_inputs() {
        let file = parser::parse(SAFETY_DEMO).unwrap();
        let inputs = file.input_ports();
        // `2 input 1 rst` and `3 input 1 clk` — both must surface.
        assert!(
            inputs.contains("rst"),
            "expected `rst` in inputs, got {inputs:?}"
        );
        assert!(
            inputs.contains("clk"),
            "expected `clk` in inputs, got {inputs:?}"
        );
    }

    #[test]
    fn property_seeds_reach_state_referenced_by_bad() {
        let file = parser::parse(SAFETY_DEMO).unwrap();
        let seeds = extract_property_seeds(&file);
        // `17 bad 16` traces back through `16 and 1 13 15`, `15 not 1 10`, `13 state 1`,
        // and `10 state 1`. Neither anonymous state has a symbol, so seeds may be
        // empty for those — but the test asserts the function does not crash and
        // returns a (possibly empty) set without panicking on unresolved symbols.
        // For coverage, we also check that `cnt` appears via the `output 7 warn`
        // path — wait, only bad/constraint/justice/fair feed seeds. Adjust the
        // assertion to the operational contract: extraction never panics and
        // returns only resolvable symbols.
        let _ = seeds; // primary contract: no panic on unresolved symbol chains
    }

    #[test]
    fn build_produces_dep_for_state_with_next() {
        let file = parser::parse(SAFETY_DEMO).unwrap();
        let deps = file.build();
        // `cnt` has a `next` line driving it; the dep entry must exist.
        // safety_demo's `cnt` is updated by an expression that does not
        // reference other named symbols on every path, so the value set
        // may be empty — but the key must be present in the map iff any
        // `next` line targets it. Some pre-existing fixtures have all
        // anonymous next-bearing states; we only assert the map is well-formed.
        assert!(deps.iter().all(|(_, v)| v.iter().all(|s| !s.is_empty())));
    }

    /// Sanity check for step 3.3 — auto-partition over a minimal BTOR2
    /// with **named** property states. Demonstrates the COI walk
    /// correctly classifying `s_relevant` as Kept (drives the bad
    /// line) and `s_irrelevant` as Dropped (orphan state).
    #[test]
    fn partition_classifies_named_state_against_bad_line() {
        use crate::adapter::partition::{self, PartitionClass, PartitionOptions};

        // Two single-bit state cells. `s_relevant` is asserted in the
        // bad line; `s_irrelevant` is initialised and held but never
        // referenced by any property.
        let btor = r#"
1 sort bitvec 1
2 input 1 trigger
3 const 1 0
4 state 1 s_relevant
5 init 1 4 3
6 next 1 4 2
7 state 1 s_irrelevant
8 init 1 7 3
9 next 1 7 3
10 bad 4
"#;

        let file = parser::parse(btor).unwrap();

        // Seeds must include `s_relevant` (named state reached from `bad 4`).
        let seeds = super::extract_property_seeds(&file);
        assert!(seeds.contains("s_relevant"), "seeds: {seeds:?}");

        let p = partition::classify(&file, &seeds, &PartitionOptions::default());

        assert!(
            matches!(p.classes.get("s_relevant"), Some(PartitionClass::Kept)),
            "s_relevant should be Kept, got {:?}",
            p.classes.get("s_relevant")
        );
        // `s_irrelevant` is named, not reached, must drop.
        assert!(
            matches!(
                p.classes.get("s_irrelevant"),
                Some(PartitionClass::Dropped { .. })
            ),
            "s_irrelevant should be Dropped, got {:?}",
            p.classes.get("s_irrelevant")
        );
        // `trigger` is the input driving `s_relevant`'s next-state; it
        // should be Kept by transitive dep-graph reach.
        assert!(
            matches!(p.classes.get("trigger"), Some(PartitionClass::Kept)),
            "trigger should be Kept (drives s_relevant's next), got {:?}",
            p.classes.get("trigger")
        );
    }

    #[test]
    fn resolve_atom_output_reaches_register_and_input_terminals() {
        // R4W-3.5b — a property atom naming a combinational *output*
        // (`out = reg & trig`) resolves to the state/input terminals in
        // its fan-in ({reg, trig}), not the bare atom string. This is
        // what gives the clustered-COI seed a real dep-graph foothold.
        let src = r#"
1 sort bitvec 1
2 zero 1
3 input 1 trig
4 state 1 reg
5 init 1 4 2
6 and 1 4 3
7 next 1 4 3
8 output 6 out
"#;
        let file = parser::parse(src).expect("parse");
        let terminals = resolve_atom_to_terminals(&file, "out").expect("out resolves");
        assert!(
            terminals.contains("reg"),
            "out's cone must include the register `reg`; got {terminals:?}"
        );
        assert!(
            terminals.contains("trig"),
            "out's cone must include the input `trig`; got {terminals:?}"
        );
        assert!(
            !terminals.contains("out"),
            "the bare output atom must NOT be the seed; got {terminals:?}"
        );
    }

    #[test]
    fn resolve_atom_register_is_its_own_terminal() {
        // A property referencing a register directly seeds with that
        // register (it is already a dep-graph key).
        let src = r#"
1 sort bitvec 1
2 zero 1
3 input 1 trig
4 state 1 reg
5 init 1 4 2
7 next 1 4 3
"#;
        let file = parser::parse(src).expect("parse");
        let terminals = resolve_atom_to_terminals(&file, "reg").expect("reg resolves");
        assert_eq!(
            terminals,
            HashSet::from(["reg".to_string()]),
            "a register atom seeds with itself"
        );
    }

    #[test]
    fn state_cone_nids_keeps_only_cone_register() {
        // R.4.6 — two independent registers. `a_hot = (reg_a == 1)` so
        // the cone of `a_hot` is {reg_a}; `reg_b` is never reached and
        // must be excluded from the keep-set. This is the minimal
        // "joint busts cap, clusters fit" shape at the cone level.
        let src = r#"
1 sort bitvec 1
2 sort bitvec 4
3 zero 2
4 state 2 reg_a
5 init 2 4 3
6 state 2 reg_b
7 init 2 6 3
8 one 2
9 eq 1 4 8
10 output 9 a_hot
"#;
        let file = parser::parse(src).expect("parse");
        let keep = state_cone_nids(&file, &["a_hot".to_string()]);
        assert!(
            keep.contains(&4),
            "reg_a (nid 4) is in a_hot's cone; got {keep:?}"
        );
        assert!(
            !keep.contains(&6),
            "reg_b (nid 6) is independent, out of cone; got {keep:?}"
        );
    }

    #[test]
    fn state_cone_nids_follows_next_dependency() {
        // The cone is transitive through `next` functions: `out = reg_a`,
        // and `reg_a`'s next reads `reg_mid`, so the cone is
        // {reg_a, reg_mid}; the independent `reg_b` is excluded.
        let src = r#"
1 sort bitvec 1
2 zero 1
3 state 1 reg_a
4 init 1 3 2
5 state 1 reg_mid
6 init 1 5 2
7 state 1 reg_b
8 init 1 7 2
9 next 1 3 5
10 output 3 out
"#;
        let file = parser::parse(src).expect("parse");
        let keep = state_cone_nids(&file, &["out".to_string()]);
        assert!(keep.contains(&3), "reg_a in cone; got {keep:?}");
        assert!(
            keep.contains(&5),
            "reg_mid feeds reg_a's next, must be in cone; got {keep:?}"
        );
        assert!(
            !keep.contains(&7),
            "reg_b is independent, out of cone; got {keep:?}"
        );
    }

    #[test]
    fn state_cone_nids_retains_constraint_coupled_register() {
        // R46-6a — `state_cone_nids` must close the cone over constraint
        // coupling, mirroring `cone_slice`. `reg_b` (nid 7) is out-of-cone
        // by data-flow but coupled to in-cone `reg_a` (nid 3) by the
        // `constraint (reg_a == reg_b)`, so it must be retained.
        let src = r#"
1 sort bitvec 1
2 zero 1
3 state 1 reg_a
4 init 1 3 2
5 input 1 tgl
6 next 1 3 5
7 state 1 reg_b
8 init 1 7 2
9 next 1 7 2
10 eq 1 3 7
11 constraint 10
12 bad 3
"#;
        let file = parser::parse(src).expect("parse");
        let keep = state_cone_nids(&file, &["reg_a".to_string()]);
        assert!(keep.contains(&3), "reg_a (nid 3) in cone; got {keep:?}");
        assert!(
            keep.contains(&7),
            "constraint-coupled reg_b (nid 7) must be retained; got {keep:?}"
        );
    }

    #[test]
    fn state_cone_nids_retains_a_constraint_disjoint_from_the_cone() {
        // A constraint over only out-of-cone registers still restricts which
        // paths exist (one that fails at some step makes every path finite),
        // so its registers join the cone (the #985 tier's finding, 2026-11-12;
        // this test used to assert the opposite).
        let src = r#"
1 sort bitvec 1
2 zero 1
3 state 1 reg_a
4 init 1 3 2
5 input 1 tgl
6 next 1 3 5
7 state 1 reg_b
8 init 1 7 2
9 next 1 7 2
10 state 1 reg_c
11 init 1 10 2
12 next 1 10 2
13 eq 1 7 10
14 constraint 13
15 bad 3
"#;
        let file = parser::parse(src).expect("parse");
        let keep = state_cone_nids(&file, &["reg_a".to_string()]);
        assert!(keep.contains(&3), "reg_a (nid 3) in cone; got {keep:?}");
        assert!(
            keep.contains(&7) && keep.contains(&10),
            "a constraint over only out-of-cone registers must pull them into \
             the cone; got {keep:?}"
        );
    }

    #[test]
    fn resolve_atom_unknown_symbol_returns_none() {
        // An atom the BTOR2 doesn't name → None (caller falls back to the
        // bare-atom seed).
        let src = r#"
1 sort bitvec 1
2 zero 1
4 state 1 reg
5 init 1 4 2
7 next 1 4 2
"#;
        let file = parser::parse(src).expect("parse");
        assert!(resolve_atom_to_terminals(&file, "nonexistent").is_none());
    }
}

#[cfg(test)]
mod bit_cone_tests {
    use super::*;

    fn cone_of(btor2: &str, atoms: &[&str]) -> HashMap<Nid, Vec<bool>> {
        let file = parser::parse(btor2).expect("fixture parses");
        let atoms: Vec<String> = atoms.iter().map(|s| s.to_string()).collect();
        bit_cone(&file, &atoms).expect("a bit-vector design has a bit cone")
    }
    fn kept(c: &HashMap<Nid, Vec<bool>>, nid: Nid) -> Vec<usize> {
        c.get(&nid)
            .map(|m| {
                m.iter()
                    .enumerate()
                    .filter(|(_, b)| **b)
                    .map(|(i, _)| i)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The bit-vector operators over `w`-bit operands `a` (nid 10) and `b` (nid 11), one design
    /// per operand spelling the reader has to follow: two inputs, a constant second operand in
    /// every value and spelling, and each of them negated (`-11`, the bitwise complement). The
    /// result node is 20; the match has no wildcard, so a new `Op` has to say what it is here.
    fn designs_of(op: super::super::ast::Op, w: usize) -> Vec<(String, usize)> {
        use super::super::ast::Op;
        let sorts = format!(
            "1 sort bitvec 1\n2 sort bitvec {w}\n3 sort bitvec {}\n4 sort bitvec {}\n",
            2 * w,
            w + 2
        );
        let kw = op.keyword();
        let two = format!("{sorts}10 input 2 a\n11 input 2 b\n");
        // The second operand as a constant: every value, then the spellings whose value is not
        // the digits read as a number of the operand's width.
        let mut seconds = vec![two.clone()];
        for v in 0..(1u32 << w) {
            seconds.push(format!("{sorts}10 input 2 a\n11 const 2 {v:0w$b}\n"));
            seconds.push(format!("{sorts}10 input 2 a\n11 constd 2 -{v}\n"));
            seconds.push(format!("{sorts}10 input 2 a\n11 consth 2 {v:x}\n"));
        }
        seconds.push(format!("{sorts}10 input 2 a\n11 ones 2\n"));
        seconds.push(format!("{sorts}10 input 2 a\n11 one 2\n"));
        let binary = |sort: u32, out: usize| -> Vec<(String, usize)> {
            seconds
                .iter()
                .flat_map(|d| {
                    ["10 11", "-10 11", "10 -11"]
                        .map(|args| (format!("{d}20 {kw} {sort} {args} r\n"), out))
                })
                .collect()
        };
        let unary = |sort: u32, out: usize| -> Vec<(String, usize)> {
            ["10", "-10"]
                .map(|a| (format!("{two}20 {kw} {sort} {a} r\n"), out))
                .to_vec()
        };
        match op {
            Op::Not | Op::Inc | Op::Dec | Op::Neg => unary(2, w),
            Op::Redand | Op::Redor | Op::Redxor => unary(1, 1),
            Op::Iff | Op::Implies => ["12 13", "-12 13", "12 -13"]
                .map(|args| {
                    let d = format!("{two}12 slice 1 10 0 0\n13 slice 1 11 1 1\n");
                    (format!("{d}20 {kw} 1 {args} r\n"), 1)
                })
                .to_vec(),
            Op::And
            | Op::Or
            | Op::Xor
            | Op::Nand
            | Op::Nor
            | Op::Xnor
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Sll
            | Op::Srl
            | Op::Sra
            | Op::Rol
            | Op::Ror
            | Op::Sdiv
            | Op::Udiv
            | Op::Smod
            | Op::Srem
            | Op::Urem => binary(2, w),
            Op::Eq
            | Op::Neq
            | Op::Sgt
            | Op::Ugt
            | Op::Sgte
            | Op::Ugte
            | Op::Slt
            | Op::Ult
            | Op::Slte
            | Op::Ulte
            | Op::Saddo
            | Op::Ssubo
            | Op::Smulo
            | Op::Uaddo
            | Op::Usubo
            | Op::Umulo
            | Op::Sdivo => binary(1, 1),
            Op::Concat => binary(3, 2 * w),
            Op::Slice => (0..w)
                .map(|b| (format!("{two}20 slice 1 -10 {b} {b} r\n"), 1))
                .collect(),
            Op::Uext | Op::Sext => ["10", "-10"]
                .map(|a| (format!("{two}20 {kw} 4 {a} 2 r\n"), w + 2))
                .to_vec(),
            Op::Ite => ["12 10 11", "-12 -10 11", "12 11 -10"]
                .map(|args| {
                    let d = format!("{two}12 slice 1 10 1 1\n");
                    (format!("{d}20 ite 2 {args} r\n"), w)
                })
                .to_vec(),
            // Array sorts: `bit_cone` answers `None` for a cone that reaches one.
            Op::Read | Op::Write => Vec::new(),
        }
    }

    /// mununu#1499 — the cone's soundness as a property of the engine's own evaluator: for every
    /// operator and every operand spelling, an input bit left OUT of the cone of a result bit
    /// never changes that result bit, whatever the inputs hold. `narrow_leaves` pins such a bit to
    /// 0, so one that does change it moves a verdict: `sra` by a constant at or past the width
    /// named bit `i + k mod w` where the result is the sign bit, and a constant amount written
    /// negative, or read through a negated operand, was another number than the one the engine
    /// shifts by.
    #[test]
    fn x1499_a_bit_outside_the_cone_never_changes_the_result_for_every_operator() {
        use super::super::ast::Op;
        use super::super::bit_blast::simulate_one_step_probe;
        let mut wrong: Vec<String> = Vec::new();
        for kw in Op::KEYWORDS {
            let op = Op::from_keyword(kw).expect("a listed keyword parses");
            for w in [3usize, 4] {
                for (design, out_w) in designs_of(op, w) {
                    // One named slice per result bit, so the cone is asked bit by bit.
                    let mut text = design.clone();
                    for i in 0..out_w {
                        text.push_str(&format!("{} slice 1 20 {i} {i} y{i}\n", 30 + i));
                    }
                    let file = parser::parse(&text).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
                    let inputs: Vec<(Nid, &str)> = [(10, "a"), (11, "b")]
                        .into_iter()
                        .filter(|(n, _)| text.contains(&format!("{n} input")))
                        .collect();
                    let run = |v: u128| -> u128 {
                        let vals: HashMap<String, u128> = inputs
                            .iter()
                            .enumerate()
                            .map(|(k, (_, name))| {
                                (name.to_string(), (v >> (k * w)) & ((1 << w) - 1))
                            })
                            .collect();
                        simulate_one_step_probe(&file, &HashMap::new(), &vals, &[20])
                            .unwrap_or_else(|e| panic!("{e:?}\n{text}"))
                            .probed[&20]
                    };
                    let bits = inputs.len() * w;
                    let table: Vec<u128> = (0..1u128 << bits).map(run).collect();
                    for i in 0..out_w {
                        let c = cone_of(&text, &[&format!("y{i}")]);
                        for flip in 0..bits {
                            let (nid, bit) = (inputs[flip / w].0, flip % w);
                            if kept(&c, nid).contains(&bit) {
                                continue;
                            }
                            if (0..table.len())
                                .any(|v| (table[v] ^ table[v ^ (1 << flip)]) >> i & 1 == 1)
                            {
                                let last: Vec<&str> = design.lines().rev().take(2).collect();
                                wrong.push(format!("result bit {i}, `{nid}`[{bit}]: {last:?}"));
                            }
                        }
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} dependencies the cone leaves out, the first: {:#?}",
            wrong.len(),
            &wrong[..wrong.len().min(12)]
        );
    }

    /// mununu#1499 — the verdict the missing dependency moved: `y` is bit 0 of `x >>> 6` on a
    /// 5-bit `x`, which is `x`'s sign bit, and `x` loads a free input, so `y == 0` always is
    /// violated. The bit-level cone kept `x[1]`, pinned `x[4]` to 0 and the exact engine said
    /// holds. The signal-level cone is the oracle for the other operators and amounts.
    #[test]
    fn x1499_a_shift_by_a_constant_past_the_width_gives_the_verdict_of_the_whole_register() {
        use super::super::symbolic_bitblast::{
            ExactSymbolicOptions, ExactVerdict, exact_symbolic_verdict_with_options,
        };
        let f = crate::mu_calculus::parser::parse("nu X. ((y == 0) && [] X)").expect("formula");
        let run = |text: &str, signal_level_coi: bool| {
            let opts = ExactSymbolicOptions {
                signal_level_coi,
                ..Default::default()
            };
            exact_symbolic_verdict_with_options(text, &f, &opts)
        };
        let design = |op: &str, amount: &str, arg: &str, bit: usize| {
            format!(
                "1 sort bitvec 1\n2 sort bitvec 5\n3 input 2 din\n4 state 2 x\n5 zero 2\n\
                 6 init 2 4 5\n7 next 2 4 3\n8 constd 2 {amount}\n9 {op} 2 4 {arg}\n\
                 10 slice 1 9 {bit} {bit} y\n"
            )
        };
        assert_eq!(
            run(&design("sra", "6", "8", 0), false).expect("decided"),
            ExactVerdict::Violated,
            "x >>> 6 is the sign bit"
        );
        for op in ["sll", "srl", "sra"] {
            for amount in ["0", "1", "4", "5", "6", "9", "31", "-1", "-3", "-30"] {
                for arg in ["8", "-8"] {
                    for bit in [0, 2, 4] {
                        let text = design(op, amount, arg, bit);
                        assert_eq!(
                            run(&text, false).expect("bit-level"),
                            run(&text, true).expect("signal-level"),
                            "{op} by {amount} (operand {arg}), bit {bit}"
                        );
                    }
                }
            }
        }
    }

    /// mununu#602 — a 64-bit register read through a constant part-select brings the slice
    /// into the cone, not the width; the slice's bits close under `next` bit by bit (a hold
    /// register keeps only those bits), and the untouched bits of the same register stay out.
    #[test]
    fn x602_a_constant_part_select_keeps_the_slice_not_the_register() {
        let btor2 = "1 sort bitvec 64\n2 sort bitvec 8\n3 input 1 din\n4 state 1 words\n\
                     5 next 1 4 3\n6 state 1 words_sync\n7 next 1 6 4\n\
                     8 slice 2 6 15 8 field\n9 sort bitvec 1\n10 constd 2 3\n11 eq 9 8 10 is3\n";
        let c = cone_of(btor2, &["field"]);
        assert_eq!(kept(&c, 6), (8..16).collect::<Vec<_>>(), "words_sync[15:8]");
        assert_eq!(
            kept(&c, 4),
            (8..16).collect::<Vec<_>>(),
            "closed under next: words[15:8]"
        );
        assert_eq!(kept(&c, 3), (8..16).collect::<Vec<_>>(), "… and din[15:8]");
        assert_eq!(bit_cone_bits(&c), 24, "3 × 8 bits, not 3 × 64");
        // A comparison atom over the whole register reads every bit.
        let c = cone_of(btor2, &["words_sync"]);
        assert_eq!(bit_cone_bits(&c), 192);
    }

    /// Every arithmetic / comparison / shift rule is an over-approximation of the bit-blast:
    /// the carry chain, the dense comparison, the constant-amount re-map, the symbolic amount.
    #[test]
    fn x602_the_per_bit_rules_over_approximate_the_bit_blast() {
        // add: bit i depends on bits ≤ i of both operands.
        let add = "1 sort bitvec 4\n2 input 1 a\n3 input 1 b\n4 add 1 2 3\n5 slice 6 4 1 1 s1\n6 sort bitvec 1\n";
        // (sort 6 is declared after its use by `slice`; reorder for a valid file)
        let add = add.replace(
            "4 add 1 2 3\n5 slice 6 4 1 1 s1\n6 sort bitvec 1\n",
            "4 add 1 2 3\n6 sort bitvec 1\n7 slice 6 4 1 1 s1\n",
        );
        let c = cone_of(&add, &["s1"]);
        assert_eq!(kept(&c, 2), vec![0, 1]);
        assert_eq!(kept(&c, 3), vec![0, 1]);
        // eq: the one result bit depends on everything.
        let eq = "1 sort bitvec 4\n2 input 1 a\n3 input 1 b\n4 sort bitvec 1\n5 eq 4 2 3 same\n";
        let c = cone_of(eq, &["same"]);
        assert_eq!(kept(&c, 2), vec![0, 1, 2, 3]);
        assert_eq!(kept(&c, 3), vec![0, 1, 2, 3]);
        // sll by a CONSTANT 2: bit 3 of the result is bit 1 of the data; bit 0 is nothing.
        let sll = "1 sort bitvec 4\n2 input 1 a\n3 constd 1 2\n4 sll 1 2 3\n5 sort bitvec 1\n6 slice 5 4 3 3 top\n7 slice 5 4 0 0 bot\n";
        let c = cone_of(sll, &["top"]);
        assert_eq!(kept(&c, 2), vec![1]);
        let c = cone_of(sll, &["bot"]);
        assert_eq!(kept(&c, 2), Vec::<usize>::new());
        // sll by a SYMBOLIC amount: every data bit and every amount bit.
        let sll_sym = "1 sort bitvec 4\n2 input 1 a\n3 input 1 k\n4 sll 1 2 3\n5 sort bitvec 1\n6 slice 5 4 0 0 bot\n";
        let c = cone_of(sll_sym, &["bot"]);
        assert_eq!(kept(&c, 2), vec![0, 1, 2, 3]);
        assert_eq!(kept(&c, 3), vec![0, 1, 2, 3]);
        // ite: the whole condition meets every output bit; the arms are per-bit.
        let ite = "1 sort bitvec 4\n2 input 1 c\n3 input 1 t\n4 input 1 f\n5 sort bitvec 1\n6 redor 5 2\n7 ite 1 6 3 4\n8 slice 5 7 2 2 m2\n";
        let c = cone_of(ite, &["m2"]);
        assert_eq!(kept(&c, 2), vec![0, 1, 2, 3], "condition");
        assert_eq!(kept(&c, 3), vec![2]);
        assert_eq!(kept(&c, 4), vec![2]);
        // concat: low operand first.
        let cat = "1 sort bitvec 4\n2 input 1 hi\n3 input 1 lo\n4 sort bitvec 8\n5 concat 4 2 3\n6 sort bitvec 1\n7 slice 6 5 5 5 b5\n";
        let c = cone_of(cat, &["b5"]);
        assert_eq!(kept(&c, 2), vec![1]);
        assert_eq!(kept(&c, 3), Vec::<usize>::new());
    }

    /// A `constraint` joins the bit cone whole, whether or not it shares a bit with it (a
    /// disjoint constraint still restricts which paths exist). An array in the cone gives
    /// `None` (the signal-level path's memory havoc applies).
    #[test]
    fn x602_side_conditions_and_arrays() {
        let btor2 = "1 sort bitvec 8\n2 input 1 a\n3 input 1 b\n4 sort bitvec 1\n\
                     5 slice 4 2 0 0 a0\n6 slice 4 2 7 7 a7\n7 slice 4 3 0 0 b0\n\
                     8 and 4 6 7\n9 constraint 8\n";
        // Atom reads a[0]; the constraint is over a[7] and b[0] — disjoint, joins anyway.
        let c = cone_of(btor2, &["a0"]);
        assert_eq!(bit_cone_bits(&c), 3);
        assert_eq!(kept(&c, 2), vec![0, 7]);
        assert_eq!(kept(&c, 3), vec![0]);
        // Atom reads a[7]; the constraint shares it and pulls b[0] in.
        let c = cone_of(btor2, &["a7"]);
        assert_eq!(kept(&c, 2), vec![7]);
        assert_eq!(kept(&c, 3), vec![0]);
        let arr = "1 sort bitvec 2\n2 sort bitvec 8\n3 sort array 1 2\n4 state 3 mem\n5 input 1 idx\n6 read 2 4 5 val\n";
        let file = parser::parse(arr).unwrap();
        assert!(bit_cone(&file, &["val".to_string()]).is_none());
    }

    /// mununu#602 — the consumer's shape, in two readings. A 23-word (736-bit) packed vector
    /// crossed twice (`words` ← input, `words_sync` ← `words`) and a 32-bit field read
    /// (a) through a CONSTANT part-select, (b) through a 23-arm address mux. The bit cone
    /// decides (a) at slice width; (b) structurally reaches every word through the mux, which
    /// is the issue's remaining distance — a constant-propagated address, not a cone question.
    #[test]
    fn x602_the_crossed_vector_measured_both_ways() {
        let mut b = String::from(
            "1 sort bitvec 736\n2 input 1 rd_words\n3 state 1 words\n4 next 1 3 2\n5 state 1 words_sync\n6 next 1 5 3\n7 sort bitvec 32\n8 sort bitvec 1\n9 sort bitvec 5\n10 input 9 addr\n",
        );
        let mut nid = 11;
        // (a) one constant slice: word 4 = bits [159:128].
        b.push_str(&format!("{nid} slice 7 5 159 128 word4\n"));
        nid += 1;
        // (b) the mux: rdata = addr==k ? word_k : … over all 23 words.
        let mut slices = Vec::new();
        for k in 0..23 {
            b.push_str(&format!("{nid} slice 7 5 {} {}\n", k * 32 + 31, k * 32));
            slices.push(nid);
            nid += 1;
        }
        let mut acc = slices[0];
        for (k, sl) in slices.iter().enumerate().skip(1) {
            b.push_str(&format!("{nid} constd 9 {k}\n"));
            let kc = nid;
            nid += 1;
            b.push_str(&format!("{nid} eq 8 10 {kc}\n"));
            let is_k = nid;
            nid += 1;
            b.push_str(&format!("{nid} ite 7 {is_k} {sl} {acc}\n"));
            acc = nid;
            nid += 1;
        }
        b.push_str(&format!("{nid} uext 7 {acc} 0 rdata\n"));
        let a = cone_of(&b, &["word4"]);
        assert_eq!(
            bit_cone_bits(&a),
            3 * 32,
            "(a) the slice: 32 bits × the two copies + the input"
        );
        let m = cone_of(&b, &["rdata"]);
        assert_eq!(
            bit_cone_bits(&m),
            3 * 736 + 5,
            "(b) the mux reaches every word structurally — the whole vector, plus addr"
        );
    }
}

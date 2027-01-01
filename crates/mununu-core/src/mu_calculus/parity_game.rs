//! Parity-game synthesis for arbitrary-alternation mu-calculus formulas.
//!
//! For alternation depth ≤ 2, the obligation-rotation strategy in
//! `ControllerMode::ProductGame` (mu-obligation rotation) produces a correct
//! Mealy controller. For higher alternation (e.g., parity properties with
//! priorities > 2), the proper construction is the **parity game** over
//! `Σ × Sub(φ)`:
//!
//! - Game positions: `(plant_state, formula_subnode)`.
//! - Edges follow formula structure (And/Or branches, fixpoint unfolding,
//!   modal pre-images via plant transitions).
//! - Priorities: derived from mu/nu nesting; mu = odd, nu = even.
//! - Player ownership: ∃ (Eve, the controller) owns Or, Diamond modal,
//!   and free transitions; ∀ (Adam, the environment) owns And, Box modal.
//!
//! Standard parity-game theory (Emerson-Jutla, Zielonka 1998) guarantees
//! positional determinacy: a memoryless winning strategy exists on the
//! game graph for the winner. Projecting back to the plant requires memory
//! = the formula sub-node component of the position.
//!
//! This module implements:
//! 1. Explicit game construction from a `(Formula, Clts, Environment)` triple,
//!    preceded by an NNF preprocessing pass (`super::nnf::to_nnf`) so that
//!    `Not` only ever appears above atomic positions.
//! 2. A recursive Zielonka solver returning per-position winning region and
//!    Eve's positional strategy.
//! 3. A projection helper to convert the game-level strategy into a
//!    plant-level Mealy controller (state space = `(plant_state, formula_node)`).
//!
//! Modal guards are filtered exactly per the mu-calculus semantics:
//! controllability flag (`Control::All` / `Controllable` / `Environment`),
//! label-name set (`Guard::labels`), and current/next state-variable filters
//! (`Guard::current` / `Guard::next`). The matching mirrors
//! `mu_calculus::evaluator::guard_matches`.

use std::collections::{HashMap, HashSet};

use bitvec::prelude::{BitVec, Lsb0};

use crate::clts::{Clts, DefaultLabelIdx, DefaultStateIdx, StateId};

use super::{
    Control, Environment, Formula, FormulaVarId, Guard, ModalKind, Node, NodeId,
    guard_matches_labels_and_vars,
};

/// A position in the parity game: a `(plant_state, formula_node)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub state: usize,
    pub node: NodeId,
    /// `0` for a position of the formula. At a controllable box whose state has controllable
    /// moves the controller first chooses ([`WAIT`], or `k` for the `k`-th controllable label
    /// of the state, from 1), and the position that follows carries the choice: there the
    /// environment answers with one of its own moves or with a transition under that label.
    pub choice: u32,
}

/// The choice "withhold every controllable move and wait for the environment" at a
/// controllable box ([`Position::choice`]).
pub const WAIT: u32 = u32::MAX;

/// Game-graph player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Player {
    /// The controller (∃, Eve). Wins on infinite plays where the highest
    /// priority occurring infinitely often is even.
    Eve,
    /// The environment (∀, Adam). Wins otherwise.
    Adam,
}

/// Parity game built from a mu-calculus formula and a CLTS.
#[derive(Debug)]
pub struct ParityGame {
    /// All positions in the game.
    pub positions: Vec<Position>,
    /// Reverse lookup: position → index into `positions`.
    pub position_idx: HashMap<Position, usize>,
    /// Player owning each position (indexed by position index).
    pub owners: Vec<Player>,
    /// Priority assigned to each position (indexed by position index).
    /// Even priorities favor Eve, odd priorities favor Adam.
    pub priorities: Vec<usize>,
    /// Outgoing edges: edges[i] is the list of position indices reachable
    /// from position `i`.
    pub edges: Vec<Vec<usize>>,
    /// Predicate-terminal results: positions[i] is `Eve`-winning iff
    /// `terminal_eve_wins[i]` is true. For non-terminal positions this is
    /// always false (the value is irrelevant).
    pub terminal_eve_wins: Vec<bool>,
    /// Indices of terminal positions (for fast lookup during attractor).
    pub terminals: HashSet<usize>,
    /// The NNF-transformed formula used to build this game. Callers that
    /// need to identify "root-formula" positions should use
    /// `formula.root()` from this field rather than the original formula's
    /// root, because the NodeIds differ between the two.
    pub formula: Formula,
}

impl ParityGame {
    /// Number of positions.
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    /// True when the game has zero positions.
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }
}

/// Result of solving a parity game: per-position winner and Eve's positional
/// strategy (one chosen successor for each Eve position in her winning
/// region).
#[derive(Debug)]
pub struct ParitySolution {
    pub winner: Vec<Player>,
    /// `eve_strategy[pos_idx] = Some(successor_idx)` for Eve positions in
    /// her winning region. `None` for Adam positions or losing positions.
    pub eve_strategy: Vec<Option<usize>>,
}

// ---------------------------------------------------------------------------
// Game construction
// ---------------------------------------------------------------------------

/// Build the parity game from a formula and CLTS.
///
/// The formula is first transformed to negation normal form (NNF) so that
/// `Not` only appears immediately above atomic positions. After NNF the
/// game construction is exact — no compound-negation pass-through.
///
/// Only positions reachable from initial-state × root-node are constructed
/// (lazy expansion). This avoids materializing irrelevant `(state, node)`
/// combinations.
///
/// Predicate atoms are evaluated against the environment and become
/// terminal positions (Eve-winning iff the predicate holds at the state).
///
/// The returned `ParityGame` retains the NNF-transformed formula. Callers
/// that need root-position identification should use `game.formula.root()`,
/// not the original formula's root, because the NodeIds differ.
pub fn build_parity_game(
    formula: &Formula,
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    env: &Environment,
) -> ParityGame {
    // Preprocess: rewrite to NNF so the rest of the construction can assume
    // negation only ever appears above atoms (Predicate / True / False).
    // The NNF formula is then both used for the build and stashed in the
    // returned ParityGame so callers can use its root NodeId for
    // identifying initial positions.
    let nnf_formula = super::nnf::to_nnf(formula);
    let formula = &nnf_formula;

    let var_priority = assign_var_priorities(formula);

    // Map each fixpoint variable to its body NodeId so we can resolve
    // `Variable(X)` to "edge to body of binder for X".
    let mut var_body: HashMap<FormulaVarId, NodeId> = HashMap::new();
    collect_var_bodies(formula, formula.root(), &mut var_body);

    // A position plays one step, so a step bound is written out first (mununu#1519: it was not
    // read, and `steps <= 2` was played as one step). The binders keep their identifiers.
    let nnf_formula = super::nnf::with_steps_written_out(formula, clts.state_count());
    let formula = &nnf_formula;

    let mut game = ParityGame {
        positions: Vec::new(),
        position_idx: HashMap::new(),
        owners: Vec::new(),
        priorities: Vec::new(),
        edges: Vec::new(),
        terminal_eve_wins: Vec::new(),
        terminals: HashSet::new(),
        // Stash the NNF formula so callers can identify root-formula
        // positions via `game.formula.root()`. Cloning is cheap — Formula
        // is a small arena of nodes + variable names.
        formula: nnf_formula.clone(),
    };

    let ctx = BuildContext {
        formula,
        clts,
        env,
        var_priority: &var_priority,
        var_body: &var_body,
    };

    // Lazy expansion: BFS from initials × root.
    let mut queue: Vec<Position> = Vec::new();
    for init in clts.initial_states() {
        let pos = Position {
            state: init.index(),
            node: formula.root(),
            choice: 0,
        };
        queue.push(pos);
        intern_position(&mut game, pos, formula, &var_priority);
    }

    while let Some(pos) = queue.pop() {
        let pos_idx = *game.position_idx.get(&pos).expect("position interned");

        // Skip already-expanded positions
        if !game.edges[pos_idx].is_empty() || game.terminals.contains(&pos_idx) {
            continue;
        }

        expand_position(pos, pos_idx, &ctx, &mut game, &mut queue);
    }

    game
}

/// Assign a parity priority to each fixpoint variable. Priorities follow
/// the standard "Streett"-style assignment: outer fixpoints get higher
/// priorities, mu-bound variables are odd, nu-bound variables are even.
/// The total range is `[0, formula.fixpoint_nesting_order().len()]`.
fn assign_var_priorities(formula: &Formula) -> HashMap<FormulaVarId, usize> {
    let nesting = formula.fixpoint_nesting_order();
    let total_levels = nesting.len();
    let mut var_priority = HashMap::with_capacity(total_levels);
    for (level, (var, is_mu)) in nesting.iter().enumerate() {
        // Outermost fixpoint gets priority `total_levels` (or
        // `total_levels - 1` depending on parity). Innermost gets 0 or 1.
        let base = total_levels - level;
        let priority = if *is_mu {
            // mu → odd; ensure odd
            if base.is_multiple_of(2) {
                base + 1
            } else {
                base
            }
        } else {
            // nu → even; ensure even
            if base.is_multiple_of(2) {
                base
            } else {
                base + 1
            }
        };
        var_priority.insert(*var, priority);
    }
    var_priority
}

/// Read-only view of the inputs `expand_position` needs. Bundles the
/// formula, plant CLTS, predicate environment, and the two precomputed
/// variable maps so the helper's signature stays under the
/// `clippy::too_many_arguments` threshold and the immutable-vs-mutable
/// boundary in BFS is explicit.
struct BuildContext<'a> {
    formula: &'a Formula,
    clts: &'a Clts<DefaultStateIdx, DefaultLabelIdx>,
    env: &'a Environment,
    var_priority: &'a HashMap<FormulaVarId, usize>,
    var_body: &'a HashMap<FormulaVarId, NodeId>,
}

/// Expand a single BFS position by dispatching on the formula node at
/// `pos.node`. Atomic positions (`True` / `False` / `Predicate`, plus
/// `Not` over atoms after NNF) become terminals; compound positions
/// (`And` / `Or` / `Modal` / `Mu` / `Nu` / `Variable`) get successor
/// edges added and the successors enqueued for later expansion.
///
/// Owner assignment follows standard parity-game encoding:
/// - `And` → Adam (∀ subformula must hold)
/// - `Or` → Eve (∃ subformula holds)
/// - `Modal` → `modal_owner(kind)` (Box → Adam, Diamond → Eve)
/// - `Mu` / `Nu` / `Variable` → free move (Eve, by convention; either
///   works since the position has exactly one successor).
fn expand_position(
    pos: Position,
    pos_idx: usize,
    ctx: &BuildContext<'_>,
    game: &mut ParityGame,
    queue: &mut Vec<Position>,
) {
    let formula = ctx.formula;
    let clts = ctx.clts;
    let env = ctx.env;
    let var_priority = ctx.var_priority;
    let var_body = ctx.var_body;
    let node = formula.node(pos.node);
    match node {
        Node::True => {
            set_terminal(game, pos_idx, true);
        }
        Node::False => {
            set_terminal(game, pos_idx, false);
        }
        Node::Predicate(name) => {
            let holds = env
                .predicate(name)
                .map(|bits| bits.get(pos.state).is_some_and(|b| *b))
                .unwrap_or(false);
            set_terminal(game, pos_idx, holds);
        }
        Node::Not(inner) => {
            // After the NNF preprocessing pass at function entry, `Not`
            // can only appear above atomic positions: Predicate, True,
            // or False. Compound negations (over And/Or/Modal/Mu/Nu)
            // are eliminated by NNF. The `_` arm asserts unreachable.
            match formula.node(*inner) {
                Node::True => set_terminal(game, pos_idx, false),
                Node::False => set_terminal(game, pos_idx, true),
                Node::Predicate(name) => {
                    let holds = env
                        .predicate(name)
                        .map(|bits| bits.get(pos.state).is_some_and(|b| *b))
                        .unwrap_or(false);
                    set_terminal(game, pos_idx, !holds);
                }
                other => {
                    unreachable!("Not over non-atomic node {other:?} after NNF — to_nnf is broken")
                }
            }
        }
        Node::And(l, r) => {
            let p_l = Position {
                state: pos.state,
                node: *l,
                choice: 0,
            };
            let p_r = Position {
                state: pos.state,
                node: *r,
                choice: 0,
            };
            game.owners[pos_idx] = Player::Adam;
            add_edge(game, formula, var_priority, pos_idx, p_l, queue);
            add_edge(game, formula, var_priority, pos_idx, p_r, queue);
        }
        Node::Or(l, r) => {
            let p_l = Position {
                state: pos.state,
                node: *l,
                choice: 0,
            };
            let p_r = Position {
                state: pos.state,
                node: *r,
                choice: 0,
            };
            game.owners[pos_idx] = Player::Eve;
            add_edge(game, formula, var_priority, pos_idx, p_l, queue);
            add_edge(game, formula, var_priority, pos_idx, p_r, queue);
        }
        Node::Modal {
            kind,
            guard,
            target,
        } => {
            let state_id = StateId::<DefaultStateIdx>::from_index(pos.state)
                .expect("position state index fits storage");
            if guard.max_steps == Some(0) {
                // No step to take: φ here, under the guard's own state filters, as the
                // evaluator reads it. A filter on a step is one that no step passes.
                let vars = clts.state_variable_bitset(state_id);
                let here = guard.labels.is_empty()
                    && guard.next.required.is_empty()
                    && guard.next.forbidden.is_empty()
                    && guard
                        .current
                        .required
                        .iter()
                        .all(|v| vars.contains(v.as_str()))
                    && !guard
                        .current
                        .forbidden
                        .iter()
                        .any(|v| vars.contains(v.as_str()));
                if here {
                    let next = Position {
                        state: pos.state,
                        node: *target,
                        choice: 0,
                    };
                    game.owners[pos_idx] = Player::Eve; // free move
                    add_edge(game, formula, var_priority, pos_idx, next, queue);
                } else {
                    set_terminal(game, pos_idx, false);
                }
                return;
            }
            match guard.control {
                Control::Controllable => {
                    // The controllable box, by the rule the fixpoint evaluator reads
                    // (`modal_forall`): every uncontrollable move leads into φ, and one of —
                    // the state has no controllable move; one controllable LABEL has all its
                    // transitions leading into φ (mununu#1469: the controller enables a label,
                    // the plant picks the transition); the state has a move the controller
                    // cannot withhold, and it withholds every controllable one and waits (the
                    // maintainer's ruling of 2026-12-31). As a game: the controller chooses a
                    // label or to wait (Eve), then the environment answers with one of its own
                    // moves or with a transition under the chosen label (Adam, at the position
                    // that carries the choice). `kind` (Box/Diamond) is subsumed by the
                    // controllability structure, exactly as in the evaluator; the guard's
                    // label and variable filters select the moves the box constrains.
                    //
                    // SOUNDNESS: exact for the rule above, which is the evaluator's; the two
                    // are held to the same winner at the initial states by
                    // `x1485_a_controller_may_wait_where_the_environment_has_a_move` and
                    // `x1469_a_controllable_label_with_two_targets_is_the_plants_choice`
                    // (`tests/ctxdsl`: a row has `U` in the parity-game column exactly when
                    // it has it in every other).
                    let step = |transition: &crate::clts::Transition<
                        DefaultStateIdx,
                        DefaultLabelIdx,
                    >| Position {
                        state: transition.target().index(),
                        node: *target,
                        choice: 0,
                    };
                    let mut env_targets: Vec<Position> = Vec::new();
                    // The controllable labels of the state the box constrains, in the plant's
                    // order, each with the targets of its transitions.
                    let mut labels: Vec<(Vec<usize>, Vec<Position>)> = Vec::new();
                    let mut waits = false;
                    for transition in clts.outgoing(state_id) {
                        let controllable = transition.is_controllable(clts);
                        waits |= !controllable;
                        if !guard_matches_labels_and_vars(state_id, transition, guard, clts) {
                            continue;
                        }
                        if !controllable {
                            env_targets.push(step(transition));
                            continue;
                        }
                        let key = transition.label_key();
                        match labels.iter_mut().find(|(k, _)| *k == key) {
                            Some((_, targets)) => targets.push(step(transition)),
                            None => labels.push((key, vec![step(transition)])),
                        }
                    }
                    let answers: Option<Vec<Position>> = match pos.choice {
                        // The controller has not chosen yet.
                        0 if labels.is_empty() => Some(env_targets),
                        0 => None,
                        WAIT => Some(env_targets),
                        k => {
                            let chosen = usize::try_from(k)
                                .ok()
                                .and_then(|k| labels.get(k.wrapping_sub(1)))
                                .map(|(_, targets)| targets.clone())
                                .unwrap_or_default();
                            Some(env_targets.into_iter().chain(chosen).collect())
                        }
                    };
                    match answers {
                        // The environment answers. With no move to answer with, the box holds
                        // (the empty-box convention, as in the evaluator).
                        Some(answers) if answers.is_empty() => {
                            set_terminal(game, pos_idx, true);
                        }
                        Some(answers) => {
                            game.owners[pos_idx] = Player::Adam;
                            for next in answers {
                                add_edge(game, formula, var_priority, pos_idx, next, queue);
                            }
                        }
                        // The controller chooses: a label, or to wait where a move it cannot
                        // withhold remains.
                        None => {
                            game.owners[pos_idx] = Player::Eve;
                            let mut options: Vec<u32> = (1..=labels.len())
                                .filter_map(|k| u32::try_from(k).ok())
                                .collect();
                            if waits {
                                options.push(WAIT);
                            }
                            for choice in options {
                                let next = Position { choice, ..pos };
                                add_edge(game, formula, var_priority, pos_idx, next, queue);
                            }
                        }
                    }
                }
                Control::All | Control::Environment => {
                    // Model-checking modality (verifier/refuter by modal kind).
                    // Unchanged: `Control::All` is the single-agent Kleene modal;
                    // `Control::Environment` (rare; from inverted formulas) keeps
                    // the existing behavior pending a dual synthesis treatment.
                    let owner = modal_owner(*kind);
                    game.owners[pos_idx] = owner;
                    for transition in clts.outgoing(state_id) {
                        if !transition_matches_guard(transition, guard, clts, state_id) {
                            continue;
                        }
                        let next = Position {
                            state: transition.target().index(),
                            node: *target,
                            choice: 0,
                        };
                        add_edge(game, formula, var_priority, pos_idx, next, queue);
                    }
                    // If no outgoing transitions matched, the position has no
                    // successors. Box with no successors is vacuously
                    // satisfied (Eve wins); Diamond with no successors is
                    // unsatisfiable (Adam wins).
                    if game.edges[pos_idx].is_empty() {
                        let eve_wins = matches!(kind, ModalKind::Box);
                        set_terminal(game, pos_idx, eve_wins);
                    }
                }
            }
        }
        Node::Mu { body, .. } | Node::Nu { body, .. } => {
            let next = Position {
                state: pos.state,
                node: *body,
                choice: 0,
            };
            game.owners[pos_idx] = Player::Eve; // free move; either player works
            add_edge(game, formula, var_priority, pos_idx, next, queue);
        }
        Node::Variable(var) => {
            let body = var_body
                .get(var)
                .copied()
                .expect("variable should have a binder");
            let next = Position {
                state: pos.state,
                node: body,
                choice: 0,
            };
            game.owners[pos_idx] = Player::Eve; // free move
            add_edge(game, formula, var_priority, pos_idx, next, queue);
        }
    }
}

/// Convert a position into a terminal: add a self-loop with priority
/// 0 (if Eve wins this terminal) or 1 (if Adam wins). The self-loop ensures
/// every position has at least one outgoing edge — eliminates "no-moves"
/// edge cases in the Zielonka recursion. Infinite plays at the terminal
/// resolve via the parity priority.
fn set_terminal(game: &mut ParityGame, pos_idx: usize, eve_wins: bool) {
    game.terminals.insert(pos_idx);
    game.terminal_eve_wins[pos_idx] = eve_wins;
    game.priorities[pos_idx] = if eve_wins { 0 } else { 1 };
    // Self-loop: position points to itself
    if !game.edges[pos_idx].contains(&pos_idx) {
        game.edges[pos_idx].push(pos_idx);
    }
    // Owner doesn't matter for self-loops at terminal priority — either
    // way the parity priority decides the infinite-play winner.
    game.owners[pos_idx] = Player::Eve;
}

fn intern_position(
    game: &mut ParityGame,
    pos: Position,
    formula: &Formula,
    var_priority: &HashMap<FormulaVarId, usize>,
) -> usize {
    if let Some(&idx) = game.position_idx.get(&pos) {
        return idx;
    }
    let idx = game.positions.len();
    game.positions.push(pos);
    game.position_idx.insert(pos, idx);
    game.owners.push(Player::Eve);
    // A play that regenerates a fixpoint passes through its VARIABLE (whose move is to the
    // body, not back to the binder), so the variable carries the binder's priority. With the
    // priority on the binder alone a cycle through `X` of `mu X. …` saw only priority 0 and
    // the controller won it: the game read every least fixpoint as a greatest one, and a
    // strategy "winning" in it could loop for ever short of the goal (mununu#1420). Pinned
    // by `a_play_that_regenerates_a_least_fixpoint_for_ever_is_lost` below.
    let priority = match formula.node(pos.node) {
        Node::Mu { var, .. } => *var_priority.get(var).copied().get_or_insert(1),
        Node::Nu { var, .. } => *var_priority.get(var).copied().get_or_insert(0),
        Node::Variable(var) => var_priority.get(var).copied().unwrap_or(0),
        _ => 0,
    };
    game.priorities.push(priority);
    game.edges.push(Vec::new());
    game.terminal_eve_wins.push(false);
    idx
}

fn add_edge(
    game: &mut ParityGame,
    formula: &Formula,
    var_priority: &HashMap<FormulaVarId, usize>,
    src: usize,
    target: Position,
    queue: &mut Vec<Position>,
) {
    let target_idx = if game.position_idx.contains_key(&target) {
        game.position_idx[&target]
    } else {
        let idx = intern_position(game, target, formula, var_priority);
        queue.push(target);
        idx
    };
    if !game.edges[src].contains(&target_idx) {
        game.edges[src].push(target_idx);
    }
}

fn collect_var_bodies(formula: &Formula, id: NodeId, out: &mut HashMap<FormulaVarId, NodeId>) {
    match formula.node(id) {
        Node::Mu { var, body } | Node::Nu { var, body } => {
            out.insert(*var, *body);
            collect_var_bodies(formula, *body, out);
        }
        Node::And(l, r) | Node::Or(l, r) => {
            collect_var_bodies(formula, *l, out);
            collect_var_bodies(formula, *r, out);
        }
        Node::Not(inner) => collect_var_bodies(formula, *inner, out),
        Node::Modal { target, .. } => collect_var_bodies(formula, *target, out),
        Node::True | Node::False | Node::Predicate(_) | Node::Variable(_) => {}
    }
}

fn modal_owner(kind: ModalKind) -> Player {
    match kind {
        ModalKind::Diamond => Player::Eve,
        ModalKind::Box => Player::Adam,
    }
}

/// Match a transition against a modal guard. Respects:
/// - The controllability flag (`Control::All|Controllable|Environment`).
/// - Label-name filter, current-state variable filter, and next-state variable
///   filter — all delegated to the shared
///   [`super::guard_matches_labels_and_vars`] helper so that parity-game and
///   evaluator semantics stay in sync.
fn transition_matches_guard(
    transition: &crate::clts::Transition<DefaultStateIdx, DefaultLabelIdx>,
    guard: &Guard,
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    source: StateId<DefaultStateIdx>,
) -> bool {
    // 1. Controllability flag.
    let control_ok = match guard.control {
        Control::All => true,
        Control::Controllable => transition.is_controllable(clts),
        Control::Environment => !transition.is_controllable(clts),
    };
    if !control_ok {
        return false;
    }

    // 2–4. Label and variable filters — shared with the evaluator.
    guard_matches_labels_and_vars(source, transition, guard, clts)
}

// ---------------------------------------------------------------------------
// Zielonka recursive solver
// ---------------------------------------------------------------------------

/// Solve a parity game via Zielonka's recursive algorithm.
///
/// Returns a `ParitySolution` containing per-position winner and Eve's
/// positional strategy on her winning region.
///
/// The strategy is the one the recursion constructs (mununu#1420): inside an attractor it is
/// the move that brings the play one step closer to the attractor's target, at a position of
/// the highest priority any move that stays in the subgame, and elsewhere the strategy of the
/// subgame the position was won in. "Any successor in the winning region" is NOT a winning
/// strategy once a priority is odd: it may stay in the region for ever without reaching the
/// goal. Pinned by `the_strategy_reaches_the_goal_it_does_not_only_stay_in_the_region` below
/// and by the `parity-game` column of the synthesis cell tables (`tests/ctxdsl`), where the
/// controller built from it is checked on the plant composed with it.
pub fn solve(game: &ParityGame) -> ParitySolution {
    let n = game.len();
    let mut universe: BitVec<usize, Lsb0> = BitVec::repeat(true, n);
    let (active, strategy) = solve_subgame(game, &mut universe);
    let mut winner = vec![Player::Adam; n];
    for i in 0..n {
        if active[i] == Some(Player::Eve) {
            winner[i] = Player::Eve;
        } else if active[i] == Some(Player::Adam) {
            winner[i] = Player::Adam;
        } else if game.terminals.contains(&i) {
            winner[i] = if game.terminal_eve_wins[i] {
                Player::Eve
            } else {
                Player::Adam
            };
        }
    }
    let eve_strategy = (0..n)
        .map(|i| {
            if winner[i] == Player::Eve && game.owners[i] == Player::Eve {
                strategy[i]
            } else {
                None
            }
        })
        .collect();
    ParitySolution {
        winner,
        eve_strategy,
    }
}

/// Recursive Zielonka over a subgame defined by `universe`. Returns, per position, `Some`
/// winner for positions in the subgame and `None` otherwise, and Eve's move at the positions
/// she owns and wins in it.
fn solve_subgame(
    game: &ParityGame,
    universe: &mut BitVec<usize, Lsb0>,
) -> (Vec<Option<Player>>, Vec<Option<usize>>) {
    let n = game.len();
    let mut result = vec![None; n];
    let mut strategy: Vec<Option<usize>> = vec![None; n];

    if !universe.any() {
        return (result, strategy);
    }

    // Find max priority in the subgame
    let mut max_prio = 0usize;
    let mut max_prio_set: BitVec<usize, Lsb0> = BitVec::repeat(false, n);
    for i in 0..n {
        if !universe[i] {
            continue;
        }
        match game.priorities[i].cmp(&max_prio) {
            std::cmp::Ordering::Greater => {
                max_prio = game.priorities[i];
                max_prio_set.fill(false);
                max_prio_set.set(i, true);
            }
            std::cmp::Ordering::Equal => {
                max_prio_set.set(i, true);
            }
            std::cmp::Ordering::Less => {}
        }
    }

    let player = if max_prio.is_multiple_of(2) {
        Player::Eve
    } else {
        Player::Adam
    };
    let opponent = match player {
        Player::Eve => Player::Adam,
        Player::Adam => Player::Eve,
    };

    // Compute attractor of the player to max_prio_set within universe
    let (attr_self, toward_max) = compute_attractor(game, universe, &max_prio_set, player);

    // Recurse on universe \ attr_self
    let mut sub_universe = universe.clone();
    for i in 0..n {
        if attr_self[i] {
            sub_universe.set(i, false);
        }
    }
    let (sub_result, sub_strategy) = solve_subgame(game, &mut sub_universe);

    // Collect opponent's wins in the subgame
    let mut opp_wins: BitVec<usize, Lsb0> = BitVec::repeat(false, n);
    for (i, win) in sub_result.iter().enumerate().take(n) {
        if *win == Some(opponent) {
            opp_wins.set(i, true);
        }
    }

    if !opp_wins.any() {
        // Player wins everything in `attr_self ∪ sub_universe`
        for i in 0..n {
            if universe[i] {
                result[i] = Some(player);
            }
        }
        if player == Player::Eve {
            for i in 0..n {
                if !universe[i] || game.owners[i] != Player::Eve {
                    continue;
                }
                strategy[i] = if max_prio_set[i] {
                    // At the highest priority any move that stays in the subgame does.
                    game.edges[i].iter().copied().find(|&s| universe[s])
                } else if attr_self[i] {
                    toward_max[i]
                } else {
                    sub_strategy[i]
                };
            }
        }
        return (result, strategy);
    }

    // Otherwise, opponent's region in subgame extends back: compute
    // attractor of opponent to opp_wins within full universe
    let (attr_opp, toward_opp) = compute_attractor(game, universe, &opp_wins, opponent);

    // Recurse on universe \ attr_opp
    let mut sub_universe2 = universe.clone();
    for i in 0..n {
        if attr_opp[i] {
            sub_universe2.set(i, false);
        }
    }
    let (sub_result2, sub_strategy2) = solve_subgame(game, &mut sub_universe2);

    for i in 0..n {
        if attr_opp[i] {
            result[i] = Some(opponent);
            if opponent == Player::Eve && game.owners[i] == Player::Eve {
                // Where she already won the first subgame, that strategy; on the way to it,
                // the attractor's.
                strategy[i] = if opp_wins[i] {
                    sub_strategy[i]
                } else {
                    toward_opp[i]
                };
            }
        } else if sub_result2[i].is_some() {
            result[i] = sub_result2[i];
            strategy[i] = sub_strategy2[i];
        }
    }

    (result, strategy)
}

/// Attractor: the set of positions from which `player` can force play
/// into `target` within `universe` (using only positions in `universe`), and, for each
/// position `player` owns that is added, the move that brings the play one step closer to
/// `target` (a successor that was in the attractor before the position was).
///
/// Player-owned positions: at least one out-edge into the attractor.
/// Opponent-owned positions: ALL out-edges (within universe) into the attractor.
fn compute_attractor(
    game: &ParityGame,
    universe: &BitVec<usize, Lsb0>,
    target: &BitVec<usize, Lsb0>,
    player: Player,
) -> (BitVec<usize, Lsb0>, Vec<Option<usize>>) {
    let n = game.len();
    let mut attr = target.clone();
    let mut toward: Vec<Option<usize>> = vec![None; n];
    // Restrict to universe
    for i in 0..n {
        if !universe[i] {
            attr.set(i, false);
        }
    }

    let mut changed = true;
    while changed {
        changed = false;
        let snapshot = attr.clone();
        for i in 0..n {
            if !universe[i] || snapshot[i] {
                continue;
            }
            let owner = game.owners[i];
            let succs_in_universe: Vec<usize> = game.edges[i]
                .iter()
                .copied()
                .filter(|&s| universe[s])
                .collect();
            // Standard attractor (every position has ≥ 1 successor thanks to
            // terminal self-loops):
            //   Player-owned: ANY successor in attr.
            //   Opponent-owned: ALL successors in attr (and at least one).
            let in_attr = if owner == player {
                let step = succs_in_universe.iter().copied().find(|&s| snapshot[s]);
                toward[i] = step;
                step.is_some()
            } else {
                !succs_in_universe.is_empty() && succs_in_universe.iter().all(|&s| snapshot[s])
            };
            if in_attr {
                attr.set(i, true);
                changed = true;
            }
        }
    }
    (attr, toward)
}

#[cfg(test)]
mod tests {
    use super::super::parser;
    use super::*;
    use crate::context_dsl;

    fn realize_for_test(
        ctxdsl: &str,
        automaton: &str,
    ) -> (Clts<DefaultStateIdx, DefaultLabelIdx>, Environment) {
        let doc = context_dsl::parse(ctxdsl).expect("parse");
        let realized = context_dsl::realize_context(&doc, &[]).expect("realize");
        let clts = realized.context.clts(automaton).expect("automaton").clone();
        let env = realized.environment_for(automaton);
        (clts, env)
    }

    const TICK_CTXDSL: &str = r#"
context test {
    automata {
        automaton M {
            states { state s0 initial; state s1; }
            transitions {
                transition s0 -> s1 on label tick;
                transition s1 -> s0 on label tick;
            }
        }
    }
}
"#;

    /// mununu#1420 — the strategy `solve` returns is a winning one. On this plant `stay`
    /// (listed first) keeps the play in the winning region for ever and `go` reaches the
    /// goal; "any successor in the winning region" picked `stay`, and the controller built
    /// from it never reached the goal. In either order of the two labels the strategy at
    /// the controllable step of `S0` is `go`.
    #[test]
    fn the_strategy_reaches_the_goal_it_does_not_only_stay_in_the_region() {
        for (first, second) in [("stay", "go"), ("go", "stay")] {
            let to = |label: &str| if label == "go" { "Goal" } else { "S0" };
            let src = format!(
                "context reach {{ automata {{ automaton M {{
                    controllable {{ label stay; label go; }}
                    states {{ state S0 initial; state Goal; }}
                    transitions {{
                        transition S0 -> {} on label {first};
                        transition S0 -> {} on label {second};
                        transition Goal -> Goal on label tick;
                    }}
                }} }} mu_formulas {{ formula reach {{ over M;
                    body = mu X. (Goal || ([(ctrl = controllable)] X && <> true)); }} }} }}",
                to(first),
                to(second)
            );
            let (clts, env, formula) = realize_formula(&src, "M", "reach");
            let game = build_parity_game(&formula, &clts, &env);
            let solution = solve(&game);
            let s0 = state_index(&clts, "S0");
            let goal = state_index(&clts, "Goal");
            let step = game
                .positions
                .iter()
                .position(|p| {
                    p.state == s0
                        && p.choice == 0
                        && matches!(
                            game.formula.node(p.node),
                            Node::Modal { guard, .. } if guard.control == Control::Controllable
                        )
                })
                .expect("the controllable step of S0");
            assert_eq!(solution.winner[step], Player::Eve, "{first} first");
            let chosen = solution.eve_strategy[step].expect("a move at a position Eve wins");
            // The position that carries the choice hands the move to the plant: every
            // transition under the chosen label leads to the goal.
            let lands: Vec<usize> = game.edges[chosen]
                .iter()
                .map(|next| game.positions[*next].state)
                .collect();
            assert_eq!(lands, vec![goal], "{first} first: the strategy takes `go`");
        }
    }

    /// The plant `automaton` of `ctxdsl`, and the formula `name` of its `mu_formulas` block
    /// with the environment that binds its atoms (a state name is bound for the formulas the
    /// document declares).
    fn realize_formula(
        ctxdsl: &str,
        automaton: &str,
        name: &str,
    ) -> (Clts<DefaultStateIdx, DefaultLabelIdx>, Environment, Formula) {
        let doc = context_dsl::parse(ctxdsl).expect("parse");
        let realized = context_dsl::realize_context(&doc, &[]).expect("realize");
        let clts = realized.context.clts(automaton).expect("automaton").clone();
        let env = realized.environment_for(automaton);
        let formula = realized.formulas[name].formula.clone();
        (clts, env, formula)
    }

    fn state_index(clts: &Clts<DefaultStateIdx, DefaultLabelIdx>, name: &str) -> usize {
        clts.states()
            .find(|s| clts.state_name(*s) == Some(name))
            .expect("the state")
            .index()
    }

    /// mununu#1420 — the game on its own, with no fixpoint evaluation before it: a least
    /// fixpoint that can only be regenerated for ever is lost. `Loop` never reaches `Goal`
    /// and `Reach` always does; the game used to say "won" for every row.
    #[test]
    fn a_play_that_regenerates_a_least_fixpoint_for_ever_is_lost() {
        // (automaton, formula, the controller wins at `S0`)
        let rows = [
            ("Loop", "mu X. (Goal || <> X)", false),
            ("Reach", "mu X. (Goal || <> X)", true),
            ("Loop", "nu X. ((!Goal) && [] X)", true),
            ("Reach", "nu X. ((!Goal) && [] X)", false),
            ("Loop", "nu Y. mu X. ((Goal && [] Y) || <> X)", false),
            ("Reach", "nu Y. mu X. ((Goal && [] Y) || <> X)", true),
            ("Loop", "mu X. ((nu Y. ((!Goal) && [] Y)) || <> X)", true),
            ("Reach", "mu X. ((nu Y. (Goal && [] Y)) || <> X)", true),
            ("Loop", "mu X. ((nu Y. (Goal && [] Y)) || <> X)", false),
        ];
        let formulas: String = rows
            .iter()
            .enumerate()
            .map(|(i, (over, body, _))| format!("formula f{i} {{ over {over}; body = {body}; }}\n"))
            .collect();
        let src = format!(
            "context looping {{ automata {{
                automaton Loop {{
                    states {{ state S0 initial; state Goal; }}
                    transitions {{
                        transition S0 -> S0 on label tick;
                        transition Goal -> Goal on label tick;
                    }}
                }}
                automaton Reach {{
                    states {{ state S0 initial; state Goal; }}
                    transitions {{
                        transition S0 -> Goal on label tock;
                        transition Goal -> Goal on label tock;
                    }}
                }}
            }} mu_formulas {{ {formulas} }} }}"
        );
        for (i, (over, body, eve_wins)) in rows.into_iter().enumerate() {
            let (clts, env, formula) = realize_formula(&src, over, &format!("f{i}"));
            let game = build_parity_game(&formula, &clts, &env);
            let solution = solve(&game);
            let root = game.position_idx[&Position {
                state: state_index(&clts, "S0"),
                node: game.formula.root(),
                choice: 0,
            }];
            assert_eq!(
                solution.winner[root] == Player::Eve,
                eve_wins,
                "{over}: {body}"
            );
        }
    }

    #[test]
    fn build_game_for_safety_formula_terminates() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        let formula = parser::parse("nu X. (true && [] X)").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        assert!(!game.is_empty(), "game should have positions");
        assert_eq!(game.owners.len(), game.len());
        assert_eq!(game.priorities.len(), game.len());
    }

    #[test]
    fn solve_safety_realizable_when_invariant_holds() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        let formula = parser::parse("nu X. (true && [] X)").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        let solution = solve(&game);
        let initial_pos = Position {
            state: 0,
            // Use the NNF formula's root (NodeIds may differ from the
            // original formula's root after the to_nnf transform).
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        assert_eq!(solution.winner[initial_idx], Player::Eve);
    }

    #[test]
    fn solve_safety_unrealizable_when_invariant_violated() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        let formula = parser::parse("nu X. (false && [] X)").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        let solution = solve(&game);
        let initial_pos = Position {
            state: 0,
            // Use the NNF formula's root (NodeIds may differ from the
            // original formula's root after the to_nnf transform).
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        assert_eq!(solution.winner[initial_idx], Player::Adam);
    }

    /// After NNF preprocessing, the build no longer falls back on compound
    /// Not approximations. This test exercises a formula with compound
    /// negations that previously hit the pass-through branch:
    ///
    ///     ! ((! Bad) && [] (! Bad))   ≡ Bad ∨ <> Bad
    ///
    /// On a simple two-state automaton with no Bad predicate registered,
    /// the formula evaluates to false everywhere — Adam wins at the
    /// initial position. The test verifies the build doesn't panic and
    /// the verdict is correct.
    #[test]
    fn build_handles_compound_not_via_nnf() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        // Compound Not: `! ((! q) && (! r))` → DNF/NNF: `q || r`
        let formula = parser::parse("! ((! q) && (! r))").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        // Build did not panic on compound Not — that's the main check.
        assert!(!game.is_empty());
        let solution = solve(&game);
        // q and r are unregistered predicates → both evaluate false at
        // any state → q || r is false everywhere → Adam wins.
        let initial_pos = Position {
            state: 0,
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        assert_eq!(solution.winner[initial_idx], Player::Adam);
    }

    /// Compound Not over a fixpoint:
    ///
    ///     ! (mu Y. (true || <> Y))   ≡ nu Y. (false && [] Y)   ≡ false
    ///
    /// After NNF this reduces to a Nu-False formula that's false
    /// everywhere. Validates the fixpoint duality through Not.
    #[test]
    fn build_handles_compound_not_through_fixpoint() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        let formula = parser::parse("! (mu Y. (true || (<> Y)))").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        let solution = solve(&game);
        let initial_pos = Position {
            state: 0,
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        // Outer NNF: ! (mu Y. true || <> Y) → nu Y. false && [] Y. The
        // false at every step makes nu's body empty, so Adam wins.
        assert_eq!(solution.winner[initial_idx], Player::Adam);
    }

    /// A modal guarded by a label name should restrict the parity-game
    /// edges to only transitions whose labels include that name. This
    /// test uses `<labels = {tick}> X` over the TICK_CTXDSL where the
    /// only label is `tick`, so the result matches the unguarded
    /// `<> X` semantics.
    #[test]
    fn build_filters_by_label_name() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        let formula = parser::parse("nu X. (true && [labels = {tick}] X)").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        let solution = solve(&game);
        let initial_pos = Position {
            state: 0,
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        assert_eq!(solution.winner[initial_idx], Player::Eve);
    }

    /// A modal guarded by a NON-EXISTENT label name. The guard filter
    /// excludes every transition, so the box becomes vacuously satisfied
    /// (no successors → terminal Eve-wins for box modals).
    #[test]
    fn build_label_filter_with_no_matching_transitions() {
        let (clts, env) = realize_for_test(TICK_CTXDSL, "M");
        // Label `nonexistent` is not in the alphabet — all transitions
        // are filtered out. Box becomes vacuous (Eve wins).
        let formula = parser::parse("nu X. (true && [labels = {nonexistent}] X)").unwrap();
        let game = build_parity_game(&formula, &clts, &env);
        let solution = solve(&game);
        let initial_pos = Position {
            state: 0,
            node: game.formula.root(),
            choice: 0,
        };
        let initial_idx = game.position_idx[&initial_pos];
        assert_eq!(solution.winner[initial_idx], Player::Eve);
    }

    /// Pinning test for the shared `guard_matches_labels_and_vars` function:
    /// verifies that the free function (shared between evaluator and parity
    /// game) produces the same label-filter results as the parity-game
    /// build would produce by inspecting which edges are actually generated.
    ///
    /// Concretely: on TICK_CTXDSL the only transition label is `tick`.
    /// A guard requiring `{tick}` should match exactly the one transition
    /// available; a guard requiring `{other}` should match none.
    #[test]
    fn shared_guard_filter_matches_expected_transitions() {
        use super::guard_matches_labels_and_vars;
        use crate::clts::StateId;

        let (clts, _env) = realize_for_test(TICK_CTXDSL, "M");

        // Get the first initial state — s0 at index 0
        let s0 = StateId::<DefaultStateIdx>::from_index(0).expect("s0 exists");

        let mut matching_tick = 0usize;
        let mut matching_other = 0usize;

        let guard_tick = super::Guard {
            labels: vec!["tick".to_string()],
            ..Default::default()
        };
        let guard_other = super::Guard {
            labels: vec!["other".to_string()],
            ..Default::default()
        };

        for transition in clts.outgoing(s0) {
            if guard_matches_labels_and_vars(s0, transition, &guard_tick, &clts) {
                matching_tick += 1;
            }
            if guard_matches_labels_and_vars(s0, transition, &guard_other, &clts) {
                matching_other += 1;
            }
        }

        // TICK_CTXDSL has exactly one transition out of s0 (s0 -> s1 on tick)
        assert_eq!(
            matching_tick, 1,
            "guard {{tick}} must match the tick transition"
        );
        assert_eq!(matching_other, 0, "guard {{other}} must match nothing");
    }
}

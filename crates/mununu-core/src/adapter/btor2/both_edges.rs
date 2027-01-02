//! mununu#1256 — the model of a design clocked on **both edges of one clock**: one step per
//! clock period, the two edges composed.
//!
//! The lift's model has one implicit clock and every `next` fires on each step, so a design
//! with cells on `posedge clk` and on `negedge clk` had no exact form: refused, or — under
//! `--merge-clock-domains` — stepped in lockstep, where neither verdict is about the design.
//! There is one clock and no crossing, so the design is synchronous, and its exact model is
//! not far: for such a design the lift's script gives every flop an enable on the level its
//! clock has before the flop's edge (`next q = ite(!clk, d, q)` for a rising-edge flop,
//! `next r = ite(clk, d, r)` for a falling-edge one), which is the model with one step per
//! clock EDGE once `clk` alternates. This module composes two of those steps into one:
//!
//! - the **rising half** is the transition with `clk = 0` (the level before the rising edge):
//!   the rising-edge cells take their `d`, the falling-edge cells hold;
//! - the **falling half** is the transition with `clk = 1`, read over the state the rising half
//!   left and over a second, fresh copy of every input it reads (`name$fall` — what the input
//!   is when the clock falls, which nothing ties to what it was when the clock rose);
//! - `next s = falling(rising(s, i), i$fall)`.
//!
//! One step of the result is one clock period, from the instant before one rising edge to the
//! instant before the next — the sampling point of `@(posedge clk)`, so a property sampled on
//! the rising edge, its `$past` shadows, every monitor, every bound counted in cycles and every
//! engine read the model as they read a single-edge design. `clk` itself becomes the constant
//! `0`: that is its level at every sampling point, and every named net is evaluated there.
//!
//! SOUNDNESS: exact for a property sampled on the rising edge — the states of the result are
//! the states of the design at the instants before its rising edges, with nothing abstracted
//! (the falling-edge inputs are free, as every input is). Holds for cells written on either
//! edge directly or through an inverted copy of the clock (the enable is on the cell's own
//! clock net), and for a clock that starts low and rises first, which is how mununu's replay
//! bench and reset simulation drive it. A flop's asynchronous reset or load acts at both
//! instants, the one where the flop holds included (the enable reads the visible value:
//! mununu#1530, `e2e_x1530_an_asynchronous_control_acts_at_the_edge_where_the_register_holds`);
//! a pulse that starts and ends between two edges is not in the model, as in a single-edge
//! lift. It is NOT claimed for a property sampled on the
//! falling edge (the caller withholds that verdict: [`crate::adapter::slang::translate`]
//! records the edge), nor for a model that already carries `bad` / `constraint` / `fair` /
//! `justice` lines (refused here: each would have to hold at the instant between the edges
//! too). Pinned by `x1256_the_cycle_model_is_two_edge_steps_composed` (every reachable state
//! of the composed model against two steps of the per-edge model, on the cases of its table)
//! and by the image test `e2e_x1256_a_design_on_both_edges_of_one_clock_is_verified`.
//!
//! engine: none of its own — a BTOR2 rewrite before every engine; the roster reads the result
//! as a single-clock design.

use std::collections::HashMap;

use crate::adapter::btor2::ast::{Btor2File, ConstValue, Line, Nid, Node, Op, Operand, Sort};

/// The suffix of the second copy of an input: its value when the clock falls.
pub const FALL_SUFFIX: &str = "$fall";

/// How the line that says what a step of the composed model is begins, up to the clock's name.
const PERIOD_OF: &str = "; mununu#1256: one step is one period of `";

/// The clock of a model [`compose_clock_cycle`] composed, whose constant is the level of the
/// clock before its rising edge and no value the user gave; `None` for any other model.
pub fn clock_of(btor2: &str) -> Option<&str> {
    btor2
        .lines()
        .find_map(|l| l.strip_prefix(PERIOD_OF)?.split('`').next())
}

/// The composed model and what the composition added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockCycleModel {
    /// The BTOR2 text: the per-edge model's lines with the clock a constant and the `next`
    /// lines replaced, the new nodes appended.
    pub btor2: String,
    /// The named inputs the falling half reads, sorted: each has a `name$fall` copy.
    pub fall_inputs: Vec<String>,
}

/// Compose the two edge steps of `per_edge` (a model whose every storage cell is enabled on the
/// level of the input `clock` before its edge) into one step per clock period. `Err` says why
/// the text cannot be composed; nothing is returned for it.
pub fn compose_clock_cycle(per_edge: &str, clock: &str) -> Result<ClockCycleModel, String> {
    let file = crate::adapter::btor2::parser::parse(per_edge).map_err(|e| e.message)?;
    let clock_line = file
        .inputs()
        .find(|l| matches!(&l.node, Node::Input { symbol: Some(s), .. } if s == clock))
        .ok_or_else(|| format!("the model has no input named `{clock}`"))?;
    let (clock_nid, clock_sort) = match &clock_line.node {
        Node::Input { sort, .. } => (clock_line.nid, *sort),
        _ => return Err(format!("`{clock}` is not an input of the model")),
    };
    if !matches!(
        file.lookup(clock_sort).map(|l| &l.node),
        Some(Node::Sort {
            sort: Sort::BitVec { width: 1 }
        })
    ) {
        return Err(format!("the clock `{clock}` is not one bit wide"));
    }
    if let Some(l) = file.lines.iter().find(|l| {
        matches!(
            l.node,
            Node::Bad { .. } | Node::Constraint { .. } | Node::Fair { .. } | Node::Justice { .. }
        )
    }) {
        return Err(format!(
            "the model carries a `{}` line, which would have to hold between the two edges too",
            l.node.kind_keyword()
        ));
    }

    // The base: the clock is the constant 0, in place (the id and the name stay, as `--pin`
    // writes a pinned input), so every line of the model reads the level before the rising edge.
    let mut base = file.clone();
    if let Some(&i) = base.by_nid.get(&clock_nid) {
        base.lines[i].node = Node::Const {
            sort: clock_sort,
            value: ConstValue::Zero,
            symbol: None,
        };
    }
    let mut c = Composer {
        base: &base,
        clock: clock_nid,
        added: Vec::new(),
        added_by_nid: HashMap::new(),
        next_nid: base.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1,
        rising_next: HashMap::new(),
        fall_inputs: Vec::new(),
        one: None,
    };
    let one = c.push(Node::Const {
        sort: clock_sort,
        value: ConstValue::One,
        symbol: None,
    });
    c.one = Some(one);

    // In declaration order, so the ids of the result do not depend on a map's order.
    let nexts: Vec<(Nid, Nid, Operand)> = base
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { sort, state, value } => Some((*sort, *state, *value)),
            _ => None,
        })
        .collect();
    let mut rise_memo: HashMap<Nid, Operand> = HashMap::new();
    for (_, state, value) in &nexts {
        let v = c.instantiate(*value, Half::Rising, &mut rise_memo);
        c.rising_next.insert(*state, v);
    }
    let mut fall_memo: HashMap<Nid, Operand> = HashMap::new();
    let mut composed: Vec<(Nid, Nid, Operand)> = Vec::with_capacity(nexts.len());
    for (sort, state, value) in &nexts {
        let v = c.instantiate(*value, Half::Falling, &mut fall_memo);
        composed.push((*sort, *state, v));
    }
    for (sort, state, value) in composed {
        c.push(Node::Next { sort, state, value });
    }

    let mut fall_inputs = std::mem::take(&mut c.fall_inputs);
    fall_inputs.sort();
    fall_inputs.dedup();
    let added = Btor2File {
        by_nid: c.added_by_nid.clone(),
        lines: std::mem::take(&mut c.added),
    };

    // The text: the per-edge model's own lines (comments and source positions kept), the clock
    // line rewritten, the `next` lines dropped, then the added nodes.
    let mut out = String::with_capacity(per_edge.len() * 2);
    for raw in per_edge.lines() {
        let code = raw.split(';').next().unwrap_or("");
        let mut tokens = code.split_whitespace();
        let nid = tokens.next().and_then(|t| t.parse::<Nid>().ok());
        match (nid, tokens.next()) {
            (Some(_), Some("next")) => continue,
            (Some(n), Some("input")) if n == clock_nid => {
                out.push_str(&format!("{n} zero {clock_sort} {clock}"));
                if let Some(pos) = raw.find(';') {
                    out.push(' ');
                    out.push_str(&raw[pos..]);
                }
            }
            _ => out.push_str(raw),
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "{PERIOD_OF}{clock}` (its rising edge, then its falling \
         edge); `{clock}` is its level before the rising edge; `<input>{FALL_SUFFIX}` is the \
         input when the clock falls\n"
    ));
    out.push_str(&crate::adapter::btor2::emit::emit_btor2(&added));
    Ok(ClockCycleModel {
        btor2: out,
        fall_inputs,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Half {
    /// `clk = 0`, over the state and the inputs as they are: only constant enables fold.
    Rising,
    /// `clk = 1`, over the state the rising half left and a fresh copy of every input.
    Falling,
}

struct Composer<'a> {
    base: &'a Btor2File,
    clock: Nid,
    added: Vec<Line>,
    added_by_nid: HashMap<Nid, usize>,
    next_nid: Nid,
    /// state → its value after the rising half.
    rising_next: HashMap<Nid, Operand>,
    fall_inputs: Vec<String>,
    one: Option<Nid>,
}

fn through(v: Operand, edge: Operand) -> Operand {
    if edge.is_negated() { Operand(-v.0) } else { v }
}

impl Composer<'_> {
    fn push(&mut self, node: Node) -> Nid {
        self.push_with(node, Vec::new())
    }

    fn push_with(&mut self, node: Node, immediates: Vec<u32>) -> Nid {
        let nid = self.next_nid;
        self.next_nid += 1;
        self.added_by_nid.insert(nid, self.added.len());
        self.added.push(Line {
            nid,
            node,
            immediates,
            source_line: 0,
        });
        nid
    }

    fn line(&self, nid: Nid) -> Option<&Line> {
        match self.added_by_nid.get(&nid) {
            Some(&i) => self.added.get(i),
            None => self.base.lookup(nid),
        }
    }

    /// The value of a one-bit operand that is a constant through inverters and no-op
    /// extensions, which is all an enable on the clock's level is made of.
    fn const_bit(&self, o: Operand) -> Option<bool> {
        let mut flip = o.is_negated();
        let mut nid = o.nid();
        // An inverter chain is as long as the design wrote it; bounded so a malformed text
        // cannot hold the walk.
        for _ in 0..64 {
            let line = self.line(nid)?;
            match &line.node {
                Node::Const { value, .. } => {
                    let bit = match value {
                        ConstValue::Zero => false,
                        ConstValue::One | ConstValue::Ones => true,
                        ConstValue::Bin(s) | ConstValue::Hex(s) if s == "0" => false,
                        ConstValue::Bin(s) | ConstValue::Hex(s) if s == "1" => true,
                        ConstValue::Dec(0) => false,
                        ConstValue::Dec(1) | ConstValue::Dec(-1) => true,
                        _ => return None,
                    };
                    return Some(bit != flip);
                }
                Node::Op {
                    op: Op::Not, args, ..
                } if args.len() == 1 => {
                    flip = flip == args[0].is_negated();
                    nid = args[0].nid();
                }
                Node::Op {
                    op: Op::Uext | Op::Sext,
                    args,
                    ..
                } if args.len() == 1 && line.immediates.first() == Some(&0) => {
                    flip = flip != args[0].is_negated();
                    nid = args[0].nid();
                }
                _ => return None,
            }
        }
        None
    }

    /// `start` read in one half of the period. A node none of whose operands changed is shared
    /// with the base; a mux on a constant select is its taken arm, so the half a cell holds in
    /// costs nothing and the falling half copies the cones of the falling-edge cells alone.
    /// Iterative: a cone is as deep as the design.
    fn instantiate(
        &mut self,
        start: Operand,
        half: Half,
        memo: &mut HashMap<Nid, Operand>,
    ) -> Operand {
        let mut stack = vec![start.nid()];
        while let Some(&n) = stack.last() {
            if memo.contains_key(&n) {
                stack.pop();
                continue;
            }
            let base = self.base;
            let Some(line) = base.lookup(n) else {
                memo.insert(n, Operand(n));
                stack.pop();
                continue;
            };
            let value = match &line.node {
                _ if n == self.clock && half == Half::Falling => Operand(self.one.unwrap_or(n)),
                Node::Input { sort, symbol } if half == Half::Falling => {
                    if let Some(s) = symbol {
                        self.fall_inputs.push(s.clone());
                    }
                    Operand(self.push(Node::Input {
                        sort: *sort,
                        symbol: symbol.as_ref().map(|s| format!("{s}{FALL_SUFFIX}")),
                    }))
                }
                Node::State { sort, symbol } if half == Half::Falling => {
                    match self.rising_next.get(&n) {
                        Some(v) => *v,
                        // A cell with no `next` is free at every step (a cut net, a black
                        // box's output): free again when the clock falls.
                        None => Operand(self.push(Node::State {
                            sort: *sort,
                            symbol: symbol.as_ref().map(|s| format!("{s}{FALL_SUFFIX}")),
                        })),
                    }
                }
                Node::Op { sort, op, args, .. } => {
                    if *op == Op::Ite && args.len() == 3 {
                        let Some(cond) = memo.get(&args[0].nid()).copied() else {
                            stack.push(args[0].nid());
                            continue;
                        };
                        if let Some(taken) = self.const_bit(through(cond, args[0])) {
                            let arm = if taken { args[1] } else { args[2] };
                            let Some(v) = memo.get(&arm.nid()).copied() else {
                                stack.push(arm.nid());
                                continue;
                            };
                            memo.insert(n, through(v, arm));
                            stack.pop();
                            continue;
                        }
                    }
                    if let Some(missing) = args.iter().find(|a| !memo.contains_key(&a.nid())) {
                        stack.push(missing.nid());
                        continue;
                    }
                    let new_args: Vec<Operand> = args
                        .iter()
                        .map(|a| through(memo.get(&a.nid()).copied().unwrap_or(*a), *a))
                        .collect();
                    if new_args == *args {
                        Operand(n)
                    } else {
                        let (sort, op, immediates) = (*sort, *op, line.immediates.clone());
                        Operand(self.push_with(
                            Node::Op {
                                sort,
                                op,
                                args: new_args,
                                // The name stays on the base's node: the net at the sampling point.
                                symbol: None,
                            },
                            immediates,
                        ))
                    }
                }
                _ => Operand(n),
            };
            memo.insert(n, value);
            stack.pop();
        }
        through(
            memo.get(&start.nid())
                .copied()
                .unwrap_or(Operand(start.nid())),
            start,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::concrete_oracle::reachable_register_states;
    use crate::adapter::btor2::parser::parse;
    use std::collections::{BTreeMap, BTreeSet};

    /// `always @(posedge clk) q <= d; always @(negedge clk) r <= q;` as the lift's script
    /// writes it for a both-edges design (yosys 0.71, 2026-12-22), the clock named `phase`.
    const FOLLOW: &str = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
        5 state 1 r\n6 init 1 5 4\n7 state 1 q\n8 init 1 7 4\n9 ite 1 3 7 5\n10 next 1 5 9\n\
        11 not 1 3\n12 ite 1 11 2 7\n13 next 1 7 12\n";
    /// The rising-edge cell enabled through a negated operand, the falling-edge cell reading
    /// an input and the other cell: `r <= q ^ d` on the falling edge.
    const FALL_READS_INPUT: &str = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
        5 state 1 r\n6 init 1 5 4\n7 state 1 q\n8 init 1 7 4\n14 xor 1 7 2\n9 ite 1 3 14 5\n\
        10 next 1 5 9\n12 ite 1 -3 2 7\n13 next 1 7 12\n";
    /// A two-bit counter on the falling edge that adds the rising-edge cell, the falling
    /// enable written through two inverters (an inverted copy of an inverted copy).
    const COUNTER: &str = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
        20 sort bitvec 2\n21 const 20 00\n5 state 20 c\n6 init 20 5 21\n7 state 1 q\n\
        8 init 1 7 4\n22 uext 20 7 1\n23 add 20 5 22\n24 not 1 3\n25 not 1 24\n\
        9 ite 20 25 23 5\n10 next 20 5 9\n12 ite 1 24 2 7\n13 next 1 7 12\n";
    /// A cell with no `next` (a cut net) read on the falling edge: free again when the clock
    /// falls.
    const FREE_CELL: &str = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
        30 state 1 cut\n5 state 1 r\n6 init 1 5 4\n7 state 1 q\n8 init 1 7 4\n31 and 1 7 30\n\
        9 ite 1 3 31 5\n10 next 1 5 9\n12 ite 1 -3 2 7\n13 next 1 7 12\n";

    /// The states of the per-edge model at the instants before a rising edge: the clock a
    /// state cell that starts low and alternates, the reachable states with it low.
    fn sampled_states_of_the_edge_model(per_edge: &str) -> BTreeSet<BTreeMap<String, u128>> {
        let toggling = format!(
            "{}90 init 1 3 4\n91 next 1 3 -3\n",
            per_edge.replace("3 input 1 phase", "3 state 1 phase")
        );
        let file = parse(&toggling).expect("the edge model parses");
        let reach = reachable_register_states(&file, 4096, 8).expect("enumerates");
        assert!(
            !reach.bounded || per_edge.contains("cut"),
            "the walk is complete"
        );
        reach
            .states
            .into_iter()
            .filter(|s| s.get("phase") == Some(&0))
            .map(|mut s| {
                s.remove("phase");
                s.remove("cut");
                s
            })
            .collect()
    }

    #[test]
    fn x1256_the_cycle_model_is_two_edge_steps_composed() {
        for (name, per_edge, fall_inputs) in [
            ("follow", FOLLOW, vec![]),
            ("fall-reads-input", FALL_READS_INPUT, vec!["d"]),
            ("counter", COUNTER, vec![]),
            ("free-cell", FREE_CELL, vec![]),
        ] {
            let model = compose_clock_cycle(per_edge, "phase").expect(name);
            assert_eq!(model.fall_inputs, fall_inputs, "{name}: {}", model.btor2);
            let file = parse(&model.btor2).unwrap_or_else(|e| panic!("{name}: {}", e.message));
            let reach = reachable_register_states(&file, 4096, 8).expect("enumerates");
            let composed: BTreeSet<BTreeMap<String, u128>> = reach
                .states
                .into_iter()
                .map(|mut s| {
                    s.remove("cut");
                    s.remove("cut$fall");
                    s
                })
                .collect();
            assert_eq!(
                composed,
                sampled_states_of_the_edge_model(per_edge),
                "{name}: {}",
                model.btor2
            );
            // No line of the result reads the clock as a free value, and each cell has one
            // `next`.
            assert!(model.btor2.contains("3 zero 1 phase"), "{name}");
            let states = file.states().count();
            let nexts = file
                .lines
                .iter()
                .filter(|l| matches!(l.node, Node::Next { .. }))
                .count();
            let free = model.btor2.matches("cut").count().min(2);
            assert_eq!(states - free, nexts, "{name}: {}", model.btor2);
        }
    }

    /// The two-step reading differs from the lockstep one on the reproducer of mununu#1256:
    /// `r == q` before every rising edge holds on the design and on the composed model, and
    /// fails on the model that steps both cells together.
    #[test]
    fn x1256_the_reproducer_holds_on_the_cycle_model_and_not_in_lockstep() {
        let follows = |text: &str| {
            let file = parse(text).expect("parses");
            reachable_register_states(&file, 4096, 8)
                .expect("enumerates")
                .states
                .iter()
                .all(|s| s.get("r") == s.get("q"))
        };
        let model = compose_clock_cycle(FOLLOW, "phase").expect("composes");
        assert!(follows(&model.btor2), "{}", model.btor2);
        let lockstep = "1 sort bitvec 1\n2 input 1 d\n3 input 1 phase\n4 const 1 0\n\
            5 state 1 r\n6 init 1 5 4\n7 state 1 q\n8 init 1 7 4\n10 next 1 5 7\n13 next 1 7 2\n";
        assert!(!follows(lockstep));
    }

    #[test]
    fn x1256_a_model_that_cannot_be_composed_says_why() {
        for (per_edge, why) in [
            (
                FOLLOW.replace("3 input 1 phase", "3 input 1 other"),
                "no input named `phase`",
            ),
            (
                FOLLOW.replace("3 input 1 phase", "40 sort bitvec 2\n3 input 40 phase"),
                "not one bit wide",
            ),
            (format!("{FOLLOW}50 bad 5\n"), "carries a `bad` line"),
            (
                format!("{FOLLOW}50 constraint 5\n"),
                "carries a `constraint` line",
            ),
        ] {
            let err = compose_clock_cycle(&per_edge, "phase").expect_err(why);
            assert!(err.contains(why), "{err}");
        }
    }
}

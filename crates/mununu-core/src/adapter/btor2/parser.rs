//! BTOR2 parser.
//!
//! BTOR2 is line-based ASCII; tokens are whitespace-separated. Comments start
//! with `;` and run to end of line. Empty lines and comment-only lines are
//! ignored.

use super::ast::*;
use crate::adapter::{AdapterError, AdapterErrorKind, SourceLocation};
use std::collections::{HashMap, HashSet};

pub fn parse(content: &str) -> Result<Btor2File, AdapterError> {
    let mut file = Btor2File::default();

    for (idx, raw) in content.lines().enumerate() {
        let source_line = idx + 1;
        // Strip comments and trim.
        let line = match raw.find(';') {
            Some(pos) => &raw[..pos],
            None => raw,
        }
        .trim();
        if line.is_empty() {
            continue;
        }

        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            return Err(parse_err(source_line, format!("malformed line: `{line}`")));
        }

        let nid = parse_nid(tokens[0], source_line)?;
        // mununu#743 — ids are positive (btor2tools: `expected positive id`).
        if nid < 1 {
            return Err(parse_err(
                source_line,
                format!("NID must be positive, got {nid}"),
            ));
        }
        let kw = tokens[1];

        let node = parse_node(kw, &tokens[2..], source_line)?;
        let immediates = collect_immediates(kw, &tokens[2..], source_line)?;

        if file.by_nid.contains_key(&nid) {
            return Err(parse_err(source_line, format!("duplicate NID {nid}")));
        }
        file.by_nid.insert(nid, file.lines.len());
        file.lines.push(Line {
            nid,
            node,
            immediates,
            source_line,
        });
    }

    validate(&file)?;
    name_inverted_outputs_as_nodes(&mut file);
    Ok(file)
}

/// mununu#1458 — `output -N name` becomes the operator `not <sort of N> N name` under the same
/// id: the one place a named, inverted output is given a node of its own.
///
/// SOUNDNESS: BTOR2 writes "the inverse of node N" as the operand `-N`. A reader that binds a
/// NAME to a node keeps the node and has nowhere to keep the sign, so `q_n` was read as `q`
/// (`AG EF (q_n == 0)` held where `q_n` is 1 for ever). After this every name is the plain
/// value of the node it is on, and a reader binds a named operator exactly as it binds the
/// `not` yosys writes for `assign q_n = ~q`. The model is unchanged: the node computes what
/// the line said, and a named operator is observed as an output's signal is. An output with no
/// name binds nothing and is left as written. Cases and the test that pins them:
/// `x1458_a_negated_output_is_decided_on_its_own_value`.
fn name_inverted_outputs_as_nodes(file: &mut Btor2File) {
    for i in 0..file.lines.len() {
        let Node::Output {
            signal,
            symbol: Some(_),
        } = &file.lines[i].node
        else {
            continue;
        };
        if !signal.is_negated() {
            continue;
        }
        let plain = Operand(signal.nid());
        let sort = match file.lookup(plain.nid()).map(|l| &l.node) {
            Some(
                Node::Input { sort, .. }
                | Node::State { sort, .. }
                | Node::Const { sort, .. }
                | Node::Op { sort, .. },
            ) => *sort,
            // No value of a bit-vector sort to invert: `validate` has refused the rest.
            _ => continue,
        };
        if let Node::Output { symbol, .. } = &mut file.lines[i].node {
            let symbol = symbol.take();
            file.lines[i].node = Node::Op {
                op: Op::Not,
                sort,
                args: vec![plain],
                symbol,
            };
        }
    }
}

fn parse_node(kw: &str, args: &[&str], source_line: usize) -> Result<Node, AdapterError> {
    match kw {
        "sort" => parse_sort(args, source_line),
        "input" => Ok(Node::Input {
            sort: parse_nid(arg(args, 0, source_line, "input sort")?, source_line)?,
            symbol: args.get(1).map(|s| s.to_string()),
        }),
        "state" => Ok(Node::State {
            sort: parse_nid(arg(args, 0, source_line, "state sort")?, source_line)?,
            symbol: args.get(1).map(|s| s.to_string()),
        }),
        "init" => {
            let sort = parse_nid(arg(args, 0, source_line, "init sort")?, source_line)?;
            let state = parse_nid(arg(args, 1, source_line, "init state ref")?, source_line)?;
            let value = parse_operand(arg(args, 2, source_line, "init value ref")?, source_line)?;
            Ok(Node::Init { sort, state, value })
        }
        "next" => {
            let sort = parse_nid(arg(args, 0, source_line, "next sort")?, source_line)?;
            let state = parse_nid(arg(args, 1, source_line, "next state ref")?, source_line)?;
            let value = parse_operand(arg(args, 2, source_line, "next value ref")?, source_line)?;
            Ok(Node::Next { sort, state, value })
        }
        "bad" => Ok(Node::Bad {
            signal: parse_operand(arg(args, 0, source_line, "bad signal")?, source_line)?,
        }),
        "constraint" => Ok(Node::Constraint {
            signal: parse_operand(arg(args, 0, source_line, "constraint signal")?, source_line)?,
        }),
        "fair" => Ok(Node::Fair {
            signal: parse_operand(arg(args, 0, source_line, "fair signal")?, source_line)?,
        }),
        "output" => Ok(Node::Output {
            signal: parse_operand(arg(args, 0, source_line, "output signal")?, source_line)?,
            symbol: args.get(1).map(|s| s.to_string()),
        }),
        "justice" => {
            let n = parse_uint(arg(args, 0, source_line, "justice count")?, source_line)?;
            let mut signals = Vec::with_capacity(n as usize);
            for i in 0..n as usize {
                signals.push(parse_operand(
                    arg(args, 1 + i, source_line, "justice signal")?,
                    source_line,
                )?);
            }
            Ok(Node::Justice { signals })
        }
        // Constants
        "zero" | "one" | "ones" | "const" | "constd" | "consth" => {
            parse_const(kw, args, source_line)
        }
        // Operators
        other => parse_op(other, args, source_line),
    }
}

fn parse_sort(args: &[&str], source_line: usize) -> Result<Node, AdapterError> {
    let kind = arg(args, 0, source_line, "sort kind")?;
    match kind {
        "bitvec" => {
            let width = parse_uint(arg(args, 1, source_line, "bitvec width")?, source_line)?;
            Ok(Node::Sort {
                sort: Sort::BitVec { width },
            })
        }
        "array" => {
            let index = parse_nid(arg(args, 1, source_line, "array index sort")?, source_line)?;
            let element = parse_nid(
                arg(args, 2, source_line, "array element sort")?,
                source_line,
            )?;
            Ok(Node::Sort {
                sort: Sort::Array { index, element },
            })
        }
        other => Err(parse_err(
            source_line,
            format!("unknown sort kind '{other}' (expected `bitvec` or `array`)"),
        )),
    }
}

/// mununu#650 — an arbitrary-length non-negative decimal string in hex (no prefix), by
/// schoolbook long division; `None` for anything that is not all ASCII digits.
fn decimal_to_hex(dec: &str) -> Option<String> {
    if dec.is_empty() || !dec.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut digits: Vec<u32> = dec.bytes().map(|b| u32::from(b - b'0')).collect();
    let mut hex = Vec::new();
    while digits.iter().any(|d| *d != 0) {
        let mut rem = 0u32;
        for d in digits.iter_mut() {
            let cur = rem * 10 + *d;
            *d = cur / 16;
            rem = cur % 16;
        }
        hex.push(std::char::from_digit(rem, 16)?);
    }
    if hex.is_empty() {
        hex.push('0');
    }
    Some(hex.into_iter().rev().collect())
}

fn parse_const(kw: &str, args: &[&str], source_line: usize) -> Result<Node, AdapterError> {
    let sort = parse_nid(arg(args, 0, source_line, "const sort")?, source_line)?;
    let value = match kw {
        "zero" => ConstValue::Zero,
        "one" => ConstValue::One,
        "ones" => ConstValue::Ones,
        "const" => ConstValue::Bin(arg(args, 1, source_line, "const bits")?.to_string()),
        "constd" => {
            let raw = arg(args, 1, source_line, "constd value")?;
            match raw.parse::<i128>() {
                Ok(v) => ConstValue::Dec(v),
                // mununu#650 — a non-negative decimal past `i128::MAX` (a 128-bit-or-wider
                // constant with its top bit set, e.g. yosys on OpenTitan `keymgr_ctrl`) is the
                // same bit pattern spelled in hex, which every consumer already reads at the
                // sort's width.
                Err(_) => ConstValue::Hex(decimal_to_hex(raw).ok_or_else(|| {
                    parse_err(source_line, format!("bad decimal literal '{raw}'"))
                })?),
            }
        }
        "consth" => ConstValue::Hex(arg(args, 1, source_line, "consth value")?.to_string()),
        _ => unreachable!("parse_const dispatched by keyword"),
    };
    // mununu#1545 — the name follows the value, where the spelling has one; a comment is not one.
    let name = match kw {
        "zero" | "one" | "ones" => args.get(1),
        _ => args.get(2),
    };
    let symbol = name.filter(|n| !n.starts_with(';')).map(|n| n.to_string());
    Ok(Node::Const {
        sort,
        value,
        symbol,
    })
}

/// The line keywords [`parse_node`] handles itself, before the operator table ([`Op::KEYWORDS`]).
/// Together they are the candidates an "unknown BTOR2 keyword" refusal ranks (mununu#1121).
const LINE_KEYWORDS: &[&str] = &[
    "sort",
    "input",
    "state",
    "init",
    "next",
    "bad",
    "constraint",
    "fair",
    "output",
    "justice",
    "zero",
    "one",
    "ones",
    "const",
    "constd",
    "consth",
];

fn parse_op(kw: &str, args: &[&str], source_line: usize) -> Result<Node, AdapterError> {
    let op = Op::from_keyword(kw).ok_or_else(|| {
        let nearest =
            crate::adapter::nearest_names(kw, LINE_KEYWORDS.iter().chain(Op::KEYWORDS).copied(), 3);
        parse_err(
            source_line,
            format!(
                "unknown BTOR2 keyword '{kw}' (nearest: {})",
                nearest.join(", ")
            ),
        )
    })?;

    let sort = parse_nid(arg(args, 0, source_line, "op sort")?, source_line)?;
    let arity = op.arity();

    let mut operands = Vec::with_capacity(arity);
    for i in 0..arity {
        operands.push(parse_operand(
            arg(args, 1 + i, source_line, "op operand")?,
            source_line,
        )?);
    }

    // Capture the trailing symbol (e.g. `uext SORT NID 0 fill`). The number
    // of immediates depends on the op; for slice it's 2 (upper, lower), for
    // uext/sext it's 1 (amount), and for the rest it's 0. Anything past
    // (1 + arity + immediates) that doesn't start with a comment marker is
    // the symbol.
    let immediates_count = match kw {
        "slice" => 2,
        "uext" | "sext" => 1,
        _ => 0,
    };
    let symbol_idx = 1 + arity + immediates_count;
    let symbol = args
        .get(symbol_idx)
        .filter(|s| !s.starts_with(';'))
        .map(|s| s.to_string());

    Ok(Node::Op {
        sort,
        op,
        args: operands,
        symbol,
    })
}

fn collect_immediates(
    kw: &str,
    args: &[&str],
    source_line: usize,
) -> Result<Vec<u32>, AdapterError> {
    // Slice: <sort> <signal> <upper> <lower>
    if kw == "slice" {
        let upper = parse_uint(arg(args, 2, source_line, "slice upper")?, source_line)?;
        let lower = parse_uint(arg(args, 3, source_line, "slice lower")?, source_line)?;
        return Ok(vec![upper, lower]);
    }
    // uext / sext: <sort> <signal> <amount>
    if kw == "uext" || kw == "sext" {
        let amount = parse_uint(arg(args, 2, source_line, "ext amount")?, source_line)?;
        return Ok(vec![amount]);
    }
    Ok(Vec::new())
}

fn validate(file: &Btor2File) -> Result<(), AdapterError> {
    // Cross-reference check: every operand and sort reference must exist. Ids need NOT
    // increase along the file: mununu's own rewrites (`enum_reencode`, `counter_may_abstract`)
    // append a sort after the nodes that use it and the exact engine re-parses the emitted
    // text; btor2tools consumers get `emit_btor2_for_subprocess`. What every engine needs is
    // that the COMBINATIONAL references form a DAG — `check_combinational_acyclic` below
    // (mununu#743).
    let known: std::collections::HashSet<Nid> = file.by_nid.keys().copied().collect();

    for line in &file.lines {
        // mununu#743 — a property operand (`bad` / `constraint` / `fair` / `justice`) must be
        // a 1-bit bit-vector (btor2tools: `expected bitvec of size 1 for bad but got 4`);
        // every engine used to improvise on a wider one (the exact engine took bit 0, the z3
        // engines panicked on the sort mismatch, the portfolio read the panics as abstentions).
        let property_operand = |what: &str, op: &Operand| -> Result<(), AdapterError> {
            check_ref(op.nid(), &known, line.source_line)?;
            match node_bv_width(file, op.nid()) {
                Some(1) => Ok(()),
                Some(w) => Err(parse_err(
                    line.source_line,
                    format!(
                        "`{what}` operand (node {}) is {w} bit(s); BTOR2 requires a 1-bit \
                         property operand",
                        op.nid()
                    ),
                )),
                None => Err(parse_err(
                    line.source_line,
                    format!(
                        "`{what}` operand (node {}) is not a bit-vector; BTOR2 requires a 1-bit \
                         property operand",
                        op.nid()
                    ),
                )),
            }
        };
        match &line.node {
            Node::Input { sort, .. } | Node::State { sort, .. } | Node::Const { sort, .. } => {
                check_ref(*sort, &known, line.source_line)?;
            }
            Node::Op { sort, args, .. } => {
                check_ref(*sort, &known, line.source_line)?;
                for op in args {
                    check_ref(op.nid(), &known, line.source_line)?;
                }
            }
            Node::Init { sort, state, value } | Node::Next { sort, state, value } => {
                check_ref(*sort, &known, line.source_line)?;
                check_ref(*state, &known, line.source_line)?;
                check_ref(value.nid(), &known, line.source_line)?;
            }
            Node::Bad { signal } => property_operand("bad", signal)?,
            Node::Constraint { signal } => property_operand("constraint", signal)?,
            Node::Fair { signal } => property_operand("fair", signal)?,
            Node::Output { signal, .. } => {
                check_ref(signal.nid(), &known, line.source_line)?;
            }
            Node::Justice { signals } => {
                for s in signals {
                    property_operand("justice", s)?;
                }
            }
            Node::Sort { sort } => {
                if let Sort::Array { index, element } = sort {
                    check_ref(*index, &known, line.source_line)?;
                    check_ref(*element, &known, line.source_line)?;
                }
            }
        }
    }
    check_combinational_acyclic(file)
}

fn check_ref(
    nid: Nid,
    known: &std::collections::HashSet<Nid>,
    source_line: usize,
) -> Result<(), AdapterError> {
    if !known.contains(&nid) {
        return Err(parse_err(
            source_line,
            format!("reference to undefined NID {nid}"),
        ));
    }
    Ok(())
}

/// The operands of an operator node; empty for every other node kind (a state, an input, a
/// constant — the leaves of the combinational graph).
fn op_args(file: &Btor2File, nid: Nid) -> &[Operand] {
    match file.lookup(nid).map(|l| &l.node) {
        Some(Node::Op { args, .. }) => args.as_slice(),
        _ => &[],
    }
}

/// mununu#743 — an operator whose operand chain leads back to itself. BTOR2 forbids a
/// forward reference, so a conforming file cannot express one, but this parser does not
/// police line order (see [`validate`]) and the z3 encoder evaluates operands by recursion
/// with a NID cache and no cycle check: a cycle overflowed the stack — an abort, not a
/// refusal. `init` / `next` edges are not combinational (a state's next value may read the
/// state), so only operator operands are walked.
fn check_combinational_acyclic(file: &Btor2File) -> Result<(), AdapterError> {
    // `false` = on the DFS stack, `true` = finished.
    let mut state: HashMap<Nid, bool> = HashMap::with_capacity(file.lines.len());
    for root in &file.lines {
        if !matches!(root.node, Node::Op { .. }) || state.contains_key(&root.nid) {
            continue;
        }
        let mut stack: Vec<(Nid, usize)> = vec![(root.nid, 0)];
        state.insert(root.nid, false);
        while let Some(&(nid, idx)) = stack.last() {
            let args = op_args(file, nid);
            if idx == args.len() {
                state.insert(nid, true);
                stack.pop();
                continue;
            }
            stack.last_mut().expect("non-empty").1 += 1;
            let child = args[idx].nid();
            match state.get(&child) {
                Some(false) => {
                    let path: Vec<String> = stack.iter().map(|(n, _)| n.to_string()).collect();
                    let source_line = file.lookup(nid).map(|l| l.source_line).unwrap_or(0);
                    return Err(parse_err(
                        source_line,
                        format!(
                            "combinational cycle through NID {child} ({} -> {child})",
                            path.join(" -> ")
                        ),
                    ));
                }
                Some(true) => {}
                None => {
                    if op_args(file, child).is_empty() {
                        state.insert(child, true);
                    } else {
                        state.insert(child, false);
                        stack.push((child, 0));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The bit-vector width of a value node (`input` / `state` / `const` / an operator); `None`
/// for a sort line, an `init` / `next` / property line, or an array-sorted node.
pub fn node_bv_width(file: &Btor2File, nid: Nid) -> Option<u32> {
    match &file.lookup(nid)?.node {
        Node::Input { sort, .. }
        | Node::State { sort, .. }
        | Node::Const { sort, .. }
        | Node::Op { sort, .. } => bv_width(file, *sort),
        _ => None,
    }
}

fn parse_nid(s: &str, source_line: usize) -> Result<Nid, AdapterError> {
    s.parse::<Nid>()
        .map_err(|_| parse_err(source_line, format!("expected non-negative NID, got '{s}'")))
}

fn parse_operand(s: &str, source_line: usize) -> Result<Operand, AdapterError> {
    let n = s
        .parse::<Nid>()
        .map_err(|_| parse_err(source_line, format!("expected operand NID, got '{s}'")))?;
    Ok(Operand(n))
}

fn parse_uint(s: &str, source_line: usize) -> Result<u32, AdapterError> {
    s.parse::<u32>().map_err(|_| {
        parse_err(
            source_line,
            format!("expected non-negative integer, got '{s}'"),
        )
    })
}

fn arg<'a>(
    args: &'a [&'a str],
    idx: usize,
    source_line: usize,
    what: &str,
) -> Result<&'a str, AdapterError> {
    args.get(idx)
        .copied()
        .ok_or_else(|| parse_err(source_line, format!("missing {what} (index {idx})")))
}

fn parse_err(source_line: usize, msg: String) -> AdapterError {
    AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: msg,
        location: Some(SourceLocation {
            line: source_line,
            column: 0,
        }),
    }
}

/// Compute symbol-table style symbols for inputs and states (best-effort).
/// Used by the bit-blaster to populate human-readable signal names.
///
/// Yosys's `write_btor` typically attaches synthetic names like
/// `$auto$async2sync.cc:234:execute$30` to state lines, while the
/// user's actual register names (`fill`, `state`, …) appear as no-op
/// `uext _ NID 0 NAME` alias ops. To surface user-visible names on
/// `valuations { … }` blocks, we also walk the alias chain: for each Op
/// with a symbol, we trace its operand graph backward looking for the
/// first reachable State and attach the symbol to it (only when the
/// state has no user-visible symbol of its own — synthetic compiler
/// names are recognised by their `$auto$` / `$0` prefixes and treated
/// as overridable).
pub fn collect_symbols(file: &Btor2File) -> HashMap<Nid, String> {
    let mut out = HashMap::new();

    // Pass 1: collect direct Input/State symbols.
    for line in &file.lines {
        match &line.node {
            Node::Input {
                symbol: Some(s), ..
            }
            | Node::State {
                symbol: Some(s), ..
            } => {
                out.insert(line.nid, s.clone());
            }
            _ => {}
        }
    }

    // Pass 2: trace `Op { symbol: Some(NAME) }` aliases (Yosys's `uext _ _ 0 NAME`
    // pattern) back to their underlying state lines and attach the user-
    // visible name. Only overrides synthetic compiler-generated names.
    //
    // **Width filter** — only attach a symbol when the Op's result width
    // matches the target state's width. Without this, narrow combinational
    // aliases (`uext 1 ... arc_BOOT_X_BOOT_Y`, a single-bit `assign` output)
    // false-positive onto wide state cells they happen to reference (the
    // multi-bit state register that drives the combinational chain).
    // The width-matched alias is the canonical "this NID *is* state S"
    // shape Yosys emits for SystemVerilog regs that lose their direct
    // symbol annotation through `flatten` + `async2sync` + `dffunmap`.
    //
    // mununu#711 — and only along a VALUE-PRESERVING path ([`follow_state_alias`]: a `uext` /
    // `sext` by 0, the async-reset `ite` of a PINNED reset, whose condition is a constant; a
    // reset still free is a function of that input, mununu#1346). Width alone is not identity: a
    // bit-swapped struct port (`esc_rx_o = {resp_p, resp_n}` over the flop `{resp_nq, resp_pq}`)
    // or an inverted output (`out_n = ~q`) reached its register here, and every evaluator then
    // read the raw register for the name — a false HOLDS on `AG(out_n == 0)`. Such a node keeps
    // its own name, which every evaluator binds to the node's exact value.
    let is_synthetic = |s: &str| s.starts_with('$');
    for line in &file.lines {
        if let Node::Op {
            sort: op_sort,
            symbol: Some(name),
            ..
        } = &line.node
            && let Some(state_nid) = follow_state_alias(
                file,
                Operand(line.nid),
                MuxReading::Constant,
                &mut HashSet::new(),
            )
        {
            let op_width = bv_width(file, *op_sort);
            let state_width = file.lookup(state_nid).and_then(|l| match &l.node {
                Node::State { sort, .. } => bv_width(file, *sort),
                _ => None,
            });
            if op_width != state_width || op_width.is_none() {
                continue;
            }
            let entry = out.entry(state_nid);
            match entry {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(name.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if is_synthetic(o.get()) {
                        o.insert(name.clone());
                    }
                }
            }
        }
    }

    // Pass 3: trace `output <signal> <NAME>` lines back to their underlying
    // state cells. Yosys's `write_btor` retains output-port names through
    // synthesis (the original `output logic boot_fsm_ps` becomes
    // `<nid> output <ite-nid> boot_fsm_ps`) but does NOT emit a symbol on
    // the state-cell line itself when the cell goes through `flatten` +
    // `async2sync` + `dffunmap`. This pass closes the gap: an output that
    // 1:1 reflects a state register propagates its user-visible name back
    // to the state line, so `.mununu.json` sidecar entries keyed on the
    // SystemVerilog port name match the underlying BTOR2 nid.
    //
    // Same width-filter as Pass 2 — a narrow output combinational chain
    // pointing at a wide state cell is not the same signal. Same override
    // logic — a state cell that already carries a user-visible symbol on
    // its `state` line (direct, or via a width-matched Pass 2 alias) is
    // not overwritten.
    for line in &file.lines {
        if let Node::Output {
            signal,
            symbol: Some(name),
        } = &line.node
            && let Some(state_nid) =
                follow_state_alias(file, *signal, MuxReading::Constant, &mut HashSet::new())
        {
            let signal_width = bv_width_of_operand(file, *signal);
            let state_width = file.lookup(state_nid).and_then(|l| match &l.node {
                Node::State { sort, .. } => bv_width(file, *sort),
                _ => None,
            });
            if signal_width != state_width || signal_width.is_none() {
                continue;
            }
            let entry = out.entry(state_nid);
            match entry {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(name.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if is_synthetic(o.get()) {
                        o.insert(name.clone());
                    }
                }
            }
        }
    }
    out
}

/// Resolve a BTOR2 leaf cell (state/input) NID to its canonical user-visible
/// symbol via [`collect_symbols`] alias resolution — a `uext _ NID 0 NAME`
/// alias name wins over a missing `state`-line symbol (the flattened-yosys
/// shape), falling back to `{tag}_{nid}` for a truly anonymous cell.
///
/// **AR-S1 / AR-GO-1 / #242 drift guard.** This is the ONE cell-naming
/// function. Every site that names a state/input cell — the exact
/// bit-blaster's leaf enumeration ([`crate::adapter::sts_ir::BtorSts::leaf_cells`]),
/// its `next_funcs` keying, its init-constraint keying — MUST resolve through
/// here, else two sites drift and `next_funcs.get(&cell.symbol)` misses,
/// silently freezing a register at its init value (the #242 soundness bug: a
/// false `EF`-VIOLATED / vacuous `AG AF`-HOLDS). Routing every site through
/// one function makes that drift impossible by construction rather than by
/// matching comments.
pub(crate) fn resolve_leaf_symbol(
    symbols: &HashMap<Nid, String>,
    nid: Nid,
    raw_symbol: &Option<String>,
    tag: &str,
) -> String {
    symbols
        .get(&nid)
        .cloned()
        .or_else(|| raw_symbol.clone())
        .unwrap_or_else(|| format!("{tag}_{nid}"))
}

/// mununu#1459 — the name a counterexample path lists a state cell or an input under: its
/// symbol (alias-aware, [`collect_symbols`]), else the generated `state_<nid>` / `input_<nid>`
/// of [`resolve_leaf_symbol`], the name the exact engine's paths already use. Every producer
/// of a path names its cells here, so a cell with no name of its own is listed by all of them
/// (its value at cycle 0 is what a signal that reads it needs) and under one name.
pub(crate) fn path_cell_name(
    symbols: &HashMap<Nid, String>,
    nid: Nid,
    raw_symbol: &Option<String>,
    is_state: bool,
) -> String {
    resolve_leaf_symbol(
        symbols,
        nid,
        raw_symbol,
        if is_state { "state" } else { "input" },
    )
}

/// Whether `name` has the form of the name [`path_cell_name`] generates for a cell with no
/// symbol (`state_<nid>`, `input_<nid>`): the model's own name, which the design does not have.
pub(crate) fn is_generated_cell_name(name: &str) -> bool {
    ["state_", "input_"].iter().any(|tag| {
        name.strip_prefix(tag)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Resolve an Operand's bit-vector width by looking up its defining
/// line and reading the sort. Returns `None` for unresolvable operands
/// (off-graph references, array sorts).
fn bv_width_of_operand(file: &Btor2File, op: crate::adapter::btor2::ast::Operand) -> Option<u32> {
    let line = file.lookup(op.nid())?;
    let sort_nid = match &line.node {
        Node::Sort { .. } => return None,
        Node::Input { sort, .. }
        | Node::State { sort, .. }
        | Node::Const { sort, .. }
        | Node::Op { sort, .. }
        | Node::Init { sort, .. }
        | Node::Next { sort, .. } => *sort,
        _ => return None,
    };
    bv_width(file, sort_nid)
}

/// M.1 Path B (§Phase 11) — find the nearest `State` NID reachable
/// backward from any node carrying `symbol`. Used by the sidecar
/// resolvers in [`super::bit_blast`] to map user-facing register
/// names (`sreg_q`) onto BTOR2 state cells even when Yosys's
/// `flatten` + `async2sync` + `dffunmap` chain has stripped the
/// symbol from the `state` line itself.
///
/// Resolution order, in declining preference:
/// 1. A `State { symbol: Some(s) }` line where `s == symbol` —
///    distance 0 (a direct hit).
/// 2. Any `Op { symbol: Some(s), args }` line where `s == symbol` —
///    BFS backward from `args` to the nearest `State`; distance
///    counts Op hops. Yosys's `uext _ <state-nid> 0 NAME` pattern
///    (the "alias" shape) lands here at distance 2.
/// 3. Any `Output { symbol: Some(s), signal }` line where
///    `s == symbol` — BFS backward from `signal` to the nearest
///    `State`.
///
/// **No width filter.** Pass 2 / Pass 3 in [`collect_symbols`] apply
/// a width filter to avoid spurious matches between narrow
/// combinational chains and wide state cells; this resolver
/// intentionally does *not*, because the user has explicitly named
/// the driver they care about via the sidecar's `drives` field.
/// Combinational chains (`idle = bit_cnt_q == 0` — a 1-bit output
/// driven by a 4-bit state) are exactly what `drives` is for.
///
/// **Ambiguity handling.** When multiple distinct `State` NIDs are
/// reachable at the same minimum distance from candidates carrying
/// the same symbol, returns `None` so the user can disambiguate by
/// declaring a more specific `drives` value. Multiple candidates
/// reaching the *same* state are deduplicated — only distinct state
/// NIDs trigger the ambiguity guard.
/// H.E (combinational classification, 2026-06-28) — does the combinational cone
/// rooted at `start` reach a primary `Input`? Traverses the transitive fan-in
/// (following `Op` args + side-effect operands), stopping at `State` cells and
/// `Const` leaves — a register's *current* value is state, not a primary input,
/// so states are cone leaves and are NOT recursed through.
///
/// Splits combinational signals for the predicate-cube path: **input-dependent**
/// ones (`trigger_active = (trigger_i == 0)` → reaches `trigger_i`) must route
/// through the FREE-INPUT machinery (source-pin / target-free, so the may/must
/// edges respect the signal's value), while **state-only** ones
/// (`event_detected_o = f(state_q)`) are sound as derived per-cube labels.
/// Treating an input-dependent combinational as a state-determined label is
/// unsound (it produced the spurious VIOLATED on sysrst sva_6 / sva_9).
pub fn cone_reaches_input(file: &Btor2File, start: Nid) -> bool {
    let mut seen: std::collections::HashSet<Nid> = std::collections::HashSet::new();
    let mut work: Vec<Nid> = vec![start];
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::Input { .. } => return true,
            // State cells + constants are cone leaves.
            Node::State { .. } | Node::Const { .. } | Node::Sort { .. } => {}
            Node::Op { args, .. } => {
                for a in args {
                    work.push(a.nid());
                }
            }
            Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => work.push(signal.nid()),
            Node::Justice { signals } => {
                for s in signals {
                    work.push(s.nid());
                }
            }
        }
    }
    false
}

/// mununu#469 soundness guard — does the combinational cone rooted at `start`
/// reach an **anonymous** (symbol-less) primary `input`?
///
/// A properly-lifted, flattened design names every real primary input after its
/// top-module port (`clk`, `rst_n`, …). An **anonymous** `input` — a
/// `<nid> input <sort>` line with no trailing symbol — is therefore never a real
/// port: it is a net the RTL front-end left *undriven* and modelled as a free
/// (havoc-each-cycle) variable. The yosys-slang lift of a plain-vector **partial
/// register assignment** (`q[hi:lo] <= d`) produces exactly this: the register's
/// *unwritten* bits become anonymous free `input`s that are `concat`-ed back into
/// a signal aliased to the register name `q`. A predicate over `q` then reads
/// those free inputs and mis-decides (a spurious `Holds` on a reachably non-zero
/// register), so callers REFUSE it.
///
/// Deliberately narrower than [`cone_reaches_input`] (which fires on named ports
/// too) AND narrower than the anonymous-*state* case: an anonymous split
/// sub-*register* (the packed-2-D `q[idx] <= d` shape) is now KEPT and modelled by
/// the NID-indexed cone-of-influence
/// ([`crate::adapter::btor2::dep_graph::cone_leaf_nids`]), so that case DECIDES
/// rather than being refused — only the genuinely havoc free-input case (which is
/// an over-approximation the engines cannot soundly decide for all properties)
/// trips this guard. A **named** input or any register cell stops the walk (the
/// walk never descends into a register's `next`), so a legitimate combinational
/// of a named port / register is not flagged.
pub fn cone_reaches_anonymous_input(file: &Btor2File, start: Nid) -> bool {
    let mut seen: std::collections::HashSet<Nid> = std::collections::HashSet::new();
    let mut work: Vec<Nid> = vec![start];
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            // A symbol-less input is the undriven-net (havoc) artifact.
            Node::Input { symbol: None, .. } => return true,
            // A named input, or ANY register cell, is a sound cone leaf — stop.
            Node::Input { .. } | Node::State { .. } | Node::Const { .. } | Node::Sort { .. } => {}
            Node::Op { args, .. } => {
                for a in args {
                    work.push(a.nid());
                }
            }
            Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => work.push(signal.nid()),
            Node::Justice { signals } => {
                for s in signals {
                    work.push(s.nid());
                }
            }
        }
    }
    false
}

/// mununu#469 soundness guard — does the signal a property atom binds to
/// `NAME` reach an anonymous (undriven-register-bit) free input?
///
/// Resolves `NAME` to its candidate binding node(s) — a `state` cell of that
/// name, an `Op` carrying `NAME` as its own symbol (the `uext … 0 NAME`
/// register-name alias Yosys emits), or a named `output` — and reports whether
/// any of them [`cone_reaches_anonymous_input`]. A **faithful state cell** of
/// `NAME` (read_verilog / sv2v lift), and an **anonymous split sub-register** the
/// NID-indexed COI now keeps, both return false — only the plain-vector
/// partial-write shape whose unwritten bits are modelled as free inputs is
/// flagged.
pub fn signal_reaches_anonymous_input(file: &Btor2File, name: &str) -> bool {
    let symbols = collect_symbols(file);
    // mununu#651 — a name `collect_symbols` gives a STATE CELL binds to that cell in the exact
    // engine (its name table is `collect_symbols`), so judge that node alone. The loose pass
    // named an unsymbolled cell after its NEXT-VALUE function (`state_d`) until mununu#711,
    // whose own `Op` symbol is the same string; OR-ing that signal in refused a faithful
    // register because its next-state logic reads an input.
    let cells: Vec<Nid> = file
        .lines
        .iter()
        .filter(|l| matches!(l.node, Node::State { .. }))
        .filter(|l| symbols.get(&l.nid).map(String::as_str) == Some(name))
        .map(|l| l.nid)
        .collect();
    if !cells.is_empty() {
        return cells
            .iter()
            .any(|&nid| cone_reaches_anonymous_input(file, nid));
    }
    file.lines.iter().any(|l| {
        let node = match &l.node {
            Node::State { .. } if symbols.get(&l.nid).map(String::as_str) == Some(name) => l.nid,
            Node::Op {
                symbol: Some(s), ..
            } if s == name => l.nid,
            Node::Output {
                symbol: Some(s),
                signal,
            } if s == name => signal.nid(),
            _ => return false,
        };
        cone_reaches_anonymous_input(file, node)
    })
}

/// Collect the *symbols* of every primary input reachable in the combinational
/// cone of `start`. The dual of [`cone_reaches_input`] (which only reports
/// existence): the returned names are the raw free inputs a
/// combinational-of-input signal `g(s,i)` depends on.
///
/// The verify-auto seeder uses this to seed those raw inputs as free H.B cube
/// dimensions (refining the may-relation so a consequent box over a
/// conditional transition becomes definite), while the combinational itself
/// stays a derived per-cube label (now definite at cubes that pin the input).
/// Deterministic (sorted, deduped). An input with no symbol is skipped (it is
/// not seedable by name).
pub fn cone_inputs(file: &Btor2File, start: Nid) -> Vec<String> {
    let symbols = collect_symbols(file);
    // mununu#1062 — a `state` with no `next` line is free at every step (the format's free
    // variable; what `--cutpoint` leaves behind): an input in everything but its keyword. The
    // walk used to stop at it as at a register, so an atom reading a cut net was neither
    // sampled with the inputs nor refused, and the exact engine read one value of the net in
    // the atom and another in the transition.
    let has_next: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    let mut seen: std::collections::HashSet<Nid> = std::collections::HashSet::new();
    let mut inputs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut work: Vec<Nid> = vec![start];
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::Input { .. } => {
                if let Some(s) = symbols.get(&nid) {
                    inputs.insert(s.clone());
                }
            }
            Node::State { .. } => {
                if !has_next.contains(&nid)
                    && let Some(s) = symbols.get(&nid)
                {
                    inputs.insert(s.clone());
                }
            }
            Node::Const { .. } | Node::Sort { .. } => {}
            Node::Op { args, .. } => {
                for a in args {
                    work.push(a.nid());
                }
            }
            Node::Init { value, .. } | Node::Next { value, .. } => work.push(value.nid()),
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => work.push(signal.nid()),
            Node::Justice { signals } => {
                for s in signals {
                    work.push(s.nid());
                }
            }
        }
    }
    inputs.into_iter().collect()
}

pub fn resolve_state_by_symbol(file: &Btor2File, symbol: &str) -> Option<Nid> {
    let mut best: Option<(Nid, usize)> = None;
    let mut tied: bool = false;

    let consider =
        |state_nid: Nid, distance: usize, best: &mut Option<(Nid, usize)>, tied: &mut bool| {
            match *best {
                None => {
                    *best = Some((state_nid, distance));
                    *tied = false;
                }
                Some((cur_nid, cur_dist)) => {
                    if distance < cur_dist {
                        *best = Some((state_nid, distance));
                        *tied = false;
                    } else if distance == cur_dist && cur_nid != state_nid {
                        *tied = true;
                    }
                }
            }
        };

    for line in &file.lines {
        match &line.node {
            Node::State {
                symbol: Some(s), ..
            } if s == symbol => {
                consider(line.nid, 0, &mut best, &mut tied);
            }
            Node::Op {
                symbol: Some(s),
                args,
                ..
            } if s == symbol => {
                if let Some((state_nid, distance)) = bfs_nearest_state(file, args) {
                    consider(state_nid, distance, &mut best, &mut tied);
                }
            }
            Node::Output {
                symbol: Some(s),
                signal,
            } if s == symbol => {
                if let Some((state_nid, distance)) =
                    bfs_nearest_state(file, std::slice::from_ref(signal))
                {
                    consider(state_nid, distance, &mut best, &mut tied);
                }
            }
            _ => {}
        }
    }

    if tied {
        return None;
    }
    best.map(|(nid, _)| nid)
}

/// H.A — resolve a signal name to the state cell it is a **value-identical
/// alias** of, or `None` when it is not such an alias.
///
/// Stricter than [`resolve_state_by_symbol`], which finds *any* state in the
/// signal's cone. A combinational function of state (an `eq`/`or` output flag
/// such as `main_sm_err_o`) is in a state's cone but is NOT value-equal to it,
/// so binding it to the state's value yields a spurious verdict. This resolver
/// follows only value-preserving edges and returns `None` for anything else,
/// so the verify-auto seeder binds a name only when reading the state cell's
/// value is correct.
///
/// Followed edges:
/// - the state itself; an `output` of a passthrough; `uext`/`sext` by 0 (a
///   Yosys rename);
/// - when `allow_reset_mux` is set, an `ite` whose condition is a CONSTANT, into the branch
///   the constant selects. That is the async-reset register mux `async2sync` emits
///   (`q = rst_n ? state : resetval`) once its reset is pinned inactive.
///
/// SOUNDNESS: the per-reset fact is in the model, not in the flag. A declared reset is a
/// constant there (the pin), so its mux is followed; a reset the run did not declare is
/// still a free input, its mux is a function of that input, and the name is NOT the state:
/// with `rst_n` declared and `clr_n` free, `b = clr_n ? b_q : 0` is 0 whenever `clr_n` is
/// low, whatever `b_q` holds (mununu#1346 — read as `b_q` it gave a false HOLDS and a false
/// VIOLATED on `sv verify-auto`). The same holds for a mux on any other free input
/// (`o = bypass_i ? '0 : q`) and for one on internal logic (mununu#792). Cases and the test
/// that pins them: `x1346_a_value_alias_follows_a_mux_only_on_a_constant_condition`.
pub fn resolve_state_alias(file: &Btor2File, symbol: &str, allow_reset_mux: bool) -> Option<Nid> {
    let mux = if allow_reset_mux {
        MuxReading::Constant
    } else {
        MuxReading::None
    };
    follow_state_alias(
        file,
        Operand(named_node(file, symbol)?),
        mux,
        &mut HashSet::new(),
    )
}

/// The register a name STANDS FOR, for a caller that picks a register by name (a mutation
/// or fault target, the list of them) and does not read the name's value: every edge of
/// [`resolve_state_alias`], and also the async-reset mux on a reset that is still a free
/// input (`q = rst_n ? state : resetval`, the arm that is the state when the other is a
/// constant), which is how a design names its register before any reset is pinned.
///
/// Not a value alias: while that input is at its other level the name and the state differ.
/// A mux of the same shape on a free input that is no reset (`o = bypass_i ? '0 : q`) is
/// read the same way, so `o` picks `q`.
pub fn resolve_register_behind(file: &Btor2File, symbol: &str) -> Option<Nid> {
    follow_state_alias(
        file,
        Operand(named_node(file, symbol)?),
        MuxReading::ConstantOrFreeInput,
        &mut HashSet::new(),
    )
}

/// mununu#1346 — for a refusal: `symbol` is a register seen through the reset-shaped mux of a
/// free input (`q = rst_n ? state : resetval`), so it has no value alias, and holding that
/// input makes it one. The inputs such muxes are on, by name. Empty when the name is a value
/// alias already or names no register.
pub fn free_inputs_muxing_a_register(file: &Btor2File, symbol: &str) -> Vec<String> {
    use crate::adapter::btor2::ast::Op;
    if resolve_state_alias(file, symbol, true).is_some()
        || resolve_register_behind(file, symbol).is_none()
    {
        return Vec::new();
    }
    let names = collect_symbols(file);
    let mut found: Vec<String> = Vec::new();
    let mut seen: HashSet<Nid> = HashSet::new();
    let mut work: Vec<Nid> = named_node(file, symbol).into_iter().collect();
    while let Some(nid) = work.pop() {
        if !seen.insert(nid) {
            continue;
        }
        match file.lookup(nid).map(|l| &l.node) {
            Some(Node::Output { signal, .. }) => work.push(signal.nid()),
            Some(Node::Op { op, args, .. }) => {
                if *op == Op::Ite
                    && args.len() == 3
                    && constant_condition(file, args[0]).is_none()
                    && is_primary_input(file, args[0])
                    && let Some(name) = names.get(&args[0].nid())
                    && !found.contains(name)
                {
                    found.push(name.clone());
                }
                work.extend(args.iter().map(|a| a.nid()));
            }
            _ => {}
        }
    }
    found.sort();
    found
}

/// The value a name that is no state cell and no input stands for: the operator carrying the
/// symbol, else the operand of the `output` carrying it — negated when the line writes it
/// negated (`output -7 err_n`). `None` when the name is a cell's, or nothing's.
pub(crate) fn named_signal(file: &Btor2File, symbol: &str) -> Option<Operand> {
    let mut output = None;
    for l in &file.lines {
        match &l.node {
            Node::Op {
                symbol: Some(s), ..
            } if s == symbol => return Some(Operand(l.nid)),
            Node::Output {
                symbol: Some(s),
                signal,
            } if s == symbol && output.is_none() => output = Some(*signal),
            _ => {}
        }
    }
    output
}

/// The node a symbol names: a state, an operator or an output.
fn named_node(file: &Btor2File, symbol: &str) -> Option<Nid> {
    file.lines.iter().find_map(|l| match &l.node {
        Node::State {
            symbol: Some(s), ..
        }
        | Node::Op {
            symbol: Some(s), ..
        }
        | Node::Output {
            symbol: Some(s), ..
        } if s == symbol => Some(l.nid),
        _ => None,
    })
}

/// Which `ite` an alias walk goes through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MuxReading {
    /// None: renames only.
    None,
    /// One whose condition is a constant, into the selected branch. Value-identical.
    Constant,
    /// Also the reset-shaped mux on a free input. Names a register; not value-identical.
    ConstantOrFreeInput,
}

/// SOUNDNESS: every edge is taken as an OPERAND, sign included, and a negated one ends the
/// walk: `output -7 armed_n` and `uext 1 -7 0 armed_n` are the bitwise inverse of node 7, not
/// a second name for the register behind it. Read as a rename, `AG EF (q_n == 0)` was decided
/// on `q` (mununu#1458: a false HOLDS and a false VIOLATED). This holds for all three
/// [`MuxReading`]s: the register-naming walk refuses the inverted name too, so a name never
/// picks a register whose value it does not show. Edges and the test that pins them:
/// `x1458_a_negated_edge_is_never_a_rename`.
fn follow_state_alias(
    file: &Btor2File,
    at: Operand,
    mux: MuxReading,
    visited: &mut HashSet<Nid>,
) -> Option<Nid> {
    use crate::adapter::btor2::ast::Op;
    if at.is_negated() {
        return None;
    }
    let nid = at.nid();
    if !visited.insert(nid) {
        return None;
    }
    let line = file.lookup(nid)?;
    match &line.node {
        Node::State { .. } => Some(nid),
        Node::Output { signal, .. } => follow_state_alias(file, *signal, mux, visited),
        Node::Op { op, args, .. } => match op {
            // `uext`/`sext` by 0 = a pure rename (same width, same value).
            Op::Uext | Op::Sext if line.immediates.first() == Some(&0) && args.len() == 1 => {
                follow_state_alias(file, args[0], mux, visited)
            }
            // SOUNDNESS: an `ite` on a constant IS the branch the constant selects. On anything
            // else it is a function of its condition and no value alias, whatever its arms are
            // (see `resolve_state_alias`); only the register-naming walk reads the reset shape
            // on a free input, and no verdict reads a value through that walk.
            Op::Ite if mux != MuxReading::None && args.len() == 3 => {
                match constant_condition(file, args[0]) {
                    Some(true) => follow_state_alias(file, args[1], mux, visited),
                    Some(false) => follow_state_alias(file, args[2], mux, visited),
                    None if mux == MuxReading::ConstantOrFreeInput
                        && is_primary_input(file, args[0]) =>
                    {
                        let (then_nid, else_nid) = (args[1].nid(), args[2].nid());
                        let then_state =
                            follow_state_alias(file, args[1], mux, &mut visited.clone());
                        let else_state =
                            follow_state_alias(file, args[2], mux, &mut visited.clone());
                        match (then_state, else_state) {
                            (Some(s), None) if resolves_to_const(file, else_nid) => Some(s),
                            (None, Some(s)) if resolves_to_const(file, then_nid) => Some(s),
                            _ => None,
                        }
                    }
                    None => None,
                }
            }
            _ => None,
        },
        _ => None,
    }
}

/// AR-GO-1 — the strictness of the reverse `name → state-cell` resolution: whether an
/// alias name resolves to a state cell only via a **value-identical** alias
/// ([`Strict`](ResolveStrictness::Strict) — the sound oracle path) or via the looser
/// "nearest state in the signal's cone" BFS ([`Loose`](ResolveStrictness::Loose) — the
/// lift / predicate path). The two are genuinely different and both correct for their
/// caller; making the choice an explicit parameter of one entry keeps the divergence
/// **visible** rather than a silent structural duplication (the #242-family hazard: two
/// resolution paths that can quietly disagree).
pub enum ResolveStrictness {
    /// Value-identical alias only ([`resolve_state_alias`]); `allow_reset_mux` widens
    /// it to an async-reset next-mux.
    Strict { allow_reset_mux: bool },
    /// Nearest state in the signal's cone ([`resolve_state_by_symbol`]).
    Loose,
}

/// Resolve a user-visible `name` to the canonical state-cell symbol the bit-blast / SMT
/// view binds against, under an explicit [`ResolveStrictness`]. Both the strict oracle
/// path (`concrete_oracle::resolve_signal_symbol`) and the loose lift path
/// (`BtorSts::resolve_register`) route through this, so the strict-vs-loose choice is a
/// named argument, not two look-alike wrappers that can drift.
pub fn resolve_to_canonical_name(
    file: &Btor2File,
    name: &str,
    strictness: ResolveStrictness,
) -> Option<String> {
    let nid = match strictness {
        ResolveStrictness::Strict { allow_reset_mux } => {
            resolve_state_alias(file, name, allow_reset_mux)?
        }
        ResolveStrictness::Loose => resolve_state_by_symbol(file, name)?,
    };
    collect_symbols(file).get(&nid).cloned()
}

/// mununu#713 — a flattened name with every constant index `[k]` written `$k`
/// (`u_cnt.gen_cnts[1].q_o` → `u_cnt.gen_cnts$1.q_o`). yosys names what a `for` generate
/// elaborates `gen[k]`, and `[` opens a box in the μ-calculus, so an atom cannot spell it; `$` is
/// an identifier character in both the formula and the predicate lexer. Anything else in brackets
/// (a range, a non-constant index) is left as it is.
pub fn flat_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after.as_bytes().get(digits) == Some(&b']') {
            out.push('$');
            out.push_str(&after[..digits]);
            rest = &after[digits + 1..];
        } else {
            out.push('[');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// [`flat_name`] applied to every symbol of a BTOR2 text, so the model and the translated
/// formulas spell a `for`-generate's names alike, and the lift's `genblkN.` segments dropped
/// (mununu#722): an UNNAMED generate block is not part of a SystemVerilog hierarchical name as
/// OpenTitan writes them, and the translator names only named blocks — but sv2v desugars an
/// `else if` chain into an anonymous `else begin … end` that yosys then names `genblk1`
/// (`u_fifo.genblk1.gen_normal_fifo.u_cnt` for the RTL's `u_fifo.gen_normal_fifo.u_cnt`). A
/// segment is dropped only while the result stays unique among the text's symbols; a collision
/// keeps the original name, so two unnamed sibling blocks never alias each other. Only the part
/// before a line's `;` comment is rewritten (a source location keeps its brackets); a BTOR2
/// operand or immediate is a number and never contains `[` or `genblk`.
pub fn flat_symbol_names(content: &str) -> String {
    if !content.contains('[') && !content.contains("genblk") {
        return content.to_string();
    }
    let genblk = regex_lite_genblk();
    let symbol_of = |code: &str| -> Option<String> {
        // `<nid> <op> …  <symbol>`: a symbol is a trailing non-numeric token.
        let last = code.split_whitespace().last()?;
        (last.parse::<i64>().is_err()).then(|| last.to_string())
    };
    let strip = |sym: &str| -> String {
        sym.split('.')
            .filter(|seg| !genblk(seg))
            .collect::<Vec<_>>()
            .join(".")
    };
    // Every symbol as it would read with the `genblk` segments dropped, to detect collisions.
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in content.lines() {
        let code = line.split(';').next().unwrap_or(line);
        if let Some(sym) = symbol_of(code) {
            *counts.entry(flat_name(&strip(&sym))).or_default() += 1;
        }
    }
    let mut out = String::with_capacity(content.len());
    for line in content.lines() {
        let (code, comment) = match line.find(';') {
            Some(i) => line.split_at(i),
            None => (line, ""),
        };
        let mut code = flat_name(code);
        if code.contains("genblk")
            && let Some(sym) = symbol_of(&code)
        {
            let stripped = flat_name(&strip(&sym));
            if stripped != sym
                && counts.get(&stripped).copied().unwrap_or(0) == 1
                && let Some(at) = code.rfind(&sym)
            {
                code.replace_range(at..at + sym.len(), &stripped);
            }
        }
        out.push_str(&code);
        out.push_str(comment);
        out.push('\n');
    }
    out
}

/// `genblk<digits>` — the name yosys gives an unnamed generate block.
fn regex_lite_genblk() -> impl Fn(&str) -> bool {
    |seg: &str| {
        seg.strip_prefix("genblk")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    }
}

/// mununu#633 — the name each state cell is REPORTED and ADDRESSED under by the
/// register-facing verbs (`check-fsm`, `sv mutate --list` / `--mutation`), strict-preferred:
///
/// 1. the `state` line's own user-visible symbol (not a `$`-prefixed synthetic one);
/// 2. else the first (file order) `Op` symbol, then the first `Output` symbol, that is a
///    **value-identical** alias of the cell ([`resolve_state_alias`] with the async-reset
///    mux allowed — the `uext … 0 NAME` rename yosys emits for a register's current
///    value, or the port that passes it through);
///
/// A cell nothing names exactly stays anonymous. Why not [`collect_symbols`] alone: before
/// mununu#711 its pass 2 attached the FIRST symbol-bearing op whose cone reached a cell, and a
/// next-state value `beat_cnt_d` reaches the *state* register's cell (the `case (state_q)` it is
/// computed under) before its own — so `check-fsm` reported the state register as `beat_cnt_d`
/// and `--list` advertised a combinational wire as a register. `collect_symbols` now follows the
/// same value-preserving edges; this function still differs in preferring an op alias over an
/// output port.
pub fn canonical_register_names(file: &Btor2File) -> HashMap<Nid, String> {
    let is_synthetic = |s: &str| s.starts_with('$');
    let mut out: HashMap<Nid, String> = HashMap::new();
    for line in &file.lines {
        if let Node::State {
            symbol: Some(s), ..
        } = &line.node
            && !is_synthetic(s)
        {
            out.insert(line.nid, s.clone());
        }
    }
    // Op aliases before output ports: `state_q` over the port that mirrors it, when
    // both are value-identical to the cell.
    for want_output in [false, true] {
        for line in &file.lines {
            let name = match (&line.node, want_output) {
                (
                    Node::Op {
                        symbol: Some(s), ..
                    },
                    false,
                )
                | (
                    Node::Output {
                        symbol: Some(s), ..
                    },
                    true,
                ) => s,
                _ => continue,
            };
            if is_synthetic(name) {
                continue;
            }
            let mut visited = std::collections::HashSet::new();
            if let Some(cell) = follow_state_alias(
                file,
                Operand(line.nid),
                MuxReading::ConstantOrFreeInput,
                &mut visited,
            ) {
                out.entry(cell).or_insert_with(|| name.clone());
            }
        }
    }
    out
}

/// True when `nid` is a constant, or a `uext`/`sext`-by-0 passthrough of one
/// (the shape `async2sync` gives a reset value).
/// The value of a 1-bit condition operand that is a constant — through `uext`/`sext` by 0, `not`
/// and the operand's own negation — or `None` when it is not one (an input, a state, logic).
fn constant_condition(file: &Btor2File, cond: crate::adapter::btor2::ast::Operand) -> Option<bool> {
    use crate::adapter::btor2::ast::{ConstValue, Op};
    let line = file.lookup(cond.nid())?;
    let value = match &line.node {
        Node::Const { value, .. } => match value {
            ConstValue::Zero => false,
            ConstValue::One | ConstValue::Ones => true,
            ConstValue::Bin(b) => b.chars().any(|c| c == '1'),
            ConstValue::Dec(d) => *d != 0,
            ConstValue::Hex(h) => h.chars().any(|c| c != '0'),
        },
        Node::Op {
            op: Op::Uext | Op::Sext,
            args,
            ..
        } if line.immediates.first() == Some(&0) && args.len() == 1 => {
            constant_condition(file, args[0])?
        }
        Node::Op {
            op: Op::Not, args, ..
        } if args.len() == 1 => !constant_condition(file, args[0])?,
        _ => return None,
    };
    Some(value != cond.is_negated())
}

/// Every `state` with no `next` line given one: a fresh free input `<name>$next` of the same
/// sort, so the cell takes an unconstrained value at every step, which is what BTOR2 means by a
/// state without `next` (yosys emits a black box's cut outputs, `$anyseq`, this way; a
/// `$anyconst` keeps its `next` to itself and is untouched). An `init` still fixes cycle 0. The
/// exact engine already read such a cell as free; the predicate-cube engines stepped it with the
/// simulator's `apply_next`, which keeps an absent `next`'s value, and so treated a black box's
/// outputs as frozen: `!v |=> $stable(d)` over a black box's `v`, `d` came back HOLDS. The shape is
/// the inputs-in-the-state lift's (`btor2::input_state`), which every engine handles. Returns
/// `content` unchanged when it does not parse or every state has a `next`.
pub fn nextless_states_free(content: &str) -> String {
    let Ok(file) = parse(content) else {
        return content.to_string();
    };
    let with_next: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    let freed: Vec<(Nid, Nid, String)> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::State { sort, symbol } if !with_next.contains(&l.nid) => Some((
                l.nid,
                *sort,
                symbol
                    .clone()
                    .unwrap_or_else(|| format!("mununu_state_{}", l.nid)),
            )),
            _ => None,
        })
        .collect();
    if freed.is_empty() {
        return content.to_string();
    }
    let mut next = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut out = content.trim_end_matches('\n').to_string();
    out.push('\n');
    for (state, sort, name) in freed {
        out.push_str(&format!("{next} input {sort} {name}$next\n"));
        out.push_str(&format!("{} next {sort} {state} {next}\n", next + 1));
        next += 2;
    }
    out
}

/// Every `state` with no `next` and no `init` read as what BTOR2 says it is: a value free at
/// every step, which is an `input`. For a reader that enumerates states and inputs apart (the
/// explicit lift, `bit_blast::translate`): a `state` line there is a register that keeps its
/// value when nothing drives it, so a cut point (`--cutpoint`, a black box's output) and an `x`
/// constant of the design (`yosys::X_STATE_PREFIX`, mununu#1216) were both held at 0 for the
/// whole run. The node keeps its id, sort and name, so every reference to it stands.
///
/// SOUNDNESS: exact. A state with an `init` and no `next` is left alone: its first value is
/// fixed and the later ones free, which an input cannot say ([`nextless_states_free`] writes
/// that shape for the engines that take it).
pub fn nextless_states_as_inputs(mut file: Btor2File) -> Btor2File {
    let driven: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter_map(|l| match &l.node {
            Node::Next { state, .. } | Node::Init { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    // A memory nothing writes stays a state: the explicit lift reads arrays through their own
    // path, and an input of array sort is no shape it takes.
    let arrays: std::collections::HashSet<Nid> = file
        .lines
        .iter()
        .filter(|l| {
            matches!(
                l.node,
                Node::Sort {
                    sort: crate::adapter::btor2::ast::Sort::Array { .. }
                }
            )
        })
        .map(|l| l.nid)
        .collect();
    for line in &mut file.lines {
        if driven.contains(&line.nid) {
            continue;
        }
        if let Node::State { sort, symbol } = &line.node
            && !arrays.contains(sort)
        {
            line.node = Node::Input {
                sort: *sort,
                symbol: symbol.clone(),
            };
        }
    }
    file
}

/// Whether a condition operand is a primary input — through `uext`/`sext` by 0 and `not` — the
/// shape of an async reset no pin has tied yet.
fn is_primary_input(file: &Btor2File, cond: crate::adapter::btor2::ast::Operand) -> bool {
    use crate::adapter::btor2::ast::Op;
    let Some(line) = file.lookup(cond.nid()) else {
        return false;
    };
    match &line.node {
        Node::Input { .. } => true,
        Node::Op {
            op: Op::Uext | Op::Sext,
            args,
            ..
        } if line.immediates.first() == Some(&0) && args.len() == 1 => {
            is_primary_input(file, args[0])
        }
        Node::Op {
            op: Op::Not, args, ..
        } if args.len() == 1 => is_primary_input(file, args[0]),
        _ => false,
    }
}

fn resolves_to_const(file: &Btor2File, nid: Nid) -> bool {
    use crate::adapter::btor2::ast::Op;
    match file.lookup(nid).map(|l| (&l.node, l)) {
        Some((Node::Const { .. }, _)) => true,
        Some((
            Node::Op {
                op: Op::Uext | Op::Sext,
                args,
                ..
            },
            l,
        )) if l.immediates.first() == Some(&0) && args.len() == 1 => {
            resolves_to_const(file, args[0].nid())
        }
        _ => false,
    }
}

/// BFS backward from a set of starting operands until a `State` node
/// is reached. Returns `(state_nid, distance)` where `distance`
/// counts Op hops (starting at 1 for direct operands of the seed).
/// `None` when no state is reachable within the operand graph
/// closure of the seeds.
fn bfs_nearest_state(
    file: &Btor2File,
    seeds: &[crate::adapter::btor2::ast::Operand],
) -> Option<(Nid, usize)> {
    use std::collections::{HashSet, VecDeque};
    let mut queue: VecDeque<(Nid, usize)> = seeds.iter().map(|o| (o.nid(), 1)).collect();
    let mut seen: HashSet<Nid> = HashSet::new();
    while let Some((nid, depth)) = queue.pop_front() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::State { .. } => return Some((line.nid, depth)),
            Node::Op { args, .. } => {
                for o in args {
                    queue.push_back((o.nid(), depth + 1));
                }
            }
            _ => {}
        }
    }
    None
}

/// R.5 WP cone-of-influence helper — collect every `Node::State`
/// NID reachable backward through the operand graph from `seeds`.
/// Used by the CEGAR loop's `weakest_precondition_predicates` to
/// restrict its proposals to state cells the classifying transition
/// actually depends on (instead of "any uncovered register").
///
/// The walk stops at non-Op leaves (Input, Const, Sort) and collects
/// every State encountered. Cycles are handled by a `seen` set;
/// off-graph references (NIDs the file doesn't define) are skipped.
///
/// Returns an empty set when no States are reachable. The caller
/// should treat an empty COI as "no restriction" and fall back to
/// the unconstrained predicate proposal path.
pub fn collect_reachable_states_from(
    file: &Btor2File,
    seeds: &[crate::adapter::btor2::ast::Operand],
) -> std::collections::HashSet<Nid> {
    use std::collections::{HashSet, VecDeque};
    let mut queue: VecDeque<Nid> = seeds.iter().map(|o| o.nid()).collect();
    let mut seen: HashSet<Nid> = HashSet::new();
    let mut states: HashSet<Nid> = HashSet::new();
    while let Some(nid) = queue.pop_front() {
        if !seen.insert(nid) {
            continue;
        }
        let Some(line) = file.lookup(nid) else {
            continue;
        };
        match &line.node {
            Node::State { .. } => {
                states.insert(line.nid);
            }
            Node::Op { args, .. } => {
                for o in args {
                    queue.push_back(o.nid());
                }
            }
            _ => {}
        }
    }
    states
}

/// R.5 WP cone-of-influence helper — find the `next` operand for a
/// given state cell NID, if one exists in the file. The returned
/// operand is the seed for [`collect_reachable_states_from`] when
/// computing the cone-of-influence for that state's evolution.
///
/// Returns `None` for state cells without a `Next` line (BTOR2
/// convention: such states retain their init value forever, so the
/// cone is just the state itself).
pub fn find_next_value_operand(
    file: &Btor2File,
    state_nid: Nid,
) -> Option<crate::adapter::btor2::ast::Operand> {
    for line in &file.lines {
        if let Node::Next { state, value, .. } = &line.node
            && *state == state_nid
        {
            return Some(*value);
        }
    }
    None
}

/// Resolve the bit-vector width of a sort node. Returns `None` if the
/// referenced node is an array sort or unresolvable.
/// mununu#698 — check that every operator whose BTOR2 sort rule is exact agrees with the widths
/// of its operands: same-width bitwise / arithmetic operators (result = each operand), unary
/// `not` / `neg` / `inc` / `dec`, comparisons (operands equal, result 1 bit), `ite` (1-bit
/// condition, both branches = result) and `init` / `next` (value = state). An operand whose
/// width does not resolve (an array) is skipped, so this only ever reports a real mismatch.
///
/// Deliberately NOT part of [`parse`]: it guards the in-memory rewrites (`enum_reencode`,
/// `narrow_leaves`, …) that build a `Btor2File` without the parser, where a wrong width used to
/// surface as an index-out-of-bounds panic deep in the bit-blaster, or not at all.
pub fn check_sorts(file: &Btor2File) -> Result<(), String> {
    use crate::adapter::btor2::ast::Op;
    let width = |nid: Nid| -> Option<u32> { node_bv_width(file, nid) };
    let bad = |nid: Nid, what: String| Err(format!("btor2 sort check: node {nid}: {what}"));
    for line in &file.lines {
        // mununu#743 — a property operand that is not 1 bit (the parser refuses the text; this
        // catches a file assembled in memory).
        let property = |what: &str, op: &Operand| -> Result<(), String> {
            match width(op.nid()) {
                Some(1) | None => Ok(()),
                Some(w) => bad(
                    line.nid,
                    format!(
                        "`{what}` operand (node {}) is {w} bit(s), must be 1",
                        op.nid()
                    ),
                ),
            }
        };
        match &line.node {
            Node::Bad { signal } => property("bad", signal)?,
            Node::Constraint { signal } => property("constraint", signal)?,
            Node::Fair { signal } => property("fair", signal)?,
            Node::Justice { signals } => {
                for s in signals {
                    property("justice", s)?;
                }
            }
            Node::Op { op, sort, args, .. } => {
                let Some(res) = bv_width(file, *sort) else {
                    continue;
                };
                let w: Vec<Option<u32>> = args.iter().map(|a| width(a.nid())).collect();
                match op {
                    Op::And
                    | Op::Or
                    | Op::Xor
                    | Op::Nand
                    | Op::Nor
                    | Op::Xnor
                    | Op::Add
                    | Op::Sub
                    | Op::Mul
                    | Op::Udiv
                    | Op::Sdiv
                    | Op::Urem
                    | Op::Srem
                    | Op::Smod
                    | Op::Not
                    | Op::Neg
                    | Op::Inc
                    | Op::Dec => {
                        for (i, wi) in w.iter().enumerate() {
                            if let Some(wi) = wi
                                && *wi != res
                            {
                                return bad(
                                    line.nid,
                                    format!(
                                        "{} result is {res} bit(s) but operand {i} (node {}) \
                                         is {wi}",
                                        op.keyword(),
                                        args[i].nid()
                                    ),
                                );
                            }
                        }
                    }
                    Op::Eq
                    | Op::Neq
                    | Op::Ugt
                    | Op::Ugte
                    | Op::Ult
                    | Op::Ulte
                    | Op::Sgt
                    | Op::Sgte
                    | Op::Slt
                    | Op::Slte => {
                        if let [Some(a), Some(b)] = w[..]
                            && a != b
                        {
                            return bad(
                                line.nid,
                                format!("{} compares {a} bit(s) with {b} bit(s)", op.keyword()),
                            );
                        }
                    }
                    Op::Ite if args.len() == 3 => {
                        if let Some(c) = w[0]
                            && c != 1
                        {
                            return bad(line.nid, format!("ite condition is {c} bit(s)"));
                        }
                        for i in [1, 2] {
                            if let Some(wi) = w[i]
                                && wi != res
                            {
                                return bad(
                                    line.nid,
                                    format!(
                                        "ite result is {res} bit(s) but branch {i} (node {}) is \
                                         {wi}",
                                        args[i].nid()
                                    ),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            Node::Init { state, value, .. } | Node::Next { state, value, .. } => {
                if let (Some(sw), Some(vw)) = (width(*state), width(value.nid()))
                    && sw != vw
                {
                    return bad(
                        line.nid,
                        format!(
                            "state {state} is {sw} bit(s) but its init/next value (node {}) is {vw}",
                            value.nid()
                        ),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn bv_width(file: &Btor2File, sort_nid: Nid) -> Option<u32> {
    match &file.lookup(sort_nid)?.node {
        Node::Sort {
            sort: Sort::BitVec { width },
        } => Some(*width),
        _ => None,
    }
}

/// Resolve the index + element bit-widths of an array sort. BTOR2
/// `Sort::Array { index, element }` references two other (bitvec) sort
/// lines; this resolves both. Returns `None` if the referenced node is
/// not an array sort or either inner sort is unresolvable.
///
/// Sibling of [`bv_width`]: callers distinguish bit-vector from array
/// sorts by which of the two returns `Some`. Used by the generic
/// `walk_design` driver to route (skip) array-sorted op nodes and by
/// the Z3 array encoder to declare `Array` consts.
pub fn array_widths(file: &Btor2File, sort_nid: Nid) -> Option<(u32, u32)> {
    let Node::Sort {
        sort: Sort::Array { index, element },
    } = &file.lookup(sort_nid)?.node
    else {
        return None;
    };
    Some((bv_width(file, *index)?, bv_width(file, *element)?))
}

#[cfg(test)]
mod tests {
    /// mununu#722 — yosys's `genblkN` for an unnamed generate block (sv2v's desugared `else if`)
    /// is dropped from a symbol, so the model spells `u_f.gen_normal.q` as the RTL does; two
    /// symbols that would collide once stripped keep their names.
    #[test]
    fn x722_genblk_segments_are_dropped_unless_they_collide() {
        let btor2 = "1 sort bitvec 1\n2 state 1 u_f.genblk1.gen_normal.q ; src.sv:3 [x]\n\
                     3 uext 1 2 0 u_f.genblk1.gen_normal.q_o\n4 state 1 a.genblk1.r\n5 state 1 a.genblk2.r\n\
                     6 state 1 plain\n";
        let flat = super::flat_symbol_names(btor2);
        assert!(
            flat.contains("2 state 1 u_f.gen_normal.q ; src.sv:3 [x]"),
            "{flat}"
        );
        assert!(flat.contains("3 uext 1 2 0 u_f.gen_normal.q_o"));
        assert!(flat.contains("4 state 1 a.genblk1.r") && flat.contains("5 state 1 a.genblk2.r"));
        assert!(flat.contains("6 state 1 plain"));
        super::parse(&flat).expect("still parses");
    }

    /// mununu#713 — a constant index is spelled `$k`; a range or a symbolic index is not touched;
    /// a BTOR2 text's symbols are rewritten and its comments are not.
    #[test]
    fn x713_a_generate_index_is_spelled_with_a_dollar() {
        assert_eq!(
            super::flat_name("u_cnt.gen_cnts[1].u_cnt_flop.q_o"),
            "u_cnt.gen_cnts$1.u_cnt_flop.q_o"
        );
        assert_eq!(super::flat_name("g[0][12].x"), "g$0$12.x");
        assert_eq!(super::flat_name("x[3:0]"), "x[3:0]");
        assert_eq!(super::flat_name("x[i]"), "x[i]");
        assert_eq!(super::flat_name("plain"), "plain");
        let btor2 = "1 sort bitvec 1\n2 state 1 g[1].q ; a.sv:3.5-3.9 [x]\n3 uext 1 2 0 g[1].q_o\n";
        let flat = super::flat_symbol_names(btor2);
        assert_eq!(
            flat,
            "1 sort bitvec 1\n2 state 1 g$1.q ; a.sv:3.5-3.9 [x]\n3 uext 1 2 0 g$1.q_o\n"
        );
        super::parse(&flat).expect("still parses");
    }

    /// mununu#711 — a name reaches the register it is forwarded to only along a value-preserving
    /// path: a `uext … 0` rename and the async-reset mux keep it; a bit swap and an inversion do
    /// not (the named node stays its own signal).
    #[test]
    fn x711_a_name_is_forwarded_to_a_register_only_along_an_identity() {
        // The reset pinned inactive (`3 one 2 rst_ni`), as the verify-auto path leaves it.
        let src = "1 sort bitvec 2\n2 sort bitvec 1\n3 one 2 rst_ni\n4 state 1\n\
                   5 const 1 10\n6 ite 1 3 4 5\n7 uext 1 6 0 q_alias\n\
                   8 slice 2 6 1 1\n9 slice 2 6 0 0\n10 concat 1 9 8\n11 uext 1 10 0 swapped\n\
                   12 state 1\n13 not 1 12\n14 uext 1 13 0 inverted\n";
        let file = parse(src).expect("parses");
        let names = super::collect_symbols(&file);
        assert_eq!(names.get(&4).map(String::as_str), Some("q_alias"));
        assert_eq!(names.get(&12), None, "an inverted alias names no register");
        assert!(!names.values().any(|n| n == "swapped" || n == "inverted"));
        // A reset still free is a function of that input (mununu#1346): the name stays the
        // mux's, and only the register-facing listing gives it to the cell.
        let free = parse(&src.replace("3 one 2 rst_ni", "3 input 2 rst_ni")).expect("parses");
        assert_eq!(super::collect_symbols(&free).get(&4), None);
        assert_eq!(
            super::canonical_register_names(&free)
                .get(&4)
                .map(String::as_str),
            Some("q_alias")
        );
    }

    /// mununu#711 — the exact engine reads an inverted alias as the alias, not the register: the
    /// (unnamed, as after a yosys flatten) register stays 0, so `out_n = ~q` is always 1 and
    /// `AG(out_n == 0)` is VIOLATED. Forwarded to the register, the atom read `q == 0` and the
    /// property HELD — a false HOLDS.
    #[test]
    fn x711_an_inverted_alias_is_not_read_as_its_register() {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        let src = "1 sort bitvec 1\n2 zero 1\n3 state 1\n4 init 1 3 2\n5 next 1 3 3\n\
                   6 not 1 3\n7 uext 1 6 0 out_n\n";
        let verdict = |f: &str| {
            exact_symbolic_verdict(src, &crate::mu_calculus::parser::parse(f).unwrap()).unwrap()
        };
        assert_eq!(
            verdict("nu X. ((out_n == 0) && [] X)"),
            ExactVerdict::Violated
        );
        assert_eq!(verdict("nu X. ((out_n == 1) && [] X)"), ExactVerdict::Holds);
    }

    /// mununu#650 — `keymgr_ctrl`'s lift carries a 128-bit `constd` past `i128::MAX`; it used to
    /// fail the whole parse. It is the same bits as the hex literal.
    #[test]
    fn x650_a_constd_past_i128_parses_as_its_hex_bits() {
        let src = "1 sort bitvec 128\n2 constd 1 226854911280625642308916404954512140970\n";
        let file = parse(src).expect("a wide unsigned constd parses");
        let node = &file.lookup(2).expect("line 2").node;
        match node {
            Node::Const {
                value: ConstValue::Hex(h),
                ..
            } => {
                assert_eq!(
                    u128::from_str_radix(h, 16).ok(),
                    "226854911280625642308916404954512140970"
                        .parse::<u128>()
                        .ok()
                );
            }
            other => panic!("expected a hex constant, got {other:?}"),
        }
        assert!(
            parse("1 sort bitvec 8\n2 constd 1 -5\n").is_ok(),
            "negatives still parse"
        );
        assert!(
            parse("1 sort bitvec 8\n2 constd 1 12x\n").is_err(),
            "garbage still refused"
        );
        assert_eq!(decimal_to_hex("255").as_deref(), Some("ff"));
        assert_eq!(decimal_to_hex("0").as_deref(), Some("0"));
    }

    use super::*;

    /// mununu#698 — the sort check names an operand narrower than its operator, a comparison
    /// across widths and an ill-sized `next`, and accepts a well-sorted model.
    #[test]
    fn check_sorts_reports_each_width_disagreement() {
        let ok = parse("1 sort bitvec 1\n2 sort bitvec 4\n3 state 2 s\n4 input 2 i\n5 and 2 3 4\n6 eq 1 3 4\n7 next 2 3 5\n").unwrap();
        assert_eq!(check_sorts(&ok), Ok(()));
        let and =
            parse("1 sort bitvec 2\n2 sort bitvec 4\n3 state 1 s\n4 input 2 i\n5 and 2 4 3\n")
                .unwrap();
        let e = check_sorts(&and).unwrap_err();
        assert!(e.contains("node 5") && e.contains("operand 1"), "{e}");
        let eq = parse("1 sort bitvec 1\n2 sort bitvec 2\n3 sort bitvec 4\n4 state 2 a\n5 state 3 b\n6 eq 1 4 5\n").unwrap();
        assert!(
            check_sorts(&eq)
                .unwrap_err()
                .contains("compares 2 bit(s) with 4")
        );
        let next =
            parse("1 sort bitvec 1\n2 sort bitvec 4\n3 state 1 s\n4 const 2 0100\n5 next 1 3 4\n")
                .unwrap();
        assert!(check_sorts(&next).unwrap_err().contains("init/next value"));
    }

    #[test]
    fn parses_minimal_safety_circuit() {
        // 1-bit toggle latch with a "bad" output that fires when latch=1.
        let src = r#"
1 sort bitvec 1
2 zero 1
3 one 1
4 state 1 q
5 init 1 4 2
6 not 1 4
7 next 1 4 6
8 bad 4
"#;
        let file = parse(src).expect("parse");
        assert_eq!(file.lines.len(), 8);
        assert!(matches!(
            file.lookup(1).unwrap().node,
            Node::Sort {
                sort: Sort::BitVec { width: 1 }
            }
        ));
        assert_eq!(file.states().count(), 1);
        assert_eq!(file.bads().count(), 1);
    }

    #[test]
    fn rejects_undefined_reference() {
        let src = "1 sort bitvec 1\n2 not 1 99\n";
        let err = parse(src).unwrap_err();
        assert_eq!(err.kind, AdapterErrorKind::ParseError);
        assert!(err.message.contains("undefined NID 99"));
    }

    #[test]
    fn handles_comments_and_blank_lines() {
        let src = r#"
; this is a comment
1 sort bitvec 1
; mid-file comment

2 zero 1   ; trailing comment
"#;
        let file = parse(src).expect("parse");
        assert_eq!(file.lines.len(), 2);
    }

    #[test]
    fn parses_negated_operand() {
        let src = "1 sort bitvec 1\n2 input 1 a\n3 not 1 -2\n";
        let file = parse(src).expect("parse");
        if let Node::Op { args, .. } = &file.lookup(3).unwrap().node {
            assert!(args[0].is_negated());
            assert_eq!(args[0].nid(), 2);
        } else {
            panic!("expected Op node");
        }
    }

    #[test]
    fn parses_slice_immediates() {
        let src = "1 sort bitvec 8\n2 sort bitvec 4\n3 input 1 a\n4 slice 2 3 7 4\n";
        let file = parse(src).expect("parse");
        let line = file.lookup(4).unwrap();
        assert_eq!(line.immediates, vec![7, 4]);
    }

    #[test]
    fn parses_uext_immediate() {
        let src = "1 sort bitvec 4\n2 sort bitvec 8\n3 input 1 a\n4 uext 2 3 4\n";
        let file = parse(src).expect("parse");
        assert_eq!(file.lookup(4).unwrap().immediates, vec![4]);
    }

    #[test]
    fn parses_justice_set() {
        let src = "1 sort bitvec 1\n2 input 1 a\n3 input 1 b\n4 justice 2 2 3\n";
        let file = parse(src).expect("parse");
        if let Node::Justice { signals } = &file.lookup(4).unwrap().node {
            assert_eq!(signals.len(), 2);
        } else {
            panic!("expected Justice node");
        }
    }

    #[test]
    fn resolve_state_by_symbol_direct_state_match() {
        // 14 state 12 sreg_q  — the symbol lives directly on the state line.
        let src = "1 sort bitvec 4\n2 const 1 0000\n3 state 1 sreg_q\n4 init 1 3 2\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_by_symbol(&file, "sreg_q"), Some(3));
    }

    #[test]
    fn resolve_state_by_symbol_op_alias_match() {
        // 14 state 12  (no symbol)
        // 15 ite 12 ... 14 ...
        // 47 uext 12 15 0 bit_cnt_q   (Op alias carrying user-visible name)
        // The resolver walks from NID 47's operand (15) → state 14.
        let src = "1 sort bitvec 1\n2 sort bitvec 4\n3 const 2 0000\n4 input 1 rst_n\n\
                   5 state 2\n6 ite 2 4 5 3\n7 uext 2 6 0 bit_cnt_q\n";
        let file = parse(src).expect("parse");
        // Without `bit_cnt_q` on the state line, direct symbol lookup is empty:
        let symbols = collect_symbols(&file);
        // collect_symbols may or may not attach bit_cnt_q via Pass 2 (it should — width filter passes);
        // but resolve_state_by_symbol must work regardless.
        assert_eq!(resolve_state_by_symbol(&file, "bit_cnt_q"), Some(5));
        // Sanity: symbols may or may not contain it via Pass 2 — the resolver is independent.
        let _ = symbols;
    }

    #[test]
    fn resolve_state_by_symbol_output_alias_match() {
        // 21 ite 1 4 20 11    (combinational using state 20 + const)
        // 22 output 21 tx     (output port symbol attached)
        let src = "1 sort bitvec 1\n2 input 1 rst_n\n3 const 1 1\n4 state 1\n\
                   5 ite 1 2 4 3\n6 output 5 tx\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_by_symbol(&file, "tx"), Some(4));
    }

    #[test]
    fn resolve_state_alias_follows_reset_mux_and_uext0() {
        // bit_cnt_q = uext-0(ite(rst_n, state5, const3)) — the async-reset
        // register mux + a Yosys `uext _ _ 0` rename, the shape `async2sync`
        // emits. It is value-identical to state 5 while reset is inactive.
        // The reset is pinned (`4 one 1 rst_n`), as on the verify-auto path.
        let src = "1 sort bitvec 1\n2 sort bitvec 4\n3 const 2 0000\n4 one 1 rst_n\n\
                   5 state 2\n6 ite 2 4 5 3\n7 uext 2 6 0 bit_cnt_q\n";
        let file = parse(src).expect("parse");
        // Reset-mux following on (reset pinned): resolves to the state.
        assert_eq!(resolve_state_alias(&file, "bit_cnt_q", true), Some(5));
        // Reset-mux following off: the `ite` is not a pure passthrough → None.
        assert_eq!(resolve_state_alias(&file, "bit_cnt_q", false), None);
        // Pinned to the ACTIVE value instead, the mux selects the constant: no alias.
        let active = src.replace("4 one 1 rst_n", "4 zero 1 rst_n");
        assert_eq!(
            resolve_state_alias(&parse(&active).expect("parse"), "bit_cnt_q", true),
            None
        );
    }

    /// mununu#1346 — what varies is the CONDITION of the mux between a name and a register: a
    /// reset pinned inactive, a reset pinned active, a reset the run did not declare (a free
    /// input), any other free input, internal logic. A value reading follows the first only;
    /// with `rst_n` declared and `clr_n` free, `b = clr_n ? b_q : 0` read as `b_q` gave
    /// `sv verify-auto` a false HOLDS and a false VIOLATED. The register-naming walk also reads
    /// the free-input shape, and nothing else.
    #[test]
    fn x1346_a_value_alias_follows_a_mux_only_on_a_constant_condition() {
        // `armed` behind the declared reset (node 4), `b` behind node 3, which the row sets.
        let design = |cond: &str| {
            format!(
                "1 sort bitvec 1\n2 input 1 clk\n{cond}\n4 one 1 rst_n\n5 const 1 0\n6 state 1\n\
                 7 ite 1 4 6 5\n8 output 7 armed\n9 sort bitvec 4\n10 const 9 0000\n11 state 9\n\
                 12 ite 9 3 11 10\n13 output 12 b\n14 const 1 1\n15 ite 1 4 14 5\n16 next 1 6 15\n\
                 17 const 9 0011\n18 ite 9 3 17 10\n19 next 9 11 18\n"
            )
        };
        // (the condition of `b`'s mux, the value alias of `b`, the register `b` names)
        let rows: [(&str, &str, Option<Nid>, Option<Nid>); 5] = [
            ("pinned inactive", "3 one 1 clr_n", Some(11), Some(11)),
            ("pinned active", "3 zero 1 clr_n", None, None),
            ("a reset not declared", "3 input 1 clr_n", None, Some(11)),
            ("another free input", "3 input 1 bypass_i", None, Some(11)),
            ("internal logic", "3 state 1 link_fault", None, None),
        ];
        for (what, cond, value, register) in rows {
            let file = parse(&design(cond)).expect("parses");
            assert_eq!(
                resolve_state_alias(&file, "b", true),
                value,
                "{what}: value"
            );
            assert_eq!(
                resolve_state_alias(&file, "b", false),
                None,
                "{what}: no mux"
            );
            assert_eq!(
                resolve_register_behind(&file, "b"),
                register,
                "{what}: register"
            );
            // What a refusal tells the user to hold: the free input, in the rows where holding
            // it makes `b` the register.
            let to_hold = free_inputs_muxing_a_register(&file, "b");
            let expected: Vec<String> = match (value, register) {
                (None, Some(_)) => cond.split(' ').skip(3).map(str::to_string).collect(),
                _ => Vec::new(),
            };
            assert_eq!(to_hold, expected, "{what}: the input to hold");
            // The declared reset beside it is a constant in every row.
            assert_eq!(resolve_state_alias(&file, "armed", true), Some(6), "{what}");
            // The name every evaluator binds: `b` is the state cell's name only when its value
            // is the cell's. Otherwise `b` stays the name of the mux, which is evaluated as it is.
            let named_b = collect_symbols(&file).get(&11).is_some_and(|s| s == "b");
            assert_eq!(named_b, value.is_some(), "{what}: collect_symbols");
            // The register-facing verbs list the register under its name either way.
            let listed = canonical_register_names(&file)
                .get(&11)
                .is_some_and(|s| s == "b");
            assert_eq!(
                listed,
                register.is_some(),
                "{what}: canonical_register_names"
            );
        }
    }

    /// mununu#1216 — the explicit lift's reading of a state nothing drives: an input, with the
    /// same id and name. A state with a `next`, one with an `init`, and a memory stay states.
    #[test]
    fn x1216_a_state_with_no_next_and_no_init_is_an_input() {
        let src = "1 sort bitvec 1\n2 state 1 mununu_x_0\n3 state 1 cut\n4 state 1 reg\n\
                   5 next 1 4 2\n6 state 1 started\n7 zero 1\n8 init 1 6 7\n\
                   9 sort array 1 1\n10 state 9 rom\n";
        let file = nextless_states_as_inputs(parse(src).expect("parses"));
        let kind = |nid: Nid| file.lookup(nid).map(|l| l.node.clone());
        for (nid, name) in [(2, "mununu_x_0"), (3, "cut")] {
            assert!(
                matches!(kind(nid), Some(Node::Input { symbol: Some(n), .. }) if n == name),
                "{name}"
            );
        }
        for nid in [4, 6, 10] {
            assert!(matches!(kind(nid), Some(Node::State { .. })), "node {nid}");
        }
    }

    /// A state with no `next` gets one, from a fresh free input; a state with a `next`,
    /// including a `$anyconst` that holds itself, is untouched; its `init` is kept.
    #[test]
    fn a_nextless_state_gets_a_free_next() {
        let src = "1 sort bitvec 1\n2 state 1 bb_out\n3 zero 1\n4 init 1 2 3\n\
                   5 state 1 held\n6 next 1 5 5\n7 state 1 reg\n8 next 1 7 2\n";
        let out = nextless_states_free(src);
        let file = parse(&out).expect("parses");
        let nexts: Vec<(Nid, Nid)> = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Next { state, value, .. } => Some((*state, value.nid())),
                _ => None,
            })
            .collect();
        assert_eq!(nexts.len(), 3, "{out}");
        let (_, v) = nexts
            .iter()
            .find(|(s, _)| *s == 2)
            .copied()
            .expect("bb_out has a next");
        assert!(matches!(
            file.lookup(v).map(|l| &l.node),
            Some(Node::Input { symbol: Some(n), .. }) if n == "bb_out$next"
        ));
        assert!(out.contains("4 init 1 2 3"), "the init stays: {out}");
        let plain = "1 sort bitvec 1\n2 input 1 a\n";
        assert_eq!(nextless_states_free(plain), plain);
    }

    /// A mux with the reset mux's SHAPE on an ordinary signal is a function, not an alias: the
    /// the tutorial's `sensor_monitor` output `ch_trip = link_fault ? 3'b111 : data_q` (over the pinned
    /// reset mux of `data_q`) was bound to `data_q`, and `link_fault |-> ch_trip == 7` came back
    /// VIOLATED although every engine finds `link_fault && ch_trip != 7` unreachable.
    #[test]
    fn a_mux_on_a_non_constant_condition_is_not_an_alias() {
        let src = "1 sort bitvec 1\n2 one 1 rst_n\n3 sort bitvec 3\n4 const 3 111\n\
                   5 state 3\n6 ite 3 2 5 4 data_q\n7 state 1\n8 uext 1 7 0 link_fault\n\
                   9 ite 3 7 4 6\n10 output 9 ch_trip\n";
        let file = parse(src).expect("parse");
        assert_eq!(
            resolve_state_alias(&file, "data_q", true),
            Some(5),
            "the pinned reset mux"
        );
        assert_eq!(
            resolve_state_alias(&file, "ch_trip", true),
            None,
            "a function of link_fault"
        );
    }

    #[test]
    fn x633_canonical_register_names_prefer_a_value_identical_alias_over_the_loose_cone_name() {
        // Cell 4 carries no symbol. Its next-value op (9, `cnt_d` = ite(go, cnt+1, cnt))
        // comes FIRST in file order and reaches the cell, which named the cell `cnt_d` before
        // mununu#711; the `uext 0` alias `cnt_q` (11) is the value-identical name and must win.
        // Cell 12 has a direct symbol `mode` that an alias (14, `mode_o`) must not override;
        // cell 15 is named only by an output port (17); cell 18 is named by nothing exact
        // (`sum_d` = cell + 1 is not the cell) and stays anonymous.
        let src = "1 sort bitvec 1\n2 sort bitvec 2\n3 input 1 go\n\
                   4 state 2\n5 zero 2\n6 init 2 4 5\n7 one 2\n8 add 2 4 7\n\
                   9 ite 2 3 8 4 cnt_d\n10 next 2 4 9\n11 uext 2 4 0 cnt_q\n\
                   12 state 2 mode\n13 next 2 12 12\n14 uext 2 12 0 mode_o\n\
                   15 state 2\n16 next 2 15 15\n17 output 15 port_q\n\
                   18 state 2\n19 next 2 18 18\n20 add 2 18 7 sum_d\n";
        let file = parse(src).expect("parse");
        assert_eq!(
            collect_symbols(&file).get(&4).map(String::as_str),
            Some("cnt_q"),
            "mununu#711 — `collect_symbols` follows the same value-preserving edges"
        );
        let names = canonical_register_names(&file);
        assert_eq!(names.get(&4).map(String::as_str), Some("cnt_q"));
        assert_eq!(names.get(&12).map(String::as_str), Some("mode"));
        assert_eq!(names.get(&15).map(String::as_str), Some("port_q"));
        assert_eq!(
            names.get(&18),
            None,
            "a derived op does not name the cell it reads"
        );
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn resolve_state_alias_rejects_combinational_function() {
        // err_o = output(eq(state, const)) — a combinational FUNCTION of state,
        // not a value-identical alias. `resolve_state_alias` must return None
        // (binding it to the state's value would be a spurious verdict — the
        // csrng `main_sm_err_o` soundness case), even though the looser
        // `resolve_state_by_symbol` finds the state in its cone.
        let src = "1 sort bitvec 1\n2 sort bitvec 4\n3 const 2 0101\n\
                   4 state 2\n5 eq 1 4 3\n6 output 5 err_o\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_alias(&file, "err_o", true), None);
        assert_eq!(resolve_state_by_symbol(&file, "err_o"), Some(4));
    }

    #[test]
    fn resolve_state_by_symbol_prefers_nearest() {
        // Two Op aliases both name "bit_cnt_q" — one direct (distance 2),
        // one through several Op hops (next-value combinational chain).
        // The resolver must pick the nearest.
        let src = "1 sort bitvec 1\n2 sort bitvec 4\n3 const 2 0000\n4 input 1 rst_n\n\
                   5 state 2\n6 ite 2 4 5 3\n\
                   7 ite 2 4 6 3\n8 ite 2 4 7 3\n9 ite 2 4 8 3\n\
                   10 uext 2 6 0 bit_cnt_q\n11 uext 2 9 0 bit_cnt_d\n";
        let file = parse(src).expect("parse");
        // Both bit_cnt_q (via 10→6→5: 2 hops) and bit_cnt_d (via 11→9→8→7→6→5: 5 hops)
        // reach state 5. The resolver picks the nearer one for bit_cnt_q.
        assert_eq!(resolve_state_by_symbol(&file, "bit_cnt_q"), Some(5));
        // bit_cnt_d also reaches state 5 — fine, but its distance is longer.
        assert_eq!(resolve_state_by_symbol(&file, "bit_cnt_d"), Some(5));
    }

    #[test]
    fn resolve_state_by_symbol_ambiguous_returns_none() {
        // Two distinct states both share the same minimum distance under
        // the same symbol — the resolver returns None to flag ambiguity.
        let src = "1 sort bitvec 1\n2 input 1 rst_n\n3 const 1 1\n\
                   4 state 1\n5 state 1\n\
                   6 ite 1 2 4 3\n7 ite 1 2 5 3\n\
                   8 uext 1 6 0 shared\n9 uext 1 7 0 shared\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_by_symbol(&file, "shared"), None);
    }

    #[test]
    fn resolve_state_by_symbol_no_match_returns_none() {
        let src = "1 sort bitvec 1\n2 state 1 only_state\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_by_symbol(&file, "absent"), None);
    }

    #[test]
    fn resolve_state_by_symbol_direct_beats_op_alias() {
        // A direct state symbol (distance 0) wins over an Op alias (distance ≥ 1)
        // even though both name the same symbol.
        let src = "1 sort bitvec 1\n2 input 1 rst_n\n3 const 1 1\n\
                   4 state 1 winner\n5 state 1\n\
                   6 ite 1 2 5 3\n7 uext 1 6 0 winner\n";
        let file = parse(src).expect("parse");
        assert_eq!(resolve_state_by_symbol(&file, "winner"), Some(4));
    }

    #[test]
    fn cone_reaches_input_distinguishes_input_dependent_from_state_only() {
        // `trig_active = !in_a` (nid 5) — combinational of the INPUT in_a.
        // `err = (q == 0)` via `eq` (nid 7) — combinational of the STATE q only.
        let src = "1 sort bitvec 1\n\
                   2 input 1 in_a\n\
                   3 state 1 q\n\
                   4 zero 1\n\
                   5 not 1 2 trig_active\n\
                   6 eq 1 3 4 err\n\
                   7 next 1 3 3\n";
        let file = parse(src).expect("parse");
        // input-dependent: `trig_active` (nid 5) reaches the input `in_a`.
        assert!(
            cone_reaches_input(&file, 5),
            "trig_active = !in_a is input-dependent"
        );
        // state-only: `err` (nid 6) reaches only the state cell `q`, no input.
        assert!(
            !cone_reaches_input(&file, 6),
            "err = (q == 0) is state-only"
        );
    }

    #[test]
    fn cone_reaches_anonymous_input_ignores_named_ports() {
        // mununu#469 — `anon` (nid 3) is an ANONYMOUS input (an undriven
        // register bit under the slang partial-assignment lift); `named` (nid 2) is
        // a real port. `cone_reaches_anonymous_input` fires only for the anonymous
        // one — a legitimate combinational of a NAMED input must NOT be refused.
        let src = "1 sort bitvec 1\n\
                   2 input 1 named\n\
                   3 input 1\n\
                   4 state 1 q\n\
                   5 not 1 2 f_named\n\
                   6 not 1 3 f_anon\n\
                   7 not 1 4 f_state\n\
                   8 next 1 4 4\n";
        let file = parse(src).expect("parse");
        // Reaches an ANONYMOUS input.
        assert!(
            cone_reaches_anonymous_input(&file, 6),
            "f_anon reaches nid 3"
        );
        // Reaches only a NAMED input — not the pathology.
        assert!(
            !cone_reaches_anonymous_input(&file, 5),
            "f_named reaches only the named port `named`"
        );
        // Reaches only a NAMED state.
        assert!(
            !cone_reaches_anonymous_input(&file, 7),
            "f_state reaches only the register `q`"
        );
        // But `cone_reaches_input` (the broad one) fires for BOTH input cases — the
        // narrower guard is what avoids over-refusing named-input combinationals.
        assert!(cone_reaches_input(&file, 5) && cone_reaches_input(&file, 6));
    }

    #[test]
    fn cone_reaches_anonymous_input_ignores_anonymous_split_subregisters() {
        // mununu#469 (packed 2-D `p[idx] <= d`) — `p` is split into ANONYMOUS
        // `state` cells (nid 3, 4). The NID-indexed cone-of-influence now KEEPS
        // those cells, so this case DECIDES rather than being refused: the
        // input-only guard must NOT fire on a state-only reconstruction (no free
        // input in the cone).
        let src = "1 sort bitvec 1\n\
                   2 sort bitvec 2\n\
                   3 state 1\n\
                   4 state 1\n\
                   5 concat 2 3 4\n\
                   6 uext 2 5 0 p\n\
                   9 next 1 3 3\n\
                   10 next 1 4 4\n";
        let file = parse(src).expect("parse");
        // Anonymous split sub-registers, NO input in the cone → not flagged.
        assert!(
            !cone_reaches_anonymous_input(&file, 5),
            "an anonymous-state split (no free input) is kept by the COI, not refused"
        );
        assert!(!cone_reaches_input(&file, 5));
    }

    /// mununu#651 — OpenTitan `prim_esc_receiver`'s lift: the state cell carries no symbol, the
    /// loose pass names it after the FIRST alias whose cone reaches it — `x_d`, the NEXT-VALUE
    /// function — and `x_d` is also that function's own `Op` symbol, whose cone reaches the
    /// design's anonymous inputs. The exact engine binds the atom `x_d` to the STATE CELL (its
    /// name table is `collect_symbols`), so the refusal must judge the same node: a faithful cell
    /// is not "a signal with undriven bits". Refusing here skipped 7 of 18 corpus properties.
    #[test]
    fn x651_a_state_cell_named_after_its_next_value_function_is_not_refused() {
        let src = "1 sort bitvec 1\n2 sort bitvec 3\n3 input 2\n4 state 2\n5 one 1\n\
                   6 zero 2\n7 ite 2 5 4 6\n8 add 2 7 3\n9 uext 2 8 0 x_d\n\
                   10 uext 2 7 0 x_q\n11 next 2 4 8\n12 init 2 4 6\n";
        let file = parse(src).expect("parses");
        let symbols = collect_symbols(&file);
        // mununu#711 — the cell is named by its value-identical alias, no longer after its
        // next-value function: `x_q` is the register, `x_d` the function that reads the input.
        assert_eq!(symbols.get(&4).map(String::as_str), Some("x_q"));
        assert!(
            !signal_reaches_anonymous_input(&file, "x_q"),
            "`x_q` binds to the state cell, which reads no input"
        );
        assert!(
            signal_reaches_anonymous_input(&file, "x_d"),
            "`x_d` is the next-value function, and an atom over it reads the input"
        );
        assert!(
            cone_reaches_anonymous_input(&file, 8),
            "control: the next-value function itself does read the anonymous input"
        );
    }

    #[test]
    fn signal_reaches_anonymous_input_via_alias_and_output() {
        // A register `q` whose name is carried by a `uext … 0 q` alias over a concat
        // that mixes an anonymous INPUT (the plain-vector partial-write shape) is
        // flagged; a faithful state cell `r` is not. An output over the poisoned
        // signal is flagged; an output over the faithful state is not.
        let src = "1 sort bitvec 1\n\
                   2 input 1\n\
                   3 state 1 r\n\
                   4 sort bitvec 2\n\
                   5 concat 4 2 3\n\
                   6 uext 4 5 0 q\n\
                   7 redor 1 5\n\
                   8 output 7 q_out\n\
                   9 redor 1 3\n\
                   10 output 9 r_out\n\
                   11 next 1 3 3\n";
        let file = parse(src).expect("parse");
        assert!(
            signal_reaches_anonymous_input(&file, "q"),
            "q aliases a concat mixing an anonymous input"
        );
        assert!(
            !signal_reaches_anonymous_input(&file, "r"),
            "r is a faithful state cell"
        );
        assert!(signal_reaches_anonymous_input(&file, "q_out"));
        assert!(!signal_reaches_anonymous_input(&file, "r_out"));
    }

    // mununu#743 — the property operands: btor2tools refuses a `bad` / `constraint` / `fair` /
    // `justice` operand that is not 1 bit wide (`expected bitvec of size 1 for bad but got 4`);
    // mununu's parser accepted it and every engine improvised (the exact engine took bit 0,
    // the z3 engines panicked on a sort mismatch, the portfolio read the panics as abstentions).
    #[test]
    fn rejects_a_property_operand_wider_than_one_bit() {
        let wide_bad = "1 sort bitvec 4\n2 zero 1\n3 state 1 cnt\n4 init 1 3 2\n5 one 1\n\
                        6 add 1 3 5\n7 next 1 3 6\n8 and 1 5 3\n9 bad 8\n";
        let err = parse(wide_bad).unwrap_err();
        assert_eq!(err.kind, AdapterErrorKind::ParseError);
        assert!(
            err.message.contains("bad") && err.message.contains("4 bit"),
            "{}",
            err.message
        );
        for src in [
            "1 sort bitvec 4\n2 input 1 x\n3 constraint 2\n",
            "1 sort bitvec 4\n2 input 1 x\n3 fair 2\n",
            "1 sort bitvec 4\n2 input 1 x\n3 justice 1 2\n",
        ] {
            let err = parse(src).unwrap_err();
            assert_eq!(err.kind, AdapterErrorKind::ParseError, "{src:?}");
            assert!(err.message.contains("4 bit"), "{src:?}: {}", err.message);
        }
        // A 1-bit operand of any node kind is fine — a state, an input, a constant, an op.
        parse("1 sort bitvec 1\n2 state 1 s\n3 bad 2\n").expect("1-bit state");
        parse("1 sort bitvec 1\n2 input 1 i\n3 constraint 2\n").expect("1-bit input");
        parse("1 sort bitvec 1\n2 one 1\n3 bad 2\n").expect("1-bit const");
        parse("1 sort bitvec 1\n2 input 1 i\n3 not 1 2\n4 bad -3\n").expect("1-bit negated op");
    }

    // mununu#743 — a combinational cycle, expressible through a forward reference, used to
    // overflow the z3 encoder's recursion (an abort, not a parse error). Line ORDER is not
    // policed: mununu's own rewrites append a sort after its users and re-parse the text.
    #[test]
    fn rejects_a_combinational_cycle_and_non_positive_ids() {
        // A cycle through a forward reference (the abort shape).
        let cycle = "1 sort bitvec 1\n2 state 1 s\n3 and 1 2 4\n4 not 1 3\n5 bad 4\n";
        let err = parse(cycle).unwrap_err();
        assert_eq!(err.kind, AdapterErrorKind::ParseError);
        assert!(
            err.message.contains("combinational cycle"),
            "{}",
            err.message
        );
        // A self-loop.
        let err = parse("1 sort bitvec 1\n2 state 1 s\n3 and 1 2 3\n4 bad 3\n").unwrap_err();
        assert!(
            err.message.contains("combinational cycle"),
            "{}",
            err.message
        );
        // Acyclic forward references parse: a sort after its user (what `enum_reencode`
        // emits), a property before its operand, the issue's `14 bad 15` after `17 next`.
        parse("2 zero 1\n1 sort bitvec 1\n").expect("sort after its user");
        parse("1 sort bitvec 1\n2 bad 3\n3 one 1\n").expect("acyclic forward reference");
        parse("1 sort bitvec 1\n2 zero 1\n3 state 1 s\n17 next 1 3 2\n15 not 1 3\n14 bad 15\n")
            .expect("out-of-order but acyclic");
        // `next` may read its own state — a sequential edge, not a combinational cycle.
        parse("1 sort bitvec 1\n2 state 1 s\n3 next 1 2 2\n").expect("next self-reference");
        // Ids are positive.
        assert!(parse("0 sort bitvec 1\n").is_err());
        assert!(parse("-1 sort bitvec 1\n").is_err());
    }

    /// `check_sorts` names a property operand that is not 1 bit — for a file built in memory
    /// without the parser (the parser itself now refuses the text).
    #[test]
    fn check_sorts_reports_a_wide_property_operand() {
        let mut file =
            parse("1 sort bitvec 4\n2 sort bitvec 1\n3 state 1 s\n4 state 2 q\n5 bad 4\n").unwrap();
        let idx = file.by_nid[&5];
        file.lines[idx].node = Node::Bad { signal: Operand(3) };
        let e = check_sorts(&file).unwrap_err();
        assert!(e.contains("node 5") && e.contains("4 bit"), "{e}");
    }

    /// mununu#1458 — what varies is the EDGE an alias walk takes and its sign: an output's
    /// operand, a `uext` / `sext` by 0, the arm a constant condition selects, the arm of a
    /// reset-shaped mux on a free input (the register-naming walk only). Plain, the name is the
    /// register; negated, it is the register's inverse and no walk follows it: not the value
    /// alias, not the register a name picks, not the name a cell is shown under.
    #[test]
    fn x1458_a_negated_edge_is_never_a_rename() {
        // node 5 is the register (unnamed), node 4 a pinned-inactive reset, node 9 a free input.
        let design = |named: &str| {
            format!(
                "1 sort bitvec 1\n2 sort bitvec 4\n3 const 2 0000\n4 one 1 rst_n\n5 state 2\n\
                 6 next 2 5 5\n7 ite 2 4 5 3\n8 ite 2 4 -5 3\n9 input 1 en\n10 ite 2 9 5 3\n\
                 11 ite 2 9 -5 3\n{named}\n"
            )
        };
        // (the edge, the line that names `x`, value alias, the register the name picks)
        let rows: [(&str, &str, Option<Nid>, Option<Nid>); 10] = [
            ("output", "20 output 5 x", Some(5), Some(5)),
            ("output, negated", "20 output -5 x", None, None),
            ("uext 0", "20 uext 2 5 0 x", Some(5), Some(5)),
            ("uext 0, negated", "20 uext 2 -5 0 x", None, None),
            ("sext 0, negated", "20 sext 2 -5 0 x", None, None),
            ("constant mux", "20 output 7 x", Some(5), Some(5)),
            ("constant mux, negated arm", "20 output 8 x", None, None),
            ("constant mux, negated whole", "20 output -7 x", None, None),
            ("free-input mux", "20 output 10 x", None, Some(5)),
            ("free-input mux, negated arm", "20 output 11 x", None, None),
        ];
        for (edge, named, alias, picked) in rows {
            let file = parse(&design(named)).expect("parse");
            assert_eq!(
                resolve_state_alias(&file, "x", true),
                alias,
                "{edge}: value alias"
            );
            assert_eq!(
                resolve_register_behind(&file, "x"),
                picked,
                "{edge}: register"
            );
            // A named output never keeps a negated operand: it is a named `not` (same id).
            assert!(
                !file.lines.iter().any(|l| matches!(
                    &l.node,
                    Node::Output { signal, symbol: Some(_) } if signal.is_negated()
                )),
                "{edge}"
            );
            if named == "20 output -5 x" {
                assert!(
                    matches!(
                        file.lookup(20).map(|l| &l.node),
                        Some(Node::Op { op: Op::Not, args, symbol: Some(x), .. })
                            if args[..] == [Operand(5)] && x == "x"
                    ),
                    "{edge}"
                );
                assert_eq!(named_signal(&file, "x"), Some(Operand(20)), "{edge}");
            }
            let shown = collect_symbols(&file).get(&5).cloned();
            assert_eq!(
                shown.as_deref() == Some("x"),
                alias.is_some(),
                "{edge}: shown as"
            );
            assert_eq!(
                resolve_to_canonical_name(
                    &file,
                    "x",
                    ResolveStrictness::Strict {
                        allow_reset_mux: true
                    }
                )
                .is_some(),
                alias.is_some(),
                "{edge}: canonical name"
            );
        }
    }
}

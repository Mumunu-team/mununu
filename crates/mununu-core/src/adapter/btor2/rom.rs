//! Read-only memories as functions of their address (mununu#1546).
//!
//! Yosys keeps a `case` that is a full table of constants (`case ({st, x}) 3'd0: st <= 2'd0; …`)
//! as a memory with no write port: an array-sorted `state` whose `init` is a chain of constant
//! writes and whose `next` is itself. The bit-blasting engines take no array sort, so a design
//! of three bits with one such `case` was refused, and every question only they answer stayed
//! undecided (whether the assumptions hold an input at one value, whether a `disable iff` is
//! ever false).
//!
//! [`expand_read_only_memories`] replaces each `read` of such a memory by the multiplexer tree
//! of its words over the address bits, and leaves the array out.
//!
//! | the array state | this pass |
//! |---|---|
//! | `next` is the state itself, `init` a chain of constant writes | each read is the tree of its words |
//! | the same, and some addresses are not written | the word at each is a register with no start value that keeps it: unknown, and the same at every read |
//! | the same, with no `init` at all, or `init` from one constant word | the words unknown, or all that constant |
//! | `next` is anything else (a write port), or none (free at every cycle) | left as it is |
//! | an address or a word of the `init` chain is not a constant, or the base of the chain is another memory | left as it is |
//! | reads × words above [`MAX_EXPANDED_WORDS`] | left as it is |
//!
// SOUNDNESS: exact, no direction. The array has the same content at every cycle, so a read is
// the function of its address the tree computes; an address the chain does not write has an
// arbitrary content fixed at the start, which is what a register with no `init` and itself as
// `next` is. Node ids are kept, so a name or a cone taken on the original file stays valid.
// Test: `x1546_a_memory_that_is_never_written_is_a_function_of_its_address` (each case of the
// table against the two-state interpreter of the file as it was).

use std::collections::{BTreeMap, HashMap, HashSet};

use super::ast::{Btor2File, ConstValue, Line, Nid, Node, Op, Operand, Sort};
use super::bit_blast::eval_const_value;
use super::parser::bv_width;

/// The size above which a memory is left alone: the words of one memory times the reads of it.
/// The table of a control `case` is far below it; the substitution boxes of a cipher datapath
/// are above it, and the engines that take arrays keep them.
const MAX_EXPANDED_WORDS: usize = 1024;

/// What one address of the memory holds.
#[derive(Clone)]
enum Word {
    Constant(ConstValue),
    Unknown,
}

/// The content of `state` at every cycle, by address, with the width of the address and the
/// sort of a word; `None` when the memory is not read-only or the chain is not constant.
fn content(file: &Btor2File, state: Nid, reads: usize) -> Option<(Vec<Word>, u32, Nid)> {
    let Node::State { sort, .. } = &file.lookup(state)?.node else {
        return None;
    };
    let Node::Sort {
        sort: Sort::Array { index, element },
    } = &file.lookup(*sort)?.node
    else {
        return None;
    };
    let keeps_itself = file.lines.iter().any(|l| {
        matches!(&l.node, Node::Next { state: s, value, .. } if *s == state && value.0 == state)
    });
    let address = bv_width(file, *index)?;
    bv_width(file, *element)?;
    let words = 1usize.checked_shl(address)?;
    if !keeps_itself || words.checked_mul(reads)? > MAX_EXPANDED_WORDS {
        return None;
    }
    // From the outermost write down: the first one seen for an address is the one that counts.
    let mut written: BTreeMap<usize, ConstValue> = BTreeMap::new();
    let mut rest = Word::Unknown;
    let constant = |o: &Operand| match &file.lookup(o.nid())?.node {
        Node::Const { value, .. } if !o.is_negated() => Some(value.clone()),
        _ => None,
    };
    let mut at = file.lines.iter().find_map(|l| match &l.node {
        Node::Init {
            state: s, value, ..
        } if *s == state => Some(*value),
        _ => None,
    });
    while let Some(value) = at {
        if value.is_negated() {
            return None;
        }
        match &file.lookup(value.nid())?.node {
            Node::Op {
                op: Op::Write,
                args,
                ..
            } if args.len() == 3 => {
                let to = eval_const_value(&constant(&args[1])?, address).ok()?;
                let to = usize::try_from(to.to_u128()?).ok()?;
                written.entry(to).or_insert(constant(&args[2])?);
                at = Some(args[0]);
            }
            // One word at every address.
            Node::Const { value, .. } => {
                rest = Word::Constant(value.clone());
                at = None;
            }
            // The base yosys writes the chain over: an array nothing starts and nothing moves.
            Node::State { .. } => {
                let moved = file.lines.iter().any(|l| {
                    matches!(&l.node, Node::Init { state: s, .. } | Node::Next { state: s, .. }
                        if *s == value.nid())
                });
                if moved {
                    return None;
                }
                at = None;
            }
            _ => return None,
        }
    }
    let words = (0..words)
        .map(|a| {
            written
                .remove(&a)
                .map_or_else(|| rest.clone(), Word::Constant)
        })
        .collect();
    Some((words, address, *element))
}

/// The design of a BTOR2 text for an engine that takes no array sort: the one place every
/// bit-blasting entry reads its model through.
pub(crate) fn parse_for_bit_blast(
    content: &str,
) -> Result<Btor2File, crate::adapter::AdapterError> {
    let file = super::parser::parse(content)?;
    Ok(expand_read_only_memories(&file).unwrap_or(file))
}

/// `file` with every read-only memory expanded (the module's table); `None` when it has none.
pub(crate) fn expand_read_only_memories(file: &Btor2File) -> Option<Btor2File> {
    let mut reads: HashMap<Nid, usize> = HashMap::new();
    for l in &file.lines {
        if let Node::Op {
            op: Op::Read, args, ..
        } = &l.node
            && let Some(memory) = args.first().filter(|a| !a.is_negated())
        {
            *reads.entry(memory.nid()).or_default() += 1;
        }
    }
    let memories: HashMap<Nid, (Vec<Word>, u32, Nid)> = reads
        .iter()
        .filter_map(|(&m, &n)| Some((m, content(file, m, n)?)))
        .collect();
    if memories.is_empty() {
        return None;
    }
    let mut fresh = file.lines.iter().map(|l| l.nid).max()? + 1;
    let mut lines: Vec<Line> = Vec::with_capacity(file.lines.len());
    let mut push = |lines: &mut Vec<Line>, node: Node, immediates: Vec<u32>, at: usize| -> Nid {
        let nid = fresh;
        fresh += 1;
        lines.push(Line {
            nid,
            node,
            immediates,
            source_line: at,
        });
        nid
    };
    let bit = push(
        &mut lines,
        Node::Sort {
            sort: Sort::BitVec { width: 1 },
        },
        Vec::new(),
        0,
    );
    // The register of each unknown word, and the lines that keep it: shared by every read.
    let mut unknown: HashMap<(Nid, usize), Nid> = HashMap::new();
    for l in &file.lines {
        let expanded = match &l.node {
            Node::Op {
                op: Op::Read,
                args,
                sort,
                symbol,
            } if args.len() == 2 => memories
                .get(&args[0].nid())
                .map(|m| (args[0].nid(), m, args[1], *sort, symbol.clone())),
            _ => None,
        };
        let Some((memory, (words, address, element), index, sort, symbol)) = expanded else {
            lines.push(l.clone());
            continue;
        };
        let at = l.source_line;
        let mut constants: HashMap<String, Nid> = HashMap::new();
        let mut level: Vec<Nid> = Vec::with_capacity(words.len());
        for (a, word) in words.iter().enumerate() {
            level.push(match word {
                Word::Constant(value) => {
                    let width = bv_width(file, *element)?;
                    let key = eval_const_value(value, width)
                        .ok()?
                        .to_biguint()
                        .to_string();
                    match constants.get(&key) {
                        Some(n) => *n,
                        None => {
                            let node = Node::Const {
                                sort: *element,
                                value: value.clone(),
                                symbol: None,
                            };
                            let n = push(&mut lines, node, Vec::new(), at);
                            constants.insert(key, n);
                            n
                        }
                    }
                }
                Word::Unknown => match unknown.get(&(memory, a)) {
                    Some(n) => *n,
                    None => {
                        let state = Node::State {
                            sort: *element,
                            symbol: None,
                        };
                        let n = push(&mut lines, state, Vec::new(), at);
                        let next = Node::Next {
                            sort: *element,
                            state: n,
                            value: Operand(n),
                        };
                        push(&mut lines, next, Vec::new(), at);
                        unknown.insert((memory, a), n);
                        n
                    }
                },
            });
        }
        for b in 0..*address {
            let mut select = None;
            let pairs: Vec<(Nid, Nid)> = level.chunks(2).map(|p| (p[0], p[1])).collect();
            level = Vec::with_capacity(pairs.len());
            for (low, high) in pairs {
                if low == high {
                    level.push(low);
                    continue;
                }
                let s = match select {
                    Some(s) => s,
                    None => {
                        let slice = Node::Op {
                            sort: bit,
                            op: Op::Slice,
                            args: vec![index],
                            symbol: None,
                        };
                        *select.insert(push(&mut lines, slice, vec![b, b], at))
                    }
                };
                let mux = Node::Op {
                    sort: *element,
                    op: Op::Ite,
                    args: vec![Operand(s), Operand(high), Operand(low)],
                    symbol: None,
                };
                level.push(push(&mut lines, mux, Vec::new(), at));
            }
        }
        // The read keeps its node id and its name.
        lines.push(Line {
            nid: l.nid,
            node: Node::Op {
                sort,
                op: Op::Uext,
                args: vec![Operand(level[0])],
                symbol,
            },
            immediates: vec![0],
            source_line: at,
        });
    }
    Some(super::fault::rebuild(without_unread_arrays(
        lines,
        file,
        memories.keys().copied().collect(),
    )))
}

/// Why an engine that takes no array sort does not take `file`, in the names of the design;
/// `None` when the file has no memory.
pub(crate) fn memory_in_the_way(file: &Btor2File) -> Option<String> {
    let symbols = super::parser::collect_symbols(file);
    let memories: Vec<Nid> = file
        .lines
        .iter()
        .filter(|l| matches!(&l.node, Node::State { sort, .. } if is_array(file, *sort)))
        .map(|l| l.nid)
        .collect();
    memories.first()?;
    let name = memories
        .iter()
        .find_map(|n| symbols.get(n))
        .map_or_else(String::new, |n| format!(" (`{n}`)"));
    let written = memories.iter().any(|m| {
        file.lines.iter().any(
            |l| matches!(&l.node, Node::Next { state, value, .. } if state == m && value.0 != *m),
        )
    });
    Some(if written {
        format!(
            "what it asks about depends on a memory the design writes{name}, which the exact \
             engine does not take"
        )
    } else {
        format!(
            "what it asks about depends on a memory{name} whose content the exact engine cannot \
             read as a table of at most {MAX_EXPANDED_WORDS} words"
        )
    })
}

fn is_array(file: &Btor2File, sort: Nid) -> bool {
    matches!(
        file.lookup(sort).map(|l| &l.node),
        Some(Node::Sort {
            sort: Sort::Array { .. }
        })
    )
}

/// `lines` without the expanded memories and the array nodes only they read (the chain of
/// writes of the `init`, the array it is written over).
fn without_unread_arrays(
    mut lines: Vec<Line>,
    file: &Btor2File,
    mut expanded: HashSet<Nid>,
) -> Vec<Line> {
    loop {
        let mut read: HashSet<Nid> = HashSet::new();
        for l in &lines {
            if let Node::Op { args, .. } = &l.node {
                read.extend(args.iter().map(|a| a.nid()));
            }
        }
        // The `init` and the `next` of a memory nothing reads any more do not count as readers.
        let gone: HashSet<Nid> = expanded.difference(&read).copied().collect();
        for l in &lines {
            if let Node::Init { state, value, .. } | Node::Next { state, value, .. } = &l.node
                && !gone.contains(state)
            {
                read.extend([*state, value.nid()]);
            }
        }
        let unread: HashSet<Nid> = lines
            .iter()
            .filter(|l| match &l.node {
                Node::State { sort, .. } | Node::Op { sort, .. } => {
                    is_array(file, *sort) && !read.contains(&l.nid)
                }
                _ => false,
            })
            .map(|l| l.nid)
            .collect();
        if unread.is_empty() {
            return lines;
        }
        lines.retain(|l| match &l.node {
            Node::Init { state, .. } | Node::Next { state, .. } => !unread.contains(state),
            _ => !unread.contains(&l.nid),
        });
        expanded.retain(|n| !unread.contains(n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::native_bmc::{SafetyVerdict, decide_bad_safety};
    use crate::adapter::btor2::parser::parse;

    /// `r` samples the word the address `a` selects and `q` the address; `p` holds the last
    /// `r`, and `two` is set from the second sample on. Lines 20 to 59 make the memory 30.
    fn design(memory: &str) -> String {
        format!(
            "1 sort bitvec 1\n2 sort bitvec 2\n3 sort array 2 2\n4 input 2 a\n5 zero 2\n\
             6 one 2\n7 constd 2 2\n8 ones 2\n9 zero 1\n10 one 1\n{memory}\n\
             60 read 2 30 4 word\n61 state 2 r\n62 init 2 61 5\n63 next 2 61 60\n\
             64 state 2 q\n65 init 2 64 5\n66 next 2 64 4\n67 state 1 one\n68 init 1 67 9\n\
             69 next 1 67 10\n70 state 1 two\n71 init 1 70 9\n72 next 1 70 67\n\
             73 state 2 p\n74 init 2 73 5\n75 next 2 73 61\n76 state 2 pq\n77 init 2 76 5\n\
             78 next 2 76 64\n"
        )
    }

    const FULL: &str = "29 state 3\n31 write 3 29 5 6\n32 write 3 31 6 8\n33 write 3 32 7 5\n\
                        34 write 3 33 8 7\n30 state 3 rom\n35 init 3 30 34\n36 next 3 30 30";
    const TWICE: &str = "29 state 3\n31 write 3 29 5 6\n32 write 3 31 6 8\n33 write 3 32 7 5\n\
                         34 write 3 33 8 7\n37 write 3 34 5 8\n30 state 3 rom\n35 init 3 30 37\n\
                         36 next 3 30 30";
    const PARTIAL: &str = "29 state 3\n31 write 3 29 5 6\n32 write 3 31 7 5\n30 state 3 rom\n\
                           35 init 3 30 32\n36 next 3 30 30";
    const NO_INIT: &str = "30 state 3 rom\n36 next 3 30 30";
    const ONE_WORD: &str = "30 state 3 rom\n35 init 3 30 7\n36 next 3 30 30";

    fn exact(model: &str, formula: &str) -> Result<bool, String> {
        use crate::adapter::btor2::symbolic_bitblast::{ExactVerdict, exact_symbolic_verdict};
        let formula = crate::mu_calculus::parser::parse(formula).expect("parses");
        exact_symbolic_verdict(model, &formula).map(|v| matches!(v, ExactVerdict::Holds))
    }

    /// mununu#1546 — the cases of the module's table. Each memory is given with the words it
    /// has by hand (`None`: unknown, and the same at every read); the exact engine, which goes
    /// through the expansion, and the path search over arrays (z3, on the file as it was) say
    /// the same of every address and every word.
    #[test]
    fn x1546_a_memory_that_is_never_written_is_a_function_of_its_address() {
        let cases: [(&str, &str, [Option<u64>; 4]); 5] = [
            ("a full table", FULL, [Some(1), Some(3), Some(0), Some(2)]),
            (
                "an address written twice: the last write counts",
                TWICE,
                [Some(3), Some(3), Some(0), Some(2)],
            ),
            (
                "addresses not written",
                PARTIAL,
                [Some(1), None, Some(0), None],
            ),
            ("no start value", NO_INIT, [None; 4]),
            ("one word everywhere", ONE_WORD, [Some(2); 4]),
        ];
        for (case, memory, words) in cases {
            let model = design(memory);
            for (at, word) in words.iter().enumerate() {
                for value in 0..4u64 {
                    let can = word.is_none_or(|w| w == value);
                    assert_eq!(
                        exact(
                            &model,
                            &format!("mu X. ((one && (q == {at}) && (r == {value})) || <> X)")
                        ),
                        // A start state with the word unknown has one value for it: the
                        // question "on every start, is it reached" is no for an unknown word.
                        Ok(can && word.is_some()),
                        "{case}: reached, address {at}, word {value}"
                    );
                    assert_eq!(
                        exact(
                            &model,
                            &format!("nu X. ((!(one && (q == {at}) && (r == {value}))) && [] X)")
                        ),
                        Ok(!can),
                        "{case}: never, address {at}, word {value}"
                    );
                    let bad = format!(
                        "{model}80 constd 2 {at}\n81 constd 2 {value}\n82 eq 1 4 80\n\
                         83 eq 1 60 81\n84 and 1 82 83\n85 bad 84\n"
                    );
                    let found = decide_bad_safety(&parse(&bad).expect("parses"), 2, Some(5_000));
                    assert_eq!(
                        matches!(found, Ok(SafetyVerdict::Violated { .. })),
                        can,
                        "{case}: the path search, address {at}, word {value}: {found:?}"
                    );
                }
            }
            // Two reads of one address give one word, known or not.
            assert_eq!(
                exact(
                    &model,
                    "nu X. (((!(two && (q == pq))) || (r == p)) && [] X)"
                ),
                Ok(true),
                "{case}: the same word at every read"
            );
            let file = parse(&model).expect("parses");
            let expanded = expand_read_only_memories(&file).expect("a read-only memory");
            assert!(memory_in_the_way(&expanded).is_none(), "{case}");
            assert!(crate::adapter::btor2::parser::check_sorts(&expanded).is_ok());
            assert!(expanded.lookup(60).is_some(), "the read keeps its node id");
        }
    }

    /// The other rows of the table: the memory stays, no engine is told it is a table, and the
    /// reason is in the names of the design.
    #[test]
    fn x1546_a_memory_that_is_not_a_table_of_constants_is_left_as_it_is() {
        let written = "29 input 2 d\n30 state 3 mem\n31 write 3 30 4 29\n36 next 3 30 31";
        let free = "30 state 3 mem";
        let free_word = "29 input 2 d\n28 state 3\n31 write 3 28 5 29\n30 state 3 mem\n\
                         35 init 3 30 31\n36 next 3 30 30";
        let other = "28 state 3 two\n29 next 3 28 28\n31 write 3 28 5 6\n30 state 3 mem\n\
                     35 init 3 30 31\n36 next 3 30 30";
        for (case, memory, says) in [
            (
                "a write port",
                written,
                "a memory the design writes (`mem`)",
            ),
            ("free at every cycle", free, "cannot"),
            ("a word that is an input", free_word, "cannot"),
            ("written over another memory", other, "cannot"),
        ] {
            let model = design(memory);
            let file = parse(&model).expect("parses");
            assert!(expand_read_only_memories(&file).is_none(), "{case}");
            let why = exact(&model, "nu X. ((r != 3) && [] X)").expect_err(case);
            assert!(why.contains(says), "{case}: {why}");
            assert!(!why.contains("NID"), "{case}: {why}");
        }
        // Above the size: 2^11 words.
        let wide = design(FULL)
            .replace("3 sort array 2 2", "3 sort array 11 2\n11 sort bitvec 11")
            .replace("4 input 2 a", "4 input 2 a\n12 uext 11 4 9");
        let wide = wide
            .replace("60 read 2 30 4 word", "60 read 2 30 12 word")
            .replace("write 3 29 5 6", "write 3 29 13 6")
            .replace("write 3 31 6 8", "write 3 31 13 8")
            .replace("write 3 32 7 5", "write 3 32 13 5")
            .replace("write 3 33 8 7", "write 3 33 13 7")
            .replace("5 zero 2\n", "5 zero 2\n13 zero 11\n");
        let file = parse(&wide).expect("parses");
        assert!(expand_read_only_memories(&file).is_none());
    }
}

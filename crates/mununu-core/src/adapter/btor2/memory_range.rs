//! mununu#1338 — an unpacked-array access past the array's end is not storage.
//!
//! yosys keeps an unpacked array (`logic [7:0] mem [0:12]`) as one `$mem_v2` cell and
//! `write_btor` writes it as a BTOR2 array over the index's full width: a 4-bit index makes a
//! 16-slot array for 13 words, a 32-bit `int` index is sliced to the 4 bits the words need. The
//! slots past `SIZE` are then ordinary storage — unconstrained at the start, and a write there is
//! stored and read back — where SystemVerilog says a write past the end is ignored and a read
//! there is `x`. A property such as "after writing 5 at index 13, a read at 13 gives 5" HOLDS on
//! the model and need not on the design: an under-approximation at those reads, the one row of
//! `dynamic-select-past-the-vector` the x reading of mununu#1326 did not reach (the packed-array
//! and part-select shapes of the class read as `x` since then).
//!
//! This pass rewrites the lifted BTOR2 with the `$mem_v2` parameters the lift dumps beside it
//! ([`parse_memory_dump`]): for every memory whose index can name a slot outside
//! `OFFSET .. OFFSET + SIZE`, every `read` of it becomes `ite(in_range, read, free)` with `free`
//! a fresh value at every step (a `state` with no `next`, named like the x reading's cells so the
//! `x-read-as-free` count and the unobservable-cell pass see it), and every `write` to it becomes
//! `ite(in_range, write, array)` — the write is dropped. The range test reads the address the
//! design computes, before the slice `write_btor` takes of it, so an index wider than the array
//! is tested whole (a 32-bit `int` at 13 is past the end, not slot 13 again through the slice).
//!
//! SOUNDNESS: the read is the same over-approximation as the x reading — every run of every
//! implementation is in the model, since the language leaves the value open and the model lets
//! it be anything; the dropped write is exact (the language ignores it). Direction and cases
//! pinned by `x1338_a_memory_access_past_the_array_is_a_free_read_and_a_dropped_write_on_every_frontend`
//! (`adapter/yosys/mod.rs`) and the tests below. A memory whose index cannot leave the array
//! (`SIZE == 2^ABITS`, `OFFSET == 0`) is left exactly as it is.
//!
//! engine: none — a rewrite of the lifted model, before any engine reads it; every engine of the
//! portfolio and every verb sees the same model (the pass runs where the unobservable-cell pass
//! runs: the flattened lift, each per-instance lift, the top shell).

use std::collections::HashMap;

use crate::adapter::btor2::ast::{Btor2File, Nid, Node, Op, Operand, Sort};
use crate::adapter::btor2::parser::bv_width;

/// The note's kind: what the pass did to the memories of this lift.
pub const MEMORY_PAST_THE_END: &str = "memory-past-the-end";

/// One `$mem_v2` of the lifted design, as the lift's `dump t:$mem_v2` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryShape {
    /// The memory's name as the BTOR2 state carries it (`MEMID` without its leading backslash:
    /// `mem`, `u_fifo.mem`).
    pub name: String,
    /// Words the array holds.
    pub size: u64,
    /// The index of the first word.
    pub offset: u64,
    /// Bits of the address the design computes.
    pub abits: u32,
    /// Bits of one word.
    pub width: u32,
}

impl MemoryShape {
    /// Whether the address can name a slot outside the array: the pass guards exactly these.
    pub fn index_can_leave_the_array(&self) -> bool {
        self.offset > 0 || u128::from(self.offset) + u128::from(self.size) < slots_of(self.abits)
    }
}

/// `2^abits` without overflowing for a 64-bit address.
fn slots_of(abits: u32) -> u128 {
    1u128 << abits.min(64)
}

/// What the pass did to one lift's memories. `guarded + exact == memories`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryRangeGuards {
    /// Memories the dump described.
    pub memories: usize,
    /// Memories whose index can leave the array: their ports were guarded.
    pub guarded: usize,
    /// The guarded memories by name (the note's items).
    pub guarded_names: Vec<String>,
    /// Memories whose index cannot leave the array: untouched.
    pub exact: usize,
    /// Reads past the end that are now a free value.
    pub reads: usize,
    /// Writes past the end that are now dropped.
    pub writes: usize,
    /// Bits of the free values the guarded reads introduced (one word per read).
    pub free_bits: u64,
    /// Memories the dump named that the model has no array state for: left as they are, and
    /// said (a shape of the lift this pass does not know; a mununu defect to report).
    pub unmatched: Vec<String>,
}

/// The `$mem_v2` cells of a yosys `dump t:$mem_v2`: one shape per `cell … end` block that
/// carries a `MEMID`. Parameters the block does not name keep yosys's defaults (`OFFSET 0`).
pub fn parse_memory_dump(dump: &str) -> Vec<MemoryShape> {
    let mut shapes = Vec::new();
    let mut current: Option<(Option<String>, u64, u64, u32, u32)> = None;
    for raw in dump.lines() {
        let line = raw.trim();
        if line.starts_with("cell ") {
            current = Some((None, 0, 0, 0, 0));
            continue;
        }
        if line == "end" {
            if let Some((Some(name), size, offset, abits, width)) = current.take() {
                shapes.push(MemoryShape {
                    name,
                    size,
                    offset,
                    abits,
                    width,
                });
            }
            current = None;
            continue;
        }
        let Some(cur) = current.as_mut() else {
            continue;
        };
        let Some(rest) = line.strip_prefix("parameter \\") else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        match key {
            "MEMID" => cur.0 = Some(memid_name(value.trim())),
            "SIZE" => cur.1 = number(value),
            "OFFSET" => cur.2 = number(value),
            "ABITS" => cur.3 = number(value) as u32,
            "WIDTH" => cur.4 = number(value) as u32,
            _ => {}
        }
    }
    shapes
}

/// A dumped integer parameter: `13`, or a sized constant such as `32'00000000000000000000000000001101`.
fn number(value: &str) -> u64 {
    let v = value.trim();
    if let Some((_, bits)) = v.split_once('\'') {
        return u64::from_str_radix(bits.trim_start_matches(['s', 'b']), 2).unwrap_or(0);
    }
    v.parse().unwrap_or(0)
}

/// The BTOR2 symbol of a `MEMID`: the dump writes the RTLIL string with its backslashes
/// doubled and in quotes (`"\\u_fifo.mem"`); `write_btor` names the state by the identifier
/// without its leading backslash (`u_fifo.mem`).
fn memid_name(quoted: &str) -> String {
    let inner = quoted.trim_matches('"').replace("\\\\", "\\");
    inner.trim_start_matches('\\').to_string()
}

/// The pass over one lifted model: the model with every access past the end of a memory guarded,
/// and the tally. `None` when the dump describes no memory the pass has to guard (nothing
/// changed) or the model does not parse (left as it is; the lift's own checks report that).
pub(crate) fn guard_accesses_past_the_end(
    btor2: &str,
    memories: &[MemoryShape],
) -> (String, Option<MemoryRangeGuards>) {
    if memories.is_empty() {
        return (btor2.to_string(), None);
    }
    let Ok(file) = crate::adapter::btor2::parser::parse(btor2) else {
        return (btor2.to_string(), None);
    };
    let mut tally = MemoryRangeGuards {
        memories: memories.len(),
        ..MemoryRangeGuards::default()
    };
    // The array state of each memory to guard, by its symbol.
    let mut to_guard: HashMap<Nid, &MemoryShape> = HashMap::new();
    for m in memories {
        if !m.index_can_leave_the_array() {
            tally.exact += 1;
            continue;
        }
        let state = file.lines.iter().find(|l| {
            matches!(&l.node, Node::State { sort, symbol: Some(s) }
                if s == &m.name && matches!(file.lookup(*sort).map(|l| &l.node), Some(Node::Sort { sort: Sort::Array { .. } })))
        });
        match state {
            Some(l) => {
                to_guard.insert(l.nid, m);
                tally.guarded += 1;
                tally.guarded_names.push(m.name.clone());
            }
            None => tally.unmatched.push(m.name.clone()),
        }
    }
    if to_guard.is_empty() {
        return (btor2.to_string(), Some(tally));
    }
    // Every array-sorted node rooted at a guarded state: the state, a `write` to it, an `ite`
    // between two such arrays (a write-enable mux, as `write_btor` makes one).
    let mut root: HashMap<Nid, Nid> = to_guard.keys().map(|&n| (n, n)).collect();
    for l in &file.lines {
        if let Node::Op { op, args, .. } = &l.node {
            let rooted = match op {
                Op::Write => args.first().and_then(|a| root.get(&a.nid()).copied()),
                Op::Ite => match (args.get(1), args.get(2)) {
                    (Some(t), Some(e)) => match (root.get(&t.nid()), root.get(&e.nid())) {
                        (Some(a), Some(b)) if a == b => Some(*a),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            if let Some(r) = rooted {
                root.insert(l.nid, r);
            }
        }
    }
    let mut rewriter = Rewriter::new(&file);
    let mut out = String::with_capacity(btor2.len() + 512);
    for raw in btor2.lines() {
        let nid = raw
            .split_whitespace()
            .next()
            .and_then(|t| t.parse::<Nid>().ok());
        let access = nid
            .and_then(|n| file.lookup(n))
            .and_then(|l| match &l.node {
                Node::Op {
                    op,
                    args,
                    sort,
                    symbol,
                } if matches!(op, Op::Read | Op::Write) && args.len() >= 2 => {
                    let mem = root.get(&args[0].nid()).and_then(|r| to_guard.get(r))?;
                    Some((l.nid, *op, *sort, args.clone(), symbol.clone(), *mem))
                }
                _ => None,
            });
        match access {
            Some((nid, op, sort, args, symbol, mem)) => {
                rewriter.guard(&mut out, nid, op, sort, &args, symbol.as_deref(), mem, raw);
                match op {
                    Op::Read => {
                        tally.reads += 1;
                        tally.free_bits += u64::from(mem.width);
                    }
                    _ => tally.writes += 1,
                }
            }
            None => {
                out.push_str(raw);
                out.push('\n');
            }
        }
    }
    (out, Some(tally))
}

/// Mints the nodes of the guards: fresh ids past the model's last, one bit-vector sort per
/// width (the model's own when it has one), one range test per `(memory, address)`, one free
/// value per guarded read, named `mununu_x_<n>` after the x reading's cells.
struct Rewriter<'a> {
    file: &'a Btor2File,
    next_nid: Nid,
    next_x: u64,
    /// A bit-vector sort of each width: the model's, or one this pass added.
    sorts: HashMap<u32, Nid>,
    /// The range test of `(memory state, address node)`, once it is emitted.
    conditions: HashMap<(Nid, Nid), Nid>,
}

impl<'a> Rewriter<'a> {
    fn new(file: &'a Btor2File) -> Self {
        let next_nid = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
        let next_x = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::State {
                    symbol: Some(s), ..
                }
                | Node::Input {
                    symbol: Some(s), ..
                } => s
                    .strip_prefix(crate::adapter::yosys::X_STATE_PREFIX)
                    .and_then(|n| n.parse::<u64>().ok()),
                _ => None,
            })
            .max()
            .map_or(1, |n| n + 1);
        let sorts = file
            .lines
            .iter()
            .filter_map(|l| match &l.node {
                Node::Sort {
                    sort: Sort::BitVec { width },
                } => Some((*width, l.nid)),
                _ => None,
            })
            .collect();
        Self {
            file,
            next_nid,
            next_x,
            sorts,
            conditions: HashMap::new(),
        }
    }

    fn fresh(&mut self) -> Nid {
        let n = self.next_nid;
        self.next_nid += 1;
        n
    }

    fn sort(&mut self, out: &mut String, width: u32) -> Nid {
        if let Some(&n) = self.sorts.get(&width) {
            return n;
        }
        let n = self.fresh();
        out.push_str(&format!("{n} sort bitvec {width}\n"));
        self.sorts.insert(width, n);
        n
    }

    /// The width of a bit-vector node.
    fn width_of(&self, nid: Nid) -> Option<u32> {
        let sort = match &self.file.lookup(nid)?.node {
            Node::Input { sort, .. }
            | Node::State { sort, .. }
            | Node::Const { sort, .. }
            | Node::Op { sort, .. } => sort,
            _ => return None,
        };
        bv_width(self.file, *sort)
    }

    /// The address the design computes: the operand itself, or the node a `slice … <w-1> 0`
    /// of it cut down to the array's index width (`write_btor`'s truncation).
    fn whole_address(&self, address: Operand) -> Nid {
        if address.is_negated() {
            return address.nid();
        }
        match self
            .file
            .lookup(address.nid())
            .map(|l| (&l.node, &l.immediates))
        {
            Some((
                Node::Op {
                    op: Op::Slice,
                    args,
                    ..
                },
                imm,
            )) if imm.len() == 2 && imm[1] == 0 && args.len() == 1 && !args[0].is_negated() => {
                args[0].nid()
            }
            _ => address.nid(),
        }
    }

    /// The range test `OFFSET <= address < OFFSET + SIZE` over the whole address, as a 1-bit
    /// node; `None` when the address's width is unknown (the access is then left as it is).
    fn in_range(
        &mut self,
        out: &mut String,
        state: Nid,
        address: Operand,
        mem: &MemoryShape,
    ) -> Option<Nid> {
        let addr = self.whole_address(address);
        if let Some(&c) = self.conditions.get(&(state, addr)) {
            return Some(c);
        }
        let width = self.width_of(addr)?;
        let addr_sort = self.sort(out, width);
        let bool_sort = self.sort(out, 1);
        let end = u128::from(mem.offset) + u128::from(mem.size);
        let mut tests: Vec<Nid> = Vec::new();
        if mem.offset > 0 {
            let lo = self.fresh();
            out.push_str(&format!("{lo} constd {addr_sort} {}\n", mem.offset));
            let ge = self.fresh();
            out.push_str(&format!("{ge} ugte {bool_sort} {addr} {lo}\n"));
            tests.push(ge);
        }
        if end < slots_of(width) {
            let hi = self.fresh();
            out.push_str(&format!("{hi} constd {addr_sort} {end}\n"));
            let lt = self.fresh();
            out.push_str(&format!("{lt} ult {bool_sort} {addr} {hi}\n"));
            tests.push(lt);
        }
        let cond = match tests.as_slice() {
            [] => {
                // The whole address cannot leave the array (the dump's `ABITS` was wider than
                // the address the model carries): nothing to guard at this access.
                let one = self.fresh();
                out.push_str(&format!("{one} one {bool_sort}\n"));
                one
            }
            [c] => *c,
            [a, b] => {
                let both = self.fresh();
                out.push_str(&format!("{both} and {bool_sort} {a} {b}\n"));
                both
            }
            _ => unreachable!("at most two bounds"),
        };
        self.conditions.insert((state, addr), cond);
        Some(cond)
    }

    /// Emits the guarded form of the access at `nid` in place of its line `raw`.
    #[allow(clippy::too_many_arguments)]
    fn guard(
        &mut self,
        out: &mut String,
        nid: Nid,
        op: Op,
        sort: Nid,
        args: &[Operand],
        symbol: Option<&str>,
        mem: &MemoryShape,
        raw: &str,
    ) {
        let state = args[0];
        let Some(cond) = self.in_range(out, state.nid(), args[1], mem) else {
            out.push_str(raw);
            out.push('\n');
            return;
        };
        let inner = self.fresh();
        let operands: Vec<String> = args.iter().map(|a| a.0.to_string()).collect();
        out.push_str(&format!(
            "{inner} {} {sort} {}\n",
            op.keyword(),
            operands.join(" ")
        ));
        let name = symbol.map_or(String::new(), |s| format!(" {s}"));
        match op {
            Op::Read => {
                let free = self.fresh();
                let x = self.next_x;
                self.next_x += 1;
                out.push_str(&format!(
                    "{free} state {sort} {}{x}\n",
                    crate::adapter::yosys::X_STATE_PREFIX
                ));
                out.push_str(&format!(
                    "{nid} ite {sort} {cond} {inner} {free}{name} ; mununu#1338: a read of `{}` past its {} word(s) at {} is a free value\n",
                    mem.name, mem.size, mem.offset
                ));
            }
            _ => {
                out.push_str(&format!(
                    "{nid} ite {sort} {cond} {inner} {}{name} ; mununu#1338: a write to `{}` past its {} word(s) at {} is dropped\n",
                    state.0, mem.name, mem.size, mem.offset
                ));
            }
        }
    }
}

/// The `memory-past-the-end` note (Info): what the pass guarded, and what it could not match.
/// `None` when no memory was guarded and every one the dump named was found.
pub(crate) fn note(
    g: &MemoryRangeGuards,
) -> Option<crate::adapter::slang::verify_auto::VerificationNote> {
    use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
    if g.guarded == 0 && g.unmatched.is_empty() {
        return None;
    }
    let mut summary = format!(
        "{} memory(ies) whose index can name a slot past the array: {} read(s) past the end are a free value ({} bit(s)), {} write(s) past the end are dropped",
        g.guarded, g.reads, g.free_bits, g.writes
    );
    if !g.unmatched.is_empty() {
        summary.push_str(&format!(
            "; {} memory(ies) the lift described have no array in the model and were left as they are: {}",
            g.unmatched.len(),
            g.unmatched.join(", ")
        ));
    }
    let mut detail = String::from(
        "An unpacked array is lifted as a BTOR2 array over the index's full width, so the slots \
         past its last word were ordinary storage: unconstrained at the start, and a write there \
         was stored and read back. SystemVerilog ignores a write past the end and reads `x` \
         there. The model now drops such a write and reads a fresh free value, counted among \
         the `x` constants (`x-read-as-free`); a verdict that needs a particular value at such a \
         read says so on its row. A memory whose index cannot leave the array is untouched.",
    );
    if !g.unmatched.is_empty() {
        detail.push_str(
            " A memory the lift described but the model has no array for is a shape of the lift \
             this pass does not know: a mununu defect (please report it with the design).",
        );
    }
    Some(VerificationNote {
        kind: MEMORY_PAST_THE_END.to_string(),
        level: if g.unmatched.is_empty() {
            NoteLevel::Info
        } else {
            NoteLevel::ScopeCaveat
        },
        summary,
        detail,
        items: g.guarded_names.clone(),
        property: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::btor2::emit::emit_btor2_for_subprocess;
    use crate::adapter::btor2::parser::parse;

    /// `logic [7:0] mem [0:12]` on a 4-bit index, as yosys 0.71 (read_slang) writes it.
    const THIRTEEN_WORDS: &str = "\
1 sort bitvec 8
2 input 1 wd
3 sort bitvec 1
4 input 3 we
5 sort bitvec 4
6 input 5 idx
7 input 3 clk
8 sort array 5 1
9 state 8 mem
10 read 1 9 6
11 output 10 rd
12 const 1 00000000
13 const 1 11111111
14 const 3 0
15 const 3 1
16 ite 3 4 15 14
17 ite 1 16 13 12
18 read 1 9 6
19 not 1 17
20 and 1 18 19
21 and 1 2 17
22 or 1 21 20
23 write 8 9 6 22
24 redor 3 17
25 ite 8 24 23 9
26 next 8 9 25 mem
";

    /// The same array on an `int` index: `write_btor` slices the address to the four bits the
    /// words need (`11 slice 8 6 3 0`).
    const INT_INDEX: &str = "\
1 sort bitvec 8
2 input 1 wd
3 sort bitvec 1
4 input 3 we
5 sort bitvec 32
6 input 5 idx
7 input 3 clk
8 sort bitvec 4
9 sort array 8 1
10 state 9 mem
11 slice 8 6 3 0
12 read 1 10 11
13 output 12 rd
14 const 1 00000000
15 const 1 11111111
16 const 3 0
17 const 3 1
18 ite 3 4 17 16
19 ite 1 18 15 14
20 read 1 10 11
21 not 1 19
22 and 1 20 21
23 and 1 2 19
24 or 1 23 22
25 write 9 10 11 24
26 redor 3 19
27 ite 9 26 25 10
28 next 9 10 27 mem
";

    const DUMP: &str = "

  attribute \\hdlname \"mem\"
  attribute \\src \"umem.sv:2.15\"
  cell $mem_v2 $pub@1060  # \\mem
    parameter \\MEMID \"\\\\mem\"
    parameter \\WIDTH 8
    parameter \\OFFSET 0
    parameter \\SIZE 13
    parameter \\ABITS 4
    parameter \\RD_PORTS 1
    parameter \\RD_CLK_ENABLE 1'0
    parameter \\INIT 104'x
    connect \\RD_ADDR $pub@1056  # \\RD_ADDR \\idx
  end
";

    fn shape(size: u64, offset: u64, abits: u32) -> MemoryShape {
        MemoryShape {
            name: "mem".into(),
            size,
            offset,
            abits,
            width: 8,
        }
    }

    /// The rows of the class, as the dump describes them: which the pass guards.
    #[test]
    fn x1338_a_memory_is_guarded_exactly_when_its_index_can_leave_the_array() {
        let cases: [(&str, MemoryShape, bool); 5] = [
            ("13 words on 4 bits", shape(13, 0, 4), true),
            ("13 words at 3 on 4 bits", shape(13, 3, 4), true),
            ("16 words on 5 bits", shape(16, 0, 5), true),
            ("13 words on 32 bits", shape(13, 0, 32), true),
            ("16 words on 4 bits", shape(16, 0, 4), false),
        ];
        for (what, m, guarded) in cases {
            assert_eq!(m.index_can_leave_the_array(), guarded, "{what}");
        }
    }

    #[test]
    fn x1338_the_dump_of_a_mem_v2_cell_is_read_into_its_shape() {
        let shapes = parse_memory_dump(DUMP);
        assert_eq!(shapes, vec![shape(13, 0, 4)]);
        let hier = DUMP.replace("\"\\\\mem\"", "\"\\\\u_leaf.mem\"");
        assert_eq!(parse_memory_dump(&hier)[0].name, "u_leaf.mem");
        assert!(parse_memory_dump("").is_empty());
    }

    /// The thirteen-word array: both reads become `ite(idx < 13, read, free)`, the write
    /// `ite(idx < 13, write, mem)`; the model parses, re-emits for a subprocess, keeps every
    /// other line, and the two free values are named like the x reading's cells.
    #[test]
    fn x1338_reads_past_the_end_are_free_and_writes_are_dropped() {
        let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(13, 0, 4)]);
        let tally = tally.expect("a memory was guarded");
        assert_eq!(
            tally,
            MemoryRangeGuards {
                memories: 1,
                guarded: 1,
                guarded_names: vec!["mem".into()],
                exact: 0,
                reads: 2,
                writes: 1,
                free_bits: 16,
                unmatched: vec![],
            }
        );
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let _ = emit_btor2_for_subprocess(&file);
        // Node 10 (`rd`) and node 18 are reads: each is now an `ite` on a 1-bit range test over
        // the address, between the original read and a free value.
        for read in [10, 18] {
            let Some(Node::Op {
                op: Op::Ite, args, ..
            }) = file.lookup(read).map(|l| &l.node)
            else {
                panic!("node {read} is not an ite:\n{out}");
            };
            let Some(Node::Op {
                op: Op::Read,
                args: inner,
                ..
            }) = file.lookup(args[1].nid()).map(|l| &l.node)
            else {
                panic!("node {read}'s then-branch is not the read:\n{out}");
            };
            assert_eq!(
                inner[1].nid(),
                6,
                "the read's address is the design's index"
            );
            let Some(Node::State {
                symbol: Some(name), ..
            }) = file.lookup(args[2].nid()).map(|l| &l.node)
            else {
                panic!("node {read}'s else-branch is not a free state:\n{out}");
            };
            assert!(
                crate::adapter::lift_decisions::is_x_constant_name(name),
                "{name} is not named like an x cell"
            );
        }
        // Node 23 is the write: `ite(in_range, write, mem)`.
        let Some(Node::Op {
            op: Op::Ite, args, ..
        }) = file.lookup(23).map(|l| &l.node)
        else {
            panic!("node 23 is not an ite:\n{out}");
        };
        assert!(matches!(
            file.lookup(args[1].nid()).map(|l| &l.node),
            Some(Node::Op { op: Op::Write, .. })
        ));
        assert_eq!(args[2].nid(), 9, "the else-branch is the array unchanged");
        // One range test serves the three accesses (one memory, one address).
        let ult = file
            .lines
            .iter()
            .filter(|l| matches!(l.node, Node::Op { op: Op::Ult, .. }))
            .count();
        assert_eq!(ult, 1, "one range test for the one address:\n{out}");
        assert!(
            !file
                .lines
                .iter()
                .any(|l| matches!(l.node, Node::Op { op: Op::Ugte, .. })),
            "no lower bound for an array at offset 0"
        );
        // Every line of the original but the three accesses is still there, verbatim.
        for line in THIRTEEN_WORDS.lines() {
            let nid: Nid = line.split_whitespace().next().unwrap().parse().unwrap();
            if ![10, 18, 23].contains(&nid) {
                assert!(out.contains(&format!("{line}\n")), "lost: {line}");
            }
        }
        // The x count sees the two free values.
        let x = crate::adapter::lift_decisions::x_constants(&out).expect("x constants");
        assert_eq!((x.count, x.bits), (2, 16));
    }

    /// An `int` index: the range test is over the whole 32-bit address, not the 4-bit slice, so
    /// index 13 is past the end and index 16 does not alias slot 0.
    #[test]
    fn x1338_the_range_test_reads_the_address_before_the_slice() {
        let (out, tally) = guard_accesses_past_the_end(INT_INDEX, &[shape(13, 0, 32)]);
        assert_eq!(tally.map(|t| (t.reads, t.writes)), Some((2, 1)));
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let ult = file
            .lines
            .iter()
            .find(|l| matches!(l.node, Node::Op { op: Op::Ult, .. }))
            .expect("a range test");
        let Node::Op { args, .. } = &ult.node else {
            unreachable!()
        };
        assert_eq!(args[0].nid(), 6, "the test reads the 32-bit index:\n{out}");
        let Some(Node::Const {
            sort,
            value: crate::adapter::btor2::ast::ConstValue::Dec(13),
        }) = file.lookup(args[1].nid()).map(|l| &l.node)
        else {
            panic!("the bound is not the decimal 13:\n{out}");
        };
        assert_eq!(bv_width(&file, *sort), Some(32));
    }

    /// An array at an offset: both bounds; one at offset 3 of 13 words on 4 bits has no upper
    /// bound to test (3 + 13 = 16 = 2^4).
    #[test]
    fn x1338_an_array_at_an_offset_tests_its_lower_bound() {
        let (out, _) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(13, 3, 4)]);
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let ops = |op: Op| {
            file.lines
                .iter()
                .filter(|l| matches!(&l.node, Node::Op { op: o, .. } if *o == op))
                .count()
        };
        assert_eq!((ops(Op::Ugte), ops(Op::Ult)), (1, 0), "{out}");
        let (out, _) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(10, 3, 4)]);
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let ops = |op: Op| {
            file.lines
                .iter()
                .filter(|l| matches!(&l.node, Node::Op { op: o, .. } if *o == op))
                .count()
        };
        assert_eq!(
            (ops(Op::Ugte), ops(Op::Ult), ops(Op::And)),
            (1, 1, 3),
            "{out}"
        );
    }

    /// A memory whose index cannot leave the array, and a dump naming no memory: the model is
    /// returned as it is.
    #[test]
    fn x1338_an_exact_memory_and_an_empty_dump_leave_the_model_alone() {
        let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(16, 0, 4)]);
        assert_eq!(out, THIRTEEN_WORDS);
        let tally = tally.expect("a tally");
        assert_eq!((tally.memories, tally.exact, tally.guarded), (1, 1, 0));
        assert!(note(&tally).is_none());
        let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[]);
        assert_eq!(out, THIRTEEN_WORDS);
        assert!(tally.is_none());
    }

    /// A memory the dump names and the model has no array for is said, not guessed at.
    #[test]
    fn x1338_a_memory_without_an_array_in_the_model_is_reported_not_guessed() {
        let other = MemoryShape {
            name: "fifo.storage".into(),
            ..shape(13, 0, 4)
        };
        let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[other]);
        assert_eq!(out, THIRTEEN_WORDS);
        let tally = tally.expect("a tally");
        assert_eq!(tally.unmatched, vec!["fifo.storage".to_string()]);
        let n = note(&tally).expect("a note");
        assert_eq!(n.kind, MEMORY_PAST_THE_END);
        assert!(n.summary.contains("fifo.storage"), "{}", n.summary);
        assert!(n.detail.contains("please report"), "{}", n.detail);
    }

    /// The note says what changed and what a reader does with it.
    #[test]
    fn x1338_the_note_counts_what_the_pass_did() {
        let (_, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(13, 0, 4)]);
        let n = note(&tally.unwrap()).expect("a note");
        assert_eq!(n.kind, MEMORY_PAST_THE_END);
        assert!(
            n.summary.contains("2 read(s)") && n.summary.contains("1 write(s)"),
            "{}",
            n.summary
        );
        assert!(n.detail.contains("x-read-as-free"), "{}", n.detail);
    }
}

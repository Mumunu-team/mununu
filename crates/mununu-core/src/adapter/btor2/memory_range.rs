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
//! It also puts the initial words of an array whose range does not start at 0 where the design
//! reads them ([`place_initial_words`], mununu#1554).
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
    /// The same index, signed: negative for `mem [-4:8]`, a shape the guards do not read
    /// (`unreadable`) and whose initial words are still placed. `None` when the dump's `OFFSET`
    /// is not a number.
    pub first_index: Option<i64>,
    /// Bits of the address the design computes.
    pub abits: u32,
    /// Bits of one word.
    pub width: u32,
    /// Why the pass cannot read this memory's shape (a negative `OFFSET`, a parameter missing or
    /// not a number): the memory is then left as it is and named in the note, never guarded on
    /// a guessed shape — a guessed `SIZE` of 0 would drop every write the design performs.
    pub unreadable: Option<String>,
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
    /// Memories whose shape the dump gives in a form the pass does not read (a negative
    /// `OFFSET`, a parameter that is not a number), each with the reason: left as they are,
    /// and said.
    #[serde(default)]
    pub unread: Vec<String>,
    /// Memories whose range does not start at 0 and whose initial contents the pass could not
    /// read, each with the reason: the words may sit at the wrong indices, and it is said
    /// (mununu#1554).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_words_unread: Vec<String>,
}

/// The `$mem_v2` cells of a yosys `dump t:$mem_v2`: one shape per `cell … end` block that
/// carries a `MEMID`. Parameters the block does not name keep yosys's defaults (`OFFSET 0`).
pub fn parse_memory_dump(dump: &str) -> Vec<MemoryShape> {
    #[derive(Default)]
    struct Cell {
        name: Option<String>,
        size: Option<Option<u64>>,
        offset: Option<Option<i64>>,
        abits: Option<Option<u64>>,
        width: Option<Option<u64>>,
    }
    let mut shapes = Vec::new();
    let mut current: Option<Cell> = None;
    for raw in dump.lines() {
        let line = raw.trim();
        if line.starts_with("cell ") {
            current = Some(Cell::default());
            continue;
        }
        if line == "end" {
            if let Some(Cell {
                name: Some(name),
                size,
                offset,
                abits,
                width,
            }) = current.take()
            {
                shapes.push(shape_of(name, size, offset, abits, width));
            }
            current = None;
            continue;
        }
        let Some(cur) = current.as_mut() else {
            continue;
        };
        // `parameter signed \OFFSET …` as well as `parameter \OFFSET …`.
        let Some(rest) = line
            .strip_prefix("parameter ")
            .map(|r| r.strip_prefix("signed ").unwrap_or(r))
            .and_then(|r| r.strip_prefix('\\'))
        else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        match key {
            "MEMID" => cur.name = Some(memid_name(value.trim())),
            "SIZE" => cur.size = Some(unsigned(value)),
            "OFFSET" => cur.offset = Some(signed(value)),
            "ABITS" => cur.abits = Some(unsigned(value)),
            "WIDTH" => cur.width = Some(unsigned(value)),
            _ => {}
        }
    }
    shapes
}

/// One dumped cell's shape, or the reason it cannot be read. `OFFSET` absent is yosys's
/// default 0; every other parameter must be there and be a number.
fn shape_of(
    name: String,
    size: Option<Option<u64>>,
    offset: Option<Option<i64>>,
    abits: Option<Option<u64>>,
    width: Option<Option<u64>>,
) -> MemoryShape {
    let mut problems: Vec<String> = Vec::new();
    let mut need = |what: &str, v: Option<Option<u64>>| -> u64 {
        match v {
            Some(Some(n)) => n,
            Some(None) => {
                problems.push(format!("its {what} is not a number"));
                0
            }
            None => {
                problems.push(format!("the dump gives no {what}"));
                0
            }
        }
    };
    let size = need("SIZE", size);
    let abits = need("ABITS", abits);
    let width = need("WIDTH", width);
    let first_index = offset.unwrap_or(Some(0));
    let offset = match offset {
        None => 0,
        Some(Some(o)) if o >= 0 => o as u64,
        Some(Some(o)) => {
            problems.push(format!("its first index is negative ({o})"));
            0
        }
        Some(None) => {
            problems.push("its OFFSET is not a number".to_string());
            0
        }
    };
    if abits > 64 || width > u64::from(u32::MAX) {
        problems.push(format!(
            "its ABITS {abits} or WIDTH {width} is out of the range the pass reads"
        ));
    }
    MemoryShape {
        name,
        size,
        offset,
        first_index,
        abits: abits.min(64) as u32,
        width: width.min(u64::from(u32::MAX)) as u32,
        unreadable: (!problems.is_empty()).then(|| problems.join(", ")),
    }
}

/// A dumped integer parameter read unsigned: `13`, or a sized constant such as
/// `32'00000000000000000000000000001101`. `None` when it is neither (an `x` bit, text).
fn unsigned(value: &str) -> Option<u64> {
    let v = value.trim();
    match v.split_once('\'') {
        Some((_, bits)) => u64::from_str_radix(bits.trim_start_matches(['s', 'b']), 2).ok(),
        None => v.parse().ok(),
    }
}

/// `OFFSET`, read as the signed 32-bit integer yosys stores: `32'11111111111111111111111111111100`
/// is -4 (`mem [-4:8]`), not 4294967292. A plain decimal is read as written.
fn signed(value: &str) -> Option<i64> {
    let v = value.trim();
    match v.split_once('\'') {
        Some((width, bits)) => {
            let bits = bits.trim_start_matches(['s', 'b']);
            let n = u64::from_str_radix(bits, 2).ok()?;
            let w: u32 = width.trim().parse().ok().filter(|w| (1..=63).contains(w))?;
            if (n >> (w - 1)) & 1 == 1 {
                Some(n as i64 - (1i64 << w))
            } else {
                Some(n as i64)
            }
        }
        None => v.parse().ok(),
    }
}

/// The BTOR2 symbol of a `MEMID`: the dump writes the RTLIL string with its backslashes
/// doubled and in quotes (`"\\u_fifo.mem"`); `write_btor` names the state by the identifier
/// without its leading backslash (`u_fifo.mem`).
fn memid_name(quoted: &str) -> String {
    let inner = quoted.trim_matches('"').replace("\\\\", "\\");
    inner.trim_start_matches('\\').to_string()
}

/// The array state of memory `m` in the model, by its symbol.
fn array_state_of(file: &Btor2File, m: &MemoryShape) -> Option<(Nid, Nid)> {
    file.lines.iter().find_map(|l| match &l.node {
        Node::State {
            sort,
            symbol: Some(s),
        } if s == &m.name => match &file.lookup(*sort)?.node {
            Node::Sort {
                sort: Sort::Array { index, .. },
            } => Some((l.nid, *index)),
            _ => None,
        },
        _ => None,
    })
}

/// mununu#1554 — the initial words of an array whose range does not start at 0, at the
/// addresses the design reads them from.
///
/// yosys keeps the contents an `initial` block gives a memory as a list whose word `k` is the
/// array's `OFFSET + k`. `write_btor` writes word `k` at address `k`, while every read and write
/// port uses the index the design computes, truncated to the array's index width. So on
/// `logic m [1:4]` the word of index 3 was at address 2, and a property over the table was
/// decided on contents one place off. Every address of the chain of `write`s under the
/// memory's `init` moves by `OFFSET`, modulo the array's index width — the truncation the ports
/// have, so a negative first index moves the same way.
///
/// SOUNDNESS: exact. The word at the address of index `i` is the one the design gives `m[i]`,
/// for every range (ascending, descending, a first index that is negative or past the slots).
/// Pinned by `x1554_the_initial_words_of_an_array_are_where_the_design_reads_them` (both front
/// ends, every word of every range read back) and the unit test
/// `x1554_every_initial_address_moves_by_the_first_index` below.
///
/// Returns the model and the memories whose initial contents it could not read, each with its
/// reason.
fn place_initial_words(btor2: &str, memories: &[MemoryShape]) -> (String, Vec<String>) {
    let mut unread = Vec::new();
    // `OFFSET` 0 needs nothing; an unreadable or ambiguous one is named by the caller.
    let moved: Vec<(&MemoryShape, i64)> = memories
        .iter()
        .filter(|m| memories.iter().filter(|o| o.name == m.name).count() == 1)
        .filter_map(|m| m.first_index.filter(|&o| o != 0).map(|o| (m, o)))
        .collect();
    if moved.is_empty() {
        return (btor2.to_string(), unread);
    }
    let Ok(file) = crate::adapter::btor2::parser::parse(btor2) else {
        return (btor2.to_string(), unread);
    };
    // The address each `write` of an initial chain gets: `(index sort, address)`.
    let mut addresses: HashMap<Nid, (Nid, u128)> = HashMap::new();
    for (m, first) in moved {
        let Some((state, index_sort)) = array_state_of(&file, m) else {
            continue; // `unmatched`: the caller says so.
        };
        let Some(value) = file.lines.iter().find_map(|l| match &l.node {
            Node::Init {
                state: s, value, ..
            } if *s == state => Some(value.nid()),
            _ => None,
        }) else {
            continue; // No initial contents.
        };
        match initial_chain(&file, value, index_sort, first) {
            // Empty for one value in every word (`init` with a constant): the same anywhere.
            Ok(chain) => addresses.extend(chain.into_iter().map(|(n, a)| (n, (index_sort, a)))),
            Err(why) => unread.push(format!("{} ({why})", m.name)),
        }
    }
    if addresses.is_empty() {
        return (btor2.to_string(), unread);
    }
    let mut next = file.lines.iter().map(|l| l.nid).max().unwrap_or(0) + 1;
    let mut out = String::with_capacity(btor2.len() + 32 * addresses.len());
    for raw in btor2.lines() {
        let line = raw
            .split_whitespace()
            .next()
            .and_then(|t| t.parse::<Nid>().ok())
            .and_then(|n| file.lookup(n));
        if let Some(l) = line
            && let Some((index_sort, address)) = addresses.get(&l.nid)
            && let Node::Op { sort, args, .. } = &l.node
        {
            // A constant of its own: the one the line names is shared with the design's logic.
            out.push_str(&format!(
                "{next} constd {index_sort} {address}\n{} write {sort} {} {next} {} ; mununu#1554: an initial word at its own index\n",
                l.nid, args[0].0, args[2].0
            ));
            next += 1;
        } else {
            out.push_str(raw);
            out.push('\n');
        }
    }
    (out, unread)
}

/// The `write`s of the chain that builds an initial array, each with its address moved by
/// `first` modulo the index width. Empty when the array starts at one value for every word.
fn initial_chain(
    file: &Btor2File,
    value: Nid,
    index_sort: Nid,
    first: i64,
) -> Result<Vec<(Nid, u128)>, String> {
    let width = bv_width(file, index_sort)
        .filter(|w| (1..=64).contains(w))
        .ok_or("the width of its index is not one the pass reads")?;
    let slots = 1i128 << width;
    let mut chain = Vec::new();
    let mut at = value;
    loop {
        match file.lookup(at).map(|l| &l.node) {
            Some(Node::Op {
                op: Op::Write,
                args,
                ..
            }) if args.len() == 3 => {
                let address = match file.lookup(args[1].nid()).map(|l| &l.node) {
                    Some(Node::Const { value, .. }) if args[1].0 > 0 => {
                        crate::adapter::btor2::bit_blast::eval_const_value(value, width)?
                            .to_u128()
                            .ok_or("an initial word's address is too wide to read")?
                    }
                    _ => {
                        return Err(
                            "an initial word is at an address that is not a constant".into()
                        );
                    }
                };
                let moved = (address as i128 + i128::from(first)).rem_euclid(slots);
                chain.push((at, moved as u128));
                at = args[0].nid();
            }
            Some(Node::State { .. } | Node::Const { .. }) => return Ok(chain),
            _ => return Err("its initial contents are not a list of words".into()),
        }
    }
}

/// The initial words of memory `name` in a lifted model, as `(address, data)`, for a test that
/// reads them back through the real lift.
#[cfg(test)]
pub(crate) fn initial_words_of(btor2: &str, name: &str) -> Vec<(u128, u128)> {
    let file = crate::adapter::btor2::parser::parse(btor2)
        .unwrap_or_else(|e| panic!("{}\n{btor2}", e.message));
    let (state, sort, value) = file
        .lines
        .iter()
        .find_map(|l| match &l.node {
            Node::Init { state, sort, value } => match &file.lookup(*state)?.node {
                Node::State {
                    symbol: Some(s), ..
                } if s == name => Some((*state, *sort, value.nid())),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("no initial contents for `{name}`:\n{btor2}"));
    let Some(Node::Sort {
        sort: Sort::Array { index, element },
    }) = file.lookup(sort).map(|l| &l.node)
    else {
        panic!("state {state} is not an array");
    };
    let width = bv_width(&file, *element).expect("the element width");
    initial_chain(&file, value, *index, 0)
        .expect("a list of words")
        .into_iter()
        .map(|(write, address)| {
            let Some(Node::Op { args, .. }) = file.lookup(write).map(|l| &l.node) else {
                panic!("{write} is not a write");
            };
            let Some(Node::Const { value, .. }) = file.lookup(args[2].nid()).map(|l| &l.node)
            else {
                panic!("the word of {write} is not a constant");
            };
            let word = crate::adapter::btor2::bit_blast::eval_const_value(value, width)
                .expect("a constant");
            (address, word.to_u128().expect("a narrow word"))
        })
        .collect()
}

/// The pass over one lifted model: its arrays' initial words at their own indices
/// ([`place_initial_words`]), then the model with every access past the end of a memory guarded,
/// and the tally. `None` when the dump describes no memory the pass has to guard (nothing
/// changed) or the model does not parse (left as it is; the lift's own checks report that).
pub(crate) fn guard_accesses_past_the_end(
    btor2: &str,
    memories: &[MemoryShape],
) -> (String, Option<MemoryRangeGuards>) {
    if memories.is_empty() {
        return (btor2.to_string(), None);
    }
    let (btor2, initial_words_unread) = place_initial_words(btor2, memories);
    let btor2 = btor2.as_str();
    let Ok(file) = crate::adapter::btor2::parser::parse(btor2) else {
        return (btor2.to_string(), None);
    };
    let mut tally = MemoryRangeGuards {
        memories: memories.len(),
        initial_words_unread,
        ..MemoryRangeGuards::default()
    };
    // The array state of each memory to guard, by its symbol.
    let mut to_guard: HashMap<Nid, &MemoryShape> = HashMap::new();
    for m in memories {
        if let Some(why) = &m.unreadable {
            tally.unread.push(format!("{} ({why})", m.name));
            continue;
        }
        // Two cells of one name are two modules' memories: the dump is of the top alone
        // (`A:top`), so this is a lift the pass does not know; never guard one by the other's shape.
        if memories.iter().filter(|o| o.name == m.name).count() > 1 {
            tally
                .unread
                .push(format!("{} (the dump names two memories so)", m.name));
            continue;
        }
        if !m.index_can_leave_the_array() {
            tally.exact += 1;
            continue;
        }
        match array_state_of(&file, m) {
            Some((nid, _)) => {
                to_guard.insert(nid, m);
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
    let own_write_reads = reads_seen_only_by_their_own_write(&file, &root, &to_guard);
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
                } if matches!(op, Op::Read | Op::Write)
                    && args.len() >= 2
                    && !own_write_reads.contains(&l.nid) =>
                {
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

/// The reads of a guarded memory whose value reaches nothing but the data of a write to the same
/// memory at the same address: `write_btor`'s read-modify-write of a word (`write(mem, a,
/// (wd & m) | (read(mem, a) & ~m))`). Past the end that write is dropped by the same range test,
/// so the read's value there is never seen and it is left as it is; a free value in its place
/// would be a cell nothing can observe and that the unobservable-cell pass cannot prove so
/// (measured on yosys-slang, 2026-12-17: the 13-word row kept two free cells).
///
/// SOUNDNESS: exact, not an approximation. In range the guarded and the unguarded read are the
/// same value; past the end every path from the read ends in the data of a write the guard
/// drops, so no state, output, `bad`, constraint or fairness signal reads it. Any other user —
/// a node outside a `write`'s data, a write at another address or to another memory — keeps
/// the guard. Pinned by `x1338_a_read_only_its_own_write_sees_is_not_freed` (the masked
/// read-modify-write and the read that also reaches an output).
fn reads_seen_only_by_their_own_write(
    file: &Btor2File,
    root: &HashMap<Nid, Nid>,
    to_guard: &HashMap<Nid, &MemoryShape>,
) -> std::collections::HashSet<Nid> {
    use std::collections::HashSet;
    // Every user of each node: `Some((user, argument position))` for an operator, `None` for a
    // line that observes the value (`next`, `init`, `output`, `bad`, `constraint`, `fair`,
    // `justice`).
    let mut users: HashMap<Nid, Vec<Option<(Nid, usize)>>> = HashMap::new();
    for l in &file.lines {
        match &l.node {
            Node::Op { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    users.entry(a.nid()).or_default().push(Some((l.nid, i)));
                }
            }
            Node::Init { value, .. } | Node::Next { value, .. } => {
                users.entry(value.nid()).or_default().push(None);
            }
            Node::Bad { signal }
            | Node::Constraint { signal }
            | Node::Fair { signal }
            | Node::Output { signal, .. } => {
                users.entry(signal.nid()).or_default().push(None);
            }
            Node::Justice { signals } => {
                for s in signals {
                    users.entry(s.nid()).or_default().push(None);
                }
            }
            Node::Sort { .. } | Node::Input { .. } | Node::State { .. } | Node::Const { .. } => {}
        }
    }
    let guarded_root =
        |array: &Operand| root.get(&array.nid()).filter(|r| to_guard.contains_key(r));
    let mut found = HashSet::new();
    for l in &file.lines {
        let Node::Op {
            op: Op::Read, args, ..
        } = &l.node
        else {
            continue;
        };
        let (Some(array), Some(address)) = (args.first(), args.get(1)) else {
            continue;
        };
        let Some(memory) = guarded_root(array) else {
            continue;
        };
        let mut seen: HashSet<Nid> = HashSet::from([l.nid]);
        let mut stack = vec![l.nid];
        let mut only_its_write = true;
        'walk: while let Some(n) = stack.pop() {
            for user in users.get(&n).into_iter().flatten() {
                let Some((u, position)) = *user else {
                    only_its_write = false;
                    break 'walk;
                };
                let own_write = position == 2
                    && matches!(
                        file.lookup(u).map(|w| &w.node),
                        Some(Node::Op { op: Op::Write, args: w, .. })
                            if w.first().and_then(&guarded_root) == Some(memory)
                                && w.get(1) == Some(address)
                    );
                if !own_write && seen.insert(u) {
                    stack.push(u);
                }
            }
        }
        if only_its_write {
            found.insert(l.nid);
        }
    }
    found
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

    /// The address the design computes: the operand itself, or — when the operand is a
    /// `slice … <w-1> 0` of a node exactly `ABITS` wide — that node (`write_btor`'s truncation
    /// of the address to the array's index width). A slice of a node of any other width is the
    /// design's own (`mem[ptr[3:0]]` on a wider `ptr`) and is the address itself: testing the
    /// whole `ptr` would drop a write the design performs.
    fn whole_address(&self, address: Operand, abits: u32) -> Nid {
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
            )) if imm.len() == 2
                && imm[1] == 0
                && args.len() == 1
                && !args[0].is_negated()
                && self.width_of(args[0].nid()) == Some(abits) =>
            {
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
        let addr = self.whole_address(address, mem.abits);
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

/// The `memory-past-the-end` note: what the pass guarded, and what it could not match or read.
/// Info when every memory is guarded or exact; a soundness caveat when one is left as storage
/// past its end (`unmatched` or `unread`).
/// `None` when no memory was guarded and every one the dump named was found and read.
pub(crate) fn note(
    g: &MemoryRangeGuards,
) -> Option<crate::adapter::slang::verify_auto::VerificationNote> {
    use crate::adapter::slang::verify_auto::{NoteLevel, VerificationNote};
    let all_read =
        g.unmatched.is_empty() && g.unread.is_empty() && g.initial_words_unread.is_empty();
    if g.guarded == 0 && all_read {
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
    if !g.unread.is_empty() {
        summary.push_str(&format!(
            "; {} memory(ies) whose shape the pass cannot read were left as storage past their end: {}",
            g.unread.len(),
            g.unread.join(", ")
        ));
    }
    if !g.initial_words_unread.is_empty() {
        summary.push_str(&format!(
            "; {} memory(ies) whose range does not start at 0 have initial contents the pass cannot read: {}",
            g.initial_words_unread.len(),
            g.initial_words_unread.join(", ")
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
             this pass does not know: its slots past the end stay storage, so a verdict over it \
             need not hold of the design — a mununu defect (please report it with the design).",
        );
    }
    if !g.unread.is_empty() {
        detail.push_str(
            " A memory whose shape the pass cannot read (an array whose first index is negative, \
             such as `mem [-4:8]`) keeps the old reading, ordinary storage past its end, which can \
             make a property hold that the design need not satisfy: a mununu limitation, nothing \
             to change in the design.",
        );
    }
    if !g.initial_words_unread.is_empty() {
        detail.push_str(
            " The initial words of an array whose range does not start at 0 are moved to the \
             array's own indices; where the pass cannot read them they may sit at other \
             indices, so a verdict over them need not hold of the design — a mununu defect \
             (please report it with the design).",
        );
    }
    Some(VerificationNote {
        kind: MEMORY_PAST_THE_END.to_string(),
        // A memory left as it is keeps storage past its end — a write there read back, narrower
        // than the `x` the language gives — so a HOLDS over it need not transfer: a soundness
        // caveat, which the notes that say a verdict transfers to the RTL defer to (mununu#1332).
        level: if all_read {
            NoteLevel::Info
        } else {
            NoteLevel::SoundnessCaveat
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
            first_index: Some(offset as i64),
            abits,
            width: 8,
            unreadable: None,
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
                reads: 1,
                writes: 1,
                free_bits: 8,
                unmatched: vec![],
                unread: vec![],
                initial_words_unread: Vec::new(),
            }
        );
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let _ = emit_btor2_for_subprocess(&file);
        // Node 10 (`rd`) is now an `ite` on a 1-bit range test over the address, between the
        // original read and a free value. Node 18, the read-modify-write's read, reaches only the
        // data of the write at its own address, which the guard drops past the end: it is left.
        assert!(
            matches!(
                file.lookup(18).map(|l| &l.node),
                Some(Node::Op { op: Op::Read, .. })
            ),
            "the read-modify-write's read is left as it is:\n{out}"
        );
        let read = 10;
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
        // One range test serves the two accesses (one memory, one address).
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
        // Every line of the original but the two accesses is still there, verbatim.
        for line in THIRTEEN_WORDS.lines() {
            let nid: Nid = line.split_whitespace().next().unwrap().parse().unwrap();
            if ![10, 23].contains(&nid) {
                assert!(out.contains(&format!("{line}\n")), "lost: {line}");
            }
        }
        // The x count sees the one free value.
        let x = crate::adapter::lift_decisions::x_constants(&out).expect("x constants");
        assert_eq!((x.count, x.bits), (1, 8));
    }

    /// mununu#1338, measured on yosys-slang 2026-12-17 — a read whose value reaches only the
    /// data of a write to the same memory at the same address (the read-modify-write of a word)
    /// keeps no guard: past the end that write is dropped, so the read is never seen there. The
    /// same read with a second user (an output here; a write at another address alike) is seen
    /// past the end and is guarded.
    #[test]
    fn x1338_a_read_only_its_own_write_sees_is_not_freed() {
        let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(13, 0, 4)]);
        let tally = tally.expect("a tally");
        assert_eq!((tally.reads, tally.writes, tally.free_bits), (1, 1, 8));
        assert!(out.contains("18 read 1 9 6\n"), "{out}");

        let seen = format!("{THIRTEEN_WORDS}27 output 20 peek\n");
        let (out, tally) = guard_accesses_past_the_end(&seen, &[shape(13, 0, 4)]);
        let tally = tally.expect("a tally");
        assert_eq!(
            (tally.reads, tally.writes, tally.free_bits),
            (2, 1, 16),
            "a read an output sees past the end is free:\n{out}"
        );
        assert!(!out.contains("18 read 1 9 6\n"), "{out}");

        let elsewhere = THIRTEEN_WORDS.replace("23 write 8 9 6 22", "23 write 8 9 2 22");
        let (out, tally) = guard_accesses_past_the_end(&elsewhere, &[shape(13, 0, 4)]);
        let tally = tally.expect("a tally");
        assert_eq!(
            tally.reads, 2,
            "a read that feeds a write at another address is guarded:\n{out}"
        );
    }

    /// An `int` index: the range test is over the whole 32-bit address, not the 4-bit slice, so
    /// index 13 is past the end and index 16 does not alias slot 0.
    #[test]
    fn x1338_the_range_test_reads_the_address_before_the_slice() {
        let (out, tally) = guard_accesses_past_the_end(INT_INDEX, &[shape(13, 0, 32)]);
        assert_eq!(tally.map(|t| (t.reads, t.writes)), Some((1, 1)));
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
        assert_eq!(
            n.level,
            crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat,
            "an unmatched memory keeps storage past its end"
        );
    }

    /// mununu#1338 review, B2 — the design's own slice is the address: `mem[ptr[3:0]]` on a
    /// 32-bit `ptr`, a 4-bit `ABITS`, is tested on the 4-bit slice, never on the whole `ptr`
    /// (a write at `ptr = 16`, word 0, is the design's and stays). Only a slice of a node exactly
    /// `ABITS` wide is `write_btor`'s truncation (the `int` index above).
    #[test]
    fn x1338_a_slice_the_design_takes_is_the_address_not_a_truncation() {
        let (out, tally) = guard_accesses_past_the_end(INT_INDEX, &[shape(13, 0, 4)]);
        assert_eq!(tally.map(|t| (t.reads, t.writes)), Some((1, 1)));
        let file = parse(&out).unwrap_or_else(|e| panic!("{}\n{out}", e.message));
        let ult = file
            .lines
            .iter()
            .find(|l| matches!(l.node, Node::Op { op: Op::Ult, .. }))
            .expect("a range test");
        let Node::Op { args, .. } = &ult.node else {
            unreachable!()
        };
        assert_eq!(
            args[0].nid(),
            11,
            "the test reads the design's 4-bit slice:\n{out}"
        );
    }

    /// mununu#1338 review, B3 — a shape the pass cannot read is never guarded on a guessed one:
    /// a negative first index (`mem [-4:8]`, `OFFSET` the signed `32'1…100`), a `SIZE` the dump
    /// does not give, a parameter that is not a number, two memories of one name. Each leaves
    /// the model as it is and is named in the note with its reason.
    #[test]
    fn x1338_a_shape_the_pass_cannot_read_is_named_and_left_alone() {
        let negative = DUMP.replace(
            "parameter \\OFFSET 0",
            "parameter \\OFFSET 32'11111111111111111111111111111100",
        );
        let no_size = DUMP.replace("    parameter \\SIZE 13\n", "");
        let x_size = DUMP.replace("parameter \\SIZE 13", "parameter \\SIZE 32'x");
        let cases: [(&str, Vec<MemoryShape>, &str); 4] = [
            (
                "a negative first index",
                parse_memory_dump(&negative),
                "negative (-4)",
            ),
            ("no SIZE", parse_memory_dump(&no_size), "no SIZE"),
            (
                "a SIZE of x",
                parse_memory_dump(&x_size),
                "SIZE is not a number",
            ),
            (
                "two memories of one name",
                vec![shape(13, 0, 4), shape(16, 0, 4)],
                "two memories",
            ),
        ];
        for (what, shapes, reason) in cases {
            let (out, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &shapes);
            assert_eq!(out, THIRTEEN_WORDS, "{what}: the model changed");
            let tally = tally.expect("a tally");
            assert_eq!(
                (tally.guarded, tally.reads, tally.writes),
                (0, 0, 0),
                "{what}"
            );
            assert!(
                !tally.unread.is_empty() && tally.unread.iter().all(|u| u.contains(reason)),
                "{what}: {:?}",
                tally.unread
            );
            let n = note(&tally).expect("a note");
            assert_eq!(
                n.level,
                crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat,
                "{what}: storage past the end is a soundness caveat"
            );
            assert!(n.summary.contains("cannot read"), "{what}: {}", n.summary);
            assert!(
                n.detail.contains("mununu limitation"),
                "{what}: {}",
                n.detail
            );
        }
    }

    /// `OFFSET` is the signed 32-bit integer yosys stores; a plain decimal reads as written.
    #[test]
    fn x1338_the_offset_is_read_signed() {
        assert_eq!(signed("32'11111111111111111111111111111100"), Some(-4));
        assert_eq!(signed("32'00000000000000000000000000000011"), Some(3));
        assert_eq!(signed("3"), Some(3));
        assert_eq!(signed("32'x"), None);
        assert_eq!(unsigned("32'00000000000000000000000000001101"), Some(13));
        assert_eq!(unsigned("x"), None);
    }

    /// A four-word table whose word of index `first + 2` is 1, as `write_btor` writes it: word
    /// `k` at address `k`, its addresses shared with the design's logic (`9` is also an output).
    const TABLE: &str = "\
1 sort bitvec 2
2 input 1 a
3 sort bitvec 1
6 sort array 1 3
7 state 6
8 const 3 0
9 const 1 00
10 write 6 7 9 8
11 const 1 01
12 write 6 10 11 8
13 const 3 1
14 const 1 10
15 write 6 12 14 13
16 const 1 11
17 write 6 15 16 8
18 state 6 mem
19 init 6 18 17
20 read 3 18 2
21 output 20 q
22 output 9 zero
23 next 6 18 18
";

    /// The addresses of the initial chain's words, first word first.
    fn initial_addresses(btor2: &str) -> Vec<u128> {
        let file = parse(btor2).unwrap_or_else(|e| panic!("{}\n{btor2}", e.message));
        let (state, index) =
            array_state_of(&file, &shape(4, 0, 2)).expect("the array state is there");
        let value = file
            .lines
            .iter()
            .find_map(|l| match &l.node {
                Node::Init {
                    state: s, value, ..
                } if *s == state => Some(value.nid()),
                _ => None,
            })
            .expect("an init");
        let mut words = initial_chain(&file, value, index, 0).expect("a list of words");
        words.reverse();
        words.into_iter().map(|(_, a)| a).collect()
    }

    /// mununu#1554 — word `k` of the initial contents is the array's index `first + k`; its
    /// address is that index, truncated as the ports truncate theirs.
    #[test]
    fn x1554_every_initial_address_moves_by_the_first_index() {
        let cases: [(i64, [u128; 4]); 6] = [
            (0, [0, 1, 2, 3]),
            (1, [1, 2, 3, 0]),
            (3, [3, 0, 1, 2]),
            (4, [0, 1, 2, 3]),
            (-1, [3, 0, 1, 2]),
            (-6, [2, 3, 0, 1]),
        ];
        for (first, expected) in cases {
            let m = MemoryShape {
                first_index: Some(first),
                ..shape(4, 0, 2)
            };
            let (out, unread) = place_initial_words(TABLE, &[m]);
            assert!(unread.is_empty(), "first index {first}: {unread:?}");
            assert_eq!(
                initial_addresses(&out),
                expected,
                "first index {first}:\n{out}"
            );
            assert!(
                out.contains("\n9 const 1 00\n") && out.contains("\n22 output 9 zero\n"),
                "a constant the design's logic shares is not edited:\n{out}"
            );
        }
    }

    /// Initial contents that are one value for every word need no address; contents the pass
    /// cannot read are named, and the note is a caveat.
    #[test]
    fn x1554_initial_contents_that_are_not_a_list_of_words() {
        let at_one = MemoryShape {
            first_index: Some(1),
            ..shape(4, 1, 3)
        };
        let uniform = TABLE.replace("19 init 6 18 17", "19 init 6 18 8");
        let (out, unread) = place_initial_words(&uniform, std::slice::from_ref(&at_one));
        assert_eq!((out, unread), (uniform, Vec::new()));
        let computed = TABLE.replace("write 6 12 14 13", "write 6 12 2 13");
        let (out, tally) = guard_accesses_past_the_end(&computed, &[at_one]);
        assert!(!out.contains("mununu#1554"), "{out}");
        let tally = tally.expect("a tally");
        assert!(
            matches!(tally.initial_words_unread.as_slice(), [why] if why.contains("not a constant")),
            "{tally:?}"
        );
        let n = note(&tally).expect("a note");
        assert_eq!(
            n.level,
            crate::adapter::slang::verify_auto::NoteLevel::SoundnessCaveat
        );
        assert!(n.detail.contains("please report"), "{}", n.detail);
    }

    /// The note says what changed and what a reader does with it.
    #[test]
    fn x1338_the_note_counts_what_the_pass_did() {
        let (_, tally) = guard_accesses_past_the_end(THIRTEEN_WORDS, &[shape(13, 0, 4)]);
        let n = note(&tally.unwrap()).expect("a note");
        assert_eq!(n.kind, MEMORY_PAST_THE_END);
        assert!(
            n.summary.contains("1 read(s)") && n.summary.contains("1 write(s)"),
            "{}",
            n.summary
        );
        assert!(n.detail.contains("x-read-as-free"), "{}", n.detail);
    }
}

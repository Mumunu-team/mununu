# Consumer briefing: an unpacked array's access past its end is a dropped write and a free read (2026-12)

> Source of truth: [`guard_accesses_past_the_end`](../../crates/mununu-core/src/adapter/btor2/memory_range.rs) and [`lift_model_passes_from`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI + API (every `sv` verb that lifts: `sv verify-auto`, `sv verify`, `sv emit-btor2`, `sv emit-btor2-per-module`, `verify project`, and their routes)

**Audience:** anyone who holds a verdict over an RTL design with an unpacked array (`logic [7:0] mem [0:12]`) indexed by a signal that can name a slot past the array — an index wider than the words need, an array at an offset, an `int` index — or who counts the free cells of a lift (`x-read-as-free`) or reads `diagnostics` of `sv verify-auto`.

## TL;DR

- **Verdicts can change.** The slots past the end of an unpacked array were **ordinary storage** in every lifted model (a 4-bit index made sixteen slots for thirteen words): a value written at index 13 was stored and read back. The write is now **dropped** and the read there is a **free value, a fresh one at every step** — what SystemVerilog says (the write is ignored, the read is `x`), and how the lift already reads a packed array or a part-select past its end (#1326).
- A property that held because a value written past the end came back is now VIOLATED (with a `verdict-over-x` note on its row) or, on an engine that refuses a free cell in an atom's cone, withheld with that reason. A property over in-range accesses is unchanged.
- A new Info note, `memory-past-the-end`, on every reader of the lift: how many memories were guarded, how many reads past the end are free and how many writes past the end are dropped. `x-read-as-free` counts one more cell of the word's width per read the design makes past the end. The lift's own read of a word for a write to it (the read-modify-write) is not guarded: it reaches only that write, which is dropped past the end.
- `sv verify-auto`'s `diagnostics` gains `memory_range` (`memories`, `guarded`, `guarded_names`, `exact`, `reads`, `writes`, `free_bits`, `unmatched`, `unread`); absent when the design has no memory. The API schema is updated.
- A memory whose index cannot leave the array (`mem [0:15]` on a 4-bit index) is untouched.
- The lift's script changed (it dumps the memories' shapes beside the model), so every cached lift re-lifts once.

## What you will see

| design | before | now |
|---|---|---|
| `logic [7:0] mem [0:12]; always_ff … if (we) mem[idx] <= wd; assign rd = mem[idx];` on a 4-bit `idx`, property "`we && idx == 13 && wd == 5` then next cycle `idx == 13 \|-> rd == 5`" | HOLDS | VIOLATED, `verdict-over-x` on the row; `memory-past-the-end`: 1 memory, 1 read free, 1 write dropped |
| the same with `idx == 3` | HOLDS | HOLDS |
| the same array at an offset (`mem [3:15]`), on a 5-bit index (`mem [0:15]`), or on an `int` index | storage past the end (the `int` index sliced to 4 bits: 16 was slot 0) | the same guard; the range test reads the whole address |
| `mem [0:15]` on a 4-bit index | exact | exact, untouched (`exact: 1` in the tally) |
| `mem[ptr[3:0]]` on a wider `ptr` | storage past the end | the guard tests the 4-bit slice the design takes, not the whole `ptr` |
| an array whose first index is negative (`mem [-4:8]`) | storage past the end | unchanged, and named in the `memory-past-the-end` note (`unread` in the tally, with its reason), which is then a soundness caveat: a HOLDS over that memory need not hold of the design |
| a per-module lift (`sv emit-btor2-per-module`, `verify project`) or the top shell of a composition with such a memory | storage past the end | the same guard on every model the lift writes |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a recorded HOLDS over a design whose unpacked array is indexed past its end may become VIOLATED or a refusal naming the free cell; `x-read-as-free` counts rise by one per such read kept | re-run designs with unpacked arrays on a wider index; a `verdict-over-x` note on a row says the verdict needs the free value at a particular one |
| **monono** | the same; a reader of `diagnostics` sees the new `memory_range` object; a free-cell gate sees the guarded reads | the same; a gate on the free-cell count allows for the reads the `memory-past-the-end` note counts |
| **mununu-ui** | none: no panel renders these notes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the lift script and the pass are in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1338 (found while enumerating the cases of #1326, 2026-12-15). The last open row of the class `dynamic-select-past-the-vector` in [`docs/defect-classes.md`](../defect-classes.md); #1344 (a write placement whose `$bwmux` has an `S` that is not its window, hand RTLIL only) stays open on its own row.
- **Tests:** `x1338_a_memory_access_past_the_array_is_a_free_read_and_a_dropped_write_on_every_frontend` (five shapes × two front ends through the real lift: the tally, the free cells over the front end's own on the exact fit, the read-modify-write's read left unguarded), `x1338_the_top_shell_reads_its_own_memory_not_an_instances_of_the_same_name` (the top shell's dump is of the top alone), the unit tests of `adapter/btor2/memory_range.rs` (the rewrite on the measured BTOR2, the read-modify-write's read, the design's own slice, each shape the pass cannot read), `e2e_x1338_a_value_written_past_the_array_is_not_read_back` (the route, default portfolio: the exact engine refuses an array state), `tests/policy/unobservable_pass_on_every_model_1326.rs` (every lift that writes a model runs both passes, in order).
- **Measured:** on `box` in `mununu-sva` (oss-cad-suite 2026-12-10, yosys 0.71+230, slang 12.1.0), 2026-12-17/18, head `33c25e99`: every `x1338` test passes (15, the e2e and the top-shell test included). The e2e on the parent `86a94588` with only the test spliced in FAILS with the past-the-end row HOLDS, a value written at index 13 of 13 words read back. The free cells per front end on the exact fit, the front end's own x reading: yosys-slang 0, read_verilog + sv2v 2 (a disabled write's address and data); the pass adds one per read past the end over them.
- **Image-sweep:** 136 passed, 0 failed, 0 CRASHED — head `33c25e99` (the code head; the later commit fills these two lines only).

## Not covered here

- A write placement whose `$bwmux` selects outside its window (#1344): hand RTLIL only, pinned, open.
- A memory the lift describes and the model has no array for: left as it is and said in the note (`unmatched`), a mununu defect to report.
- An array whose first index is negative (`mem [-4:8]`): left as storage past its end and said in the note (`unread`), a mununu limitation.
- The lift cache: a cached lift carries the old script in its key, so every design re-lifts once.

# Consumer briefing: a dynamic read past the end of a vector is a free value, not zero (2026-12)

> Source of truth: [`READ_X_AS_FREE`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`SHIFTX_X_TECHMAP`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI + API (every `sv` verb that lifts: `sv verify-auto`, `sv verify`, `sv emit-btor2`, the per-module lifts and their routes)

**Audience:** anyone who holds a verdict over an RTL design with a dynamic part-select whose index can run past the vector (`vec[idx*8 +: 8]` with an `idx` wider than the words allow), or who counts the free cells of a lift (`x-read-as-free`, the free-cell lints).

## TL;DR

- **Verdicts can change.** The bits a dynamic part-select reads past the end of its vector were **zero** in every lifted model; they are now a **free value, a fresh one at every step** — what SystemVerilog says (`x`) and how the lift already read an `x` constant and a packed-array element read past its end.
- A property that held because those bits were zero is now VIOLATED (with a `verdict-over-x` note on its row) or, on an engine that refuses a free cell in an atom's cone, withheld with that reason. A property over an in-range read is unchanged.
- `x-read-as-free` now counts one free cell per read that can run past its vector, of the read's width; the free-cell count of a design with such a read rises by that many (csrng's full lift: one more; edn: none). A select that cannot run past its vector gets the same cell and loses it to the unobservable-cell pass (`x-not-observable` in the tally): its count is unchanged.
- Every lift that writes a model now runs the unobservable-cell pass, as the flattened lift did since 0.5.12 — each per-instance model of `sv emit-btor2-per-module` and `verify project`, and the top module's own component of a `multi_module = true` composition: a model loses the free cells nothing observes, which the bit-blasted reader carried as input combinations.
- A widening write placement that a second reader shares (a `$shiftx` driving a `$bwmux`'s `B` and an output port, another cell, or a second `$bwmux` on its `A` or `S` — RTLIL-level shapes; no SystemVerilog front end measured produces them) is read as `x` on that reader, where before it was zero-filled on both. One shape stays zero-filled, open as #1344: a `$bwmux` reading the placement on `B` whose `S` is not the placement's own window — alone with a free `S`, or a second `$bwmux` with its own `S` (hand RTLIL; yosys-slang gives `S` the shifted window on every write shape measured).
- Found on the `read_verilog` + sv2v differential oracle (#1326, a packed-array element read that sv2v rewrites as a part-select); the product front end (yosys-slang) has the same cell for a part-select on a plain vector, so the fix is in the one lift script both run.

## What you will see

| design | before | now |
|---|---|---|
| `logic [103:0] vec; assign rd = vec[idx*8 +: 8];` with a 4-bit `idx`, a property `idx == 13 \|-> rd == 0` | HOLDS | VIOLATED, `verdict-over-x` on the row; `x-read-as-free`: "1 `x` constant(s) of the design (8 bit(s))" |
| the same with `idx == 0` | HOLDS | HOLDS |
| `logic [12:0][7:0] mem; assign rd = mem[idx];` (a packed array; edn's `prim_fifo_sync` shape) | one free cell, the read past the end any value (yosys-slang) | the same |
| a part-select write `vec[idx*8 +: 8] <= wd` with no dynamic read | no free cell | no free cell |
| `logic [127:0] vec; assign rd = vec[idx*8 +: 8];` with a 4-bit `idx` (the select cannot run past the end) | no free cell | no free cell: one is made and the unobservable-cell pass removes it (`x-not-observable`: 1 removed) |
| a per-module lift of a module with either read | the cell, if any, stayed in the per-module model | the dead one is removed, the observable one kept |
| the differential oracle (`test_support` builds only) on any of the above | zero past the end, a disagreement with yosys-slang on the packed array | the same free value as yosys-slang |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a recorded HOLDS over a design with a dynamic part-select that can run past its vector may become VIOLATED or a refusal naming the free cell; `x-read-as-free` counts rise | re-run the designs with such a read; a `verdict-over-x` note on a row says the verdict needs the free value at a particular one |
| **monono** | the same; the free-cell gate of a lift sees one more cell per read that can run past its vector; a per-module model (`verify project`) loses the free cells nothing observes | the same; a gate on the free-cell count allows for the reads it names in `items` |
| **mununu-ui** | none: no panel renders these notes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the lift script is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1326 (found while measuring #1315's residue, 2026-12-11). **Open:** #1338, the unpacked-array (memory) row of the class; #1344, a write placement whose `$bwmux` has an `S` that is not its window (hand RTLIL only).
- **Class:** `dynamic-select-past-the-vector` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend` (the reproducer and the enumeration: ten shapes × two front ends — the free cells kept, the ones the pass removed, their width — the per-module lift's persisted model with and without an observable cell, and the composition's top component with and without one), `x1326_the_x_reading_leaves_no_shiftx_and_reads_one_wired_to_a_bwmux_as_a_read` (at the yosys level: no `$shiftx` left in any shape; a same-width read wired to a `$bwmux`'s `B` is read like its control; a widening placement an output port shares, or a second `$bwmux` reads on `A`, on `S` or on `A` and `B`, is read as `x`; the same placement with the `$bwmux` alone and its `S` the window is the shift; the two open shapes of #1344 — the lone `$bwmux` with a free `S`, a second `$bwmux` on `B` with its own `S` — pinned at their current value), `x1326_the_x_reading_maps_shiftx_before_setundef_and_the_plan_stages_the_techmap`, `e2e_x1326_a_read_past_the_vector_is_a_free_value_not_zero` (the exact engine on the real lift).
- **Measured:** the four x1326 tests 4 passed / 0 failed in `mununu-sva` (oss-cad-suite 2026-12-10) on e3959a51 — the top-shell, free-window, fanout-aware placement, single-bit, descending and non-zero-based rows included; the frontend test spliced onto the parent e057ca67 fails (the bits past the end are 0 free cells, not 1), so the reproducer is confirmed.
- **Measured (previous head 1bf7cd1e):** mununu-sva (oss-cad-suite 2026-12-10, yosys 0.71+230, slang 12.1), 2026-12-16: the four `x1326_*` tests 4 passed / 0 failed on 1bf7cd1e (the top shell and the two shared-placement rows included); the reproducer spliced onto the parent e057ca67 fails (`the bits past the end are 0 free cell(s), not 1`); raw yosys per fixture `[free cells, $shiftx left]`: every read `[1, 0]` on both front ends, the write-only design `[0, 0]`, the placement an output port shares `[1, 0]`, the same placement with the `$bwmux` alone `[0, 0]`.
- **Image-sweep:** 135 passed, 0 failed, 0 CRASHED — head e3959a51

## Not covered here

- An unpacked-array (memory) read or write past the array's end: the BTOR2 array keeps the out-of-range slots as storage (#1338).
- The lift cache: a cached lift carries the old script in its key, so every design re-lifts once.

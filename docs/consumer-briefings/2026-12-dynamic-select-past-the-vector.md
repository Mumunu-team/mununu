# Consumer briefing: a dynamic read past the end of a vector is a free value, not zero (2026-12)

> Source of truth: [`READ_X_AS_FREE`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`SHIFTX_X_TECHMAP`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI + API (every `sv` verb that lifts: `sv verify-auto`, `sv verify`, `sv emit-btor2`, the per-module lifts and their routes)

**Audience:** anyone who holds a verdict over an RTL design with a dynamic part-select whose index can run past the vector (`vec[idx*8 +: 8]` with an `idx` wider than the words allow), or who counts the free cells of a lift (`x-read-as-free`, the free-cell lints).

## TL;DR

- **Verdicts can change.** The bits a dynamic part-select reads past the end of its vector were **zero** in every lifted model; they are now a **free value, a fresh one at every step** — what SystemVerilog says (`x`) and how the lift already read an `x` constant and a packed-array element read past its end.
- A property that held because those bits were zero is now VIOLATED (with a `verdict-over-x` note on its row) or, on an engine that refuses a free cell in an atom's cone, withheld with that reason. A property over an in-range read is unchanged.
- `x-read-as-free` now counts one free cell per such read, of the read's width; the free-cell count of a design with such a read rises by that many (csrng's full lift: one more; edn: none).
- Found on the `read_verilog` + sv2v differential oracle (#1326, a packed-array element read that sv2v rewrites as a part-select); the product front end (yosys-slang) has the same cell for a part-select on a plain vector, so the fix is in the one lift script both run.

## What you will see

| design | before | now |
|---|---|---|
| `logic [103:0] vec; assign rd = vec[idx*8 +: 8];` with a 4-bit `idx`, a property `idx == 13 \|-> rd == 0` | HOLDS | VIOLATED, `verdict-over-x` on the row; `x-read-as-free`: "1 `x` constant(s) of the design (8 bit(s))" |
| the same with `idx == 0` | HOLDS | HOLDS |
| `logic [12:0][7:0] mem; assign rd = mem[idx];` (a packed array; edn's `prim_fifo_sync` shape) | one free cell, the read past the end any value (yosys-slang) | the same |
| a part-select write `vec[idx*8 +: 8] <= wd` with no dynamic read | no free cell | no free cell |
| the differential oracle (`test_support` builds only) on any of the above | zero past the end, a disagreement with yosys-slang on the packed array | the same free value as yosys-slang |

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a recorded HOLDS over a design with a dynamic part-select that can run past its vector may become VIOLATED or a refusal naming the free cell; `x-read-as-free` counts rise | re-run the designs with such a read; a `verdict-over-x` note on a row says the verdict needs the free value at a particular one |
| **monono** | the same; the free-cell gate of a lift sees one more cell per such read | the same; a gate on the free-cell count allows for the reads it names in `items` |
| **mununu-ui** | none: no panel renders these notes | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the lift script is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1326 (found while measuring #1315's residue, 2026-12-11). **Open:** #1338, the unpacked-array (memory) row of the class.
- **Class:** `dynamic-select-past-the-vector` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend` (the reproducer and the enumeration: five shapes × two front ends, the free-cell count and width; the per-module lift), `x1326_the_x_reading_maps_shiftx_before_setundef_and_the_plan_stages_the_techmap`, `e2e_x1326_a_read_past_the_vector_is_a_free_value_not_zero` (the exact engine on the real lift).
- **Measured:** mununu-sva (oss-cad-suite 2026-12-10, yosys 0.71+230, slang 12.1.0), head edd8b1de: the three x1326 tests 3 passed, 0 failed; the reproducer spliced onto the parent e057ca67 fails there (`the bits past the end are 0 free cell(s), not 1`). Corpus: edn lifts with no `$shiftx`; csrng has one narrowing read (448 → 32 bits, now one free cell) and one write placement (excluded); none of the 107 single-file example designs has one.
- **Image-sweep:** 135 passed, 0 failed, 0 CRASHED — head edd8b1de (`make e2e` in mununu-sva with `main` = e057ca67 merged, 2026-12-15).

## Not covered here

- An unpacked-array (memory) read or write past the array's end: the BTOR2 array keeps the out-of-range slots as storage (#1338).
- The lift cache: a cached lift carries the old script in its key, so every design re-lifts once.

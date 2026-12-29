# Consumer briefing: every write placement is read as `x`; the placement rule of #1326 is retired (2026-12)

> Source of truth: [`READ_X_AS_FREE`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`remove_unobservable`](../../crates/mununu-core/src/adapter/btor2/dead_free_cells.rs) — surface: CLI + API (every `sv` verb that lifts: `sv verify-auto`, `sv verify`, `sv emit-btor2`, `sv emit-btor2-per-module`, `verify project`, and their routes)

**Audience:** anyone who reads the free-cell tallies of a lift (`x-read-as-free`, `x-not-observable`) or compares lift times, and anyone who feeds the lift hand-written RTLIL through yosys (no SystemVerilog front end produces the shapes whose verdict changes).

## TL;DR

- **Verdicts on SystemVerilog input do not change.** The one `$shiftx` the x reading of #1326 left as a zero-filling shift — a part-select write's placement that a `$bwmux` alone reads on `B` — is now read as `x` like every other. Under yosys-slang that `$bwmux`'s `S` is always the placement's own window, so the bits the fill chose never reached a register; the free cell the x reading makes of it is dead, and the unobservable-cell pass removes it. The lifted model is the same model, reached without a premise the lift could not check (#1344).
- **Tallies change.** `x-not-observable` counts one more removed cell per part-select write (of the vector's width) on a yosys-slang lift; `x-read-as-free`, the count after the pass, is unchanged. The pass does one more proof per such write: measured at ≤136 ms each, 32 placements of 104 bits in 4.4 s for the whole pass.
- **One behaviour change at the edge:** a part-select write whose placement the unobservable-cell pass does not prove dead keeps its free cell — a lift with more free cells than `MUNUNU_DEAD_CELL_CAP` (1,024 by default; csrng has 45, edn 6), a proof past `MUNUNU_DEAD_CELL_RLIMIT`, or a cone the check cannot encode — a free value of the vector's width in that register's cone, counted in `x-read-as-free`, the stop named in the `x-not-observable` tally. Before, that register's model was exact under the premise. An engine that refuses a free cell in an atom's cone then withholds with that reason.
- **Hand RTLIL:** a `$bwmux` reading a placement on `B` with an `S` that is not the window — a free `S`, or a second `$bwmux` with its own `S` — now reads the bits past the end as `x` (one free cell, observed and kept), where before they were 0 with nothing said.
- The lift's script changed, so every cached lift re-lifts once.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | `x-not-observable` rises by one per part-select write on a yosys-slang lift; verdicts unchanged; a design whose placement the pass stops on (the `x-not-observable` note names the stop and the variable to raise) may lose a verdict to a kept free cell | none unless a gate reads `x-not-observable`; then allow for the new count |
| **monono** | the same | the same |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the lift script is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1344 (found in the laptop's cross-reviews of #1340, 2026-12-16). The last open row of the class `dynamic-select-past-the-vector` in [`docs/defect-classes.md`](../defect-classes.md); #1326 ([`2026-12-dynamic-select-past-the-vector.md`](2026-12-dynamic-select-past-the-vector.md)) and #1338 ([`2026-12-memory-access-past-the-end.md`](2026-12-memory-access-past-the-end.md)) are the other two rows of the same round.
- **Decision and its measurement:** the placement rule existed for cost, unmeasured; measured 2026-12-16 in `mununu-sva` (yosys 0.71+230, slang 12.1.0) on a design with 32 vectors of 104 bits each written by a part-select: 64 free cells checked, 32 removed (3,328 bits), 32 kept, 0 stopped, 4,351 ms (`remove_unobservable` as shipped, rlimit 50,000,000, width cap 1,024). The cost the rule saved is one proof per write.
- **Tests:** `x1326_the_x_reading_leaves_no_shiftx_and_reads_every_cell_as_a_read` (yosys level: every placement one free cell, the two #1344 rows included), `x1326_a_dynamic_select_past_its_vector_reads_as_free_on_every_frontend` (lift level: the placement cell removed on every yosys-slang shape, none on the oracle), `x1326_the_x_reading_maps_shiftx_before_setundef_and_the_plan_stages_the_techmap` (one techmap run, no select, no define; in `make ci`).
- **Measured:** the cost, in `mununu-sva` (yosys 0.71+230, slang 12.1.0), 2026-12-16: 32 vectors of 104 bits each written by a part-select, every `$shiftx` read as `x`: 32 placements proven dead and removed (3,328 bits), 4,351 ms for the whole unobservable-cell pass, ≤136 ms per proof. The tests on `box`, 2026-12-18, on this change over #1345's head `c941d51d`: every `x1326`, `x1338` and `x1315` test passes in `mununu-sva` (34, both e2e included); the reproducer `x1326_the_x_reading_leaves_no_shiftx_and_reads_every_cell_as_a_read` spliced onto `c941d51d` FAILS (a part-select write's placement made no free cell: `[0, 0]`, not `[0, 1]`).
- **Image-sweep:** 141 passed, 0 failed, 0 CRASHED — head `339a730e` (the code head, with `main` merged in through #1345's `f08ff8df`; on `box`, 2026-12-18). The sweep's log carries each test's verdict, not the lift notes, so how many lifts in the corpus stop the unobservable-cell pass (`x-not-observable`) was not counted; that count is a follow-up.

## Not covered here

- A `$shiftx` the pass cannot prove dead keeps its cell and says so; nothing here changes the pass's cap or budget.
- `read_verilog` + sv2v lowers a part-select write with `$shift` cells: nothing to read, nothing removed, unchanged.

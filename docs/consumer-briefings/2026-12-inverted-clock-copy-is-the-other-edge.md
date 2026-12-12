# Consumer briefing — an inverted copy of a clock is the other edge of that clock (mununu#1324)

> Source of truth: [`clock_domains_with_hierarchy`](../../crates/mununu-core/src/adapter/yosys/mod.rs), [`both_edges_of_one_input`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`clock_bits_behind_inputs`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API (`sv verify-auto`, `sv cdc-lint` and the other lifting `sv` verbs; `POST /api/v1/sv/*`)

> Audience: rosf, monono, mununu-ui and anyone reading `sv` verb reports or `sv cdc-lint` rows on designs that write a clock through an inverter or a buffer. A verdict-message and lint-row change on the SystemVerilog lift; no engine change.
> Status: <pending — validated in the shared `mununu-sva` image (2026-12-10 suite) on the branch's head; the sweep line is in the pull request>

## TL;DR

- **Why:** a flop on `posedge clk_n` with `clk_n = ~clk` was read as an independent input clock. Without `--merge-clock-domains` the design was refused as two domains, with the flag offered; with it, the one assertion of the issue's design was VIOLATED and the `clock-domains-merged` caveat said "a VIOLATED is a run where they tick together". The two edges of one clock never tick together, and the assertion holds under Verilator (the control with the second flop moved to the rising edge fails): a definite verdict with a transfer claim the design contradicts (mununu#1324, label `soundness`). `sv cdc-lint` reported the path between the two flops as a crossing.
- **What changes:** the clock scan keys a cell clocked by a copy of a top-level input through inverters and buffers on the input and on the edge of it the cell fires on, flipped once per inverter. `posedge clk_n` is `negedge clk`; a `negedge` flop on the copy, or a copy through two inverters, is `posedge clk` — one domain. The parity is read only along inverters and buffers: a copy through `^ pol`, a mux, a gate or a black box keeps its own net and its `derived` / black-box root, as before.
- **What you will see:**
  - the domain entry of a copy, everywhere the domains are listed (the refusal, `diagnostics.merged_clock_domains`, the caveat's `items`, `sv cdc-lint`'s `domains`): ``clk (negedge, 1 cell, written as `posedge clk_n`: an inverted copy of `clk`)`` — the input's name and edge first, then how the design wrote it; a copy on the input's own edge folds into the input's entry (``clk (posedge, 2 cells, written as `negedge clk_n`: an inverted copy of `clk`)``). A clock used directly keeps its entry as it was.
  - both edges of one input — written directly or through a copy — are refused by default in new words that offer no flag: "the design clocks storage cells on both edges of `clk` (…); … no model on one step carries both — a limit of the technique, which no flag of this verb changes (mununu#1256). Verify the cells of each edge as a design of their own, or move the cells of one edge onto the other." Before, the refusal read "the design has 2 clock domains (clk (posedge, 1 cell), clk_n (posedge, 1 cell))" and offered `--merge-clock-domains` as "that under-approximation".
  - under `--merge-clock-domains` such a design lifts; the `clock-domains-merged` caveat is the "NEITHER verdict transfers" one (`MergedClockShape::NotARunOfTheDesign`), whose detail now ends with what to do for each shape — for both edges: no flag helps, verify the cells of each edge as a design of their own. A gate that counted a VIOLATED under the flag as a finding on the design must not do so when the caveat's summary ends "neither verdict transfers to the design".
  - `sv cdc-lint`: a path between a flop on the input and a flop on its copy is no longer a row; a crossing into a flop on another input beside the copy stays, with its `source_clock` / `destination_clock` the nets the design wrote. A new note says so when a copy is present: "a clock written as a copy of an input (through inverters or buffers) is that input's clock here …". A copy through a black box stays another clock.
  - API: `ClockDomainView` (the `domains` of `sv/cdc-lint`) gains `through: [string]`, the copies as `posedge clk_n`, absent when empty (`docs/api-schemas/sv-cdc-lint-response.schema.json`).
- **What you must do:** nothing for a design clocked directly on its inputs. A lane that matched the two-domain refusal text on a design with an inverted clock copy now sees the both-edges refusal; a lane that counted a `cdc-lint` row between a clock and its inverted copy loses that row.

## Per consumer

- **rosf:** the refusal text and the domain entries above; a lane under `--merge-clock-domains` that treats a VIOLATED as a finding must gate on the caveat's summary not ending "neither verdict transfers to the design". `cdc-lint` rows between a clock and its own inverted copy are gone.
- **monono:** the same, where it reads `sv` reports.
- **mununu-ui:** nothing; the UI does not lift SystemVerilog.

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu-sva` (`docker/Dockerfile.sva`) | **yes** | the binary (the scan, the refusal, the lint) |
| `mununu-bundle` (`docker/Dockerfile.bundle`) | **yes** | the binary |
| `mununu-dev` (`docker/Dockerfile.dev`) | no | no SV toolchain |
| rosf `Dockerfile.hw`, monono `Dockerfile.dev` | **yes**, on their side | they carry the binary |

## The measurement

<pending — the before/after on the issue's design and every variant, the cdc-lint before/after, the sweep and nextest lines; filled from the pull request>

## Provenance

- Issue: mununu#1324 (box, 2026-12-11; re-measured on the issue's own design 2026-12-12: Verilator 5.051, `--binary --assert --timing`, 200 random cycles, the assertion never fails; the control with `r` moved to `posedge clk` fails at t = 35). Class: `clock-net-driver` (`docs/defect-classes.md`), the rows dated mununu#1324.
- The scan change follows the shape PR #1272 carried (closed unmerged; the caveat wording it also carried landed as #1299): the walk's inverter parity. Taken hunk by hunk against `main` as it is, not ported whole.
- Fixtures: the netlists the lift's own script wrote (`MUNUNU_KEEP_YOSYS_TMP`, `mununu-sva` 2026-12-10), one per shape, inlined in `adapter/yosys/mod.rs` (`x1324_tests`).

## Not covered here

- A design that uses both edges of one clock has no exact model (mununu#1256): refused by default, lifted under the opt-in with neither verdict transferring.
- A combinational loop on a clock net (the walk's bound): reported as `derived` by the loop's cell, as before; not measured on a real design.

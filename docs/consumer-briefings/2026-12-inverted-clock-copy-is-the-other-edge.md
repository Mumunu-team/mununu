# Consumer briefing — an inverted copy of a clock is the other edge of that clock (mununu#1324)

> Source of truth: [`clock_domains_with_hierarchy`](../../crates/mununu-core/src/adapter/yosys/mod.rs), [`both_edges_of_one_input`](../../crates/mununu-core/src/adapter/yosys/mod.rs) and [`clock_bits_behind_inputs`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API (`sv verify-auto`, `sv cdc-lint` and the other lifting `sv` verbs; `POST /api/v1/sv/*`)

> Audience: rosf, monono, mununu-ui and anyone reading `sv` verb reports or `sv cdc-lint` rows on designs that write a clock through an inverter or a buffer. A verdict-message and lint-row change on the SystemVerilog lift; no engine change.
> Status: validated in the shared `mununu-sva` image (2026-12-10 suite) on 9c76519e: `Image-sweep: 133 passed, 0 failed, 0 CRASHED — head 9c76519e`; workspace nextest `4262 tests run: 4262 passed (2 slow), 177 skipped` on the same head.

## TL;DR

- **Why:** a flop on `posedge clk_n` with `clk_n = ~clk` was read as an independent input clock. Without `--merge-clock-domains` the design was refused as two domains, with the flag offered; with it, the one assertion of the issue's design was VIOLATED and the `clock-domains-merged` caveat said "a VIOLATED is a run where they tick together". The two edges of one clock never tick together, and the assertion holds under Verilator (the control with the second flop moved to the rising edge fails): a definite verdict with a transfer claim the design contradicts (mununu#1324, label `soundness`). `sv cdc-lint` reported the path between the two flops as a crossing.
- **What changes:** the clock scan keys a cell clocked by a copy of a top-level input through inverters and buffers on the input and on the edge of it the cell fires on, flipped once per inverter. `posedge clk_n` is `negedge clk`; a `negedge` flop on the copy, or a copy through two inverters, is `posedge clk` — one domain. The same reading applies behind a derived clock (review of #1331, two rounds): a cell on an inverted copy of a gate's output, or a `negedge` cell on that output, is on the gate's falling edge, and for a gate (one `$and` / `$or`) the scan also reads the gate's inputs — for each clock of the list an input is a copy of, the entry says which edge of that clock the cells fire on while the gate passes it: ``g (negedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes, written as `posedge gn`: an inverted copy of `g`)``. Where that edge is the other one than the clock's own cells fire on (`posedge gn` with `gn = ~(clk & en)`; `negedge g` with `g = clk & en`; `posedge g` with `g = ~clk & en`, each beside `posedge clk`) the caveat under `--merge-clock-domains` says neither verdict transfers; otherwise the derived caveat states its two conditions (the gate passes a clock of the list onto the listed edge — read by the lift only for one `$and` / `$or`, and only as consistent; the gating can stay passing — never checked) and no longer affirms that a VIOLATED is a run of the design.
- **What you will see:**
  - the domain entry of a copy, everywhere the domains are listed (the refusal, `diagnostics.merged_clock_domains`, the caveat's `items`, `sv cdc-lint`'s `domains`): ``clk (negedge, 1 cell, written as `posedge clk_n`: an inverted copy of `clk`)`` — the input's name and edge first, then how the design wrote it; a copy on the input's own edge folds into the input's entry (``clk (posedge, 2 cells, written as `negedge clk_n`: an inverted copy of `clk`)``). A clock used directly keeps its entry as it was.
  - both edges of one input — written directly or through a copy — are refused by default in new words that offer no flag: "the design clocks storage cells on both edges of `clk` (…); … no model on one step carries both — a limit of the technique, which no flag of this verb changes (mununu#1256). Verify the cells of each edge as a design of their own, or move the cells of one edge onto the other." Before, the refusal read "the design has 2 clock domains (clk (posedge, 1 cell), clk_n (posedge, 1 cell))" and offered `--merge-clock-domains` as "that under-approximation".
  - under `--merge-clock-domains` such a design lifts; the `clock-domains-merged` caveat is the "NEITHER verdict transfers" one (`MergedClockShape::NotARunOfTheDesign`), whose detail now ends with what to do for each shape — for both edges: no flag helps, verify the cells of each edge as a design of their own. A gate that counted a VIOLATED under the flag as a finding on the design must not do so when the caveat's summary ends "neither verdict transfers to the design".
  - `sv cdc-lint`: a path between a flop on the input and a flop on its copy is no longer a row; a crossing into a flop on another input beside the copy stays, with its `source_clock` / `destination_clock` the nets the design wrote. A new note says so when a copy is present: "a clock written as a copy of an input (through inverters or buffers) is that input's clock here …". A copy through a black box stays another clock.
  - the `clock-domains-merged` caveat for a derived clock no longer says "a VIOLATED is then a run of the design". Its summary ends "a VIOLATED does only if every derived clock is a gate that passes its clock onto the listed edge and can stay passing, which the lift does not check", and its detail names the two conditions and which one the lift read. A lane that read the old sentence as a transfer must treat a VIOLATED on a merged derived clock as conditional.
  - API: `ClockDomainView` (the `domains` of `sv/cdc-lint`) gains `through: [string]`, the copies as `posedge clk_n`, and `passes: [string]`, for a derived domain driven by one `$and` / `$or` the edge of each listed clock its cells fire on while the gate passes it (`negedge clk`); both absent when empty (`docs/api-schemas/sv-cdc-lint-response.schema.json`).
- **What you must do:** nothing for a design clocked directly on its inputs. A lane that matched the two-domain refusal text on a design with an inverted clock copy now sees the both-edges refusal; a lane that counted a `cdc-lint` row between a clock and its inverted copy loses that row.

## Per consumer

- **rosf:** the refusal text and the domain entries above; a lane under `--merge-clock-domains` that treats a VIOLATED as a finding must gate on the caveat's summary not ending "neither verdict transfers to the design", and must read a VIOLATED on a merged derived clock as conditional (the caveat no longer affirms it). `cdc-lint` rows between a clock and its own inverted copy are gone.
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

Everything below is the chain's own output on the shared image (`mununu-sva:latest`, the 2026-12-10 suite), `main` cb5497f0 against this branch's head 9c76519e; seventeen designs through the CLI, by default, under `--merge-clock-domains`, and through `sv cdc-lint`.

| design (one row of the case table) | default, before → after | under the flag, before → after | `cdc-lint` rows, before → after |
|---|---|---|---|
| `inv_edge` (the issue's: `posedge clk_n`, `clk_n = ~clk`) | refused "2 clock domains", flag offered → refused as **both edges of `clk`**, no flag | VIOLATED, "a VIOLATED is a run where they tick together" → VIOLATED, "neither verdict transfers to the design." | `q → r` → none |
| `port_inv` (the inverter behind a module port) | same as `inv_edge` | same | `q → r` → none |
| `xor_const` (`clk ^ 1'b1`) | same | same | `q → r` → none |
| `mixed_edges` (both polarities across four flops) | four domains, flag offered → both edges, no flag | HOLDS, neither transfers → HOLDS, neither transfers | two rows → none |
| `true_crossing` (a real `clk_b` crossing beside an inverted copy of `clk_a`) | three domains, flag offered → both edges of `clk_a`, no flag | VIOLATED, "tick together" → VIOLATED, neither transfers | `qa → qb`, `qa → qn` → **`qa → qb` only** |
| `double_inv` (two inverters) | two domains, refused → **one domain, lifts** (HOLDS) | — | `q → r` → none |
| `neg_on_inv` (`negedge` flop on the inverted copy) | two domains, refused → **one domain, lifts** (HOLDS) | — | `q → r` → none |
| `buf_copy` | lifts → lifts | — | none → none |
| `inv_derived` (`posedge gn`, `gn = ~(clk & en)`: the issue's design one gate away) | refused as derived, flag offered → unchanged | VIOLATED, "a VIOLATED does only if every derived clock is a gate" → VIOLATED, **"neither verdict transfers to the design."**; entry ``g (negedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes, written as `posedge gn`: an inverted copy of `g`)`` (was ``gn (posedge, 1 cell, derived: driven by `$and`)``) | `q → r` → `q → r` (another clock for the lint) |
| `neg_gate` (`negedge g`, `g = clk & en`) | refused as derived, flag offered → unchanged | VIOLATED, "… only if every derived clock is a gate" → VIOLATED, **neither transfers**; entry ``g (negedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes)`` | `q → r` → `q → r` |
| `pre_inv_gate` (`posedge g`, `g = ~clk & en`: the inverter before the gate — the second review round) | refused as derived, flag offered → unchanged | VIOLATED, "a VIOLATED is then a run of the design" (still at 33c83f8d) → VIOLATED, **neither transfers**; entry ``g (posedge, 1 cell, derived: driven by `$and`, on `negedge clk` while the gate passes)`` | `q → r` → `q → r` |
| `pre_inv_neg_q` (the same gate, `q` on `negedge clk`) | refused as derived, flag offered → unchanged | VIOLATED, derived caveat (33c83f8d: "neither transfers", by the retired mixed-edges rule) → VIOLATED, the **conditional** derived caveat (Verilator: the assertion fails at t = 40 — a run of the design) | `q → r` → `q → r` |
| `inv_enable` (`g = clk & ~en_n`: the inverter on the enable) | refused as derived, flag offered → unchanged | VIOLATED, derived caveat → VIOLATED, the conditional derived caveat; entry ``g (posedge, 1 cell, derived: driven by `$and`, on `posedge clk` while the gate passes)`` (Verilator, enable low: fails at t = 35) | `q → r` → `q → r` |
| `xor_sig`, `mux_clk`, `icg_latch` (derived clocks on their output's rising edge), `bbox_inv` (black box) | refused, flag offered → unchanged | VIOLATED with the derived / black-box caveat → the same verdict; `icg_latch`'s entry gains `on `posedge clk` while the gate passes` (the latch output is no listed clock, nothing is said of it), the others' entries are unchanged; the derived caveat's summary and detail are the conditional ones, the black-box caveat's detail names the new reason and remedy | `q → r` → `q → r` |

The merged verdicts are the same before and after on every design: the change is in what the report claims of them and in which designs are refused or lifted. The Verilator oracle for the derived rows (the gate passing, 200 random cycles, Verilator 5.055 in the image): `inv_derived`, `neg_gate` and `pre_inv_gate` never fail the assertion; `pre_inv_neg_q` fails at t = 40, `inv_enable` and the `posedge g` control at t = 35. Every clock-domain test of the repository, ignored ones included, PASSes on both trees (139/139 PASS, 0 FAIL on the head, 129 PASS / 0 FAIL on `main`; the diff is exactly the ten added `x1324` tests). The Verilator row on the issue's design (the assertion never fails over 200 random cycles; the control fails at t = 35) is the recorded oracle; the tests re-lift the designs and do not simulate them, so their verdicts are model-only.

## Provenance

- Issue: mununu#1324 (box, 2026-12-11; re-measured on the issue's own design 2026-12-12: Verilator 5.051, `--binary --assert --timing`, 200 random cycles, the assertion never fails; the control with `r` moved to `posedge clk` fails at t = 35). Class: `clock-net-driver` (`docs/defect-classes.md`), the rows dated mununu#1324.
- The scan change follows the shape PR #1272 carried (closed unmerged; the caveat wording it also carried landed as #1299): the walk's inverter parity. Taken hunk by hunk against `main` as it is, not ported whole.
- Fixtures: the netlists the lift's own script wrote (`MUNUNU_KEEP_YOSYS_TMP`, `mununu-sva` 2026-12-10), one per shape, inlined in `adapter/yosys/mod.rs` (`x1324_tests`).

## Not covered here

- A design that uses both edges of one clock has no exact model (mununu#1256): refused by default, lifted under the opt-in with neither verdict transferring.
- A combinational loop on a clock net (the walk's bound): reported as `derived` by the loop's cell, as before; not measured on a real design.
- The gate's phase stops at one `$and` / `$or`: a gate of a gate is compared with the inner gate's output only (a term of the inner gate can rise at the same instant); an inverting gate (`$_NAND_`, `$_NOR_`), which the lift's script does not emit, and a `$mux`, a `$xor` or a divider record no phase — the conditional caveat, never a false claim.

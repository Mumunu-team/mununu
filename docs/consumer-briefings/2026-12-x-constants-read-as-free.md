# Consumer briefing: an `x` in the design is any value at every step, on every verb, and the report says so (2026-12)

> Source of truth: [`READ_X_AS_FREE`](../../crates/mununu-core/src/adapter/yosys/mod.rs), [`x_free_note`](../../crates/mununu-core/src/adapter/lift_decisions.rs) and [`nextless_states_as_inputs`](../../crates/mununu-core/src/adapter/btor2/parser.rs) — surface: CLI+API — every `mununu sv …` verb and its `/api/v1/sv/…` route, `mununu context …` and `mununu verify` on an RTL source

**Audience:** anyone who verifies RTL that assigns `'x` (a `default:` branch, a reset value, a don't-care), who passes `--setundef-anyseq` / `--setundef-anyconst` or their API fields, or who sets `MUNUNU_YOSYS_SETUNDEF_ANYSEQ` / `MUNUNU_YOSYS_SETUNDEF_ANYCONST`.

## TL;DR

- **Verdicts can change.** Until now every lift read an `x` constant as `0` and no report said so. A property that holds for 0 and fails for another value came back `HOLDS`. An `x` is now **any value, a fresh one at every step**, on every verb. A `HOLDS` that rested on the 0 becomes `VIOLATED`, with a trace; a cover that needed a non-zero value becomes reached.
- **The report says it.** A design with `x` constants gets an `x-read-as-free` note (level `scope-caveat`): how many, how many bits, and in `items` the first named signals they reach. It is in `notes` on `sv verify-auto`, in `lift_notes` on the other verbs (with a sentence for what that verb computes), and a line of `notes` on `sv cdc-lint`. A design with none gets no note and lifts as before.
- **`sv verify-auto` marks the rows.** A row whose verdict may need an `x` at a particular value (a `VIOLATED` assertion, a reached cover, either verdict of a formula that nests both kinds of modality) and whose cone holds one gets a `verdict-over-x` note with `property` set. The verdict is kept: it is a run of the design as written.
- **Three ways to choose a reading are removed**, with nothing in their place: the CLI flags `--setundef-anyseq` and `--setundef-anyconst` (`sv cegar`, `sv emit-btor2-per-module`), the API fields `setundef_anyseq` and `setundef_anyconst` (`POST /api/v1/sv/cegar`), and the environment variables `MUNUNU_YOSYS_SETUNDEF_ANYSEQ` and `MUNUNU_YOSYS_SETUNDEF_ANYCONST`. A request with one of the flags or fields is refused as an unknown flag or field. The variables are no longer read.
- **The remedy is in the sources.** To close a value, assign it in the RTL. To say the environment keeps a signal at one value, add an `assume` on that signal.
- **The explicit model reads a state nothing drives as an input.** `mununu context …` on an RTL or BTOR2 file, and a `verify` project with an RTL source, held such a state (an `x`, a cut point, a black box's output) at one value for the whole run. It is now free at every step there too. Each one adds input bits to that model's enumeration; a design with many can pass the input limit and is then refused with that reason.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a verdict over a design with `x` constants can move from `HOLDS` to `VIOLATED`; `notes` / `lift_notes` can carry `x-read-as-free` and `verdict-over-x` | read the rows that moved against the note's `items`; close the value in the RTL or add the `assume`; drop the removed flags, fields and variables from any script |
| **monono** | the same; a generated design that uses `'x` as a don't-care is the likely place | the same |
| **mununu-ui** | none for the `sv` verbs (no panel). A model imported from RTL can have more inputs, or be refused past the input limit | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

A lift cache (`MUNUNU_LIFT_CACHE_DIR`) needs no clearing: its key holds the lift's script, which changed.

## Provenance

- **Fixes:** #1216.
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1216_both_lift_scripts_read_an_x_constant_as_free_and_name_it`, `x1216_the_x_constants_of_a_model_are_counted_and_located`, `x1216_an_x_value_is_worded_for_what_the_reader_computes`, `x1216_a_verdict_over_an_x_constant_is_kept_and_says_so`, `x1216_a_state_with_no_next_and_no_init_is_an_input`.

## Not covered here

- A per-signal initial-value policy from an annotation sidecar (`init_policy`) was still applied by the model loader and `verify` projects when this was written; it is removed since (#1215, [the briefing](2026-12-model-loads-report-the-lift.md)).
- The note says which named signals an `x` reaches, not the source line that assigns it.
- An `x` in a declaration initializer (`logic q = 'x;`) was not measured.
- A counterexample lists the design's inputs and registers at each step, not the value an `x` took.
- Measured on one small design; how often an `x` reaches the lift on real designs, and what the added inputs cost there, was not measured.

## Addendum 2026-12-09: a dead undef of the lift's own mux trees is not an `x` of the design (mununu#1303)

> Source of truth: [`READ_X_AS_FREE`](../../crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API (every `sv` verb that lifts, `mununu verify` with an RTL source).

The first shipping of this reading also turned into free cells the undefs yosys's `proc` leaves in the mux trees it builds for `if (!rst) q <= 0; else case (q) … endcase`: the inner mux's else branch is an `x` the outer mux always overrides. A design with no `x` anywhere in its source then carried an `x-read-as-free` note naming the register, one more free cell per such register widened the exact engine's cone (three recorded verdicts went from definite to withheld on the bit cap), and the `mununu_x_*` cells reached fault sweeps and Verilator replays that have no signal for them (#1304, #1305).

- **Now** every lift script runs `opt_muxtree` right after `proc`, which removes the mux branches a select signal makes unreachable and reads no `x` as a don't-care: a dead undef makes no cell and no note; a `'x` the design writes still becomes one free cell per constant, any value at every step. The position is part of the fix: the same pass run after `dffunmap` left registers undriven (a 16-bit register written in part and its fully written neighbour: 3 states → 1), which the reading then turned into free inputs; the tool-required tier pins the state count. The pass runs inside a `keep` bracket: its roots are cells, ports and `keep` wires, and run bare it removed a mux read only by a named wire (sv2v's 64-bit sink of `assign r = c ? K : a[2:1]`) and left the wire undriven, which the reading made an anonymous free input and every property over it a refusal with the cause unattributed; the bracket marks the named nets `keep` for the pass and unmarks them after it, except the design's own `(* keep *)`, so the hierarchy snapshot carries no mark the design did not write.
- **What you will see:** a design with no `x` in its source carries no `x-read-as-free` note. The lift script's text changed, so every lift-cache entry misses once and is rebuilt.
- **Docker rebuild:** see the table at the top of this briefing; the same images, rebuilt on the commit that lands this addendum.
- **Not covered by the addendum:** a `case` that covers every value of its select and has no `default` still carries one `mununu_x_*` cell per such register and its `x-read-as-free` note (the "no arm matched" branch, dead by value coverage, which `opt_muxtree` cannot see); the reading stays an over-approximation, so no verdict changes, and the cone is one cell wider than the design: mununu#1315.

## Addendum 2026-12-11: an `x` constant in a register's cone does not withhold the trap certificate (mununu#1303)

- **Before** this addendum the trap certificate — the lane that refutes `AG EF good` (`sv verify-recoverability`, `sv verify-auto`'s recoverability rows) by a path into a closed set — was not attempted when the target register's cone held a state with no `next`, and since the reading above an `x` constant is one: on a design whose lift carries them, the row that the certificate used to refute came back ⊥ (OpenTitan edn's `edn_main_sm_recover_idle`: 73 such cells in the cone, every one the lift's own).
- **Now** the scan leaves an `x` constant out and still withholds the search on a cut point, a black-boxed output or an undriven net. Inside the search the `x` stays a fresh free value at every step: the trap must be closed for every value of every `x`, and the path into it is a run of the design as written.
- **What you will see:** such a row moves from ⊥ (with a `trap-certificate-withheld` note listing `mununu_x_*` items) to `violated`, `decided_by: trap-certificate`, with its path; the `verdict-over-x` note on the row says how many `x` constants are in its cone. A row withheld over a cut point or a black box is unchanged.
- **Docker rebuild:** see the table at the top of this briefing; the same images, rebuilt on the commit that lands this addendum.
- **Not covered by the addendum:** the ⊥ row carried no `bottom_reason` while the note said why (mununu#1319); the phantom cells themselves (mununu#1315).

## Addendum 2026-12-11: the guard `x` of a case arm is no longer a free cell (mununu#1315)

- **Before** this addendum a `case` arm whose body held a nested `if` left one `mununu_x_*` cell per arm after the lift: yosys-slang re-tests the arm's condition with a second compare cell and an `x` else arm, and the dead-branch pass (the first addendum) reasons on signal identity, so it could not see that arm dead. OpenTitan edn lifted with 219 such cells beside 225 registers and no `x` in its sources; every edn report said the design assigns `x` (`x-read-as-free`), and the free cells widened every cone (the trap certificate's withholding of the second addendum was one consequence).
- **Now** the lift merges the duplicate compares before the pass (`opt_merge` on the compare and logic cells that feed a mux select, no other cell: a compare whose result is data, such as an output `assign`, keeps its own cell, so the cone and the slice of a counterexample do not gain its line) and the pass removes the guard by its own criterion. Before the merge, the `x` constants inside those cells become free cells of their own, named like the others, so two written `x`s never share one value. The assertion shim of the edn example now drives the `unused_assert_connected` nets upstream's sec_cm macros drive, so an undriven net the shim had left is no longer blamed on the design; csrng's shim keeps its sparse-FSM macro empty (two call sites reach into the black-boxed cipher core), and its README says which nets the report still counts as undriven (the command stages' FIFO hookup nets, which no upstream macro drives either).
- **What you will see:** fewer `x-read-as-free` items and smaller counts in `verdict-over-x` — edn 219 → 6, csrng 497 → 45 (its 15 `cmd_err_ack` guard cells, its FIFOs' read data and six FIFO hookup nets stay; the classes are named in the issue); a `'x` the design writes, a `unique case` over an enum with fewer encodings than 2^n, and an index that can run past its array keep their cells. The note's wording now says what else leaves a value open: an index that can run past its array, a net left undriven. The slice of a counterexample may name, beside the line that decided a cycle, the line of another control statement that tests the same condition verbatim — a `case` arm beside an `if` on the same compare — because inside a mux select's cone the two compares are one signal after the merge; no deciding line is dropped, and a property's `involves` set is unchanged. Measured on `lane_arbiter.sv` (main c9a6015 against the fix, two properties): the deciding line 55 stays named in every cycle it was named in, and line 37, the `case` arm whose compare line 55 repeats, is named in cycle 0 of both, where that arm is not taken. Rows that decide within a budget may move with the smaller cones; the body of the pull request lists any verdict that did.
- **Docker rebuild:** see the table at the top of this briefing; the same images, rebuilt on the commit that lands this addendum.
- **Not covered by the addendum:** a `case` that covers every value of its select with no `default` (dead by value coverage; 0 on edn), the block-local-variable guard (csrng), and the yosys-slang bump that fixes the partial-write reset (mununu#1318).

## Addendum 2026-12-11 (second): a free cell nothing can observe is left out of the model (mununu#1315, R3)

- **Before** this addendum every `x` constant the lift read as free stayed a free cell even when no part of the model could tell its value: yosys-slang materialises the value-at-that-point of a variable assigned inside a `case` arm as `ite(arm_cond, value, x)` feeding the select of a nested `if` inside the same arm (the `x` is picked only outside the arm and consumed only inside it), and emits a second range check on an array read whose `x` branch no index reaches. No yosys pass reasons over a mux's select cone, so csrng kept 15 such cells (`cmd_err_ack`, five per command stage) and edn two, each widening every cone it fed and counted as an `x` the design assigns.
- **Now** `sv verify-auto` asks, once per free cell and right after the lift, whether anything the model keeps — a next-state value, a `bad`, a `constraint`, an output, or any NAMED net, since everything a later stage binds (a property atom, a sampled input, a predicate, a cut, a trace, a slice) it binds by name — can take a different value for two values of that cell, with every state and input free and equal. One satisfiability check per cell (z3, in-process, under a deterministic resource limit, never a wall clock). `unsat` is a proof over every state, reachable or not: the cell is replaced by a constant nothing reads. `sat`, a stop on the limit, or a cell past the cap leaves it free exactly as before. A written `'x` some state can observe is never touched; a user's own BTOR2 and a user's own nextless state are never candidates (the `btor2` verbs do not run the pass).
- **What you will see:** `diagnostics.dead_free_cells` `{checked, removed, removed_bits, kept, stopped}` on CLI and API; a new `x-not-observable` note (Info) when a cell was removed or left undecided, saying how many cannot be observed and, for an undecided one, which variable to raise (`MUNUNU_DEAD_CELL_RLIMIT`, `MUNUNU_DEAD_CELL_CAP`) or that there is nothing more to set; the `x-read-as-free` and `verdict-over-x` notes count the cells that stayed. Measured on the engine's own model: csrng 45 → 13 free cells (32 removed, 2 621 bits: the 15 `cmd_err_ack` guards and 17 redundant range checks on array reads; 13 kept: the six FIFO hookup nets, which are named, the five `cmd_arb_*[cmd_arb_idx_q]` reads and two 384-bit reads a named net observes), edn 6 → 4 (the two redundant range checks on the FIFO reads removed; the two hookup nets and the two 96-bit out-of-range reads kept). An undriven net a property names stays a free value: a verdict over it is over any value, never over a constant.
- **Docker rebuild:** see the table at the top of this briefing; the same images, rebuilt on the commit that lands this addendum.
- **Not covered by the addendum:** a `case` that covers every value of its select with no `default` (dead by value coverage) when its `x` IS observable (none measured); the `read_verilog` oracle's constant zero on an out-of-range read (mununu#1326); the yosys-slang bump (mununu#1318).

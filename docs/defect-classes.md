# Defect classes

> Source of truth: [`scripts/pr_review_gate.py`](../scripts/pr_review_gate.py) (`CATALOG_HEADING`: a fix's `Class: <slug>` must name a `###` heading of this file) — surface: CLI-only — a contributor instrument

The catalogue behind [`policies/fix-the-class.md`](policies/fix-the-class.md). One entry per class: **what varies**, the **cases**, what the code does on each, the **test that enumerates them**, and the fixes that have landed in the class. A fix in a class updates its entry; a fix that meets an unlisted case adds it.

The first seven entries were seeded on 2026-11-20 from the fix chains of the two weeks before. Their case tables record what those fixes covered. **They have not yet been checked against the code that produces the cases** — the first fix in each class does that and removes this caveat from the entry.

An entry's heading is `### ` followed by the slug in backticks; the gate reads exactly that.

---

### `abandoned-request-work`

**What varies:** the work an HTTP request started that can outlive its response once the request times out or the client goes away: the handler body on the blocking pool, the engine threads and per-property budgets under it, the subprocess children, a thread with no budget poll, an MCP tool call.

| Case | Behaviour | Landed |
|---|---|---|
| the blocking handler body | runs under a run budget whose cancel flag goes up when the future is dropped | mununu#1147 |
| engine threads and per-property budgets under it | children of the request's budget (`Budget::child(&current(), …)`), so they see the cancel; the fault-reach handler's budget made a child | mununu#1147 |
| a subprocess child (yosys, btormc, Pono, rIC3) | the helper polls the flag and kills the child, returning `Interrupted` with the reason | mununu#1147 |
| a solver query child (cvc5, MathSAT) | the same helper: the two runners had loops of their own that never read the run budget. The helper is the one place that spawns a member child; the member-spawning trait is private to `adapter/mod.rs`, which keeps other crates out but not the adapter's own submodules, so `policy::child_waits_go_through_one_helper_1196` holds every file to it (mununu#1196) | mununu#1186 |
| the isolated `exact-symbolic` child (`MUNUNU_ISOLATE_ENGINES`) | waited on by the helper, with the time the property's budget has left as the wall (no wall when the run has no budget) and the run-budget kill. A stop is `unknown` / `budget-expired` with a `time-budget-exceeded` note naming the property; a budget already spent, or a run already cancelled, starts no child. Before, the wait had none of the three stops and a child that ended any other way than with a verdict was reported as a crash | mununu#1196 |
| slang, yosys and sv2v with the lift timeout turned off (`MUNUNU_LIFT_TIMEOUT_MS=0`) | the helper's wait with no wall: the run-budget kill still applies. Before, turning the wall off also turned the kill off | mununu#1196 |
| the Verilator build, the reset-simulation binary, `make` for the replay testbench, clang (`codesign extract-c`), `git rev-parse` (the extraction spec's commit check) | the helper's wait with no wall: a cancelled run ends them. Open: none of the five has a wall (mununu#1223) | mununu#1196 |
| a thread with no budget poll inside one operation (an OxiDD apply) | open: stops between stages only (mununu#996) | — |
| an MCP tool call past `--request-timeout` | open: the call errors and the engine thread finishes on its own | — |

**Enumerating test:** `policy::child_waits_go_through_one_helper_1196` for the child rows — its table lists every file whose product code starts a child, how many, the helper call that waits on each and the stops that wait has, and it fails on a wait written anywhere else. `x1196_every_way_an_isolated_child_ends_has_a_row` enumerates what the isolated child's caller reports. `x1147_a_dropped_request_cancels_its_blocking_work` and `x1147_a_cancelled_run_budget_kills_the_child_it_waits_on` pin the first and third cases, and the cancelled-budget row of `x1186_every_way_a_solver_child_stops_is_named` the fourth. The two open rows have no test.

### `free-cell-in-atom-cone`

**What varies:** the kind of free (next-less) cell a property atom's cone of influence reaches in the lifted BTOR2. The exact engine must read such a cell once per step; read once in the atom and again in the transition, the verdict is neither the may- nor the must-reading of the design.

| Case | Behaviour | Landed |
|---|---|---|
| a primary input | sampled by the inputs-in-the-state lift | mununu#677 |
| a named next-less state (a `--cutpoint` net) | sampled like an input | mununu#1062 |
| a next-less state with no symbol and no alias | sampled under its synthesized name | mununu#1086 |
| a synthesized name that collides with a design cell | the atom is refused, the collision named | mununu#1086 follow-up |
| any of the above with inputs-in-the-state opted out | the atom is refused by the fan-in guard | mununu#476 |
| an undriven net, or a clock net read as data, in the cone of an existential or branching property (a cover, an `EF`, an `AG EF`) | the HOLDS is withheld: `existential-holds-over-free-leaves`, `existential-holds-over-clock-as-data` | mununu#1126 |
| a verdict recorded before that on such a cone (the corpus ledger's `usbdev_linkstate` row, an `AG EF` over a missing module's outputs) | the entry carries the real module, so the row is HOLDS on a model with no undriven net in the cone; the ledger's failure message carries the report's reason | mununu#1192 |

**Enumerating test:** none recorded. **Open:** none recorded.

### `clock-net-driver`

**What varies:** what drives a net a flop or memory port is clocked by, after the walk through inverters and buffers — read off the netlist the lift's script writes after `delete =A:mununu_missing_module; cutpoint -blackbox; flatten`, on a copy cleaned by an `opt_clean` that keeps every named net (`cleaned-netlist-coverage` below) (`ClockDrivers::root_of` → `ClockRoot` in `adapter/yosys/mod.rs`). The BTOR2 model has one implicit clock, so every root but a top-level input is an abstraction decision; the repository's rule for the lockstep reading is an explicit opt-in (`--merge-clock-domains` on the eight `sv` verbs that take it, API `lift.merge_clock_domains`), refused without it. The two black-box shapes were measured in `mununu-sva` on 2026-11-20 (the fixtures of the enumerating tests are those captures; the e2e re-lifts both). The shapes of mununu#1180 were measured there on 2026-11-22 (ten captured netlists with their hierarchy snapshots; the e2e re-lifts seven of the sources). A stub's port directions are not in the flattened netlist — yosys writes none for a cell of unknown type — so the lift's scan reads them from the hierarchy snapshot it takes before the stubs are deleted (`clock_domains_with_hierarchy`).

| Case | Behaviour | Landed |
|---|---|---|
| a top-level input, or an `inout` port | the root clock | mununu#1148 (`inout`) |
| a `$`-cell (a gating `$and`, a divider flop) | a derived domain, refused unless `--merge-clock-domains` | mununu#758 |
| `$anyseq` from `cutpoint -blackbox` (a declared or empty black-box module: a PLL, a clock gate with no body) or from `--cutpoint` on the net | a cut net: refused by default naming the root (was refused as "derived from logic" on `main`, the `--cutpoint` case included; it was accepted only at the second head of #1170); under the opt-in it lifts with the `clock-rooted-at-black-box` note | mununu#1148 |
| a non-`$` cell with no `port_directions` (a `(* mununu_missing_module *)` stub deleted after the snapshot) | a black box: refused by default naming the cell (was a silent root — the case of mununu#1148); under the opt-in it lifts with the same note | mununu#1148 |
| a non-`$` cell with `port_directions` (a hand-written fixture; no lift path found that produces it) | a black box, as above | mununu#1148 |
| the other edge of a net already used as a clock | its own domain | mununu#758 |
| an undriven net | refused by default (`undriven`; was a silent root); under the opt-in the `clock-undriven` note | mununu#1148 |
| a clock pin tied to a constant (`CLK: ["0"]` — a wire tied low, a sub-instance's clock port tied to `1'b1`) | a domain of its own, named `1'b0` / `1'b1` with one storage cell on it (the first by name): refused by default ("the clock of `q` is tied to constant 0, which has no edge"; it was not a domain at all, so cells with no clock edge lifted as if they ticked, with nothing said); under the opt-in the `clock-constant` note. `sv cdc-lint` names it in a note and says its walk reads those cells as unclocked | mununu#1180 |
| a net on the ports of `(* mununu_missing_module *)` stubs | the stub whose declared `output` the net is on is the root — a black box, as above; a stub that only reads the net is not a driver (the last stub in cell order was named, whichever way its port pointed) | mununu#1180 |
| an undriven net that also feeds a stub's `input` | `undriven`, as above (it was rooted at the stub that reads it) | mununu#1180 |
| an `inout` port of a stub, or a port of a cell no module declares (no direction anywhere) | "on a port of black box `pad`": the port may drive the net and the lifted design does not say so — refused by default naming every such cell type, sorted; under the opt-in the `clock-rooted-at-black-box` note lists them (the stub was named as the driver) | mununu#1180 |
| an `inout` port of a declared (empty) black box | measured: `cutpoint -blackbox` puts a `$anyseq` on it, so it is the cut-net row above | mununu#1180 (no code change) |
| a bit with several cell outputs (two stubs' outputs; a `$and` and a stub's output) | refused by default naming every driver, sorted ("driven by more than one cell (`$and`, `osc`)"); under the opt-in the `clock-multi-driven` note (the last cell in cell order won). Two `$anyseq` cells on one bit — two declared black boxes — stay one cut net | mununu#1180 |
| a bit with a known driver, or a top-level input, that is also on a port that may drive it | the known driver (or the input) is the root; the port is not reported — a pad that reads the clock is the common shape, and refusing it would refuse every design with one. Stated in the `SOUNDNESS:` block of `root_of` and pinned by `x1180_an_input_wins_over_a_port_of_unknown_direction`: a stub whose `inout` does drive a top-level clock input lifts by default as an input clock, and no report names it | mununu#1180 (decided, not a fix) |
| `--cutpoint` on a clock net under the opt-in | lifts as a cut root with its note (a cut clock is not a freed input: the model ticks it on every step). The `control-slice` note beside it makes its "a definite HOLDS transfers" claim only on a lift with no clock note, and names the clock notes otherwise. From mununu#1180 to mununu#1189 it kept the claim and excepted the storage cells on that clock, which left "a HOLDS transfers" standing beside the `clock-domains-merged` note that says it does not | mununu#1180; mununu#1189 (the claim withdrawn) |
| a parametrised missing module | measured: the flattened netlist keeps the cell under the module's plain name (`pll`, no `$paramod…`) and the snapshot declares it, so it is a stub like any other | mununu#1180 (no code change) |
| a snapshot that is not a netlist — a truncated file, an empty one, text that is not JSON, JSON that is not an object, no `modules` object or an empty one, a module with no `cells` object — on a fresh lift (the hierarchy snapshot or the flattened netlist) | a lift error naming the file and what is wrong with it, a mununu defect: the lift's own script wrote the file (`read_lift_snapshot` checks both with `snapshot_modules`; a missing or empty file was already refused, mununu#957). The clock scan returns `Err` for such a text and `Ok` with no domain only for a netlist with no storage cell (it returned no domains for both, so nothing was refused and nothing was noted) | mununu#1198 |
| the same damage in a lift cache entry (`MUNUNU_LIFT_CACHE_DIR`), in either snapshot | a cache miss, logged at `warn` with the snapshot and the damage; the lift runs and replaces the entry (it was a hit: a two-clock design lifted from it with no refusal by default, and with no `clock-domains-merged` note under the opt-in). A cache hit that still reaches the scan with such a netlist is a lift error, a mununu defect | mununu#1198 |
| the same damage in the hierarchy snapshot of the per-module lift's discovery pass | a lift error that names the snapshot and the damage, a mununu defect (it was an error there too, but one that named the design: "found no non-blackbox modules in the hierarchy snapshot") | mununu#1198 |
| the other readers of the two snapshots (the alias and cell-source maps of the flattened netlist; the port-direction, black-box, undefined-module and submodule readers of the hierarchy) | unchanged: each still answers "nothing found" for a text it cannot parse, and none is reached with one — every snapshot passes the check above on the way in, from a fresh lift or from the cache | mununu#1198 (no code change) |
| the reach cost of refusing a storage cell on a constant clock, and a lowering that keeps the design (the cell keeps its value) | open: not measured (mununu#1199) | — |
| which verbs carry the note | `--merge-clock-domains` is on eight `sv` verbs and every API `sv` route, and each reports what it merged: `sv verify-auto` in `notes` and `diagnostics.merged_clock_domains`, `sv cdc-lint` in `domains` and `notes`, every other verb and route (`sv verify-liveness*`, `sv verify-recoverability`, `sv cegar`, `sv check-fsm`, `sv lint`, `sv mutate`, `sv/plan`, `sv/cegar`) in `lift_notes` — the `clock-domains-merged` caveat and one note per free-source root, from the function `sv verify-auto` builds its own with. A free-source clock lifts under the opt-in on every verb. Before, those verbs dropped the domains: a derived or multi-domain lift shipped a lockstep verdict with nothing in its report, and a free-source clock was refused there (the containment of #1170, `report_clock_roots`, retired here) | mununu#1148; mununu#1181 |
| what each verb's command prints | the API rows read each route's response, and the scan holds that no caller drops a lift's notes; neither sees what a command prints. Over the binary, one row per verb and mode (`every_sv_verb_under_merge_clock_domains_prints_the_merged_domains`, tool-gated, in the CLI crate's tests): on a two-clock design the printed report carries the merge where that verb carries it, on a one-clock design it carries none. The table's verbs are held equal to the verbs whose help lists the flag (`every_sv_verb_that_takes_merge_clock_domains_has_a_row`, on every host) | mununu#1201 |
| a lift entry that returns the model alone (`sv_to_btor2`, `sv_discover_state_cells`, `translate_sv`) | refuses the opt-in before any tool runs, as a mununu defect: it has no report to say so in. No surface passes the opt-in to one today | mununu#1181 |
| the default refusal (several domains, a derived clock, a free-source clock) read on an operation that does not take the flag: `sv discover`, `POST /translate` with `sv-yosys`, `verify project`, `context import` (the three entries above) | the last sentence says first that the operation has no opt-in (a mununu limitation), then names the seven verbs on which the flag accepts the merged model. The lift is told which kind of surface asked (`MergeOptIn`); the policy tests hold the named verbs to the verbs' definitions, in both directions. Before, the sentence read as if the reader's own verb took the flag ("on `sv verify-auto`" on `main`, "on the `sv` verbs" at the first head of #1200) | mununu#1181 (the cross-review of #1200) |
| a plan with no property to plan (`sv/plan`, `sv verify-auto --plan-only`) | the plan stops before the lift, so there is no lift to report and no `lift_notes` | mununu#1181 (no code change) |
| `sv cegar` on the CLI | takes the shared lift arguments of the other lifting `sv` verbs, the opt-in among them, and reports what the lift did in `lift_notes`; the refusal of a multi-clock design names the verb among those that take the flag. `every_sv_verb_that_takes_the_merge_flag_takes_every_lift_argument` holds every verb with the flag to the whole set. Before, the command took a file, `--source` and `--top` only, and the refusal there said the verb had no opt-in | mununu#1190 |
| the per-module lift (`sv emit-btor2-per-module`, `verify project` with `multi_module = true`) | no clock scan at all: a multi-clock, derived-clock or free-source module lifts onto one clock with nothing said: open | mununu#1191 (open) |
| the lift's other decisions on those verbs (a cut module, a cut point, a parameter override, a retried lift, a flop stub) | a class of their own, [`lift-decision-report`](#lift-decision-report): each verb's `lift_notes` carries them after the clock notes, and a cut note claims an over-approximation only on a lift with no clock note | mununu#1189 |
| `sv cdc-lint` (forces the merge; lints the domains) | reports the roots: a free-source clock lints, its root named in a note ("classified as from an independent clock"); before #1170 it linted with no note | mununu#1148 (the fourth cross-review found the refusal there) |

**Enumerating test:** `x1148_a_clock_with_no_driver_is_named_in_the_lint_notes` (cdc-lint), `every_lift_that_can_merge_clock_domains_reports_them` (policy: the lift entries that drop the domains refuse the opt-in, and every caller of the one that returns them is listed with its report), `every_clock_root_kind_is_classified_and_described` (exhaustive match over `ClockRoot`, one net per kind, the `inout` port included) and `the_two_black_box_shapes_are_free_roots_not_derived_domains` (the captured shapes: refused by default, accepted under the opt-in); the note's seam: `x1148_a_free_source_clock_is_a_soundness_caveat_with_its_cell`; the real lift on both shapes: `e2e_a_black_box_clock_is_refused_unless_merged_and_its_root_is_classified` (image). For mununu#1180: `x1180_every_open_clock_net_shape_is_classified_from_the_captured_netlists` (ten captures, each with the root the lift gives it and the root with no snapshot), `x1180_the_root_does_not_follow_the_cell_order`, `x1180_a_constant_clock_domain_counts_its_cells_and_names_the_first`, `x1180_each_new_root_is_refused_in_its_own_words_unless_merged`; the notes' seams `x1180_each_new_clock_root_has_its_own_note` and `x1180_the_control_slice_claim_is_made_only_without_a_clock_note` (reworked by mununu#1189: every domain shape that yields a clock note, and the two that yield none); the real lift: `e2e_every_open_clock_net_shape_is_classified_by_the_real_lift` (image). For mununu#1181: `e2e_x1181_every_sv_route_reports_the_merged_clock_domains` (image; one row per route and mode on a two-clock design, and the one-clock control with no `lift_notes`), `e2e_x1181_without_the_opt_in_a_two_clock_design_is_still_refused`, `x1181_every_merged_shape_has_the_caveat_and_every_free_root_its_note` (the builder over the three merged shapes and every `ClockRoot` kind), `x1181_verify_auto_and_the_other_verbs_word_the_merge_the_same`, `x1181_every_model_only_lift_refuses_the_merge_opt_in`, `x1181_a_clock_refusal_names_the_opt_in_where_the_caller_can_take_it` (every refused shape on both kinds of surface), `e2e_x1181_a_model_only_lift_says_it_has_no_merge_opt_in` (image; the three entries and the reporting one), `the_clock_refusal_names_every_verb_that_takes_the_merge_flag` (policy: no verb with the flag is left out of the sentence), `every_pinned_report_of_a_lifting_sv_verb_has_optional_lift_notes` (policy: the nine pinned report schemas) and the CLI's `x1181_a_hand_built_report_carries_the_lift_notes_and_omits_an_empty_list` / `x1181_the_plan_text_prints_each_lift_note_with_its_level`. For mununu#1198: `x1198_the_clock_scan_tells_a_damaged_snapshot_from_a_design_with_no_storage_cell` (one netlist with a clock, one with no storage cell, and every damaged text with the damage it is reported as; the scan and the shared predicate agree on each), `x1198_the_lift_refuses_a_snapshot_that_is_not_a_netlist` (the fresh lift's door: a missing file, a good one, each damaged one), `x1198_a_cache_hit_with_a_damaged_netlist_is_not_a_lift_with_no_clock` (a two-clock netlist: refused by default and lifted with two domains under the opt-in when intact, a lift error under both when damaged) and, in `lift_cache.rs`, `x1198_an_entry_with_a_damaged_snapshot_is_a_miss_and_is_replaced` (both snapshots by every damaged text); the real lift's snapshots pass the check in `e2e_lift_cache_second_lift_is_a_hit_with_identical_artifacts` (image; the second lift is a hit only if both stored snapshots are netlists).

### `cleaned-netlist-coverage`

**What varies:** what reads a storage cell, which decides whether a copy of the design cleaned by yosys's `opt_clean` still holds it. `opt_clean` keeps the cone of the output ports. `write_btor` writes more: the cone of the output ports and of every wire whose name does not start with `$` (a named wire becomes a named node and pulls its drivers in). So a copy cleaned by a bare `opt_clean` holds less than the model, and whatever reads the copy answers for a smaller design. The lift cleans two copies: the one the clock scan reads (`clocks.json`, which `sv cdc-lint`, the source map and the counterexample slice read too) and, on the backend's "topological loop" error, the design the retry writes the model from. Since mununu#1229 one pass marks every named net `keep` before each `opt_clean` (`KEEP_NAMED_NETS` in `adapter/yosys/mod.rs`), which is the backend's rule. A keep on every storage cell was tried first and rejected: it counts a flop the model has dropped (the `--cutpoint` row below). Each row was run by hand with the yosys of `mununu-sva` (0.68+120) on 2026-11-23, on the sources of the enumerating test; the design is two flops on two clocks, and the row says what reads the second domain's storage.

| Case | Behaviour | Landed |
|---|---|---|
| an output port reads it | in the model and in the copy: two domains, refused by default | already correct (mununu#758; `e2e_two_clock_design_is_refused_at_lift`) |
| only an assertion reads it (the lift reads the design with the assertions left out, so yosys sees no reader) | in the model by its name; it was not in the copy, so the design lifted as one domain with no refusal and no `clock-domains-merged` caveat, and a `holds` was given. Now two domains | mununu#1229 |
| the design has no output port | the same | mununu#1229 |
| nothing reads it and it has a name | the same: the backend writes a named register, and a property can name it | mununu#1229 |
| `--cutpoint` on the only output port's net | the same (the cut leaves the second domain's register with no output to reach) | mununu#1229 |
| `--cutpoint` on the crossing flop's own net | the cut net takes the name and a free value, and the flop behind it, now on a net with no name, is not in the model: one domain, accepted before and after. This is the "cut the crossing" recipe, and the row that rejected a keep on every storage cell | already correct, now pinned |
| a memory read through a named net that only an assertion reads | in the model with its `next`; it was not in the copy. Now two domains (the memory's write clock) | mununu#1229 |
| a memory nothing reads | not in the model, not in the copy: one domain | already correct, now pinned |
| a register whose only name starts with `$` (an escaped identifier) | not in the model, not in the copy: one domain | already correct, now pinned |
| a latch, enabled by an input, that nothing reads | in the model as a state with no name of its own; a latch has no clock pin, so it is no cell of the scan and the design reads as one domain (`e2e_a_latch_enabled_by_the_clock_level_withholds_its_violation` is the latch's own test) | unchanged |
| the backend-loop retry (the second cleaned copy) | it ran a bare `opt_clean` before `write_btor` and dropped every register no output port reads from the MODEL: 16 of the 222 registers of OpenTitan `csrng` and 234 named nodes of its BTOR2 (by hand, the same yosys and date). A property over one of them did not resolve; the note said "the same design". Now the retry keeps the named nets first and writes the registers of the first script | mununu#1229 |
| the same designs on `sv cdc-lint` | the flop rows: the domain is listed and the crossing classified. The memory row: the domain is listed, and since mununu#1230 the write port is a storage cell of its clock, so the crossing into it is classified (class `netlist-cell-kind-coverage`) | mununu#1229; mununu#1230 |
| the per-module lift (`sv emit-btor2-per-module`, `verify project` with `multi_module = true`) | no clock scan at all: open | mununu#1191 (open) |
| a lift cache entry stored before the change | a miss: the entry's key holds the script text, which changed. The lift runs and stores a new entry | mununu#1229 (no code change) |

**Enumerating test:** `e2e_x1229_the_scan_counts_a_domain_exactly_when_the_model_holds_its_storage` (the ten reader rows: for each, whether the model holds the storage, the number of domains, and that the default lift refuses exactly when there are two), with `e2e_x1229_the_backend_loop_retry_writes_every_register_of_the_first_script` (the retry) and `e2e_x1229_cdc_lint_sees_a_domain_whose_storage_no_output_port_reads` (the lint); all three need yosys and run in the image. Without yosys: `x1229_every_opt_clean_of_the_lift_runs_right_after_the_keep_pass` (every script the lift builds or retries: no `opt_clean` without the keep pass before it) and `x1229_the_scan_counts_a_domain_whose_storage_no_output_port_reads` (the scan on the two captured snapshots). **Open:** mununu#1191.

### `netlist-cell-kind-coverage`

**What varies:** the kind of cell in the flattened snapshot that `sv cdc-lint` walks. The lint goes from storage to storage through logic. A cell kind that no walker knows ends the walk at that cell, and the report says `holds` about what lies behind it. The kinds are what yosys leaves after the lift's `proc`, `memory_collect`, `flatten` and the cleaning pass. Since mununu#1230 the netlist reader (`Netlist::new` in `adapter/cdc_lint.rs`) writes a memory into the two kinds every walker already knows, a storage cell and a logic cell, so that no walker has a memory case of its own to forget. The "before" of each memory row was run on 2026-11-23 with `mununu sv cdc-lint` built from `main` at `df663d93` and the yosys of `mununu-sva` (0.68+120).

| Cell kind | Behaviour | Landed |
|---|---|---|
| an edge-clocked register (`CLK` and `Q` pins) | a storage cell on its clock; `D`, `EN`, `SRST` and `CE` are what it captures | already correct (`a_two_flop_synchroniser_holds_and_logic_before_it_is_violated`) |
| a register with an asynchronous set, reset or load pin | read as a register; the pin is not followed, and a note says so | already correct, now pinned |
| a register whose clock pin is a constant | it never clocks: it captures nothing, and its output is no source | already correct, now pinned |
| a latch (`Q` and no `CLK`) | not followed; the latch note | already correct, now pinned |
| a logic cell | on the path; `$buf` and `$pos` are wires, and a `$mux` select is told from its data inputs | already correct (`a_capture_read_by_logic_is_unsynchronized`) |
| a memory's clocked write port | it was not read: a value captured by the port's enable, address or data was no crossing, and a design whose second clock only wrote a memory was "one clock net", `holds`. Now a storage cell on the write clock, with the three pins as what it captures | mununu#1230 |
| the word a memory stores | it was no source: a register reading it on another clock got no row. Now the `dual-clock-memory` row (`unknown`) | mununu#1230 |
| a memory's unclocked read port | it was no logic: a read address from another domain was not on the path to the read data. Now logic over the address and the stored word | mununu#1230 |
| a memory pin that reads a synchroniser's first stage | the pin was no reader, so the chain looked clean and the row said `synchronized`, `holds`. Now the stage has two readers and the row is `unsynchronized`, `violated`, as for a register in the memory's place | mununu#1230 |
| a memory in the cone of a bus's source register | the cone walk ended at the memory, so the gray-step check ran on a source that read another domain. Now the row stays `unknown` and names the memory | mununu#1230 |
| a memory with write ports on more than one clock | no row. Now one `dual-clock-memory` row | mununu#1230 |
| a memory's clocked read port | the one memory shape that was read (the row compared read clocks with write clocks); the lift's script gives none, because it runs no `memory_dff`. Now a register on the read clock that captures the address and the stored word | mununu#1230 |
| a memory's write port with no clock | none was seen: yosys writes a latch-written memory as latches. If one appears it is not followed, under the latch note | mununu#1230 |
| a memory with no write port | logic over its read address | mununu#1230 |
| a memory whose pins do not split into its ports, or a memory port left uncollected (`$memrd`, `$memwr`, `$meminit`) | none was seen: the lift's script collects every memory. If one appears it is named in a note that says it is a mununu defect, and it is not read as anything else | mununu#1230 |
| a black-boxed module | a cut net: its outputs are unclocked leaves, and a note names the modules | already correct, now pinned |
| a net cut with `--cutpoint` | an unclocked leaf, by the user's own declaration; the cut is reported with the lift's other decisions | mununu#1189 |

**Enumerating test:** `x1230_every_way_a_memory_takes_part_in_a_crossing_has_its_row` (fifteen designs on the snapshots the lift's script gives for them, each with its rows) and `e2e_x1230_every_memory_case_has_its_row_through_the_real_lift` (the same sources through the real lift, in the image), with `x1230_storage_the_lint_does_not_follow_is_under_a_note_or_stores_nothing` (the asynchronous pin, the latch, the constant clock), `x1230_a_memory_cell_the_lint_cannot_read_is_named_in_a_note`, `x1230_an_unclocked_write_port_is_under_the_latch_note`, `x1230_a_memory_with_no_write_port_is_logic_over_its_read_address`, `x1230_a_clocked_read_port_is_a_register_on_its_read_clock`, `x1230_a_word_stored_on_another_clock_is_in_a_register_s_cone` (the gray-step precondition) and `e2e_x1230_a_value_through_a_black_box_is_under_the_black_box_note`.

### `lift-decision-report`

**What varies:** two things. First, what a SystemVerilog lift decides besides the model — enumerated from what the lift is asked and what it returns (`YosysOptions`, `SvLiftResult` in `adapter/yosys/mod.rs`, and the flop stubs `sv verify-auto`'s lift adds): the modules it cut because the sources hold no body for them, the nets the request asked it to cut, the parameters the request set, whether its yosys script ran twice, the flop primitives it supplied a model for, the clock domains (their own class, [`clock-net-driver`](#clock-net-driver)), the sources a lift override replaced, and the value it reads an `x` constant as. Second, the verb or entry whose result is read on that model: a decision is a fact about the model, so a report that drops one states a result on a design the reader did not ask about. What a cut means is not the same for every verb — a free net is an over-approximation, which keeps a HOLDS of a property over every run, keeps neither verdict of `AG EF`, and for a scan or a lint changes what was looked at — so the note is worded per reader (`LiftReader` in `adapter/lift_decisions.rs`, one exhaustive `match`). The two meet in the clock notes: a model that ticks every clock on every step lacks runs of the design, so a lift with a clock note and a free net is neither an over- nor an under-approximation, and each reader has a second wording for that case (a second exhaustive `match`).

| Case | Behaviour | Landed |
|---|---|---|
| a module with no body (a declared or empty black box, a missing module the lift stubbed) | the `blackbox-cut` soundness caveat naming the modules, in `lift_notes` on `sv verify-liveness` (all three shapes), `sv verify-recoverability`, `sv check-fsm` (both modes), `sv lint`, `sv mutate` (with and without `--list`), `sv/plan`, `sv/cegar`, and as a line of `notes` on `sv cdc-lint`. Its detail says what a free net means for that verb's result. Before, only `sv verify-auto` said it | mununu#1189 |
| a cut point the request asked for (`--cutpoint`, API `lift.cutpoints`) | the `control-slice` scope caveat naming the nets asked for, on the same verbs, worded the same way per verb | mununu#1189 |
| a parameter the request set (`--param`, API `lift.params`) | the `parameter-override` scope caveat with one `NAME=VALUE` item each, on the same verbs; one wording for every verb, `sv verify-auto` included (its own said "verdicts"; a lint and a plan have none) | mununu#1189 |
| a lift whose yosys script ran a second time (every named net marked kept, then `opt_clean`, spliced before `write_btor` after the backend's topological-loop error; mununu#1229) | the `lift-retry` info note with the reason, on the same verbs; one wording for every verb. `sv cdc-lint` says its netlist is written before the retried step | mununu#1189 |
| a flop primitive the sources do not define, lifted with a behavioural model (only `sv verify-auto`'s lift supplies one; `sv/plan` and `sv mutate` share that lift) | the `flop-stub` info note on `sv/plan` and `sv mutate`, from the function `sv verify-auto` builds its own with. On the other verbs such a primitive is a module with no body: the first row | mununu#1189 |
| the clock domains (merged under the opt-in, a clock with no driver the model can follow) | reported since mununu#1181; they lead `lift_notes`. Under any clock note (the merge, or one of the four root kinds) neither cut note claims that the model has every run of the design: it names the clock notes, and for the four readers whose result would transfer from an over-approximation (`sv verify-liveness`, `sv check-fsm` in both modes, `sv/cegar`) says that none transfers on its own. `sv verify-auto`'s own `control-slice` note follows the same rule. At the first head of the pull request the cut notes made the claim beside `clock-domains-merged`, and `sv verify-auto`'s had done so since the opt-in existed: one report with two caveats that contradicted each other | mununu#1181; mununu#1189 (its cross-review) |
| `sv verify-auto` | already reported every row above in `notes`; the note kinds are unchanged and `x1189_verify_auto_reports_the_lift_decisions_under_the_shared_kinds` holds them to the shared ones | mununu#1189: the two shared wordings, and the `control-slice` claim under a clock note (the row above) |
| a report that holds the results of two readers (`sv check-fsm --liveness`: the encoding scan in `registers`, the inventory in `liveness`) | one lift and one set of notes, whose cut notes state the rule of each part by field name. At an earlier head of the pull request the CLI and the API lifted twice and returned the inventory of the second lift under the notes of the first, which were worded for the scan alone. That was a silent path: the second lift's notes were dropped where its result was read (`.result` off the call), and nothing in the report said a second lift had run or what it had decided, so a cut net in the inventory read as covered by the scan's rule. One core entry now lifts once and picks the reader from the request, and no other request shape has two readers | mununu#1189 (its image e2e, the row `sv/check-fsm (liveness)`) |
| a plan with no property to plan | stops before the lift: no lift, no `lift_notes` | no code change |
| a source replaced by a lift override (`--lift-override`, API `lift.lift_overrides`) | applied on every lifting verb and named in no report, `sv verify-auto`'s included: open | mununu#1214 (open) |
| the reading of an `x` constant (0 by default; free per step or per run where a verb has the flag) | in no report: open | mununu#1216 (open) |
| a per-signal initial-value policy from an annotation sidecar (`YosysOptions::init_policy_overrides`; only the CLI's model loader and `verify project` pass one, and both return the model alone) | in no report: open, with the model-only lifts | mununu#1215 (open) |
| the level of `control-slice` when the result read on the cut model is an alternating one (`sv verify-recoverability`, a nested formula of `sv/cegar`, an `AG EF` row of `sv verify-auto`) | a `scope-caveat` on every verb, `sv verify-auto` included, though neither verdict transfers; the detail says so. Whether the level should follow the property: open | mununu#1219 (open) |
| the lifts that return the model alone (the CLI's model loader and `POST /translate` with the `sv-yosys` adapter, `context import`, `verify project`, `sv discover`, the per-module lift) | drop the cut modules and the retry: open | mununu#1215 (open) |
| `sv cegar` on the CLI | lifts the way the other verbs do and carries the rows above in `lift_notes` (JSON) or as lines after its report (text). Before, it lifted through a model-only entry and took none of the shared lift arguments | mununu#1190 |
| a cut point the lift did not apply (a name outside the net grammar is skipped; a name that matches no net) | the note lists the nets *asked for* and says so ("requested", "a net cut there"): the lift does not return which names it cut. `sv verify-auto`'s own note says "cut" for every name asked for. Open | mununu#1217 (open) |
| the frontend, a lift-cache hit | not decisions: one frontend in the product, and a hit serves the model the same request lifted before | — |

**Enumerating test:** `x1189_every_reader_reports_every_lift_decision` (`adapter/lift_decisions.rs`): every decision × every `LiftReader`, each alone and all together, asserting kind, level and items; `x1189_a_free_net_is_worded_for_what_the_reader_computes` holds the per-reader consequence to be the reader's own (and the three notes with one wording to be the same for all); `x1189_a_clock_note_withdraws_the_cut_notes_claim` is the clock-note table (the merge alone, the merge with each root kind, each root kind alone, and the control with none) over every reader, `x1189_a_clock_note_changes_the_rule_of_the_readers_that_transfer` holds the readers with a second wording to be exactly the four that transfer, and `x1180_the_control_slice_claim_is_made_only_without_a_clock_note` is the same table for `sv verify-auto`'s note, built from the domains a lift returns; `x1189_cdc_lint_has_a_line_for_every_lift_decision` is the lint's table; `x1189_the_decisions_of_a_report_are_its_diagnostics_and_the_request` pins the seam `sv/plan` and `sv mutate` read through. The image's `e2e_x1189_every_sv_route_reports_the_cuts_and_the_parameters_of_its_lift` lifts one design with a bodiless module, a cut point and a parameter through every `sv` route and wants the three notes on each, with the rule of that route's verb in the two cut notes (the seam from a route to its reader); `e2e_x1189_under_merged_clock_domains_no_route_claims_a_cut_transfers` lifts two merged clock domains with a cut point through every route. The retry cannot be forced on a small design, so it is covered at the seam only. `policy::merged_clock_domains_reported_1181` holds every lifting caller to the one builder, and its `no_product_code_reads_a_lifts_result_and_drops_its_notes` covers the silent path of the two-reader row for every call that returns a lift's result: every read of a field named `result` in product code is listed with what it is read off, and every place that takes a lift's result apart names its `lift_notes`.

### `initial-cube-doubt`

**What varies:** why the predicate-cube engine kept a candidate initial cube it could not prove infeasible at cycle 0. Keeping it is right for `holds` and wrong for `violated`.

| Case | Behaviour | Landed |
|---|---|---|
| the cycle-0 query was inconclusive | a `violated` read only there is withheld; host-dependent | mununu#1085 |
| the run budget was spent | withheld; host-dependent; the remedy names the setting that set the budget (`budget-remedy-knob`) | mununu#1085, mununu#1197 |
| a design `init` did not encode | withheld; reproducible | mununu#1061, mununu#1085 |
| a memory `init` did not encode | withheld; outranks an inconclusive query; remedy per cause | mununu#1085, mununu#1106 |
| the candidate set proved empty | withheld; its own remedy | mununu#1085 |
| the verbs' own cube ladder (`sv` / `btor2 verify-recoverability`, `btor2 verify --engine cube`): a predicate over a name that is a wire or an output, not a state cell or an input | its start value is read off the model when every start state agrees on it (`c = rstn ? cell : 0` with `rstn` starting at 0 is 0); otherwise both truth values over-approximate the start set and a `violated` read only there is `unknown`. Before, a name with no `init` was read as free whatever it was, and a start state the design does not have shipped as `violated` with no trace | mununu#1277 |

**Enumerating test:** none recorded.

### `post-reset-value-source`

**What varies:** what the next-value of a state cell with no `init` line reads during the one reset-asserted cycle from which [`inject_reset_init`](../crates/mununu-core/src/adapter/btor2/reset_init.rs) derives the post-reset state. The pass has one reader since mununu#1283: a three-valued evaluation of the model with the reset inputs at their asserted level and every state cell and other input unknown (`bit_blast::known_values`). A cell gets an `init` when its next-value is known under that evaluation, and stays free otherwise. Before, the pass had two readers (a simulation of the reset cycle from zero, and, for a model that reads a memory, the literal on the reset mux's arm), and each row below records what they did. A made-up start value narrows the start set, which is unsound for `holds`. A free cell is a start value the design does not set: `holds` is for every such value, and a `violated` from one is a run of the design as written, which `sv verify-auto` reports with the registers named (`free-start-values`, `violated-from-free-start`). Until mununu#1283 it withheld that `violated` (`unestablished-initial-state`).

| Case | Behaviour | Landed |
|---|---|---|
| the reset arm is a literal (`if (!rst_ni) q <= 5;`) | `init` at the reset value, on both readers | mununu#578 |
| the reset arm is computed from constants alone | `init` at the computed value, with or without a memory in the model. The mux-arm reader read literals only and left such a register free in a design with a memory | mununu#578; mununu#1280 (pinned); mununu#1283 (memory designs) |
| the reset is read through a negated operand | `init` at the reset value | mununu#1280 (pinned) |
| no reset reaches the cell: it holds, toggles or counts from its own value (`always_ff @(posedge clk) if (en) q <= !q;`) | left free on both readers. The simulation reader wrote the value one cycle from zero left in it (`init 0` for the toggle), and a `holds` rested on that power-up | mununu#1280 |
| no reset reaches the cell: it loads a data input | left free (the simulation reader wrote the 0 it had put on the input) | mununu#1280 |
| the reset arm is the cell itself (it holds through reset) | left free on both readers (the simulation reader wrote 0) | mununu#578 (mux arms); mununu#1280 (simulation) |
| no reset reaches the cell: it copies a register that has one | left free: after one reset cycle it holds that register's power-up value, not its reset value | mununu#1280 |
| the reset mux is chosen by a cell with no reset | left free | mununu#1280 |
| a value fixed by the reset through an absorbing operand (`and(rst, q)` under `rst = 0`, `or` with all ones) | `init` at that value since mununu#1283 (left free before) | mununu#1283 |
| an `ite` whose condition is unknown and whose two arms agree | left free: the rule reads less than the design allows, on the sound side | mununu#1280 (decided, not a fix) |
| the reset value is read from a memory word | left free: the word's value is not known | mununu#1283 (pinned) |
| a cell that already carries an `init`; an array-sorted cell; a cell with no `next` (a `--cutpoint`, a black-box output) | untouched | mununu#578 |
| a register wider than 128 bits with a reset value | the value is written in full by both readers: the simulation reader reads the cell at its width, and the mux-arm reader evaluates the literal at the cell's width (a `ones` and a negative `constd` included, which it used to skip). Before, the simulation reader wrote the low 128 bits: a 200-bit register reset to `1 << 199` started at 0, and an assertion that the bit is set was `violated` | mununu#1284 |
| a design with no reset at all under `sv verify-auto` | every init-less cell is free, and the `free-start-values` note names them. Before, each started at 0 (the `setundef -zero` power-up) and the report did not say so; a `holds` could rest on that 0 | mununu#1283 |
| the explicit lift of `btor2 verify` (`bit_blast::apply_auto_reset`) | one reset cycle from zero in every cell, the same stand-in, written into the single start state: open | — |

**Callers of the pass** (each now meets a free cell where it met a made-up value): `sv verify-auto` (a `holds` is sound; a `violated` is reported, with a `violated-from-free-start` note naming the registers); `verify-recoverability` under a pinned reset and the assumption search's operational model (`recoverability.rs`); `sv check-fsm` (`fsm_scan.rs`, whose notes already say an entry may rest on a free value); `sv cdc-lint`'s Gray-step check (`cdc_lint.rs`). What the last three report over a free start cell was not measured for this fix: open.

**Enumerating test:** `every_source_of_a_post_reset_value_is_an_init_or_left_free` (`adapter/btor2/reset_init.rs`) holds the simulation reader to the first eight rows; `x1280_a_register_no_reset_reaches_is_left_free` pins the issue's lift. `x1284_a_reset_value_is_written_at_the_registers_full_width_with_or_without_a_memory` holds the wide-register row, over the literal's spelling. `x1283_a_computed_reset_value_is_read_in_a_design_with_a_memory` holds the computed-value and memory-word rows; `x1283_a_violated_from_a_free_start_value_stays_violated_and_names_the_registers` and `x1283_the_free_start_note_says_when_no_reset_was_found` (`adapter/slang/verify_auto.rs`) hold the report. `a_cutpoint_state_is_left_free_because_no_reset_reaches_it` and `no_op_when_init_already_present` hold the untouched rows.

### `lift-script-path`

**What varies:** the paths the lift writes into the one yosys `-p` script (and the `-l` log argument), and whether the command that reads each strips quotes (yosys's own commands do; `read_slang` takes the token verbatim, measured 2026-11-20 on mununu#1138). Since mununu#1138 yosys runs inside the staging directory, so every path the caller supplies must be absolute by the time it is written. The same question has a second reader since mununu#1176: a path that reaches a Verilator build, as the directory `make` runs in (Verilator's `verilated.mk` refuses a `$(CURDIR)` with whitespace, whatever the files are called) or as a word of the generated Makefile.

| Case | Behaviour | Landed |
|---|---|---|
| a staged source, the staging directory's `-I`, the `write_json` / `write_btor` outputs | relative to the staging directory yosys runs in; the temp dir's path never reaches the script | mununu#1138 |
| a caller include directory (`read_slang -I`, verbatim) | staged as a link inside the staging directory (`inc0`, `inc1`, …) and the script names the link, so the caller's path never reaches `read_slang` — whitespace included; an empty path is refused naming `--include-dir` (a missing directory is slang's own warning, as before). Without symbolic links (not unix) the absolute path is written and whitespace, quotes and `;` are refused as before | mununu#1133, mununu#1138 |
| a caller include directory given relative (`inc`, `.`, `rel/inc2`, and the one-component `rtl` that `--design-dir rtl/` derives from each unit's parent) | joined onto mununu's working directory before it becomes the link's target (or the `-I` token without links), since yosys runs inside the staging directory, where a relative target dangles; an unreadable working directory is a refusal naming `--include-dir` | mununu#1138 (the third cross-review found the one-component case dangling) |
| the lift-cache key's view of the include directories | the manifest (format 4) carries them in search order beside the sorted walked files, so `-I A -I B` and `-I B -I A` with a shadowed header are two keys | mununu#1138 (the third cross-review found the order lost) |
| a source location inside a header reached through an include link | reads the link's name (`inc0/defs.svh`) where it read the caller's path; only the primary is mapped back (`name_staged_primary`) — open | mununu#1138 (disclosed in the briefing) |
| a per-module output path (`write_btor`, the per-module log) | made absolute (a relative `--output-dir`, or the CLI's default: the source's parent, empty for a bare file name, resolve against mununu's working directory); quoted as one token when it carries a space; refused for a `"` or a line break | mununu#1138 |
| the dev-only oracle's `read_verilog` sources | quoted as one token | mununu#1138 |
| a top module, parameter or signal name | validated against its grammar before the script, on the single-design lift (`plan_lift`) | mununu#1133 |
| the staging root itself (`MUNUNU_LIFT_STAGING_ROOT`, `TMPDIR`) | made absolute before the per-call directory is created | mununu#1138 |
| the yosys binary (`MUNUNU_YOSYS_PATH`) and the slang plugin (`MUNUNU_YOSYS_SLANG_PLUGIN`) | a relative path with a separator (`./oss-cad-suite/bin/yosys`, `tools/slang.so`) is joined onto mununu's working directory before yosys moves into the staging directory; a bare name stays a `$PATH` / plugin-search lookup | mununu#1138 |
| mununu's own Verilator work directory (the reset simulation that seeds the initial state) | created under the staging root (`MUNUNU_LIFT_STAGING_ROOT`, else the system temp directory), no longer under `temp_dir()` directly; a root whose path has whitespace is refused before the directory is made, the seeding step is skipped and its warning names the variable | mununu#1176 |
| the HTTP replay's scratch directory (`emit_testbench` + `replay`) | the same root; under a whitespace root the row says `replay: unavailable — …` and names the variable, and the bench text still arrives | mununu#1176 |
| the CLI's `--emit-testbench DIR` | the files are written; with `--replay` the row says `replay: unavailable — …; pass --emit-testbench a directory whose full path has none` before `make` starts; without `--replay` a note on stderr says `make` will not build there | mununu#1176 |
| a source path the bench's Makefile would name (whitespace, a quote, `$`, …) | no bench: `trace.replay.not_generated` carries the reason and the CLI prints `replay testbench: not written — …` (it used to end in a log line and a report that read as "no counterexample with a path") | mununu#1176 |
| a top module name a Makefile word cannot carry (`$`) | no bench, said the same way: a mununu limitation, nothing to change in the design | mununu#1176 |
| the Verilator binary's path (`MUNUNU_VERILATOR_PATH`) in the bench's Makefile | written quoted (`"$(VERILATOR)"`) | mununu#1176 |
| the bench's clock name (`--tb-clock`, `tb_clock`; the default search only tries port names), written into `tb.cpp` as a member of the model and into `replay.gtkw` | a port name (a letter or `_`, then letters, digits, `_`) or no bench, said like the source-path row, with the surface's own remedy (`--tb-clock` / `tb_clock`) | mununu#1206 (2026-11-22) |
| the pinned reset's name (from the lift), written the same way | the same grammar or no bench: a mununu limitation, nothing to change in the design | mununu#1206 |
| an input port the trace drives, written into `tb.cpp` as a member of the model | outside the port grammar: left undriven and listed in `skipped` (and in the bench's header) with its reason | mununu#1206 |
| a register the trace names, written into `tb.cpp` inside a string literal and as an expression | port names joined by `.` with element indices at the end (`u_sub.cnt`, `mem[3]`); anything else — an escaped identifier, an index inside the path (`gen[0].q`) — is not compared and listed in `skipped` | mununu#1206 |
| the same names in `replay.gtkw` (one signal per line) and in the bench's `// not compared:` header (one comment line per entry) | a signal outside the register grammar is left out of the save file; a control character in a header entry is written as `?`; a design the bench refuses has no save file | mununu#1206 |
| a SystemVerilog source under a directory with whitespace, handed to the Verilator compile (an argument, not a Makefile word) | builds and runs (measured 2026-11-22 with Verilator 5.051: Verilator's own dependency files carry the path and `make` still builds) | mununu#1176 |
| the other temporary-directory users (the slang extraction's file, the pono and rIC3 members' model files, the isolated-engine child's directory — each an argument of a tool, none a build directory) | work under a `TMPDIR` whose path has whitespace (measured 2026-11-22 in the image: those adapters' tests with the e2e ones, `sv verify-auto` and `btor2 verify` with every member answering, with and without `MUNUNU_ISOLATE_ENGINES=1`, give the same results as under a plain one); they stay under the system temporary directory | mununu#1176 |

**Enumerating test:** none in one table; `x1138_the_lift_script_names_staged_files_relative_to_the_staging_directory`, `an_include_directory_is_staged_as_a_link_the_script_names` (the relative forms included), `x1138_swapping_two_include_directories_is_another_key`, `x1138_a_relative_per_module_output_directory_is_made_absolute_for_the_script`, `a_yosys_native_path_with_a_space_is_quoted_as_one_token`, `a_relative_staging_root_is_made_absolute` and `a_relative_tool_path_with_a_separator_is_made_absolute` pin the yosys rows but the oracle's and the open one; the image's `e2e_extra_include_dirs_resolves_fragment_without_standalone_compile` under `TMPDIR="/tmp/dir with space"` is the detector for the include-directory row. The Verilator rows have a table: `policy::verilator_build_directories_1176` (`crates/mununu-core/tests/policy/`) holds every product-code `make` spawn with the directory question it asks first, and every chooser of a build directory with the checked function it takes the directory from, and fails on a new one; `x1176_a_verilator_work_directory_is_never_made_under_a_path_with_whitespace`, `x1176_the_staging_root_variable_moves_the_verilator_work_directory`, `x1176_a_build_directory_is_refused_for_whitespace_anywhere_in_its_full_path`, `x1176_a_replay_in_a_directory_with_whitespace_is_refused_before_make_starts`, `x1176_a_design_the_makefile_cannot_name_is_refused_with_its_reason` and `x1176_the_makefile_runs_the_verilator_binary_as_one_word` pin the rows one by one; the names the bench writes have their own table, `every_name_the_bench_writes_is_held_to_its_grammar` (`adapter/verilator/replay.rs`: the clock, the reset, an input port, a register and the save file, each against the same list of names outside the grammar), with `a_clock_name_that_is_not_a_port_name_yields_no_bench` as the reproducer; and the image's `e2e_compile_verilator_takes_a_source_under_a_directory_with_whitespace` is the detector for the source-path row.

### `cover-body-path-quantifier`

**What varies:** the shape of the body [`property_body`](../crates/mununu-core/src/adapter/slang/translate.rs) writes for a `cover`. The body is written for an `assert`, where every step is `[]` ("every next state"). A cover asks for one run, so each step must be `<>`, and the swap is exact only where "some run" can be pushed into the body (`cover_body`).

| Case | Behaviour | Landed |
|---|---|---|
| a body over one cycle (`cover property (a && b)`) | unchanged: `mu X. (b \|\| <> X)` | XL.2 |
| a chain (`a ##1 b ##2 c`) | each step `<>` (was `[]`: the cover read unreachable whenever an input could stall the design between two elements) | mununu#1279 |
| a delay range (`##[1:2] b`), a bounded repetition (`b[*3]`) | each step `<>` | mununu#1279 |
| an implication (`a \|-> ##1 b`, a sequence antecedent) | each step `<>`; the negations are over one-cycle conditions | mununu#1279 |
| two multi-cycle parts joined by `&&` (an `and` of sequences, an `always` over a step) | refused with the reason: a run for each part is not one run for both | mununu#1279 |
| a negated multi-cycle part (`not (a ##1 b)`) | refused with the reason | mununu#1279 |
| an eventuality (`s_eventually`, `##[m:$]`) | refused, as before | XL.2 |
| a cover under applied `assume`s whose formula is not relativizable | checked without the assumptions, and the scope note says so: open (the reach may use an input the assumptions forbid) | — |
| the "target UNREACHABLE … never reaches `<atom>`" line of an unreachable multi-cycle cover | names the first atom, not the sequence: open | — |

**Enumerating test:** `every_cover_body_shape_is_read_over_one_run_or_refused` (`adapter/slang/translate.rs`); `x1279_a_cover_of_a_sequence_steps_to_some_next_state` pins the issue's cover through `translate_one`.

### `member-stop-reason`

**What varies:** why a reach-portfolio member returned no verdict. Each reason must reach the report under its own name, with the member's progress.

| Case | Behaviour | Landed |
|---|---|---|
| a peer decided first | in no list | — |
| the member reached its own bound | `undecided`, with depth or frame, and the wall it left unused | mununu#1022, mununu#1038 |
| the interpolation member's search reached one of its own two limits (the per-query limit, its overall deadline) | a typed stop (`InterpSafetyVerdict::OutOfTime`, with which limit). The search gives the fact — `overall timeout (<n>ms)[ at suffix depth <k>]`, or the query-limit sentence of the solver-child row below — and the portfolio closes it with the origin it recorded for that limit on this run (`budget-remedy-knob`). Before mununu#1186 the deadline named no remedy; from then until mununu#1197 both stops ended in one fixed clause that named "the run budget", which is no setting | mununu#1186, mununu#1197 |
| the wall or the run budget stopped it | `abstained`, with progress, which of the two clocks it was, and what that clock follows (`budget-remedy-knob`) | mununu#1043, mununu#1197 |
| the member refused the design | `refused` | — |
| the owned SAT members' model build stopped (the node cap, the wall, a peer's verdict, the run budget) | `abstained` with the node count, or a cancellation; both members share the one build | mununu#1142 |
| the member panicked | `refused`, "ended without a result (it panicked)", in both drivers; the owned-only collector tells a disconnect from the deadline | mununu#1143 |
| a rung of the justice / response ladder panicked | named in the row's notes | mununu#1140 |
| a member's path the concrete simulator did not confirm (owned IC3 on a design with a cell wider than 128 bits; a subprocess member's witness that did not replay) | the verdict ships, and the member is listed with the reason and with whether another member found a path too (`ReachOutcome::unconfirmed`), with or without a witness, on every report that reads a reach outcome — the second table below | mununu#1143, mununu#1175 |
| an owned-only member that panics while another is still alive | its death notice on the channel (`spawn_owned`), named in `refused`; a disconnect with no notice is the backstop | mununu#1143 |
| a solver query child (cvc5, MathSAT) stopped at its query limit — by its own exit (cvc5 `--tlimit`) or by the runner's backstop, which is MathSAT's only limit | one sentence from one function, whichever fired: `<tool> stopped at its <n> ms query limit … — a budget stop, not an interpolation gap`, the fact alone (the caller says what moves the limit: the reach portfolio does for the interpolation member, `budget-remedy-knob`); the backstop arm adds that the child was killed and how long past the limit. Before, the backstop said `<tool> exceeded <n>ms`, and a reply larger than the pipe buffer was read only after the exit | mununu#1129, mununu#1186, mununu#1197 |
| a member stopped by its caller's flag | the text names no cause: `cancelled by the caller` (the interpolation member's search and its solver child, the exact engine's model). The flag does not say why it went up; the portfolio settles the member from `StopCause`. Before, the interpolation member said "another portfolio member decided first" under a clock stop too | mununu#1186 |
| a solver child that exits with a failure, dies on a signal, or is stopped by a cancelled run budget | named as such: the status and stderr, the signal, the run-cancelled reason | mununu#1186 |
| a refinement query gave no predicate (`refine.rs`; asked by the abstract IC3 engine of `btor2 verify --engine ic3`, by the `craig` predicate source of `btor2 cegar`, and by the last-resort predicate discovery of `btor2 verify --engine cube`) — what varies is why, the seven values of `GapKind`: the solver answered (no interpolant; an interpolant outside the predicate grammar), or it did not (not found, stopped at the query limit, failed, cancelled, the query could not be posed) | each query's gap is kept with its kind. The abstract IC3 engine's `detail` says "grammar ceiling" only when every query of the step was answered; otherwise it names the unanswered query (of several, the most telling: cancelled, then solver not found, stopped, failed, not posed) and says which kind of limit it is — the query limits are fixed at their call sites, so a stop at one is a mununu limitation with the portfolio as the way out, not a budget to raise. The `craig` source warns once per kind per run and refines that iteration with `wp`; its start-of-run check looks for MathSAT, the solver it runs (it looked for cvc5). The cube's `detail` carries the discovery's stop, and on a definite verdict says the verdict does not rest on it. Before, a stop read as a grammar ceiling (IC3), as nothing (`craig`, the cube) | mununu#1188 |
| the bounded counterexample check of the abstract IC3 engine ends in an error (`btor2 verify --engine ic3`) | open: the error is dropped and the engine refines as if the check had found no counterexample within its bound (mununu#1224) | — |
| the cube returns `unknown` because its refinement loop errored, or because it withheld a `violated` on a design with `constraint` lines (`btor2 verify --engine cube`); the `verify` project flow's cube rows | open: no reason in `detail`; the project flow's rows have no field for one (mununu#1225) | — |

**Enumerating test:** for why the shared stop flag went up (the first and third rows), the enum `StopCause` (`PeerDecided`, `CallerCancelled`, `Wall`, `RunBudget`) in `adapter/reach_portfolio.rs`, carried by `StopSignal`: its three matches are exhaustive (`StopCause::is_clock`, `StopCause::sweep_cause`, `StopSignal::raise`), so a new cause does not compile until each says where it goes, and `every_stop_cause_reports_a_stopped_member_where_its_kind_goes` holds one row per cause against the three functions that settle a stopped member. One reader is not on the enum: the exact member's join (`await_straggler`) still reads the run budget itself to tell a budget stop from a peer's. For the other rows there is no one table; `x1142_the_sat_members_share_one_aig_model_and_its_stop`, `x1142_a_cap_stop_abstains_both_members_in_both_drivers` and the exhaustive `BuildStop` matches in `sat_bmc_built` / `ic3_built` pin the build-stop row; `x1143_the_owned_collector_tells_a_dead_member_from_one_still_running`, `x1143_a_panicked_member_is_a_named_refusal_in_both_drivers`, `x1143_the_portfolio_lists_an_unreplayed_ic3_violation_without_a_witness` and `x1143_an_unreplayed_ic3_violation_is_listed_without_a_witness` pin the panicked and unreplayed rows. For the ways a solver query child stops, `x1186_every_way_a_solver_child_stops_is_named` holds one row per way (a reply, its own exit at the limit, the backstop, the caller's flag, a cancelled run budget, a failure exit, a signal) against the one runner both solvers use, and `x1186_a_query_limit_stop_reads_the_same_whichever_mechanism_fired` matches `LimitStop` exhaustively; `x1186_a_cancelled_search_does_not_say_why_the_flag_went_up` and `a_cancelled_session_abstains_with_the_cancelled_kind` pin the caller's-flag row. `x1197_the_search_deadline_is_a_typed_limit_stop_that_names_no_setting` pins the search's half of the two-limits row (the stop is typed and its reason names no setting) and `x1197_an_interp_limit_stop_closes_with_the_origin_of_the_limit_it_hit` the portfolio's half (each limit closes with its own origin; under a clock stop the clock's; under a peer's verdict or the caller's cancellation nothing is listed). For the refinement-query row, three tests run over `GapKind::ALL`: `x1188_a_step_is_cut_short_exactly_by_the_gaps_the_solver_did_not_answer` (`adapter/btor2/refine.rs`: which kinds cut a step short, and that each such kind has its wording), `x1188_every_gap_kind_decides_whether_a_barren_refinement_is_the_grammar_ceiling` (`adapter/btor2/abs_safety.rs`: both ways a step gives nothing new, a gap alone and beside an answered one in either order) and `x1188_the_cube_reports_a_discovery_stop_exactly_when_a_query_was_not_answered` (`adapter/recoverability.rs`: every kind against every verdict); `x1188_every_way_cvc5_ends_a_refinement_query_has_its_kind` is the seam between the solver runner and the kinds (a stand-in solver that exits at the limit, fails, is absent, or replies outside the grammar), `x1188_the_telling_gap_is_the_highest_ranked_unanswered_one_in_either_order` pins the precedence, `x1188_a_craig_step_cut_short_is_reported_once_per_kind_and_an_answered_one_never` and `x1188_the_craig_source_warns_at_loop_start_exactly_when_mathsat_is_not_found` the `craig` source, and `x1188_a_refinement_cut_short_at_the_query_limit_is_not_called_a_grammar_ceiling` is the reproducer (the abstract IC3 engine with a stand-in cvc5 that stops at its limit).

**The unconfirmed-path row, by report** (mununu#1175). What varies there is which report reads a reach outcome; the reports are the call sites of the functions that return one.

| Report | Where the unconfirmed path shows | Landed |
|---|---|---|
| `btor2 verify`, portfolio and owned-only (CLI, API) | `trace_replay_failed` | mununu#1143 |
| `sv verify-auto` rows decided by a rescue (safety, response, fair-cycle response, EF reachability) | `portfolio.trace_replay_failed` on the row | mununu#1175 |
| `sv verify-auto` antecedent-vacuity probe | an item of the `antecedent-reachable` note | mununu#1175 |
| `sv verify-auto` `AG EF` trap certificate | an item of the certificate's note (the reach step; the closure step claims only its proof) | mununu#1175 |
| response `verify-liveness` (`btor2` and `sv`; one pair, under fairness, a conjunction) | a line of the row's notes, on a decided row too | mununu#1175 |
| justice `verify-liveness` / `verify-justice`, the l2s rung, serial and parallel ladder | a line of the verdict's notes; the parallel merge keeps every rung's notes, whichever answered first (a contradiction between the rungs shows the unconfirmed side) | mununu#1175 |
| `verify-recoverability` assumption discovery (the non-vacuity gate) | `notes` on the discovered assumption | mununu#1175 |
| `check-fsm` (`btor2` and `sv`), with and without `--liveness` | `notes` on the register's row | mununu#1175 |
| `sv cdc-lint` gray-step check | in the finding's detail | mununu#1175 |
| `btor2 verify --fault … --target` | `trace_replay_failed` on the fault summary | mununu#1175 |
| the k-liveness ladder (the fallback of an undecided response or justice row) | no verdict rests on it — a reachable bound only moves the ladder — but `<bound> reachable` is in the row's abstention note, and the unconfirmed path is said beside it (`at <bound>, <member>: …`), as it is beside a contradiction on a bound | mununu#1175 |
| the recoverability vacuity probe; the trap certificate's closure step | nothing to show: only the proof yields a hint, and a reachable `bad` in the closure step only rejects a candidate | — |

**Enumerating test:** `policy::unconfirmed_paths_reach_every_report_1175` derives the producers (every `pub` function whose return type names a `ReachOutcome`) and the readers (every file that calls one, with the number of calls) from the source, and holds one row per reader with the call that carries the list into its report; a new producer, a new reader or one more call in a listed reader fails it. `x1175_a_path_the_simulator_did_not_confirm_reaches_the_verify_auto_row` is the reproducer; `x1175_an_unconfirmed_path_says_whether_the_result_rests_on_it_alone` pins the one wording.

### `server-side-file-read`

**What varies:** how a request to a `[server] file_root` server can name a file the server then reads, or a program it then runs.

| Case | Behaviour | Landed |
|---|---|---|
| a path field of the request | confined to the root | mununu#935 |
| a path written inside a verify config | confined against the canonical base directory and the root | mununu#935 |
| an executable named by the request | refused | mununu#935 |
| an `#include` in a C source or a header it reaches | scanned; an absolute, `..` or macro-built target is refused | mununu#994 |
| a top module, parameter or source name handed to the lift script | validated before it reaches the script | mununu#1133 |

**Enumerating test:** `policy::server_paths_resolve_through_one_function` (`crates/mununu-core/tests/policy/`). The decision "this path lies under the root" is one function, `deployment::resolve_under`; the request's path fields, `base_dir`, the paths inside a verify config and the headers the include scan follows all reach it. The test holds four exact tables: the callers of that function, the calls that confine a request's field, every place `src/api/` and `codesign/include_scan.rs` turn text into a path or read the filesystem, and every path-like field name of the API's types. A new site fails it until it is routed through the function or classified with its reason. The executable row and the config's option keys are held by `every_option_key_the_orchestrator_reads_is_classified` (`verify/config.rs`); the lift-script row is not part of this test. **Open:** the test is a scan of that layer, not of the code it calls.

### `budget-remedy-knob`

**What varies:** who set the time limit a stop ran into. A report of a stop at a limit names the setting that moves that limit, in the names of the surface that set it, or says that no setting does. The code that prints the stop sees a number of milliseconds, and a number does not say whether a flag, a request field, a variable or a constant produced it. So the setter is recorded where the limit is made — `SetBy` on the run budget (`adapter/run_budget.rs`), six values — and a budget nested in another reports the setter of the deadline that binds.

| Who set the limit | Where it is made | What a stop at it names | Landed |
|---|---|---|---|
| `--timeout-ms` of the CLI verb that ran | `btor2 verify` (the portfolio's wall, the `--owned-only` driver's timeout, the witness search's deadline, the budget of `--fault … --target`), `btor2 verify-liveness --justice` and `btor2 verify-justice` (the rungs' budget) | `--timeout-ms` | mununu#1197 |
| `timeout_ms` of the HTTP request | the same places on the API's routes | the request's `timeout_ms` | mununu#1197 |
| `MUNUNU_VERIFY_BUDGET_MS` | the whole-run budget of `sv verify-auto` | that variable | mununu#1197 |
| `MUNUNU_PROPERTY_BUDGET_MS` | the per-property budget of `sv verify-auto` | that variable | mununu#1197 |
| `MUNUNU_RESCUE_SLICE_MS` | the ⊥ re-plan's slice per portfolio-backed step | that variable | mununu#1197 |
| a constant of mununu's own | the trap certificate's check budget; the wall the fault adversary, the k-liveness ladder and the liveness rescue pass to the portfolio; the interpolation member's per-query limit under `--owned-only`; a verb whose timeout nobody can set | that the limit is mununu's own and no setting changes it: a mununu limitation, nothing to change in the design | mununu#1197 |

A member of the reach portfolio can stop on a limit that is not the deadline itself but stands in a known relation to it. The portfolio records that relation once per run, for each limit a member can stop on (`LimitOrigins`, carried by the run's `StopSignal`: the wall, the run budget, the interpolation member's per-query limit and its overall deadline), as one of four forms (`LimitOrigin`):

| How the limit relates to the setting | What the stop closes with | Landed |
|---|---|---|
| it is the deadline the setting set, or is derived from it | the setting, to raise | mununu#1197 |
| it is the member's default constant, kept because the portfolio's wall is at or under the 60 s subprocess default; a wall above the default replaces the constant (mununu#892) | that the limit is the member's default, and the setting it follows once that is above the default | mununu#1197 |
| it is the member's default constant, kept because no run budget is in effect; with one, the limit follows the time left (mununu#726) | that the limit is the member's default, and the setting that replaces it | mununu#1197 |
| a constant no setting reaches | that the limit is mununu's own | mununu#1197 |

Each form falls to the last one when its setter is mununu's own, so no report names a setting that does not exist.

The reports that state a stop at a time limit:

| Report | Behaviour | Landed |
|---|---|---|
| a reach-portfolio member stopped by the wall or the run budget (`abstained`); a member with no report when the clock sweep ran; a member still running at the `--owned-only` deadline; the exact member abandoned at the run budget's deadline | says which clock, and closes with that clock's origin. Before: "stopped by the portfolio's wall or run budget", and the wall's text named "`--timeout-ms` on the `btor2` verbs, the run budget on `sv verify-auto`" on every verb | mununu#1197 |
| the interpolation member at its per-query limit or its overall deadline (`undecided`) | closes with the origin of the limit it hit. Before: one clause, "the member's budget follows the run budget (…)", on every verb and under `--owned-only`, where the per-query limit is a constant | mununu#1197 |
| the AIG model build of the SAT BMC and owned IC3 members, stopped by the run budget | closes with the setting of the budget in effect on the member's thread. Before: "more time on the run's budget" | mununu#1197 |
| the same build, stopped at a member's deadline | the fact alone: the builder is not told who set a member's deadline. Before: "more time on the verb's timeout", on verbs with no timeout | mununu#1197; the remedy is open (mununu#1243) |
| the predicate-cube engine's cycle-0 doubt when the budget was spent (`initial-cube-doubt`) | names the setting of the budget in effect. Before: "a larger run budget" | mununu#1197 |
| the `sv verify-auto` note of an escalation pass stopped by time or by the memory ceiling | names the setting of the budget in effect, or `MUNUNU_MAX_PROCESS_MEMORY_BYTES`. Before: "Raise or disable the budget (`0`)" | mununu#1197 |
| the `sv verify-auto` row reason of a budget stop (`budget-expired`) | lists the three variables; it named two and left the whole-run one out | mununu#1197 |
| the `sv verify-auto` run-level budget note; the errors of the predicate-cube lift, the symbolic refinement and the CEGAR loop stopped before a first verdict | already name the variables. They name both whichever stopped them, which is right while `sv verify-auto` is the only caller that puts a deadline over them | — |
| the justice ladder's l2s note when no budget was given (`btor2 verify-justice`, `btor2 verify-liveness --justice` and their routes) | closes the members' default budgets with the form of a default that a given limit replaces, in the setter's name. Before: "`--timeout-ms` raises them", on the API's routes too | mununu#1197 |
| a subprocess member with no verdict within its budget; native BMC's wall-clock stop; the SAT BMC and owned IC3 members at their own deadline; the witness search that did not run; the justice ladder's rung notes under a budget, and the k-liveness rung's note at the members' default budgets; `btor2 verify --bmc-only` | open: the fact, and no closing clause (mununu#1243) | — |
| native BMC's stop at its deterministic query budget | open: names `MUNUNU_NATIVE_QUERY_RLIMIT`, and `--timeout-ms` "on the `btor2` verbs that take it" on both surfaces (mununu#1243) | — |

**Enumerating test:** over `SetBy::ALL`: `x1197_every_setter_names_its_own_setting_or_says_there_is_none`, `x1197_a_child_reports_the_setter_of_the_deadline_that_binds` (every pair of setters) and `x1197_an_unbounded_budget_keeps_the_setting_that_would_bound_it` (`adapter/run_budget.rs`); `x1197_a_limit_origin_names_its_setter_or_says_there_is_none` (the four forms against every setter), and the loops over every setter in `the_clock_sweep_names_the_wall_or_the_budget`, in the AIG build's and the cycle-0 doubt's text tests, and in `the_l2s_abstention_note_names_the_default_cap_and_every_member_reason` (`adapter/justice.rs`). The match in `SetBy::setting` is exhaustive, so a new setter does not compile until it says what it names. For the portfolio's reading of a run: `x1197_the_full_portfolio_reads_each_limit_from_the_budget_and_the_wall` and `x1197_the_owned_only_driver_names_the_setter_of_the_wall_that_binds` hold one row per combination of a bounded or unbounded budget, its setter, a wall at or above the default and its setter; `x1197_an_interp_limit_stop_closes_with_the_origin_of_the_limit_it_hit` is the seam between the search's typed stop and the member lists, one row per `StopCause`. `policy::timeout_setter_named_on_its_surface_1197` keeps the two surface setters at home: the flag's is named only in the CLI crate, the request field's only under `api/`. Its second half holds the flag's spelling: core product code writes `--timeout-ms` where `SetBy::setting` returns it and on the lines of an exact table, each with the reason it stands, so a core message that writes the flag itself fails there (the l2s note did, and the review of the fix found it). **Open:** the reports table has no test that derives its rows from the source; a new report of a time stop that spells no flag is found by review.

### `cache-hit-observer`

**What varies:** what a caller observes of a SystemVerilog lift that a lift-cache hit does not reproduce. A hit (`MUNUNU_LIFT_CACHE_DIR`) returns the stored raw tool outputs and runs no tool; everything mununu computes from those outputs runs as on a miss. So whatever a caller reads off the *run* — and not off the outputs — is absent on a hit. The cases were enumerated from what `run_sv_flatten_btor2_concrete` does besides returning the outputs, and from the tests that lift under a cache the sweep sets (`make e2e` keeps one in the target volume between sweeps).

| Case | Behaviour | Landed |
|---|---|---|
| the staging directory kept by `MUNUNU_KEEP_YOSYS_TMP` | the lift does not use the cache: the tools run, nothing is read or stored, and the bypass is logged at `warn` with the variable's name | mununu#1232 |
| the script printed by `MUNUNU_DEBUG_YOSYS_SCRIPT` | the same | mununu#1232 |
| a test of the cache outcome itself (hit, miss) | it owns its cache directory and unsets the two variables, so a developer's shell cannot turn its hit into a bypass | mununu#1232 |
| a test that two lifts of one design agree run to run (`e2e_lifted_register_names_carry_no_per_run_temp_path`) | open: under the sweep's cache the second lift is the first one, served again | mununu#1233 |
| what mununu computes from the raw outputs (clock domains, the multi-clock refusal, black-box names, port directions) | recomputed on a hit; correct by construction | N0.2 (2026-11-03) |
| a failed lift | never stored, so never served: the store follows a successful tool run | N0.2 (2026-11-03); a lift missing a snapshot is an error since mununu#957 |
| how long a lift took | some `e2e_` tests print it; none asserts on it | not a defect |

**Enumerating test:** `adapter::yosys::lift_cache_tests::x1232_every_variable_that_shows_a_tool_run_bypasses_the_lift_cache` runs over `TOOL_RUN_OBSERVERS`, the one table the lift consults, and needs no tool; `e2e_x1232_a_lift_that_shows_its_tool_run_runs_the_tools_on_a_warm_cache` is the same through the real lift in the image. A variable that shows what a tool run did belongs in that table. The detector that found the class is `e2e_the_lift_runs_under_a_staging_root_with_a_space`, which failed on every sweep after the first in a volume (the nightly of 2026-11-23).

### `os-dependent-test-expectation`

**What varies:** what a test assumes about the host that only the Linux gate satisfies.

| Case | Behaviour | Landed |
|---|---|---|
| a path separator or a Unix path in an expected string | build the expected path with the same join the code uses | mununu#999, mununu#1153 |
| which portfolio members had reported when the first verdict stopped the rest | assert the verdict on every host; pin the attribution with scripted members, whose finish order the test fixes | mununu#1054, mununu#1065 |
| a wall-clock bound standing in for "did not wait for the stuck member" or "started no member" | the stub never returns (so an outcome at all is the claim), or every stub would decide (so an outcome that credits none is) | mununu#996, mununu#726, mununu#816 |
| a process state read right after an asynchronous kill | poll up to a grace that still separates a leak from a slow death | mununu#998 |
| a run asserted to finish inside a wall-clock window (a cancelled member that "lands inside the grace") | the window is a parameter of the seam: the landing is asserted under a window the run cannot outlast and the abstention under none; the real window keeps only its lower bound, which a slower host cannot break | mununu#1236 |

**Enumerating test:** for the portfolio rows, `adapter::reach_portfolio::tests::scripted` (the full driver) and `scripted::owned` (the owned-only driver): every member's runner is a parameter of the drivers (`Runners`), each test fixes which members have reported when the first verdict lands, and the whole outcome is compared. The detectors that race the real engines stay (`portfolio_decides_reachable_without_subprocess`, `owned_only_excludes_external_engines_on_small_counter`), and the OS matrix on `main` remains the detector for the class. The portfolio rows were checked against the four red OS-matrix runs of 2026-11-14 to 11-17 (five tests, each an assertion on which members had finished). For the window row, `adapter::btor2::native_bmc::tests::decide_bad_safety_cancel_lands_inside_the_grace_and_abstains_past_it` takes the window as a parameter (`decide_bad_safety_within`), and the latch's own tests are `adapter::cancel_latch_tests`.

### `policy-scan-blind-spot`

**What varies:** the shapes of product code a repository gate must scan, and the spellings of the thing it looks for. A gate that passes on an input it was written to refuse is worse than no gate: it reports PASS.

| Case | Behaviour | Landed |
|---|---|---|
| product code after a mid-file `#[cfg(test)] mod` | the module is blanked by brace depth, line numbers kept (`tests/policy/source_scan.rs`) | mununu#1144 |
| the `use std::env;` spelling of a read or a write | matched (`env::var(`, `env::var_os(`, `env::set_var(`, `env::remove_var(`) | mununu#1144 |
| a quote inside a comment | not a string literal | mununu#1144 |
| "Yosys N.NN or later / or newer", any case | a version mention | mununu#1144 |
| an ignored test's runner | one predicate, `is_orphan`, tested on its rows | mununu#1144 |
| an `e2e_` test that skips when its tool is absent | `manual:`, naming the image that has the tool | mununu#1144 |
| a message names a flag with no scope, or on named verbs ("`--top` on `sv verify-auto`") | the flag is on every verb that reaches the module, or on each verb named (`tests/policy/remedies_on_the_verb_1121.rs`) | mununu#1121 |
| a message names a flag on a verb group ("on the `sv` verbs") | held to every verb of the group that reaches the module; it passed when any one verb of the group took the flag | mununu#1203 |
| … on the group's verbs that take it ("on the `sv` verbs that take it") | one verb of the group that reaches the module takes it | mununu#1203 |
| … on a group none of whose verbs reach the module | one verb of the group takes it: the sentence points at another surface | mununu#1203 |
| a verb after "on" that the CLI does not have (`sv verify-liveness-all`, merged into another verb at 0.5) | a finding; the scope dropped it without a word, and the clock refusal named one | mununu#1203 |
| a scoped sentence the source wraps inside a verb name or inside "verbs that take it" | read as the unwrapped sentence; the scan kept the newline and the indentation of the continuation and missed both (two include-directory messages were findings for it before the fix shipped) | mununu#1203 |
| a verb of the scan's own table that the CLI does not have (`sv verify`) | the test fails on it; four rows listed one and were skipped for it | mununu#1203 |
| a verb that reaches a module and is missing from the scan's hand-kept row | open, mununu#1253 (`sv emit-btor2-per-module` was one; added by hand) | — |
| a verb named after an "on" that is not the flag's scope | open, mununu#1254 (no message has the shape; recorded before it has an instance) | — |

**Enumerating test:** `x1144_a_mid_file_test_module_is_skipped_and_the_code_after_it_kept` and each gate's extended control; for the scope of a flag, `a_flag_named_on_a_verb_group_is_on_every_verb_of_the_group_that_reaches` and `a_verb_the_cli_does_not_have_is_a_finding`.

### `prose-anchored-test`

**What varies:** which words of a user-facing message a test depends on. A rewording that keeps the meaning breaks the test; one that changes the meaning but keeps the words passes.

| Case | Behaviour | Landed |
|---|---|---|
| a test anchors on a phrase of a remedy | the phrase was kept by hand | mununu#1127 |

**Enumerating test:** none recorded. **Open:** no list of the tests that anchor on prose.

### `source-layout-in-message`

**What varies:** how the layout of a wrapped source line reaches the text a string literal produces. A message is written over several source lines, joined by a `\` at the end of each. The compiler checks none of it: every variant below compiles, and no test reads the text, because a test that pinned the wording would be the `prose-anchored-test` class.

| Case | Behaviour | Landed |
|---|---|---|
| the `\` lost and the lines joined (a scripted edit, a conflict resolved by hand): the next line's indentation stays inside the sentence | refused by the gate: no string literal of the non-test code under `crates/*/src` holds a run of six or more spaces between two characters of one output line. Text laid out in columns on purpose is listed by file and item, and an entry that matches nothing fails the gate | mununu#1209 (seven literals in four files) |
| the `\` lost and the line break kept: the message breaks in mid-sentence and the next line is indented | no site on 2026-11-23 at `b7b997d5` (no ordinary literal of the non-test code holds a line break; raw strings do, on purpose). Not gated: the gates' scanner reads a raw string as an ordinary one | open: mununu#1220 |
| the space before the `\` lost: two words glued | no site on the same date and commit: every wrap with no space before it opens the literal, follows an emitted `\n`, or follows `/`, `-` or a placeholder. Not gated, because such a wrap is legitimate | — |
| a run after an emitted `\n`, at either end of a literal, or in a test module | an indentation or padding the program means: passed by construction | the control test |

**Enumerating test:** `no_message_keeps_the_indentation_of_a_wrapped_source_line` (`tests/policy`), over every source file of every crate; its control is `the_scan_tells_a_lost_continuation_from_a_line_the_program_indents`.

### `trace-minimality-across-members`

**What varies:** which member's counterexample ships, and whether that member's search returns the shortest one.

| Case | Behaviour | Landed |
|---|---|---|
| a member that searches depth by depth | the trace is the shortest; the report says so | mununu#1080 |
| the SAT BMC dynamic step (one query per window) | the trace is the first found; the report says how far below it was refuted | mununu#1057, mununu#1080 |
| `sv verify-auto`'s safety path and the fault adversary's attack, carried path at or below the bounded search's depth (60 cycles plus the monitor's depth, or `--witness-max-k`) | re-derived by native BMC, one query per depth: the shortest ships | mununu#1057 |
| the same, carried path deeper than that depth | not searched again. Shortened by replay on the simulator — loops cut, then runs of cycles dropped while the path still reaches `bad` (delta debugging), within a fixed count of simulated cycles — and shipped with its carrier's claim, not established shortest; the log says so. A path the simulator does not replay (a cell over 128 bits, an array state) ships as carried. Before, it was re-derived with no bound: an hour after the verdict on a 131,072-step path | mununu#1288 |

**Enumerating test:** `a_path_not_established_shortest_is_rederived_bounded_by_its_depth` and `a_path_past_the_bound_loses_the_cycles_it_does_not_need` (`adapter/btor2/witness.rs`) for the last two rows and the carrier's three claims; none recorded for the first two. **Open:** constraints asserted past the bad frame in the dynamic step (mununu#1141).

### `unpinned-source-built-tool`

**What varies:** which tool a CI job or an image build compiles from source, and whether the step names the version it builds. With no version the step builds the newest release with the toolchain the repository pins, so a release whose minimum rustc is above the pin fails the step on every pull request, whatever the pull request changes.

| Case | Behaviour | Landed |
|---|---|---|
| `cargo-outdated` in the `dependency-check` job | installed at a named version, the newest whose minimum rustc the pinned toolchain satisfies | mununu#1242 |
| `cargo-nextest` in the dev image | installed at a named version (the one an unpinned build fetched on the day of the fix, so the image does not change) | mununu#1242 |
| `cargo-audit`, which an action built from source | installed as a prebuilt binary | mununu#356 |
| any later `cargo install` in a workflow or a Dockerfile | refused by the test unless it names a `--version`, or a source the tree or a revision fixes (`--path`, `--rev`, `--tag`) | mununu#1242 |
| a tool installed as a prebuilt binary (`cargo-audit`, `cargo-deny`, `cargo-machete`, `tokei`) | not this class: nothing is compiled, so the pinned toolchain is not an input. The version still floats; no failure from it is recorded | — |
| the tool-suite and `sv2v` downloads of the images | already correct: a named release, checked against a checksum the Dockerfile records | — |
| an install hint a script prints for a developer | not scanned: it is text, not a step of a build. The `cargo-outdated` hint names the same version as the job | mununu#1242 |

**Enumerating test:** `every_tool_a_build_compiles_from_source_names_its_version` (`tests/policy`), over every workflow and every Dockerfile; its controls are `an_install_with_no_version_is_seen_in_a_workflow_and_in_a_dockerfile`, `the_version_is_read_from_the_command_it_belongs_to` and `a_comment_and_a_fixed_source_are_not_findings`. **Upkeep:** the named versions are raised by hand, together with the toolchain pin.

### `busy-stand-in-script`

**What varies:** the test that writes a script and runs it, and whether another thread of its test binary can fork while the script is open for writing. A child forked in that instant holds a copy of the descriptor until its own `exec`, and until then the kernel refuses to run the script ("Text file busy"). The test fails for a reason that is not its subject, once in many runs. No product code is in the class: the product runs executables nobody is writing.

| Case | Behaviour | Landed |
|---|---|---|
| the verdict stubs of the `engine_isolate` tests (core lib) | the shared wait (`stand_in_script::wait_out_a_busy_script`): the stub is probed until the kernel runs it. Before, no wait: the observed failure | mununu#1247 |
| the fake yosys of the lift tests (core lib) | the shared wait. Before, no wait: the same exposure, not observed | mununu#1247 |
| the engine-child stand-in of the `engine_isolate` tests (core lib) | the shared wait, in place of a loop of its own | mununu#1247 |
| the solver stand-in of the `native_interp` tests (core lib) | the shared wait, in place of a loop of its own | mununu#1247 |
| the forking launcher of `tests/member_kill_875.rs` | already correct: its tests run one at a time under one lock, so no other thread forks while a launcher is open for writing | — |
| the hanging launcher of `tests/probe_timeout_876.rs` | already correct: the binary has one test | — |
| the wait's own test | holds the script open on purpose, asks the kernel whether it refuses, and expects the wait to have seen exactly that | mununu#1247 |
| a kernel that runs a script still open for writing | the wait returns at its first probe; the test of the wait holds on both kinds of kernel | mununu#1247 |
| a script that stays busy | the wait gives up after 500 probes and the test that runs the script fails on the kernel's own error | mununu#1247 |
| the `.bat` and PowerShell stand-ins on Windows | not covered: the wait is Unix-only. No failure of this kind is recorded there | — |

**Enumerating test:** `every_test_that_writes_a_script_and_runs_it_waits_out_a_busy_file` (`tests/policy`), over every Rust file of the crates: a line that makes a file executable is followed by the wait, or its file is listed with the reason no other thread can fork; its control is `a_script_run_with_no_wait_is_seen`. The wait itself is pinned by `x1247_the_wait_pauses_once_per_busy_refusal_and_ends_at_the_first_other_answer` (the loop, on every OS) and `x1247_a_script_still_open_for_writing_elsewhere_is_waited_out` (the kernel's side).

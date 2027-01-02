# Adapter Formats

> **Alpha Software** — Mununu is under active development. APIs, syntax, and behavior may change.

Mununu can import specifications from external formats and export synthesized controllers back to those formats. The adapter pipeline translates between external formats and the internal CTXDSL representation.

## Supported Formats

| Format | Extensions | Import | Export | Emission Mode |
|--------|-----------|--------|--------|--------------|
| **CTXDSL** | `.ctxdsl` | Native | Native | — |
| **TLSF** | `.tlsf` | Yes | No | Signal-state (turn-based) |
| **AIGER** | `.aag`, `.aig` | Yes | No | Signal-state (turn-based) |
| **BTOR2** | `.btor`, `.btor2` | Yes | No | Explicit automaton |
| **Promela** | `.pml`, `.promela` | Yes | No | Explicit automaton |
| **XState** | `.xstate`, `.json` | Yes | Yes | Explicit automaton |
| **SystemVerilog** (via Yosys) | `.sv`, `.v` (`--adapter sv-yosys`) | Yes | Yes | Explicit automaton |
| **Extraction Spec** | `.espec.json` | Yes | No | Explicit automaton |
| **CrewAI** | `.crewai.json` | Yes | No | Explicit automaton (per-agent + sequential supervisor + asynchronous composition) |
| **LangGraph** | `.langgraph.json` | Yes | No | Explicit automaton (nodes → states, edges → `node_<from>_enter` transitions) |
| **Microcode** | `.microcode.json` | Yes | No | Explicit automaton (steps → states, ops → labelled transitions) |

> The **Extraction Spec** adapter handles `.espec.json` files from the extraction pipeline (source code analysis). Properties can use `template_ref` to reference [Property Templates](Property-Templates) instead of raw mu-calculus formulas.
>
> The **CrewAI** and **LangGraph** adapters consume each framework's canonical JSON serialisation. See [Agentic Adapters](Agentic-Adapters) for the per-adapter semantics and `examples/verify/crewai_handoff/` and `examples/verify/langgraph_workflow/` for end-to-end fixtures.
>
> The **Microcode** adapter consumes a restricted JSON form documented under [Verify Project Flow](Verify-Project-Flow) (plan Part 5 + Part 5.5). One side-effect per step, explicit sequencing, resources declared up front, fences first-class, sharing tags on memory regions. See `examples/verify/rv5_2core_mesi_microcode_extracted/` (parity fixture) and `examples/verify/dma_engine_microcode/` (industrial DMA-engine demo).

## Pipeline

```
Source file → Adapter Parser → AdapterIR → CTXDSL Emitter → CLTS Realization → Synthesis
                                                                                    ↓
                                                               Controller → Native Format
```

---

## XState / Statecharts

Imports XState v5 JSON machine definitions. Supports simple, compound (hierarchical), and parallel states.

### Supported Features

- Simple states with event transitions
- Compound (nested) states — flattened with underscore-joined names
- Parallel states — each region becomes a separate automaton, in name order, and the regions are composed by interleaving (`asynchronous`): one event per step, the regions with a transition on it move together and the others stay. A region with no transition on an event another region names ignores it (a self-loop in the model). Until mununu#1362 the composition was synchronous, every region moving at every step
- A property of the `__mununu` block is checked on that composition (on the one automaton when there are no parallel regions); a formula names a state by its flattened name (`system_budget_over_limit`)
- Guards on transitions
- Context variables (boolean, bounded integer), driven by the machine's `assign` actions (mununu#1375) — see [Context variables and `assign`](#context-variables-and-assign). A guard binds to a variable by its name: `"guard": "ready_true"` reads the variable `ready`
- `__mununu` annotations for controllability and properties

### Context variables and `assign`

> Source of truth: [`assign::modes`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/xstate/assign.rs) — surface: CLI+API.

A boolean context variable, or a numeric one with `bounds`, is part of the model. An action of the form `{ "type": "assign", "params": { "locked": false } }` on a transition sets it; a transition with `actions` and no `target` stays in its state and runs them. How the variable is modelled depends on who assigns or tests it:

| the machine | the model |
|---|---|
| one region assigns or tests the variable | the variable is **folded into that region**: its states are `<state>_<variable>_<value>` (`closed_locked_true`), an `assign` moves between them, and a guard on the variable is a transition that exists only where it holds. An event that assigns stays the controller's |
| more than one region assigns or tests it | the variable is an automaton of its own (`Var_<variable>`) and each `assign` is a `set_<variable>_<value>` label on the assigning transition. Its values are exact, but a step that carries a label two automata share is uncontrollable in the composition, so an event that assigns the variable cannot be withheld by a controller. The translation says so in a warning |
| nothing assigns or tests it | an automaton of its own, constant at its initial value |
| some write cannot be read (see Limitations) | **free**: the variable may change to any value of its range at any step and no controller chooses it. A property that holds on every path holds for the machine; a violation may rest on a value the machine never assigns. The translation says why in a warning |

A formula names a folded state as before: `open` is every state of `open` whatever the variable, and `locked_true` is every state where `locked` is true.

```json
{
  "id": "door", "initial": "closed", "context": { "locked": true },
  "states": {
    "closed": { "on": {
      "UNLOCK": { "actions": [{ "type": "assign", "params": { "locked": false } }] },
      "OPEN": { "target": "open", "guard": "locked_false" } } },
    "open": { "on": { "CLOSE": "closed" } }
  },
  "__mununu": { "controllable": ["UNLOCK", "CLOSE"], "uncontrollable": ["OPEN"] }
}
```

When an event lists several guarded branches, a later branch stays enabled where an earlier one's guard holds (the model takes either): an over-approximation of the machine's first-match rule.

### Controllability

Events are classified via the `__mununu` annotation block:

```json
{
  "__mununu": {
    "controllable": ["TIMER", "PROCESS"],
    "uncontrollable": ["USER_INPUT", "SENSOR"],
    "bounds": { "counter": [0, 10] },
    "properties": [
      { "name": "safety", "formula": "nu X. ([] X)", "role": "guarantee" }
    ]
  }
}
```

Events not classified default to **uncontrollable** (conservative).

### Limitations

- History states (shallow/deep) are not supported
- Delayed transitions (`after`) are not supported
- Only `assign` with constant values on a transition is modelled. Any other action (a named action, a structured action of another type, an `assign` on `entry` or `exit`, an `assign` whose value is an expression) cannot be read, and the variables it may write are then free — see below
- String context variables are not supported
- Hierarchy is lost in round-trip (output is flat)

### Example

```json
{
  "id": "trafficLight",
  "initial": "green",
  "states": {
    "green": { "on": { "TIMER": "yellow" } },
    "yellow": { "on": { "TIMER": "red" } },
    "red": { "on": { "TIMER": "green" } }
  },
  "__mununu": {
    "controllable": ["TIMER"],
    "properties": [
      { "name": "safety", "formula": "nu X. ([] X)", "role": "guarantee" }
    ]
  }
}
```

### Controller Output

Synthesized controllers are emitted as flat XState v5 JSON with a `__mununu` metadata block:

```json
{
  "id": "trafficLight_controller",
  "initial": "green",
  "states": { ... },
  "__mununu": { "synthesis_result": "realizable", "generated_by": "mununu" }
}
```

---

## SystemVerilog

SystemVerilog (`.sv` / `.v`) is verified through the **`sv-yosys`** pipeline: `sv2v` normalises SV-2017 to Verilog-2005, Yosys elaborates with `hierarchy -check` (no `flatten`) and emits one BTOR2 per module, and mununu lifts each module to a KMTS by bit-blasting through the [BTOR2 reader](#btor2--yosys-rtl-phase-1). This is the **sole** SV path — the legacy hand-written FSM parser (inline `// @mununu` annotations, `--adapter sv`) was removed in S.2b.

Yosys handles the full synthesizable subset — `generate` blocks, parameter elaboration, packages, module instantiation, arrays/memories — so there is no hand-maintained "supported subset" table: whatever Yosys elaborates, mununu lifts (within the BTOR2 reader's `MAX_STATE_BITS` bit-blast cap; see [§BTOR2 + Yosys](#btor2--yosys-rtl-phase-1)).

### Abstraction posture (`.mununu.json` sidecar)

Abstraction is driven by a `.mununu.json` sidecar next to the source (not inline comments). It declares per-signal `FieldDomain` (Boolean / BoundedCounter / EnumValues / Ignored), `discovered_values`, init/memory abstractions, and controllability. See [RTL Verification Pipeline](RTL-Verification-Pipeline) for the schema and the authoring workflow — `mununu btor2 discover` seeds `discovered_values` via SMT predicate-image over the BTOR2 IR.

### Controllability

Derived from port directions: `input` ports → **uncontrollable** (environment), `output` ports → **controllable** (system). Override via the sidecar's `controllable` list.

### Multi-module composition

By default a top module and the submodules it instantiates are lifted flattened, as one module: the model is the whole design, and a property names its signals.

The per-module composition is asked for with `[sources.options] multi_module = true` (+ optional `top`) on a `verify.toml` source: each instance is lifted to a KMTS as the design elaborates it (mununu#1248), the top module's own logic — a gate between two instances, a register of its own, a constant tied to an instance input — is lifted as one more component, the *top shell* (the top with its instances everted, mununu#1249), every port is renamed to the net it connects to (from the Yosys netlist), and the components are synchronously composed into an automaton named `Circuit`. A property names an instance's signal as `<instance>__<signal>` and a signal of the top by its own name. The report carries two notes on the source: what the top's own logic drives, and which instance inputs read the design's inputs or another instance directly. A top whose own logic feeds more than 8 instance inputs is refused with the inputs named (`multi_module = false` has no such limit). From mununu#1273 until the fix of mununu#1249 the option was refused by the project validation; that refusal is retired.

> Source of truth: [`mununu_core::adapter::yosys::translate_sv_per_module_with_connectivity`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/yosys/mod.rs) — surface: CLI+API (`mununu verify`, `POST /api/v1/verify`).

The composed model has one implicit clock, like the flattened one. Before any module is lifted the clocks of the whole design are scanned, and a design the flattened lift refuses (more than one clock domain, a gated or divided clock, a clock no input drives) is refused in the same words. Each module is then scanned as it is lifted — on its own, with its default parameters — and a module whose clock is not one of its own inputs is refused by name; the message names `multi_module = false`, which lifts the flattened design instead. There is no opt-in to merge clock domains on this path.

Two limits of the composition are open: an instance's parameter overrides are not applied (each module type is lifted once, at its defaults), and logic the top module holds itself is not part of the composed model. On a design with either, use `multi_module = false`.

---

## BTOR2 + Yosys (RTL Phase 1)

BTOR2 (Niemetz–Preiner–Wolf, FMCAD 2018) is the de facto open-source word-level verification IR. Mununu's BTOR2 adapter parses the file, bit-blasts state and input bit-vectors into explicit valuations, and turns each `bad` / `constraint` / `fair` / `justice` line into a μ-calculus property. The **Yosys driver** (`adapter::yosys`) chains a child-process Yosys invocation onto the BTOR2 reader so a `.sv` file flows end-to-end as `SV → Yosys → BTOR2 → CLTS`.

### Pipeline

```
.sv  ──►  yosys (child process)  ──►  design.btor  ──►  BTOR2 reader  ──►  AdapterIR  ──►  CTXDSL  ──►  CLTS
                  │                                            │
                  └─ async2sync, chformal -lower, …            └─ per-signal labels, drop clock,
                                                                   filter chformal latches
```

**Yosys script** (`adapter::yosys::build_script`):

```text
read_verilog -formal -sv <source.sv>;
hierarchy -auto-top;
proc; flatten;
async2sync;          # NOT clk2fflogic — preserves the synchronous structure
chformal -lower;     # SVA → bad / constraint / fair / justice
dffunmap;
setundef -anyseq;    # an `x` constant → any value, a fresh one at every step (named mununu_x_<n>)
write_btor design.btor
```

### How the BTOR2 reader treats the design

Four CLTS-aligned transformations applied at read time (per [`adapter::btor2::bit_blast`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/btor2/bit_blast.rs)):

1. **Per-signal labels.** Each transition carries one `<signal>=<value>` label per non-clock input — `transition s0 -> s253 on label rst_0;` — using mununu's native multi-label transition support. Properties refer to individual signals via `[(rst_0)] φ` rather than enumerating compound `env_NNNN` strings. The CLTS alphabet shrinks from `2^N` (compound) to `2N` (per-signal-value) entries.
2. **Implicit clock.** Each CLTS transition represents one clock edge; `clk` does not appear in the alphabet. The reader auto-detects clock-shaped input names (`clk`, `clock`, `ck`, `clk_i`, `i_clk`, `iclk`, `clki`) and elides them from enumeration. A design with more than one clock domain is refused by the SV lift itself (see the Soundness list below); a design clocked entirely on the falling edge is one domain and lifts normally.
3. **Synchronous Yosys script.** `async2sync` (rather than `clk2fflogic`) preserves the synchronous structure. `clk2fflogic` would introduce a `value + shadow + previous-clk` triple-state-cell encoding per FF group; `async2sync` produces one BTOR2 state cell per FF, matching mununu's "transition = one clock edge" semantics natively.
4. **Enumerated state names + valuations side-channel.** State names are `s0, s1, …, sN-1`. Per-state register valuations are carried via the existing `StateSpec.valuations` side-channel (the same mechanism the SV adapter uses) so user-written formulas like `state == 0` resolve via the on-demand expression evaluator. Synthetic `chformal -lower` property-tracking latches are filtered out of valuations so user formulas don't reference them.

### Yosys SVA support

**Scope: this is the yosys lift of the design's own `bad` lines** (the BTOR2 the `sv` verbs lower the module to), not mununu's SVA front end. Temporal SVA — `assert property`, `|->` / `|=>`, `##k`, `$past`, `$stable`, … — is verified by `sv verify-auto`, which elaborates the design with slang and translates the assertions itself; its supported fragment is listed in [`docs/verifying-rtl.md` §3](https://github.com/Mumunu-team/mununu/blob/main/docs/verifying-rtl.md#3-coverage-is-a-fragment-and-verdicts-are-honest). Yosys's `read_verilog -formal -sv` is a synthesis frontend, not a full SystemVerilog assertion frontend. It accepts:

- Immediate assertions inside `always @(posedge clk)`: `assert (boolean_expr);`
- Immediate assumes / covers: `assume (...)`, `cover (...)`

It does **not** accept temporal SVA: `assert property (...)`, `|->`, `|=>`, `##N`, `s_eventually`, `$stable`, `$rose`, `$past`, `nexttime`, `default clocking`, PSL/FL syntax. Temporal SVA is the job of `sv verify-auto` (slang elaboration + mununu's own translator, `adapter/slang/translate.rs`), independent of the yosys frontend. On the yosys lift itself, properties needing temporal operators are encoded with **shadow-register patterns** — a pre-cycle latch tracks the antecedent, an immediate Boolean assertion tests the consequent. This mirrors how every working OSS Yosys SVA example is actually written. See `examples/btor2/` in the repo for a corpus.

### State-bit budget

The bit-blaster caps total state at `MAX_STATE_BITS = 16` (≈ 65 K explicit states) and inputs at `MAX_INPUT_BITS = 10` per step. Beyond that, the design is rejected with `StateSpaceOverflow` — the documented escape hatch is compose-and-decompose (Phase 3) before BTOR2 hand-off to an external symbolic engine (Pono / AVR / BtorMC).

### CLI

```bash
# Drive Yosys end-to-end:
mununu context eval design.sv --adapter sv-yosys --formula safety_bad_0 --automaton Circuit

# Or hand mununu an existing BTOR2 file:
mununu context eval design.btor --adapter btor2 --formula safety_bad_0 --automaton Circuit

# SystemVerilog (.sv / .v) is verified via the sv-yosys pipeline (--adapter sv-yosys); .btor / .btor2 go through the BTOR2 reader directly.
```

### Soundness

- **Bit-blasting is exact** for the operators marked `is_blastable()` in [`btor2::ast::Op`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/btor2/ast.rs).
- **Implicit clock is sound for single-clock designs.** The SV lift counts the clock domains of the flattened netlist — every distinct (clock net, edge) a flop or memory port fires on ([`clock_domains_with_hierarchy`](https://github.com/Mumunu-team/mununu/blob/main/crates/mununu-core/src/adapter/yosys/mod.rs)) — and refuses a design with more than one, naming them — except on `sv verify-auto`, where a design on several independent input clocks gets one free tick per clock and a HOLDS is for every relation of the clocks (mununu#1487) — (mununu#758; before that only clock-shaped input *names* were refused, so `clk_src` / `clk_dst` lifted silently as one clock). `--merge-clock-domains` (API `merge_clock_domains`) lifts it anyway as an explicit under-approximation: every verb's report then carries the `clock-domains-merged` soundness caveat (in `notes` on `sv verify-auto`, in `lift_notes` on the other `sv` verbs and routes, mununu#1181) and a HOLDS does not transfer to the design.
- **`async2sync` preserves synchronous structure** for both register cells and `chformal`-lowered assertions.
- **An `x` constant is any value at every step** (`setundef -anyseq`, mununu#1216): an `'x` the design assigns, in a `default:` branch or as a reset value, is a free value in the model, and every `sv` verb's report says so in an `x-read-as-free` note. Until 0.5.12 it was read as 0 with nothing said. See [verifying RTL](../docs/verifying-rtl.md).
- **A register starts where the design says, and anywhere else it can** (mununu#1297). A start value is a declaration initializer or the value the reset leaves, and under a declared reset the reset's value wins for a register the reset assigns (mununu#1431); the reset is the one declared: the sidecar's `reset_sequence.reset_input`, or, in `verify project`, an `sv-yosys` source's `options.resets`. Nothing is taken from an input's name (mununu#1349): with no reset declared, an input named `rst` is an input like any other, and a declared name that is no 1-bit input of the design gets a warning that lists the inputs. Every other register starts at each value of its abstraction, and a warning names it. To narrow that, list the values as `bounded_init` on the register's `signals[]` entry. Until 0.5.12 such a register started at 0.
- **Verific check:** the driver refuses to use a Yosys binary built with the commercial Verific frontend (license-incompatible).

See the in-repo `examples/btor2/README.md` for a concrete corpus walkthrough (`safety_demo`, `traffic_light`, `bounded_counter_with_assume`, `fair_arbiter`, `handshake_protocol`).

---

## Adapter Architecture

All adapters follow the same three-stage pipeline via the `FormatAdapter` trait:

```
Source file → Format Parser → AdapterIR → CTXDSL Emitter → CLTS
```

Each adapter implements:
- `detect(content)` — content-based format detection heuristic
- `translate(content, options)` — full parsing and translation pipeline

Auto-detection works by file extension (e.g. `.sv`, `.tlsf`, `.aag`, `.pml`, `.xstate.json`, `.espec.json`) and by content inspection.

---

## CLI Usage

### Import

```bash
# Auto-detect format from extension
mununu context eval design.sv --formula safety --automaton FSM
mununu context eval support_pipeline.xstate.json \
    --formula safety_invariant --automaton support_pipeline_system

# Explicit adapter selection
mununu context eval machine.json --adapter xstate --formula safety --automaton light
mununu context eval design.sv --adapter sv-yosys --formula safety --automaton Circuit
mununu context eval spec.espec.json --adapter extraction --formula safety --automaton Main
```

### Inspecting the intermediate CTXDSL

When using an adapter, add `--print-ctxdsl` to see the translated CTXDSL model:

```bash
# Print to stdout (alongside normal verification output)
mununu context eval design.sv --adapter sv-yosys --formula safety --automaton Circuit --print-ctxdsl

# Write to a file
mununu context eval design.sv --adapter sv-yosys --formula safety --automaton Circuit --print-ctxdsl output.ctxdsl
```

This works with all adapters (`--adapter tlsf`, `--adapter sv-yosys`, `--adapter xstate`, etc.) and with both `context eval` and `context synth`. The CTXDSL is printed before verification runs, so you can inspect the model even if verification fails.

### SystemVerilog Pipeline

The sole SV pipeline is `sv-yosys` (sv2v → Yosys → BTOR2 → bit-blast).
Author the `.mununu.json` sidecar by hand, or seed its `discovered_values`
via `mununu btor2 discover` (S.2b replaced the native `sv init`/`sv discover`
with BTOR2-IR discovery):

```bash
# (Optional) seed discovered values into the sidecar from the BTOR2 IR
mununu sv emit-btor2-per-module design.sv --output-dir build/
mununu btor2 discover build/design.btor2

# Verify with sidecar (auto-loaded from <stem>.mununu.json); the bit-blast
# names the composed automaton `Circuit`.
mununu context eval design.sv --adapter sv-yosys --formula safety --automaton Circuit
```

See [RTL Verification Pipeline](RTL-Verification-Pipeline) for the full annotation workflow.

### Export

```bash
# Export controller as XState JSON
mununu context synth machine.xstate --adapter xstate \
    --formula safety --automaton Machine \
    --output-format xstate --emit-native controller.json

# Export controller as SystemVerilog module
mununu context synth design.sv --adapter sv-yosys \
    --formula safety --automaton Circuit \
    --output-format systemverilog --emit-native controller.sv
```

---

## API Usage

### Import Endpoint

`POST /api/v1/context/import`

Translates external format content to CTXDSL.

**Request:**
```json
{
  "content": "<raw file content>",
  "format": "auto",
  "filename": "design.sv"
}
```

**Response:**
```json
{
  "success": true,
  "ctxdsl": "<translated CTXDSL>",
  "source_format": "SystemVerilog",
  "warnings": [],
  "signal_count": 4,
  "state_count": 0,
  "property_count": 1
}
```

### Synthesis with Native Output

`POST /api/v1/context/synth` with `output_format` in options:

```json
{
  "context": { "name": "design.ctxdsl", "content": "..." },
  "formula": "safety",
  "automaton": "FSM",
  "options": { "output_format": "xstate" }
}
```

The response includes `controller_native` with the format-specific output.

## See Also

- [Agentic Orchestration](Agentic-Orchestration) -- verify multi-agent workflows, MCP authorization, and handoff protocols
- [CLI Reference](CLI-Reference.md) -- full CLI documentation
- [API Reference](API-Reference.md) -- REST API documentation
- [Hardware Verification Patterns](Hardware-Verification-Patterns.md) -- RTL verification examples

# Consumer briefing: `codesign extract-c --driver-mode` writes one automaton for the entry points (2026-12)

> Source of truth: [`synthesise_driver_automaton_ctxdsl`](../../crates/mununu-core/src/codesign/c_extract.rs) — surface: CLI-only — `mununu codesign extract-c` has no HTTP route

**Audience:** anyone who runs `mununu codesign extract-c --synthesize-automaton` on a C file with more than one function, or assembles a CTXDSL model from its JSON.

## TL;DR

- **Under `--driver-mode` the JSON changes.** With two or more entry points (non-interrupt functions that access a register), `driver_ctxdsl` is now the whole main-thread model: one automaton `Driver` with a state `Idle` and each function's register accesses as a path from `Idle` and back. Those functions no longer carry `automaton_ctxdsl`. Before, each function had its own automaton and `driver_ctxdsl` was a dispatcher on `call_<fn>` / `return_<fn>` labels that nothing synchronised with.
- **Why:** two functions that write one register each declared the write controllable, and a model gives a label one owner, so the assembled model did not load. The rule (maintainer, 2026-12-30): several C functions that write one register are one driver automaton, with the functions as alternative paths from an idle state.
- **Without `--driver-mode` nothing moves**, except a new warning (`SharedWriteLabel`) when two of the automata written declare the same write label: it names the label and the automata and points at `--driver-mode`. Under `--strict` a warning is an error, as before.
- With an `@mununu_isr` function, `composition_ctxdsl` lists `Driver` and the handler(s).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | if you call `extract-c --driver-mode`: concatenate `functions[].automaton_ctxdsl` (now only the handlers'), `driver_ctxdsl` and `composition_ctxdsl` as before; state names are `Idle`, `<Fn>_S<i>`, `<Fn>_Loop<i>`; the labels `call_<fn>` / `return_<fn>` are gone | re-extract; a formula over `Calling_<fn>` or `S<i>` of a function automaton needs the new names |
| **monono** | the same | the same |
| **mununu-ui** | none (the verb has no UI or HTTP surface) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

mununu#1361. `examples/industrial/codesign_nrf52_twim_i2c/firmware.ctxdsl` and `firmware_buggy.ctxdsl` are regenerated with clang 17.0.6 (`regenerate-ctxdsl.sh`): one `Driver` of 30 states over `twim_init`, `twim_tx`, `twim_rx`, `twim_txrx`; both load (`mununu context summarize`), and the test that loads every shipped example no longer lists them. Test: `x1361_a_driver_is_one_automaton_and_every_label_has_one_owner`.

## Not covered here

- The `Driver` models entry points called one at a time. It does not model re-entrancy.
- An interrupt handler that writes a register the driver also writes still gives two owners of that label; the extraction warns and has no setting for it.
- The extracted files carry no formulas; the example's properties are still evaluated on the hand-authored models.

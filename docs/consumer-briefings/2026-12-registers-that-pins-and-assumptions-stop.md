# Consumer briefing: a `holds` that depends on a register your pins or assumptions stop is a strict `unknown`, and a run held in reset is `unknown` whatever drives the enable (2026-12)

> Source of truth: [`StoppedByTies`](../../crates/mununu-core/src/adapter/btor2/stopped_by_ties.rs) + [`held_in_reset`](../../crates/mununu-core/src/adapter/btor2/held_in_reset.rs) + [`strict_reading`](../../crates/mununu-core/src/run_verdict.rs) — surface: CLI+API

**Audience:** anyone who gates with `--strict` or reads `verdict.strict_outcome` on a run that has a `--pin` (API `pins`) or an `assume` that holds an input.

## TL;DR

- **The strict reading asks what the ties switched off (mununu#1510).** When a register the property depends on stops moving because of a pin or an applied assumption, and moves without it, the row keeps its `holds` and the run's `strict_outcome` is `unknown`. The report carries a `stopped-by-ties` note that names each register, the value it stays at and the tie.
- **Only an input held at one value counts.** An assumption that relates signals over time (`a |=> b`) can also keep an error flag still. That proof keeps its strict `holds`, and a `stopped-by-assumption` note names the register and the assumption.
- **It is judged by the effect, not by the shape of the logic.** A boot counter, a sticky ready flag, a glitch filter, an LFSR divider or a mode register between the pin and the state all count.
- **When the question is not answered, the strict reading is `unknown` too**, with a `stopped-by-ties-not-decided` note that gives the reason (a budget). It stayed open on 6 of 1,867 runs, all `violated`, so it withheld nothing.
- **`--accept-stopped REGISTER` (API `accept_stopped`) accepts one register.** It is repeatable. With every register of the note accepted, the strict outcome is what it was. The run lists the accepted ones in `verdict.assumptions.accepted_stopped`.
- **An assumption that makes an undeclared reset impossible is said.** The note `disable-iff-removed-by-assumptions` names the `disable iff` condition and suggests to declare the reset. No outcome changes.
- **A run held in reset under an enable that an input drives is `unknown`, in `outcome` too.** With `if (go) st <= rst_n ? st + 1 : 0` and `--pin rst_n=0`, `st` can only load its reset value, so the `holds` said nothing about the design out of reset. It was a `holds` unless a wide divider ran somewhere in the design, also outside the property's logic; that no longer matters in either direction.
- **Everything else keeps `outcome` and the default exit code.** Only `--strict` and `strict_outcome` change.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a lane with a pin or an assumption that holds a reset active can go from `holds` to `unknown` in `outcome`, exit 3: declare the reset with `--reset` at the level of the RTL's reset branch. A strict lane with a pin that turns a feature off (`--pin en=0`) can go from `holds` to `unknown`, exit 3 | read the note: accept the register if the run is meant to be about the design with it stopped, or drop the pin |
| **monono** | as rosf, for contracts with an `@mununu_assume` or an `assume` that holds an input | as rosf |
| **mununu-ui** | nothing | nothing |
| anyone who proves an error flag under an environment assumption (`assume a \|=> b`, `assert !err`) | no outcome changes; a `stopped-by-assumption` note says which assumption keeps the flag still | none |
| any caller of the HTTP API | a new optional request field `accept_stopped` on `POST /api/v1/sv/verify-auto`, `/sv/verify-recoverability` and `/btor2/verify-recoverability`; a new optional `verdict.assumptions.accepted_stopped` | none unless you gate on `strict_outcome` |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |
| mununu-ui images | No. | The UI reads none of the new fields. |

## How to read it

```bash
mununu sv verify-auto dut.sv --reset rst_n=low --pin en=0 --json \
  | jq '{strict: .verdict.strict_outcome, stopped: [.notes[] | select(.kind == "stopped-by-ties") | .items[]]}'
# the run is about the design with them stopped
mununu --strict sv verify-auto dut.sv --reset rst_n=low --pin en=0 --accept-stopped cnt --accept-stopped st
```

## Schema

- Request: `accept_stopped` (array of register names, default empty).
- Response: `verdict.assumptions.accepted_stopped` (array, absent when empty).
- New note kinds, all scope caveats: `stopped-by-ties` (its `items` are the register names), `stopped-by-ties-not-decided`, `stopped-by-assumption`, `disable-iff-removed-by-assumptions`.

## Provenance

- **Issue:** #1510, and the maintainer's rulings of 2026-12-31.
- **Class:** `vacuous-pass` in [`docs/defect-classes.md`](../defect-classes.md).
- **Engines:** none for the stopped registers (the three-valued simulation of the BTOR2 model, a guard on the strict reading); `exact-symbolic` answers whether an assumption holds an input and whether a `disable iff` condition can be true.
- **Tests:** `x1510_a_register_the_ties_stop_is_found_by_its_effect`, `x1510_a_holds_with_a_register_the_ties_stop_is_a_strict_unknown_until_accepted`, `x1510_a_register_an_assumption_over_time_stops_is_noted_and_not_withheld`, `x1510_a_reset_the_assumptions_remove_is_noted`, `x1510_the_reached_states_are_covered`.
- **Measured:** with a linux binary of this change on SystemVerilog lifts. 997 RTL and BTOR2 runs: 59 moved from the build before, 49 of them from a strict `holds` to a strict `unknown` and 10 to `unknown` in both outcomes; no `unknown` became definite. 641 `sv verify-auto` runs with a pin or an assumption: 212 have a definite verdict as the right answer, and 10 of those, all `holds`, are now a strict `unknown`. None changes `outcome`.
- **Image-sweep:** owed on the pull request's head.

## Not covered here

- **A register that stops for a reason the simulation cannot fold** (a relation between two registers, a counter that moves first and then stops at a value it is compared with) is not found.
- **A `cover` that is not reached and a `violated`** keep their reading.
- **`sv verify-liveness`, `sv check-fsm` and `sv mutate`** have no strict `holds` to withhold; `sv mutate` carries the note in its baseline.

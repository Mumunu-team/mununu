# Two-module AXI-Lite example: a write response that is lost

> Source of truth: [`sv verify-auto` and `sv verify-recoverability`](../../../crates/mununu-cli/src/main.rs) — surface: CLI | API

A constructed example. The defect class is the one ZipCPU describes for a vendor's AXI slave
template ([article](https://zipcpu.com/formal/2019/05/13/axifull.html)). The modules here were
written from the AXI-Lite handshake rules and that description; they are not a copy of any
vendor's code, and the results below say nothing about a product.

## The defect

The slave takes one write at a time. `slot_busy` stops a second address, and it has to stay set
until the master has taken the response (`bvalid && bready`). In the buggy slave it is cleared as
soon as the data is accepted. If the master holds `bready` low, the slave accepts a second write
while the first response still waits. It has one place for a response, so two writes get one
answer.

| file | what it is |
|---|---|
| `axilite_write_slave_bug.sv` | the slave that frees its slot too early, with its assertions |
| `axilite_write_slave_fixed.sv` | the same slave, freeing the slot when the response is taken |
| `axilite_write_master.sv` | a master that may start a write before the last one is answered; `owed` counts the unanswered ones |
| `axilite_write_system_bug.sv`, `axilite_write_system_fixed.sv` | the master connected to each slave |

## Results

Measured on 2026-12-31 with mununu 0.5.12 and with development build `f1283a5f`; the outcomes are
the same.

| question | buggy | fixed |
|---|---|---|
| `a_no_response_lost`: no data is accepted while a response waits | violated | holds |
| `a_response_stays`: an offered response stays until it is taken | holds | holds |
| `c_response_waits`: a response does wait in some run | holds | holds |
| `AG EF (owed == 0)`: from every reachable state, the master can still get all its answers | violated | holds |

`a_response_stays` holds on both: the handshake on the wires is correct even when a response is
lost, so a protocol check of that rule alone does not find the defect. The last row is about the
two modules together. In the buggy system a state is reachable from which no input sequence brings
`owed` back to 0. The first row's counterexample takes four cycles.

```bash
cd examples/systemverilog/industrial
mununu sv verify-auto axilite_write_slave_bug.sv --reset rst=high
mununu sv verify-recoverability axilite_write_system_bug.sv \
  --source axilite_write_master.sv --source axilite_write_slave_bug.sv \
  --top axilite_write_system_bug --reset rst=high --target "master.owed == 0"
```

Replace `_bug` with `_fixed` for the other column. `--reset rst=high` starts the run from the state
the reset leaves and then holds the reset inactive; without it, a later build may start the
registers at any value and report the fixed slave as violated. Release 0.5.12 has no `--reset`:
leave it out of the first command, and write `--pin rst=0` in the second.

**In simulation.** Under Verilator, with `start` and `stall` held high for eight cycles and then
low, the buggy system accepts two writes, gives one response and stays at `owed == 1`; the fixed
system accepts two and gives two. With assertions enabled, `a_no_response_lost` fails in the
buggy slave.

**Not covered.** Address and data values are left out, there is one master and one slave on one
clock, and the read channels are not modelled.

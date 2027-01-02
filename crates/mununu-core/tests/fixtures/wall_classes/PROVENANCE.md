# Wall-class fixtures — provenance

These `.btor` files are Yosys BTOR2 lifts of RTL modules (each file's first line names the module
and the Yosys build; the header after it carries the upstream copyright line, the licence and the
change). A lift of licensed RTL is a derived work of it, so each fixture is under the
licence of the RTL it was lifted from. The RTL itself is vendored and pinned elsewhere in this
repository; the matrix (`tests/wall_class_matrix.rs`) names each case's reproduction path.

| fixture | lifted from | pinned in | licence |
|---|---|---|---|
| `aes_cipher_control_fsm.btor` | OpenTitan `aes_cipher_control_fsm` | `examples/verify/dc_opentitan_aes_cipher_control_fsm/source` (lowRISC/opentitan `558921cc`) | Apache-2.0 |
| `aes_ctr_fsm.btor` | OpenTitan `aes_ctr_fsm` | `examples/verify/dc_opentitan_aes_ctr_fsm/source` (`558921cc`) | Apache-2.0 |
| `csrng_main_sm.btor` | OpenTitan `csrng_main_sm` | `examples/verify/dc_opentitan_csrng_main_sm/source` (`558921cc`) | Apache-2.0 |
| `csrng_main_sm_fsm.btor` | `examples/recoverability/csrng_main_sm_fsm.sv`, an extract of OpenTitan `csrng_main_sm` | as above | Apache-2.0 |
| `edn_boot_sm.btor` | `examples/recoverability/edn_boot_sm.sv`, an extract of OpenTitan `edn_main_sm` | `examples/verify/dc_opentitan_edn_main_sm/source` (`558921cc`) | Apache-2.0 |
| `otbn_start_stop_fsm.btor` | OpenTitan `otbn_start_stop_control` (`examples/recoverability/otbn_start_stop_fsm.sv`) | `examples/verify/dc_opentitan_otbn_start_stop_control/source` (`558921cc`) | Apache-2.0 |
| `rom_ctrl_fsm.btor` | OpenTitan `rom_ctrl_fsm` (`examples/recoverability/rom_ctrl_fsm.sv`) | `examples/verify/dc_opentitan_rom_ctrl_fsm/source` (`558921cc`) | Apache-2.0 |
| `prim_arbiter_tree_n8.btor` | OpenTitan `prim_arbiter_tree` (N = 8) | `examples/verify/dc_opentitan_prim_arbiter_tree/source` (`558921cc`) | Apache-2.0 |
| `i2c_scl_padoen.btor` | OpenCores I²C master (`i2c_master_top`) | not in this repository; the public mirror freecores/i2c at `dba90b2e` (below) | the OpenCores core's own notice, in the fixture's header and below |

The Apache-2.0 text is [`LICENSES/Apache-2.0.txt`](../../../../../LICENSES/Apache-2.0.txt) at the
repository root; the root `THIRD_PARTY.md` lists every vendored directory.

**The OpenCores notice.** The OpenCores I2C master core (Richard Herveille,
<http://www.opencores.org/projects/i2c/>) distributes its RTL under a notice that asks for the
copyright statement and the disclaimer to be kept in derived work. `i2c_scl_padoen.btor` carries it
as comment lines after Yosys's banner, and the
repository's `NOTICE` repeats it. The text is the same in `i2c_master_top.v`,
`i2c_master_byte_ctrl.v` and `i2c_master_bit_ctrl.v`, and in every revision of them in the public
mirror `freecores/i2c`:

```text
Copyright (C) 2001 Richard Herveille
                   richard@asics.ws

This source file may be used and distributed without
restriction provided that this copyright statement is not
removed from the file and that any derivative work contains
the original copyright notice and the associated disclaimer.

    THIS SOFTWARE IS PROVIDED ``AS IS'' AND WITHOUT ANY
EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
FOR A PARTICULAR PURPOSE. IN NO EVENT SHALL THE AUTHOR
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,
INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE
GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR
BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN  CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT
OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
```

**Source revision.** `i2c_scl_padoen.btor` was lifted on 2026-12-31 from the public mirror
<https://github.com/freecores/i2c> at commit `dba90b2e048987c0f67a6b7037697633c466629b`, whose
message reads "Sync rtl/verilog to OpenCores SVN rev 76" (the mirror's statement; the OpenCores
repository itself was not consulted). The files, all under `rtl/verilog/`, with their git blob hashes:

| file | blob |
|---|---|
| `i2c_master_top.v` | `fa64a5334408ec5190c840c376c89f7d64e631d5` |
| `i2c_master_byte_ctrl.v` | `f896145306a84796dbde23d4cf720b6f1030ce43` |
| `i2c_master_bit_ctrl.v` | `f2bdb68d9fb46d9f01d13a25b8fe3518d14ae7eb` |
| `i2c_master_defines.v` | `e81c546a6dae84957fd67e5261e4e5e37c3467a0` |
| `timescale.v` | `60d4ecbd1037ab1681914e071563893a6ae4b3e4` |

**Recipe.** With mununu 0.5.12 (e057ca6) and the Yosys 0.68+120 of oss-cad-suite 2026-08-24, in a
directory holding those five files:

```bash
MUNUNU_KEEP_YOSYS_TMP=1 mununu sv verify-auto i2c_master_top.v \
  --source i2c_master_byte_ctrl.v --source i2c_master_bit_ctrl.v \
  --source i2c_master_defines.v --source timescale.v \
  --top i2c_master_top --engine exact-symbolic \
  --template rtl_recoverable --template-arg 'TARGET=scl_padoen_o == 1'
```

The fixture is the `design.btor` of the kept `mununu-yosys-*` directory, unchanged below the header.

**Against the lift it replaces.** The earlier fixture came from a local copy whose top module named
the internal reset `rst_n` where the mirror has `rst_i`; no other named signal differs. The new file
has the same 10 inputs, 7 outputs and 44 registers, plus one free 8-bit cell, `mununu_x_0`, in the
read mux of `wb_dat_o`, which this front end adds for a default no address selects. With the
registers paired by name, the 44 next-state functions and the 7 outputs of the two files are equal
for every state and input (`btormc`, a one-step miter; a miter with one output inverted is satisfiable).

| property (`btor2 verify-recoverability`, mununu 0.5.12) | earlier lift | this lift |
|---|---|---|
| `AG EF (scl_padoen_o == 1)`, reset free | holds, `exact` | holds, `exact` |
| `AG EF (scl_padoen_o == 1)`, `--pin arst_i=1` | holds, `exact` | holds, `exact` |

## `two_clock_fifo.btor`

The ticked lift (mununu#1487) of `two_clock_fifo.sv`, a depth-8 FIFO with Gray pointers and two-stage
synchronisers between two independent clocks. The RTL was written for this repository.

**Recipe.** In the `mununu-sva` image (Yosys 0.71+230):

```bash
MUNUNU_SHADOW_BTOR2_DUMP=two_clock_fifo.btor mununu sv verify-auto two_clock_fifo.sv --reset rst_n=low
```

The fixture is that dump without its comment lines, with a header of its own. It has no `bad` node: the
test takes the negation of `mununu_tick_ok<n>` as the `bad` of case `n`.

**Oracle.** A breadth-first search written from the RTL text in Python, outside mununu: on each step any
subset of the two clocks ticks, with `push` and `pop` free. It visits 9,184 states (diameter 31). In all
of them `a_no_overflow`, `a_full` and `a_empty` hold, and `a_gray` holds on every `wclk` tick; `a_wrong`
and `a_wrong_exact` first fail in a state 8 steps from reset.

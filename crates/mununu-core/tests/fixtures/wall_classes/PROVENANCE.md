# Wall-class fixtures — provenance

These `.btor` files are Yosys BTOR2 lifts of RTL modules (each file's first line names the module
and the Yosys build). A lift of licensed RTL is a derived work of it, so each fixture is under the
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
| `i2c_scl_padoen.btor` | OpenCores I²C master (`i2c_master_top`) | **not in this repository**: the RTL was lifted from a local copy and is not vendored | the OpenCores core's own notice, in the fixture's header and below |

The Apache-2.0 text is [`LICENSES/Apache-2.0.txt`](../../../../../LICENSES/Apache-2.0.txt) at the
repository root; the root `THIRD_PARTY.md` lists every vendored directory.

**The OpenCores notice.** The OpenCores I2C master core (Richard Herveille,
<http://www.opencores.org/projects/i2c/>) distributes its RTL under a notice that asks for the
copyright statement and the disclaimer to be kept in derived work. `i2c_scl_padoen.btor` carries it
as comment lines after Yosys's banner (added 2026-12-30; the lift itself is unchanged), and the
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

**Gap.** The revision of the core that was lifted is not established: the RTL came from a local
copy that was not vendored. The line numbers the lift records match no single revision of the
public mirror (the byte controller's match the revisions before its 2015 slave-mode change).
Whoever re-lifts this fixture records the revision here.

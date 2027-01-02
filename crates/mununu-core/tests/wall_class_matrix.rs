//! Track R — the **wall-class lever-evaluation matrix** (`.claude/plans/wall-class-lever-evaluation.md`).
//!
//! A FIXED set of class-representative recoverability cases (§ `CASES`) × the mechanisms with a
//! corpus claim — the SINGLETONS (`default` = exact-first+WP · `cube-wp` · `cube-craig`) AND the
//! `combined` COMPOSED plan (config-pin + exact + cube + ranking + guard + Craig, via
//! [`solve_recoverability_combined`]) — run as ONE matrix so a lever is judged on the class it
//! TARGETS, not on whatever design happened to be handy. Crucially, no single mechanism is
//! expected to flip a ⊥ alone: the `combined` column measures whether COMPOSITION decides what
//! every singleton leaves ⊥ (the planner's raison d'être). The run prints a `class × lever →
//! verdict` table and asserts the SOUNDNESS invariant (no lever contradicts the oracle) + that
//! each decidable case is decided by at least one lever. A `*` on a `combined` verdict = the
//! decision is config-SCOPED (pins were applied).
//!
//! `#[ignore]` — a validation HARNESS (some cones are wide + the Craig lever needs MathSAT), run on
//! demand: `cargo test -p mununu-core --test wall_class_matrix -- --ignored --nocapture`
//! (in `mununu-sva-pono` with `MUNUNU_MATHSAT_PATH` set, the `cube-craig` column comes alive).

use mununu_core::adapter::btor2::cegar::PredicateSource;
use mununu_core::adapter::btor2::kliveness_monitor::KlivenessLadder;
use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
use mununu_core::adapter::liveness_rescue::{parse_response_atom, response_kliveness};
use mununu_core::adapter::recoverability::{
    verify_recoverability, verify_recoverability_scalable,
    verify_recoverability_scalable_with_source, verify_recoverability_spcr_only,
};
use mununu_core::adapter::trap_certificate::trap_certificate_verdict;
use mununu_core::planner::solve_recoverability_combined;
use mununu_core::verdict::PropertyVerdict;

/// The sound oracle verdict for a case — what a COMPLETE analysis reaches.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Oracle {
    Holds,
    Violated,
    /// A trap the abstraction can't prove — the sound requirement is only "never fabricate Holds".
    NeverHolds,
    /// No current lever decides it (register-dominated / research-⊥) — documented, not asserted.
    HardUnknown,
}

struct Case {
    name: &'static str,
    class: &'static str,
    btor2: &'static str,
    target: &'static str,
    oracle: Oracle,
    /// Provenance: `"RTL:<design>"` for a lifted design, `"synthetic"` for a hand-written
    /// class fixture. The requirement (2026-07-26) is an RTL representative for every class;
    /// synthetic fixtures are labelled "awaiting RTL" so the gap is explicit + trackable.
    source: &'static str,
    /// Config/reset inputs baked to constants BEFORE the levers run (e.g. `rst_ni=1` to pin an
    /// active-low reset inactive → the operational, no-reset recoverability question). A pinned
    /// verdict is config-SCOPED but sound (the exact engine on the concrete pinned model is
    /// 2-valued sound); used to source the RTL VIOLATED class from a reset-recovering FSM.
    pin: &'static [(&'static str, u64)],
}

fn is_rtl(c: &Case) -> bool {
    c.source.starts_with("RTL")
}

// ---- The fixed class-representative set --------------------------------------------------------
// Synthetic fixtures mirror the recoverability/cegar test corpus (kept in sync by class, not
// copied blindly); the RTL case is a checked-in lifted BTOR2.

const RESPONDER: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 state 1 st
4 zero 1
5 init 1 3 4
6 input 2 go
7 one 1
8 constd 1 2
9 eq 2 3 4
10 eq 2 3 7
11 ite 1 6 7 4
12 ite 1 10 8 4
13 ite 1 9 11 12
14 next 1 3 13
";

const STALLER: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 state 1 st
4 zero 1
5 init 1 3 4
6 input 2 go
7 one 1
8 constd 1 2
9 constd 1 3
10 eq 2 3 4
11 eq 2 3 7
12 ite 1 6 7 4
13 ite 1 11 9 3
14 ite 1 10 12 13
15 next 1 3 14
";

const WIDE_RECOVERABLE: &str = "\
1 sort bitvec 300
2 sort bitvec 2
3 sort bitvec 1
4 state 1 cnt
5 zero 1
6 init 1 4 5
7 inc 1 4
8 next 1 4 7
9 state 2 st
10 zero 2
11 init 2 9 10
12 one 2
13 eq 3 9 10
14 eq 3 4 5
15 ite 2 14 12 10
16 ite 2 13 15 10
17 next 2 9 16
";

const WIDE_TRAP: &str = "\
1 sort bitvec 300
2 sort bitvec 2
3 sort bitvec 1
4 state 1 cnt
5 zero 1
6 init 1 4 5
7 inc 1 4
8 next 1 4 7
9 state 2 st
10 zero 2
11 init 2 9 10
12 constd 2 2
13 eq 3 4 5
14 ite 2 13 12 12
15 next 2 9 14
";

const TRAP_UF_W48: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 sort bitvec 48
4 state 1 ctrl
5 zero 1
6 init 1 4 5
7 state 3 data
8 zero 3
13 one 3
30 constd 3 2
9 init 3 7 13
10 input 2 start
11 one 1
12 constd 1 2
14 eq 2 4 5
15 eq 2 4 11
23 eq 2 7 8
17 ite 1 10 11 5
25 ite 1 23 12 11
18 ite 1 15 25 5
19 ite 1 14 17 18
20 next 1 4 19
31 add 3 7 30
22 next 3 7 31
";

/// mununu#602 — the crossed-vector field (see the case). `flag_o` is bit 128 of the
/// second copy, i.e. bit 128 of the free input two cycles back: always recoverable.
const CROSSED_VECTOR_FIELD: &str = "\
1 sort bitvec 736
2 input 1 rd_words
3 state 1 words
4 next 1 3 2
5 state 1 words_sync
6 next 1 5 3
7 sort bitvec 32
8 sort bitvec 1
9 slice 7 5 159 128 word4
10 slice 8 9 0 0 flag
11 uext 8 10 0 flag_o
";

const POS_W48: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 sort bitvec 48
4 state 1 ctrl
5 zero 1
6 init 1 4 5
7 state 3 data
8 zero 3
9 init 3 7 8
10 input 2 start
11 one 1
12 constd 1 2
13 one 3
14 eq 2 4 5
15 eq 2 4 11
23 eq 2 7 8
24 and 2 10 23
17 ite 1 24 11 5
18 ite 1 15 12 5
19 ite 1 14 17 18
20 next 1 4 19
21 add 3 7 13
22 next 3 7 21
";

const CLASS2_DATADEP: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 sort bitvec 48
4 state 1 ctrl
5 zero 1
6 init 1 4 5
7 state 3 data
30 constd 3 7
9 init 3 7 30
10 input 2 start
11 one 1
14 eq 2 4 5
15 eq 2 4 11
23 eq 2 7 30
17 ite 1 10 11 5
25 ite 1 23 5 11
18 ite 1 15 25 5
19 ite 1 14 17 18
20 next 1 4 19
22 next 3 7 7
";

// The ITERATION-BOUND class (A2 of the engine-performance roadmap, 2026-10-07): a 1920×1080
// raster — `hcount` wraps at 1920, `vcount` advances on that wrap and wraps at 1080 — with the
// recovery target "the last line". 22 state bits, so the exact engine takes it within the cap,
// but its `EF` walks the frame one pre-image per iteration (`iters ≈ 1.95·h·v` ≈ 4.0 M).
// Oracle HOLDS: every state reaches the frame end. Measured 2026-10-07, with and without the
// squaring rescue (`MUNUNU_BDD_SQUARING=0`): every column reads HOLDS either way — without the
// rescue the exact member abstains on the 2^20 ITERATION budget after ~3 s and the ladder's
// cube escalation decides; with it the exact member decides in milliseconds (23 relational
// products). So on THIS set the lever's reach is cost and decider, not verdict; its
// unknown → verdict reach is on the reach portfolio (`btor2 verify`, no cube escalation:
// forward 2^32 `unknown` → `violated`). The class is represented here so that stays measured.
// Synthetic; the RTL representative is a video timing generator (a consumer's 640×480
// raster-wrap property is the instance behind the `MUNUNU_BDD_ITER_BUDGET` note in CLAUDE.md).
const RASTER_1080P: &str = "\
1 sort bitvec 1
2 sort bitvec 11
3 sort bitvec 11
4 state 2 hcount
5 state 3 vcount
6 zero 2
7 zero 3
8 init 2 4 6
9 init 3 5 7
10 constd 2 1919
11 constd 3 1079
12 eq 1 4 10
13 eq 1 5 11
14 one 2
15 one 3
16 add 2 4 14
17 add 3 5 15
18 ite 2 12 6 16
19 next 2 4 18
20 ite 3 13 7 17
21 ite 3 12 20 5
22 next 3 5 21
";

// The Craig-DISCRIMINATING case: exact decides it (small), but the CUBE path needs the emergent
// relational invariant `data == target` that only Craig discovers — cube-wp ⊥, cube-craig HOLDS.
const CRAIG_EMERGENT: &str = "\
1 sort bitvec 1
2 sort bitvec 3
3 state 1 busy
4 state 2 data
5 state 2 target
6 one 1
7 zero 1
8 zero 2
9 one 2
10 init 1 3 6
11 init 2 4 8
12 init 2 5 8
13 add 2 4 9
14 next 2 4 13
15 add 2 5 9
16 next 2 5 15
17 eq 1 4 5
18 ite 1 17 7 3
19 next 1 3 18
";

// RTL — lifted i2c (44 registers); the register-dominated cone (86% data-dependent, per the
// register-width probe) that NO current lever decides. Source revision
// and lift recipe: fixtures/wall_classes/PROVENANCE.md.
const I2C_SCL_PADOEN: &str = include_str!("fixtures/wall_classes/i2c_scl_padoen.btor");

// RTL — lifted OpenTitan aes_cipher_control_fsm (5-state sparse FSM), via the Auto→slang
// fallback (#396; read_verilog rejects its `module … import aes_pkg::*;`). Two classes from one
// design: free-reset recoverability HOLDS (reset clears any state); reset PINNED (`rst_ni=1`,
// the standard operational reset-gating) → VIOLATED (the FSM traps in its absorbing error state,
// only reset recovers). Reproduce: examples/verify/dc_opentitan_aes_cipher_control_fsm/source.
const AES_CIPHER: &str = include_str!("fixtures/wall_classes/aes_cipher_control_fsm.btor");
// More RTL FSMs of the SAME two classes (breadth across designs, via the #396 Auto→slang
// fallback): OpenTitan csrng_main_sm (single 6-bit sparse FSM, idle MainSmIdle=55) + aes_ctr_fsm
// (idle CTR_IDLE=14). Same pattern: free-reset HOLDS, reset-pinned `rst_ni=1` VIOLATED.
const CSRNG: &str = include_str!("fixtures/wall_classes/csrng_main_sm.btor");
const AES_CTR: &str = include_str!("fixtures/wall_classes/aes_ctr_fsm.btor");

// RTL — the OpenTitan EDN main state machine's boot handshake, extracted (verbatim FSM transitions) to
// examples/recoverability/edn_boot_sm.sv and lifted. The corpus's genuine POSITIONAL env-strategy case:
// reaching BootUniAckWait (state_q==44) needs `boot_req_mode_i=1` in Idle (start) AND `=0` in BootDone
// (progress) — no constant hold works. Free-input `AG EF(state_q==44)` HOLDS (∃ the positional path).
const EDN_BOOT: &str = include_str!("fixtures/wall_classes/edn_boot_sm.btor");

/// The fixture with `rst_ni` held inactive, and its start state left as the fixture has it.
/// Behind a reset still free a register's name is the reset mux, a function of that input, and
/// not the register (mununu#1346).
fn reset_held(btor2: &str) -> String {
    let (held, pinned) = mununu_core::adapter::btor2::pin::pin_inputs_to_constants(
        btor2,
        &[("rst_ni".to_string(), 1)],
    );
    assert_eq!(pinned, ["rst_ni=1"], "the fixture has the reset input");
    held
}

// RTL — the OpenTitan CSRNG app-command state machine, extracted (verbatim FSM transitions) to
// examples/recoverability/csrng_main_sm_fsm.sv and lifted (name-preserving, distinct from the anonymous
// CSRNG fixture above). This is edn's MONOTONE A/B CONTROL: reaching MainSmCmdVld (state_q==16) is a
// straight assert-to-progress pipeline (Idle→ParseCmd→CmdPrep→CmdVld), so a SINGLE CONSTANT input vector
// drives it — no input needs a state-dependent (positional) value. The env-strategy lever therefore has
// ZERO marginal reach here (the shipped constant-hold already suffices), the exact opposite of edn_boot.
const CSRNG_MAIN_SM: &str = include_str!("fixtures/wall_classes/csrng_main_sm_fsm.btor");

// RTL — the OpenTitan OTBN (big-number crypto co-processor) start/stop controller FSM, extracted verbatim
// to examples/recoverability/otbn_start_stop_fsm.sv and lifted. The SECOND real POSITIONAL env-strategy
// case, from a DIFFERENT module family than edn (a start/execute/secure-wipe handshake, not a boot flow)
// and a DIFFERENT positional flavor: reaching Running (state_q==119) needs `urnd_reseed_ack_i=0` in Halt
// (a stray ACK there hits the spurious-ACK security trap → Locked) AND `=1` in UrndRefresh (to progress)
// — an "acknowledge only when expected" discipline. No constant ACK hold reaches Running; free HOLDS.
const OTBN_START_STOP: &str = include_str!("fixtures/wall_classes/otbn_start_stop_fsm.btor");

// RTL — the OpenTitan ROM controller check FSM, extracted verbatim to
// examples/recoverability/rom_ctrl_fsm.sv and lifted. The THIRD real POSITIONAL env-strategy case, and a
// SECOND instance of the otbn "ack-when-expected" flavor (confirming it recurs across OT security FSMs):
// reaching the terminal Done (state_q==518) needs `kmac_done_i=0` at ReadingLow (a stray ACK trips the
// SEC_CM consistency check → Invalid) AND `=1` at ReadingHigh/RomAhead (to progress to Checking→Done).
// The FSM is LINEAR (upstream ASSERT_FPV_LINEAR_FSM) so Done is unique-path; no constant ACK reaches it.
// The rom_ctrl_counter / rom_ctrl_compare submodules are black-boxed to free inputs (counter_*/checker_*).
const ROM_CTRL_FSM: &str = include_str!("fixtures/wall_classes/rom_ctrl_fsm.btor");

// ARRAY-CONTENT-GATED νµ recoverability (the SPCR class, PR #410). `AG EF(busy==0)` where recovery
// routes through ARRAY CONTENT read at a latched index: `busy` clears only when `mem[key]==all-ones`.
// exact-symbolic SKIPs the in-cone `$mem`; the plain cube's must-edge is an AUFBV ∀-over-array query
// → Unknown → the νµ abstains (⊥). SPCR registerizes the accessed cell + drops the array → QF_BV →
// exact decides. TWO sibling cases mark the FRAGMENT BOUNDARY (the whole point of the class):
//   (decides) `key` latches `waddr` (the write address) → the index only ever moves TO the written
//             cell → `mem'[key']=mem'[waddr]=wdata` exact → SPCR applies → HOLDS.
//   (abstains) `key` latches a free input `sel` INDEPENDENT of `waddr` → the index jumps to an
//             arbitrary past-written cell no finite prophecy-set tracks → SPCR soundly abstains
//             (`spcr` col = SKIP) → exact SKIP + ∀-array cube ⊥ → HardUnknown.
// synthetic: the class is measured-ABSENT from real RTL corpora (0/135 AssertLLM2, 0/315 HWMCC20,
// full OpenTitan hw/ip sweep — the only near-miss, the OTBN loop stack, recovers via a down-counter
// + PC-match, not a stored-content value-test), so there is no RTL representative to lift.
const ARRAY_CONTENT_SPCR: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 sort array 2 2
4 input 1 start
5 input 2 waddr
6 input 2 wdata
7 state 1 busy
8 state 2 key
9 state 3 mem
10 const 1 0
11 init 1 7 10
12 const 2 00
13 init 2 8 12
14 const 2 11
15 read 2 9 8
16 eq 1 15 14
17 not 1 7
18 and 1 4 17
19 const 1 1
20 and 1 7 16
21 ite 1 20 10 7
22 ite 1 18 19 21
23 next 1 7 22
24 ite 2 18 5 8
25 next 2 8 24
26 write 3 9 5 6
27 next 3 9 26
";

// Sibling of ARRAY_CONTENT_SPCR with ONE change: `key` latches the independent input `sel` (nid 28)
// instead of `waddr` (nid 5) — the outside-the-fragment boundary case (SPCR abstains soundly).
const ARRAY_CONTENT_INDEP: &str = "\
1 sort bitvec 1
2 sort bitvec 2
3 sort array 2 2
4 input 1 start
5 input 2 waddr
6 input 2 wdata
7 state 1 busy
8 state 2 key
9 state 3 mem
10 const 1 0
11 init 1 7 10
12 const 2 00
13 init 2 8 12
14 const 2 11
15 read 2 9 8
16 eq 1 15 14
17 not 1 7
18 and 1 4 17
19 const 1 1
20 and 1 7 16
21 ite 1 20 10 7
22 ite 1 18 19 21
23 next 1 7 22
24 ite 2 18 28 8
25 next 2 8 24
26 write 3 9 5 6
27 next 3 9 26
28 input 2 sel
";

const NO_PIN: &[(&str, u64)] = &[];
const PIN_RST: &[(&str, u64)] = &[("rst_ni", 1)];

fn cases() -> Vec<Case> {
    vec![
        // ---- synthetic class fixtures (mechanism checks; awaiting RTL representatives) ----
        Case {
            name: "responder",
            class: "decidable-exact/HOLDS",
            btor2: RESPONDER,
            target: "st == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "staller",
            class: "decidable-exact/VIOLATED",
            btor2: STALLER,
            target: "st == 0",
            oracle: Oracle::Violated,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "wide_recoverable",
            class: "wide-cube/HOLDS",
            btor2: WIDE_RECOVERABLE,
            target: "st == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "wide_trap",
            class: "wide-cube/VIOLATED",
            btor2: WIDE_TRAP,
            target: "st == 0",
            oracle: Oracle::Violated,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "trap_uf_w48",
            class: "uf-wrap/soundness",
            btor2: TRAP_UF_W48,
            target: "ctrl == 0",
            oracle: Oracle::NeverHolds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "pos_w48",
            class: "wide-datapath-return/HOLDS",
            btor2: POS_W48,
            target: "ctrl == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "class2_datadep",
            class: "guard-atom/HOLDS",
            btor2: CLASS2_DATADEP,
            target: "ctrl == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "craig_emergent",
            class: "invariant-class/HOLDS",
            btor2: CRAIG_EMERGENT,
            target: "busy == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "raster_1080p",
            class: "iteration-bound/HOLDS",
            btor2: RASTER_1080P,
            target: "vcount == 1079",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        // The SPCR class (PR #410) + its fragment boundary. `array_content_spcr` is decided ONLY via
        // the SPCR pre-pass (exact SKIPs the in-cone array; the ∀-array cube leaves ⊥) — so the
        // completeness assertion below is a live regression guard on SPCR's marginal reach. The
        // independent-index sibling is HardUnknown (SPCR soundly abstains → the class's honest ⊥).
        Case {
            name: "array_content_spcr",
            class: "array-content-gated/HOLDS",
            btor2: ARRAY_CONTENT_SPCR,
            target: "busy == 0",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        Case {
            name: "array_content_indep_idx",
            class: "array-content-indep-idx/⊥",
            btor2: ARRAY_CONTENT_INDEP,
            target: "busy == 0",
            oracle: Oracle::HardUnknown,
            source: "synthetic",
            pin: NO_PIN,
        },
        // mununu#602 — a 32-bit field of a 23-word (736-bit) packed vector crossed twice, read
        // through a constant part-select. The signal-level cone is 3 × 736 = 2,208 bits (exact
        // abstains on the cap); the bit-level cone is 96 and exact decides. The consumer's
        // `bundle_cdc` shape; synthetic until that design lifts here.
        Case {
            name: "crossed_vector_field",
            class: "wide-vector-slice/HOLDS",
            btor2: CROSSED_VECTOR_FIELD,
            target: "flag_o == 1",
            oracle: Oracle::Holds,
            source: "synthetic",
            pin: NO_PIN,
        },
        // ---- RTL class-representatives (lifted designs — the curation target) ----
        Case {
            name: "i2c_scl_padoen",
            class: "register-dominated/⊥",
            btor2: I2C_SCL_PADOEN,
            target: "scl_padoen_o == 1",
            oracle: Oracle::HardUnknown,
            source: "RTL:i2c",
            pin: NO_PIN,
        },
        Case {
            name: "aes_cipher (free)",
            class: "decidable/HOLDS",
            btor2: AES_CIPHER,
            target: "aes_cipher_ctrl_cs == 9",
            oracle: Oracle::Holds,
            source: "RTL:opentitan-aes",
            pin: NO_PIN,
        },
        Case {
            name: "aes_cipher (rst pinned)",
            class: "operational/VIOLATED",
            btor2: AES_CIPHER,
            target: "aes_cipher_ctrl_cs == 9",
            oracle: Oracle::Violated,
            source: "RTL:opentitan-aes",
            pin: PIN_RST,
        },
        Case {
            name: "csrng (free)",
            class: "decidable/HOLDS",
            btor2: CSRNG,
            target: "state_q == 55",
            oracle: Oracle::Holds,
            source: "RTL:opentitan-csrng",
            pin: NO_PIN,
        },
        Case {
            name: "csrng (rst pinned)",
            class: "operational/VIOLATED",
            btor2: CSRNG,
            target: "state_q == 55",
            oracle: Oracle::Violated,
            source: "RTL:opentitan-csrng",
            pin: PIN_RST,
        },
        Case {
            name: "aes_ctr (free)",
            class: "decidable/HOLDS",
            btor2: AES_CTR,
            target: "aes_ctr_cs == 14",
            oracle: Oracle::Holds,
            source: "RTL:opentitan-aes",
            pin: NO_PIN,
        },
        Case {
            name: "aes_ctr (rst pinned)",
            class: "operational/VIOLATED",
            btor2: AES_CTR,
            target: "aes_ctr_cs == 14",
            oracle: Oracle::Violated,
            source: "RTL:opentitan-aes",
            pin: PIN_RST,
        },
    ]
}

fn v(r: &Result<PropertyVerdict, String>) -> &'static str {
    match r {
        Ok(PropertyVerdict::Holds) => "HOLDS",
        Ok(PropertyVerdict::Violated) => "VIOL ",
        Ok(PropertyVerdict::Unknown) => "  ⊥  ",
        Ok(PropertyVerdict::Skipped) => "SKIP ",
        Err(_) => "ERR  ",
    }
}

fn is_holds(r: &Result<PropertyVerdict, String>) -> bool {
    matches!(r, Ok(PropertyVerdict::Holds))
}
fn is_viol(r: &Result<PropertyVerdict, String>) -> bool {
    matches!(r, Ok(PropertyVerdict::Violated))
}
fn decides(r: &Result<PropertyVerdict, String>, want: PropertyVerdict) -> bool {
    matches!(r, Ok(x) if *x == want)
}

#[test]
#[ignore = "manual: validation harness: wide cones + cube-craig needs MathSAT (mununu-sva-pono)"]
fn wall_class_matrix() {
    let mathsat = std::env::var_os("MUNUNU_MATHSAT_PATH").is_some();
    println!(
        "\n{:32} {:26} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6}",
        "case", "class", "dflt", "wp", "craig", "spcr", "comb", "trap", "kl-af"
    );
    println!("{}", "-".repeat(112));

    let mut soundness_violations = Vec::new();
    let mut craig_unique = Vec::new();
    let mut spcr_decided = Vec::new(); // array-content cases the SPCR pre-pass decides (its reach)
    let mut combined_fullspace = Vec::new(); // ⊥-singletons → combined decides with NO pins (transfers)
    let mut trap_unique = Vec::new(); // every other lever non-VIOLATED → the trap certificate refutes
    let mut klaf_unique = Vec::new(); // every other lever non-HOLDS → the k-liveness strengthening proves

    let mut rtl_classes = std::collections::BTreeSet::new();
    let mut synthetic_classes = std::collections::BTreeSet::new();

    for c in cases() {
        // Bake the case's reset/config pins (e.g. `rst_ni=1` — the standard operational
        // reset-gating) into the model BEFORE the levers. Sound: the exact engine on the
        // concrete pinned model is 2-valued sound (the operational, out-of-reset question).
        let model = if c.pin.is_empty() {
            c.btor2.to_string()
        } else {
            let pins: Vec<(String, u64)> = c.pin.iter().map(|(n, v)| (n.to_string(), *v)).collect();
            pin_inputs_to_constants(c.btor2, &pins).0
        };
        if is_rtl(&c) {
            rtl_classes.insert(c.class);
        } else {
            synthetic_classes.insert(c.class);
        }
        let dflt = verify_recoverability(&model, c.target);
        let wp = verify_recoverability_scalable(&model, c.target, &[]);
        let craig = verify_recoverability_scalable_with_source(
            &model,
            c.target,
            &[],
            PredicateSource::CraigInterpolation,
        );
        // The SPCR pre-pass in ISOLATION (its own `spcr` column): Holds/Violated when SPCR applies +
        // exact decides the array-free design, Skipped when SPCR does not apply (no array / outside
        // the fragment → sound abstention). Attributes an array-content decision to SPCR — otherwise
        // invisible because SPCR is embedded inside `dflt`/`wp`.
        let spcr = verify_recoverability_spcr_only(&model, c.target);
        // The COMPOSED plan (exact-first + cube + ranking + guard + Craig) — the whole point of a
        // planner: a lever that is 0 alone can contribute in combination. It runs only SOUND,
        // transferable levers (the earlier unsound auto-input-pinning was removed — see
        // `solve_recoverability_combined`), so its verdict is full-space and oracle-comparable.
        let combined = solve_recoverability_combined(&model, c.target);
        // The trap certificate (a reachable closed set disjoint from the target) — VIOLATED-only by
        // construction: it never produces Holds. `reset_pinned` = the case pins its reset, so a
        // `state_q` alias behind the async-reset mux resolves to its state cell.
        let trap = trap_certificate_verdict(&model, c.target, !c.pin.is_empty());
        // Track V (V2/V3) — the k-liveness response rung on the universal strengthening
        // `AG(¬target → AF target)`, which implies `AG EF target`: HOLDS-only by construction (its
        // HOLDS transfers; anything else is ⊥ — a violated strengthening says nothing about the
        // branching property, recovery may be optional). engine: proof-directed reach portfolio
        // (rIC3 portfolio mode, Pono `ic3bits`, native k-induction) on the commit-and-count monitor.
        let klaf = parse_response_atom(c.target).map(|good| {
            match response_kliveness(&model, &good.negated(), &good, &[], !c.pin.is_empty(), None) {
                KlivenessLadder::Holds { .. } => PropertyVerdict::Holds,
                _ => PropertyVerdict::Unknown,
            }
        });
        println!(
            "{:32} {:26} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6}",
            c.name,
            c.class,
            v(&dflt),
            v(&wp),
            v(&craig),
            v(&spcr),
            v(&combined),
            v(&trap),
            v(&klaf)
        );

        // SOUNDNESS invariant — no lever may contradict the oracle. The `combined` plan is included:
        // it now returns only full-space, transferable verdicts, so a contradiction would be a real
        // composition-soundness bug (the gap the removed input-pinning previously hid).
        for (lever, r) in [
            ("default", &dflt),
            ("cube-wp", &wp),
            ("cube-craig", &craig),
            ("spcr", &spcr),
            ("combined", &combined),
            ("trap", &trap),
            ("kl-af", &klaf),
        ] {
            let bad = match c.oracle {
                Oracle::Holds => is_viol(r),
                Oracle::Violated => is_holds(r),
                Oracle::NeverHolds => is_holds(r),
                Oracle::HardUnknown => false,
            };
            if bad {
                soundness_violations.push(format!("{}::{} = {}", c.name, lever, v(r)));
            }
        }

        // COMPLETENESS — a decidable case is decided by at least one lever.
        match c.oracle {
            Oracle::Holds => assert!(
                decides(&dflt, PropertyVerdict::Holds)
                    || decides(&wp, PropertyVerdict::Holds)
                    || decides(&craig, PropertyVerdict::Holds)
                    || decides(&spcr, PropertyVerdict::Holds),
                "{} (HOLDS) is decided by no lever",
                c.name
            ),
            Oracle::Violated => assert!(
                decides(&dflt, PropertyVerdict::Violated)
                    || decides(&wp, PropertyVerdict::Violated),
                "{} (VIOLATED) is decided by no lever",
                c.name
            ),
            _ => {}
        }

        // Craig's UNIQUE reach: a case cube-wp leaves ⊥ that cube-craig decides.
        if matches!(wp, Ok(PropertyVerdict::Unknown)) && is_holds(&craig) {
            craig_unique.push(c.name);
        }

        // SPCR's reach: an array-content case the SPCR pre-pass decides (Holds/Violated) in
        // isolation. exact-alone SKIPs it (in-cone `$mem`) and the plain ∀-array cube leaves ⊥, so a
        // decision here is SPCR's marginal contribution.
        if is_holds(&spcr) || is_viol(&spcr) {
            spcr_decided.push(c.name);
        }

        // The COMBINE-MECHANISMS hypothesis: a case EVERY singleton leaves ⊥ that the composed
        // plan DECIDES — a genuine FULL-SPACE combination win (transfers). The composed plan now
        // runs only SOUND, transferable levers (no unsound input-pinning), so any decision it
        // reaches is full-space and oracle-comparable.
        let all_singletons_bottom = [&dflt, &wp, &craig]
            .iter()
            .all(|r| matches!(r, Ok(PropertyVerdict::Unknown)));
        let combined_decides = matches!(
            combined,
            Ok(PropertyVerdict::Holds | PropertyVerdict::Violated)
        );
        if all_singletons_bottom && combined_decides {
            combined_fullspace.push(c.name);
        }

        // The trap certificate's MARGINAL reach: a case no other lever refutes that it refutes.
        if is_viol(&trap)
            && ![&dflt, &wp, &craig, &spcr, &combined]
                .iter()
                .any(|r| is_viol(r))
        {
            trap_unique.push(c.name);
        }

        // The k-liveness strengthening's MARGINAL reach: a case no other lever proves that it proves.
        if is_holds(&klaf)
            && ![&dflt, &wp, &craig, &spcr, &combined]
                .iter()
                .any(|r| is_holds(r))
        {
            klaf_unique.push(c.name);
        }
    }

    println!("{}", "-".repeat(112));
    assert!(
        soundness_violations.is_empty(),
        "SOUNDNESS VIOLATIONS (a lever contradicted the oracle): {soundness_violations:?}"
    );

    println!(
        "k-liveness strengthening (kl-af) UNIQUELY proved (every other lever non-HOLDS): {klaf_unique:?}"
    );

    if trap_unique.is_empty() {
        println!(
            "MEASURED: the trap certificate refutes no case the other levers leave non-VIOLATED on \
             this set (it corroborates their VIOLATED verdicts); its reach is the IP-scale row whose \
             exact cone is over the cap (OpenTitan edn's `AG EF Idle`, ledger §3.18)."
        );
    } else {
        println!(
            "trap certificate UNIQUELY refuted (every other lever non-VIOLATED): {trap_unique:?}"
        );
    }

    // The COMBINE-MECHANISMS hypothesis (the planner's raison d'être) — measured, not assumed. The
    // composed plan is the union of its SOUND component levers (exact-first ∪ scalable-cube), so a
    // win here is a case every singleton leaves ⊥ that their sound composition decides + TRANSFERS.
    if combined_fullspace.is_empty() {
        println!(
            "MEASURED: no genuine FULL-SPACE combination win on this set. Among the SOUND, \
             transferable levers the composed plan is the union of exact-first and the scalable-cube \
             path (cube+ranking+guard+Craig): every case is decided by a single sound lever, so \
             composition adds only union COVERAGE, no synergy. (The earlier apparent 'win' — \
             `staller` HOLDS* / `trap_uf_w48` HOLDS* — was the removed UNSOUND auto-input-pinning \
             producing non-transferable scoped verdicts; AG EF is not monotone under \
             input-restriction, so those never transferred.) Combination stays the right DEFAULT for \
             COVERAGE + the soundness cross-check (exact corroborating/overturning cube); it is not a \
             new decidability lever on this set."
        );
    } else {
        println!(
            "COMBINATION WIN (full-space, transfers — every singleton was ⊥, the sound composition \
             decided): {combined_fullspace:?}"
        );
    }

    // Craig's MARGINAL reach is MEASURED, not presupposed. Through the production pipeline the
    // WP path already runs guard-atom extraction (reads a syntactic invariant like `data==target`
    // off the design's own `eq` node), so it subsumes the invariant-class cases whose invariant is
    // syntactically present. Craig's unique value is only a NON-syntactic emergent invariant — the
    // research frontier. An empty `craig_unique` here is a real finding: on this set the shipped
    // guard-atom lever covers what Craig would, so a Craig planner-operator adds no marginal reach.
    if mathsat {
        if craig_unique.is_empty() {
            println!(
                "MEASURED: cube-craig has NO unique reach on this set (WP+guard-atoms subsume it). \
                 A Craig operator adds no marginal decision here; its value needs a NON-syntactic \
                 emergent-invariant case (research frontier — not yet in the set)."
            );
        } else {
            println!("cube-craig UNIQUELY decided (wp ⊥ → craig HOLDS): {craig_unique:?}");
        }
    } else {
        println!(
            "MathSAT absent (MUNUNU_MATHSAT_PATH unset): cube-craig falls back to WP; \
             run in mununu-sva-pono to exercise + measure the Craig column."
        );
    }

    // SPCR's MARGINAL reach (PR #410) — MEASURED, not presupposed. The `spcr` column decides the
    // array-content-gated νµ class (`array_content_spcr`) that exact-alone SKIPs (in-cone `$mem`) and
    // the plain ∀-array cube leaves ⊥; on every non-array case it correctly SKIPs (no marginal reach,
    // no harm), and on the independent-index sibling it SKIPs too (the sound fragment boundary). The
    // class is measured-ABSENT from real RTL corpora (2026-07-29), so this is a MECHANISM guard.
    println!("{}", "-".repeat(98));
    if spcr_decided.is_empty() {
        println!(
            "MEASURED: SPCR decides nothing on this set — a REGRESSION (the array-content case must \
             be SPCR-decided; exact SKIPs it and the ∀-array cube is ⊥)."
        );
    } else {
        println!(
            "SPCR uniquely enables the array-content-gated νµ class (exact SKIP + ∀-array cube ⊥ → \
             SPCR HOLDS): {spcr_decided:?}. Fragment boundary: the independent-index sibling → SKIP \
             (sound abstain). Class measured-ABSENT from real RTL — mechanism guard, not corpus-decide."
        );
    }
    // Guard the reach so a silent SPCR regression fails the matrix, not just the printout.
    assert!(
        spcr_decided.contains(&"array_content_spcr"),
        "SPCR must decide the array-content-gated νµ case (its whole reach); exact SKIPs it and the \
         ∀-array cube leaves ⊥, so a non-decision is an SPCR regression"
    );

    // RTL-COVERAGE tracker (requirement 2026-07-26: an RTL representative for every class). The
    // synthetic fixtures are valid MECHANISM checks; RTL adds realism. This prints the classes
    // that HAVE a lifted-RTL representative vs those still synthetic-only, so the gap is explicit
    // and shrinks visibly as P1.1 lifts more designs (OpenTitan via the #396 Auto→slang fallback).
    println!("{}", "-".repeat(92));
    println!("RTL-backed classes: {rtl_classes:?}");
    let synthetic_only: Vec<_> = synthetic_classes.difference(&rtl_classes).collect();
    println!("synthetic-only (awaiting RTL representative): {synthetic_only:?}");
}

/// Config-partition on REAL OpenTitan RTL — the refined-verdicts capability-A industrial validation
/// (A3). The `AG EF(idle)` recoverability of the aes_cipher / csrng control FSMs DEPENDS on `rst_ni`:
/// held in reset (`rst_ni=0`, active-low) the FSM stays idle (HOLDS); operational (`rst_ni=1`) it
/// traps in its absorbing error state (VIOLATED). `config_partition` turns that branching pair — the
/// SVA-inexpressible differentiator (§3.3) — into ONE `ConfigDependent` verdict. Sound per cell (each
/// pinned `rst_ni` is a concrete model the exact engine decides). Host-runnable on the checked-in
/// lifted fixtures (small FSMs), so NOT `#[ignore]` — it gates `make ci`.
#[test]
fn config_partition_over_reset_partitions_opentitan_fsms() {
    use mununu_core::adapter::recoverability::config_partition;

    let aes = config_partition(
        AES_CIPHER,
        "aes_cipher_ctrl_cs == 9",
        &[("rst_ni".to_string(), vec![0, 1])],
    )
    .expect("aes_cipher AG EF(idle) depends on rst_ni ⇒ a ConfigDependent partition");
    assert!(
        aes.violated.contains(&vec![("rst_ni".to_string(), 1)]),
        "operational (rst_ni=1) traps in the absorbing error state: {aes:?}"
    );
    assert!(
        aes.holds.contains(&vec![("rst_ni".to_string(), 0)]),
        "held in reset (rst_ni=0) stays idle: {aes:?}"
    );

    let csrng = config_partition(
        CSRNG,
        "state_q == 55",
        &[("rst_ni".to_string(), vec![0, 1])],
    )
    .expect("csrng_main_sm AG EF(idle) depends on rst_ni ⇒ a ConfigDependent partition");
    assert!(
        csrng.violated.contains(&vec![("rst_ni".to_string(), 1)]),
        "operational csrng traps: {csrng:?}"
    );
    assert!(
        csrng.holds.contains(&vec![("rst_ni".to_string(), 0)]),
        "held-in-reset csrng stays idle: {csrng:?}"
    );
}

/// mununu#1342 — on the SAME OpenTitan RTL, a bare refined verify (no `--partition`) names NO
/// config axis: the reset is what the user declares, and nothing is inferred from a reset-named
/// input or a reset-shaped mux (the maintainer's rule, as in the established formal tools). It
/// used to auto-identify `rst_ni` (the removed reset-mux scan); the explicit `--partition rst_ni`
/// above still gives the branching pair. Host-runnable, gates `make ci`.
#[test]
fn a_bare_refine_infers_no_reset_axis_on_opentitan_fsms() {
    use mununu_core::adapter::recoverability::verify_recoverability_refined;

    for (name, btor2, target) in [
        ("aes_cipher", AES_CIPHER, "aes_cipher_ctrl_cs == 9"),
        ("csrng", CSRNG, "state_q == 55"),
    ] {
        let (_v, refined) = verify_recoverability_refined(btor2, target, &[], &[], false)
            .expect("the refined verb runs");
        assert!(
            refined.config_partition.is_none(),
            "{name}: a bare --refine infers no reset axis: {:?}",
            refined.config_partition
        );
    }
}

/// Capability B (assumption discovery, Phase 2a) — marginal reach on the fixed wall-class set (the
/// lever RULE). On an INPUT-GATED trap the lever turns a flat VIOLATED into a conditional
/// `HoldsUnder(input-hold)` — the enabling assumption that keeps the trap unreachable; on an
/// UNCONDITIONAL trap (no input avoids it, and the only stuck-at-good hold is vacuous) it correctly
/// finds NOTHING. Measures both the lever's reach and its no-false-positive boundary. The canonical
/// verdict is UNCHANGED in both (conditional-only). Host-runnable, gates `make ci`.
#[test]
fn assumption_discovery_marginal_reach_on_input_gated_trap() {
    use mununu_core::adapter::recoverability::verify_recoverability_refined;
    // Input-gated trap: IDLE(0) --go--> WORK(1); WORK --en=0--> FAULT(2, absorbing) / --en=1--> IDLE.
    // Held `en==1` keeps FAULT unreachable ⇒ a non-vacuous HOLDS ⇒ a discovered assumption.
    const EN_TRAP: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 input 2 en
4 input 2 go
5 state 1 st
6 zero 1
7 init 1 5 6
8 one 1
9 constd 1 2
10 eq 2 5 6
11 eq 2 5 8
13 ite 1 4 8 6
14 ite 1 3 6 9
15 ite 1 11 14 9
16 ite 1 10 13 15
17 next 1 5 16
";
    let (v, r) = verify_recoverability_refined(EN_TRAP, "st == 0", &[], &[], true)
        .expect("the refined verb runs");
    assert_eq!(
        v,
        PropertyVerdict::Violated,
        "free-input the FAULT trap is reachable ⇒ canonical verdict VIOLATED (unchanged)"
    );
    assert!(
        r.holds_under
            .iter()
            .any(|a| a.phi == "en == 1" && a.non_vacuous),
        "assumption discovery REACHES the input-gated-trap class (HoldsUnder(en==1)): {:?}",
        r.holds_under
    );

    // Unconditional trap (STALLER): st=1→3→3 absorbing; the only input hold `go==0` keeps st stuck at
    // IDLE (vacuous — good never left, gate rejects it) and `go==1` leads to the trap ⇒ NO assumption.
    let (v2, r2) = verify_recoverability_refined(STALLER, "st == 0", &[], &[], true)
        .expect("the refined verb runs");
    assert_eq!(v2, PropertyVerdict::Violated);
    assert!(
        r2.holds_under.is_empty(),
        "an unconditional trap has no enabling input-hold ⇒ no false-positive assumption: {:?}",
        r2.holds_under
    );
}

/// Phase 2b (symbolic env-strategy synthesis, EnvStrategy lever) — marginal reach on the fixed set (the
/// lever RULE). On a POSITIONAL-strategy trap (the safe input DIFFERS per state, so no CONSTANT hold
/// recovers) the symbolic safety game `νX. EF(good) ∧ ◇X` finds a maintaining strategy that slice-1's
/// constant holds CANNOT — the marginal reach over Phase-2a slice 1. STALLER (unconditional trap) is
/// the no-false-positive control (already asserted above: no EnvStrategy either). Canonical verdict
/// stays VIOLATED (conditional-only). Host-runnable, gates `make ci`.
#[test]
fn env_strategy_marginal_reach_over_constant_hold() {
    use mununu_core::adapter::recoverability::verify_recoverability_refined;
    // A(0)→B(1)→C(2)→A cycle; safe input is x=0 at A, x=1 at B, x=0 at C; the wrong input drops to
    // TRAP(3). No constant hold recovers; a positional env strategy stays in {A,B,C}.
    const POSITIONAL_TRAP: &str = "\
1 sort bitvec 2
2 sort bitvec 1
3 input 2 x
4 state 1 st
5 zero 1
6 init 1 4 5
7 one 1
8 constd 1 2
9 constd 1 3
10 eq 2 4 5
11 eq 2 4 7
12 eq 2 4 8
13 ite 1 3 9 7
14 ite 1 3 8 9
15 ite 1 3 9 5
16 ite 1 12 15 9
17 ite 1 11 14 16
18 ite 1 10 13 17
19 next 1 4 18
";
    let (v, r) = verify_recoverability_refined(POSITIONAL_TRAP, "st == 0", &[], &[], true)
        .expect("the refined verb runs");
    assert_eq!(
        v,
        PropertyVerdict::Violated,
        "free-input the positional trap is VIOLATED (unchanged, conditional-only)"
    );
    assert!(
        r.holds_under.iter().any(|a| matches!(
            a.kind,
            mununu_core::verdict::AssumptionKind::EnvStrategy
        ) && a.non_vacuous),
        "the symbolic env-strategy REACHES the positional-trap class where a constant hold cannot: {:?}",
        r.holds_under
    );
}

/// P2.5-E — the REAL-RTL positional env-strategy case (the §0.7 search payoff). The OpenTitan EDN boot
/// handshake (`edn_boot_sm`, extracted verbatim) needs `boot_req_mode_i=1` in Idle to START the boot flow
/// and `=0` in BootDone to PROGRESS to BootUniAckWait — opposite values in two states, so NO constant
/// input-hold drives a full boot, but a POSITIONAL strategy does. Confirmed signature: free-input
/// `AG EF(state_q==44)` HOLDS (∃ the positional path) yet BOTH constant `boot_req_mode_i` holds are
/// VIOLATED. This is the genuine real-RTL demand for the strategy-witness machinery (T2). Host-runnable
/// (small FSM), gates `make ci`.
#[test]
fn edn_boot_handshake_is_a_positional_env_strategy_case() {
    use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
    let good = "state_q == 44"; // BootUniAckWait
    // Free-input: the environment CAN drive the full boot handshake ⇒ AG EF HOLDS.
    assert_eq!(
        verify_recoverability(EDN_BOOT, good).ok(),
        Some(PropertyVerdict::Holds),
        "free-input the boot handshake is completable (the positional path exists)"
    );
    // But NO constant `boot_req_mode_i` hold works — the recovering discipline is state-dependent.
    for v in [0u64, 1] {
        let (pinned, _) = pin_inputs_to_constants(EDN_BOOT, &[("boot_req_mode_i".to_string(), v)]);
        assert_eq!(
            verify_recoverability(&pinned, good).ok(),
            Some(PropertyVerdict::Violated),
            "constant boot_req_mode_i={v} cannot complete the boot (positional, no constant hold)"
        );
    }
}

/// P2.5-E §0.7 — MEASURE-FIRST scan (gates T2/T3). Question: does a REAL-RTL ⊥/VIOLATED recoverability
/// case have an environment strategy (`exact_env_strategy_exists = Some(true)`) that rescues a NON-Holds
/// base — i.e. env-strategy has marginal reach beyond the shipped memoryless constant-hold? If only the
/// synthetic POSITIONAL_TRAP shows the gap and no real RTL row does, the positional/general strategy is a
/// SYNTHETIC-ONLY capability (the binary-landscape risk) → T2/T3 stay documented-not-headlined.
/// `#[ignore]` — run on demand: `cargo test -p mununu-core --test wall_class_matrix -- --ignored --nocapture env_strategy_positional_marginal_reach_scan`
#[test]
#[ignore = "manual: a marginal-reach scan over the wall-class set; run with --ignored --nocapture in mununu-sva"]
#[allow(clippy::type_complexity)] // the scan's row tuple is local + self-documenting
fn env_strategy_positional_marginal_reach_scan() {
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_strategy_exists;
    use mununu_core::mu_calculus::parser;

    // Synthetic positive control: per-state safe input, no constant hold works (T1's marginal case).
    const POSITIONAL_TRAP: &str = "\
1 sort bitvec 2\n2 sort bitvec 1\n3 input 2 x\n4 state 1 st\n5 zero 1\n6 init 1 4 5\n7 one 1\n8 constd 1 2\n9 constd 1 3\n10 eq 2 4 5\n11 eq 2 4 7\n12 eq 2 4 8\n13 ite 1 3 9 7\n14 ite 1 3 8 9\n15 ite 1 3 9 5\n16 ite 1 12 15 9\n17 ite 1 11 14 16\n18 ite 1 10 13 17\n19 next 1 4 18\n";

    // `exact_env_strategy_exists` applies the `env_enforce` rewrite internally, so the scan passes the
    // plain recoverability formula.
    let recov =
        |good: &str| parser::parse(&format!("nu Y. ((mu X. (({good}) || <> X)) && [] Y)")).unwrap();
    let rows: Vec<(&str, &str, &str, &[(&str, u64)])> = vec![
        (
            "POSITIONAL_TRAP (synthetic control)",
            POSITIONAL_TRAP,
            "st == 0",
            &[],
        ),
        ("STALLER (uncond trap, synthetic)", STALLER, "st == 0", &[]),
        (
            "aes_cipher (free)",
            AES_CIPHER,
            "aes_cipher_ctrl_cs == 9",
            &[],
        ),
        (
            "aes_cipher (operational rst_ni=1)",
            AES_CIPHER,
            "aes_cipher_ctrl_cs == 9",
            &[("rst_ni", 1)],
        ),
        (
            "csrng (operational rst_ni=1)",
            CSRNG,
            "state_q == 55",
            &[("rst_ni", 1)],
        ),
        (
            "aes_ctr (operational rst_ni=1)",
            AES_CTR,
            "aes_ctr_cs == 14",
            &[("rst_ni", 1)],
        ),
    ];
    println!("\n=== P2.5-E §0.7 env-strategy marginal-reach scan ===");
    let mut real_gap = 0;
    for (name, btor2, good, pins) in rows {
        let src = if pins.is_empty() {
            btor2.to_string()
        } else {
            let p: Vec<(String, u64)> = pins.iter().map(|(n, v)| (n.to_string(), *v)).collect();
            pin_inputs_to_constants(btor2, &p).0
        };
        let base = verify_recoverability(&src, good);
        let exists = exact_env_strategy_exists(&src, &recov(good));
        let non_holds = !matches!(base, Ok(PropertyVerdict::Holds));
        let gap = matches!(exists, Ok(Some(true))) && non_holds;
        if gap && !name.contains("synthetic") {
            real_gap += 1;
        }
        println!(
            "{name:38} base={:?}  env_strategy_exists={:?}  {}",
            base.as_ref().map(|v| v.as_str()).unwrap_or("Err"),
            exists,
            if gap {
                "<-- env-strategy rescues a NON-Holds row"
            } else {
                ""
            }
        );
    }
    println!(
        "\nreal-RTL rows where env-strategy rescues a non-Holds base: {real_gap} \
         (0 ⇒ positional/general strategy is SYNTHETIC-ONLY ⇒ T2/T3 documented-not-headlined)\n"
    );
}

/// P2.5-E T2 — the strategy-WITNESS extraction, validated on the real OpenTitan EDN boot handshake.
/// `exact_env_strategy_witness` returns a concrete winning play that EXHIBITS the positional discipline:
/// `boot_req_mode_i = 1` at Idle (state 193, to START the boot flow) and `= 0` at BootDone (state 240,
/// to PROGRESS to BootLoadUni) — the same input at opposite values in two states, the strategy no
/// constant hold can express. This is the deeper machinery (T2) doing real work on real RTL.
#[test]
fn edn_witness_play_exhibits_positional_strategy() {
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_strategy_witness;
    let play =
        exact_env_strategy_witness(EDN_BOOT, "state_q == 44").expect("a winning play exists");
    // Per-step (state, boot_req) pairs from the play (state cell resolves to `state_d` post-async2sync).
    let step = |want_state: u128| -> Option<u128> {
        play.prefix
            .iter()
            .zip(play.inputs.iter())
            .find_map(|(st, inp)| {
                let s = st
                    .iter()
                    .find(|(k, _)| k.contains("state"))
                    .map(|(_, v)| *v)?;
                (s == want_state)
                    .then(|| inp.get("boot_req_mode_i").copied())
                    .flatten()
            })
    };
    assert_eq!(
        step(193),
        Some(1),
        "positional: the strategy asserts boot_req_mode_i=1 at Idle (193) to start the boot"
    );
    assert_eq!(
        step(240),
        Some(0),
        "positional: the strategy deasserts boot_req_mode_i=0 at BootDone (240) to progress"
    );
    assert_eq!(
        play.cycle
            .first()
            .and_then(|s| s.iter().find(|(k, _)| k.contains("state")).map(|(_, v)| *v)),
        Some(44),
        "the play reaches BootUniAckWait (44)"
    );
}

/// P2.5-E — the MONOTONE A/B CONTROL for the edn positional case (the second-case survey payoff). The
/// OpenTitan CSRNG app-command FSM (`csrng_main_sm_fsm`, extracted verbatim) reaches MainSmCmdVld
/// (`state_q==16`) through a straight assert-to-progress pipeline. Unlike edn's boot handshake, a SINGLE
/// CONSTANT input vector drives the command to validation and cycles indefinitely — every gating input
/// advances the flow when asserted and never needs the opposite value later. So the environment-strategy
/// lever has ZERO MARGINAL REACH here: the shipped constant-hold (Phase-2a slice 1) already suffices,
/// where on edn BOTH constant `boot_req_mode_i` holds are VIOLATED and only a positional strategy works.
///
/// This is the wall-class-matrix marginal-reach discipline (the RULE) applied to the env-strategy lever:
/// it must decide the edn-class POSITIONAL case AND leave the csrng-class MONOTONE case unchanged (no
/// over-firing). Both are real OpenTitan CSRNG-family FSMs. Host-runnable, gates `make ci`.
#[test]
fn csrng_command_flow_is_monotone_not_positional() {
    use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
    let good = "state_q == 16"; // MainSmCmdVld
    // Free-input: a command can be driven to validation ⇒ AG EF HOLDS.
    assert_eq!(
        verify_recoverability(CSRNG_MAIN_SM, good).ok(),
        Some(PropertyVerdict::Holds),
        "free-input the command flow reaches CmdVld"
    );
    // MONOTONE: a SINGLE CONSTANT input vector already reaches (and re-reaches) CmdVld — safety inputs
    // held safe (local_escalate_i=0, enable_i=1), functional inputs all asserted (acmd_i=GEN=3 takes the
    // no-entropy path). No input needs a state-dependent value ⇒ a constant strategy suffices ⇒ the
    // env-strategy lever has zero marginal reach (contrast edn, where every constant boot_req VIOLATED).
    let monotone_hold: &[(String, u64)] = &[
        ("enable_i".to_string(), 1),
        ("acmd_avail_i".to_string(), 1),
        ("acmd_eop_i".to_string(), 1),
        ("acmd_i".to_string(), 3), // GEN → skips MainSmEntropyReq
        ("flag0_i".to_string(), 1),
        ("cmd_rdy_i".to_string(), 1),
        ("cmd_complete_i".to_string(), 1),
        ("local_escalate_i".to_string(), 0),
    ];
    let (pinned, _) = pin_inputs_to_constants(CSRNG_MAIN_SM, monotone_hold);
    assert_eq!(
        verify_recoverability(&pinned, good).ok(),
        Some(PropertyVerdict::Holds),
        "a CONSTANT strategy reaches CmdVld — csrng's command flow is monotone, not positional"
    );
}

/// P2.5-E — the SECOND real POSITIONAL env-strategy case, on the OpenTitan OTBN start/stop controller
/// (`otbn_start_stop_fsm`, extracted verbatim). A different module family from edn (a compute-engine
/// start → execute → secure-wipe handshake) and a different positional FLAVOR: reaching Running
/// (`state_q==119`) needs `urnd_reseed_ack_i` at OPPOSITE values in two states — `=0` at Halt (a stray
/// ACK outside {Initial, UrndRefresh} hits the spurious-ACK security trap → Locked) and `=1` at
/// UrndRefresh (to progress to Running). This is an "acknowledge only when expected" discipline: no
/// CONSTANT ACK hold reaches Running (const-0 never leaves Initial/UrndRefresh; const-1 traps at Halt),
/// yet a POSITIONAL strategy does. Escalation + RMA held inactive (`escalate_i=0, rma_req_i=0` — normal
/// operation) to isolate the ACK handshake; the free reset provides the AG-escape from traps.
/// Host-runnable, gates `make ci`.
#[test]
fn otbn_start_stop_ack_is_a_second_positional_env_strategy_case() {
    use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
    let good = "state_q == 119"; // OtbnStartStopStateRunning
    // Escalation + RMA inactive (normal operation); optionally pin one more input to a constant.
    let inactive = |extra: &[(&str, u64)]| -> String {
        let mut pins: Vec<(String, u64)> =
            vec![("escalate_i".to_string(), 0), ("rma_req_i".to_string(), 0)];
        for (n, v) in extra {
            pins.push((n.to_string(), *v));
        }
        pin_inputs_to_constants(OTBN_START_STOP, &pins).0
    };
    // Free (ACK, start, secure_wipe, reset all free): the env CAN drive to Running ⇒ AG EF HOLDS.
    assert_eq!(
        verify_recoverability(&inactive(&[]), good).ok(),
        Some(PropertyVerdict::Holds),
        "free-input the start/refresh handshake reaches Running (the positional path exists)"
    );
    // But NO constant `urnd_reseed_ack_i` hold reaches Running — the ACK discipline is state-dependent.
    for v in [0u64, 1] {
        assert_eq!(
            verify_recoverability(&inactive(&[("urnd_reseed_ack_i", v)]), good).ok(),
            Some(PropertyVerdict::Violated),
            "constant urnd_reseed_ack_i={v} cannot reach Running (positional, no constant ACK hold)"
        );
    }
}

/// P2.5-E T2 — the strategy-WITNESS extraction, validated on the SECOND real positional case (OTBN).
/// `exact_env_strategy_witness` returns a concrete winning play that EXHIBITS the ACK discipline:
/// `urnd_reseed_ack_i = 0` at Halt (state 1 — a stray ACK there would trap to Locked) and `= 1` at
/// UrndRefresh (state 242 — to progress), reaching Running (state 119). Escalation + RMA held inactive
/// (the property's scope). This shows T2 generalizes beyond edn to a second module family + a second
/// positional flavor (acknowledge-when-expected vs edn's request-then-drop).
#[test]
fn otbn_witness_play_exhibits_positional_ack_strategy() {
    use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_strategy_witness;
    let inactive = pin_inputs_to_constants(
        OTBN_START_STOP,
        &[("escalate_i".to_string(), 0), ("rma_req_i".to_string(), 0)],
    )
    .0;
    let play =
        exact_env_strategy_witness(&inactive, "state_q == 119").expect("a winning play exists");
    let step = |want_state: u128| -> Option<u128> {
        play.prefix
            .iter()
            .zip(play.inputs.iter())
            .find_map(|(st, inp)| {
                let s = st
                    .iter()
                    .find(|(k, _)| k.contains("state"))
                    .map(|(_, v)| *v)?;
                (s == want_state)
                    .then(|| inp.get("urnd_reseed_ack_i").copied())
                    .flatten()
            })
    };
    assert_eq!(
        step(1),
        Some(0),
        "positional: the strategy keeps urnd_reseed_ack_i=0 at Halt (a stray ACK would trap to Locked)"
    );
    assert_eq!(
        step(242),
        Some(1),
        "positional: the strategy asserts urnd_reseed_ack_i=1 at UrndRefresh (to progress to Running)"
    );
    assert_eq!(
        play.cycle
            .first()
            .and_then(|s| s.iter().find(|(k, _)| k.contains("state")).map(|(_, v)| *v)),
        Some(119),
        "the play reaches Running (119)"
    );
}

/// P2.5-E — the THIRD real POSITIONAL env-strategy case, on the OpenTitan ROM controller check FSM
/// (`rom_ctrl_fsm`, extracted verbatim). A different security-critical function (secure-boot ROM
/// integrity) and a SECOND instance of the otbn "ack-when-expected" flavor — confirming that discipline
/// recurs across OpenTitan security FSMs rather than being a one-off. `kmac_done_i` (the KMAC-digest-ready
/// ACK) must take opposite values in two states to reach the terminal Done (`state_q==518`): `=0` at
/// ReadingLow (a stray ACK trips the SEC_CM consistency check → Invalid) and `=1` at ReadingHigh/RomAhead
/// (to hand off the digest and progress to Checking→Done). The FSM is LINEAR (upstream
/// `ASSERT_FPV_LINEAR_FSM`) so Done is unique-path; NO constant ACK reaches it (const-1 → Invalid at
/// ReadingLow; const-0 → stalls at RomAhead), yet a POSITIONAL strategy does. The rom_ctrl_counter /
/// rom_ctrl_compare submodules are black-boxed to free inputs (the standard chaotic-stub over-approx);
/// the free reset provides the AG-escape from Invalid. Host-runnable, gates `make ci`.
#[test]
fn rom_ctrl_kmac_ack_is_a_third_positional_env_strategy_case() {
    use mununu_core::adapter::btor2::pin::pin_inputs_to_constants;
    let good = "state_q == 518"; // Done
    // Free-input: the env CAN drive the ROM check to completion ⇒ AG EF HOLDS.
    assert_eq!(
        verify_recoverability(ROM_CTRL_FSM, good).ok(),
        Some(PropertyVerdict::Holds),
        "free-input the ROM check reaches Done (the positional path exists)"
    );
    // But NO constant `kmac_done_i` hold reaches Done — the ACK discipline is state-dependent.
    for v in [0u64, 1] {
        let (pinned, _) = pin_inputs_to_constants(ROM_CTRL_FSM, &[("kmac_done_i".to_string(), v)]);
        assert_eq!(
            verify_recoverability(&pinned, good).ok(),
            Some(PropertyVerdict::Violated),
            "constant kmac_done_i={v} cannot reach Done (positional, no constant ACK hold)"
        );
    }
}

/// P2.5-E T2 — the strategy-WITNESS extraction on the THIRD case (ROM controller). The play exhibits the
/// ack-when-expected discipline: `kmac_done_i = 0` at ReadingLow (state 201 — a stray ACK would trap to
/// Invalid) and `= 1` at ReadingHigh (state 185) or RomAhead (state 921), reaching Done (518). Shows T2
/// generalizes to all three positional cases.
#[test]
fn rom_ctrl_witness_play_exhibits_positional_ack_strategy() {
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_strategy_witness;
    let play =
        exact_env_strategy_witness(ROM_CTRL_FSM, "state_q == 518").expect("a winning play exists");
    let ack_at = |want_state: u128| -> Option<u128> {
        play.prefix
            .iter()
            .zip(play.inputs.iter())
            .find_map(|(st, inp)| {
                let s = st
                    .iter()
                    .find(|(k, _)| k.contains("state"))
                    .map(|(_, v)| *v)?;
                (s == want_state)
                    .then(|| inp.get("kmac_done_i").copied())
                    .flatten()
            })
    };
    assert_eq!(
        ack_at(201),
        Some(0),
        "positional: the strategy keeps kmac_done_i=0 at ReadingLow (a stray ACK would trap to Invalid)"
    );
    // Progress to Checking needs kmac_done_i=1 at ReadingHigh (185) or RomAhead (921) — accept either,
    // since the {kmac_done,counter_done} race picks the path.
    let progressed = ack_at(185) == Some(1) || ack_at(921) == Some(1);
    assert!(
        progressed,
        "positional: the strategy asserts kmac_done_i=1 at ReadingHigh/RomAhead to progress"
    );
    assert_eq!(
        play.cycle
            .first()
            .and_then(|s| s.iter().find(|(k, _)| k.contains("state")).map(|(_, v)| *v)),
        Some(518),
        "the play reaches Done (518)"
    );
}

/// P2.5-E — the FULL positional strategy (positional strategy over reachable states), the generalization of the
/// single witness play. `exact_env_positional_strategy` returns a state-indexed map; for edn the map prescribes
/// `boot_req_mode_i` at OPPOSITE values in two control states — the positional obligation as a strategy
/// rather than one trace: `=1` at Idle (193, request the boot) and `=0` at BootDone (240, release to
/// progress). The map also covers the whole reachable region (every control state gets a discipline).
#[test]
fn edn_full_positional_strategy_maps_boot_req_per_state() {
    let edn_boot = reset_held(EDN_BOOT);
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_positional_strategy;
    let strategy =
        exact_env_positional_strategy(&edn_boot, "state_q == 44").expect("a strategy exists");
    let forced = |v: u128, sig: &str| -> Option<u128> {
        strategy
            .entries
            .iter()
            .find(|e| e.state_value == v)
            .and_then(|e| e.forced_inputs.get(sig).copied())
    };
    // The SAME input forced to OPPOSITE values in two states — the positional obligation, as a map.
    assert_eq!(
        forced(193, "boot_req_mode_i"),
        Some(1),
        "Idle: request the boot"
    );
    assert_eq!(
        forced(240, "boot_req_mode_i"),
        Some(0),
        "BootDone: release boot_req to progress"
    );
    // The target is already good (rank 0), and the strategy covers the reachable control states.
    assert!(
        strategy
            .entries
            .iter()
            .any(|e| e.state_value == 44 && e.rank == 0)
    );
    assert!(
        strategy.entries.len() >= 5,
        "strategy covers the reachable region, not one path: {} entries",
        strategy.entries.len()
    );
}

/// P2.5-E — the full positional strategy on OTBN. The map captures the "acknowledge only when expected"
/// discipline across ALL states: `urnd_reseed_ack_i = 0` at Halt (1) — a stray ACK would trap — and `= 1`
/// at UrndRefresh (242) to progress to Running (119). The per-control-state forced inputs come from the
/// MIN-RANK (fastest-progress) moves, so the UrndRefresh row is not muddied by the wipe-round register.
#[test]
fn otbn_full_positional_strategy_maps_ack_per_state() {
    // The reset declared, as a run does: held inactive, the start state the reset's (the fixture
    // has no `init`, and from an arbitrary start the rows of a control state mix its other
    // registers' values).
    let otbn_start_stop = mununu_core::adapter::btor2::reset_init::hold_declared_resets(
        OTBN_START_STOP,
        &[("rst_ni".to_string(), 1)],
        &[],
    )
    .expect("the declared reset is held")
    .btor2;
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_positional_strategy;
    let strategy = exact_env_positional_strategy(&otbn_start_stop, "state_q == 119")
        .expect("a strategy exists");
    let forced = |v: u128, sig: &str| -> Option<u128> {
        strategy
            .entries
            .iter()
            .find(|e| e.state_value == v)
            .and_then(|e| e.forced_inputs.get(sig).copied())
    };
    assert_eq!(
        forced(1, "urnd_reseed_ack_i"),
        Some(0),
        "Halt: keep ACK silent (a stray ACK traps to Locked)"
    );
    assert_eq!(
        forced(242, "urnd_reseed_ack_i"),
        Some(1),
        "UrndRefresh: assert ACK to progress to Running"
    );
    assert!(
        strategy
            .entries
            .iter()
            .any(|e| e.state_value == 119 && e.rank == 0)
    );
}

/// P2.5-E — the full positional strategy on the ROM controller. The map prescribes `kmac_done_i = 0` at
/// ReadingLow (201) — a stray ACK trips the consistency check → Invalid — and `= 1` at ReadingHigh (185)
/// to hand off the digest toward Checking → Done (518). The same ack-when-expected discipline as OTBN,
/// on a second security FSM.
#[test]
fn rom_ctrl_full_positional_strategy_maps_ack_per_state() {
    let rom_ctrl_fsm = reset_held(ROM_CTRL_FSM);
    use mununu_core::adapter::btor2::symbolic_bitblast::exact_env_positional_strategy;
    let strategy =
        exact_env_positional_strategy(&rom_ctrl_fsm, "state_q == 518").expect("a strategy exists");
    let forced = |v: u128, sig: &str| -> Option<u128> {
        strategy
            .entries
            .iter()
            .find(|e| e.state_value == v)
            .and_then(|e| e.forced_inputs.get(sig).copied())
    };
    assert_eq!(
        forced(201, "kmac_done_i"),
        Some(0),
        "ReadingLow: keep the KMAC ACK silent (a stray ACK trips the consistency check)"
    );
    assert_eq!(
        forced(185, "kmac_done_i"),
        Some(1),
        "ReadingHigh: assert the KMAC ACK to progress toward Done"
    );
    assert!(
        strategy
            .entries
            .iter()
            .any(|e| e.state_value == 518 && e.rank == 0)
    );
}

// ---- Safety on memory -----------------------------------------------------------------------------
// The matrix above is recoverability only: every lever there is a recoverability solver with a
// `target`. Its memory cases (`array_content_spcr`, `array_content_indep_idx`) therefore say
// nothing about a SAFETY property over a design whose state includes an array. That is the class
// #870 (N5, native BMC / k-induction on `BvUfArray`) opened. This section is its column set:
// reach-portfolio levers on a `bad` node, judged against an oracle measured outside the lever.

/// One safety-on-memory case. `file` is relative to `MUNUNU_HWMCC_ARRAY_DIR`, the HWMCC'20 BTOR2
/// `array` track. The corpus has no licence file and the case is a Yosys translation of ZipCPU
/// (GPL-3.0), so it is read from the corpus in place and nothing is vendored.
struct SafetyCase {
    name: &'static str,
    class: &'static str,
    file: &'static str,
    oracle: Oracle,
    /// Where the oracle comes from: the engines that decided it and how, outside this test.
    oracle_by: &'static str,
}

fn safety_cases() -> Vec<SafetyCase> {
    vec![SafetyCase {
        name: "dcache_p059_safety",
        class: "array-state-safety/HOLDS",
        file: "2019/wolf/2019C/zipcpu_zipcpu_dcache-p059.btor",
        oracle: Oracle::Holds,
        // mununu-private e2e-history/n5-marginal-reach §2c–§2d (2026-11-07): native k-induction
        // `holds` in 1–2 s on ab61ba0 and 24bb5d7. rIC3 `-e ic3` standalone UNSAT on the
        // portfolio's exact emitted file (4 frames). btormc `--kind -kmax 1000` is undecided in 1 h.
        oracle_by: "native k-induction + rIC3 IC3 (standalone, UNSAT)",
    }]
}

/// Soundness + marginal reach of the reach-portfolio levers on safety-on-memory: `full` (the
/// default `btor2 verify` portfolio, 60 s per subprocess member) and `owned` (mununu-owned
/// engines only, 60 s). No lever may contradict the oracle; a `Holds` case must be decided by at
/// least one lever. Reads an external corpus, so it is `#[ignore]`d. With `MUNUNU_HWMCC_ARRAY_DIR`
/// unset it prints SKIPPED and returns.
#[test]
#[ignore = "manual: external corpus: set MUNUNU_HWMCC_ARRAY_DIR to the HWMCC'20 btor2/array dir; run in mununu-sva"]
fn wall_class_safety_on_memory() {
    let Some(dir) = std::env::var_os("MUNUNU_HWMCC_ARRAY_DIR") else {
        eprintln!(
            "SKIPPED wall_class_safety_on_memory: set MUNUNU_HWMCC_ARRAY_DIR (HWMCC'20 btor2/array)."
        );
        return;
    };
    let rows = safety_cases()
        .into_iter()
        .map(|c| {
            let path = std::path::Path::new(&dir).join(c.file);
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: cannot read {}: {e}", c.name, path.display()));
            (c, text)
        })
        .collect();
    judge_safety_cases(rows);
}

/// Run `full` and `owned` on each case's model (`SafetyCase`, BTOR2 text with its `bad` node), print
/// the table, and fail on a lever that contradicts the oracle or a case no lever decides.
fn judge_safety_cases(rows: Vec<(SafetyCase, String)>) {
    use mununu_core::adapter::btor2::parser::parse as parse_btor2;
    use mununu_core::adapter::reach_portfolio::{
        ReachOutcome, ReachVerdict, decide_reach_owned_only, decide_reach_portfolio,
    };
    fn cell(o: &ReachOutcome) -> String {
        match o.verdict {
            ReachVerdict::Unreachable => format!("H[{}]", o.unreachable_by.join("+")),
            ReachVerdict::Reachable => format!("V[{}]", o.reachable_by.join("+")),
            ReachVerdict::Unknown => "⊥".to_string(),
            ReachVerdict::Contradiction => "CONTRA".to_string(),
        }
    }
    println!(
        "\n{:22} {:26} {:28} {:28}  oracle",
        "case", "class", "full", "owned"
    );
    println!("{}", "-".repeat(120));
    let mut violations = Vec::new();
    let mut undecided = Vec::new();
    for (c, text) in rows {
        let file = parse_btor2(&text).unwrap_or_else(|e| panic!("{}: parse: {e:?}", c.name));
        let full = decide_reach_portfolio(&file);
        let owned = decide_reach_owned_only(&file, 60_000);
        println!(
            "{:22} {:26} {:28} {:28}  {:?} ({})",
            c.name,
            c.class,
            cell(&full),
            cell(&owned),
            c.oracle,
            c.oracle_by
        );
        for (lever, o) in [("full", &full), ("owned", &owned)] {
            let wrong = match c.oracle {
                Oracle::Holds => matches!(
                    o.verdict,
                    ReachVerdict::Reachable | ReachVerdict::Contradiction
                ),
                Oracle::Violated | Oracle::NeverHolds => matches!(
                    o.verdict,
                    ReachVerdict::Unreachable | ReachVerdict::Contradiction
                ),
                Oracle::HardUnknown => o.verdict == ReachVerdict::Contradiction,
            };
            if wrong {
                violations.push(format!(
                    "{} / {lever}: {} vs {:?}",
                    c.name,
                    cell(o),
                    c.oracle
                ));
            }
            if !o.refused.is_empty() {
                println!("    {lever} refused: {:?}", o.refused);
            }
        }
        let decided = |o: &ReachOutcome| match c.oracle {
            Oracle::Holds => o.verdict == ReachVerdict::Unreachable,
            Oracle::Violated => o.verdict == ReachVerdict::Reachable,
            _ => true,
        };
        if !(decided(&full) || decided(&owned)) {
            undecided.push(c.name);
        }
    }
    assert!(
        violations.is_empty(),
        "SOUNDNESS: a lever contradicts an oracle: {violations:?}"
    );
    assert!(
        undecided.is_empty(),
        "no lever decides these safety cases (marginal-reach regression): {undecided:?}"
    );
}

// ---- Safety on two independent clocks (mununu#1487) ---------------------------------------------
// A model with one free tick per clock: on each step any subset of the clocks ticks, so a clock can
// stand still for ever and the diameter grows with the interleavings. Every other case in this file
// has one clock that ticks on every step.

/// The ticked lift of a depth-8 Gray-pointer FIFO. Recipe and oracle: PROVENANCE.md.
const TWO_CLOCK_FIFO: &str = include_str!("fixtures/wall_classes/two_clock_fifo.btor");

/// The model with the negation of its node `ok` as the one `bad`.
fn with_bad_not(btor2: &str, ok: &str) -> String {
    let id = btor2
        .lines()
        .find(|l| l.split_whitespace().last() == Some(ok))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_else(|| panic!("the fixture names `{ok}`"));
    let next = 1 + btor2
        .lines()
        .filter_map(|l| l.split_whitespace().next()?.parse::<u64>().ok())
        .max()
        .expect("the fixture has nodes");
    // Sort 1 is `bitvec 1` in the fixture.
    format!("{btor2}{next} not 1 {id}\n{} bad {next}\n", next + 1)
}

/// The reach-portfolio levers on the two-clock model, judged against an explicit-state search of
/// the RTL made outside mununu.
#[test]
#[ignore = "manual: runs the whole reach portfolio; run in mununu-sva"]
fn wall_class_safety_on_two_clocks() {
    let oracle_by = "explicit-state search of the RTL, outside mununu";
    let rows = [
        ("no_overflow", "mununu_tick_ok0", Oracle::Holds),
        ("level_8_is_full", "mununu_tick_ok1", Oracle::Holds),
        ("level_0_is_empty", "mununu_tick_ok2", Oracle::Holds),
        ("gray_step", "mununu_tick_ok3", Oracle::Holds),
        ("level_below_8", "mununu_tick_ok4", Oracle::Violated),
        ("full_is_level_8", "mununu_tick_ok5", Oracle::Violated),
    ]
    .into_iter()
    .map(|(name, ok, oracle)| {
        let class = match oracle {
            Oracle::Holds => "two-clock-safety/HOLDS",
            _ => "two-clock-safety/VIOLATED",
        };
        let case = SafetyCase {
            name,
            class,
            file: "two_clock_fifo.btor",
            oracle,
            oracle_by,
        };
        (case, with_bad_not(TWO_CLOCK_FIFO, ok))
    })
    .collect();
    judge_safety_cases(rows);
}

// ---- Response properties: l2s and the k-liveness fallback (mununu#1145) -------------------------

/// What sits beside the handshake, outside the cone of the response property.
#[derive(Clone, Copy)]
enum Beside {
    Nothing,
    /// `acc' = acc + din` over a free input (linear).
    Adder(u32),
    /// `acc' = middle bits of acc * acc, plus a constant` (no input; a bit-blasted multiplier).
    MidSquare(u32),
}

/// A timed handshake as BTOR2, with a datapath register beside it that the property never reads.
///
/// ```text
/// ack      = pending & (cnt == n)
/// pending' = ack ? 0 : (pending | req)
/// cnt'     = (pending & !ack) ? (step ? cnt + 1 : cnt) : 0      16 bits
/// step     = 1, or the free input `go` when `stall`
/// ```
///
/// `AG(pending == 1 -> AF ack == 1)` holds with latency `n` when `step` is 1. With `stall` it is
/// violated (hold `go` low), and holds under the fairness assumption `GF go == 1`. The datapath
/// changes none of this: no handshake signal reads `acc`, unless `gated`, where a request is taken
/// only while `acc[0]` is set (`pending' = ack ? 0 : (pending | (req & acc[0]))`) — the verdicts
/// are the same and `acc` is in the property's cone.
fn timed_handshake(n: u32, beside: Beside, stall: bool, gated: bool) -> String {
    fn e(lines: &mut Vec<String>, body: String) -> usize {
        lines.push(format!("{} {body}", lines.len() + 1));
        lines.len()
    }
    /// The datapath register, when there is one.
    fn datapath(l: &mut Vec<String>, beside: Beside) -> Option<usize> {
        let w = match beside {
            Beside::Nothing => return None,
            Beside::Adder(w) | Beside::MidSquare(w) => w,
        };
        let bw = e(l, format!("sort bitvec {w}"));
        let acc = e(l, format!("state {bw} acc"));
        let seed = e(l, format!("constd {bw} 2654435761"));
        e(l, format!("init {bw} {acc} {seed}"));
        let next = if matches!(beside, Beside::Adder(_)) {
            let din = e(l, format!("input {bw} din"));
            e(l, format!("add {bw} {acc} {din}"))
        } else {
            let b2w = e(l, format!("sort bitvec {}", 2 * w));
            let wide = e(l, format!("uext {b2w} {acc} {w}"));
            let sq = e(l, format!("mul {b2w} {wide} {wide}"));
            let mid = e(l, format!("slice {bw} {sq} {} {}", w + w / 2 - 1, w / 2));
            let c = e(l, format!("constd {bw} 40503"));
            e(l, format!("add {bw} {mid} {c}"))
        };
        e(l, format!("next {bw} {acc} {next}"));
        Some(acc)
    }
    let l = &mut Vec::new();
    let b1 = e(l, "sort bitvec 1".into());
    let b16 = e(l, "sort bitvec 16".into());
    let req = e(l, format!("input {b1} req"));
    let pending = e(l, format!("state {b1} pending"));
    let cnt = e(l, format!("state {b16} cnt"));
    let z1 = e(l, format!("zero {b1}"));
    let z16 = e(l, format!("zero {b16}"));
    e(l, format!("init {b1} {pending} {z1}"));
    e(l, format!("init {b16} {cnt} {z16}"));
    let bound = e(l, format!("constd {b16} {n}"));
    let at = e(l, format!("eq {b1} {cnt} {bound}"));
    let ack = e(l, format!("and {b1} {pending} {at}"));
    // A gated request is taken only while the datapath's low bit is set: `acc` is then in the
    // cone of the property, and no cone reduction can drop it.
    let early = if gated { datapath(l, beside) } else { None };
    let taken = match early {
        Some(acc) => {
            let low = e(l, format!("slice {b1} {acc} 0 0"));
            e(l, format!("and {b1} {req} {low}"))
        }
        None => req,
    };
    let por = e(l, format!("or {b1} {pending} {taken}"));
    let pn = e(l, format!("ite {b1} {ack} {z1} {por}"));
    e(l, format!("next {b1} {pending} {pn}"));
    let o16 = e(l, format!("one {b16}"));
    let inc = e(l, format!("add {b16} {cnt} {o16}"));
    let step = if stall {
        let go = e(l, format!("input {b1} go"));
        e(l, format!("ite {b16} {go} {inc} {cnt}"))
    } else {
        inc
    };
    let nack = e(l, format!("not {b1} {ack}"));
    let wait = e(l, format!("and {b1} {pending} {nack}"));
    let cn = e(l, format!("ite {b16} {wait} {step} {z16}"));
    e(l, format!("next {b16} {cnt} {cn}"));
    if !gated {
        datapath(l, beside);
    }
    e(l, format!("output {ack} ack"));
    let mut text = l.join("\n");
    text.push('\n');
    text
}

struct ResponseCase {
    name: &'static str,
    class: &'static str,
    n: u32,
    beside: Beside,
    stall: bool,
    /// The request is gated by the datapath's low bit (the datapath is in the cone).
    gated: bool,
    /// Fairness atoms (`GF atom` each), in the grammar of `verify-liveness --fairness`.
    fair: &'static [&'static str],
    /// By construction of [`timed_handshake`]; never `HardUnknown`.
    oracle: Oracle,
    /// The shipped path (l2s, then the fallback) decided the row when it was measured. An open
    /// row is documented, not asserted: it marks where the levers stop.
    decided: bool,
}

fn response_cases() -> Vec<ResponseCase> {
    const NO_FAIR: &[&str] = &[];
    const GO: &[&str] = &["go == 1"];
    vec![
        ResponseCase {
            name: "hs_n10",
            class: "response/control",
            n: 10,
            beside: Beside::Nothing,
            stall: false,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Holds,
            decided: true,
        },
        ResponseCase {
            name: "hs_add32_n10",
            class: "response/beside-adder",
            n: 10,
            beside: Beside::Adder(32),
            stall: false,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Holds,
            decided: true,
        },
        ResponseCase {
            name: "hs_midsq32_n10",
            class: "response/beside-multiplier",
            n: 10,
            beside: Beside::MidSquare(32),
            stall: false,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Holds,
            decided: true,
        },
        ResponseCase {
            name: "hs_gated_midsq32_n10",
            class: "response/gated-by-multiplier",
            n: 10,
            beside: Beside::MidSquare(32),
            stall: false,
            gated: true,
            fair: NO_FAIR,
            oracle: Oracle::Holds,
            decided: true,
        },
        ResponseCase {
            name: "hs_midsq32_n200",
            class: "response/beside-multiplier",
            n: 200,
            beside: Beside::MidSquare(32),
            stall: false,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Holds,
            decided: false,
        },
        ResponseCase {
            name: "hs_stall_n10",
            class: "response/control",
            n: 10,
            beside: Beside::Nothing,
            stall: true,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Violated,
            decided: true,
        },
        ResponseCase {
            name: "hs_stall_midsq32_n10",
            class: "response/beside-multiplier",
            n: 10,
            beside: Beside::MidSquare(32),
            stall: true,
            gated: false,
            fair: NO_FAIR,
            oracle: Oracle::Violated,
            // Decided since mununu#1210: the monitor no longer asks `acc` to repeat.
            decided: true,
        },
        ResponseCase {
            name: "hs_stall_fair_n10",
            class: "response-under-fairness/control",
            n: 10,
            beside: Beside::Nothing,
            stall: true,
            gated: false,
            fair: GO,
            oracle: Oracle::Holds,
            decided: true,
        },
        ResponseCase {
            name: "hs_stall_fair_midsq32_n10",
            class: "response-under-fairness/beside-multiplier",
            n: 10,
            beside: Beside::MidSquare(32),
            stall: true,
            gated: false,
            fair: GO,
            oracle: Oracle::Holds,
            decided: true,
        },
    ]
}

/// The lever justification mununu#1145 asks of the response k-liveness fallback: the three ways
/// to decide `AG(pending == 1 -> AF ack == 1)` on a fixed family, one column each.
///
/// - `l2s` — engine: the liveness-to-safety monitor (Biere–Artho–Schuppan, with Emerson–Lei
///   fairness latches) decided as `bad`-reachability by the full reach portfolio (exact ROBDD,
///   native BMC / k-induction, interpolation, owned SAT BMC and IC3, btormc, Pono, rIC3; the
///   subprocess members at their default 60 s). Role: the complete decider, both sides.
/// - `fallback` — engine: the commit-and-count k-liveness monitor decided by the proof-directed
///   portfolio (rIC3, Pono, native k-induction) up the width ladder. Role: HOLDS-only.
/// - `shipped` — what `btor2 verify-liveness` runs: l2s, then the fallback on an undecided row.
///
/// Asserted: no column contradicts a row's oracle; every row marked `decided` is decided by the
/// shipped path; and the fallback has MARGINAL REACH on the set — it proves a row l2s leaves
/// undecided. The last one is the lever's justification (CLAUDE.md, lever validation): when it
/// fails, l2s decides everything the fallback does here, and the fallback is retired or given a
/// new class representative.
///
/// What the rows say about l2s is as much the point. Until mununu#1210 the monitor compared every
/// state cell with its shadow, so a register the property never reads was in the cone of `bad`;
/// beside a multiplier that cost the proof and, on the violated row, the two-state lasso (the
/// counterexample also had to close a cycle of `acc`). The monitor now shadows the cells in the
/// cone of the request, the grant and the fairness atoms, and the beside-multiplier rows are the
/// control rows; `hs_gated_midsq32_n10`, where `acc` is in the cone, is the row that cannot
/// change, so that row is the one the fallback's justification rests on.
///
/// Measured 2026-11-22 on `b821c044` plus this test (debug build, `mununu-sva`, 939 s): the
/// fallback proved the three `decided` multiplier rows at `k=15` in 1–2 s each, and l2s left each
/// of them undecided at its 60 s member budget. Measured again 2026-12-30 on `eb5d2ffb` plus the
/// change of mununu#1210 (debug build, `mununu-sva`, 504 s): l2s decides `hs_midsq32_n10` and
/// `hs_stall_fair_midsq32_n10` (holds, 1 s each) and `hs_stall_midsq32_n10` (violated, 0 s);
/// `hs_gated_midsq32_n10` is the one row the fallback proves and l2s does not (61 s), and
/// `hs_midsq32_n200` stays undecided on both. Measured again 2026-12-31 on `23249674` plus the
/// change of mununu#1211 (the first three bounds before l2s; 444 s): the `shipped` column proves
/// the gated row at `k=15` in 2 s (was 61 s), names k-liveness on every holding row, and takes
/// 1 s on the two violated rows.
#[test]
#[ignore = "manual: the response levers on the timed-handshake family; an undecided column waits out its 60 s member budgets, about 16 min in all; run with --ignored --nocapture in mununu-sva"]
fn response_fallback_marginal_reach() {
    use mununu_core::adapter::liveness_rescue::{
        LivenessVerdict, response_liveness_rescue_under_fairness,
        response_liveness_rescue_under_fairness_cancellable,
    };
    use mununu_core::adapter::reach_portfolio::{ReachMembers, ReachOutcome};
    use std::time::Instant;

    fn cell(v: LivenessVerdict, o: &ReachOutcome, secs: f64) -> String {
        match v {
            LivenessVerdict::Holds => format!("H[{}] {secs:.0}s", o.unreachable_by.join("+")),
            LivenessVerdict::Violated => format!("V[{}] {secs:.0}s", o.reachable_by.join("+")),
            LivenessVerdict::Inconclusive => format!("⊥ {secs:.0}s"),
        }
    }
    let contradicts = |oracle: Oracle, v: LivenessVerdict| match oracle {
        Oracle::Holds => v == LivenessVerdict::Violated,
        Oracle::Violated | Oracle::NeverHolds => v == LivenessVerdict::Holds,
        Oracle::HardUnknown => false,
    };
    let agrees = |oracle: Oracle, v: LivenessVerdict| match oracle {
        Oracle::Holds => v == LivenessVerdict::Holds,
        Oracle::Violated => v == LivenessVerdict::Violated,
        Oracle::NeverHolds | Oracle::HardUnknown => false,
    };

    println!(
        "\n{:26} {:42} {:30} {:30} {:34}  oracle",
        "case", "class", "l2s", "fallback", "shipped"
    );
    println!("{}", "-".repeat(176));
    let request = parse_response_atom("pending == 1").expect("request atom");
    let grant = parse_response_atom("ack == 1").expect("grant atom");
    let mut violations = Vec::new();
    let mut undecided = Vec::new();
    let mut newly_decided = Vec::new();
    let mut marginal = Vec::new();
    for c in response_cases() {
        let model = timed_handshake(c.n, c.beside, c.stall, c.gated);
        let fair: Vec<_> = c
            .fair
            .iter()
            .map(|s| parse_response_atom(s).expect("fairness atom"))
            .collect();
        let fair_tuples: Vec<_> = fair
            .iter()
            .map(|a| (a.signal.as_str(), a.op, a.value))
            .collect();

        let t = Instant::now();
        let (l2s, l2s_outcome) = response_liveness_rescue_under_fairness_cancellable(
            &model,
            &request,
            &grant,
            &fair,
            false,
            None,
            ReachMembers::ALL,
        )
        .expect("the l2s monitor builds");
        let l2s_cell = cell(l2s, &l2s_outcome, t.elapsed().as_secs_f64());

        let t = Instant::now();
        let ladder = response_kliveness(&model, &request, &grant, &fair_tuples, false, None);
        let secs = t.elapsed().as_secs_f64();
        let (fallback, fallback_cell) = match &ladder {
            KlivenessLadder::Holds { bound, members } => (
                LivenessVerdict::Holds,
                format!("H[{bound} {}] {secs:.0}s", members.join("+")),
            ),
            KlivenessLadder::Undecided { tried, .. } => (
                LivenessVerdict::Inconclusive,
                format!("⊥ {secs:.0}s ({} widths)", tried.len()),
            ),
            KlivenessLadder::Failed(note) => {
                violations.push(format!("{} / fallback: failed: {note}", c.name));
                (LivenessVerdict::Inconclusive, "FAILED".to_string())
            }
        };

        let t = Instant::now();
        let (shipped, shipped_outcome) =
            response_liveness_rescue_under_fairness(&model, &request, &grant, &fair, false)
                .expect("the l2s monitor builds");
        let shipped_cell = cell(shipped, &shipped_outcome, t.elapsed().as_secs_f64());

        println!(
            "{:26} {:42} {:30} {:30} {:34}  {:?}{}",
            c.name,
            c.class,
            l2s_cell,
            fallback_cell,
            shipped_cell,
            c.oracle,
            if c.decided { "" } else { " (open row)" }
        );
        if let KlivenessLadder::Undecided { tried, .. } = &ladder {
            println!("    fallback tried: {}", tried.join(", "));
        }
        for (lever, v) in [("l2s", l2s), ("fallback", fallback), ("shipped", shipped)] {
            if contradicts(c.oracle, v) {
                violations.push(format!("{} / {lever}: {v:?} vs {:?}", c.name, c.oracle));
            }
        }
        match (c.decided, agrees(c.oracle, shipped)) {
            (true, false) => undecided.push(c.name),
            (false, true) => newly_decided.push(c.name),
            _ => {}
        }
        if fallback == LivenessVerdict::Holds && l2s != LivenessVerdict::Holds {
            marginal.push(c.name);
        }
    }
    println!("{}", "-".repeat(176));
    println!("the fallback proved, and l2s left undecided: {marginal:?}");
    if !newly_decided.is_empty() {
        println!("open rows the shipped path now decides (update the row): {newly_decided:?}");
    }
    assert!(
        violations.is_empty(),
        "SOUNDNESS: a lever contradicts an oracle, or the fallback failed to build: {violations:?}"
    );
    assert!(
        undecided.is_empty(),
        "the shipped path no longer decides these rows (reach regression): {undecided:?}"
    );
    assert!(
        !marginal.is_empty(),
        "the k-liveness fallback proved no row that l2s left undecided: on this set it has no \
         marginal reach. Either l2s now decides the multiplier rows (then the fallback needs a \
         new class representative or is retired), or the fallback lost its proof."
    );
}

/// MEASUREMENT for mununu#1211 — the first three bounds of the k-liveness ladder, as the response
/// verbs run them before l2s: what they prove and what they cost on every response row, the rows
/// l2s decides at once among them (a violated row is where an early step can only cost). Under a
/// 3 s and a 10 s limit, beside l2s alone capped at 60 s. Measured 2026-12-31, debug build in
/// `mununu-sva`, 141 s: the gated row is proved in 1.7 s (l2s: undecided at 60 s); the holding
/// rows take 0.7–1.0 s (l2s: 0.5–1.2 s); the violated rows 0.6–0.7 s (l2s: 0.3 s); the two limits
/// give the same times.
#[test]
#[ignore = "manual: timing of an early k-liveness ladder on the timed-handshake family; run with --ignored --nocapture in mununu-sva"]
fn response_early_ladder_cost_1211() {
    use mununu_core::adapter::liveness_rescue::{
        LivenessVerdict, response_liveness_rescue_under_fairness_cancellable,
    };
    use mununu_core::adapter::reach_portfolio::ReachMembers;
    use mununu_core::adapter::run_budget::{self, Budget, SetBy};
    use std::time::Instant;
    let request = parse_response_atom("pending == 1").expect("request atom");
    let grant = parse_response_atom("ack == 1").expect("grant atom");
    println!(
        "\n{:26} {:10} {:34} {:34} {:20}",
        "case", "oracle", "k<=15, 3s", "k<=15, 10s", "l2s (60s cap)"
    );
    for c in response_cases() {
        let model = timed_handshake(c.n, c.beside, c.stall, c.gated);
        let fair: Vec<_> = c
            .fair
            .iter()
            .map(|s| parse_response_atom(s).expect("fairness atom"))
            .collect();
        let fair_tuples: Vec<_> = fair
            .iter()
            .map(|a| (a.signal.as_str(), a.op, a.value))
            .collect();
        let early = |ms: u64| {
            let budget = Budget::child(&run_budget::current(), Some(ms), SetBy::Mununu);
            let _guard = run_budget::enter(&budget);
            let t = Instant::now();
            let ladder = mununu_core::adapter::liveness_rescue::response_kliveness_over(
                &model,
                &request,
                &grant,
                &fair_tuples,
                false,
                None,
                &mununu_core::adapter::btor2::kliveness_monitor::KLIVENESS_WIDTHS[..3],
            );
            let secs = t.elapsed().as_secs_f64();
            match ladder {
                KlivenessLadder::Holds { bound, members } => {
                    format!("H[{bound} {}] {secs:.1}s", members.join("+"))
                }
                KlivenessLadder::Undecided { tried, .. } => {
                    format!("- {secs:.1}s ({})", tried.join(", "))
                }
                KlivenessLadder::Failed(note) => format!("FAILED {note}"),
            }
        };
        let e3 = early(3_000);
        let e10 = early(10_000);
        // l2s alone, capped at 60 s so the undecided rows do not wait out every member.
        let budget = Budget::child(&run_budget::current(), Some(60_000), SetBy::Mununu);
        let guard = run_budget::enter(&budget);
        let t = Instant::now();
        let (l2s, _) = response_liveness_rescue_under_fairness_cancellable(
            &model,
            &request,
            &grant,
            &fair,
            false,
            None,
            ReachMembers::ALL,
        )
        .expect("the l2s monitor builds");
        let l2s_cell = format!(
            "{} {:.1}s",
            match l2s {
                LivenessVerdict::Holds => "H",
                LivenessVerdict::Violated => "V",
                LivenessVerdict::Inconclusive => "-",
            },
            t.elapsed().as_secs_f64()
        );
        drop(guard);
        println!(
            "{:26} {:10} {:34} {:34} {:20}",
            c.name,
            format!("{:?}", c.oracle),
            e3,
            e10,
            l2s_cell
        );
    }
}

/// mununu#1227 — where the experimental abstract IC3 engine (`btor2 verify --engine ic3`) stops
/// on the matrix, and with which reason, beside the reach portfolio's verdict on the same model.
///
/// The matrix's cases are not safety questions, so each is read as the safety question the
/// k-liveness rung asks of it (the commit-and-count monitor at 1 and 4 counter bits), and the
/// small in-repo safety models are added. Prints one row per model; asserts only that the
/// engine never contradicts the portfolio.
///
/// engine: abstract IC3 over predicate abstraction (z3 frame queries, cvc5 interpolation) —
/// role: subject; reach portfolio — role: oracle.
#[test]
#[ignore = "manual: a hand-run measurement of the experimental ic3 engine's abstentions (mununu#1227)"]
fn abstract_ic3_abstentions_1227() {
    use mununu_core::adapter::btor2::kliveness_monitor::emit_response_kliveness_monitor;
    use mununu_core::adapter::reach_portfolio::{ReachVerdict, decide_reach_portfolio};
    use mununu_core::adapter::recoverability::{SafetyEngine, verify_safety_with_engine};
    use std::time::{Duration, Instant};

    let mut models: Vec<(String, String)> = Vec::new();
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    for f in [
        "btor2/safety_demo.btor",
        "btor2/btor2tools_suite/twocount2c.btor2",
        "btor2/btor2tools_suite/twocount2.btor2",
        "btor2/btor2tools_suite/count2.btor2",
        "btor2/btor2tools_suite/noninitstate.btor2",
        "btor2/btor2tools_suite/twocount32.btor2",
        "btor2/btor2tools_suite/ponylink-slaveTXlen-sat.btor2",
        "btor2/btor2tools_suite/count4.btor2",
        "btor2/btor2tools_suite/recount4.btor2",
        "btor2/btor2tools_suite/factorial4even.btor2",
        "verify/bench_predicate_image_a4/adversarial/cap_overflow.btor",
        "verify/bench_predicate_image_a4/adversarial/sparse_predicates.btor",
    ] {
        let text = std::fs::read_to_string(examples.join(f)).expect("the example reads");
        models.push((f.rsplit('/').next().unwrap_or(f).to_string(), text));
    }
    for w in [1, 4] {
        for c in cases() {
            let pins: Vec<(String, u64)> = c.pin.iter().map(|(n, v)| (n.to_string(), *v)).collect();
            let model = pin_inputs_to_constants(c.btor2, &pins).0;
            let good = parse_response_atom(c.target).expect("the target is an atom");
            let ante = good.negated();
            if let Ok(m) = emit_response_kliveness_monitor(
                &model,
                (ante.signal.as_str(), ante.op, ante.value),
                (good.signal.as_str(), good.op, good.value),
                &[],
                !c.pin.is_empty(),
                w,
            ) {
                models.push((format!("{} w{w}", c.name), m));
            }
        }
        for c in response_cases() {
            let atom = |s: &str| parse_response_atom(s).expect("an atom");
            let (ante, cons) = (atom("pending == 1"), atom("ack == 1"));
            let fair: Vec<_> = c.fair.iter().map(|s| atom(s)).collect();
            let fair: Vec<_> = fair
                .iter()
                .map(|a| (a.signal.as_str(), a.op, a.value))
                .collect();
            let m = emit_response_kliveness_monitor(
                &timed_handshake(c.n, c.beside, c.stall, c.gated),
                (ante.signal.as_str(), ante.op, ante.value),
                (cons.signal.as_str(), cons.op, cons.value),
                &fair,
                false,
                w,
            )
            .expect("the monitor builds");
            models.push((format!("{} w{w}", c.name), m));
        }
    }
    let mut contradictions = Vec::new();
    for (name, model) in models {
        let (tx, rx) = std::sync::mpsc::channel();
        let subject = model.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            let _ = tx.send(verify_safety_with_engine(&subject, SafetyEngine::Ic3));
        });
        let answer = rx.recv_timeout(Duration::from_secs(120));
        let took = started.elapsed().as_secs_f64();
        let oracle = mununu_core::adapter::btor2::parser::parse(&model)
            .map(|f| decide_reach_portfolio(&f).verdict)
            .expect("the model parses");
        let (cell, reason) = match &answer {
            Ok(Ok((v, detail))) => (format!("{v:?}"), detail.clone().unwrap_or_default()),
            Ok(Err(e)) => ("refused".to_string(), e.clone()),
            Err(_) => ("no answer".to_string(), "120 s".to_string()),
        };
        println!("{name:36} ic3 {cell:10} {took:6.1}s  portfolio {oracle:?}  :: {reason}");
        if let Ok(Ok((v, _))) = &answer
            && matches!(
                (v, oracle),
                (PropertyVerdict::Holds, ReachVerdict::Reachable)
                    | (PropertyVerdict::Violated, ReachVerdict::Unreachable)
            )
        {
            contradictions.push(name);
        }
    }
    assert!(contradictions.is_empty(), "{contradictions:?}");
}

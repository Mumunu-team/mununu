# Consumer briefing: a register that only its asynchronous reset writes keeps its reset value (2027-01)

> Source of truth: [`repair`](../../crates/mununu-core/src/adapter/yosys/reset_only.rs) — surface: CLI+API

**Audience:** anyone who runs an `sv` verb, `verify project` or the API on a yosys older than 0.71, or in an image built on the oss-cad-suite of 2026-08-24.

## TL;DR

- **On that toolchain a strict `holds` and a strict `violated` could both be wrong.** The design needs a register whose enable is constant 0 in the elaboration you check, for example `if (!rst_n) un <= 0; else if (HAS_UNLOCK && cmd) un <= 1;` with `HAS_UNLOCK` 0, and an asynchronous reset.
- **The cause is the yosys-slang plugin**, which gave such a register no storage and lost its reset value. The plugin fixed this in its release 2026-10-29 (sv-elab PR #397). The `mununu-sva` image and the on-prem bundle pin 2026-12-10 and do not have the defect.
- **mununu now finds the lost registers and lifts the design again with them in place.** The `lift-retry` note names them. Where it cannot, the verb refuses the design by the register's name and gives no verdict.
- An `x` the design writes, and a net nothing drives, are read as before.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf**, **monono** | on the 2026-08-24 suite, rows over such a register change to the right verdict; a design of this shape inside a macro or an include file is refused. On 2026-12-10 nothing changes | move to the 2026-12-10 suite; on the old one, rerun the designs that have a feature turned off by a parameter |
| **mununu-ui** | none | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship or build the `mununu` binary. An image built before the 2026-12-10 pin also gets the fixed plugin. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile.hw`, monono `docker/Dockerfile.dev` | Yes, if they still pin the 2026-08-24 suite. | The newer suite lifts these registers itself. |

## Provenance

- Issue: mununu#1553. The same plugin defect on a partial write was mununu#1318.
- **Class:** `clock-net-driver` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1553_*` in `adapter/yosys/reset_only/tests.rs`, `e2e_x1553_*` in the image.

## Not covered here

- A register that no reset writes and whose only write is dead (`always_ff @(posedge clk) if (EN) q <= d;` with `EN` 0) is an undriven net to every version of the plugin, and is read as any value at every step.
- A stored lift cache entry from before this change is not used.

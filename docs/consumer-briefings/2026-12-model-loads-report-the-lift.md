# Consumer briefing: a design loaded as a model says what its lift cut, and the sidecar `init_policy` key is removed (2026-12)

> Source of truth: [`translate_sv`, `sv_discover_state_cells`, `refuse_cut_modules_unreported`](../../crates/mununu-core/src/adapter/yosys/mod.rs), [`LiftReader::Model`](../../crates/mununu-core/src/adapter/lift_decisions.rs) and [`refuse_removed_sidecar_keys`](../../crates/mununu-core/src/adapter/systemverilog/annotation.rs) — surface: CLI+API — `mununu context …` / `mununu synthesize` on a `.sv` path, `POST /api/v1/translate` with `sv-yosys`, `mununu verify` on a project with a SystemVerilog source, `mununu sv discover`, `mununu sv emit-btor2-per-module`

**Audience:** anyone who loads RTL as a model (not through an `mununu sv verify-…` verb), who runs `sv discover` or the per-module lift, or who has `init_policy` in an annotation sidecar (`*.mununu.json`).

## TL;DR

- **A model load now says what the lift decided.** A design that instantiates a module with no body (a declared or empty black box) loaded with nothing said: the module's outputs are free values in the model. The load now carries one line per decision, each starting with the note's kind: `blackbox-cut: …` naming the modules, `x-read-as-free: …`, `lift-retry: …`. The CLI prints them as `adapter warning: …`; `POST /api/v1/translate` returns them in `warnings`; `mununu verify` puts them in the source's warnings, also for a source with `predicates`.
- **No verdict changes from this part.** The model is the same; the lines are new. A consumer that treats any warning as a failure will now fail on such a design.
- **`sv discover` lists registers only.** The output of a cut module and an `x` constant were listed as state cells; they are values the model picks at every step, and are left out. The same lines are printed on standard error. The skeleton on standard output has the same shape.
- **The per-module lift refuses a cut module by name.** `sv emit-btor2-per-module` and a project source with `multi_module = true` write one model per module and have no report. A design with a module that has no body already failed there, inside yosys, with the script as the message; it is now refused before that, naming the modules: add their sources.
- **The sidecar key `init_policy` is removed.** A sidecar that carries it (in a `signals[]` or `inputs[]` entry) is refused where it is read — a model load from a `.sv` or `.btor2` path, `mununu verify`, `btor2 cegar --sidecar`, `btor2 discover` merging into an existing sidecar, `POST /api/v1/context/import` — naming the entry and what to do. In a `signals[]` entry:
  - `anyconst`: delete the key. A register the design gives no start value already starts at any value.
  - `anyseq`: delete the key. It never changed the model. To leave a net free at every step, pass `--cutpoint <net>` to an `mununu sv` verb.
  - `zero`: give the register its value in the RTL (an initializer or its reset), or keep `"bounded_init": [0]` on the same entry for a model loaded from the file.
  - `inherit`: delete the key.

  In an `inputs[]` entry, whatever the value: delete the key. An input takes every value at every step in the model, and no sidecar key gives an input a start value (a mununu limitation).

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | new warning lines on a model load of a design with a black box or an `x`; a sidecar with `init_policy` is refused | read the lines; edit the sidecars as above |
| **monono** | the same; generated sidecars that write `init_policy` are refused | stop emitting the key |
| **mununu-ui** | `POST /api/v1/translate` can return more entries in `warnings` (same field, same type) | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

A resume file written by an earlier build does not match a request of this one (the request's fingerprint no longer has the policy in it); the run starts over.

## Provenance

- **Fixes:** #1215.
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Tests:** `x1215_every_lift_entry_reports_a_cut_module_or_refuses_it` (needs yosys with slang), `x1215_the_lines_of_a_lift_say_each_decision_for_the_reader`, `x1215_the_cells_listed_leave_out_the_free_values`, `x1215_a_cut_module_is_refused_by_name_where_there_is_no_report`, `x1215_a_sidecar_with_the_removed_init_policy_key_is_refused_with_what_to_do`.
- **Measured** on 0.5.11 before the change, in its image: the model load and `sv discover` of a design with a declared black box said nothing of it and listed its output as a register; the per-module lift failed in yosys with `Unsupported cell type`. The three policy attributes were measured on the lift's script with the same yosys: only `zero` changed the model.

## Not covered here

- The sources a `--lift-override` replaced are still in no report: #1214.
- A cut point the lift did not apply is still listed as requested: #1217.
- `multi_module = true` and its two open defects: #1248, #1249.
- The per-module lift has no clock scan: #1191.

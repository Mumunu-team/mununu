# Consumer briefing: a cut point that names no net is refused, and a replaced source is reported (2026-12)

> Source of truth: [`cut_points_on_no_net`](../../crates/mununu-core/src/adapter/yosys/mod.rs) + [`lift_override_note`](../../crates/mununu-core/src/adapter/lift_decisions.rs) — surface: CLI+API

**Audience:** anyone who passes `--cutpoint` or `--lift-override` to an `sv` verb (API `lift.cutpoints`, `lift.lift_overrides`), or reads the notes of such a run.

## TL;DR

- **A cut point that names no net of the design is refused**, by every `sv` verb that lifts, before any result (CLI: a non-zero exit; API: a 400). Before, the design was lifted with nothing cut there and the report still listed the name under `control-slice`. Three kinds of name are affected:
  - a name no net has (a typo, or a net inside an instance or a generate block named without its path: `mid` where the net is `g[0].u.mid`);
  - a bit-select of a net (`st[0]`): a cut takes a whole net;
  - a name outside the net grammar (a space, a `;`, a leading digit).
- **The refusal says what to write**: it lists the nets whose last path segment is the name.
- **A bracket in a cut point's name is the name's own.** `g[0].t` cut the net `g[0].t` and also a net named `g0.t` when the design had one; it now cuts the first alone.
- **A run with `--lift-override` says so.** A new note kind, `lift-override` (a scope caveat), lists the replaced sources: in `notes` on `sv verify-auto`, in `lift_notes` on the other verbs, as a line of `notes` on `sv cdc-lint`. `sv verify-auto` also has a new field, `diagnostics.replaced_sources`.
- **The `control-slice` note of the verbs other than `sv verify-auto` says "N net(s) cut"**, where it said "N cut point(s) requested".
- A verdict changes only for a run that had such a cut point: it had a verdict on the design with nothing cut there, and is now refused.

## Per consumer

| consumer | what changes for you | action |
|---|---|---|
| **rosf** | a request whose `cutpoints` hold a name of no net gets an error where it got a result; a new note kind and a new `diagnostics` key on runs with `lift_overrides` | name each cut net with its path under the top module (the error lists the candidates); treat `lift-override` as a scope caveat; nothing else |
| **monono** | the same | the same |
| **mununu-ui** | none: it has no view of the `sv` verbs | none |

## Docker rebuild

| image | rebuild? | why |
|---|---|---|
| `mununu/docker/Dockerfile` (production), the on-prem bundle (`docker/Dockerfile.bundle`), `mununu/docker/Dockerfile.sva` | Yes. | They ship the `mununu` binary, and the change is in it. |
| `Dockerfile.dev`, `Dockerfile.profile`, `Dockerfile.extract*` | No. | They build from source per use. |
| rosf `docker/Dockerfile*`, monono `docker/Dockerfile.dev`, `Dockerfile.vexriscv` | Only those that pin a `mununu` image. | They consume the binary. |

## Provenance

- **Fixes:** #1217, #1214.
- **Class:** `lift-decision-report` in [`docs/defect-classes.md`](../defect-classes.md).
- **Measured in `mununu-sva` (yosys 0.71, 2026-12-24):** `cutpoint w:<a name no net has>` exits 0 and cuts nothing; `w:w[3:2]` selects nothing; `w:g[0].t` selects `g[0].t` and `g0.t`; with the brackets escaped it selects `g[0].t` alone.
- **Tests:** `x1217_a_cut_point_outside_the_net_grammar_is_refused`, `x1217_every_cut_point_that_names_no_net_is_found_with_what_it_may_have_meant`, `e2e_x1217_every_sv_route_refuses_a_cut_point_that_names_no_net`; the `SourceReplaced` rows of `x1189_every_reader_reports_every_lift_decision` and `x1189_verify_auto_reports_the_lift_decisions_under_the_shared_kinds`, and the override row of `e2e_x1189_every_sv_route_reports_the_cuts_and_the_parameters_of_its_lift`.
- **Image-sweep:** 150 passed, 0 failed, 0 CRASHED — head ebc2aa88 (`make e2e` in `mununu-sva`, on `main` c73e9e07).

## Not covered here

- The `lift-override` note names the replaced sources and does not compare the texts: it cannot say whether a replacement changed RTL.
- The per-module lift takes no cut point. No surface passes it one; its entry now refuses one.
- A cut point that is a net of the design and is cut is unchanged, and so is what its note says a verdict is worth.
